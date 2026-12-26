use std::path::{Path, PathBuf};
use std::time::Duration;

use zest_host_ipc::{AudioLink, CatalogEntry, Command, Event, MidiMessage, ParamChange, PluginProcess, ScanMessage, TimeInfo};

const HOST: &str = env!("CARGO_BIN_EXE_zest-plugin-host");
const FRAMES: usize = 256;

fn plugin_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ladspa");
    std::fs::create_dir_all(&dir).unwrap();
    let output = std::process::Command::new("cc")
        .args(["-shared", "-fPIC", "-std=c11", "-O1"])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ladspa/test_plugin.c"))
        .arg("-o")
        .arg(dir.join("test_gain.so"))
        .output()
        .expect("a C compiler and ladspa.h to build the test plugin");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    dir
}

fn catalog() -> Vec<CatalogEntry> {
    let folders = |standard, extra: Vec<PathBuf>| serde_json::json!({ "standard": standard, "extra": extra });
    let none = folders(false, vec![]);
    let config = serde_json::json!({
        "ladspa": folders(false, vec![plugin_dir()]),
        "clap": none, "vst3": none, "vst2": none, "lv2": none,
    });
    let scan = zest_host_ipc::scan(Path::new(HOST), &config, || {}).unwrap();
    loop {
        match scan.messages.recv_timeout(Duration::from_secs(20)).expect("the scan finishes") {
            ScanMessage::Progress { completed, total } => assert!(completed <= total),
            ScanMessage::Complete { plugins } => return plugins,
        }
    }
}

fn start(entry: &CatalogEntry) -> (PluginProcess, AudioLink, Event) {
    let load = Command::Load {
        key: entry.key.clone(),
        info: entry.info.clone(),
        sample_rate: 48000.0,
        state: None,
        params: Vec::new(),
        state_dir: std::env::temp_dir().join("zest-host-process-test"),
    };
    let process = PluginProcess::start(Path::new(HOST), load, || {}).unwrap();
    let event = process.wait_event(Duration::from_secs(20)).expect("an answer");
    let Event::Loaded { audio_inputs, audio_outputs, .. } = &event else {
        panic!("not loaded: {event:?}");
    };
    let link = process.audio_link(*audio_inputs, *audio_outputs);
    (process, link, event)
}

fn parameter(event: &Event) -> usize {
    let Event::Loaded { params, .. } = event else { panic!("not loaded") };
    params.iter().find(|p| p.name == "Gain").unwrap_or_else(|| panic!("no Gain in {params:?}")).index
}

fn run(link: &mut AudioLink, midi: &[MidiMessage], params: &[ParamChange], level: f32) -> Vec<f32> {
    let input = [level; FRAMES];
    let mut output = [0.0; FRAMES];
    link.begin(FRAMES, &TimeInfo::default(), midi, params, &[&input]);
    assert!(link.finish(&mut [&mut output], &mut |_| {}, Duration::from_secs(5)));
    output.to_vec()
}

#[test]
fn a_plugin_runs_in_its_own_process() {
    let plugins = catalog();
    let entry = plugins.iter().find(|p| p.name == "Test Gain").unwrap_or_else(|| {
        panic!("Test Gain is not in {:?}", plugins.iter().map(|p| &p.name).collect::<Vec<_>>())
    });

    let (process, mut link, event) = start(entry);
    let gain = parameter(&event);
    let steady = run(&mut link, &[], &[], 0.5);
    assert_eq!(steady, [0.5; FRAMES]);

    let change = [ParamChange { offset: 128, index: gain as u32, value: 0.25 }];
    let changed = run(&mut link, &[], &change, 0.5);
    assert_eq!(changed[..128], [0.5; 128]);
    assert_eq!(changed[128..], [0.125; 128]);

    process.send(Command::SaveState { request: 9 });
    let saved = std::iter::from_fn(|| process.wait_event(Duration::from_secs(5)))
        .find_map(|event| match event {
            Event::State { request: 9, params, .. } => Some(params),
            _ => None,
        })
        .expect("the state");
    assert!(saved.contains(&(gain, 0.25)), "{saved:?}");

    unsafe { libc_kill(process.pid()) };
    let exit = std::iter::from_fn(|| process.wait_event(Duration::from_secs(5)))
        .find(|event| matches!(event, Event::Exited { .. }));
    assert!(matches!(exit, Some(Event::Exited { message: Some(_) })), "{exit:?}");
    assert!(link.is_gone());
    let mut silent = [1.0; FRAMES];
    link.begin(FRAMES, &TimeInfo::default(), &[], &[], &[]);
    assert!(!link.finish(&mut [&mut silent], &mut |_| {}, Duration::from_secs(5)));
}

unsafe fn libc_kill(pid: u32) {
    let status = std::process::Command::new("kill").arg("-KILL").arg(pid.to_string()).status().unwrap();
    assert!(status.success());
}
