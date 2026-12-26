use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crate::messages::{Command, Event, ScanMessage};
use crate::shared::{Blob, MidiMessage, ParamChange, TimeInfo};

const QUIT_WAIT: Duration = Duration::from_secs(2);
const MISSES_BEFORE_STALLED: u32 = 8;

pub type StartError = std::io::Error;

pub struct PluginProcess {
    pid: u32,
    commands: Sender<Command>,
    events: Receiver<Event>,
    blob: Arc<Blob>,
    gone: Arc<AtomicBool>,
}

fn exit_message(status: std::io::Result<std::process::ExitStatus>) -> Option<String> {
    match status {
        Ok(status) if status.success() => None,
        Ok(status) => Some(match status.signal() {
            Some(signal) => format!("the plugin process was ended by signal {signal}"),
            None => format!("the plugin process ended with code {}", status.code().unwrap_or(-1)),
        }),
        Err(e) => Some(e.to_string()),
    }
}

fn read_events(mut child: Child, blob: Arc<Blob>, gone: Arc<AtomicBool>, events: Sender<Event>, notify: impl Fn()) {
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(event) => {
                    let _ = events.send(event);
                    notify();
                }
                Err(e) => log::warn!("Unreadable message from the plugin process: {e}"),
            }
        }
    }
    gone.store(true, Ordering::Release);
    blob.close();
    let message = exit_message(child.wait());
    let _ = events.send(Event::Exited { message });
    notify();
}

impl PluginProcess {
    pub fn start(
        program: &Path,
        load: Command,
        notify: impl Fn() + Send + 'static,
    ) -> Result<Self, StartError> {
        let blob = Arc::new(Blob::create()?);
        let fd = blob.fd();
        let mut command = std::process::Command::new(program);
        command
            .arg("--shared-memory")
            .arg(fd.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        unsafe {
            command.pre_exec(move || {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = command.spawn()?;
        let pid = child.id();
        let mut stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no input pipe"))?;
        let (commands, command_rx) = channel::<Command>();
        let (event_tx, events) = channel();
        let gone = Arc::new(AtomicBool::new(false));
        std::thread::Builder::new().name("plugin-commands".into()).spawn(move || {
            for command in command_rx {
                let quit = matches!(command, Command::Quit);
                let Ok(mut line) = serde_json::to_vec(&command) else { continue };
                line.push(b'\n');
                if stdin.write_all(&line).is_err() || quit {
                    break;
                }
            }
        })?;
        std::thread::Builder::new().name("plugin-events".into()).spawn({
            let (blob, gone) = (blob.clone(), gone.clone());
            move || read_events(child, blob, gone, event_tx, notify)
        })?;
        let _ = commands.send(load);
        Ok(Self { pid, commands, events, blob, gone })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    pub fn try_event(&self) -> Option<Event> {
        self.events.try_recv().ok()
    }

    pub fn wait_event(&self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    pub fn audio_link(&self, audio_inputs: usize, audio_outputs: usize) -> AudioLink {
        AudioLink {
            blob: self.blob.clone(),
            gone: self.gone.clone(),
            audio_inputs,
            audio_outputs,
            pending: None,
            misses: 0,
            busy_ns: 0,
        }
    }
}

impl Drop for PluginProcess {
    fn drop(&mut self) {
        self.blob.close();
        let _ = self.commands.send(Command::Quit);
        let (pid, gone) = (self.pid, self.gone.clone());
        let _ = std::thread::Builder::new().name("plugin-quit".into()).spawn(move || {
            let started = Instant::now();
            while !gone.load(Ordering::Acquire) {
                if started.elapsed() > QUIT_WAIT {
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }
}

pub struct AudioLink {
    blob: Arc<Blob>,
    gone: Arc<AtomicBool>,
    pub audio_inputs: usize,
    pub audio_outputs: usize,
    pending: Option<(u32, usize)>,
    misses: u32,
    pub busy_ns: u32,
}

impl AudioLink {
    pub fn is_gone(&self) -> bool {
        self.gone.load(Ordering::Acquire)
    }

    pub fn is_stalled(&self) -> bool {
        self.misses >= MISSES_BEFORE_STALLED
    }

    pub fn begin(
        &mut self,
        frames: usize,
        time: &TimeInfo,
        midi: &[MidiMessage],
        params: &[ParamChange],
        inputs: &[&[f32]],
    ) -> bool {
        if self.is_gone() || self.pending.is_some() {
            return false;
        }
        let ticket = unsafe { self.blob.post(frames, time, midi, params, inputs) };
        self.pending = Some((ticket, frames));
        true
    }

    pub fn finish(
        &mut self,
        outputs: &mut [&mut [f32]],
        midi_out: &mut dyn FnMut(MidiMessage),
        timeout: Duration,
    ) -> bool {
        let Some((ticket, frames)) = self.pending else {
            return false;
        };
        let timeout = if self.is_stalled() { Duration::ZERO } else { timeout };
        match unsafe { self.blob.collect(ticket, frames, outputs, midi_out, timeout) } {
            Some(busy) => {
                self.pending = None;
                self.misses = 0;
                self.busy_ns = busy;
                true
            }
            None => {
                self.misses = self.misses.saturating_add(1);
                false
            }
        }
    }
}

pub struct Scan {
    pub messages: Receiver<ScanMessage>,
}

pub fn scan(program: &Path, folders: &serde_json::Value, notify: impl Fn() + Send + 'static) -> std::io::Result<Scan> {
    let mut child = std::process::Command::new(program)
        .arg("--catalog")
        .arg(folders.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no output pipe"))?;
    let (tx, messages) = channel();
    std::thread::Builder::new().name("plugin-scan".into()).spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(message) = serde_json::from_str(&line) {
                let _ = tx.send(message);
                notify();
            }
        }
        let _ = child.wait();
    })?;
    Ok(Scan { messages })
}
