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
    time::Instant,
};

/// One answered read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Read {
    pub at: Instant,
    /// What was asked for.
    pub asked: Range<u64>,
    /// What was given: the same, or its first piece.
    pub given: Range<u64>,
    pub give: Give,
}

/// How much a read gives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Give {
    /// The first piece of what the player requests.
    Piece,
    /// One more piece for the same request.
    NextPiece,
    /// All of a file that the player requests without a range.
    Whole,
}

/// Every answered read, in order.
pub type Log = Arc<Mutex<Vec<Read>>>;

/// What a read ends with: where the bytes stand and the bytes, or nothing
/// when the clip was closed or its file could not be read.
type Done = Box<dyn FnOnce(Option<(Range<u64>, Vec<u8>)>) + Send>;

struct Job {
    read: Read,
    done: Done,
}

/// An open clip.
pub struct Source {
    jobs: mpsc::Sender<Job>,
    size: u64,
    piece: u64,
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
                    let given = job.read.given.clone();
                    let bytes = (!stop.load(Ordering::Acquire))
                        .then(|| read(&file, &given))
                        .flatten();
                    if bytes.is_some() {
                        log.lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(job.read);
                    }
                    (job.done)(bytes.map(|bytes| (given, bytes)));
                }
            })?;
        Ok(Self {
            jobs,
            size,
            piece,
            closed,
        })
    }

    /// The clip's length in bytes.
    pub fn size(&self) -> u64 {
        self.size
    }

    /// Read as much of `asked` as `give` says. `done` is always called, on
    /// the reading thread.
    pub fn read(
        &self,
        asked: Range<u64>,
        give: Give,
        done: impl FnOnce(Option<(Range<u64>, Vec<u8>)>) + Send + 'static,
    ) {
        let end = match give {
            Give::Piece | Give::NextPiece => asked.end.min(asked.start.saturating_add(self.piece)),
            Give::Whole => asked.end,
        };
        let job = Job {
            read: Read {
                at: Instant::now(),
                given: asked.start..end,
                asked,
                give,
            },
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

/// What `reads` say about how a player reads.
pub fn summary(reads: &[Read]) -> String {
    let count = |give: Give| reads.iter().filter(|read| read.give == give).count();
    let whole = count(Give::Whole);
    let requests = count(Give::Piece) + whole;
    let (mut cut, mut gone_on) = (0, 0);
    let (mut bytes, mut largest) = (0_u64, 0_u64);
    for (place, read) in reads.iter().enumerate() {
        let given = read.given.end - read.given.start;
        bytes += given;
        largest = largest.max(given);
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
    let mebibytes = |bytes: u64| bytes as f64 / 1_048_576.0;
    format!(
        "requests {requests}, without a range {whole}, reads {}, cut short {cut}, gone on from {gone_on}, {:.1} MiB, the largest {:.1} MiB",
        reads.len(),
        mebibytes(bytes),
        mebibytes(largest)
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
        let read = |asked: Range<u64>, give| {
            let (tell, told) = mpsc::channel();
            source.read(asked, give, move |read| tell.send(read).unwrap());
            told.recv().unwrap()
        };
        assert_eq!(read(2..10, Give::Piece), Some((2..6, vec![2, 3, 4, 5])));
        assert_eq!(
            read(6..10, Give::NextPiece),
            Some((6..10, vec![6, 7, 8, 9]))
        );
        assert_eq!(read(0..10, Give::Whole).unwrap().0, 0..10);
        assert_eq!(read(0..10, Give::Piece).unwrap().0, 0..4);
        source.close();
        assert_eq!(read(0..10, Give::Piece), None);
        assert_eq!(
            summary(&log.lock().unwrap()),
            "requests 3, without a range 1, reads 4, cut short 2, gone on from 1, 0.0 MiB, the largest 0.0 MiB"
        );
    }
}
