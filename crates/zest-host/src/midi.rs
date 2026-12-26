pub const MIDI_OUT_CAPACITY: usize = 32 * 1024;

pub const MAX_MIDI_EVENTS: usize = 256;

const RECORD_HEADER: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RawMidiEvent {
    pub offset: u32,
    pub data: [u8; 3],
    pub size: u8,
    pub id: i32,
    pub amount: f32,
}

pub const TUNING: u8 = 0xf4;
pub const PANNING: u8 = 0xf5;
pub const BRIGHTNESS: u8 = 0xf6;

impl RawMidiEvent {
    pub const EMPTY: RawMidiEvent = RawMidiEvent {
        offset: 0,
        data: [0; 3],
        size: 0,
        id: -1,
        amount: 0.0,
    };

    pub fn expression(&self) -> Option<(u8, u8, f32)> {
        (self.size == 0 && matches!(self.data[0], TUNING | PANNING | BRIGHTNESS)).then_some((self.data[0], self.data[1], self.amount))
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data[..(self.size as usize).min(self.data.len())]
    }
}

pub fn changes_program(events: &[RawMidiEvent]) -> bool {
    events.iter().any(|event| event.size >= 2 && event.data[0] & 0xf0 == 0xc0)
}

struct PortEvents {
    buf: Box<[u8]>,
    len: usize,
    last_offset: u32,
}

impl PortEvents {
    fn new(capacity: usize) -> Self {
        Self {
            buf: vec![0; capacity].into_boxed_slice(),
            len: 0,
            last_offset: 0,
        }
    }

    fn clear(&mut self) {
        self.len = 0;
        self.last_offset = 0;
    }

    fn push(&mut self, offset: u32, data: &[u8]) -> bool {
        if data.is_empty() {
            return true;
        }
        let size = RECORD_HEADER + data.len();
        if size > self.buf.len() - self.len {
            return false;
        }
        let offset = offset.max(self.last_offset);
        let record = &mut self.buf[self.len..self.len + size];
        record[..4].copy_from_slice(&offset.to_ne_bytes());
        record[4..8].copy_from_slice(&(data.len() as u32).to_ne_bytes());
        record[8..].copy_from_slice(data);
        self.len += size;
        self.last_offset = offset;
        true
    }
}

pub struct MidiEvents<'a>(&'a [u8]);

impl<'a> Iterator for MidiEvents<'a> {
    type Item = (u32, &'a [u8]);

    fn next(&mut self) -> Option<Self::Item> {
        let (header, rest) = self.0.split_at_checked(RECORD_HEADER)?;
        let offset = u32::from_ne_bytes(header[..4].try_into().ok()?);
        let len = u32::from_ne_bytes(header[4..].try_into().ok()?) as usize;
        let (data, rest) = rest.split_at_checked(len)?;
        self.0 = rest;
        Some((offset, data))
    }
}

pub struct MidiSink {
    outs: Vec<PortEvents>,
    block_start: u32,
    block_len: u32,
}

impl MidiSink {
    pub fn new(ports: usize) -> Self {
        Self {
            outs: (0..ports).map(|_| PortEvents::new(MIDI_OUT_CAPACITY)).collect(),
            block_start: 0,
            block_len: 0,
        }
    }

    pub fn port_count(&self) -> usize {
        self.outs.len()
    }

    pub fn begin_cycle(&mut self) {
        for o in &mut self.outs {
            o.clear();
        }
    }

    pub fn set_block(&mut self, start: usize, len: usize) {
        self.block_start = start as u32;
        self.block_len = len as u32;
    }

    pub fn push(&mut self, port: usize, frame: u32, data: &[u8]) {
        let frame = frame.min(self.block_len.saturating_sub(1));
        if let Some(o) = self.outs.get_mut(port) {
            o.push(self.block_start + frame, data);
        }
    }

    pub fn thru(&mut self, events: &[RawMidiEvent]) {
        for e in events {
            self.push(0, e.offset, e.bytes());
        }
    }

    pub fn events(&self, port: usize) -> MidiEvents<'_> {
        MidiEvents(self.outs.get(port).map_or(&[], |o| &o.buf[..o.len]))
    }

    pub fn is_silent(&self) -> bool {
        self.outs.iter().all(|o| o.len == 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_changes_are_noticed() {
        let event = |data, size| RawMidiEvent { data, size, ..RawMidiEvent::EMPTY };
        assert!(changes_program(&[event([0x90, 60, 100], 3), event([0xc3, 5, 0], 2)]));
        assert!(!changes_program(&[event([0xb0, 0xc0, 1], 3), event([0xc0, 0, 0], 0)]));
    }

    fn events(sink: &MidiSink, port: usize) -> Vec<(u32, Vec<u8>)> {
        sink.events(port).map(|(offset, data)| (offset, data.to_vec())).collect()
    }

    #[test]
    fn events_come_back_in_order_with_any_length() {
        let mut port = PortEvents::new(256);
        assert!(port.push(5, &[0x90, 60, 100]));
        assert!(port.push(9, &[0xF0, 1, 2, 3, 4, 5, 0xF7]));
        assert!(port.push(2, &[0x80, 60, 0]));
        assert!(port.push(9, &[]));
        let read: Vec<_> = MidiEvents(&port.buf[..port.len]).map(|(o, d)| (o, d.to_vec())).collect();
        assert_eq!(
            read,
            vec![
                (5, vec![0x90, 60, 100]),
                (9, vec![0xF0, 1, 2, 3, 4, 5, 0xF7]),
                (9, vec![0x80, 60, 0]),
            ]
        );
    }

    #[test]
    fn events_are_dropped_when_the_port_is_full() {
        let mut port = PortEvents::new(RECORD_HEADER + 3);
        assert!(port.push(0, &[0x90, 60, 100]));
        assert!(!port.push(1, &[0x90, 61, 100]));
        assert_eq!(MidiEvents(&port.buf[..port.len]).count(), 1);
    }

    #[test]
    fn blocks_are_rebased_and_ports_kept_apart() {
        let mut sink = MidiSink::new(2);
        sink.begin_cycle();
        assert!(sink.is_silent());
        sink.set_block(0, 64);
        sink.push(1, 10, &[0x90, 60, 100]);
        sink.set_block(64, 32);
        sink.push(1, 3, &[0x80, 60, 0]);
        sink.push(0, 500, &[0xB0, 7, 1]);
        sink.push(2, 0, &[0x90, 1, 1]);
        assert_eq!(events(&sink, 0), vec![(95, vec![0xB0, 7, 1])]);
        assert_eq!(events(&sink, 1), vec![(10, vec![0x90, 60, 100]), (67, vec![0x80, 60, 0])]);
        assert!(!sink.is_silent());
        sink.begin_cycle();
        assert!(events(&sink, 1).is_empty());
    }

    #[test]
    fn thru_goes_to_the_first_port() {
        let mut sink = MidiSink::new(2);
        sink.begin_cycle();
        sink.set_block(0, 128);
        sink.thru(&[RawMidiEvent { offset: 4, data: [0xC0, 3, 0], size: 2, ..RawMidiEvent::EMPTY }]);
        assert_eq!(events(&sink, 0), vec![(4, vec![0xC0, 3])]);
        assert!(events(&sink, 1).is_empty());
    }
}
