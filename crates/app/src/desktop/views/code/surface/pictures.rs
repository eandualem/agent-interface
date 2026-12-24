//! Pictures of a file to look at. See `scenarios::pictures` for how to draw
//! them; these are drawn with
//!
//! ```sh
//! PICTURES=/tmp/pictures cargo nextest run -p agent-interface-app \
//!     code::surface::pictures --run-ignored only
//! ```

use agent_interface_code_text::{
    colour::Language,
    text::{Selection, Text},
};
use gpui::Entity;

use super::*;
use crate::desktop::{design::colors, scenarios::pictures::draw};

/// The file as it was. No line of it is anybody's.
const BASE: &str = r#"//! Ferries, and the quays they cross between.

use std::{collections::BTreeMap, time::Duration};

/// The longest a ferry waits for one more passenger.
const PATIENCE: Duration = Duration::from_secs(90);

/// A boat that goes back and forth.
#[derive(Clone, Debug, Default)]
pub struct Ferry {
    name: String,
    seats: usize,
    aboard: Vec<Passenger>,
}

impl Ferry {
    pub fn new(name: &str, seats: usize) -> Self {
        Self {
            name: name.to_owned(),
            seats,
            aboard: Vec::new(),
        }
    }

    /// How many more can come aboard.
    pub fn free(&self) -> usize {
        self.seats - self.aboard.len()
    }

    pub fn board(&mut self, passenger: Passenger) -> bool {
        if self.free() == 0 {
            return false;
        }
        self.aboard.push(passenger);
        true
    }
}

/// What a crossing costs, by the hour of the day.
pub fn fares() -> BTreeMap<u8, f32> {
    let mut fares = BTreeMap::new();
    for hour in 0..24 {
        let fare = if hour < 6 { 4.5 } else { 3.0 };
        fares.insert(hour, fare);
    }
    fares
}

/// The words on the board at the quay.
pub fn board(ferry: &Ferry, minutes: u32) -> String {
    let free = ferry.free();
    let name = &ferry.name;
    // Nobody runs for a ferry that is full.
    if free == 0 {
        return format!("{name} is full");
    }
    let leaves = match minutes {
        0 => "leaves now".to_owned(),
        1 => "leaves in a minute".to_owned(),
        _ => format!("leaves in {minutes} minutes"),
    };
    println!("{name}: {leaves}");
    format!("{name} {leaves}, {free} seats free")
}

/// Whether the ferry still waits.
pub fn waits(since: Duration) -> bool {
    since < PATIENCE
}
"#;

/// What somebody made of it: words changed, lines replaced, put in and taken
/// out.
const CHANGES: [(&str, &str); 5] = [
    ("from_secs(90)", "from_secs(2 * 60)"),
    (
        "        self.seats - self.aboard.len()\n",
        "        self.seats.saturating_sub(self.aboard.len())\n",
    ),
    (
        "        let fare = if hour < 6 { 4.5 } else { 3.0 };\n",
        "        let fare = match hour {\n            0..6 => 4.5,\n            \
         17..19 => 3.8, // everybody goes home\n            _ => 3.0,\n        };\n",
    ),
    ("    println!(\"{name}: {leaves}\");\n", ""),
    (
        "pub fn waits(since: Duration) -> bool {\n",
        "pub fn waits(ferry: &Ferry, since: Duration) -> bool {\n    \
         if ferry.free() == 0 {\n        return false;\n    }\n",
    ),
];

fn changed(mode: Mode) -> Open {
    let mut text = BASE.to_owned();
    for (before, after) in CHANGES {
        assert_eq!(text.matches(before).count(), 1, "{before}");
        text = text.replace(before, after);
    }
    let (base, text) = (Text::new(BASE), Text::new(&text));
    Open::new(Some(Language::Rust), base, text, mode)
}

/// A file without changes.
fn whole(language: Language, text: &str) -> Open {
    let text = Text::new(text);
    Open::new(Some(language), text.clone(), text, Mode::Whole)
}

/// The surface on the ground of a pane.
struct Pane(Entity<Surface>);

impl Render for Pane {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(colors().surface).child(self.0.clone())
    }
}

/// `act` runs before each frame.
fn picture(
    name: &str,
    size: (f32, f32),
    open: Open,
    mut act: impl FnMut(&mut Surface, &mut Context<Surface>),
) {
    draw(
        &format!("code-{name}"),
        size,
        |_, cx| Pane(cx.new(|cx| Surface::new(open, cx))),
        |pane: &mut Pane, _, cx| pane.0.update(cx, &mut act),
    );
}

/// Select from the start of some words to the end of others.
fn select(from: &str, to: &str, surface: &mut Surface, cx: &mut Context<Surface>) {
    surface.change(cx, |open, heights| {
        let text = open.text().slice(0..open.text().end()).into_owned();
        let selection = Selection {
            anchor: text.find(from).unwrap(),
            head: text.find(to).unwrap() + to.len(),
        };
        open.select(heights, selection);
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn changes() {
    picture(
        "changes",
        (900.0, 1000.0),
        changed(Mode::Changed),
        |_, _| {},
    );
}

/// At the end of a file that is longer than the view, and of one that is not.
#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn next_file() {
    picture(
        "next-file",
        (900.0, 500.0),
        changed(Mode::Changed),
        |surface, cx| {
            let next = next::Next {
                name: "quays.rs".into(),
                added: Some(1_204),
                removed: Some(38),
            };
            surface.set_next(Some(next), cx);
            surface.scroll(1e6, cx);
        },
    );
    let (base, text) = ("pub mod ferry;\n", "pub mod ferry;\npub mod quays;\n");
    let short = Open::new(
        Some(Language::Rust),
        Text::new(base),
        Text::new(text),
        Mode::Changed,
    );
    picture("next-file-short", (900.0, 250.0), short, |surface, cx| {
        let next = next::Next {
            name: "harbour/tides_and_other_times.rs".into(),
            added: Some(12),
            removed: None,
        };
        surface.set_next(Some(next), cx);
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn whole_file() {
    picture("whole", (900.0, 1500.0), changed(Mode::Whole), |_, _| {});
}

/// Over lines taken out, which are not selected, and over a fold, which is.
#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn selected() {
    let open = changed(Mode::Changed);
    picture("selected", (900.0, 1000.0), open, |surface, cx| {
        select("BTreeMap::new()", "format!(\"{name} {leaves}", surface, cx);
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn last_change_in_a_narrow_pane() {
    let open = changed(Mode::Changed);
    picture("narrow", (320.0, 400.0), open, |surface, cx| {
        surface.go_to_change(GoTo::Last, cx);
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn long_line() {
    let long: String = (0..300)
        .map(|n| format!("let quay{n}=cross({n},\"tide\");"))
        .collect();
    let text = format!("// Made by a tool.\n{long}\nexport const ferries = 3;\n");
    let open = whole(Language::Script, &text);
    picture("long-line", (900.0, 300.0), open, |surface, _| {
        surface.across = 2500.0;
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn wide_characters() {
    let text = "# 春の海を渡る船\n\
                def cross(quay):\n\
                \tname = \"港の町\"\t# 港へ\n\
                \tcrew = \"👩‍💻 🧑‍🚀 👍🏽 é\"\t# joined\n\
                \tplain = \"abc\"\t# plain\n\
                \treturn name, crew, \"مرحبا\"\n";
    let open = whole(Language::Python, text);
    picture("wide", (600.0, 200.0), open, |surface, cx| {
        select("の町", "🧑‍🚀", surface, cx);
    });
}

#[test]
#[ignore = "draws a picture to look at; checks nothing"]
fn empty() {
    let open = whole(Language::Rust, "");
    picture("empty", (600.0, 200.0), open, |_, _| {});
}
