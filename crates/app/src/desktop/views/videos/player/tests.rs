use std::{collections::HashSet, sync::Mutex};

use agent_interface_roster::videos::{Authors, Error, Page, Query};
use gpui::{TestAppContext, WindowHandle};

use super::*;

/// Files that are looked for until they are let go, by the video's title:
/// then their machine is offline.
#[derive(Default)]
struct Files {
    /// What was looked for, and whether it still is wanted.
    asked: Mutex<Vec<(String, StreamCancel)>>,
    let_go: Mutex<HashSet<String>>,
    answered: Mutex<HashSet<String>>,
}

impl Source for Files {
    fn list(&self, _: &Query, _: Option<u64>, _: usize, _: &StreamCancel) -> Result<Page, Error> {
        Ok(Page::default())
    }

    fn authors(&self, _: &StreamCancel) -> Result<Authors, Error> {
        Err(Error::Missing)
    }

    fn still(&self, _: &Record, _: &StreamCancel) -> Result<Vec<u8>, Error> {
        Err(Error::Missing)
    }

    fn file(&self, record: &Record, cancel: &StreamCancel) -> Result<media::Blocks, media::Error> {
        let title = &record.title;
        let mut asked = self.asked.lock().unwrap();
        asked.push((title.clone(), cancel.clone()));
        drop(asked);
        // It answers all the same when stopped, as one on its way does.
        while !self.let_go.lock().unwrap().contains(title) {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.answered.lock().unwrap().insert(title.clone());
        Err(media::Error::Offline)
    }
}

impl Files {
    /// Whether the file of `title` was looked for, and is wanted still.
    fn wanted(&self, title: &str) -> Option<bool> {
        let asked = self.asked.lock().unwrap();
        let (_, cancel) = asked.iter().find(|(asked, _)| asked == title)?;
        Some(cancel.is_live())
    }
}

fn record(title: &str, media_type: &str) -> Arc<Record> {
    Arc::new(Record {
        id: 1,
        video_id: title.into(),
        number: 1,
        author_id: "a".into(),
        author_name: "north".into(),
        agent_name: None,
        title: title.into(),
        created_at: "2026-01-03T08:00:00Z".into(),
        duration_ms: 1_000,
        width: 1920,
        height: 1080,
        media_type: media_type.into(),
        bytes: 1,
        sha256: String::new(),
        still: None,
        supersedes_id: None,
        superseded_by: None,
    })
}

fn window(cx: &mut TestAppContext, files: &Arc<Files>, plays: bool) -> WindowHandle<Videos> {
    let files = files.clone();
    cx.add_window(|window, cx| {
        let mut videos = Videos::new(files, window, cx);
        videos.lacks = (!plays).then(|| "It lacks a player".into());
        videos
    })
}

fn open(cx: &mut TestAppContext, videos: WindowHandle<Videos>, title: &str) {
    videos
        .update(cx, |videos, window, cx| {
            videos.open(record(title, "video/mp4"), true, window, cx)
        })
        .unwrap();
}

/// Let the threads and the app go on until `done`.
fn until(cx: &mut TestAppContext, what: &str, mut done: impl FnMut(&mut TestAppContext) -> bool) {
    for _ in 0..1_000 {
        cx.run_until_parked();
        if done(cx) {
            return;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("{what} never came");
}

/// What stands in the list's place.
#[derive(Debug, PartialEq, Eq)]
enum Shown {
    List,
    Player,
    Words(SharedString),
}

fn shown(cx: &mut TestAppContext, videos: WindowHandle<Videos>) -> Shown {
    videos
        .read_with(cx, |videos, _| {
            match videos.open.as_ref().map(|open| &open.state) {
                None => Shown::List,
                Some(State::Plays(_)) => Shown::Player,
                Some(State::Refused(why)) => Shown::Words(why.clone()),
            }
        })
        .unwrap()
}

#[gpui::test]
fn one_video_plays_in_the_app_and_a_late_answer_to_another_ends_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let (here, there) = (window(cx, &files, true), window(cx, &files, true));
    let late = |cx: &mut TestAppContext, title: &str| {
        files.let_go.lock().unwrap().insert(title.into());
        until(cx, "its answer", |_| {
            files.answered.lock().unwrap().contains(title)
        });
        // The thread tells right after it has the answer.
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    };

    open(cx, here, "boats");
    until(cx, "boats", |_| files.wanted("boats") == Some(true));
    // Opened in another window, the first goes back to its list.
    open(cx, there, "bridge");
    until(cx, "bridge", |_| files.wanted("bridge") == Some(true));
    assert_eq!(files.wanted("boats"), Some(false));
    assert_eq!(shown(cx, here), Shown::List);
    late(cx, "boats");
    assert_eq!(shown(cx, here), Shown::List);
    assert_eq!(shown(cx, there), Shown::Player);

    // Another one in the same pane.
    open(cx, there, "kite");
    until(cx, "kite", |_| files.wanted("kite") == Some(true));
    assert_eq!(files.wanted("bridge"), Some(false));
    late(cx, "bridge");
    assert_eq!(shown(cx, there), Shown::Player);

    // Its own answer counts, and what it says stays when another opens.
    late(cx, "kite");
    let offline = Shown::Words("The machine that has this video is offline".into());
    until(cx, "why", |cx| shown(cx, there) == offline);
    open(cx, here, "pebbles");
    assert_eq!(shown(cx, there), offline);

    // Back, and closed with its window, it is not wanted any more.
    until(cx, "pebbles", |_| files.wanted("pebbles") == Some(true));
    here.update(cx, |videos, window, cx| videos.back(window, cx))
        .unwrap();
    assert_eq!(shown(cx, here), Shown::List);
    assert_eq!(files.wanted("pebbles"), Some(false));
    open(cx, here, "river");
    until(cx, "river", |_| files.wanted("river") == Some(true));
    here.update(cx, |_, window, _| window.remove_window())
        .unwrap();
    until(cx, "its end", |_| files.wanted("river") == Some(false));
    for title in ["pebbles", "river"] {
        late(cx, title);
    }
}

/// From a Document it stands there paused, however long its file takes, and
/// what had the keyboard keeps it, then and as the video ends.
#[gpui::test]
fn only_a_video_of_the_list_starts_and_takes_the_keyboard(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    for listed in [true, false] {
        videos
            .update(cx, |videos, window, cx| {
                let other = videos.search.read(cx).focus.clone();
                window.focus(&other, cx);
                videos.open(record("boats", "video/mp4"), listed, window, cx);
                assert_eq!(videos.player().unwrap().starts.get(), listed);
                assert_eq!(videos.focus.is_focused(window), listed);
                window.focus(&other, cx);
                videos.back(window, cx);
                assert_eq!(videos.focus.is_focused(window), listed);
            })
            .unwrap();
    }
}

/// A second more or less may be a rounding.
#[gpui::test]
fn a_video_the_system_takes_to_be_of_another_length_is_not_played(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    let refused = Shown::Words("This system can't play a video stored this way".into());
    for (seconds, plays) in [
        (1.04, true),
        (1.9, true),
        (2.1, false),
        (f64::INFINITY, false),
        (f64::NAN, false),
    ] {
        open(cx, videos, "boats");
        videos
            .update(cx, |videos, window, cx| {
                videos.heard(Told::Said(page::Word::Length(seconds)), window, cx)
            })
            .unwrap();
        let expected = if plays { &Shown::Player } else { &refused };
        assert_eq!(&shown(cx, videos), expected, "{seconds}");
    }
}

#[gpui::test]
fn what_cannot_be_played_is_refused_before_anything_is_asked(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    videos
        .update(cx, |videos, window, cx| {
            videos.open(record("a kite", "video/webm"), true, window, cx)
        })
        .unwrap();
    assert_eq!(
        shown(cx, videos),
        Shown::Words("Only MP4 videos can be played here".into())
    );
    let without = window(cx, &files, false);
    open(cx, without, "boats");
    assert_eq!(shown(cx, without), Shown::Words("It lacks a player".into()));
    assert_eq!(files.wanted("a kite"), None);
    assert_eq!(files.wanted("boats"), None);
}
