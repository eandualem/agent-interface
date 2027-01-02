use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Instant,
};

use serde_json::json;

use super::*;
use crate::{media::Descriptor, profiles::Connection};

/// Ends the [`Server`].
const STOP: &str = "stop";
const MEDIA_ID: &str = "019a7b2d0a107c3e9a412f6b8c0d1f01";

/// A file whose bytes tell where they stand.
fn file(size: u64) -> Arc<[u8]> {
    (0..size)
        .map(|place| (place ^ (place >> 8) ^ (place >> 16)) as u8)
        .collect()
}

/// How the server answers a read.
enum Answer {
    Whole,
    /// This many bytes of it, and then the connection ends.
    Breaks(u64),
    /// This many bytes of it, and the rest once the other end goes.
    Waits(u64, mpsc::Receiver<()>),
    Refused(u16),
}

/// `file` served by ranges, as Agent Interface Core does, several at a time.
struct Server {
    socket: PathBuf,
    ranges: thread::JoinHandle<Vec<String>>,
}

impl Server {
    /// Serve `file` on `listener`, the reads, numbered from 0, as `answers` says.
    fn start(
        listener: UnixListener,
        file: Arc<[u8]>,
        mut answers: impl FnMut(usize) -> Answer + Send + 'static,
    ) -> Self {
        // The handshake left it nonblocking; a wait between looks would
        // count in the times.
        listener.set_nonblocking(false).unwrap();
        let address = listener.local_addr().unwrap();
        let ranges = thread::spawn(move || {
            let mut ranges = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                // A read that was given up before it asked.
                let Some(request) = lines.next() else {
                    continue;
                };
                let request = request.unwrap();
                if request == STOP {
                    return ranges;
                }
                // All of them: closed over unread bytes, a socket resets.
                let headers: Vec<String> = lines
                    .map(|line| line.unwrap().to_ascii_lowercase())
                    .take_while(|line| !line.is_empty())
                    .collect();
                let range = headers
                    .iter()
                    .find_map(|line| line.strip_prefix("range: bytes="));
                let common = format!(
                    "Accept-Ranges: bytes\r\nETag: \"{}\"\r\nConnection: close\r\n",
                    "a".repeat(64)
                );
                let Some(range) = range else {
                    assert!(request.starts_with("HEAD "), "{request}");
                    let size = file.len();
                    let head = format!("HTTP/1.1 200 OK\r\n{common}Content-Length: {size}\r\n\r\n");
                    stream.write_all(head.as_bytes()).unwrap();
                    continue;
                };
                let (first, last) = range.split_once('-').unwrap();
                let place = |text: &str| text.parse::<usize>().unwrap();
                let (first, end) = (place(first), place(last) + 1);
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\n{common}Content-Range: bytes {range}/{}\r\nContent-Length: {}\r\n\r\n",
                    file.len(),
                    end - first
                );
                let answer = answers(ranges.len());
                ranges.push(range.to_owned());
                let file = file.clone();
                // A read that is given up takes no more bytes, which is no fault.
                thread::spawn(move || {
                    let bytes = &file[first..end];
                    let (now, rest) = match answer {
                        Answer::Whole => (bytes.len(), None),
                        Answer::Breaks(now) => (now as usize, None),
                        Answer::Waits(now, until) => (now as usize, Some(until)),
                        Answer::Refused(status) => {
                            let head = format!(
                                "HTTP/1.1 {status} No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(head.as_bytes());
                            return;
                        }
                    };
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&bytes[..now]);
                    if let Some(until) = rest {
                        let _ = until.recv();
                        let _ = stream.write_all(&bytes[now..]);
                    }
                });
            }
        });
        Self {
            socket: address.as_pathname().unwrap().to_owned(),
            ranges,
        }
    }

    /// The ranges it was asked for, in order.
    fn stop(self) -> Vec<String> {
        let mut stream = UnixStream::connect(&self.socket).unwrap();
        writeln!(stream, "{STOP}").unwrap();
        self.ranges.join().unwrap()
    }
}

fn open(connection: &Connection, size: u64) -> Media {
    let descriptor = Descriptor {
        media_id: MEDIA_ID.into(),
        name: "demo.mp4".into(),
        mime: "video/mp4".into(),
        size_bytes: size,
        version: "a".repeat(64),
        availability: "available".into(),
    };
    Media::open(connection, 44, descriptor, &StreamCancel::new()).unwrap()
}

/// The range of a read that brings `blocks` of an object that is `size` long.
fn read_of(blocks: Range<u64>, size: u64) -> String {
    let end = size.min(blocks.end * BLOCK);
    format!("{}-{}", blocks.start * BLOCK, end - 1)
}

#[test]
fn small_ranges_get_their_bytes_out_of_one_read() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 4 * BLOCK + 7;
    let file = file(size);
    let server = Server::start(listener, file.clone(), |_| Answer::Whole);
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    for asked in [
        0..2,
        2..100,
        40_000..70_000,
        // Over the edge of two blocks, up to it and from it.
        BLOCK - 10..BLOCK + 10,
        BLOCK - 10..BLOCK,
        BLOCK..BLOCK + 1,
        // The last block is shorter.
        size - 3..size,
        4 * BLOCK - 1..size,
    ] {
        let (given, bytes) = blocks.read(asked.clone(), &cancel).unwrap();
        assert_eq!(given, asked);
        assert_eq!(bytes, file[asked.start as usize..asked.end as usize]);
    }
    // All of it reaches over more blocks than one answer brings: the first four
    // come, up to the edge of the last also from within the first.
    for start in [0, 9] {
        let (given, bytes) = blocks.read(start..size, &cancel).unwrap();
        assert_eq!(given, start..Blocks::WHOLE);
        assert!(bytes == file[start as usize..4 * BLOCK as usize]);
    }
    for bad in [0..0, size..size + 1, size - 1..size + 1] {
        assert_eq!(blocks.read(bad, &cancel), Err(Error::Unsatisfiable));
    }
    // Stopped, it gives nothing, also of what is kept, and wants nothing else.
    cancel.stop();
    let wanted = blocks.shared.desk().wanted;
    assert_eq!(blocks.read(0..2, &cancel), Err(Error::Cancelled));
    assert_eq!(blocks.shared.desk().wanted, wanted);
    assert_eq!(server.stop(), [read_of(0..5, size)]);
}

/// Each read brings many blocks, the next one begins well before the last of them
/// is asked for, and none comes twice.
#[test]
fn a_file_played_through_takes_few_reads() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 18 * BLOCK;
    let file = file(size);
    let server = Server::start(listener, file.clone(), |_| Answer::Whole);
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    for start in (0..size).step_by(BLOCK as usize / 2) {
        let (_, bytes) = blocks.read(start..start + 9, &cancel).unwrap();
        assert_eq!(bytes, file[start as usize..start as usize + 9]);
        // From here on the rest comes without being asked for.
        while start == ENOUGH * BLOCK && !blocks.shared.desk().has(17) {
            thread::sleep(LOOK);
        }
    }
    drop(blocks);
    assert_eq!(
        server.stop(),
        [0..16, 16..18].map(|read| read_of(read, size))
    );
}

/// While the rest of a read is late, what came of it is given, as often as it is
/// asked for.
#[test]
fn a_block_is_given_before_the_rest_of_its_read_came() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 3 * BLOCK;
    let file = file(size);
    let (late, until) = mpsc::channel();
    let mut until = Some(until);
    let server = Server::start(listener, file.clone(), move |_| {
        Answer::Waits(BLOCK + 9, until.take().unwrap())
    });
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    for asked in [0..2, 2..100, BLOCK - 10..BLOCK] {
        let (_, bytes) = blocks.read(asked.clone(), &cancel).unwrap();
        assert_eq!(bytes, file[asked.start as usize..asked.end as usize]);
    }
    drop(late);
    let (_, bytes) = blocks.read(size - 9..size, &cancel).unwrap();
    assert_eq!(bytes, file[size as usize - 9..]);
    assert_eq!(server.stop(), [read_of(0..3, size)]);
}

/// Another place in the file doesn't wait for the read that is out, which without an
/// answer ends only after a minute and a half by itself.
#[test]
fn a_seek_gives_up_the_read_that_is_out() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 18 * BLOCK;
    let file = file(size);
    let (late, until) = mpsc::channel::<()>();
    let mut until = Some(until);
    let server = Server::start(listener, file.clone(), move |_| {
        (until.take()).map_or(Answer::Whole, |until| Answer::Waits(BLOCK, until))
    });
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    blocks.read(0..2, &cancel).unwrap();
    let start = Instant::now();
    let (_, bytes) = blocks.read(size - 9..size, &cancel).unwrap();
    assert!(start.elapsed() < Duration::from_secs(30));
    assert_eq!(bytes, file[size as usize - 9..]);
    drop((late, blocks));
    assert_eq!(
        server.stop(),
        [0..16, 17..18].map(|read| read_of(read, size))
    );
}

/// Who asks hears nothing of a read that broke off once: it goes on at the block
/// that was missing.
#[test]
fn a_read_that_breaks_off_goes_on_where_it_was() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 3 * BLOCK;
    let file = file(size);
    let server = Server::start(listener, file.clone(), |number| match number {
        0 => Answer::Breaks(BLOCK + 9),
        _ => Answer::Whole,
    });
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    let (_, bytes) = blocks.read(0..size, &cancel).unwrap();
    assert!(bytes == file[..]);
    assert_eq!(server.stop(), [0..3, 1..3].map(|read| read_of(read, size)));
}

/// That one read was tried again takes no try from the one for another place.
#[test]
fn each_place_has_a_second_try_of_its_own() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 18 * BLOCK;
    let file = file(size);
    let server = Server::start(listener, file.clone(), |number| match number {
        // Enough came of it, so that it needs no second try yet.
        0 => Answer::Breaks((ENOUGH + 1) * BLOCK),
        1 => Answer::Breaks(9),
        _ => Answer::Whole,
    });
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    blocks.read(0..2, &cancel).unwrap();
    // Until the time of the second try has come and gone.
    let is_idle = |desk: &Desk| desk.has(ENOUGH) && desk.out.is_none();
    while !is_idle(&blocks.shared.desk()) {
        thread::sleep(LOOK);
    }
    let (_, bytes) = blocks.read(size - 9..size, &cancel).unwrap();
    assert_eq!(bytes, file[size as usize - 9..]);
    drop(blocks);
    assert_eq!(
        server.stop(),
        [0..16, 17..18, 17..18].map(|read| read_of(read, size))
    );
}

/// A read that fails for good is an error for who waits for its blocks alone, and
/// is tried again for the next who does.
#[test]
fn a_failure_is_heard_only_by_who_waits_for_what_is_missing() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 2 * BLOCK;
    let file = file(size);
    let well = Arc::new(AtomicBool::new(false));
    let is_well = Arc::clone(&well);
    let server = Server::start(listener, file.clone(), move |number| match number {
        0 => Answer::Breaks(BLOCK),
        _ if is_well.load(Ordering::Relaxed) => Answer::Whole,
        _ => Answer::Breaks(9),
    });
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, size));
    let over_both = BLOCK - 4..BLOCK + 4;
    assert_eq!(
        blocks.read(over_both.clone(), &cancel),
        Err(Error::Incomplete)
    );
    blocks.read(0..2, &cancel).unwrap();
    well.store(true, Ordering::Relaxed);
    assert_eq!(
        blocks.read(over_both, &cancel).unwrap().1,
        file[BLOCK as usize - 4..BLOCK as usize + 4]
    );
    drop(blocks);
    server.stop();
}

#[test]
fn a_file_that_has_changed_is_not_asked_for_again() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let server = Server::start(listener, file(BLOCK), |_| Answer::Refused(412));
    let mut blocks = Blocks::new(open(&connection, BLOCK));
    let read = blocks.read(0..2, &StreamCancel::new());
    assert_eq!(read, Err(Error::Changed));
    assert_eq!(server.stop(), [read_of(0..1, BLOCK)]);
}

/// A read without an answer ends only after a minute and a half by itself.
#[test]
fn the_end_waits_for_no_read() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let (late, until) = mpsc::channel::<()>();
    let mut until = Some(until);
    let (begun, begins) = mpsc::channel();
    let server = Server::start(listener, file(BLOCK), move |_| {
        begun.send(()).unwrap();
        Answer::Waits(9, until.take().unwrap())
    });
    let cancel = StreamCancel::new();
    let stops = cancel.clone();
    let mut blocks = Blocks::new(open(&connection, BLOCK));
    let start = Instant::now();
    let read = thread::scope(|scope| {
        scope.spawn(move || {
            begins.recv().unwrap();
            stops.stop();
        });
        blocks.read(0..2, &cancel)
    });
    assert_eq!(read, Err(Error::Cancelled));
    drop(blocks);
    assert!(start.elapsed() < Duration::from_secs(30));
    drop(late);
    server.stop();
}

/// What our side of a player's ranges takes, without what Agent Interface
/// Core needs for each. The ranges are made up from how often and how much a
/// web view asked for on a Mac.
#[test]
#[ignore = "headless --release perf benchmark"]
fn perf_r2_load3_video_ranges() {
    const WARMUPS: usize = 1;
    const RUNS: usize = 5;
    const KIB: u64 = 1024;
    for (case, size, requests, length) in [
        ("before_the_picture", 12 * BLOCK, 150, 8 * KIB),
        ("ten_seconds_1080p30", 12 * BLOCK, 465, 24 * KIB),
        ("ten_seconds_2160p60", 60 * BLOCK, 800, 71 * KIB),
        ("one_seek", 60 * BLOCK, 34, 16 * KIB),
    ] {
        let (_dir, connection, listener) = crate::transport::tests::served_connection();
        let file = file(size);
        let server = Server::start(listener, file.clone(), |_| Answer::Whole);
        let media = open(&connection, size);
        let cancel = StreamCancel::new();
        // Off a block's edge, as a place in a video is.
        let ranges: Vec<Range<u64>> = (0..requests)
            .map(|number| 1_000 + number * length)
            .map(|start| start..start + length)
            .collect();
        let expected = |range: &Range<u64>| &file[range.start as usize..range.end as usize];
        let (mut each, mut through) = (Vec::new(), Vec::new());
        for run in 0..WARMUPS + RUNS {
            let start = Instant::now();
            for range in &ranges {
                let mut bytes = Vec::new();
                media
                    .read(range.clone(), &cancel, &mut |piece| {
                        bytes.extend_from_slice(piece);
                        true
                    })
                    .unwrap();
                assert_eq!(bytes, expected(range));
            }
            let direct = start.elapsed().as_secs_f64() * 1000.0;
            let start = Instant::now();
            let mut blocks = Blocks::new(media.clone());
            for range in &ranges {
                let (_, bytes) = blocks.read(range.clone(), &cancel).unwrap();
                assert_eq!(bytes, expected(range));
            }
            let blocks = start.elapsed().as_secs_f64() * 1000.0;
            if run >= WARMUPS {
                each.push(direct);
                through.push(blocks);
            }
        }
        let reads = server.stop().len() / (WARMUPS + RUNS) - ranges.len();
        for (way, samples, reads) in [
            ("each_for_itself", &each, ranges.len()),
            ("through_blocks", &through, reads),
        ] {
            crate::perf_r2::emit_report(
                &format!("perf_r2_load3_video_ranges/{case}/{way}"),
                WARMUPS,
                samples,
                json!({"requests": requests, "bytes_each": length, "reads": reads}),
            );
        }
    }
}
