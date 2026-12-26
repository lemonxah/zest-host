use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

const SPIN: u32 = 200;

fn wait_once(word: &AtomicU32, seen: u32, timeout: Option<Duration>) {
    let spec = timeout.map(|t| libc::timespec {
        tv_sec: t.as_secs() as libc::time_t,
        tv_nsec: t.subsec_nanos() as libc::c_long,
    });
    let spec_ptr = spec.as_ref().map_or(std::ptr::null(), |s| s as *const libc::timespec);
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word.as_ptr(),
            libc::FUTEX_WAIT,
            seen,
            spec_ptr,
            std::ptr::null::<u32>(),
            0u32,
        );
    }
}

pub fn wake(word: &AtomicU32) {
    unsafe {
        libc::syscall(
            libc::SYS_futex,
            word.as_ptr(),
            libc::FUTEX_WAKE,
            i32::MAX,
            std::ptr::null::<libc::timespec>(),
            std::ptr::null::<u32>(),
            0u32,
        );
    }
}

pub fn wait_until(word: &AtomicU32, wanted: impl Fn(u32) -> bool, timeout: Option<Duration>) -> Option<u32> {
    for _ in 0..SPIN {
        let now = word.load(Ordering::Acquire);
        if wanted(now) {
            return Some(now);
        }
        std::hint::spin_loop();
    }
    let deadline = timeout.map(|t| Instant::now() + t);
    loop {
        let now = word.load(Ordering::Acquire);
        if wanted(now) {
            return Some(now);
        }
        let left = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return None;
                }
                Some(left)
            }
            None => None,
        };
        wait_once(word, now, left);
    }
}
