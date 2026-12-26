use std::cell::UnsafeCell;

use crate::midi::{MidiSink, RawMidiEvent};
use crate::tempo::BlockTime;

pub const MAX_BLOCK: usize = 8192;

pub struct RtZone<T>(UnsafeCell<T>);

impl<T> RtZone<T> {
    pub fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    pub fn get(&self) -> *mut T {
        self.0.get()
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut()
    }
}

pub trait FilterProcessor {
    const FORMAT: &'static str;

    unsafe fn process_cycle(
        instance: *const Self,
        inputs: &[&[f32]],
        outputs: &mut [&mut [f32]],
        samples: usize,
        midi: &[RawMidiEvent],
        midi_out: &mut MidiSink,
        time: &BlockTime,
    ) -> u64;

    fn reset(&self);
}
