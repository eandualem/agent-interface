//! Reads every clip of `scripts/video-stand-in.py --serve-only` as the player does, and
//! compares it with the file. Its one argument is what the script printed.

use std::{fs::File, os::unix::fs::FileExt, process::Command, time::Instant};

use agent_interface_roster::{
    StreamCancel, media,
    profiles::Profile,
    videos::{Client, Query, Source},
};
use sha2::{Digest, Sha256};

fn hex(bytes: impl AsRef<[u8]>) -> String {
    bytes.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn main() {
    let ready = std::env::args().nth(1).expect("the script's words");
    let ready: serde_json::Value = serde_json::from_slice(&std::fs::read(ready).unwrap()).unwrap();
    let home = ready["environment"]["HOME"].as_str().unwrap();
    let shown = Command::new(format!("{home}/.local/bin/agent-interface"))
        .args(["profiles", "show", "--json", "--", "0a1b2c3d4e5f"])
        .output()
        .unwrap();
    let connection = Profile::parse(&shown.stdout).unwrap().connect().unwrap();
    let client = Client::bound(connection.clone());
    let cancel = StreamCancel::new();
    let page = client.list(&Query::default(), None, 50, &cancel).unwrap();
    assert_eq!(page.items.len(), 3);
    assert_eq!(client.authors(&cancel).unwrap().items.len(), 2);
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = move |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    for record in &page.items {
        let begun = Instant::now();
        let clips = ready["videos"].as_array().unwrap();
        let clip = clips.iter().find(|clip| clip["id"] == record.id).unwrap();
        let file = File::open(clip["file"].as_str().unwrap()).unwrap();
        assert!(!client.still(record, &cancel).unwrap().is_empty());

        let mut blocks = client.file(record, &cancel).unwrap();
        let (mut at, mut whole) = (0, Sha256::new());
        while at < record.bytes {
            let (range, bytes) = blocks.read(at..record.bytes, &cancel).unwrap();
            assert_eq!(
                (range.start, range.end - range.start),
                (at, bytes.len() as u64)
            );
            whole.update(&bytes);
            at = range.end;
        }
        assert_eq!(hex(whole.finalize()), record.sha256, "the whole file");

        for _ in 0..500 {
            let start = random(record.bytes);
            let end = (start + 1 + random(60_000)).min(record.bytes);
            let (range, bytes) = blocks.read(start..end, &cancel).unwrap();
            let mut expected = vec![0; (end - start) as usize];
            file.read_exact_at(&mut expected, start).unwrap();
            assert!(range == (start..end) && bytes == expected, "{start}..{end}");
        }
        let past = blocks.read(record.bytes - 1..record.bytes + 1, &cancel);
        assert_eq!(past.unwrap_err(), media::Error::Unsatisfiable);

        let mut other = record.clone();
        other.sha256 = "0".repeat(64);
        assert!(matches!(
            client.file(&other, &cancel),
            Err(media::Error::Changed)
        ));

        let media = media::Media::open_video(&connection, record, &cancel).unwrap();
        let (stop, mut got) = (StreamCancel::new(), 0);
        let end = media.read(0..record.bytes, &stop, &mut |piece| {
            got += piece.len() as u64;
            stop.stop();
            true
        });
        assert_eq!(end, Err(media::Error::Cancelled));
        assert!(got < record.bytes);
        println!(
            "ok {}: {} bytes, whole and in 500 ranges, another digest, past the end, stopped after {got}; {:.1?}",
            record.title,
            record.bytes,
            begun.elapsed()
        );
    }
}
