use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PluginKey {
    pub format: String,
    pub uri: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub key: PluginKey,
    pub name: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub category: String,
    pub audio_inputs: usize,
    pub audio_outputs: usize,
    pub midi_input: bool,
    pub has_ui: bool,
    pub library_path: String,
    pub info: serde_json::Value,
}

impl CatalogEntry {
    pub fn is_instrument(&self) -> bool {
        self.audio_outputs > 0 && (self.category == "Instrument" || (self.audio_inputs == 0 && self.midi_input))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParamInfo {
    pub index: usize,
    pub symbol: String,
    pub name: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub value: f32,
    pub is_toggle: bool,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub scale: Option<[String; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd")]
pub enum Command {
    Load {
        key: PluginKey,
        info: serde_json::Value,
        sample_rate: f64,
        state: Option<String>,
        params: Vec<(usize, f32)>,
        state_dir: std::path::PathBuf,
    },
    SetParameter {
        index: usize,
        value: f32,
    },
    OpenUi {
        title: String,
    },
    CloseUi,
    SaveState {
        request: u64,
    },
    SetOffline {
        offline: bool,
    },
    Reset,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "evt")]
pub enum Event {
    Loaded {
        name: String,
        audio_inputs: usize,
        audio_outputs: usize,
        midi_input: bool,
        latency: u32,
        params: Vec<ParamInfo>,
        #[serde(default)]
        programs: Vec<(u8, String)>,
    },
    LoadFailed {
        message: String,
    },
    ParameterChanged {
        index: usize,
        value: f32,
        #[serde(default)]
        text: String,
    },
    State {
        request: u64,
        state: Option<String>,
        params: Vec<(usize, f32)>,
    },
    Latency {
        samples: u32,
    },
    UiOpened,
    UiClosed,
    UiFailed {
        message: String,
    },
    Exited {
        message: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "scan")]
pub enum ScanMessage {
    Progress { completed: usize, total: usize },
    Complete { plugins: Vec<CatalogEntry> },
}
