use serde::{Deserialize, Serialize};

pub const MIN_BPM: f64 = 20.0;
pub const MAX_BPM: f64 = 400.0;
pub const DEFAULT_BPM: f64 = 120.0;
pub const MAX_BEATS_PER_BAR: u32 = 32;
pub const BEAT_UNITS: [u32; 6] = [1, 2, 4, 8, 16, 32];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Meter {
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub beat_unit: u32,
}

impl Default for Meter {
    fn default() -> Self {
        Self {
            bpm: DEFAULT_BPM,
            beats_per_bar: 4,
            beat_unit: 4,
        }
    }
}

impl Meter {
    pub fn sanitized(self) -> Self {
        Self {
            bpm: if self.bpm.is_finite() {
                self.bpm.clamp(MIN_BPM, MAX_BPM)
            } else {
                DEFAULT_BPM
            },
            beats_per_bar: self.beats_per_bar.clamp(1, MAX_BEATS_PER_BAR),
            beat_unit: if BEAT_UNITS.contains(&self.beat_unit) {
                self.beat_unit
            } else {
                4
            },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transport {
    pub frame: u64,
    pub playing: bool,
    pub beat: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockTime {
    pub sample_rate: f64,
    pub frame: u64,
    pub bpm: f64,
    pub beats_per_bar: u32,
    pub beat_unit: u32,
    pub playing: bool,
    pub recording: bool,
    pub loop_quarters: Option<(f64, f64)>,
    pub quarter_offset: f64,
}

impl Default for BlockTime {
    fn default() -> Self {
        Self::at(0, 48000.0, Meter::default())
    }
}

impl BlockTime {
    pub fn at(frame: u64, sample_rate: f64, meter: Meter) -> Self {
        let meter = meter.sanitized();
        Self {
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 {
                sample_rate
            } else {
                48000.0
            },
            frame,
            bpm: meter.bpm,
            beats_per_bar: meter.beats_per_bar,
            beat_unit: meter.beat_unit,
            playing: true,
            recording: false,
            loop_quarters: None,
            quarter_offset: 0.0,
        }
    }

    pub fn following(self, transport: Transport) -> Self {
        let moved = Self { frame: transport.frame, playing: transport.playing, quarter_offset: 0.0, ..self };
        let quarter_offset = match transport.beat {
            Some(beat) => beat / moved.unit_beats_per_quarter() - moved.quarters(),
            None => 0.0,
        };
        Self { quarter_offset, ..moved }
    }

    pub fn advanced(self, frames: usize) -> Self {
        if !self.playing {
            return self;
        }
        Self {
            frame: self.frame.wrapping_add(frames as u64),
            ..self
        }
    }

    pub fn seconds(&self) -> f64 {
        self.frame as f64 / self.sample_rate
    }

    pub fn quarters(&self) -> f64 {
        self.seconds() * self.bpm / 60.0 + self.quarter_offset
    }

    pub fn quarters_per_bar(&self) -> f64 {
        self.beats_per_bar as f64 * 4.0 / self.beat_unit as f64
    }

    pub fn bar(&self) -> i64 {
        (self.quarters() / self.quarters_per_bar()).floor() as i64
    }

    pub fn bar_start_quarters(&self) -> f64 {
        self.bar() as f64 * self.quarters_per_bar()
    }

    pub fn unit_beats_per_quarter(&self) -> f64 {
        self.beat_unit as f64 / 4.0
    }

    pub fn beats(&self) -> f64 {
        self.quarters() * self.unit_beats_per_quarter()
    }

    pub fn bar_beat(&self) -> f64 {
        ((self.quarters() - self.bar_start_quarters()) * self.unit_beats_per_quarter())
            .clamp(0.0, self.beats_per_bar as f64)
    }

    pub fn unit_bpm(&self) -> f64 {
        self.bpm * self.unit_beats_per_quarter()
    }
}

#[cfg(test)]
mod tests;
