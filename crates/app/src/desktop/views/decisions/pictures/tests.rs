use std::io::Cursor;

use agent_interface_roster::views::decisions::Target;
use gpui::{Modifiers, px, size};
use serde_json::{Value, json};

use super::{Held, Source, close};
use crate::desktop::views::{
    Section, ViewEvent,
    test_core::{BoundViewHarness, FakeCore, FakeReply},
};

const DECISIONS: &str =
    include_str!("../../../../../../roster/src/views/fixtures/decisions-pictures.json");
const DECISION: &str = "019b0d4e000004077a108b203c40d5e6";
const VIDEO: &str = "019b4a10c2f07d138e5a6b7c8d9e2b01";
const BYTES: &str = "/api/documents/412/media/019b4a10c2f07d138e5a6b7c8d9e2c01";
const PICTURE: &str = "waiting-image-019b0d4e000004077a108b203c40d5e6-0";
const AGAIN: &str = "waiting-image-again-019b0d4e000004077a108b203c40d5e6-0";
const DOCUMENT: &str = "waiting-image-document-019b0d4e000004077a108b203c40d5e6-0";
const OPTION: &str =
    "waiting-option-019b0d4e000004077a108b203c40d5e6-019b0d4e000004117a108b203c40d5e6";

fn png(width: u32, height: u32) -> FakeReply {
    let mut png = Vec::new();
    image::DynamicImage::new_rgb8(width, height)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    FakeReply::bytes(png)
}

fn open(
    label: &str,
    decisions: FakeReply,
    setup: impl FnOnce(&FakeCore),
    cx: &mut gpui::TestAppContext,
) -> BoundViewHarness {
    let mut h = BoundViewHarness::open_section(
        label,
        Section::Waiting,
        |core| {
            core.route("GET", "/api/decisions", decisions);
            setup(core);
        },
        cx,
    );
    h.wait_until(|pane, _| pane.waiting_decision_ids().is_some());
    // The first draw begins the other reads of the queue. What they come to
    // stands above the decisions, so these keep their place only after.
    h.draw();
    h.wait_until(|pane, cx| {
        let waiting = &pane.reports.waiting;
        let joins = waiting.joins.as_ref().map(|(r, _)| r.read(cx).current);
        let commands = waiting.commands.as_ref().map(|(r, _)| r.read(cx).current);
        let sites = waiting.sites.as_ref().map(|(r, _)| r.read(cx));
        [
            joins.flatten(),
            commands.flatten(),
            sites.and_then(|r| r.current),
            sites.and_then(|r| r.handovers_current()),
        ]
        .iter()
        .all(Option::is_some)
    });
    h.draw();
    h
}

/// How often the picture's bytes were asked for.
fn asked(h: &BoundViewHarness) -> usize {
    let requests = h.core.requests();
    requests.iter().filter(|r| r.path == BYTES).count()
}

/// Wait until the image is as `held` says, and draw it. The still of the
/// Video beside it is read on its own and may be so before.
fn wait_held(h: &mut BoundViewHarness, held: fn(&Held) -> bool) {
    h.wait_until(|pane, _| {
        let mut pictures = pane.reports.waiting.pictures.held.iter();
        pictures.any(|(source, now)| matches!(source, Source::Document { .. }) && held(now))
    });
    h.draw();
}

/// A picture that comes moves nothing, its question can be answered before,
/// it is never drawn larger than it is, and it is read once.
#[gpui::test]
fn a_picture_comes_in_without_moving_the_answers(cx: &mut gpui::TestAppContext) {
    // Without what else it holds, its options are in the window.
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = decisions["items"][0]["details"].as_array_mut().unwrap();
    details.truncate(1);
    let mut held = None;
    let mut h = open(
        "dec-picture",
        FakeReply::ok(decisions),
        |core| held = Some(core.enqueue_held("GET", BYTES, png(64, 36))),
        cx,
    );
    let held = held.unwrap();
    held.wait_arrived();
    let before = h.visual.debug_bounds(OPTION).unwrap();
    assert!(h.visual.debug_bounds(PICTURE).is_none());
    h.visual.simulate_click(before.center(), Modifiers::none());
    assert!(h.read(|pane, _| pane.waiting_pick_option(DECISION).is_some()));

    held.release();
    wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
    assert_eq!(h.visual.debug_bounds(OPTION), Some(before));
    let picture = h.visual.debug_bounds(PICTURE).unwrap();
    assert_eq!(f32::from(picture.size.width), 64.0);
    assert_eq!(f32::from(picture.size.height), 36.0);

    // Drawn again and again, and with the queue read anew.
    let since = h.core.request_cursor();
    h.update(|pane, _, cx| pane.refetch(false, cx));
    h.drive_until_request(since, "GET", "/api/decisions");
    h.draw();
    assert_eq!(asked(&h), 1);

    // Folded, it is let go of.
    h.update(|pane, _, cx| {
        pane.reports.waiting.open.insert(DECISION.into(), false);
        cx.notify();
    });
    h.draw();
    assert!(h.read(|pane, _| pane.reports.waiting.pictures.is_empty()));
    h.finish();
}

/// A picture whose size Core tells has room of that size from the first draw.
#[gpui::test]
fn a_picture_of_a_known_size_has_its_own_room(cx: &mut gpui::TestAppContext) {
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = decisions["items"][0]["details"].as_array_mut().unwrap();
    details.truncate(1);
    let mut tops = Vec::new();
    for (label, known) in [("dec-size-unknown", false), ("dec-size-known", true)] {
        if known {
            decisions["items"][0]["details"][0]["width"] = 200.into();
            decisions["items"][0]["details"][0]["height"] = 100.into();
        }
        let mut held = None;
        let mut h = open(
            label,
            FakeReply::ok(decisions.clone()),
            |core| held = Some(core.enqueue_held("GET", BYTES, png(200, 100))),
            cx,
        );
        let held = held.unwrap();
        held.wait_arrived();
        let before = h.visual.debug_bounds(OPTION).unwrap();
        held.release();
        wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
        assert_eq!(h.visual.debug_bounds(OPTION), Some(before), "{label}");
        let picture = h.visual.debug_bounds(PICTURE).unwrap().size;
        assert_eq!(picture, size(px(200.), px(100.)), "{label}");
        tops.push(f32::from(before.top()));
        h.finish();
    }
    assert_eq!(tops[0] - tops[1], 260.0, "the room of 360 against 100");
}

/// What shows an option stands on it, with the context hidden too. A press on
/// it opens it and chooses nothing; one on its words chooses the option.
#[gpui::test]
fn what_shows_an_option_stands_on_it_and_a_press_only_opens_it(cx: &mut gpui::TestAppContext) {
    const ASKED: &str = "019b4b7e200004017a108b203c40d5e6";
    const FULL: &str =
        "waiting-option-019b4b7e200004017a108b203c40d5e6-019b4b7e200004127a108b203c40d5e6";
    const SHORT: &str =
        "waiting-option-019b4b7e200004017a108b203c40d5e6-019b4b7e200004117a108b203c40d5e6";
    const FORM: &str =
        "waiting-image-019b4b7e200004017a108b203c40d5e6-019b4b7e200004127a108b203c40d5e6-0";
    const GROUND: &str =
        "waiting-image-ground-019b4b7e200004017a108b203c40d5e6-019b4b7e200004127a108b203c40d5e6-0";
    const USE: &str =
        "waiting-video-019b4b7e200004017a108b203c40d5e6-019b4b7e200004117a108b203c40d5e6-0";
    let mut served: Value = serde_json::from_str(include_str!(
        "../../../../../../roster/src/views/fixtures/decision-option-media.json"
    ))
    .unwrap();
    let mut asked = served["response"].take();
    let details = asked["details"].clone();
    // The words about the whole question, the full form's picture and the
    // short form's Video: both options are in the window.
    asked["details"] = json!([details[0], details[4], details[3]]);
    let mut held = None;
    let mut h = open(
        "dec-option-media",
        FakeReply::ok(json!({"items": [asked], "older": null})),
        |core| {
            let gone = json!({"detail": {"reason": "missing"}});
            let still = "/api/videos/019b4a10c2f07d138e5a6b7c8d9e1a01/revisions/42/still";
            core.route("GET", still, FakeReply::json(404, gone));
            let form = "/api/documents/42/media/019a7b2d0a107c3e9a412f6b8c0d1e44";
            held = Some(core.enqueue_held("GET", form, png(1334, 750)));
        },
        cx,
    );
    let held = held.unwrap();
    held.wait_arrived();
    h.visual.simulate_resize(size(px(1000.), px(1800.)));
    h.update(|pane, _, cx| {
        let hidden = &mut pane.reports.waiting.context_hidden;
        hidden.insert(ASKED.into());
        cx.notify();
    });
    h.draw();
    let before = h.visual.debug_bounds(FULL).unwrap();
    h.click(GROUND);
    assert_eq!(h.read(|pane, _| pane.waiting_pick_option(ASKED)), None);
    held.release();
    wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
    assert_eq!(h.visual.debug_bounds(FULL), Some(before));
    let form = h.visual.debug_bounds(FORM).unwrap();
    assert!(before.contains(&form.center()));
    let short = h.visual.debug_bounds(SHORT).unwrap();
    let film = h.visual.debug_bounds(USE).unwrap();
    assert!(short.contains(&film.center()));

    h.click(FORM);
    assert!(h.read(|pane, cx| pane.covers_window(cx)));
    h.update(close);
    h.draw();
    h.click(USE);
    let video = "019b4a10c2f07d138e5a6b7c8d9e1a01".to_owned();
    assert_eq!(videos_asked_for(&h), [(video, Some(42))]);
    assert_eq!(h.read(|pane, _| pane.waiting_pick_option(ASKED)), None);

    let words = gpui::point(form.left() + px(10.), before.bottom() - px(20.));
    h.visual.simulate_click(words, Modifiers::none());
    let chosen = h.read(|pane, _| pane.waiting_pick_option(ASKED));
    assert_eq!(chosen.as_deref(), Some("019b4b7e200004127a108b203c40d5e6"));
    h.finish();
}

/// One not read has another try; one that is gone has none.
#[gpui::test]
fn another_try_is_offered_where_it_can_help(cx: &mut gpui::TestAppContext) {
    let offline = json!({"detail": {"reason": "offline"}});
    let mut h = open(
        "dec-picture-again",
        FakeReply::raw(200, DECISIONS),
        |core| core.route("GET", BYTES, FakeReply::json(503, offline)),
        cx,
    );
    wait_held(&mut h, |held| matches!(held, Held::Failed));
    let gone = json!({"detail": {"reason": "missing"}});
    h.core.route("GET", BYTES, FakeReply::json(404, gone));
    h.click(AGAIN);
    wait_held(&mut h, |held| matches!(held, Held::Gone));
    assert!(h.visual.debug_bounds(AGAIN).is_none());
    assert_eq!(asked(&h), 2);
    h.finish();
}

/// A home that moves says nothing of the picture: no failure is drawn, and it is
/// read again with the next answer.
#[gpui::test]
fn a_picture_refused_while_the_home_moves_is_read_once_core_answers(cx: &mut gpui::TestAppContext) {
    let moving = FakeReply::refused(503, "home_moving", "The home is moving.");
    let mut h = open(
        "dec-picture-moving",
        FakeReply::raw(200, DECISIONS),
        |core| core.route("GET", BYTES, moving),
        cx,
    );
    h.wait_until(|pane, _| {
        let pictures = &pane.reports.waiting.pictures;
        let image = |source: &Source| matches!(source, Source::Document { .. });
        pictures.held.keys().any(image)
    });
    for _ in 0..3 {
        h.draw();
    }
    assert!(h.visual.debug_bounds(AGAIN).is_none());
    assert_eq!(asked(&h), 1);

    h.core.route("GET", BYTES, png(64, 36));
    h.update(|pane, _, cx| pane.refetch(false, cx));
    wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
    assert_eq!(asked(&h), 2);
    h.finish();
}

/// A picture this app can't draw is not read: its Document is the way to it.
#[gpui::test]
fn a_picture_not_shown_here_leads_to_its_document(cx: &mut gpui::TestAppContext) {
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    decisions["items"][0]["details"][0]["media_type"] = "image/avif".into();
    let mut h = open("dec-avif", FakeReply::ok(decisions), |_| (), cx);
    assert!(h.visual.debug_bounds(DOCUMENT).is_some());
    assert_eq!(asked(&h), 0);
    h.finish();
}

/// Its decision gone, the large view hides no native page any more.
#[gpui::test]
fn the_large_view_closes_with_its_decision(cx: &mut gpui::TestAppContext) {
    let mut h = open(
        "dec-picture-large",
        FakeReply::raw(200, DECISIONS),
        |core| core.route("GET", BYTES, png(320, 180)),
        cx,
    );
    wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
    h.click(PICTURE);
    assert!(h.read(|pane, cx| pane.covers_window(cx)));
    let none = json!({"items": [], "older": null});
    h.core.route("GET", "/api/decisions", FakeReply::ok(none));
    h.update(|pane, _, cx| pane.refetch(false, cx));
    h.wait_until(|pane, _| {
        pane.waiting_decision_ids()
            .is_some_and(|ids| ids.is_empty())
    });
    h.draw();
    assert!(!h.read(|pane, cx| pane.covers_window(cx)));
    h.finish();
}

/// A still's room has the Video's shape before it is read, and keeps it
/// without one. A Video no longer found has no room.
#[gpui::test]
fn a_still_has_the_shape_of_its_video(cx: &mut gpui::TestAppContext) {
    const SCREEN: &str = "waiting-video-019b0d4e000004077a108b203c40d5e6-3";
    const MISSING: &str = "waiting-video-019b0d4e000004077a108b203c40d5e6-4";
    const STILL: &str = "/api/videos/019b4a10c2f07d138e5a6b7c8d9e2b01/revisions/57/still";
    let gone = json!({"detail": {"reason": "missing"}});
    let mut held = None;
    let mut h = open(
        "dec-still",
        FakeReply::raw(200, DECISIONS),
        |core| {
            core.route("GET", BYTES, FakeReply::json(404, gone.clone()));
            held = Some(core.enqueue_held("GET", STILL, FakeReply::json(404, gone)));
        },
        cx,
    );
    let held = held.unwrap();
    held.wait_arrived();
    let before = h.visual.debug_bounds(SCREEN).unwrap();
    assert_eq!(f32::from(before.size.width), 640.0);
    assert_eq!(f32::from(before.size.height), 360.0);
    assert!(h.visual.debug_bounds(MISSING).is_none());
    held.release();
    h.wait_until(|pane, _| pane.reports.waiting.pictures.held.len() == 2);
    h.draw();
    assert_eq!(h.visual.debug_bounds(SCREEN), Some(before));
    h.finish();
}

/// The Videos the pane asked to open beside it, each with its version.
fn videos_asked_for(h: &BoundViewHarness) -> Vec<(String, Option<u64>)> {
    let events = h.events.borrow();
    let links = events.iter().filter_map(|event| match event {
        ViewEvent::OpenLinkBeside(link) => Some(&link.target),
        _ => None,
    });
    links
        .filter_map(|target| match target {
            Target::Video {
                video_id,
                revision_id,
            } => Some((video_id.clone(), *revision_id)),
            _ => None,
        })
        .collect()
}

/// A Video linked as context stands at the question, context or not, and a
/// press opens it.
#[gpui::test]
fn a_linked_video_opens_from_the_question(cx: &mut gpui::TestAppContext) {
    const LINK: &str = "waiting-document-019b0d4e000004077a108b203c40d5e6-0";
    let mut h = open("dec-video-link", FakeReply::raw(200, DECISIONS), |_| (), cx);
    h.update(|pane, _, cx| {
        let hidden = &mut pane.reports.waiting.context_hidden;
        hidden.insert(DECISION.into());
        cx.notify();
    });
    h.draw();
    h.click(LINK);
    assert_eq!(videos_asked_for(&h), [(VIDEO.to_owned(), None)]);
    h.finish();
}

/// A press on a Video among the details opens the version the decision was
/// written with, on its still as on the words where that one is gone.
#[gpui::test]
fn a_video_opens_as_the_version_the_decision_shows(cx: &mut gpui::TestAppContext) {
    const SCREEN: &str = "waiting-video-019b0d4e000004077a108b203c40d5e6-0";
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = decisions["items"][0]["details"].as_array_mut().unwrap();
    // Alone, it is in the window.
    *details = vec![details[3].clone()];
    let still = format!("/api/videos/{VIDEO}/revisions/57/still");
    let picture = png(320, 180);
    // A still is read only as the version the decision names.
    details[0]["still"]["sha256"] = picture.digest().into();
    let gone = json!({"detail": {"reason": "missing"}});
    let cases = [
        ("dec-video-still", picture, true),
        ("dec-video-no-still", FakeReply::json(404, gone), false),
    ];
    for (label, reply, shown) in cases {
        let setup = |core: &FakeCore| core.route("GET", &still, reply);
        let mut h = open(label, FakeReply::ok(decisions.clone()), setup, cx);
        h.wait_until(|pane, _| {
            let mut held = pane.reports.waiting.pictures.held.values();
            held.any(|held| match held {
                Held::Shown { .. } => shown,
                Held::Gone => !shown,
                _ => false,
            })
        });
        h.draw();
        h.click(SCREEN);
        assert_eq!(
            videos_asked_for(&h),
            [(VIDEO.to_owned(), Some(57))],
            "{label}"
        );
        h.finish();
    }
}

/// In a narrow window a standing picture is smaller, never squashed or cut,
/// and still nothing moves when it comes.
#[gpui::test]
fn a_standing_picture_keeps_its_shape_in_a_narrow_window(cx: &mut gpui::TestAppContext) {
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = decisions["items"][0]["details"].as_array_mut().unwrap();
    details.truncate(1);
    let mut held = None;
    let mut h = open(
        "dec-picture-narrow",
        FakeReply::ok(decisions),
        |core| held = Some(core.enqueue_held("GET", BYTES, png(300, 600))),
        cx,
    );
    let held = held.unwrap();
    held.wait_arrived();
    h.visual.simulate_resize(size(px(400.), px(900.)));
    h.draw();
    let before = h.visual.debug_bounds(OPTION).unwrap();
    held.release();
    wait_held(&mut h, |held| matches!(held, Held::Shown { .. }));
    assert_eq!(h.visual.debug_bounds(OPTION), Some(before));
    let picture = h.visual.debug_bounds(PICTURE).unwrap().size;
    let (width, height) = (f32::from(picture.width), f32::from(picture.height));
    assert!(height < 300.0, "as tall as the narrow room: {height}");
    assert!((height - 2.0 * width).abs() < 2.0, "{width} by {height}");
    h.finish();
}

/// What follows a Video stands as close under its words where the Video is
/// drawn smaller than it would be as where it has the room it wants.
#[gpui::test]
fn nothing_is_left_open_under_a_video_in_a_narrow_window(cx: &mut gpui::TestAppContext) {
    const SCREENS: [&str; 3] = [
        "waiting-video-019b0d4e000004077a108b203c40d5e6-0",
        "waiting-video-019b0d4e000004077a108b203c40d5e6-1",
        "waiting-video-019b0d4e000004077a108b203c40d5e6-2",
    ];
    let mut decisions: Value = serde_json::from_str(DECISIONS).unwrap();
    let details = decisions["items"][0]["details"].as_array_mut().unwrap();
    // The same words under each; only the first is wider than the window.
    let wide = details[3].clone();
    let mut small = wide.clone();
    small["width"] = 160.into();
    small["height"] = 90.into();
    *details = vec![wide, small.clone(), small];
    let mut h = open("dec-video-narrow", FakeReply::ok(decisions), |_| (), cx);
    h.visual.simulate_resize(size(px(400.), px(900.)));
    h.draw();
    let [wide, small, last] = SCREENS.map(|name| h.visual.debug_bounds(name).unwrap());
    assert!(f32::from(wide.size.width) < 400.0);
    let under = f32::from(small.top() - wide.bottom());
    let usual = f32::from(last.top() - small.bottom());
    assert!(
        (under - usual).abs() < 1.0,
        "{under} under the wide one, {usual} under the small one"
    );
    h.finish();
}
