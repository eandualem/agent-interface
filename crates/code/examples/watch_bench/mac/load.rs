//! Work beside what is measured: every processor busy, and a disk written to.

use std::{
    fs, hint,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread::{self, JoinHandle},
};

use tempfile::TempDir;

pub struct Load {
    ends: Arc<AtomicBool>,
    written: Arc<AtomicU64>,
    threads: Vec<JoinHandle<()>>,
    /// Beside the worktree, so nothing of it is told.
    _folder: TempDir,
}

impl Load {
    pub fn start() -> Self {
        let folder = tempfile::tempdir().expect("a folder for the load");
        let (ends, written) = (Arc::<AtomicBool>::default(), Arc::<AtomicU64>::default());
        let processors = thread::available_parallelism().map_or(4, usize::from);
        let mut threads: Vec<_> = (0..processors)
            .map(|_| {
                let ends = Arc::clone(&ends);
                thread::spawn(move || {
                    while !ends.load(Ordering::Relaxed) {
                        hint::spin_loop();
                    }
                })
            })
            .collect();
        let (ended, count) = (Arc::clone(&ends), Arc::clone(&written));
        let path = folder.path().to_path_buf();
        threads.push(thread::spawn(move || {
            let bytes = vec![1_u8; 64 * 1024];
            while !ended.load(Ordering::Relaxed) {
                let number = count.fetch_add(1, Ordering::Relaxed) % 100;
                fs::write(path.join(number.to_string()), &bytes).expect("a file");
            }
        }));
        Self {
            ends,
            written,
            threads,
            _folder: folder,
        }
    }

    /// How many files of 64 KB were written so far.
    pub fn written(&self) -> u64 {
        self.written.load(Ordering::Relaxed)
    }

    pub fn end(self) {
        self.ends.store(true, Ordering::Relaxed);
        for thread in self.threads {
            thread.join().expect("the load");
        }
    }
}
