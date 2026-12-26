use super::host::Vst2PluginInstance;
use crate::midi::{MidiSink, RawMidiEvent};
use crate::processor::FilterProcessor;

impl FilterProcessor for Vst2PluginInstance {
    const FORMAT: &'static str = "VST2";

    unsafe fn process_cycle(
        instance: *const Self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        samples: usize,
        midi: &[RawMidiEvent],
        _midi_out: &mut MidiSink,
        time: &crate::tempo::BlockTime,
    ) -> u64 {
        unsafe {
            let instance = &*instance;
            instance.process(inputs, outputs, samples, midi, time);
            0
        }
    }

    fn reset(&self) {
        self.reset_state();
    }
}
