use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::AtomicUsize,
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::Instant,
};

use objc2_core_services as flag;

use super::*;

const LONG: Duration = Duration::from_secs(10);

type Heard = (PathBuf, What);

fn folder() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let top = root.path().canonicalize().unwrap().join("top");
    fs::create_dir(&top).unwrap();
    (root, top)
}

fn start(top: &Path, tell: Sender<Heard>) -> Stream {
    start_without(top, &[], tell)
}

fn start_without(top: &Path, excluded: &[&Path], tell: Sender<Heard>) -> Stream {
    Stream::start(&[top], excluded, Duration::ZERO, move |event| {
        let _ = tell.send((event.path.to_owned(), event.what));
    })
    .unwrap()
}

/// Write `file` until it is named, and give what was told before that. Again
/// and again, as a busy system may flag a loss in its place.
fn write_until_named(told: &Receiver<Heard>, file: &Path) -> Vec<Heard> {
    let end = Instant::now() + LONG;
    let mut before = Vec::new();
    while Instant::now() < end {
        fs::write(file, "text").unwrap();
        while let Ok(heard) = told.recv_timeout(Duration::from_millis(50)) {
            if heard == (file.to_owned(), What::Changed) {
                return before;
            }
            before.push(heard);
        }
    }
    panic!("{file:?} was not named");
}

/// Wait for one word, whatever else is told before it.
fn wait_for(told: &Receiver<Heard>, wanted: &Heard) {
    let end = Instant::now() + LONG;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        match told.recv_timeout(left) {
            Ok(heard) if heard == *wanted => return,
            Ok(_) => {}
            Err(_) => panic!("{wanted:?} was not told"),
        }
    }
}

/// Wait until what the stream calls is freed.
fn wait_for_end(told: &Receiver<Heard>) {
    let end = Instant::now() + LONG;
    loop {
        match told.recv_timeout(end.saturating_duration_since(Instant::now())) {
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => panic!("it is still held"),
        }
    }
}

#[test]
fn a_new_file_is_told_and_after_the_end_nothing_is_held() {
    let (_root, top) = folder();
    let (tell, told) = mpsc::channel();
    let stream = start(&top, tell);
    write_until_named(&told, &top.join("file"));
    drop(stream);
    wait_for_end(&told);
}

#[test]
fn what_is_below_an_excluded_folder_is_not_told() {
    let (_root, top) = folder();
    let out = top.join("target");
    fs::create_dir(&out).unwrap();
    let (tell, told) = mpsc::channel();
    let _stream = start_without(&top, &[&out], tell);
    fs::write(out.join("file"), "text").unwrap();
    let before = write_until_named(&told, &top.join("file"));
    assert!(!before.iter().any(|(path, _)| *path == out.join("file")));
}

#[test]
fn a_ninth_excluded_folder_is_refused() {
    let (_root, top) = folder();
    let out = [top.as_path(); EXCLUDED_MOST + 1];
    assert!(Stream::start(&[&top], &out, Duration::ZERO, |_| {}).is_err());
}

#[test]
fn a_stream_can_end_as_soon_as_it_started() {
    let (_root, top) = folder();
    for _ in 0..20 {
        let (tell, told) = mpsc::channel();
        drop(start(&top, tell));
        wait_for_end(&told);
    }
}

#[test]
fn a_stream_can_end_inside_a_call() {
    let (_root, top) = folder();
    let (tell, told) = mpsc::channel::<Heard>();
    let slot = Arc::new(Mutex::new(None::<Stream>));
    let inside = Arc::clone(&slot);
    let stream = Stream::start(&[&top], &[], Duration::ZERO, move |_| {
        let _held = &tell;
        drop(inside.lock().unwrap().take());
    })
    .unwrap();
    *slot.lock().unwrap() = Some(stream);
    // Again and again, as a call may have come before the stream was in there.
    let end = Instant::now() + LONG;
    for number in 0.. {
        fs::write(top.join(format!("file{number}")), "text").unwrap();
        match told.recv_timeout(Duration::from_millis(50)) {
            Err(RecvTimeoutError::Disconnected) => break,
            _ => assert!(Instant::now() < end, "it is still held"),
        }
    }
}

#[test]
fn a_replaced_root_is_told_and_a_new_stream_names_what_is_in_it() {
    let (_root, top) = folder();
    let (tell, told) = mpsc::channel();
    let _stream = start(&top, tell);
    fs::remove_dir(&top).unwrap();
    wait_for(&told, &(top.clone(), What::Root));
    fs::create_dir(&top).unwrap();
    let (tell, told) = mpsc::channel();
    let _anew = start(&top, tell);
    write_until_named(&told, &top.join("file"));
}

#[test]
fn after_a_panic_what_was_called_is_dropped() {
    let (_root, top) = folder();
    let (tell, told) = mpsc::channel::<Heard>();
    let _stream = Stream::start(&[&top], &[], Duration::ZERO, move |_| {
        let _held = &tell;
        panic!("on purpose");
    })
    .unwrap();
    fs::write(top.join("file"), "text").unwrap();
    wait_for_end(&told);
}

#[test]
fn with_a_path_far_too_long_what_is_called_is_still_freed_once() {
    // Not in what is freed, as that could no longer count a second time.
    static FREED: AtomicUsize = AtomicUsize::new(0);
    struct Counted;
    impl Drop for Counted {
        fn drop(&mut self) {
            FREED.fetch_add(1, Ordering::SeqCst);
        }
    }
    let (_root, top) = folder();
    // The system takes 1,024 bytes for a path. macOS 27.3 makes no stream of this
    // one.
    let long = top.join("folder/".repeat(1_000));
    let held = Counted;
    let answer = Stream::start(&[&long], &[], Duration::ZERO, move |_| {
        let _held = &held;
    })
    .map(drop);
    // Another system may make a stream and end it, so this is said and not asked for.
    let freed = FREED.load(Ordering::SeqCst);
    println!("start gave {answer:?}, and {freed} were freed by then");
    let end = Instant::now() + LONG;
    while FREED.load(Ordering::SeqCst) == 0 && Instant::now() < end {
        thread::sleep(Duration::from_millis(10));
    }
    // Time for a second one, right behind the first.
    thread::sleep(Duration::from_millis(100));
    assert_eq!(FREED.load(Ordering::SeqCst), 1);
}

#[test]
fn a_root_that_went_away_counts_for_more_than_lost_changes() {
    let lost = flag::kFSEventStreamEventFlagMustScanSubDirs;
    let root = flag::kFSEventStreamEventFlagRootChanged;
    assert_eq!(What::of(lost), What::Lost);
    assert_eq!(What::of(lost | root), What::Root);
    assert_eq!(What::of(0), What::Changed);
}

#[test]
fn a_path_is_told_as_all_that_it_was() {
    let folder = flag::kFSEventStreamEventFlagItemIsDir;
    let link = flag::kFSEventStreamEventFlagItemIsSymlink;
    let told = |flags| kinds(flags).collect::<Vec<_>>();
    assert_eq!(told(folder), [true]);
    assert_eq!(told(link), [false]);
    assert_eq!(told(folder | link), [false, true]);
    // A loss says nothing of the kind, and is told once.
    assert_eq!(told(flag::kFSEventStreamEventFlagMustScanSubDirs), [false]);
}

#[test]
fn a_folder_is_told_as_one_also_when_it_is_gone() {
    let (_root, top) = folder();
    let gone = top.join("folder");
    let (tell, told) = mpsc::channel();
    let _stream = Stream::start(&[&top], &[], Duration::ZERO, move |event| {
        let _ = tell.send((event.path.to_owned(), event.folder));
    })
    .unwrap();
    for _ in 0..2 {
        fs::create_dir(&gone).unwrap();
        fs::remove_dir(&gone).unwrap();
    }
    let end = Instant::now() + LONG;
    loop {
        let left = end.saturating_duration_since(Instant::now());
        let (path, folder) = told.recv_timeout(left).expect("the folder is told");
        if path == gone {
            assert!(folder);
            break;
        }
    }
}
