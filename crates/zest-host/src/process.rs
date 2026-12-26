use std::io::{BufRead, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use zest_host_ipc::shared::Work;
use zest_host_ipc::{Blob, CatalogEntry, Command, Event, MAX_CHANNELS, MAX_FRAMES, MidiMessage, ParamInfo, PluginKey, ScanMessage, TimeInfo};

use crate::instance::{Instance, LoadRequest, idle_windows};
use crate::midi::{MAX_MIDI_EVENTS, MidiSink, RawMidiEvent};
use crate::plugin::paths::PluginPaths;
use crate::plugin::scan::ScanEvent;
use crate::plugin::types::{AtomicF32, PluginInfo, PluginPortType, SharedPortUpdates};
use crate::tempo::{BlockTime, Meter};
use crate::ui_events::{UiEvent, UiEvents};

const INSTANCE: u64 = 1;
const TICK: Duration = Duration::from_millis(16);
const REPORT_EVERY: Duration = Duration::from_millis(50);
const AUDIO_PRIORITY: i32 = 75;

struct Output(Sender<String>);

impl Output {
    fn send(&self, message: &impl serde::Serialize) {
        if let Ok(line) = serde_json::to_string(message) {
            let _ = self.0.send(line);
        }
    }
}

fn take_stdout() -> std::fs::File {
    unsafe {
        let fd = libc::fcntl(libc::STDOUT_FILENO, libc::F_DUPFD_CLOEXEC, 3);
        if fd < 0 || libc::dup2(libc::STDERR_FILENO, libc::STDOUT_FILENO) < 0 {
            crate::exit_now(1);
        }
        std::fs::File::from_raw_fd(fd)
    }
}

#[link(name = "X11")]
unsafe extern "C" {
    fn XInitThreads() -> std::os::raw::c_int;
}

pub fn prepare() {
    if unsafe { XInitThreads() } == 0 {
        log::warn!("XInitThreads failed; plugin windows may be unstable");
    }
    unsafe { std::env::set_var("GDK_BACKEND", "x11") };
}

pub fn run(args: &[String]) -> ! {
    let code = match args.first().map(String::as_str) {
        Some("--scan-plugin") => crate::plugin::sandbox::run_scan_main(&args[1..]),
        Some("--catalog") => catalog(args.get(1).map_or("{}", String::as_str)),
        Some("--shared-memory") => match args.get(1).and_then(|fd| fd.parse().ok()) {
            Some(fd) => host(fd),
            None => 2,
        },
        _ => {
            eprintln!("This program is started by an audio program and does nothing on its own.");
            2
        }
    };
    crate::exit_now(code)
}

fn storable(info: &PluginInfo) -> PluginInfo {
    let mut info = info.clone();
    for port in &mut info.ports {
        for value in [&mut port.default_value, &mut port.min_value, &mut port.max_value] {
            if !value.is_finite() {
                *value = 0.0;
            }
        }
    }
    info
}

pub fn catalog_entry(info: &PluginInfo) -> CatalogEntry {
    CatalogEntry {
        key: PluginKey { format: info.format.as_str().to_string(), uri: info.uri.clone() },
        name: info.name.clone(),
        author: info.author.clone(),
        category: info.category.display_name().to_string(),
        audio_inputs: info.audio_inputs,
        audio_outputs: info.audio_outputs,
        midi_input: info.ports.iter().any(|p| p.port_type == PluginPortType::AtomInput),
        has_ui: info.has_ui,
        library_path: info.library_path.clone(),
        info: serde_json::to_value(storable(info)).unwrap_or_default(),
    }
}

fn catalog(folders: &str) -> i32 {
    let mut out = take_stdout();
    if let Ok(paths) = serde_json::from_str::<PluginPaths>(folders) {
        crate::plugin::paths::set_config(paths);
    }
    let Ok(events) = crate::plugin::scan::start() else {
        return 1;
    };
    for event in events {
        let message = match event {
            ScanEvent::Progress { completed, total } => ScanMessage::Progress { completed, total },
            ScanEvent::Complete(plugins) => ScanMessage::Complete {
                plugins: plugins.iter().filter(|p| p.compatible).map(catalog_entry).collect(),
            },
        };
        let Ok(line) = serde_json::to_string(&message) else { continue };
        if writeln!(out, "{line}").and_then(|()| out.flush()).is_err() {
            return 1;
        }
    }
    0
}

fn make_realtime() {
    unsafe {
        let param = libc::sched_param { sched_priority: AUDIO_PRIORITY };
        let policy = libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK;
        if libc::sched_setscheduler(0, policy, &param) != 0 {
            log::info!("Realtime priority is not available: {}", std::io::Error::last_os_error());
        }
    }
}

pub fn block_time(time: &TimeInfo) -> BlockTime {
    let meter = Meter { bpm: time.bpm, beats_per_bar: time.beats_per_bar, beat_unit: time.beat_unit };
    let base = BlockTime::at(time.frame, time.sample_rate, meter);
    BlockTime {
        playing: time.playing != 0,
        recording: time.recording != 0,
        loop_quarters: (time.loop_end > time.loop_start).then_some((time.loop_start, time.loop_end)),
        quarter_offset: time.quarter - base.quarters(),
        ..base
    }
}

struct Slots {
    updates: SharedPortUpdates,
    order: Vec<(usize, usize)>,
}

impl Slots {
    fn new(updates: SharedPortUpdates) -> Self {
        let mut order: Vec<_> = updates.control_inputs.iter().enumerate().map(|(i, s)| (s.port_index, i)).collect();
        order.sort_unstable();
        Self { updates, order }
    }

    fn find(&self, port_index: usize) -> Option<&AtomicF32> {
        let at = self.order.binary_search_by_key(&port_index, |o| o.0).ok()?;
        self.updates.control_inputs.get(self.order[at].1).map(|slot| &slot.value)
    }
}

struct AudioWorker {
    instance: *const Instance,
    slots: Slots,
    inputs: usize,
    outputs: usize,
    sink: MidiSink,
    midi: Vec<RawMidiEvent>,
}

unsafe impl Send for AudioWorker {}

impl AudioWorker {
    fn new(instance: &Instance) -> Self {
        Self {
            instance,
            slots: Slots::new(instance.port_updates()),
            inputs: instance.audio_inputs().min(MAX_CHANNELS),
            outputs: instance.audio_outputs().min(MAX_CHANNELS),
            sink: MidiSink::new(instance.midi_outputs()),
            midi: Vec::with_capacity(MAX_MIDI_EVENTS),
        }
    }

    fn run(&mut self, work: Work<'_>, midi_out: &mut dyn FnMut(MidiMessage)) {
        let time = block_time(&work.time);
        self.sink.begin_cycle();
        let mut params = work.params.iter().peekable();
        let mut start = 0;
        while start < work.frames {
            while let Some(change) = params.next_if(|p| p.offset as usize <= start) {
                if let Some(slot) = self.slots.find(change.index as usize) {
                    slot.store(change.value);
                }
            }
            let end = params.peek().map_or(work.frames, |p| (p.offset as usize).min(work.frames));
            self.part(work.inputs, work.outputs, work.midi, start, end, work.frames, &time.advanced(start));
            start = end;
        }
        for port in 0..self.sink.port_count() {
            for (offset, data) in self.sink.events(port).filter(|(_, data)| data.len() <= 3) {
                midi_out(MidiMessage::new(offset, data));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn part(
        &mut self,
        inputs: &[[f32; MAX_FRAMES]; MAX_CHANNELS],
        outputs: &mut [[f32; MAX_FRAMES]; MAX_CHANNELS],
        midi: &[MidiMessage],
        start: usize,
        end: usize,
        total: usize,
        time: &BlockTime,
    ) {
        self.midi.clear();
        for message in midi {
            let offset = (message.offset as usize).min(total - 1);
            if (start..end).contains(&offset) && self.midi.len() < self.midi.capacity() {
                let [a, b, c, _] = message.data;
                self.midi.push(RawMidiEvent {
                    offset: (offset - start) as u32,
                    data: [a, b, c],
                    size: message.size.min(3) as u8,
                    id: message.id,
                    amount: message.amount,
                });
            }
        }
        self.sink.set_block(start, end - start);
        const EMPTY: &[f32] = &[];
        let mut ins = [EMPTY; MAX_CHANNELS];
        for (slot, channel) in ins.iter_mut().zip(inputs).take(self.inputs) {
            *slot = &channel[start..end];
        }
        let mut outs: [&mut [f32]; MAX_CHANNELS] = std::array::from_fn(|_| Default::default());
        for (slot, channel) in outs.iter_mut().zip(outputs).take(self.outputs) {
            *slot = &mut channel[start..end];
        }
        unsafe {
            (*self.instance).process(
                &ins[..self.inputs],
                &mut outs[..self.outputs],
                end - start,
                &self.midi,
                &mut self.sink,
                time,
            );
        }
    }
}

struct Reported {
    values: Vec<u32>,
    latency: u32,
    last: Instant,
}

impl Reported {
    fn new(updates: &SharedPortUpdates, latency: u32) -> Self {
        Self {
            values: updates.control_inputs.iter().map(|s| s.value.load().to_bits()).collect(),
            latency,
            last: Instant::now(),
        }
    }

    fn report(&mut self, instance: &Instance, updates: &SharedPortUpdates, out: &Output) {
        if self.last.elapsed() < REPORT_EVERY {
            return;
        }
        self.last = Instant::now();
        for (slot, known) in updates.control_inputs.iter().zip(&mut self.values) {
            let value = slot.value.load();
            if value.to_bits() != *known {
                *known = value.to_bits();
                let text = instance.parameter_text(slot.port_index, value).unwrap_or_default();
                out.send(&Event::ParameterChanged { index: slot.port_index, value, text });
            }
        }
        let latency = instance.latency();
        if latency != self.latency {
            self.latency = latency;
            out.send(&Event::Latency { samples: latency });
        }
    }
}

fn read_commands() -> Receiver<Command> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("commands".into()).spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(command) => {
                    if tx.send(command).is_err() {
                        break;
                    }
                }
                Err(e) => log::warn!("Unreadable command: {e}"),
            }
        }
    });
    rx
}

fn load(command: Command) -> Result<Instance, String> {
    let Command::Load { key, info, sample_rate, state, params, state_dir } = command else {
        return Err("The first command has to load a plugin".into());
    };
    let info: PluginInfo =
        serde_json::from_value(info).map_err(|e| format!("The saved description of {} is not usable: {e}", key.uri))?;
    let state = state.and_then(|text| STANDARD.decode(text).ok());
    let scope = format!("process-{}", std::process::id());
    let request = LoadRequest {
        info: &info,
        sample_rate,
        block_length: MAX_FRAMES as u32,
        state: state.as_deref(),
        params: &params,
        state_dir: &state_dir,
        scope: &scope,
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe { Instance::load(&request) }))
        .unwrap_or_else(|_| Err(format!("{} failed while starting", info.name)))
}

fn loaded(instance: &Instance) -> Event {
    Event::Loaded {
        name: String::new(),
        audio_inputs: instance.audio_inputs().min(MAX_CHANNELS),
        audio_outputs: instance.audio_outputs().min(MAX_CHANNELS),
        midi_input: instance.has_midi_in(),
        latency: instance.latency(),
        programs: instance.programs(),
        params: instance
            .parameters()
            .into_iter()
            .map(|p| ParamInfo {
                index: p.port_index,
                symbol: p.symbol,
                name: p.name,
                min: p.min,
                max: p.max,
                default: p.default,
                value: p.value,
                is_toggle: p.is_toggle,
                text: instance.parameter_text(p.port_index, p.value).unwrap_or_default(),
                scale: scale(instance, p.port_index, p.min, p.max),
            })
            .collect(),
    }
}

fn scale(instance: &Instance, index: usize, min: f32, max: f32) -> Option<[String; 3]> {
    let text = |value| instance.parameter_text(index, value);
    Some([text(min)?, text((min + max) * 0.5)?, text(max)?])
}

fn forward_ui_event(event: UiEvent, out: &Sender<String>, sets: &Sender<(usize, f32)>) {
    let out = Output(out.clone());
    match event {
        UiEvent::Opened { .. } => out.send(&Event::UiOpened),
        UiEvent::Closed { .. } => out.send(&Event::UiClosed),
        UiEvent::Failed { message, .. } => out.send(&Event::UiFailed { message }),
        UiEvent::ParameterSet { port_index, value, .. } => {
            let _ = sets.send((port_index, value));
        }
    }
}

fn start_audio(instance: &Instance, blob: Arc<Blob>) -> std::io::Result<std::thread::JoinHandle<()>> {
    let mut worker = AudioWorker::new(instance);
    std::thread::Builder::new().name("audio".into()).spawn(move || {
        make_realtime();
        crate::clap::threading::mark_audio_thread();
        let mut last = 0;
        while let Some(ticket) = unsafe { blob.serve(last, &mut |work, midi_out| worker.run(work, midi_out)) } {
            last = ticket;
        }
    })
}

fn host(fd: i32) -> i32 {
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
    }
    let mut stdout = take_stdout();
    let (lines, line_rx) = channel::<String>();
    let writer = std::thread::spawn(move || {
        for line in line_rx {
            if writeln!(stdout, "{line}").and_then(|()| stdout.flush()).is_err() {
                break;
            }
        }
    });
    let out = Output(lines.clone());
    let fail = |message: String| {
        Output(lines.clone()).send(&Event::LoadFailed { message });
        std::thread::sleep(Duration::from_millis(100));
        1
    };
    let blob = match Blob::open(unsafe { OwnedFd::from_raw_fd(fd) }) {
        Ok(blob) => Arc::new(blob),
        Err(e) => return fail(e.to_string()),
    };
    crate::clap::threading::set_main_thread();
    let commands = read_commands();
    let Ok(first) = commands.recv() else { return 1 };
    let instance = match load(first) {
        Ok(instance) => Box::new(instance),
        Err(message) => return fail(message),
    };
    let audio = match start_audio(&instance, blob.clone()) {
        Ok(thread) => thread,
        Err(e) => return fail(e.to_string()),
    };
    out.send(&loaded(&instance));

    let (sets, set_rx) = channel();
    let events = UiEvents::new({
        let lines = lines.clone();
        move |event| forward_ui_event(event, &lines, &sets)
    });
    let updates = instance.port_updates();
    let mut reported = Reported::new(&updates, instance.latency());
    loop {
        let mut next = commands.recv_timeout(TICK);
        while let Ok(command) = next {
            match command {
                Command::Load { .. } => log::warn!("A plugin is already loaded in this process"),
                Command::SetParameter { index, value } => instance.set_parameter(index, value),
                Command::OpenUi { title } => instance.open_ui(INSTANCE, &title, &events),
                Command::CloseUi => instance.close_ui(INSTANCE, &events),
                Command::SaveState { request } => out.send(&Event::State {
                    request,
                    state: instance.save_state().map(|state| STANDARD.encode(state)),
                    params: updates.control_inputs.iter().map(|s| (s.port_index, s.value.load())).collect(),
                }),
                Command::SetOffline { offline } => {
                    instance.set_offline(offline);
                    instance.idle();
                }
                Command::Reset => instance.reset(),
                Command::Quit => blob.close(),
            }
            next = commands.try_recv().map_err(|_| RecvTimeoutError::Timeout);
        }
        if matches!(next, Err(RecvTimeoutError::Disconnected)) || blob.is_closing() {
            break;
        }
        for (index, value) in set_rx.try_iter() {
            instance.set_parameter(index, value);
        }
        instance.idle();
        idle_windows();
        reported.report(&instance, &updates, &out);
    }
    blob.close();
    let _ = audio.join();
    instance.close_ui(INSTANCE, &events);
    crate::lv2::ui::shutdown_ui_thread();
    drop(instance);
    drop((out, events, lines));
    let _ = writer;
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_description_without_a_default_can_be_read_back() {
        let port = crate::plugin::types::PluginPortInfo {
            index: 0,
            symbol: "in".into(),
            name: "In".into(),
            port_type: PluginPortType::AudioInput,
            default_value: f32::NAN,
            min_value: f32::NEG_INFINITY,
            max_value: f32::NAN,
            is_toggle: false,
            step_count: 0,
            is_logarithmic: false,
        };
        let info = PluginInfo {
            uri: "urn:test".into(),
            name: "Test".into(),
            format: crate::plugin::types::PluginFormat::Lv2,
            category: crate::plugin::types::PluginCategory::Utility,
            author: None,
            ports: vec![port],
            audio_inputs: 1,
            audio_outputs: 0,
            control_inputs: 0,
            control_outputs: 0,
            required_features: Vec::new(),
            compatible: true,
            has_ui: false,
            library_path: String::new(),
            ladspa_ids: Vec::new(),
        };
        let text = serde_json::to_string(&catalog_entry(&info)).unwrap();
        let entry: CatalogEntry = serde_json::from_str(&text).unwrap();
        let back: PluginInfo = serde_json::from_value(entry.info).unwrap();
        assert_eq!(back.ports[0].default_value, 0.0);
    }

    #[test]
    fn the_song_position_survives_the_trip() {
        let time = TimeInfo {
            frame: 96_000,
            quarter: 7.5,
            bpm: 90.0,
            playing: 1,
            loop_start: 4.0,
            loop_end: 12.0,
            ..TimeInfo::default()
        };
        let block = block_time(&time);
        assert!((block.quarters() - 7.5).abs() < 1e-9);
        assert_eq!(block.loop_quarters, Some((4.0, 12.0)));
        assert!(block.playing && !block.recording);
        assert_eq!(block.frame, 96_000);
    }
}
