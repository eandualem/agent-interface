use std::{fs, time::Instant};

use agent_interface_code::git::fixtures::git;
use agent_interface_code_text::unsaved::{Question, Stand};
use agent_interface_roster::conversations::code::Side;
use gpui::{Modifiers, Render, TestAppContext, VisualTestContext, Window, div, px, size};

use super::*;

mod pointed;

/// The part of a pane that shows a file.
struct Pane {
    file: Entity<File>,
    /// What each frame had: the text, the words or nothing.
    frames: Vec<String>,
    /// How far sideways which view stood in each frame that another one
    /// followed.
    places: Vec<(gpui::EntityId, f64)>,
    steps: Vec<Step>,
}

impl Render for Pane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let file = self.file.read(cx);
        let (surface, words) = (file.surface().cloned(), file.message().map(str::to_owned));
        let text = file.text();
        let place = surface
            .as_ref()
            .and_then(|view| Some((view.entity_id(), view.read(cx).drawn_across()?)));
        self.places.extend(place);
        let waits = surface
            .as_ref()
            .is_some_and(|surface| surface.update(cx, |surface, _| surface.holds_first_frame()));
        let shown = words.or(text.filter(|_| !waits)).unwrap_or_default();
        if self.frames.last() != Some(&shown) {
            self.frames.push(shown);
        }
        div().size_full().children(surface)
    }
}

type Reader = mpsc::UnboundedSender<Answer>;

/// A file view in a window. The test gives the answers of the reader itself.
fn pane(cx: &mut TestAppContext) -> (Entity<Pane>, Entity<File>, &mut VisualTestContext) {
    // A thread of its own stores what is typed.
    cx.executor().allow_parking();
    let (pane, cx) = cx.add_window_view(|_, cx| {
        let file = cx.new(File::new);
        file.update(cx, |file, _| file.by_hand = Some(Vec::new()));
        cx.observe(&file, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&file, |pane: &mut Pane, _, step: &Step, _| {
            pane.steps.push(*step);
        })
        .detach();
        Pane {
            file,
            frames: Vec::new(),
            places: Vec::new(),
            steps: Vec::new(),
        }
    });
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(600.0), px(400.0)));
    cx.run_until_parked();
    let file = pane.read_with(cx, |pane, _| pane.file.clone());
    (pane, file, cx)
}

fn commit(name: &str) -> Base {
    Base::At {
        commit: name.to_owned(),
        path: "a".to_owned(),
    }
}

/// Open a file where changed ones show their changes. Gives its reader.
fn open(
    file: &Entity<File>,
    path: &str,
    base: Base,
    begin: Begin,
    cx: &mut VisualTestContext,
) -> Reader {
    let target = Target {
        worktree: "/w".into(),
        path: path.to_owned(),
    };
    file.update(cx, |file, cx| {
        file.open(target, base, Mode::Changed, begin, cx);
        file.by_hand.as_ref().unwrap().last().unwrap().0.clone()
    })
}

fn refresh(file: &Entity<File>, base: Base, cx: &mut VisualTestContext) -> Reader {
    file.update(cx, |file, cx| {
        file.refresh(base, Instant::now(), cx);
        file.by_hand.as_ref().unwrap().last().unwrap().0.clone()
    })
}

/// The reader of the read begun last.
fn newest(file: &Entity<File>, cx: &mut VisualTestContext) -> Reader {
    file.read_with(cx, |file, _| {
        file.by_hand.as_ref().unwrap().last().unwrap().0.clone()
    })
}

/// How many reads were begun.
fn reads(file: &Entity<File>, cx: &mut VisualTestContext) -> usize {
    file.read_with(cx, |file, _| file.by_hand.as_ref().unwrap().len())
}

fn tell(reader: &Reader, answers: impl IntoIterator<Item = Answer>, cx: &mut VisualTestContext) {
    for answer in answers {
        // Nobody may listen any more.
        let _ = reader.unbounded_send(answer);
    }
    cx.run_until_parked();
}

fn both(text: &Text, base: &Text) -> [Answer; 2] {
    [
        Answer::Text(text.clone().into()),
        Answer::Base(Some(base.clone())),
    ]
}

fn words(words: &str) -> Answer {
    Answer::failed(words, io::Error::other("a test"))
}

fn wait(milliseconds: u64, cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(Duration::from_millis(milliseconds));
    cx.run_until_parked();
}

/// Two hundred lines that name the file, some of them changed.
fn lines(name: &str, changed: impl Fn(usize) -> bool) -> Text {
    let line = |n| match changed(n) {
        true => format!("{name} changed {n}\n"),
        false => format!("{name} {n}\n"),
    };
    Text::new(&(0..200).map(line).collect::<String>())
}

/// Changes so close that nothing between them is folded away.
fn many(line: usize) -> bool {
    line.is_multiple_of(5)
}

fn whole(text: &Text) -> String {
    text.slice(0..text.end()).into_owned()
}

fn surface(file: &Entity<File>, cx: &mut VisualTestContext) -> Entity<Surface> {
    file.read_with(cx, |file, _| file.surface().unwrap().clone())
}

fn position(file: &Entity<File>, cx: &mut VisualTestContext) -> usize {
    file.read_with(cx, |file, cx| file.position(cx))
}

fn mode(file: &Entity<File>, cx: &mut VisualTestContext) -> Mode {
    let surface = surface(file, cx);
    surface.read_with(cx, |surface, _| surface.mode())
}

fn message(file: &Entity<File>, cx: &mut VisualTestContext) -> Option<String> {
    file.read_with(cx, |file, _| file.message().map(str::to_owned))
}

fn go_to_line(line: usize, file: &Entity<File>, cx: &mut VisualTestContext) {
    file.update(cx, |file, cx| file.go_to_line(line, cx));
    cx.run_until_parked();
    assert_eq!(position(file, cx), line);
}

fn key(name: &str, file: &Entity<File>, cx: &mut VisualTestContext) {
    let key = Keystroke::parse(name).unwrap();
    assert!(file.update(cx, |file, cx| file.key(&key, cx)), "{name}");
    cx.run_until_parked();
}

/// How far sideways a view was drawn, frame by frame.
fn places(view: &Entity<Surface>, pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Vec<f64> {
    // Each frame tells of the one before, so there is one more.
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    let all = pane.read_with(cx, |pane, _| pane.places.clone());
    let of_view = all.iter().filter(|(id, _)| *id == view.entity_id());
    let drawn: Vec<f64> = of_view.map(|(_, place)| *place).collect();
    assert!(!drawn.is_empty(), "no frame of it was seen: {all:?}");
    drawn
}

fn steps(pane: &Entity<Pane>, cx: &mut VisualTestContext) -> Vec<Step> {
    pane.update(cx, |pane, _| std::mem::take(&mut pane.steps))
}

#[gpui::test]
fn nothing_late_of_the_file_before_touches_the_open_one(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let (a, b) = (lines("a", |line| line == 0), lines("b", |line| line == 0));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&a, &lines("a", |_| false)), cx);
    let before = surface(&file, cx);
    for _ in 0..2 {
        key("f7", &file, cx);
    }
    assert_eq!(steps(&pane, cx).last(), Some(&Step::Next), "as it should");

    // One answer is on its way when the other file is opened, others come after.
    let late = refresh(&file, commit("two"), cx);
    late.unbounded_send(Answer::Text(lines("late", |_| false).into()))
        .unwrap();
    let reader = open(&file, "b", commit("two"), Begin::Line(0), cx);
    let nothing_came = |cx: &mut VisualTestContext| {
        file.read_with(cx, |file, _| {
            assert!(file.is_showing(Path::new("/w"), "b"));
            assert_eq!(file.message(), None);
            assert!(!file.is_idle(), "it is still being read");
        });
        assert_eq!(surface(&file, cx), before);
        assert_eq!(position(&file, cx), 0);
    };
    tell(&late, [Answer::Base(Some(lines("late", many)))], cx);
    nothing_came(cx);
    tell(&late, [words("gone")], cx);
    nothing_came(cx);

    // The file before is still on screen, and so are its steps.
    let step = |cx: &mut VisualTestContext| {
        for name in ["f7", "f7", "shift-f7", "shift-f7"] {
            before.update(cx, |surface, cx| {
                surface.key(&Keystroke::parse(name).unwrap(), cx);
            });
            cx.run_until_parked();
        }
    };
    step(cx);
    assert_eq!(steps(&pane, cx), []);

    tell(&reader, both(&b, &lines("b", |_| false)), cx);
    tell(&late, both(&a, &a), cx);
    step(cx);
    assert_eq!(steps(&pane, cx), []);
    let text = file.read_with(cx, |file, _| file.text());
    assert_eq!(text, Some(whole(&b)));
    for _ in 0..2 {
        key("f7", &file, cx);
    }
    assert_eq!(steps(&pane, cx).last(), Some(&Step::Next));
}

/// It stays on screen until the other one can be drawn, and has the keyboard until then.
#[gpui::test]
fn no_letter_goes_into_the_file_before_once_another_is_opened(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let text = Text::new("one\n");
    let reader = open(&file, "a", Base::Same, Begin::Line(0), cx);
    tell(&reader, both(&text, &text), cx);
    let before = surface(&file, cx);
    let typed = |cx: &mut VisualTestContext| {
        before.read_with(cx, |view, _| {
            let [typed, _] = view.texts();
            (view.has_caret(), typed.slice(0..typed.end()).into_owned())
        })
    };
    cx.update(|window, cx| window.focus(&file.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter x");
    // The same one opened again is no other.
    open(&file, "a", Base::Same, Begin::Line(0), cx);
    cx.simulate_keystrokes("y");
    assert_eq!(typed(cx), (true, "xyone\n".to_owned()));

    // Nothing is read of this one yet.
    open(&file, "b", Base::Same, Begin::Line(0), cx);
    cx.run_until_parked();
    assert_eq!(surface(&file, cx), before);
    cx.simulate_keystrokes("z backspace");
    assert_eq!(typed(cx), (false, "xyone\n".to_owned()));
}

#[gpui::test]
fn one_file_gives_way_to_another_without_an_empty_frame(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    file.update(cx, |file, cx| file.show_message("Choose a file", cx));
    let mut frames = vec!["Choose a file".to_owned()];
    cx.run_until_parked();
    pane.update(cx, |pane, _| pane.frames.clear());
    for name in ["a", "b", "c"] {
        let text = lines(name, many);
        let reader = open(&file, name, commit("one"), Begin::Line(0), cx);
        wait(100, cx);
        tell(&reader, [Answer::Text(text.clone().into())], cx);
        let base = lines(name, |_| false);
        tell(&reader, [Answer::Base(Some(base))], cx);
        frames.push(whole(&text));
    }
    let drawn = pane.read_with(cx, |pane, _| pane.frames.clone());
    assert_eq!(drawn, frames);
    assert_eq!(message(&file, cx), None);
}

#[gpui::test]
fn what_takes_long_comes_step_by_step(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "b", Base::Same, Begin::Line(0), cx);
    tell(&reader, both(&base, &base), cx);

    let reader = open(&file, "a", Base::Pending, Begin::Line(98), cx);
    wait(149, cx);
    assert_eq!(message(&file, cx), None);
    wait(1, cx);
    assert_eq!(message(&file, cx).as_deref(), Some(READING));
    assert!(file.read_with(cx, |file, _| file.surface().is_none()));
    tell(&reader, [Answer::Text(text.clone().into())], cx);
    assert_eq!(message(&file, cx), None);
    assert_eq!((mode(&file, cx), position(&file, cx)), (Mode::Whole, 98));
    let plain = surface(&file, cx);

    // Nobody knows yet whether there is a change to go to.
    key("f7", &file, cx);
    let reader = refresh(&file, commit("one"), cx);
    key("f7", &file, cx);
    tell(&reader, [Answer::Text(text.clone().into())], cx);
    key("f7", &file, cx);
    assert_eq!(steps(&pane, cx), []);
    assert_eq!(surface(&file, cx), plain);
    go_to_line(63, &file, cx);

    tell(&reader, [Answer::Base(Some(base))], cx);
    assert_ne!(surface(&file, cx), plain);
    assert_eq!((mode(&file, cx), position(&file, cx)), (Mode::Changed, 63));
}

#[gpui::test]
fn a_step_leads_to_a_change_that_was_not_known_yet(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let text = lines("a", |line| line > 100 && many(line));
    let base = lines("a", |_| false);
    for has_scrolled in [false, true] {
        let begin = Begin::Change(GoTo::Last);
        file.update(cx, File::clear);
        let reader = open(&file, "a", Base::Pending, begin, cx);
        tell(&reader, [Answer::Text(text.clone().into())], cx);
        wait(150, cx);
        assert_eq!(position(&file, cx), 0);
        if has_scrolled {
            key("pagedown", &file, cx);
            assert!(position(&file, cx) > 0);
            key("home", &file, cx);
        }
        let reader = refresh(&file, commit("one"), cx);
        tell(&reader, both(&text, &base), cx);
        assert_eq!(mode(&file, cx), Mode::Changed);
        assert_eq!(position(&file, cx) == 0, has_scrolled);
    }
}

#[gpui::test]
fn a_text_without_a_base_leads_on_at_once(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    let text = lines("a", many);
    tell(&reader, [Answer::Text(text.into()), Answer::Base(None)], cx);
    assert_eq!(mode(&file, cx), Mode::Whole);
    key("f7", &file, cx);
    key("shift-f7", &file, cx);
    assert_eq!(steps(&pane, cx), [Step::Next, Step::Previous]);
}

#[gpui::test]
fn the_reader_stays_where_they_are_when_text_or_base_change(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    let first = surface(&file, cx);
    go_to_line(97, &file, cx);
    cx.update(|window, cx| {
        let focus = file.focus_handle(cx);
        window.focus(&focus, cx);
    });

    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&text, &base), cx);
    assert_eq!(
        (surface(&file, cx), position(&file, cx)),
        (first.clone(), 97)
    );

    // An agent puts three lines in above.
    let text = Text::new(&("new\n".repeat(3) + &whole(&text)));
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&text, &base), cx);
    assert_eq!(
        (surface(&file, cx), position(&file, cx)),
        (first.clone(), 100)
    );

    // A commit, which has some of the changes.
    let reader = refresh(&file, commit("two"), cx);
    let base = lines("a", |line| line.is_multiple_of(10));
    tell(&reader, both(&text, &base), cx);
    assert_ne!(surface(&file, cx), first);
    assert_eq!(position(&file, cx), 100);
    cx.simulate_keystrokes("pagedown");
    assert!(
        position(&file, cx) > 100,
        "the keyboard is still in the code"
    );
}

/// Whether they have found something or not, and also where a line was pointed at before.
#[gpui::test]
fn the_first_base_leaves_who_looks_for_something_where_they_are(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let text = lines("a", |line| line == 100);
    let base = Text::new(&("gone\n".repeat(60) + &whole(&lines("a", |line| line == 150))));
    for (path, is_pointed, is_there) in [("a", false, true), ("b", false, false), ("c", true, true)]
    {
        let begin = Begin::Change(GoTo::Last);
        let reader = open(&file, path, commit("one"), begin, cx);
        tell(&reader, [Answer::Text(text.clone().into())], cx);
        wait(150, cx);
        let (before, place) = (surface(&file, cx), text.line(1));
        file.update(cx, |file, cx| {
            if is_pointed {
                let place = Place {
                    path: path.to_owned(),
                    first_line: Some(150),
                    last_line: Some(150),
                    side: Side::Current,
                    commit: None,
                };
                file.point_at(&place, cx);
            }
            file.stay_here(cx);
        });
        let found = is_there.then(|| place.clone());
        before.update(cx, |surface, cx| {
            assert!(surface.show_found(text.version(), found, cx));
        });
        cx.run_until_parked();

        tell(&reader, [Answer::Base(Some(base.clone()))], cx);
        let after = surface(&file, cx);
        assert_ne!(after, before, "the same view");
        assert!(position(&file, cx) <= 1, "{path}");
        after.read_with(cx, |surface, _| {
            assert_eq!(surface.asked().from == place, is_there);
            assert!(!is_there || surface.shows_line(1), "{path}");
        });
    }
}

#[gpui::test]
fn a_new_base_leaves_selected_what_was_out_of_its_fold(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let [text, base, next] =
        [[3, 90], [3, 91], [4, 91]].map(|changed| lines("a", move |line| changed.contains(&line)));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    let before = surface(&file, cx);
    let place = text.line(50);
    before.update(cx, |surface, cx| {
        assert!(surface.show_found(text.version(), Some(place.clone()), cx));
    });
    cx.run_until_parked();

    let reader = refresh(&file, commit("two"), cx);
    tell(&reader, both(&text, &next), cx);
    let after = surface(&file, cx);
    assert_ne!(after, before, "the same view");
    after.read_with(cx, |surface, _| {
        assert_eq!(surface.asked().from, place);
        assert!(surface.shows_line(50), "out of sight");
    });
}

#[gpui::test]
fn a_new_base_leaves_the_reader_far_along_a_long_line(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let text = Text::new(&("x".repeat(500) + "\n" + &whole(&lines("a", many))));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &lines("a", |_| false)), cx);
    let first = surface(&file, cx);
    for _ in 0..20 {
        key("right", &file, cx);
    }
    let across = first.read_with(cx, |surface, _| surface.drawn_across());
    assert!(across > Some(0.0));
    pane.update(cx, |pane, _| pane.places.clear());

    let reader = refresh(&file, commit("two"), cx);
    let base = lines("a", |line| line.is_multiple_of(10));
    tell(&reader, both(&text, &base), cx);
    let second = surface(&file, cx);
    assert_ne!(second, first);
    let now = second.read_with(cx, |surface, _| surface.drawn_across());
    assert_eq!(now, across);
    // Nor did it stand at the start of the lines for a frame before that.
    let drawn = places(&second, &pane, cx);
    assert!(
        drawn.iter().all(|place| Some(*place) == across),
        "{drawn:?}"
    );
}

#[test]
fn prose_is_told_from_code_by_its_name() {
    for (path, wanted) in [
        ("docs/guide.md", true),
        ("notes.TXT", true),
        ("docs/index.rst", true),
        ("README", true),
        ("sub/license", true),
        ("src/main.rs", false),
        ("readme.py", false),
        ("Makefile", false),
        ("txt", false),
    ] {
        let path = Path::new(path);
        let language = Language::of(path, b"");
        assert_eq!(is_prose(path, language), wanted, "{path:?}");
    }
}

/// All of the text is one paragraph, far longer than the view is high.
#[gpui::test]
fn a_new_base_leaves_the_reader_in_the_middle_of_a_paragraph(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let words: String = (0..1000).map(|n| format!("w{n:03} ")).collect();
    let text = Text::new(&words);
    let reader = open(&file, "a.txt", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &Text::new("")), cx);
    let first = surface(&file, cx);
    for _ in 0..3 {
        key("down", &file, cx);
    }
    let drawn = |surface: &Entity<Surface>, cx: &mut VisualTestContext| {
        surface.read_with(cx, |surface, _| surface.drawn_first().unwrap())
    };
    let there = drawn(&first, cx);
    assert!(there.start > 0 && there.end < words.len(), "{there:?}");

    let reader = refresh(&file, commit("two"), cx);
    tell(&reader, both(&text, &Text::new("another\n")), cx);
    let second = surface(&file, cx);
    assert_ne!(second, first);
    assert_eq!(drawn(&second, cx), there);
}

/// Its base is another one, and the view for that waits to be drawn.
#[gpui::test]
fn lines_are_broken_also_in_the_view_that_is_still_coming(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let text = lines("a", many);
    let reader = open(&file, "a.rs", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &Text::new("")), cx);
    let first = surface(&file, cx);
    refresh(&file, commit("two"), cx);
    file.update(cx, |file, cx| {
        for answer in both(&text, &lines("a", |_| false)) {
            file.take(answer, cx);
        }
        assert!(file.coming.is_some());
        file.toggle_wrapping(cx);
    });
    cx.run_until_parked();
    let second = surface(&file, cx);
    assert_ne!(second, first);
    assert!(second.read_with(cx, |surface, _| surface.is_wrapped()));
}

/// The only long line is one that was taken out, and that is committed.
#[gpui::test]
fn a_new_view_of_short_lines_never_stands_beside_them(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let text = lines("a", many);
    let base = Text::new(&("x".repeat(500) + "\n" + &whole(&text)));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    let first = surface(&file, cx);
    for _ in 0..20 {
        key("right", &file, cx);
    }
    let across = first.read_with(cx, |surface, _| surface.drawn_across());
    assert!(across > Some(0.0));
    pane.update(cx, |pane, _| pane.places.clear());

    let reader = refresh(&file, commit("two"), cx);
    tell(&reader, both(&text, &text), cx);
    let second = surface(&file, cx);
    assert_ne!(second, first);
    let drawn = places(&second, &pane, cx);
    assert!(drawn.iter().all(|place| *place == 0.0), "{drawn:?}");
}

#[gpui::test]
fn only_a_file_that_has_changed_is_shown_by_its_changes(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "a", Base::Same, Begin::Line(0), cx);
    tell(&reader, both(&base, &base), cx);
    assert_eq!(mode(&file, cx), Mode::Whole);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&text, &base), cx);
    assert_eq!(mode(&file, cx), Mode::Changed);

    // It is chosen for the open file, also while that is not on screen yet.
    let before = surface(&file, cx);
    open(&file, "b", commit("one"), Begin::Line(0), cx);
    file.update(cx, |file, cx| {
        for answer in both(&text, &base) {
            file.take(answer, cx);
        }
        assert!(file.coming.is_some());
        file.set_mode(Mode::Whole, cx);
        assert_eq!(before.read(cx).mode(), Mode::Changed);
    });
    cx.run_until_parked();
    assert_ne!(surface(&file, cx), before);
    assert_eq!(mode(&file, cx), Mode::Whole);
    let shown = surface(&file, cx);
    file.update(cx, |file, cx| file.set_mode(Mode::Changed, cx));
    assert_eq!(
        (surface(&file, cx), mode(&file, cx)),
        (shown, Mode::Changed)
    );
}

#[gpui::test]
fn words_in_place_of_a_text_keep_the_line_and_let_a_step_through(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    go_to_line(98, &file, cx);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, [words("This file is empty")], cx);
    assert_eq!(message(&file, cx).as_deref(), Some("This file is empty"));
    assert!(file.read_with(cx, |file, _| file.surface().is_none()));
    assert_eq!(position(&file, cx), 98);
    key("f7", &file, cx);
    key("shift-f7", &file, cx);
    assert_eq!(steps(&pane, cx), [Step::Next, Step::Previous]);

    let reader = refresh(&file, commit("one"), cx);
    key("f7", &file, cx);
    assert_eq!(steps(&pane, cx), [], "there may be a text again");
    tell(&reader, both(&text, &base), cx);
    assert_eq!(message(&file, cx), None);
    assert_eq!(position(&file, cx), 98);
}

#[gpui::test]
fn a_file_that_is_written_all_the_time_is_shown_and_then_read_once_more(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let base = lines("a", |_| false);
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&lines("a", many), &base), cx);
    let view = surface(&file, cx);
    go_to_line(98, &file, cx);

    let reader = refresh(&file, commit("one"), cx);
    for _ in 0..3 {
        refresh(&file, commit("one"), cx);
    }
    assert_eq!(reads(&file, cx), 2, "the one that runs goes to its end");
    let second = lines("a", |line| line % 5 == 1);
    tell(&reader, both(&second, &base), cx);
    let text = |cx: &mut VisualTestContext| file.read_with(cx, |file, _| file.text());
    assert_eq!(text(cx), Some(whole(&second)));
    assert_eq!(reads(&file, cx), 3, "once for all that came meanwhile");

    let third = lines("a", |line| line % 5 == 2);
    let reader = newest(&file, cx);
    tell(&reader, both(&third, &base), cx);
    assert_eq!(text(cx), Some(whole(&third)));
    assert_eq!(reads(&file, cx), 3);
    assert!(file.read_with(cx, |file, _| file.is_idle()));
    assert_eq!((surface(&file, cx), position(&file, cx)), (view, 98));
}

#[gpui::test]
fn a_text_stays_when_its_read_fails_while_it_is_written(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    go_to_line(98, &file, cx);

    let gone = || [words("This file is no longer there")];
    for is_written_on in [true, false] {
        let (view, before) = (surface(&file, cx), reads(&file, cx));
        let reader = refresh(&file, commit("one"), cx);
        refresh(&file, commit("one"), cx);
        tell(&reader, gone(), cx);
        assert_eq!(message(&file, cx), None);
        assert_eq!(surface(&file, cx), view);
        assert_eq!(reads(&file, cx), before + 2);

        // The second time in a row it is told, however much is written.
        let reader = newest(&file, cx);
        if is_written_on {
            refresh(&file, commit("one"), cx);
        }
        tell(&reader, gone(), cx);
        assert_eq!(
            message(&file, cx).as_deref(),
            Some("This file is no longer there")
        );
        assert_eq!(reads(&file, cx), before + 2 + usize::from(is_written_on));

        // The reads go on, and a text that is good again comes back.
        if !is_written_on {
            refresh(&file, commit("one"), cx);
        }
        let reader = newest(&file, cx);
        tell(&reader, both(&text, &base), cx);
        assert_eq!((message(&file, cx), position(&file, cx)), (None, 98));
    }
}

/// A save has a hand on the file, so what is read meanwhile says nothing.
#[gpui::test]
fn a_text_that_was_read_during_a_save_is_told_again(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let (text, base) = (lines("a", many), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    let view = surface(&file, cx);
    cx.update(|window, cx| window.focus(&file.focus_handle(cx), cx));
    cx.simulate_keystrokes("enter x");
    let save = view.update(cx, |view, _| {
        let [typed, _] = view.texts();
        view.saving.disk.save(&typed).unwrap()
    });
    let stand = |cx: &mut VisualTestContext| {
        view.update(cx, |view, _| {
            let [typed, _] = view.texts();
            view.saving.disk.weigh(&typed)
        })
    };

    let other = lines("a", |line| line % 5 == 1);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&other, &base), cx);
    assert!(matches!(stand(cx), Stand::Unsaved));
    // It is broken off.
    drop(save);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&other, &base), cx);
    assert!(matches!(stand(cx), Stand::Ask(Question::Changed(..))));
    assert_eq!(surface(&file, cx), view);
}

#[gpui::test]
fn a_reader_that_breaks_down_does_not_hold_up_the_next(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    file.update(cx, |file, _| file.by_hand = Some(Vec::new()));
    drop(reader);
    cx.run_until_parked();
    assert_eq!(
        message(&file, cx).as_deref(),
        Some("Could not read this file")
    );
    let text = lines("a", many);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&text, &lines("a", |_| false)), cx);
    assert_eq!(message(&file, cx), None);
}

/// F7 pressed twice, or held, where a deleted file is among the changed ones.
#[gpui::test]
fn no_step_skips_a_file_that_is_not_on_screen_yet(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    file.update(cx, |file, cx| {
        file.show_message("Deleted in this worktree", cx);
    });
    open(&file, "c", commit("one"), Begin::Change(GoTo::First), cx);
    let (text, base) = (lines("c", many), lines("c", |_| false));
    file.update(cx, |file, cx| {
        for answer in both(&text, &base) {
            file.take(answer, cx);
        }
        // All is read, but its view cannot be drawn yet, and the words are
        // still those of the file before.
        assert!(file.coming.is_some() && file.words.is_some());
        assert!(file.key(&Keystroke::parse("f7").unwrap(), cx));
    });
    cx.run_until_parked();
    assert_eq!(steps(&pane, cx), []);
    let shown = file.read_with(cx, |file, _| file.text());
    assert_eq!(shown, Some(whole(&text)));
}

/// What is said in place of a text, if no text is there to be drawn.
fn said(file: &Entity<File>, cx: &mut VisualTestContext) -> Option<String> {
    file.read_with(cx, |file, _| {
        let words = file.message().map(str::to_owned);
        assert_eq!(words.is_none(), file.surface().is_some(), "{words:?}");
        words
    })
}

fn set_mode(mode: Mode, file: &Entity<File>, cx: &mut VisualTestContext) {
    file.update(cx, |file, cx| file.set_mode(mode, cx));
    cx.run_until_parked();
}

#[gpui::test]
fn an_emptied_file_says_so_where_no_line_taken_out_is_shown(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let (text, base) = (Text::new(""), lines("a", |_| false));
    let reader = open(&file, "a", commit("one"), Begin::Line(0), cx);
    tell(&reader, both(&text, &base), cx);
    assert_eq!(said(&file, cx), None, "the lines taken out are shown");
    let view = surface(&file, cx);
    for _ in 0..2 {
        set_mode(Mode::Whole, &file, cx);
        assert_eq!(said(&file, cx).as_deref(), Some("This file is empty"));
        key("f7", &file, cx);
        key("shift-f7", &file, cx);
        assert_eq!(steps(&pane, cx), [Step::Next, Step::Previous]);
        set_mode(Mode::Changed, &file, cx);
        assert_eq!(said(&file, cx), None);
        assert_eq!(surface(&file, cx), view, "with the place in it");
    }
}

#[gpui::test]
fn an_empty_text_says_so_before_its_base_is_there_and_until_it_is_written(cx: &mut TestAppContext) {
    let (pane, file, cx) = pane(cx);
    let (empty, base) = (Text::new(""), lines("a", |_| false));
    let reader = open(&file, "a", Base::Pending, Begin::Line(0), cx);
    set_mode(Mode::Whole, &file, cx);
    tell(&reader, [Answer::Text(empty.clone().into())], cx);
    wait(150, cx);
    assert_eq!(said(&file, cx).as_deref(), Some("This file is empty"));
    key("f7", &file, cx);
    assert_eq!(steps(&pane, cx), [], "nobody knows yet what changed");

    // The view with the changes was never drawn, and a step leads on from it.
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&empty, &base), cx);
    assert_eq!(said(&file, cx).as_deref(), Some("This file is empty"));
    key("f7", &file, cx);
    assert_eq!(steps(&pane, cx), [Step::Next]);

    let text = lines("a", many);
    let reader = refresh(&file, commit("one"), cx);
    tell(&reader, both(&text, &base), cx);
    assert_eq!(said(&file, cx), None);
    let drawn = pane.read_with(cx, |pane, _| pane.frames.last().cloned());
    assert_eq!(drawn, Some(whole(&text)));
}

/// The words of the one before stay for a moment, and nobody has clicked there to type
/// in this one.
#[gpui::test]
fn the_words_of_an_empty_file_bring_no_caret_to_the_next_one(cx: &mut TestAppContext) {
    let (_, file, cx) = pane(cx);
    let types = |cx: &mut VisualTestContext| {
        let types = file.update_in(cx, |file, window, cx| file.type_in_empty(window, cx));
        cx.run_until_parked();
        types
    };
    let says_empty = |file: &Entity<File>, cx: &mut VisualTestContext| {
        let reader = open(file, "a", Base::Same, Begin::Line(0), cx);
        let empty = Answer::Words(reading::EMPTY.to_owned(), Ok(Text::new("").into()));
        tell(&reader, [empty], cx);
        assert_eq!(said(file, cx).as_deref(), Some(reading::EMPTY));
    };
    says_empty(&file, cx);
    let reader = open(&file, "b", Base::Same, Begin::Line(0), cx);
    assert_eq!(said(&file, cx).as_deref(), Some(reading::EMPTY));
    assert!(!types(cx));
    tell(&reader, [words("Not a text file")], cx);
    assert!(!types(cx), "it has other words");

    says_empty(&file, cx);
    let before = reads(&file, cx);
    assert!(types(cx));
    assert_eq!(said(&file, cx), None);
    // The view is told what the disk has, which can be another text by now.
    assert_eq!(reads(&file, cx), before + 1);
    let text = Text::new("one\n");
    tell(&newest(&file, cx), both(&text, &text), cx);
    let view = surface(&file, cx);
    let [shown, _] = view.read_with(cx, |view, _| view.texts());
    assert_eq!(shown.slice(0..shown.end()), "one\n");
}

/// Git keeps LF for the file and writes CRLF, and an agent has put in a line with LF.
#[gpui::test]
fn a_change_put_back_has_the_line_endings_of_the_checkout(cx: &mut TestAppContext) {
    let folder = tempfile::tempdir().unwrap();
    let worktree = folder.path().canonicalize().unwrap();
    let at = worktree.join("a");
    git(&worktree, &["init", "-q"]);
    fs::write(worktree.join(".gitattributes"), "a text eol=crlf\n").unwrap();
    fs::write(&at, "one\ntwo\nthree\nfour\n").unwrap();
    git(&worktree, &["add", "-A"]);
    git(&worktree, &["commit", "-qm", "first"]);
    fs::remove_file(&at).unwrap();
    git(&worktree, &["checkout", "--", "a"]);
    let checkout = fs::read(&at).unwrap();
    assert_eq!(checkout, b"one\r\ntwo\r\nthree\r\nfour\r\n");
    fs::write(&at, "one\r\nother\nthree\r\nfour\r\n").unwrap();

    let (_, file, cx) = pane(cx);
    let base = Base::At {
        commit: git(&worktree, &["rev-parse", "HEAD"]),
        path: "a".to_owned(),
    };
    let target = Target {
        worktree,
        path: "a".to_owned(),
    };
    file.update(cx, |file, cx| {
        file.by_hand = None;
        file.open(target, base, Mode::Changed, Begin::Line(0), cx);
    });
    let settle = |is_done: &dyn Fn() -> bool, cx: &mut VisualTestContext| {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !is_done() || !file.read_with(cx, |file, _| file.is_idle()) {
            assert!(Instant::now() < deadline, "it takes too long");
            std::thread::sleep(Duration::from_millis(2));
            cx.run_until_parked();
        }
    };
    settle(&|| true, cx);
    let view = surface(&file, cx);
    let places = |cx: &mut VisualTestContext| view.read_with(cx, |view, _| view.places_of(0));
    let [line, _] = places(cx);
    cx.simulate_mouse_move(line.unwrap(), None, Modifiers::none());
    cx.run_until_parked();
    let [_, button] = places(cx);
    cx.simulate_click(button.unwrap(), Modifiers::none());
    cx.simulate_keystrokes("secondary-s");
    settle(&|| fs::read(&at).unwrap() == checkout, cx);
}

#[gpui::test]
fn a_file_is_read_from_the_disk(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let folder = tempfile::tempdir().unwrap();
    let worktree = folder.path().canonicalize().unwrap();
    fs::write(worktree.join("a"), "one\n").unwrap();
    let (_, file, cx) = pane(cx);
    let target = Target {
        worktree: worktree.clone(),
        path: "a".to_owned(),
    };
    file.update(cx, |file, cx| {
        file.by_hand = None;
        file.open(target, Base::Same, Mode::Changed, Begin::Line(0), cx);
    });
    let deadline = Instant::now() + Duration::from_secs(15);
    while !file.read_with(cx, |file, _| file.is_idle()) {
        assert!(Instant::now() < deadline, "nothing was read");
        std::thread::sleep(Duration::from_millis(2));
        cx.run_until_parked();
    }
    let text = |cx: &mut VisualTestContext| file.read_with(cx, |file, _| file.text());
    assert_eq!(text(cx).as_deref(), Some("one\n"));
    assert!(file.read_with(cx, |file, _| file.is_showing(&worktree, "a")));

    file.update(cx, File::clear);
    assert_eq!((text(cx), message(&file, cx)), (None, None));
    assert!(!file.read_with(cx, |file, _| file.is_showing(&worktree, "a")));
}
