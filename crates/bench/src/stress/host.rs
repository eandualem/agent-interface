//! Host and process measurements for the stress test, read in this process
//! from the operating system: no `ps`, `sysctl`, `vm_stat` or `lsof` runs,
//! so the measurements work where starting those programs is not allowed.

#![allow(unsafe_code)]

use std::fs;

/// What the host has left: terminals, memory and swap.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Host {
    /// Nanoseconds of `CLOCK_MONOTONIC` when read.
    pub monotonic_ns: u64,
    /// The most pseudo-terminals the system allows at once.
    pub pty_limit: Option<u64>,
    /// Pseudo-terminal devices present, numbered ones: a conservative count
    /// of those in use.
    pub ptys_used: Option<u64>,
    /// Every pseudo-terminal device node present, the legacy lettered ones
    /// too, where they exist.
    pub pty_nodes: Option<u64>,
    /// Memory free for use without paging anything out, in bytes: free and
    /// inactive pages on macOS, `MemAvailable` on Linux.
    pub available_memory_bytes: Option<u64>,
    /// Pages on the free list alone, in bytes; on macOS these include the
    /// speculative pages.
    pub free_memory_bytes: Option<u64>,
    pub swap_used_bytes: Option<u64>,
    /// The 1-, 5- and 15-minute load averages.
    pub load_average: Option<[f64; 3]>,
    /// macOS memory pressure: 1 is normal, 2 warning, 4 critical.
    pub memory_pressure: Option<u32>,
    /// Running build, compiler and linker processes, `cargo` included, as
    /// its test runs are builds too.
    pub builds: Option<u64>,
    /// Free disk for an unprivileged user where the fixture lives, in bytes;
    /// [`host`] leaves it unread.
    pub disk_free_bytes: Option<u64>,
    /// Whether the app's shell registry, at a path fixed in the product,
    /// exists: an app under test would share it with an installed copy.
    pub shell_registry: bool,
}

impl Host {
    /// Pseudo-terminals still free, when the counts are known, taking the
    /// larger count of those in use.
    pub fn ptys_free(&self) -> Option<u64> {
        let used = self.ptys_used?.max(self.pty_nodes.unwrap_or(0));
        Some(self.pty_limit?.saturating_sub(used))
    }
}

/// One process's resource use.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Process {
    pub pid: u32,
    pub monotonic_ns: u64,
    /// User and system CPU time so far, in seconds.
    pub cpu_s: Option<f64>,
    pub rss_bytes: Option<u64>,
    /// Memory the system charges the process with (macOS only).
    pub footprint_bytes: Option<u64>,
    pub threads: Option<u64>,
    pub fds: Option<u64>,
}

/// Nanoseconds of the host's `CLOCK_MONOTONIC`, which the app's
/// observation receipts use too.
pub fn monotonic_ns() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid, writable `timespec`; the clock exists on
    // every supported system.
    let status = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) };
    if status != 0 {
        return 0;
    }
    time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64
}

/// Reads the host's state now.
pub fn host() -> Host {
    Host {
        monotonic_ns: monotonic_ns(),
        pty_limit: platform::pty_limit(),
        ptys_used: platform::ptys_used(),
        pty_nodes: platform::pty_nodes(),
        available_memory_bytes: platform::memory().map(|(available, _)| available),
        free_memory_bytes: platform::memory().map(|(_, free)| free),
        swap_used_bytes: platform::swap_used(),
        load_average: load_average(),
        memory_pressure: platform::memory_pressure(),
        builds: platform::builds(),
        disk_free_bytes: None,
        shell_registry: std::fs::symlink_metadata(shell_registry()).is_ok(),
    }
}

/// The app's shell registry, which the product keeps at a fixed path that
/// no environment variable moves (`/tmp/agent-interface-UID`).
pub fn shell_registry() -> std::path::PathBuf {
    std::path::PathBuf::from(format!("/tmp/agent-interface-{}", uid()))
}

/// Free disk for an unprivileged user on the file system holding `path`.
pub fn disk_free(path: &std::path::Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is a valid C string and `stats` has room for one
    // `statvfs`.
    let status = unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) };
    if status != 0 {
        return None;
    }
    // SAFETY: the call succeeded and wrote the structure of plain integers.
    let stats = unsafe { stats.assume_init() };
    // `f_bavail` is a `u32` on macOS and already a `u64` on Linux.
    #[allow(clippy::useless_conversion)]
    let available = u64::from(stats.f_bavail);
    Some(available * stats.f_frsize)
}

/// Process names that mean a large build or test run is running.
const BUILD_PROGRAMS: [&str; 9] = [
    "cargo",
    "rustc",
    "zig",
    "clang",
    "cc1",
    "cc1plus",
    "ld",
    "ld64",
    "swift-frontend",
];

/// Whether a process named `name` is part of a build.
fn builds_code(name: &str) -> bool {
    BUILD_PROGRAMS.contains(&name) || name.starts_with("clang-")
}

fn load_average() -> Option<[f64; 3]> {
    let mut load = [0.0; 3];
    // SAFETY: `load` has room for the three values requested.
    let read = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
    (read == 3).then_some(load)
}

/// Reads process `pid`'s resource use now; `None` once it has gone.
pub fn process(pid: u32) -> Option<Process> {
    platform::process(pid)
}

/// When process `pid` started, in microseconds since the Unix epoch on
/// macOS and in clock ticks since boot on Linux: with the process ID, it
/// tells one process from a later one given the same ID.
pub fn started(pid: u32) -> Option<u64> {
    platform::bsd_info(pid).map(|(started, _)| started)
}

/// This process and the processes it descends from, which a count of
/// builds leaves out: the harness may itself run under `cargo`.
fn ancestors() -> &'static [u32] {
    static ANCESTORS: std::sync::OnceLock<Vec<u32>> = std::sync::OnceLock::new();
    ANCESTORS.get_or_init(|| {
        let mut chain = vec![std::process::id()];
        while let Some((_, parent)) = chain.last().and_then(|&pid| platform::bsd_info(pid)) {
            if parent <= 1 || chain.contains(&parent) {
                break;
            }
            chain.push(parent);
        }
        chain
    })
}

/// This process's effective user ID.
pub fn uid() -> u32 {
    // SAFETY: `geteuid` only reads the process's credentials.
    unsafe { libc::geteuid() }
}

/// The executable process `pid` runs, while it runs.
pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
    platform::executable(pid)
}

/// The entries of `directory` named `prefix` and then only digits.
fn numbered(directory: &str, prefix: &str) -> Option<u64> {
    let entries = fs::read_dir(directory).ok()?;
    Some(
        entries
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_name().to_str().is_some_and(|name| {
                    name.strip_prefix(prefix).is_some_and(|rest| {
                        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
                    })
                })
            })
            .count() as u64,
    )
}

#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::{CStr, c_void};
    use std::mem::{MaybeUninit, size_of};

    use super::{Process, numbered};
    use crate::macos::clock::HostTime;

    // `libc` deprecates its declaration in favour of another crate.
    unsafe extern "C" {
        safe fn mach_host_self() -> libc::mach_port_t;
    }

    /// Reads the `sysctl` value `name` into a `T`.
    fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
        let mut value = MaybeUninit::<T>::zeroed();
        let mut size = size_of::<T>();
        // SAFETY: `value` has room for `size` bytes, which `sysctlbyname`
        // writes at most; no new value is set.
        let status = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                value.as_mut_ptr().cast::<c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        // SAFETY: the call succeeded and wrote the whole value; `T` is plain
        // data that zeroed bytes also make valid.
        (status == 0 && size == size_of::<T>()).then(|| unsafe { value.assume_init() })
    }

    pub fn pty_limit() -> Option<u64> {
        sysctl::<libc::c_int>(c"kern.tty.ptmx_max").and_then(|limit| u64::try_from(limit).ok())
    }

    pub fn ptys_used() -> Option<u64> {
        numbered("/dev", "ttys")
    }

    pub fn pty_nodes() -> Option<u64> {
        let entries = std::fs::read_dir("/dev").ok()?;
        Some(
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.len() > 4 && name.starts_with("ttys"))
                })
                .count() as u64,
        )
    }

    /// Available and free memory in bytes.
    pub fn memory() -> Option<(u64, u64)> {
        let mut statistics = MaybeUninit::<libc::vm_statistics64>::zeroed();
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `statistics` has room for `HOST_VM_INFO64_COUNT` integers,
        // the count passed in.
        let status = unsafe {
            libc::host_statistics64(
                mach_host_self(),
                libc::HOST_VM_INFO64,
                statistics.as_mut_ptr().cast(),
                &mut count,
            )
        };
        if status != libc::KERN_SUCCESS {
            return None;
        }
        // SAFETY: the call succeeded; the statistics are plain integers.
        let statistics = unsafe { statistics.assume_init() };
        // SAFETY: `sysconf` only reads a system value.
        let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
        let free = u64::from(statistics.free_count);
        let available = available_pages(free, u64::from(statistics.inactive_count));
        Some((available * page, free * page))
    }

    /// Pages available without paging anything out. The free count already
    /// includes the speculative pages (`mach/vm_statistics.h`), so they are
    /// not added again.
    pub(super) fn available_pages(free: u64, inactive: u64) -> u64 {
        free + inactive
    }

    pub fn swap_used() -> Option<u64> {
        sysctl::<libc::xsw_usage>(c"vm.swapusage").map(|usage| usage.xsu_used)
    }

    pub fn memory_pressure() -> Option<u32> {
        sysctl::<libc::c_int>(c"kern.memorystatus_vm_pressure_level")
            .and_then(|level| u32::try_from(level).ok())
    }

    pub fn builds() -> Option<u64> {
        // SAFETY: a null buffer asks only for the number of processes.
        let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        // No processes at all means the list could not be read.
        let count = usize::try_from(count).ok().filter(|&count| count > 0)?;
        // Room for processes started since.
        let mut pids = vec![0 as libc::pid_t; count + 64];
        let size = libc::c_int::try_from(pids.len() * size_of::<libc::pid_t>()).ok()?;
        // SAFETY: `pids` has room for `size` bytes.
        let listed = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        let listed = usize::try_from(listed)
            .ok()
            .filter(|&listed| listed > 0)?
            .min(pids.len());
        let mut name = [0u8; 64];
        let mut builds = 0;
        let ancestors = super::ancestors();
        for &pid in &pids[..listed] {
            if u32::try_from(pid).is_ok_and(|pid| ancestors.contains(&pid)) {
                continue;
            }
            // SAFETY: `name` has room for the bytes passed.
            let length =
                unsafe { libc::proc_name(pid, name.as_mut_ptr().cast(), name.len() as u32) };
            if let Ok(length) = usize::try_from(length)
                && length > 0
                && super::builds_code(&String::from_utf8_lossy(&name[..length]))
            {
                builds += 1;
            }
        }
        Some(builds)
    }

    pub fn process(pid: u32) -> Option<Process> {
        let id = libc::c_int::try_from(pid).ok()?;
        let mut task = MaybeUninit::<libc::proc_taskinfo>::zeroed();
        let size = size_of::<libc::proc_taskinfo>() as libc::c_int;
        // SAFETY: `task` has room for the `size` bytes requested.
        let read = unsafe {
            libc::proc_pidinfo(
                id,
                libc::PROC_PIDTASKINFO,
                0,
                task.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        // SAFETY: the call wrote the whole structure of plain integers.
        let task = unsafe { task.assume_init() };
        let mut usage = MaybeUninit::<libc::rusage_info_v4>::zeroed();
        // SAFETY: `usage` has room for the version 4 structure requested.
        let status =
            unsafe { libc::proc_pid_rusage(id, libc::RUSAGE_INFO_V4, usage.as_mut_ptr().cast()) };
        let usage = (status == 0).then(|| {
            // SAFETY: the call succeeded and wrote the structure.
            unsafe { usage.assume_init() }
        });
        Some(Process {
            pid,
            monotonic_ns: super::monotonic_ns(),
            // These times are in host clock ticks, not nanoseconds.
            cpu_s: usage.map(|usage| {
                HostTime::from_ticks(usage.ri_user_time + usage.ri_system_time).nanos() as f64 / 1e9
            }),
            rss_bytes: Some(task.pti_resident_size),
            footprint_bytes: usage.map(|usage| usage.ri_phys_footprint),
            threads: u64::try_from(task.pti_threadnum).ok(),
            fds: fds(id),
        })
    }

    pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
        use std::os::unix::ffi::OsStrExt;
        let id = libc::c_int::try_from(pid).ok()?;
        let mut buffer = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: `buffer` has room for the `buffersize` bytes passed.
        let length =
            unsafe { libc::proc_pidpath(id, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
        let length = usize::try_from(length).ok().filter(|&length| length > 0)?;
        Some(std::ffi::OsStr::from_bytes(&buffer[..length]).into())
    }

    /// Process `pid`'s start time, in microseconds since the Unix epoch,
    /// and its parent's process ID.
    pub fn bsd_info(pid: u32) -> Option<(u64, u32)> {
        let id = libc::c_int::try_from(pid).ok()?;
        let mut info = MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: `info` has room for the `size` bytes requested.
        let read = unsafe {
            libc::proc_pidinfo(
                id,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            return None;
        }
        // SAFETY: the call wrote the whole structure of plain integers.
        let info = unsafe { info.assume_init() };
        Some((
            info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
            info.pbi_ppid,
        ))
    }

    /// The number of open file descriptors of process `pid`.
    pub(super) fn fds(pid: libc::c_int) -> Option<u64> {
        let entry = size_of::<libc::proc_fdinfo>();
        let mut entries = 1_024;
        // A list that keeps filling a growing buffer is given up on.
        for _ in 0..8 {
            let mut buffer = vec![0u8; entries * entry];
            let size = libc::c_int::try_from(buffer.len()).ok()?;
            // SAFETY: `buffer` has room for `size` bytes.
            let read = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDLISTFDS,
                    0,
                    buffer.as_mut_ptr().cast(),
                    size,
                )
            };
            if read <= 0 {
                return None;
            }
            // A full buffer may have cut the list short.
            if read < size {
                return Some(read as u64 / entry as u64);
            }
            entries *= 2;
        }
        None
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::fs;

    use super::{Process, numbered};

    fn number(path: &str) -> Option<u64> {
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    pub fn pty_limit() -> Option<u64> {
        number("/proc/sys/kernel/pty/max")
    }

    pub fn ptys_used() -> Option<u64> {
        number("/proc/sys/kernel/pty/nr")
    }

    pub fn pty_nodes() -> Option<u64> {
        None
    }

    fn meminfo(field: &str) -> Option<u64> {
        let text = fs::read_to_string("/proc/meminfo").ok()?;
        let line = text.lines().find(|line| line.starts_with(field))?;
        let kib: u64 = line[field.len()..]
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()?;
        Some(kib * 1024)
    }

    pub fn memory() -> Option<(u64, u64)> {
        Some((meminfo("MemAvailable:")?, meminfo("MemFree:")?))
    }

    pub fn swap_used() -> Option<u64> {
        Some(meminfo("SwapTotal:")?.saturating_sub(meminfo("SwapFree:")?))
    }

    pub fn memory_pressure() -> Option<u32> {
        None
    }

    pub fn builds() -> Option<u64> {
        let entries = fs::read_dir("/proc").ok()?;
        let ancestors = super::ancestors();
        Some(
            entries
                .filter_map(Result::ok)
                .filter(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .and_then(|name| name.parse::<u32>().ok())
                        .is_some_and(|pid| !ancestors.contains(&pid))
                })
                .filter_map(|entry| fs::read_to_string(entry.path().join("comm")).ok())
                .filter(|name| super::builds_code(name.trim()))
                .count() as u64,
        )
    }

    /// Process `pid`'s start time, in clock ticks since boot, and its
    /// parent's process ID.
    pub fn bsd_info(pid: u32) -> Option<(u64, u32)> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        Some((fields.get(19)?.parse().ok()?, fields.get(1)?.parse().ok()?))
    }

    pub fn executable(pid: u32) -> Option<std::path::PathBuf> {
        fs::read_link(format!("/proc/{pid}/exe")).ok()
    }

    pub fn process(pid: u32) -> Option<Process> {
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // Fields after the command, which is in parentheses.
        let fields: Vec<&str> = stat.rsplit_once(')')?.1.split_whitespace().collect();
        // SAFETY: `sysconf` only reads a system value.
        let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) } as f64;
        // SAFETY: as above.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let field = |index: usize| fields.get(index)?.parse::<u64>().ok();
        Some(Process {
            pid,
            monotonic_ns: super::monotonic_ns(),
            cpu_s: Some((field(11)? + field(12)?) as f64 / ticks),
            rss_bytes: field(21).map(|pages| pages * page),
            footprint_bytes: None,
            threads: field(17),
            fds: numbered(&format!("/proc/{pid}/fd"), ""),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_and_host_can_be_read() {
        let host = host();
        assert!(host.monotonic_ns > 0);
        assert!(host.pty_limit.is_some_and(|limit| limit > 0));
        assert!(host.ptys_used.is_some());
        #[cfg(target_os = "macos")]
        assert!(host.pty_nodes >= host.ptys_used);
        assert!(host.available_memory_bytes.is_some_and(|bytes| bytes > 0));
        assert!(host.swap_used_bytes.is_some());
        assert!(
            host.load_average
                .is_some_and(|load| load.iter().all(|value| *value >= 0.0))
        );
        assert!(host.builds.is_some());
        #[cfg(target_os = "macos")]
        assert!(host.memory_pressure.is_some_and(|level| level >= 1));
        assert!(disk_free(std::path::Path::new("/")).is_some_and(|bytes| bytes > 0));
        let me = process(std::process::id()).unwrap();
        assert!(me.rss_bytes.is_some_and(|bytes| bytes > 0));
        assert!(me.threads.is_some_and(|threads| threads >= 1));
        // Standard input, output and error at least.
        assert!(me.fds.is_some_and(|fds| fds >= 3));
        assert!(me.cpu_s.is_some_and(|cpu| cpu >= 0.0));
        let path = executable(std::process::id()).unwrap();
        assert_eq!(
            path.canonicalize().unwrap(),
            std::env::current_exe().unwrap().canonicalize().unwrap()
        );
    }

    #[test]
    fn a_gone_process_reads_as_none() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(process(pid).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn available_memory_counts_speculative_pages_once() {
        // Free pages include the speculative ones; only inactive are added.
        assert_eq!(platform::available_pages(10, 5), 15);
    }

    #[test]
    fn compilers_and_linkers_count_as_builds() {
        for name in [
            "rustc",
            "zig",
            "clang",
            "clang-17",
            "cc1",
            "ld",
            "swift-frontend",
            "cargo",
        ] {
            assert!(builds_code(name), "{name}");
        }
        for name in ["tmux", "cargo-watch", "lldb", "zsh"] {
            assert!(!builds_code(name), "{name}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn more_than_a_thousand_open_files_are_counted() {
        let files: Vec<std::fs::File> = (0..1_100)
            .map_while(|_| std::fs::File::open("/dev/null").ok())
            .collect();
        let pid = libc::c_int::try_from(std::process::id()).unwrap();
        let counted = platform::fds(pid).unwrap();
        assert!(counted >= files.len() as u64, "{counted} < {}", files.len());
        assert!(
            files.len() > 1_024,
            "the open-file limit is too low to test"
        );
    }

    #[test]
    fn a_process_is_known_by_its_start_and_its_ancestors_are_not_builds() {
        let me = std::process::id();
        let first = started(me).unwrap();
        assert_eq!(started(me), Some(first));
        let mut child = std::process::Command::new("sleep")
            .arg("1")
            .spawn()
            .unwrap();
        assert!(started(child.id()).unwrap() >= first);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(started(child.id()), None);
        // The test runs under cargo, which must not count against itself.
        assert!(ancestors().contains(&me));
        assert!(ancestors().len() > 1);
    }

    #[test]
    fn the_monotonic_clock_moves_on() {
        let first = monotonic_ns();
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert!(monotonic_ns() >= first + 4_000_000);
    }
}
