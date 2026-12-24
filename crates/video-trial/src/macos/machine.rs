//! What the whole machine and single processes use.

use std::{mem::MaybeUninit, sync::OnceLock, time::Duration};

// `libc` deprecates its declarations of these in favour of another crate.
unsafe extern "C" {
    safe fn mach_host_self() -> libc::mach_port_t;
    fn mach_timebase_info(info: *mut Timebase) -> libc::c_int;
}

#[repr(C)]
struct Timebase {
    numer: u32,
    denom: u32,
}

/// The time all cores together spent on each state, in ticks.
#[derive(Clone, Copy)]
pub struct Ticks([u32; libc::CPU_STATE_MAX as usize]);

impl Ticks {
    pub fn now() -> Option<Self> {
        let mut load = MaybeUninit::<libc::host_cpu_load_info>::zeroed();
        let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
        // SAFETY: `load` has room for the `count` integers passed in.
        let status = unsafe {
            libc::host_statistics64(
                mach_host_self(),
                libc::HOST_CPU_LOAD_INFO,
                load.as_mut_ptr().cast(),
                &mut count,
            )
        };
        // SAFETY: the call succeeded; plain integers, valid also as zeroes.
        (status == libc::KERN_SUCCESS).then(|| Self(unsafe { load.assume_init() }.cpu_ticks))
    }

    /// How busy the machine was from `before` until now, in hundredths of
    /// one core.
    pub fn busy_since(before: Self) -> Option<f64> {
        let now = Self::now()?;
        let mut spent = [0.0; libc::CPU_STATE_MAX as usize];
        for (spent, (now, before)) in spent.iter_mut().zip(now.0.into_iter().zip(before.0)) {
            // The counters are 32 bits wide and start over after some weeks.
            *spent = f64::from(now.wrapping_sub(before));
        }
        let all: f64 = spent.iter().sum();
        let cores = std::thread::available_parallelism().ok()?.get() as f64;
        let idle = spent[libc::CPU_STATE_IDLE as usize];
        (all > 0.0).then(|| (all - idle) / all * cores * 100.0)
    }
}

/// What one process has used so far.
#[derive(Clone, Copy)]
pub struct Usage {
    pub cpu: Duration,
    /// Its memory now as Activity Monitor counts it, in bytes.
    pub memory: u64,
}

impl Usage {
    pub fn of(process: i32) -> Option<Self> {
        let mut usage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: `usage` has room for the version 4 structure asked for.
        let status = unsafe {
            libc::proc_pid_rusage(process, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast())
        };
        if status != 0 {
            return None;
        }
        // SAFETY: the call succeeded; plain integers, valid also as zeroes.
        let usage = unsafe { usage.assume_init() };
        Some(Self {
            cpu: from_ticks(usage.ri_user_time + usage.ri_system_time),
            memory: usage.ri_phys_footprint,
        })
    }
}

/// A process's times come in ticks of the host's clock.
fn from_ticks(ticks: u64) -> Duration {
    static TIMEBASE: OnceLock<(u32, u32)> = OnceLock::new();
    let (numer, denom) = *TIMEBASE.get_or_init(|| {
        let mut info = Timebase { numer: 0, denom: 0 };
        // SAFETY: `info` is a writable `mach_timebase_info_data_t`.
        let status = unsafe { mach_timebase_info(&mut info) };
        assert!(status == 0 && info.denom > 0, "the host clock's unit");
        (info.numer, info.denom)
    });
    let nanoseconds = u128::from(ticks) * u128::from(numer) / u128::from(denom);
    Duration::from_nanos(u64::try_from(nanoseconds).unwrap_or(u64::MAX))
}
