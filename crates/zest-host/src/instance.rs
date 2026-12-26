use std::sync::Arc;

use crate::clap::host::ClapPluginInstance;
use crate::ladspa::host::LadspaPluginInstance;
use crate::lv2::host::Lv2PluginInstance;
use crate::lv2::urid::UridMapper;
use crate::midi::{MidiSink, RawMidiEvent};
use crate::plugin::types::{ParameterValue, PluginFormat, PluginInfo, SharedPortUpdates};
use crate::processor::FilterProcessor;
use crate::tempo::BlockTime;
use crate::ui_events::{UiEvent, UiEvents};
use crate::vst2::host::Vst2PluginInstance;
use crate::vst3::host::Vst3PluginInstance;

pub struct LoadRequest<'a> {
    pub info: &'a PluginInfo,
    pub sample_rate: f64,
    pub block_length: u32,
    pub state: Option<&'a [u8]>,
    pub params: &'a [(usize, f32)],
    pub state_dir: &'a std::path::Path,
    pub scope: &'a str,
}

pub struct Lv2Instance {
    plugin: Lv2PluginInstance,
    mapper: Arc<UridMapper>,
    has_midi_in: bool,
}

#[allow(clippy::large_enum_variant)]
pub enum Instance {
    Clap(ClapPluginInstance),
    Vst3(Vst3PluginInstance),
    Vst2(Vst2PluginInstance),
    Ladspa(LadspaPluginInstance),
    Lv2(Box<Lv2Instance>),
}

macro_rules! each {
    ($self:expr, $plugin:ident => $body:expr) => {
        match $self {
            Instance::Clap($plugin) => $body,
            Instance::Vst3($plugin) => $body,
            Instance::Vst2($plugin) => $body,
            Instance::Ladspa($plugin) => $body,
            Instance::Lv2(lv2) => {
                let $plugin = &lv2.plugin;
                $body
            }
        }
    };
}

fn load_failure(info: &PluginInfo) -> String {
    let problem = (!info.library_path.is_empty())
        .then(|| crate::plugin::library_problem(info.library_path.as_ref()))
        .flatten();
    match problem {
        Some(problem) => format!("Its library could not be loaded ({problem})"),
        None => format!("{} could not be started", info.name),
    }
}

unsafe fn load_lv2(request: &LoadRequest) -> Result<Lv2Instance, String> {
    let uri = &request.info.uri;
    let (world, plugin) =
        crate::lv2::find_in_thread_world(uri).ok_or_else(|| format!("LV2 plugin not found: {uri}"))?;
    let info = crate::lv2::scanner::plugin_info(&world, &plugin)
        .ok_or_else(|| format!("The description of {uri} could not be read"))?;
    let mapper = Arc::new(UridMapper::new());
    let mut instance = unsafe {
        Lv2PluginInstance::new(
            &world,
            &plugin,
            &info,
            request.sample_rate,
            request.block_length,
            &mapper,
            request.state_dir,
        )
    }
    .ok_or_else(|| load_failure(request.info))?;
    instance.set_state_scope(request.scope);
    let entries = request.state.and_then(|state| serde_json::from_slice::<Vec<_>>(state).ok());
    if let Some(entries) = entries
        && instance.has_state_interface()
    {
        unsafe { instance.restore_state(&entries) };
    }
    let has_midi_in = info
        .ports
        .iter()
        .any(|p| p.port_type == crate::plugin::types::PluginPortType::AtomInput);
    Ok(Lv2Instance { plugin: instance, mapper, has_midi_in })
}

impl Instance {
    pub unsafe fn load(request: &LoadRequest) -> Result<Self, String> {
        let info = request.info;
        let (path, rate, state) = (&info.library_path, request.sample_rate, request.state);
        let instance = unsafe {
            match info.format {
                PluginFormat::Clap => {
                    let id = crate::clap::scanner::clap_id(info);
                    ClapPluginInstance::new(path, id, info, rate, state).map(Instance::Clap)
                }
                PluginFormat::Vst3 => Vst3PluginInstance::new(path, &info.uri, info, rate, state).map(Instance::Vst3),
                PluginFormat::Vst2 => Vst2PluginInstance::new(path, &info.uri, info, rate, state).map(Instance::Vst2),
                PluginFormat::Ladspa => {
                    LadspaPluginInstance::new(path, &info.uri, info, rate, None).map(Instance::Ladspa)
                }
                PluginFormat::Lv2 => Some(Instance::Lv2(Box::new(load_lv2(request)?))),
            }
        }
        .ok_or_else(|| load_failure(info))?;
        for &(index, value) in request.params {
            instance.set_parameter(index, value);
        }
        Ok(instance)
    }

    pub fn audio_inputs(&self) -> usize {
        match self {
            Instance::Lv2(lv2) => lv2.plugin.audio_input_indices.len(),
            Instance::Clap(p) => p.audio_input_channels,
            Instance::Vst3(p) => p.audio_input_channels,
            Instance::Vst2(p) => p.audio_input_channels,
            Instance::Ladspa(p) => p.audio_input_channels,
        }
    }

    pub fn audio_outputs(&self) -> usize {
        match self {
            Instance::Lv2(lv2) => lv2.plugin.audio_output_indices.len(),
            Instance::Clap(p) => p.audio_output_channels,
            Instance::Vst3(p) => p.audio_output_channels,
            Instance::Vst2(p) => p.audio_output_channels,
            Instance::Ladspa(p) => p.audio_output_channels,
        }
    }

    pub fn has_midi_in(&self) -> bool {
        match self {
            Instance::Lv2(lv2) => lv2.has_midi_in,
            Instance::Clap(p) => p.has_midi_in,
            Instance::Vst3(p) => p.has_midi_in,
            Instance::Vst2(p) => p.has_midi_in,
            Instance::Ladspa(p) => p.has_midi_in,
        }
    }

    pub fn midi_outputs(&self) -> usize {
        match self {
            Instance::Lv2(lv2) => lv2.plugin.midi_output_names.len(),
            Instance::Clap(p) => p.midi_output_names.len(),
            Instance::Vst3(p) => p.midi_output_names.len(),
            Instance::Vst2(_) | Instance::Ladspa(_) => 0,
        }
    }

    pub fn latency(&self) -> u32 {
        each!(self, p => p.latency())
    }

    pub fn set_parameter(&self, port_index: usize, value: f32) {
        each!(self, p => p.set_parameter(port_index, value));
    }

    pub fn parameter_text(&self, port_index: usize, value: f32) -> Option<String> {
        match self {
            Instance::Clap(p) => p.parameter_text(port_index, value),
            Instance::Vst3(p) => p.parameter_text(port_index, value),
            Instance::Vst2(_) | Instance::Ladspa(_) | Instance::Lv2(_) => None,
        }
    }

    pub fn programs(&self) -> Vec<(u8, String)> {
        match self {
            Instance::Clap(p) => p.programs(),
            _ => Vec::new(),
        }
    }

    pub fn parameters(&self) -> Vec<ParameterValue> {
        each!(self, p => p.get_parameters())
    }

    pub fn port_updates(&self) -> SharedPortUpdates {
        each!(self, p => p.port_updates.clone())
    }

    pub fn reset(&self) {
        each!(self, p => p.reset_state());
    }

    pub fn set_offline(&self, offline: bool) {
        match self {
            Instance::Clap(p) => p.set_offline(offline),
            Instance::Vst3(p) => p.set_offline(offline),
            Instance::Vst2(p) => p.set_offline(offline),
            Instance::Ladspa(_) | Instance::Lv2(_) => {}
        }
    }

    pub fn save_state(&self) -> Option<Vec<u8>> {
        match self {
            Instance::Clap(p) => p.get_state(),
            Instance::Vst3(p) => p.get_state(),
            Instance::Vst2(p) => p.get_state(),
            Instance::Ladspa(_) => None,
            Instance::Lv2(lv2) => {
                let entries = unsafe { lv2.plugin.save_state() }?;
                serde_json::to_vec(&entries).ok()
            }
        }
    }

    pub fn idle(&self) {
        match self {
            Instance::Clap(p) => {
                p.idle();
                if p.needs_restart() {
                    p.restart();
                }
            }
            Instance::Vst3(p) => {
                p.idle();
                if p.needs_restart() {
                    p.restart();
                }
            }
            Instance::Vst2(p) => {
                p.idle();
                if p.needs_restart() {
                    p.restart();
                }
            }
            Instance::Ladspa(_) | Instance::Lv2(_) => {}
        }
    }

    pub fn open_ui(&self, instance_id: u64, title: &str, events: &UiEvents) {
        let opened = unsafe {
            match self {
                Instance::Clap(p) => {
                    crate::clap::ui::open_clap_gui(p.plugin_ptr(), instance_id, title, events);
                    crate::clap::ui::is_gui_open(instance_id)
                }
                Instance::Vst3(p) => {
                    crate::vst3::ui::open_vst3_gui(p.controller_ptr(), instance_id, title, events);
                    crate::vst3::ui::is_gui_open(instance_id)
                }
                Instance::Vst2(p) => {
                    crate::vst2::ui::open_vst2_gui(p.effect_ptr(), instance_id, title, events);
                    crate::vst2::ui::is_gui_open(instance_id)
                }
                Instance::Ladspa(_) => false,
                Instance::Lv2(lv2) => {
                    let values = lv2.plugin.get_parameters().iter().map(|p| (p.port_index, p.value)).collect();
                    crate::lv2::ui::open_plugin_ui(
                        &lv2.plugin.plugin_uri,
                        instance_id,
                        events.clone(),
                        values,
                        lv2.plugin.port_updates.clone(),
                        lv2.mapper.clone(),
                        lv2.plugin.lv2_handle_ptr(),
                        lv2.plugin.extension_data_fn(),
                    );
                    true
                }
            }
        };
        if !opened {
            let message = "the plugin window could not be opened".to_string();
            events.send(UiEvent::Failed { instance_id, message });
        }
    }

    pub fn close_ui(&self, instance_id: u64, events: &UiEvents) {
        match self {
            Instance::Clap(_) => crate::clap::ui::close_clap_gui(instance_id, events),
            Instance::Vst3(_) => crate::vst3::ui::close_vst3_gui(instance_id, events),
            Instance::Vst2(_) => crate::vst2::ui::close_vst2_gui(instance_id, events),
            Instance::Ladspa(_) => {}
            Instance::Lv2(_) => {
                let _ = crate::lv2::ui::close_plugin_ui(instance_id);
            }
        }
    }

    pub unsafe fn process(
        &self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        samples: usize,
        midi: &[RawMidiEvent],
        midi_out: &mut MidiSink,
        time: &BlockTime,
    ) {
        unsafe {
            each!(self, p => FilterProcessor::process_cycle(p, inputs, outputs, samples, midi, midi_out, time));
        }
    }
}

pub fn idle_windows() {
    crate::clap::ui::idle();
    crate::vst3::ui::idle();
    crate::vst2::ui::idle();
}
