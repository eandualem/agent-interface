//! A file on disk that answers like one read from another machine.

use std::{
    collections::HashSet,
    fs::File,
    ops::Range,
    os::unix::fs::FileExt,
    path::Path,
    sync::{Condvar, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use crate::Bytes;

/// How much one step reads.
const PIECE: u64 = 64 * 1024;

/// How fast a [`SlowFile`] answers.
#[derive(Clone, Copy, Debug, Default)]
pub struct Speed {
    /// The wait before a read's first byte.
    pub wait: Duration,
    /// Bytes a second over all reads together; unlimited without it.
    pub rate: Option<u64>,
}

/// One read, for the report.
#[derive(Clone, Debug)]
pub struct Read {
    /// Since the file was opened.
    pub at: Duration,
    /// What was asked for.
    pub asked: Range<u64>,
    /// How many bytes were handed on.
    pub given: u64,
    /// Whether it was ended before its last byte.
    pub cut: bool,
}

/// See the module.
pub struct SlowFile {
    file: File,
    size: u64,
    media_type: String,
    speed: Speed,
    opened: Instant,
    /// When the shared line is free again.
    free: Mutex<Instant>,
    reads: Mutex<Vec<Read>>,
    cancelled: Mutex<HashSet<u64>>,
    wake: Condvar,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SlowFile {
    /// Open `path` as a file of `media_type`.
    pub fn open(path: &Path, media_type: &str, speed: Speed) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let now = Instant::now();
        Ok(Self {
            size: file.metadata()?.len(),
            file,
            media_type: media_type.into(),
            speed,
            opened: now,
            free: Mutex::new(now),
            reads: Mutex::default(),
            cancelled: Mutex::default(),
            wake: Condvar::new(),
        })
    }

    /// Every read so far, in the order they began.
    pub fn reads(&self) -> Vec<Read> {
        lock(&self.reads).clone()
    }

    /// Wait until `until`; `false` once `id` is cancelled.
    fn waited(&self, id: u64, until: Instant) -> bool {
        let mut cancelled = lock(&self.cancelled);
        loop {
            if cancelled.contains(&id) {
                return false;
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            cancelled = self
                .wake
                .wait_timeout(cancelled, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

impl Bytes for SlowFile {
    fn size(&self) -> u64 {
        self.size
    }

    fn media_type(&self) -> &str {
        &self.media_type
    }

    fn read(
        &self,
        id: u64,
        range: Range<u64>,
        piece: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), String> {
        let began = Instant::now();
        let index = {
            let mut reads = lock(&self.reads);
            reads.push(Read {
                at: began - self.opened,
                asked: range.clone(),
                given: 0,
                cut: true,
            });
            reads.len() - 1
        };
        if !self.waited(id, began + self.speed.wait) {
            return Ok(());
        }
        let mut bytes = vec![0; PIECE as usize];
        let mut at = range.start;
        while at < range.end {
            let bytes = &mut bytes[..(range.end - at).min(PIECE) as usize];
            if let Some(rate) = self.speed.rate {
                let ready = {
                    let mut free = lock(&self.free);
                    let takes = bytes.len() as f64 / rate as f64;
                    *free = (*free).max(Instant::now()) + Duration::from_secs_f64(takes);
                    *free
                };
                if !self.waited(id, ready) {
                    return Ok(());
                }
            }
            self.file
                .read_exact_at(bytes, at)
                .map_err(|error| error.to_string())?;
            if !self.waited(id, began) || !piece(bytes) {
                return Ok(());
            }
            at += bytes.len() as u64;
            lock(&self.reads)[index].given = at - range.start;
        }
        lock(&self.reads)[index].cut = false;
        Ok(())
    }

    fn cancel(&self, id: u64) {
        lock(&self.cancelled).insert(id);
        self.wake.notify_all();
    }
}
