use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::Arc,
    thread,
    time::Instant,
};

use serde_json::json;

use super::*;
use crate::{media::Descriptor, profiles::Connection};

const MEDIA_ID: &str = "019a7b2d0a107c3e9a412f6b8c0d1f01";

/// A file whose bytes tell where they stand.
fn file(size: u64) -> Arc<[u8]> {
    (0..size)
        .map(|place| (place ^ (place >> 8) ^ (place >> 16)) as u8)
        .collect()
}

/// `file` served by ranges, as Agent Interface Core does.
struct Server {
    socket: PathBuf,
    ranges: thread::JoinHandle<Vec<String>>,
}

impl Server {
    /// Serve `file` on `listener`; the read numbered `broken`, from 0, ends
    /// half way.
    fn start(listener: UnixListener, file: Arc<[u8]>, broken: Option<usize>) -> Self {
        // The handshake left it nonblocking; a wait between looks would
        // count in the times.
        listener.set_nonblocking(false).unwrap();
        let address = listener.local_addr().unwrap();
        let ranges = thread::spawn(move || {
            let mut ranges = Vec::new();
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let Some(request) = lines.next() else {
                    return ranges;
                };
                let request = request.unwrap();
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
                let bytes = &file[place(first)..=place(last)];
                let head = format!(
                    "HTTP/1.1 206 Partial Content\r\n{common}Content-Range: bytes {range}/{}\r\nContent-Length: {}\r\n\r\n",
                    file.len(),
                    bytes.len()
                );
                let given = if broken == Some(ranges.len()) {
                    bytes.len() / 2
                } else {
                    bytes.len()
                };
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&bytes[..given]).unwrap();
                ranges.push(range.to_owned());
            }
        });
        Self {
            socket: address.as_pathname().unwrap().to_owned(),
            ranges,
        }
    }

    /// The ranges it was asked for, in order.
    fn stop(self) -> Vec<String> {
        // A connection that asks nothing ends it.
        drop(UnixStream::connect(&self.socket).unwrap());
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

#[test]
fn small_ranges_get_their_bytes_out_of_blocks_that_are_read_once() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let size = 5 * BLOCK + 7;
    let file = file(size);
    let server = Server::start(listener, file.clone(), None);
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
        5 * BLOCK - 1..size,
    ] {
        let (given, bytes) = blocks.read(asked.clone(), &cancel).unwrap();
        assert_eq!(given, asked);
        assert_eq!(bytes, file[asked.start as usize..asked.end as usize]);
    }
    // All of it reaches over more blocks than are kept: the first four come,
    // up to the edge of the last also from within the first.
    for start in [0, 9] {
        let (given, bytes) = blocks.read(start..size, &cancel).unwrap();
        assert_eq!(given, start..Blocks::WHOLE);
        assert!(bytes == file[start as usize..4 * BLOCK as usize]);
    }
    // These are kept, and the one unused for longest made place.
    blocks.read(0..2, &cancel).unwrap();
    blocks.read(size - 1..size, &cancel).unwrap();
    blocks.read(0..2, &cancel).unwrap();
    for bad in [0..0, size..size + 1, size - 1..size + 1] {
        assert_eq!(blocks.read(bad, &cancel), Err(Error::Unsatisfiable));
    }
    // Stopped, it gives nothing, also of what is kept.
    cancel.stop();
    assert_eq!(blocks.read(0..2, &cancel), Err(Error::Cancelled));
    let block = |number: u64| {
        let end = size.min((number + 1) * BLOCK);
        format!("{}-{}", number * BLOCK, end - 1)
    };
    assert_eq!(server.stop(), [0, 1, 5, 4, 2, 3, 5].map(block));
}

#[test]
fn a_block_that_broke_off_is_an_error_and_is_read_again() {
    let (_dir, connection, listener) = crate::transport::tests::served_connection();
    let file = file(2 * BLOCK);
    let server = Server::start(listener, file.clone(), Some(1));
    let cancel = StreamCancel::new();
    let mut blocks = Blocks::new(open(&connection, 2 * BLOCK));
    let over_both = BLOCK - 4..BLOCK + 4;
    assert_eq!(
        blocks.read(over_both.clone(), &cancel),
        Err(Error::Incomplete)
    );
    assert_eq!(
        blocks.read(over_both, &cancel).unwrap().1,
        file[BLOCK as usize - 4..BLOCK as usize + 4]
    );
    assert_eq!(server.stop().len(), 3);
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
        let server = Server::start(listener, file.clone(), None);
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
