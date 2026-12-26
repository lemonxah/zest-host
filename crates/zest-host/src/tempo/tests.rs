use super::*;

fn meter(bpm: f64, beats_per_bar: u32, beat_unit: u32) -> Meter {
    Meter {
        bpm,
        beats_per_bar,
        beat_unit,
    }
}

#[test]
fn sanitizing_clamps_tempo_and_signature() {
    assert_eq!(meter(5000.0, 0, 3).sanitized(), meter(MAX_BPM, 1, 4));
    assert_eq!(meter(f64::NAN, 7, 8).sanitized(), meter(DEFAULT_BPM, 7, 8));
}

#[test]
fn position_in_four_four() {
    let t = BlockTime::at(48000 * 3, 48000.0, meter(120.0, 4, 4));
    assert_eq!(t.seconds(), 3.0);
    assert_eq!(t.quarters(), 6.0);
    assert_eq!(t.bar(), 1);
    assert_eq!(t.bar_start_quarters(), 4.0);
    assert_eq!(t.bar_beat(), 2.0);
    assert_eq!(t.beats(), 6.0);
    assert_eq!(t.unit_bpm(), 120.0);
    assert!(t.playing);
}

#[test]
fn position_in_six_eight_counts_eighths() {
    let t = BlockTime::at(44100 * 2, 44100.0, meter(90.0, 6, 8));
    assert_eq!(t.quarters_per_bar(), 3.0);
    assert_eq!(t.quarters(), 3.0);
    assert_eq!(t.bar(), 1);
    assert_eq!(t.bar_beat(), 0.0);
    assert_eq!(t.beats(), 6.0);
    assert_eq!(t.unit_bpm(), 180.0);
}

#[test]
fn advancing_moves_only_the_frame() {
    let t = BlockTime::at(100, 48000.0, meter(140.0, 3, 4));
    let later = t.advanced(256);
    assert_eq!(later.frame, 356);
    assert_eq!(later.bpm, 140.0);
    assert_eq!(later.beats_per_bar, 3);
}

#[test]
fn bad_sample_rate_falls_back() {
    assert_eq!(BlockTime::at(0, 0.0, Meter::default()).sample_rate, 48000.0);
}
