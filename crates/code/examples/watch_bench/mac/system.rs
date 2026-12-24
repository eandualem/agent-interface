//! What the bench asks of the system itself: the time, and what a process and
//! its children have used.

use std::{io, mem, process};

/// Nanoseconds on a clock that is the same in every process.
pub fn now() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is written to during the call alone.
    let failed = unsafe { libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut time) };
    assert_eq!(failed, 0, "{}", io::Error::last_os_error());
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// The processor time of this process, in microseconds.
pub fn own_time() -> Option<u64> {
    time_of(libc::RUSAGE_SELF)
}

/// The same of its children that have ended.
pub fn time_of_children() -> Option<u64> {
    time_of(libc::RUSAGE_CHILDREN)
}

fn time_of(whose: libc::c_int) -> Option<u64> {
    // SAFETY: these are plain numbers, for which zero is a value.
    let mut times: libc::rusage = unsafe { mem::zeroed() };
    // SAFETY: `times` is written to during the call alone.
    let failed = unsafe { libc::getrusage(whose, &mut times) };
    let micros = |time: libc::timeval| time.tv_sec as u64 * 1_000_000 + time.tv_usec as u64;
    (failed == 0).then(|| micros(times.ru_utime) + micros(times.ru_stime))
}

/// The bytes of memory this process has now, as Activity Monitor counts them,
/// and the most it had.
pub fn memory() -> Option<(u64, u64)> {
    // SAFETY: these are plain numbers, for which zero is a value.
    let mut memory: libc::rusage_info_v4 = unsafe { mem::zeroed() };
    // SAFETY: `memory` is what this version of the question is answered with,
    // and it is written to during the call alone.
    let failed = unsafe {
        libc::proc_pid_rusage(
            process::id() as libc::c_int,
            libc::RUSAGE_INFO_V4,
            (&raw mut memory).cast(),
        )
    };
    (failed == 0).then_some((
        memory.ri_phys_footprint,
        memory.ri_lifetime_max_phys_footprint,
    ))
}
