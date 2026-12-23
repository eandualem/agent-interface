//! Hands AVFoundation the ranges it asks for. Each request is read on a
//! thread of its own, so the index at the end of a file is not kept waiting
//! by a long read from its start; the answers go back on one queue, a piece
//! at a time, so a reader is never further ahead than one piece.

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicU64, Ordering},
};

use dispatch2::{DispatchQueue, DispatchRetained};
use objc2::{AnyThread, DefinedClass, Message, define_class, msg_send, rc::Retained};
use objc2_av_foundation::{
    AVAssetResourceLoader, AVAssetResourceLoaderDelegate, AVAssetResourceLoadingRequest,
};
use objc2_foundation::{NSData, NSError, NSObject, NSObjectProtocol, NSString};

use crate::Bytes;

/// The next read's number, over all videos.
static NEXT: AtomicU64 = AtomicU64::new(1);

/// A request on its way between threads.
struct Request(Retained<AVAssetResourceLoadingRequest>);

// SAFETY: the request is only asked and answered on the loader's one queue;
// other threads hold and release it.
unsafe impl Send for Request {}
// SAFETY: as above.
unsafe impl Sync for Request {}

/// The reads that run.
#[derive(Default)]
struct Reads {
    /// Nothing may begin any more.
    closed: bool,
    by: Vec<(u64, Request)>,
}

type Running = Arc<Mutex<Reads>>;

pub(super) struct State {
    bytes: Arc<dyn Bytes>,
    pub(super) queue: DispatchRetained<DispatchQueue>,
    calls: Arc<AtomicU64>,
    running: Running,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `Loader` does not
    // implement `Drop`.
    #[unsafe(super(NSObject))]
    #[ivars = State]
    pub(super) struct Loader;

    unsafe impl NSObjectProtocol for Loader {}

    unsafe impl AVAssetResourceLoaderDelegate for Loader {
        #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
        fn asked(
            &self,
            _loader: &AVAssetResourceLoader,
            request: &AVAssetResourceLoadingRequest,
        ) -> bool {
            self.ivars().calls.fetch_add(1, Ordering::Relaxed);
            self.answer(request)
        }

        #[unsafe(method(resourceLoader:didCancelLoadingRequest:))]
        fn cancelled(
            &self,
            _loader: &AVAssetResourceLoader,
            request: &AVAssetResourceLoadingRequest,
        ) {
            self.ivars().calls.fetch_add(1, Ordering::Relaxed);
            let running = locked(&self.ivars().running);
            if let Some((id, _)) = running.by.iter().find(|(_, own)| *own.0 == *request) {
                self.ivars().bytes.cancel(*id);
            }
        }
    }
);

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Loader {
    pub(super) fn new(bytes: Arc<dyn Bytes>, calls: Arc<AtomicU64>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(State {
            bytes,
            queue: DispatchQueue::new("agent-interface.video", None),
            calls,
            running: Arc::default(),
        });
        // SAFETY: `init` is NSObject's designated initialiser.
        unsafe { msg_send![super(this), init] }
    }

    /// End every read and begin no other. What was already handed on stays
    /// with the system.
    pub(super) fn cancel(&self) {
        let mut running = locked(&self.ivars().running);
        running.closed = true;
        for (id, _) in &running.by {
            self.ivars().bytes.cancel(*id);
        }
    }

    /// Whether the request is taken. Runs on the queue.
    fn answer(&self, request: &AVAssetResourceLoadingRequest) -> bool {
        let state = self.ivars();
        let size = state.bytes.size();
        // SAFETY: the request was handed to this queue to be answered.
        let range = unsafe {
            if let Some(about) = request.contentInformationRequest() {
                let kind = match state.bytes.media_type() {
                    "video/webm" => "org.webmproject.webm",
                    _ => "public.mpeg-4",
                };
                about.setContentType(Some(&NSString::from_str(kind)));
                about.setContentLength(size as i64);
                about.setByteRangeAccessSupported(true);
            }
            request.dataRequest().map(|data| {
                let end = if data.requestsAllDataToEndOfResource() {
                    size
                } else {
                    (data.requestedOffset() as u64)
                        .saturating_add(data.requestedLength() as u64)
                        .min(size)
                };
                data.currentOffset() as u64..end
            })
        };
        let Some(range) = range.filter(|range| !range.is_empty()) else {
            // SAFETY: as above; nothing is left to hand on.
            unsafe { request.finishLoading() };
            return true;
        };
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        {
            let mut running = locked(&state.running);
            if running.closed {
                return false;
            }
            running.by.push((id, Request(request.retain())));
        }
        let (bytes, queue) = (state.bytes.clone(), state.queue.clone());
        let running = state.running.clone();
        let request = Request(request.retain());
        std::thread::spawn(move || {
            let request = &request;
            let mut left = range.end - range.start;
            let result = bytes.read(id, range, &mut |piece| {
                let mut taken = false;
                queue.exec_sync(|| taken = hand(request, piece));
                left -= piece.len() as u64;
                taken
            });
            queue.exec_sync(|| {
                finish(request, result.is_ok() && left == 0);
                locked(&running).by.retain(|(own, _)| *own != id);
            });
        });
        true
    }
}

/// Whether the system still waits for `request`. Runs on the queue.
fn waits(request: &Request) -> bool {
    // SAFETY: on the queue the request belongs to.
    unsafe { !request.0.isCancelled() && !request.0.isFinished() }
}

fn hand(request: &Request, piece: &[u8]) -> bool {
    if !waits(request) {
        return false;
    }
    // SAFETY: on the queue the request belongs to, which copies the piece.
    unsafe {
        if let Some(data) = request.0.dataRequest() {
            data.respondWithData(&NSData::with_bytes(piece));
        }
    }
    true
}

fn finish(request: &Request, whole: bool) {
    if !waits(request) {
        return;
    }
    // SAFETY: on the queue the request belongs to.
    unsafe {
        if whole {
            request.0.finishLoading();
        } else {
            let error = NSError::new(1, &NSString::from_str("agent-interface.video"));
            request.0.finishLoadingWithError(Some(&error));
        }
    }
}
