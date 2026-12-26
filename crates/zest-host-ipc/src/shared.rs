use std::cell::UnsafeCell;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::futex;

pub const MAX_FRAMES: usize = 1024;
pub const MAX_CHANNELS: usize = 32;
pub const MAX_EVENTS: usize = 1024;

const MAGIC: u32 = 0x5a48_4f53;
const VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct TimeInfo {
    pub sample_rate: f64,
    pub frame: u64,
    pub bpm: f64,
    pub quarter: f64,
    pub loop_start: f64,
    pub loop_end: f64,
    pub beats_per_bar: u32,
    pub beat_unit: u32,
    pub playing: u32,
    pub recording: u32,
}

impl Default for TimeInfo {
    fn default() -> Self {
        Self {
            sample_rate: 48000.0,
            frame: 0,
            bpm: 120.0,
            quarter: 0.0,
            loop_start: 0.0,
            loop_end: 0.0,
            beats_per_bar: 4,
            beat_unit: 4,
            playing: 0,
            recording: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(C)]
pub struct MidiMessage {
    pub offset: u32,
    pub size: u32,
    pub data: [u8; 4],
    pub id: i32,
    pub amount: f32,
}

impl Default for MidiMessage {
    fn default() -> Self {
        Self { offset: 0, size: 0, data: [0; 4], id: -1, amount: 0.0 }
    }
}

pub const TUNING: u8 = 0xf4;
pub const PANNING: u8 = 0xf5;
pub const BRIGHTNESS: u8 = 0xf6;

impl MidiMessage {
    pub fn new(offset: u32, bytes: &[u8]) -> Self {
        let size = bytes.len().min(3);
        let mut data = [0; 4];
        data[..size].copy_from_slice(&bytes[..size]);
        Self { offset, size: size as u32, data, ..Self::default() }
    }

    pub fn expression(offset: u32, kind: u8, key: u8, id: i32, amount: f32) -> Self {
        Self { offset, size: 0, data: [kind, key, 0, 0], id, amount }
    }

    pub fn with_id(self, id: i32) -> Self {
        Self { id, ..self }
    }

    pub fn bytes(&self) -> &[u8] {
        &self.data[..(self.size as usize).min(3)]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct ParamChange {
    pub offset: u32,
    pub index: u32,
    pub value: f32,
}

#[repr(C)]
pub struct SharedBlock {
    magic: u32,
    version: u32,
    request: AtomicU32,
    response: AtomicU32,
    closing: AtomicU32,
    frames: UnsafeCell<u32>,
    midi_in_count: UnsafeCell<u32>,
    param_count: UnsafeCell<u32>,
    midi_out_count: UnsafeCell<u32>,
    process_ns: UnsafeCell<u32>,
    time: UnsafeCell<TimeInfo>,
    midi_in: UnsafeCell<[MidiMessage; MAX_EVENTS]>,
    params: UnsafeCell<[ParamChange; MAX_EVENTS]>,
    midi_out: UnsafeCell<[MidiMessage; MAX_EVENTS]>,
    inputs: UnsafeCell<[[f32; MAX_FRAMES]; MAX_CHANNELS]>,
    outputs: UnsafeCell<[[f32; MAX_FRAMES]; MAX_CHANNELS]>,
}

pub struct Blob {
    block: *mut SharedBlock,
    fd: OwnedFd,
}

unsafe impl Send for Blob {}
unsafe impl Sync for Blob {}

pub type ServeFn<'a> = dyn FnMut(Work<'_>, &mut dyn FnMut(MidiMessage)) + 'a;

pub struct Work<'a> {
    pub frames: usize,
    pub time: TimeInfo,
    pub midi: &'a [MidiMessage],
    pub params: &'a [ParamChange],
    pub inputs: &'a [[f32; MAX_FRAMES]; MAX_CHANNELS],
    pub outputs: &'a mut [[f32; MAX_FRAMES]; MAX_CHANNELS],
}

fn last_error(what: &str) -> std::io::Error {
    let error = std::io::Error::last_os_error();
    std::io::Error::new(error.kind(), format!("{what}: {error}"))
}

impl Blob {
    pub fn create() -> std::io::Result<Self> {
        let fd = unsafe { libc::memfd_create(c"zest-host".as_ptr(), 0) };
        if fd < 0 {
            return Err(last_error("memfd_create"));
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        if unsafe { libc::ftruncate(fd.as_raw_fd(), std::mem::size_of::<SharedBlock>() as libc::off_t) } != 0 {
            return Err(last_error("ftruncate"));
        }
        let blob = Self::map(fd)?;
        unsafe {
            (*blob.block).magic = MAGIC;
            (*blob.block).version = VERSION;
        }
        Ok(blob)
    }

    pub fn open(fd: OwnedFd) -> std::io::Result<Self> {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<SharedBlock>();
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut stat) } != 0 || (stat.st_size as usize) < size {
            return Err(std::io::Error::other("the shared block has the wrong size"));
        }
        let blob = Self::map(fd)?;
        let (magic, version) = unsafe { ((*blob.block).magic, (*blob.block).version) };
        if (magic, version) != (MAGIC, VERSION) {
            return Err(std::io::Error::other("the shared block is from another version"));
        }
        Ok(blob)
    }

    fn map(fd: OwnedFd) -> std::io::Result<Self> {
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                std::mem::size_of::<SharedBlock>(),
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(last_error("mmap"));
        }
        Ok(Self { block: ptr.cast(), fd })
    }

    pub fn fd(&self) -> i32 {
        self.fd.as_raw_fd()
    }

    fn block(&self) -> &SharedBlock {
        unsafe { &*self.block }
    }

    pub fn close(&self) {
        let block = self.block();
        block.closing.store(1, Ordering::Release);
        block.request.fetch_add(1, Ordering::AcqRel);
        block.response.fetch_add(1 << 31, Ordering::AcqRel);
        futex::wake(&block.request);
        futex::wake(&block.response);
    }

    pub fn is_closing(&self) -> bool {
        self.block().closing.load(Ordering::Acquire) != 0
    }

    pub unsafe fn post(
        &self,
        frames: usize,
        time: &TimeInfo,
        midi: &[MidiMessage],
        params: &[ParamChange],
        inputs: &[&[f32]],
    ) -> u32 {
        let block = self.block();
        let frames = frames.min(MAX_FRAMES);
        let midi = &midi[..midi.len().min(MAX_EVENTS)];
        let params = &params[..params.len().min(MAX_EVENTS)];
        unsafe {
            *block.frames.get() = frames as u32;
            *block.time.get() = *time;
            *block.midi_in_count.get() = midi.len() as u32;
            (&mut *block.midi_in.get())[..midi.len()].copy_from_slice(midi);
            *block.param_count.get() = params.len() as u32;
            (&mut *block.params.get())[..params.len()].copy_from_slice(params);
            let channels = &mut *block.inputs.get();
            for (channel, input) in channels.iter_mut().zip(inputs) {
                let n = input.len().min(frames);
                channel[..n].copy_from_slice(&input[..n]);
                channel[n..frames].fill(0.0);
            }
        }
        let ticket = block.request.load(Ordering::Relaxed).wrapping_add(1);
        block.request.store(ticket, Ordering::Release);
        futex::wake(&block.request);
        ticket
    }

    pub unsafe fn collect(
        &self,
        ticket: u32,
        frames: usize,
        outputs: &mut [&mut [f32]],
        midi_out: &mut dyn FnMut(MidiMessage),
        timeout: Duration,
    ) -> Option<u32> {
        let block = self.block();
        futex::wait_until(&block.response, |now| now == ticket || self.is_closing(), Some(timeout))?;
        if self.is_closing() {
            return None;
        }
        let frames = frames.min(MAX_FRAMES);
        unsafe {
            let channels = &*block.outputs.get();
            for (channel, output) in channels.iter().zip(outputs) {
                let n = output.len().min(frames);
                output[..n].copy_from_slice(&channel[..n]);
            }
            let count = (*block.midi_out_count.get() as usize).min(MAX_EVENTS);
            for message in &(&*block.midi_out.get())[..count] {
                midi_out(*message);
            }
            Some(*block.process_ns.get())
        }
    }

    pub unsafe fn serve(&self, last: u32, work: &mut ServeFn<'_>) -> Option<u32> {
        let block = self.block();
        let ticket = futex::wait_until(&block.request, |now| now != last, None)?;
        if self.is_closing() {
            return None;
        }
        let started = std::time::Instant::now();
        unsafe {
            let midi_count = (*block.midi_in_count.get() as usize).min(MAX_EVENTS);
            let param_count = (*block.param_count.get() as usize).min(MAX_EVENTS);
            let mut sent = 0;
            let midi_out = &mut *block.midi_out.get();
            let mut push = |message: MidiMessage| {
                if let Some(slot) = midi_out.get_mut(sent) {
                    *slot = message;
                    sent += 1;
                }
            };
            work(
                Work {
                    frames: (*block.frames.get() as usize).min(MAX_FRAMES),
                    time: *block.time.get(),
                    midi: &(&*block.midi_in.get())[..midi_count],
                    params: &(&*block.params.get())[..param_count],
                    inputs: &*block.inputs.get(),
                    outputs: &mut *block.outputs.get(),
                },
                &mut push,
            );
            *block.midi_out_count.get() = sent as u32;
            *block.process_ns.get() = started.elapsed().as_nanos().min(u32::MAX as u128) as u32;
        }
        block.response.store(ticket, Ordering::Release);
        futex::wake(&block.response);
        Some(ticket)
    }
}

impl Drop for Blob {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.block.cast(), std::mem::size_of::<SharedBlock>());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn worker(blob: &Arc<Blob>) -> std::thread::JoinHandle<u32> {
        let fd = unsafe { OwnedFd::from_raw_fd(libc::dup(blob.fd())) };
        std::thread::spawn(move || {
            let blob = Blob::open(fd).unwrap();
            let mut last = 0;
            let mut served = 0;
            while let Some(ticket) = unsafe {
                blob.serve(last, &mut |work, midi_out| {
                    let gain = work.params.first().map_or(1.0, |p| p.value);
                    for (output, input) in work.outputs.iter_mut().zip(work.inputs).take(2) {
                        for (o, i) in output[..work.frames].iter_mut().zip(input) {
                            *o = i * gain;
                        }
                    }
                    work.midi.iter().for_each(|m| midi_out(*m));
                })
            } {
                last = ticket;
                served += 1;
            }
            served
        })
    }

    #[test]
    fn a_block_goes_out_and_comes_back() {
        let blob = Arc::new(Blob::create().unwrap());
        let thread = worker(&blob);
        let input: Vec<f32> = (0..128).map(|i| i as f32).collect();
        let (mut left, mut right) = (vec![0.0; 128], vec![0.0; 128]);
        for round in 1..=50 {
            let gain = round as f32;
            let midi = [MidiMessage::new(3, &[0x90, 60, round as u8])];
            let params = [ParamChange { offset: 0, index: 0, value: gain }];
            let ticket = unsafe { blob.post(128, &TimeInfo::default(), &midi, &params, &[&input, &input]) };
            let mut echoed = Vec::new();
            let done = unsafe {
                blob.collect(
                    ticket,
                    128,
                    &mut [&mut left, &mut right],
                    &mut |m| echoed.push(m),
                    Duration::from_secs(2),
                )
            };
            assert!(done.is_some());
            assert_eq!(left[7], 7.0 * gain);
            assert_eq!(right[127], 127.0 * gain);
            assert_eq!(echoed, midi);
        }
        blob.close();
        assert_eq!(thread.join().unwrap(), 50);
    }

    #[test]
    fn a_silent_process_times_out_and_a_closed_one_ends_the_wait() {
        let blob = Blob::create().unwrap();
        let ticket = unsafe { blob.post(64, &TimeInfo::default(), &[], &[], &[]) };
        let wait = |timeout| unsafe { blob.collect(ticket, 64, &mut [], &mut |_| {}, timeout) };
        assert_eq!(wait(Duration::from_millis(5)), None);
        blob.close();
        assert_eq!(wait(Duration::from_secs(60)), None);
    }

    #[test]
    fn a_foreign_file_is_refused() {
        let fd = unsafe { OwnedFd::from_raw_fd(libc::memfd_create(c"other".as_ptr(), 0)) };
        assert!(Blob::open(fd).is_err());
    }
}
