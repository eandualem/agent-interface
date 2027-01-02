use std::{collections::HashSet, sync::Mutex};

use agent_interface_roster::videos::{Authors, Error, Page, Query};
use gpui::{Entity, TestAppContext, WindowHandle};

use super::*;
use crate::desktop::{
    tests::HeldReply,
    views::{
        Section,
        test_core::{BoundViewHarness, FakeCore, FakeReply},
    },
};

/// Files and versions that are looked for until they are let go, by the
/// video's title: then the file's machine is offline, and the version is
/// there, but for those titled `gone` and `away`.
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

    fn version(&self, title: &str, _: Option<u64>, cancel: &StreamCancel) -> Result<Record, Error> {
        self.look(title, cancel);
        match title {
            "gone" => Err(Error::Missing),
            "away" => Err(Error::Refused(503)),
            _ => Ok((*record(title, "video/mp4")).clone()),
        }
    }

    fn file(&self, record: &Record, cancel: &StreamCancel) -> Result<media::Blocks, media::Error> {
        self.look(&record.title, cancel);
        Err(media::Error::Offline)
    }
}

impl Files {
    fn look(&self, title: &str, cancel: &StreamCancel) {
        let mut asked = self.asked.lock().unwrap();
        asked.push((title.into(), cancel.clone()));
        drop(asked);
        // It answers all the same when stopped, as one on its way does.
        while !self.let_go.lock().unwrap().contains(title) {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.answered.lock().unwrap().insert(title.into());
    }

    /// Let the answer for `title` come and be heard.
    fn answer(&self, cx: &mut TestAppContext, title: &str) {
        self.let_go.lock().unwrap().insert(title.into());
        until(cx, "its answer", |_| {
            self.answered.lock().unwrap().contains(title)
        });
        // The thread tells right after it has the answer.
        std::thread::sleep(Duration::from_millis(20));
        cx.run_until_parked();
    }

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

#[cfg(target_os = "linux")]
#[gpui::test]
fn idle_web_hidden_video_keeps_fast_dispatch_only_during_playback(cx: &mut TestAppContext) {
    use crate::desktop::views::{artifact_web::pump_with, web_placing::dispatch};

    let files = Arc::new(Files::default());
    let source = files.clone();
    let here = cx.add_window(|window, cx| {
        let mut videos = Videos::new(source, window, cx);
        // The first paint must not start list and author reads on real threads.
        videos.next = super::super::Next::End;
        videos.lacks = None;
        videos
    });
    open(cx, here, "boats");
    let wakes = Rc::new(Cell::new(0));
    let counter = wakes.clone();
    let (parked, _task) = here
        .update(cx, |videos, window, cx| {
            let parked = videos.placing.borrow().parked();
            dispatch::register(window.window_handle().window_id(), false, parked.clone());
            let task = pump_with(cx, move || counter.set(counter.get() + 1));
            (parked, task)
        })
        .unwrap();
    cx.run_until_parked();
    let mut after = |event, expected| {
        here.update(cx, |videos, window, cx| {
            if let Some(word) = page::Word::parse(event) {
                videos.heard(Told::Said(word), window, cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        wakes.set(0);
        // A pause can leave one 16 ms turn in flight.
        for _ in 0..15 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.run_until_parked();
        }
        assert_eq!(wakes.get(), expected, "GTK turns in 240 ms after {event}");
    };
    after("play", 15);
    after("waiting", 15);
    after("pause", 1);
    after("play", 15);
    after("ended", 1);
    after("play", 15);
    parked.set(true);
    after("waiting", 1);
    dispatch::forget(&parked);
    here.update(cx, |videos, _, cx| videos.end(None, cx))
        .unwrap();
    cx.run_until_parked();
    files.let_go.lock().unwrap().insert("boats".into());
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
    /// Its title once it was found.
    Sought(Option<String>),
    Player,
    Words(SharedString),
}

fn shown(cx: &mut TestAppContext, videos: WindowHandle<Videos>) -> Shown {
    videos
        .read_with(cx, |videos, _| {
            let Some(open) = &videos.open else {
                return Shown::List;
            };
            match &open.state {
                State::Sought(_) => {
                    Shown::Sought(open.record.as_ref().map(|record| record.title.clone()))
                }
                State::Plays(_) => Shown::Player,
                State::Refused(why) => Shown::Words(why.clone()),
            }
        })
        .unwrap()
}

#[gpui::test]
fn one_video_plays_in_the_app_and_a_late_answer_to_another_ends_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let (here, there) = (window(cx, &files, true), window(cx, &files, true));
    let late = |cx: &mut TestAppContext, title: &str| files.answer(cx, title);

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

/// Before it has a page nobody can tell whether its window is minimised.
#[gpui::test]
fn a_video_put_away_while_it_opens_stands_there_paused(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    for put_away in [false, true] {
        videos
            .update(cx, |videos, window, cx| {
                videos.open(record("boats", "video/mp4"), true, window, cx);
                if put_away {
                    videos.hidden(false);
                }
                videos.heard(Told::Found, window, cx);
                let starts = videos.player().unwrap().starts.get();
                assert_eq!(starts, !put_away);
                videos.back(window, cx);
            })
            .unwrap();
    }
}

/// The page tells it a few times a second, which must not draw the pane anew.
#[gpui::test]
fn a_video_tells_its_moment_and_draws_nothing_for_it(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    // The list is read as the window is first drawn, and its answer draws too.
    until(cx, "the list", |cx| {
        let read = |videos: &Videos, _: &_| videos.next == super::super::Next::End;
        videos.read_with(cx, read).unwrap()
    });
    let moment = |cx: &mut TestAppContext| videos.read_with(cx, |v, _| v.moment()).unwrap();
    assert_eq!(moment(cx), None);
    open(cx, videos, "boats");
    assert_eq!(moment(cx), Some((1, 0)));
    videos.update(cx, |videos, _, _| videos.ready()).unwrap();
    cx.run_until_parked();

    let draws = Rc::new(Cell::new(0));
    let counter = draws.clone();
    let entity = videos.root(cx).unwrap();
    let _seen = cx.update(|cx| cx.observe(&entity, move |_, _| counter.set(counter.get() + 1)));
    // The last is past the 1,000 ms that Core names.
    for (seconds, at_ms) in [(0.4564, 456), (0.25, 250), (1.02, 1_000)] {
        videos
            .update(cx, |videos, window, cx| {
                videos.heard(Told::Said(page::Word::At(seconds)), window, cx)
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(moment(cx), Some((1, at_ms)), "{seconds}");
    }
    assert_eq!(draws.get(), 0);
}

#[gpui::test]
fn a_video_moved_before_its_page_is_ready_stands_there_paused(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let videos = window(cx, &files, true);
    open(cx, videos, "boats");
    videos
        .update(cx, |videos, window, cx| {
            let begins = |videos: &Videos| videos.player().unwrap().begins();
            assert_eq!(begins(videos).as_deref(), Some(page::PLAY));
            videos.stand_at(700);
            // What the page says of its start doesn't undo it.
            videos.heard(Told::Said(page::Word::At(0.)), window, cx);
            assert_eq!(videos.moment(), Some((1, 700)));
            let script = begins(videos).unwrap();
            assert!(script.contains("video.currentTime = 0.7;"), "{script}");
            assert!(script.contains("video.pause()"), "{script}");
            videos.ready();
            videos.heard(Told::Said(page::Word::At(0.7)), window, cx);
            assert_eq!(videos.moment(), Some((1, 700)));

            // Never past its end; at its start it only doesn't begin.
            videos.stand_at(5_000);
            assert_eq!(videos.moment(), Some((1, 1_000)));
            videos.stand_at(0);
            assert_eq!(begins(videos), None);
        })
        .unwrap();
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
    for (agent_name, why) in [
        (None, "Only MP4 videos can be played here"),
        (
            Some("north".to_owned()),
            "Only MP4 videos can be played here. Ask for one with H.264 in Chat",
        ),
    ] {
        let kite = Record {
            agent_name,
            ..(*record("a kite", "video/webm")).clone()
        };
        videos
            .update(cx, |videos, window, cx| {
                videos.open(Arc::new(kite), true, window, cx)
            })
            .unwrap();
        assert_eq!(shown(cx, videos), Shown::Words(why.into()));
    }
    let without = window(cx, &files, false);
    open(cx, without, "boats");
    assert_eq!(shown(cx, without), Shown::Words("It lacks a player".into()));
    assert_eq!(files.wanted("a kite"), None);
    assert_eq!(files.wanted("boats"), None);
}

#[gpui::test]
fn a_version_nobody_waits_for_any_more_opens_nothing(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let files = Arc::new(Files::default());
    let (here, there) = (window(cx, &files, true), window(cx, &files, true));
    let seek = |cx: &mut TestAppContext, title: &'static str| {
        here.update(cx, |videos, window, cx| {
            videos.seek(title, Some(1), window, cx)
        })
        .unwrap();
        until(cx, title, |_| files.wanted(title) == Some(true));
        assert_eq!(shown(cx, here), Shown::Sought(None));
    };
    let back = |cx: &mut TestAppContext| {
        here.update(cx, |videos, window, cx| videos.back(window, cx))
            .unwrap();
        assert_eq!(shown(cx, here), Shown::List);
    };

    // What plays in another pane ends at the press.
    open(cx, there, "river");
    seek(cx, "boats");
    assert_eq!(shown(cx, there), Shown::List);
    // The late answer to the first is not taken for the second.
    seek(cx, "bridge");
    assert_eq!(files.wanted("boats"), Some(false));
    files.answer(cx, "boats");
    assert_eq!(shown(cx, here), Shown::Sought(None));
    files.answer(cx, "bridge");
    assert_eq!(shown(cx, here), Shown::Sought(Some("bridge".into())));

    seek(cx, "kite");
    back(cx);
    assert_eq!(files.wanted("kite"), Some(false));
    files.answer(cx, "kite");
    assert_eq!(shown(cx, here), Shown::List);
    // One opened in another pane meanwhile is not stopped by the answer.
    seek(cx, "pebbles");
    open(cx, there, "lake");
    assert_eq!(files.wanted("pebbles"), Some(false));
    files.answer(cx, "pebbles");
    assert_eq!(shown(cx, here), Shown::List);
    assert_eq!(shown(cx, there), Shown::Player);

    for (title, why) in [
        ("gone", "This video is no longer there"),
        ("away", "This video can't be reached right now"),
    ] {
        seek(cx, title);
        files.answer(cx, title);
        assert_eq!(shown(cx, here), Shown::Words(why.into()));
        back(cx);
    }
    for title in ["river", "lake"] {
        files.answer(cx, title);
    }
}

const BOATS: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";

/// A pane on Documents is asked for version 7 of a video, by that number or as
/// its latest without one, and then the person types in a field. The answers to
/// the reads of its record and its file are held back; without its file no page
/// is made.
fn asked_for_a_version(
    label: &str,
    revision: Option<u64>,
    cx: &mut TestAppContext,
) -> (BoundViewHarness, Entity<Videos>, HeldReply, HeldReply) {
    let version = Record {
        id: 7,
        video_id: BOATS.into(),
        sha256: "a".repeat(64),
        ..(*record("boats", "video/mp4")).clone()
    };
    let video = format!("/api/videos/{BOATS}");
    let (path, reply) = match revision {
        Some(_) => {
            let page = Page {
                items: vec![version],
                ..Page::default()
            };
            let path = format!("{video}/revisions?limit=1&before_id=8");
            (path, serde_json::to_value(page))
        }
        None => (video.clone(), serde_json::to_value(version)),
    };
    let mut pane = BoundViewHarness::open_section(label, Section::Documents, |_| (), cx);
    let reply = FakeReply::ok(reply.unwrap());
    let answer = pane.core.enqueue_held("GET", &path, reply);
    let none = FakeReply::ok(serde_json::json!({}));
    let file = pane
        .core
        .enqueue_held("HEAD", &format!("{video}/revisions/7/file"), none);
    let videos = pane.update(|pane, window, cx| {
        pane.show_video(BOATS, revision, window, cx);
        assert_eq!(pane.view.feed, Some(Section::Videos));
        let videos = pane.videos.clone().unwrap();
        videos.update(cx, |videos, cx| {
            // The same on every system.
            videos.lacks = None;
            assert!(videos.focus.is_focused(window));
            window.focus(&videos.search.read(cx).focus.clone(), cx);
        });
        videos
    });
    answer.wait_arrived();
    pane.draw();
    assert!(pane.visual.debug_bounds("reader-back").is_some());
    (pane, videos, answer, file)
}

fn starts(pane: &BoundViewHarness, videos: &Entity<Videos>) -> Option<bool> {
    pane.read(|_, cx| Some(videos.read(cx).player()?.starts.get()))
}

#[gpui::test]
fn a_version_opens_as_a_card_does_and_leaves_the_keyboard_where_it_is(cx: &mut TestAppContext) {
    opens_as_a_card_does("videos-version", Some(7), cx);
}

#[gpui::test]
fn without_a_version_the_latest_one_opens(cx: &mut TestAppContext) {
    opens_as_a_card_does("videos-latest", None, cx);
}

fn opens_as_a_card_does(label: &str, revision: Option<u64>, cx: &mut TestAppContext) {
    let (mut pane, videos, answer, _file) = asked_for_a_version(label, revision, cx);
    answer.release();
    pane.wait_until(|pane, cx| pane.open_video_title(cx).as_deref() == Some("boats"));
    pane.draw();
    assert_eq!(starts(&pane, &videos), Some(true));
    pane.update(|_, window, cx| {
        let search = &videos.read(cx).search;
        assert!(search.read(cx).focus.is_focused(window));
    });
    drop(videos);
    pane.finish();
}

/// Its list hears no news then, by which a listed one knows that it is on screen.
#[gpui::test]
fn a_moment_of_another_version_opens_over_the_document_too(cx: &mut TestAppContext) {
    let version = |id| Record {
        id,
        video_id: BOATS.into(),
        sha256: "a".repeat(64),
        ..(*record("boats", "video/mp4")).clone()
    };
    let label = "videos-moment-document";
    let mut pane = BoundViewHarness::open_section(label, Section::Documents, |_| (), cx);
    let video = format!("/api/videos/{BOATS}");
    let none = || FakeReply::ok(serde_json::json!({}));
    let _files = [7, 9].map(|id| {
        let file = format!("{video}/revisions/{id}/file");
        pane.core.enqueue_held("HEAD", &file, none())
    });
    let page = Page {
        items: vec![version(7)],
        ..Page::default()
    };
    let page = FakeReply::ok(serde_json::to_value(page).unwrap());
    let path = format!("{video}/revisions?limit=1&before_id=8");
    pane.core.route("GET", &path, page);
    let videos = pane.update(|pane, window, cx| {
        let videos = pane.videos(window, cx).unwrap();
        videos.update(cx, |videos, _| videos.lacks = None);
        pane.open_card_for_test(version(9), window, cx);
        videos
    });
    pane.draw();
    pane.update(|_, window, cx| {
        videos.update(cx, |videos, cx| {
            videos.show_version(BOATS, 7, Some(700), window, cx)
        });
    });
    pane.wait_until(|_, cx| videos.read(cx).moment() == Some((7, 700)));
    assert_eq!(starts(&pane, &videos), Some(false));
    let listed = pane.read(|_, cx| videos.read(cx).open.as_ref().unwrap().listed);
    assert!(!listed, "back to the Document");
    drop(videos);
    pane.finish();
}

/// Neither its record nor its file can be read then: why is said, as only the
/// person opens it again.
#[gpui::test]
fn a_video_opened_while_the_home_is_away_says_so(cx: &mut TestAppContext) {
    use agent_interface_roster::profiles::Error as Profile;
    let video = format!("/api/videos/{BOATS}");
    let version = Record {
        id: 7,
        video_id: BOATS.into(),
        sha256: "a".repeat(64),
        ..(*record("boats", "video/mp4")).clone()
    };
    let version = FakeReply::ok(serde_json::to_value(version).unwrap());
    let refused = |status, code| FakeReply::refused(status, code, "The home is away.");
    for (label, why, status, code) in [
        (
            "moving",
            Profile::HomeMoving { retry_after: 30 },
            503,
            "home_moving",
        ),
        ("moved", Profile::HomeMoved, 409, "home_moved"),
    ] {
        for found in [false, true] {
            let setup = |core: &FakeCore| {
                if found {
                    core.route("GET", &video, version.clone());
                    let file = format!("{video}/revisions/7/file");
                    // Why is asked for with a second request, as HEAD can't say.
                    core.route("HEAD", &file, refused(status, code));
                    core.route("GET", &file, refused(status, code));
                } else {
                    core.route("GET", &video, refused(status, code));
                }
            };
            let label = format!("videos-{label}-{found}");
            let mut pane = BoundViewHarness::open_section(&label, Section::Documents, setup, cx);
            let videos = pane.update(|pane, window, cx| {
                pane.show_video(BOATS, None, window, cx);
                let videos = pane.videos.clone().unwrap();
                videos.update(cx, |videos, _| videos.lacks = None);
                videos
            });
            let mut said = None;
            for _ in 0..500 {
                pane.draw();
                pane.visual.run_until_parked();
                said = pane.read(|_, cx| match &videos.read(cx).open.as_ref()?.state {
                    State::Refused(why) => Some(why.clone()),
                    _ => None,
                });
                if said.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(said.as_deref(), why.home_unread(), "{label}");
            drop(videos);
            pane.finish();
        }
    }
}

/// Why can be longer than the pane is wide: all of it can be read.
#[gpui::test]
fn why_a_video_is_not_shown_wraps_in_a_slim_pane(cx: &mut TestAppContext) {
    let video = format!("/api/videos/{BOATS}");
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let setup = |core: &FakeCore| core.route("GET", &video, moving);
    let mut pane = BoundViewHarness::open_section("videos-slim", Section::Documents, setup, cx);
    let width = gpui::px(240.);
    let slim = gpui::size(width, gpui::px(600.));
    pane.visual.simulate_resize(slim);
    let videos = pane.update(|pane, window, cx| {
        pane.show_video(BOATS, None, window, cx);
        pane.videos.clone().unwrap()
    });
    pane.wait_until(|_, cx| {
        let open = videos.read(cx).open.as_ref();
        open.is_some_and(|open| matches!(open.state, State::Refused(_)))
    });
    pane.draw();
    let line = pane.visual.debug_bounds("list-nothing").unwrap();
    assert!(
        line.left() >= gpui::px(0.) && line.right() <= width,
        "{line:?}"
    );
    assert!(line.size.height > gpui::px(30.), "one row: {line:?}");
    drop(videos);
    pane.finish();
}

/// A person can hand it on, as to the agent that made the video, whether it was
/// opened in the list or from a Document.
#[gpui::test]
fn why_a_video_is_not_shown_can_be_copied(cx: &mut TestAppContext) {
    let why = "It lacks a player";
    let copy = gpui::Keystroke::parse("secondary-c").unwrap();
    let mut wrong = Vec::new();
    for listed in [true, false] {
        let label = format!("videos-copied-{listed}");
        let mut pane = BoundViewHarness::open_section(&label, Section::Documents, |_| {}, cx);
        pane.update(|pane, window, cx| {
            if listed {
                pane.open_section(Section::Videos, window, cx);
            }
            let videos = pane.videos(window, cx).unwrap();
            videos.update(cx, |videos, cx| {
                videos.lacks = Some(why.into());
                videos.open(record("boats", "video/mp4"), listed, window, cx);
            });
        });
        pane.draw();
        let line = pane.visual.debug_bounds("list-nothing").unwrap();
        let (left, none) = (gpui::MouseButton::Left, gpui::Modifiers::none());
        let from = gpui::point(line.left() + gpui::px(1.), line.center().y);
        let to = gpui::point(line.right() + gpui::px(20.), line.center().y);
        pane.visual.simulate_mouse_down(from, left, none);
        pane.visual.simulate_mouse_move(to, left, none);
        pane.visual.simulate_mouse_up(to, left, none);
        pane.draw();
        // Where the video has the keys, and where the pane around it does.
        for has_keys in [true, false] {
            let before = gpui::ClipboardItem::new_string("before".into());
            pane.visual.write_to_clipboard(before);
            if has_keys {
                pane.update(|pane, window, cx| {
                    let videos = pane.videos.clone().unwrap();
                    window.focus(&videos.read(cx).focus.clone(), cx);
                });
                pane.visual.simulate_keystrokes("secondary-c");
            } else {
                pane.update(|pane, window, cx| pane.key(&copy, window, cx));
            }
            let copied = pane.visual.read_from_clipboard();
            let copied = copied.and_then(|item| item.text());
            if copied.as_deref() != Some(why) {
                wrong.push((listed, has_keys, copied));
            }
        }
        pane.finish();
    }
    assert!(wrong.is_empty(), "listed, has the keys, copied: {wrong:?}");
}

#[gpui::test]
fn a_version_found_while_its_pane_is_away_waits_and_stands_there_paused(cx: &mut TestAppContext) {
    let (mut pane, videos, answer, _file) = asked_for_a_version("videos-version-away", Some(7), cx);
    pane.update(|pane, _, cx| pane.set_visible(false, true, cx));
    answer.release();
    pane.wait_until(|pane, cx| pane.open_video_title(cx).as_deref() == Some("boats"));
    pane.draw();
    assert_eq!(starts(&pane, &videos), None);
    pane.update(|pane, _, cx| {
        pane.set_visible(true, false, cx);
        pane.wake(cx);
    });
    pane.draw();
    assert_eq!(starts(&pane, &videos), Some(false));
    drop(videos);
    pane.finish();
}

#[gpui::test]
fn a_tooltip_and_the_keyboard_find_the_page_of_an_open_video(cx: &mut TestAppContext) {
    let (mut pane, videos, answer, _file) = asked_for_a_version("videos-tooltip", None, cx);
    answer.release();
    pane.wait_until(|pane, cx| pane.open_video_title(cx).as_deref() == Some("boats"));
    pane.update(|pane, _, _| {
        let at = gpui::point(gpui::px(40.), gpui::px(20.));
        let tip = gpui::Bounds::new(at, gpui::size(gpui::px(240.), gpui::px(70.)));
        pane.cut_tip(Some(tip));
        assert_eq!(pane.video.borrow().tip, Some(tip));
        pane.cut_tip(None);
        assert_eq!(pane.video.borrow().tip, None);
        #[cfg(target_os = "linux")]
        {
            assert!(!pane.page_pressed());
            pane.video.borrow().set_focused_for_test(true);
            assert!(pane.page_pressed());
        }
    });
    drop(videos);
    pane.finish();
}
