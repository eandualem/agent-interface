//! The bytes both players get: the clip's file, read in pieces on a thread
//! of its own. It stands in for Agent Interface Core's socket, whose time is
//! not in the trial.

use std::{
    fs::File,
    io,
    ops::Range,
    os::unix::fs::FileExt,
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

/// One answered read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    /// When the player asked, since the clip was opened.
    pub at: Duration,
    /// What it asked for.
    pub asked: Range<u64>,
    /// What it got: the same, or its first piece.
    pub given: Range<u64>,
}

/// Every answered read, in order.
pub type Log = Arc<Mutex<Vec<Read>>>;

/// What a read ends with: where the bytes stand and the bytes, or nothing
/// when the clip was closed or its file could not be read.
type Done = Box<dyn FnOnce(Option<(Range<u64>, Vec<u8>)>) + Send>;

struct Job {
    at: Duration,
    asked: Range<u64>,
    given: Range<u64>,
    done: Done,
}

/// An open clip.
pub struct Source {
    jobs: mpsc::Sender<Job>,
    size: u64,
    piece: u64,
    opened: Instant,
    closed: Arc<AtomicBool>,
}

impl Source {
    /// Open the clip at `path`, whose reads give at most `piece` bytes and
    /// are written into `log`.
    pub fn open(path: &Path, piece: u64, log: Log) -> io::Result<Self> {
        let file = File::open(path)?;
        let size = file.metadata()?.len();
        let (jobs, asked) = mpsc::channel::<Job>();
        let closed = Arc::new(AtomicBool::new(false));
        let stop = closed.clone();
        thread::Builder::new()
            .name("clip-read".into())
            .spawn(move || {
                for job in asked {
                    let bytes = (!stop.load(Ordering::Acquire))
                        .then(|| read(&file, &job.given))
                        .flatten();
                    if bytes.is_some() {
                        log.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(Read {
                                at: job.at,
                                asked: job.asked,
                                given: job.given.clone(),
                            });
                    }
                    (job.done)(bytes.map(|bytes| (job.given, bytes)));
                }
            })?;
        Ok(Self {
            jobs,
            size,
            piece,
            opened: Instant::now(),
            closed,
        })
    }

    /// The clip's length in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Read the first piece of `asked`, or all of it when `whole`. `done`
    /// is always called, on the reading thread.
    pub fn read(
        &self,
        asked: Range<u64>,
        whole: bool,
        done: impl FnOnce(Option<(Range<u64>, Vec<u8>)>) + Send + 'static,
    ) {
        let end = if whole {
            asked.end
        } else {
            asked.end.min(asked.start.saturating_add(self.piece))
        };
        let job = Job {
            at: self.opened.elapsed(),
            given: asked.start..end,
            asked,
            done: Box::new(done),
        };
        if let Err(mpsc::SendError(job)) = self.jobs.send(job) {
            (job.done)(None);
        }
    }

    /// Give up the reads still waiting: a player that is gone tells nobody.
    pub fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }
}

fn read(file: &File, range: &Range<u64>) -> Option<Vec<u8>> {
    let mut bytes = vec![0; usize::try_from(range.end - range.start).ok()?];
    file.read_exact_at(&mut bytes, range.start).ok()?;
    Some(bytes)
}

/// The bytes a `Range` header asks for in `size` bytes: one range with a
/// start, as media players send it.
pub fn asked(header: &str, size: u64) -> Option<Range<u64>> {
    let (first, last) = header.trim().strip_prefix("bytes=")?.split_once('-')?;
    let first = first.parse().ok()?;
    let end = match last {
        "" => size,
        last => last.parse::<u64>().ok()?.checked_add(1)?.min(size),
    };
    (first < end).then_some(first..end)
}

/// What the log says about how a player reads.
pub fn summary(reads: &[Read]) -> String {
    let (mut cut, mut gone_on, mut bytes) = (0, 0, 0);
    for (place, read) in reads.iter().enumerate() {
        bytes += read.given.end - read.given.start;
        if read.given.end < read.asked.end {
            cut += 1;
            let next = read.given.end;
            if reads[place + 1..]
                .iter()
                .any(|read| read.asked.start == next)
            {
                gone_on += 1;
            }
        }
    }
    format!(
        "{} reads, {cut} cut short, {gone_on} of these gone on from, {:.1} MiB given",
        reads.len(),
        bytes as f64 / 1_048_576.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_what_the_player_asked_for_and_ends_with_the_clip() {
        assert_eq!(asked("bytes=0-1", 100), Some(0..2));
        assert_eq!(asked("bytes=40-", 100), Some(40..100));
        assert_eq!(asked("bytes=40-400", 100), Some(40..100));
        for unanswerable in ["bytes=100-", "bytes=5-4", "bytes=-5", "bytes=0-1,4-5"] {
            assert_eq!(asked(unanswerable, 100), None, "{unanswerable}");
        }
    }

    #[test]
    fn a_read_gives_one_piece_and_the_log_tells_whether_the_player_went_on() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        io::Write::write_all(&mut file, &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9]).unwrap();
        let log = Log::default();
        let source = Source::open(file.path(), 4, log.clone()).unwrap();
        let read = |asked: Range<u64>, whole| {
            let (tell, told) = mpsc::channel();
            source.read(asked, whole, move |read| tell.send(read).unwrap());
            told.recv().unwrap()
        };
        assert_eq!(read(2..10, false), Some((2..6, vec![2, 3, 4, 5])));
        assert_eq!(read(6..10, false), Some((6..10, vec![6, 7, 8, 9])));
        assert_eq!(read(0..10, true).unwrap().0, 0..10);
        assert_eq!(read(0..10, false).unwrap().0, 0..4);
        source.close();
        assert_eq!(read(0..10, false), None);
        assert_eq!(
            summary(&log.lock().unwrap()),
            "4 reads, 2 cut short, 1 of these gone on from, 0.0 MiB given"
        );
    }
}
