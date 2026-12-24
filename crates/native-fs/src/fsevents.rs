//! What changes below a few folders on a Mac, as FSEvents tells it.
//!
//! A [`Stream`] names files and folders and reads none of them. It tells
//! everything below its roots but for a few folders the system can leave out, so
//! most of what Git ignores is for the caller to drop. Of several changes to one
//! path it may tell one, without their order. What another machine writes on a
//! network folder it does not tell.

use std::{
    ffi::{CStr, OsStr, c_char, c_void},
    io,
    os::unix::ffi::OsStrExt as _,
    panic::{self, AssertUnwindSafe},
    path::Path,
    ptr::NonNull,
    slice,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2_core_foundation::{CFArray, CFRetained, CFString};
use objc2_core_services as fs;

#[cfg(test)]
mod tests;

/// Single files and not only their folders, the first change at once and not
/// after the latency, and a word when a root itself goes away.
const FLAGS: u32 = fs::kFSEventStreamCreateFlagFileEvents
    | fs::kFSEventStreamCreateFlagNoDefer
    | fs::kFSEventStreamCreateFlagWatchRoot;

/// The most folders the system leaves out of one stream.
pub const EXCLUDED_MOST: usize = 8;

/// What is said of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// The file or folder may have changed, or be there no more.
    Changed,
    /// Changes were dropped or run together: everything below the path counts
    /// as changed. The path can lie above the roots, up to `/`.
    Lost,
    /// This root, or a folder above it, was moved, deleted or replaced. The
    /// stream may go on in a new folder at the same path, but the system does not
    /// promise it. Start another one, and count everything below the root as
    /// changed.
    Root,
}

impl What {
    fn of(flags: fs::FSEventStreamEventFlags) -> Self {
        const LOST: u32 = fs::kFSEventStreamEventFlagMustScanSubDirs
            | fs::kFSEventStreamEventFlagUserDropped
            | fs::kFSEventStreamEventFlagKernelDropped;
        if flags & fs::kFSEventStreamEventFlagRootChanged != 0 {
            Self::Root
        } else if flags & LOST != 0 {
            Self::Lost
        } else {
            Self::Changed
        }
    }
}

/// One word from the system. The path is whole and without links, so the roots
/// have to be too if the two are compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event<'a> {
    /// The file or folder.
    pub path: &'a Path,
    /// What is said of it.
    pub what: What,
    /// Whether it is said of a folder, also of one that is there no more. Where
    /// a folder and a file or link took each other's place, the path may be told
    /// twice in a row, once as each.
    pub folder: bool,
}

/// What `flags` say was at a path: a folder or not, or one after the other.
fn kinds(flags: fs::FSEventStreamEventFlags) -> impl Iterator<Item = bool> {
    const FILE: u32 =
        fs::kFSEventStreamEventFlagItemIsFile | fs::kFSEventStreamEventFlagItemIsSymlink;
    let folder = flags & fs::kFSEventStreamEventFlagItemIsDir != 0;
    let file = flags & FILE != 0 || !folder;
    let kinds = [file.then_some(false), folder.then_some(true)];
    kinds.into_iter().flatten()
}

type Told = Box<dyn FnMut(Event<'_>) + Send>;

/// What the system holds for the callback and frees with the stream.
struct Context {
    /// None once it has panicked.
    told: Option<Told>,
    ended: Arc<AtomicBool>,
}

/// Tells what changes until it is dropped.
///
/// A drop never waits, so it may also happen inside a call. A call that runs
/// meanwhile goes on to its end, and at most that one is still made.
pub struct Stream {
    // Taken out on drop alone.
    held: Option<Held>,
    queue: DispatchRetained<DispatchQueue>,
    ended: Arc<AtomicBool>,
}

impl Stream {
    /// Tell what changes below `roots` from now on, but nothing below the
    /// `excluded` folders, [`EXCLUDED_MOST`] at most. `told` is called on a
    /// thread of the system, one call after another, and maybe before this
    /// returns. Should it panic it is dropped and not called again.
    ///
    /// With a `latency` changes are gathered for that long before they are
    /// told. This asks a system service, so not on the interface's thread.
    pub fn start(
        roots: &[&Path],
        excluded: &[&Path],
        latency: Duration,
        told: impl FnMut(Event<'_>) + Send + 'static,
    ) -> io::Result<Self> {
        let wrong = |what| io::Error::new(io::ErrorKind::InvalidInput, what);
        if roots.is_empty() || excluded.len() > EXCLUDED_MOST {
            return Err(wrong("no folder, or too many left out"));
        }
        let roots = strings(roots).ok_or_else(|| wrong("a folder not in UTF-8"))?;
        let left_out = strings(excluded).ok_or_else(|| wrong("a folder not in UTF-8"))?;
        let queue = DispatchQueue::new("agent-interface.fsevents", DispatchQueueAttr::SERIAL);
        let ended = Arc::new(AtomicBool::new(false));
        let info = Box::into_raw(Box::new(Context {
            told: Some(Box::new(told)),
            ended: Arc::clone(&ended),
        }));
        let mut context = fs::FSEventStreamContext {
            version: 0,
            info: info.cast(),
            retain: None,
            release: Some(release),
            copyDescription: None,
        };
        // SAFETY: `context` is copied during the call, `roots` holds strings,
        // and `callback` takes `info` for the `Context` it is.
        let stream = unsafe {
            fs::FSEventStreamCreate(
                None,
                Some(callback),
                &mut context,
                roots.as_opaque(),
                fs::kFSEventStreamEventIdSinceNow,
                latency.as_secs_f64(),
                FLAGS,
            )
        };
        if stream.is_null() {
            // The system may have called `release` with `info` by now, as macOS 27.3
            // does, so it is not ours to free. Where it has not, one closure leaks,
            // which is harmless where a second free is not.
            return Err(io::Error::other("the system made no stream of changes"));
        }
        // SAFETY: the stream was just made and is on no queue yet.
        unsafe { fs::FSEventStreamSetDispatchQueue(stream, Some(&queue)) };
        // SAFETY: the stream is valid and on a queue, and `left_out` holds strings.
        let started = unsafe {
            (excluded.is_empty()
                || fs::FSEventStreamSetExclusionPaths(stream, left_out.as_opaque()))
                && fs::FSEventStreamStart(stream)
        };
        let stream = Self {
            held: Some(Held { stream, started }),
            queue,
            ended,
        };
        if started {
            Ok(stream)
        } else {
            Err(io::Error::other("the system tells no changes"))
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
        if let Some(held) = self.held.take() {
            // After the call that may run now, and never beside one.
            self.queue.exec_async(move || drop(held));
        }
    }
}

/// The paths as the system takes them. None if one is not in UTF-8.
fn strings(paths: &[&Path]) -> Option<CFRetained<CFArray<CFString>>> {
    let paths: Option<Vec<_>> = paths
        .iter()
        .map(|path| path.to_str().map(CFString::from_str))
        .collect();
    Some(CFArray::from_retained_objects(&paths?))
}

/// A stream that is on its queue. Its end belongs on that queue.
struct Held {
    stream: fs::FSEventStreamRef,
    started: bool,
}

// SAFETY: it goes to its queue once, to be ended there, and nobody uses it here
// afterwards. What the system holds for it, a `Context`, can be sent.
unsafe impl Send for Held {}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: the one reference to a valid stream, which is given back last.
        // It is stopped only if it was started, and it is on a queue, as
        // `FSEventStreamInvalidate` asks. No call runs, as calls come on the
        // same queue.
        unsafe {
            if self.started {
                fs::FSEventStreamStop(self.stream);
            }
            fs::FSEventStreamInvalidate(self.stream);
            fs::FSEventStreamRelease(self.stream);
        }
    }
}

/// Called by the system when the last reference to a stream is gone, and maybe for
/// one that it began and did not make.
unsafe extern "C-unwind" fn release(info: *const c_void) {
    // SAFETY: `info` came from `Box::into_raw` in `Stream::start`, and the
    // system calls this once.
    drop(unsafe { Box::from_raw(info.cast::<Context>().cast_mut()) });
}

unsafe extern "C-unwind" fn callback(
    _: fs::ConstFSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: NonNull<c_void>,
    flags: NonNull<fs::FSEventStreamEventFlags>,
    _: NonNull<fs::FSEventStreamEventId>,
) {
    // SAFETY: `info` is the `Context` until `release`. Calls come one after
    // another on a serial queue, so nobody else has it now.
    let context = unsafe { &mut *info.cast::<Context>() };
    // SAFETY: without `UseCFTypes` these are `count` C strings, and as many
    // flags, all valid until this returns.
    let (paths, flags) = unsafe {
        (
            slice::from_raw_parts(paths.cast::<*const c_char>().as_ptr(), count),
            slice::from_raw_parts(flags.as_ptr(), count),
        )
    };
    let Some(mut told) = context.told.take() else {
        return;
    };
    let ended = &context.ended;
    // A panic must not reach the system. `told` is then dropped, so who waits at
    // the other end of its channel learns that nothing more will come.
    let whole = panic::catch_unwind(AssertUnwindSafe(move || {
        for (&path, &flags) in paths.iter().zip(flags) {
            // SAFETY: one of the C strings above.
            let path = unsafe { CStr::from_ptr(path) };
            for folder in kinds(flags) {
                // Before each call, so that one at most comes after the end.
                if ended.load(Ordering::Acquire) {
                    return told;
                }
                told(Event {
                    path: Path::new(OsStr::from_bytes(path.to_bytes())),
                    what: What::of(flags),
                    folder,
                });
            }
        }
        told
    }));
    context.told = whole.ok();
}
