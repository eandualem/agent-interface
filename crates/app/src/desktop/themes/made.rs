//! The colours a theme leaves out, made from the theme's own.
//!
//! A theme file sets what it wants changed. Every colour named here follows
//! from others by one rule, so a theme of three colours is itself in its
//! menus, lines and washes too, instead of showing the built-in theme's. The
//! amounts are measured from the built-in themes, which never pass through
//! the rules.

mod other_kind;

use std::collections::{HashMap, HashSet};

use gpui::Rgba;
use toml::{Table, Value};

use crate::desktop::{
    components::{mix, over},
    design,
    reads::{contrast, distance, luminance, step_that_reads},
};
pub(super) use other_kind::{Chosen, built_in};

const SURFACE: &str = "color.surface";
const TEXT: &str = "color.text";
const MUTED: &str = "color.muted";
const FIELD: &str = "color.field";
const WASH_STRONG: &str = "color.wash_strong";
const TERMINAL_GROUND: &str = "terminal.background";
const TERMINAL_TEXT: &str = "terminal.text";
const CURSOR: &str = "terminal.cursor";
const PALETTE: &str = "terminal.palette";
/// The contrast words need on what they stand on.
const READS: f32 = 4.5;
/// The contrast that leaves half a terminal's pair as it is beside the half a
/// file chose: a dim text chosen on purpose must not move the ground.
const STAYS: f32 = 3.0;

/// What a colour is drawn on, and the contrast it needs there.
type Grounds = &'static [(&'static str, f32)];
const PANE: Grounds = &[(SURFACE, READS)];
/// What the code view's words stand on: the pane and its changed lines.
const CODE: Grounds = &[
    (SURFACE, READS),
    ("color.added_wash", READS),
    ("color.removed_wash", READS),
];
/// The window at its foot, where it has faded toward the accent. No token.
const FOOT: &str = "the window's foot";
/// What unselected names stand on: the pane, and the window from top to foot.
const NAMES: Grounds = &[(SURFACE, READS), ("color.chrome", READS), (FOOT, READS)];
/// The accent's tint on a list's card and on a group's. No tokens either.
const TINTED_CARD: &str = "the accent's tint on a card";
const TINTED_GROUP: &str = "the accent's tint on a group";
/// What words in the accent stand on: the pane, and their own tint on it and
/// on both cards. Not the window: a title bar's colour must not decide how
/// they look on the pane. Nor does a group's ground, the panel, once it is
/// `FAR` from the pane, as an import's sidebar may be.
const ACCENTED: Grounds = &[
    (SURFACE, READS),
    ("color.accent_soft", READS),
    (TINTED_CARD, READS),
    (TINTED_GROUP, READS),
];
/// Attention's tint on a group's card.
const WARNED_GROUP: &str = "attention's tint on a group";
/// What the words of an error stand on: the pane, a list's card, a field, and
/// attention's own tint on the pane and on a group's card. As for the accent,
/// not the window, and neither a field nor a panel `FAR` from the pane.
const WARNED: Grounds = &[
    (SURFACE, READS),
    ("color.raised", READS),
    (FIELD, READS),
    ("color.attention_soft", READS),
    (WARNED_GROUP, READS),
];
/// The contrast to the pane from which a panel or a field no longer counts as
/// near it.
const FAR: f32 = 1.3;
/// What quiet shapes stand on, as an idle agent's ring in the panel, and a
/// code view's line numbers, on changed lines too. These need less than a
/// word; Light's own have this at the window's foot and on the washes.
const SHAPES: Grounds = &[
    (SURFACE, 3.0),
    (FOOT, 2.4),
    ("color.added_wash", 2.9),
    ("color.removed_wash", 2.9),
];

/// What the discs, dots and bars of the accent and of attention are drawn on.
const STATES: Grounds = &[(SURFACE, 3.0), ("color.chrome", 3.0)];
/// What a finished state is written on, and the window, where it is a dot.
const DONE: Grounds = &[
    (SURFACE, READS),
    ("color.raised", READS),
    ("color.panel", READS),
    (FIELD, READS),
    ("color.chrome", 3.0),
];
/// What links and types stand on: a panel, and the code view.
const INFO: Grounds = &[
    (SURFACE, READS),
    ("color.panel", READS),
    ("color.added_wash", READS),
    ("color.removed_wash", READS),
];
/// A document's ground behind words of code. No token.
const INLINE: &str = "the ground of code in a line";
const FUNCTIONS: Grounds = &[
    (SURFACE, READS),
    (INLINE, READS),
    ("color.added_wash", READS),
    ("color.removed_wash", READS),
];

/// The code drawn on words put in or taken out, and the contrast it needs
/// there: less than on the line around them, as they are short.
const CHANGED_CODE: &[(&str, f32)] = &[
    ("color.text_2", READS),
    (MUTED, 3.0),
    ("color.violet", 3.0),
    ("color.info", 3.0),
    ("color.code", 3.0),
    ("color.code_string", 3.0),
    ("color.code_number", 3.0),
];
/// How far from their line's ground, as `distance` counts, words put in or
/// taken out keep theirs, also where code does not read on it yet.
const CHANGE_SHOWS: f32 = 7.0;

/// How far a dark theme's menu is from the surface toward the text, in
/// hundredths, and how near it may come where its words do not read on it.
const MENU_STEP: u8 = 14;
const MENU_LEAST: u8 = 5;
/// The words on a menu, the contrast they need there, and what they need on
/// a row that is washed because it is pointed at or chosen.
const ON_MENU: &[(&str, f32, f32)] = &[
    (TEXT, READS, READS),
    ("color.text_2", READS, READS),
    (MUTED, READS, 3.0),
    ("color.accent_text", READS, 3.0),
    ("color.attention_text", READS, 3.0),
];

/// How one colour is made.
pub(super) struct Rule {
    /// Its token, such as `color.menu`.
    pub(super) name: &'static str,
    how: How,
    /// What it must stand out on, if words or shapes are drawn in it. Until
    /// it does, a step goes on toward the text; any other colour keeps its
    /// hue and becomes lighter in a dark theme, darker in a light one.
    on: Grounds,
}

/// Where two are named, the first is for a dark theme, the second for a light
/// one, by its own surface and text (`is_light`).
#[derive(Clone, Copy)]
enum How {
    /// The surface, a step toward another colour.
    Step(Toward, Toward),
    /// This colour, at the alpha the built-in theme gives the token.
    Like(&'static str, &'static str),
    /// This colour behind changed words, on a line with this wash: at the
    /// alpha the built-in theme gives the token, or weaker (see `behind`).
    Behind(&'static str, &'static str),
    /// Halfway between these.
    Between(&'static str, &'static str),
    /// The surface or the text, whichever reads better on this fill, or black
    /// or white where neither reads.
    On(&'static str),
    /// A menu's ground: the surface, a step toward white in a light theme,
    /// and toward the text in a dark one, less where its words need it (see
    /// `menu`).
    Menu,
    /// Dark's or Light's own: no other colour makes this one. Only in the place
    /// of one a theme of the other kind chose (see `other_kind`).
    BuiltIn,
    /// The window behind the panes: a light theme's ground, when that stands
    /// apart from its surface, otherwise a step from the surface.
    Window,
}

#[derive(Clone, Copy)]
enum Toward {
    /// Below zero, away from it.
    Text(f32),
    White(f32),
}

const fn step(name: &'static str, dark: f32, light: f32) -> Rule {
    let how = How::Step(Toward::Text(dark), Toward::Text(light));
    rule(name, how)
}

const fn like(name: &'static str, source: &'static str) -> Rule {
    rule(name, How::Like(source, source))
}

const fn rule(name: &'static str, how: How) -> Rule {
    Rule { name, how, on: &[] }
}

const fn words(on: Grounds, rule: Rule) -> Rule {
    Rule { on, ..rule }
}

/// Every rule, each after the ones it is made from.
const RULES: &[Rule] = &[
    step("color.ground", -0.05, 0.12),
    rule("color.chrome", How::Window),
    words(STATES, rule("color.accent", How::BuiltIn)),
    words(STATES, rule("color.attention", How::BuiltIn)),
    step("color.panel", -0.02, 0.02),
    step("color.outgoing_surface", 0.03, 0.05),
    step("color.outgoing_border", 0.1, 0.14),
    rule(FIELD, How::Step(Toward::Text(0.02), Toward::White(0.8))),
    step("color.hover", 0.025, 0.065),
    step("color.selected", 0.055, 0.1),
    rule(
        "color.raised",
        How::Step(Toward::Text(0.05), Toward::White(0.8)),
    ),
    step("color.raised_hover", 0.08, 0.03),
    step("color.menu_line", 0.22, 0.17),
    step("color.line", 0.05, 0.11),
    step("color.line_strong", 0.11, 0.18),
    words(NAMES, step("color.text_2", 0.84, 0.84)),
    words(PANE, step(MUTED, 0.66, 0.7)),
    like("color.accent_soft", "color.accent"),
    words(ACCENTED, like("color.accent_text", "color.accent")),
    rule("color.on_accent", How::On("color.accent")),
    like("color.focus", "color.accent"),
    like("color.focus_halo", "color.accent"),
    like("color.attention_soft", "color.attention"),
    words(WARNED, like("color.attention_text", "color.attention")),
    rule("color.menu", How::Menu),
    rule("color.on_attention", How::On("color.attention")),
    words(DONE, rule("color.ok", How::BuiltIn)),
    words(&[(SURFACE, 3.0)], rule("color.green", How::BuiltIn)),
    like("color.added_wash", "color.ok"),
    like("color.removed_wash", "color.attention"),
    words(SHAPES, step("color.faint", 0.44, 0.5)),
    words(INFO, rule("color.info", How::BuiltIn)),
    words(CODE, rule("color.violet", How::BuiltIn)),
    words(FUNCTIONS, rule("color.code", How::BuiltIn)),
    words(CODE, like("color.code_string", "color.green")),
    words(
        CODE,
        rule(
            "color.code_number",
            How::Between("color.code", "color.attention"),
        ),
    ),
    rule(
        "color.added_strong",
        How::Behind("color.ok", "color.added_wash"),
    ),
    rule(
        "color.removed_strong",
        How::Behind("color.attention", "color.removed_wash"),
    ),
    rule("color.well", How::Like("color.ground", TEXT)),
    like(TERMINAL_GROUND, SURFACE),
    like(TERMINAL_TEXT, TEXT),
    like(CURSOR, "color.accent"),
];

impl Rule {
    fn sources(&self, light: bool) -> Vec<&'static str> {
        let mut sources = match self.how {
            How::Step(..) => vec![SURFACE, TEXT],
            How::BuiltIn => vec![],
            How::Like(dark, bright) => vec![if light { bright } else { dark }],
            How::Behind(source, line) => {
                let code = CHANGED_CODE.iter().map(|&(name, _)| name);
                [source, line, SURFACE].into_iter().chain(code).collect()
            }
            How::Between(one, other) => vec![one, other],
            How::On(fill) => vec![fill, SURFACE, TEXT],
            How::Menu if light => vec![SURFACE, TEXT],
            How::Menu => {
                let words = ON_MENU.iter().map(|&(name, ..)| name);
                [SURFACE, WASH_STRONG].into_iter().chain(words).collect()
            }
            How::Window => vec!["color.ground", SURFACE, TEXT],
        };
        // A step follows the surface and the text alone: text_2 must read on
        // the window too, but an accent of its own leaves it as it was, unless
        // it no longer reads there (see `limits`).
        if !matches!(self.how, How::Step(..)) {
            sources.extend(self.on.iter().map(|&(ground, _)| ground));
        }
        sources
    }

    /// The tokens `read` holds the colour against. Where one of them changed
    /// and no source did, a parent's colour is read again, not made anew.
    fn limits(&self) -> Vec<&'static str> {
        let grounds = self.on.iter().flat_map(|&(ground, _)| match ground {
            FOOT => vec!["color.chrome", "color.accent", "color.chrome_fade"],
            TINTED_CARD => vec!["color.raised"],
            TINTED_GROUP | WARNED_GROUP => vec!["color.panel"],
            ground => vec![ground],
        });
        let end = (self.on == SHAPES).then_some(MUTED);
        grounds.chain(end).collect()
    }

    /// The colour as `table`'s others make it.
    fn make(&self, table: &Table) -> Option<Rgba> {
        let (surface, text) = (colour(table, SURFACE)?, colour(table, TEXT)?);
        let light = is_light(table, SURFACE, TEXT);
        let like = |source| {
            let a = written(design::base(light), self.name)?.a;
            Some(Rgba {
                a,
                ..colour(table, source)?
            })
        };
        let made = match self.how {
            How::Step(dark, bright) => match if light { bright } else { dark } {
                Toward::Text(by) => mix(surface, text, by),
                Toward::White(by) => mix(surface, gpui::rgb(0xffffff), by),
            },
            How::Like(dark, bright) => like(if light { bright } else { dark })?,
            How::BuiltIn => colour(design::base(light), self.name)?,
            How::Behind(source, line) => behind(table, like(source)?, colour(table, line)?)?,
            How::Between(one, other) => mix(colour(table, one)?, colour(table, other)?, 0.5),
            How::On(fill) => {
                let fill = colour(table, fill)?;
                let better = |one: Rgba, other: Rgba| {
                    if contrast(one, fill) >= contrast(other, fill) {
                        one
                    } else {
                        other
                    }
                };
                let own = better(surface, text);
                if contrast(own, fill) >= READS {
                    own
                } else {
                    better(gpui::rgb(0x000000), gpui::rgb(0xffffff))
                }
            }
            How::Menu if light => mix(surface, gpui::rgb(0xffffff), 0.8),
            How::Menu => menu(table)?,
            How::Window => {
                let ground = colour(table, "color.ground")?;
                if light && contrast(ground, surface) >= 1.1 {
                    ground
                } else {
                    mix(surface, text, 0.09)
                }
            }
        };
        self.read(table, made)
    }

    /// What it stands on (see `on`) as `table` has it, with the contrast it
    /// needs there.
    fn grounds(&self, table: &Table) -> Option<Vec<(Rgba, f32)>> {
        let surface = colour(table, SURFACE)?;
        let tinted = |tint, under| Some(over(written(table, tint)?, colour(table, under)?));
        let near = |name| Some(contrast(colour(table, name)?, surface) <= FAR);
        let (panel, field) = (near("color.panel")?, near(FIELD)?);
        // Only names have to read on a window however far it is.
        let window = near("color.chrome")? || self.on == NAMES;
        self.on
            .iter()
            .filter(|(ground, _)| match *ground {
                TINTED_GROUP | WARNED_GROUP | "color.panel" => panel,
                FIELD => field,
                "color.chrome" => window,
                _ => true,
            })
            .map(|&(ground, least)| {
                let ground = match ground {
                    FOOT => foot(table)?,
                    INLINE => mix(surface, colour(table, TEXT)?, 0.05),
                    TINTED_CARD => tinted("color.accent_soft", "color.raised")?,
                    TINTED_GROUP => tinted("color.accent_soft", "color.panel")?,
                    WARNED_GROUP => tinted("color.attention_soft", "color.panel")?,
                    ground => colour(table, ground)?,
                };
                Some((ground, least))
            })
            .collect()
    }

    /// `words` as they read on everything they stand on: the first step
    /// that does, toward the text or lighter or darker (see `on`). Shapes end
    /// at the muted, also where they start beyond it.
    fn read(&self, table: &Table, words: Rgba) -> Option<Rgba> {
        // A tint is no word's colour, and `mix` would take its alpha away.
        if self.on.is_empty() {
            return Some(words);
        }
        let surface = colour(table, SURFACE)?;
        let grounds = self.grounds(table)?;
        let end = match self.how {
            // Disabled words are drawn as shapes are: never past the muted.
            How::Step(..) if self.on == SHAPES => {
                let muted = colour(table, MUTED)?;
                if contrast(words, surface) >= contrast(muted, surface) {
                    return Some(muted);
                }
                muted
            }
            How::Step(..) => colour(table, TEXT)?,
            _ if is_light(table, SURFACE, TEXT) => gpui::rgb(0x000000),
            _ => gpui::rgb(0xffffff),
        };
        Some(step_that_reads(words, end, &grounds))
    }
}

/// `tint` behind changed words on their `line`, a 255th weaker at a time until
/// all code reads on it. It stops where the words would no longer show.
fn behind(table: &Table, tint: Rgba, line: Rgba) -> Option<Rgba> {
    let code: Vec<(Rgba, f32)> = CHANGED_CODE
        .iter()
        .map(|&(name, least)| Some((colour(table, name)?, least)))
        .collect::<Option<_>>()?;
    let mut made = tint;
    for a in (0..=(tint.a * 255.0).round() as u8).rev() {
        let weaker = Rgba {
            a: f32::from(a) / 255.0,
            ..tint
        };
        let ground = over(weaker, line);
        if distance(ground, line) < CHANGE_SHOWS {
            break;
        }
        made = weaker;
        if code
            .iter()
            .all(|&(word, least)| contrast(word, ground) >= least)
        {
            break;
        }
    }
    Some(made)
}

/// A dark theme's menu, `MENU_STEP` from the surface or the first step back
/// from there on which its words read, but never nearer than `MENU_LEAST`.
fn menu(table: &Table) -> Option<Rgba> {
    let (surface, text) = (colour(table, SURFACE)?, colour(table, TEXT)?);
    // As `components::wash` paints it: the text's own alpha is replaced.
    let wash = Rgba {
        a: number(table, WASH_STRONG)?,
        ..written(table, TEXT)?
    };
    let words: Vec<(Rgba, f32, f32)> = ON_MENU
        .iter()
        .map(|&(name, least, lit)| Some((colour(table, name)?, least, lit)))
        .collect::<Option<_>>()?;
    let at = |step: u8| design::byte_exact(mix(surface, text, f32::from(step) / 100.0));
    let reads = |ground: &Rgba| {
        let row = over(wash, *ground);
        words.iter().all(|&(word, least, lit)| {
            contrast(word, *ground) >= least && contrast(word, row) >= lit
        })
    };
    let mut steps = (MENU_LEAST..=MENU_STEP).rev().map(at);
    Some(steps.find(reads).unwrap_or(at(MENU_LEAST)))
}

/// The rules a theme over `parent` leaves open. `set` holds the colours the
/// parent's files set: one of those was chosen and is kept, unless it is just
/// what its rule makes of the parent's own colours, or words on a fill that
/// are the parent's surface or text, however they read there.
pub(super) fn open(parent: &Table, set: &HashMap<String, Chosen>) -> Vec<&'static Rule> {
    RULES
        .iter()
        .filter(|rule| {
            let hex = |name| written(parent, name).map(design::to_hex);
            let now = hex(rule.name);
            !set.contains_key(rule.name)
                || !matches!(rule.how, How::BuiltIn) && rule.make(parent).map(design::to_hex) == now
                || matches!(rule.how, How::On(_)) && (hex(SURFACE) == now || hex(TEXT) == now)
        })
        .collect()
}

/// Make the `open` colours a theme did not set (`own` holds those it did)
/// wherever one they are made from changed. Where only what they are drawn on
/// did, they move if they no longer show there. A label is for its fill alone:
/// where the two are not together in the parent, one a file chose stays only
/// while it reads there. A terminal's ground and text are a pair: where a file
/// chose one, the other changes only if it reads with it, and a pair this theme
/// changed reads in the end unless files chose both.
///
/// `set` holds what the theme's parents chose; this theme's join them. What one
/// of the other kind chose is given up where it does not do here, and made anew
/// (see `other_kind`). A theme over this one starts from what was set and judges
/// it anew; it counts as changed where that ends otherwise than in the parent.
pub(super) fn fill(
    table: &mut Table,
    open: &[&Rule],
    set: &mut HashMap<String, Chosen>,
    own: &HashSet<String>,
) {
    let light = is_light(table, SURFACE, TEXT);
    let labels: Vec<_> = RULES
        .iter()
        .filter_map(|rule| match rule.how {
            How::On(fill) => Some((rule, fill, written(table, rule.name), written(table, fill))),
            _ => None,
        })
        .collect();
    let back = other_kind::put_back(table, set, own);
    let mut open = open.to_vec();
    open.retain(|rule| !back.contains_key(rule.name));
    let mut changed: HashSet<&str> = own.iter().map(String::as_str).collect();
    let chosen = |name: &str| own.contains(name) || !open.iter().any(|rule| rule.name == name);
    if !chosen(CURSOR) {
        // It follows the accent from here on, whoever set it.
        set.remove(CURSOR);
    }
    for rule in RULES {
        let any = |names: &[&str]| names.iter().any(|name| changed.contains(name));
        let made = if own.contains(rule.name) {
            None
        } else if chosen(rule.name) {
            other_kind::instead(rule, table, set, own)
        } else if any(&rule.sources(light)) {
            rule.make(table)
        } else if any(&rule.limits()) {
            colour(table, rule.name).and_then(|words| rule.read(table, words))
        } else {
            None
        };
        let half = match rule.name {
            TERMINAL_GROUND => Some(TERMINAL_TEXT),
            TERMINAL_TEXT => Some(TERMINAL_GROUND),
            _ => None,
        }
        .filter(|half| chosen(half))
        .and_then(|half| kept_half(table, half));
        if let Some(made) = made
            && half.is_none_or(|half| contrast(made, half) >= READS)
        {
            put(table, rule.name, made);
            changed.insert(rule.name);
        }
        // Given up again for the same, it is what the parent had.
        if let Some(parents) = back.get(rule.name) {
            if value(table, rule.name) == *parents {
                changed.remove(rule.name);
            } else {
                changed.insert(rule.name);
            }
        }
    }
    for (rule, fill, label_was, fill_was) in labels {
        let moved = written(table, fill) != fill_was || written(table, rule.name) != label_was;
        // Chosen by one kind and both back, they are together as that kind has them.
        let together = set
            .get(fill)
            .zip(set.get(rule.name))
            .is_some_and(|(fill, label)| !fill.is_given_up() && fill.light == label.light);
        if (own.contains(fill) || moved && !together)
            && !own.contains(rule.name)
            && let Some(label) = written(table, rule.name)
            && let Some(ground) = colour(table, fill)
            && contrast(over(label, ground), ground) < READS
            && let Some(made) = rule.make(table)
        {
            // The one it was chosen for may come back with it.
            if !own.contains(fill)
                && let Some(chosen) = set.get_mut(rule.name)
            {
                chosen.give_up(value(table, rule.name));
            }
            put(table, rule.name, made);
        }
    }
    // A see-through ground is seen on the pane, so it changes with it.
    let through = written(table, TERMINAL_GROUND).is_some_and(|ground| ground.a < 1.0);
    if changed.contains(TERMINAL_GROUND)
        || changed.contains(TERMINAL_TEXT)
        || through && changed.contains(SURFACE)
    {
        match (chosen(TERMINAL_GROUND), chosen(TERMINAL_TEXT)) {
            (true, true) => {}
            (false, true) => pair(table, TERMINAL_TEXT, TERMINAL_GROUND, SURFACE, STAYS),
            (true, false) => pair(table, TERMINAL_GROUND, TERMINAL_TEXT, TEXT, STAYS),
            (false, false) => pair(table, TERMINAL_GROUND, TERMINAL_TEXT, TEXT, READS),
        }
    }
    // Only now is the terminal's kind known, which is not always the pane's.
    let terminal = is_light(table, TERMINAL_GROUND, TERMINAL_TEXT);
    if !own.contains(CURSOR) {
        other_kind::settle_cursor(table, set, own);
    }
    if !own.contains(PALETTE) {
        match set.get_mut(PALETTE) {
            Some(chosen) if chosen.light == terminal => {}
            chosen => {
                if let Some(chosen) = chosen {
                    chosen.give_up(value(table, PALETTE));
                }
                palette(table, terminal);
            }
        }
    }
    set.extend(own.iter().map(|name| {
        let of_terminal = name.starts_with("terminal.");
        let light = if of_terminal { terminal } else { light };
        (name.clone(), Chosen::by(light))
    }));
}

/// Keep one half of the terminal's pair. Where the `other` has less than
/// `least` contrast to it, that becomes the first that reads of the
/// interface's `own`, Dark's, Light's, black and white; one of them always
/// does.
fn pair(table: &mut Table, kept: &str, other: &str, own: &str, least: f32) {
    let (Some(kept), Some(now)) = (kept_half(table, kept), colour(table, other)) else {
        return;
    };
    if contrast(now, kept) >= least {
        return;
    }
    let first = [
        colour(table, own),
        colour(design::base(false), other),
        colour(design::base(true), other),
        Some(gpui::rgb(0x000000)),
        Some(gpui::rgb(0xffffff)),
    ];
    let mut first = first.into_iter().flatten();
    if let Some(half) = first.find(|half| contrast(*half, kept) >= READS) {
        put(table, other, half);
    }
}

/// The half of the terminal's pair at `name` as the other is weighed against
/// it where this one is kept: the ground as it is seen, the text without its
/// alpha. That says how dim the words are, not which ground they need, and on
/// another ground they are seen as another colour.
fn kept_half(table: &Table, name: &str) -> Option<Rgba> {
    match name {
        TERMINAL_TEXT => Some(Rgba {
            a: 1.0,
            ..written(table, name)?
        }),
        _ => colour(table, name),
    }
}

/// Make the code colours, the accent's words and the quiet shapes an import
/// found stand out where they are drawn: on changed lines, tints and the
/// window, whose grounds may be made here and unknown to the theme's author.
pub(super) fn read_import(table: &mut Table) {
    let drawn = |rule: &&Rule| {
        [CODE, ACCENTED, SHAPES].contains(&rule.on) && !matches!(rule.how, How::BuiltIn)
    };
    for rule in RULES.iter().filter(drawn) {
        if let Some(words) = colour(table, rule.name).and_then(|words| rule.read(table, words)) {
            put(table, rule.name, words);
        }
    }
}

/// The 16 colours of Light or Dark, for a terminal nobody chose any for, whose
/// ground may follow a surface of the other kind, or none that fit it.
fn palette(table: &mut Table, light: bool) {
    if let Some(fitting) = design::base(light)["terminal"].get("palette") {
        put_value(table, PALETTE, fitting.clone());
    }
}

/// Whether `ground` is lighter than the `text` on it. The theme's `type` does
/// not decide it: a theme over Dark may set a white surface and leave it out.
fn is_light(table: &Table, ground: &str, text: &str) -> bool {
    match (colour(table, ground), colour(table, text)) {
        (Some(ground), Some(text)) => luminance(ground) > luminance(text),
        _ => false,
    }
}

/// The window's colour at its foot, as `components::window_at` draws it: from
/// both colours without their alpha.
fn foot(table: &Table) -> Option<Rgba> {
    let (chrome, accent) = ("color.chrome", "color.accent");
    Some(mix(
        written(table, chrome)?,
        written(table, accent)?,
        number(table, "color.chrome_fade")?,
    ))
}

/// The number a theme's table holds at a dotted name.
fn number(table: &Table, name: &str) -> Option<f32> {
    let (group, name) = name.split_once('.')?;
    let number = table.get(group)?.get(name)?;
    let whole = || number.as_integer().map(|whole| whole as f64);
    number.as_float().or_else(whole).map(|number| number as f32)
}

fn put(table: &mut Table, name: &str, colour: Rgba) {
    put_value(table, name, Value::String(design::to_hex(colour)));
}

fn put_value(table: &mut Table, name: &str, value: Value) {
    if let Some((group, name)) = name.split_once('.')
        && let Some(Value::Table(group)) = table.get_mut(group)
    {
        group.insert(name.into(), value);
    }
}

/// The colour at a dotted name as it is seen, which is what is measured and
/// what others are made from: a theme may write any of them see-through. It
/// lies on the pane, the terminal's text on the terminal's ground; the pane
/// and the window count as opaque.
fn colour(table: &Table, name: &str) -> Option<Rgba> {
    let top = written(table, name)?;
    let under = match name {
        SURFACE | "color.chrome" => return Some(Rgba { a: 1.0, ..top }),
        TERMINAL_TEXT => TERMINAL_GROUND,
        _ => SURFACE,
    };
    Some(over(top, colour(table, under)?))
}

/// The colour a theme's table holds at a dotted name, with its alpha.
fn written(table: &Table, name: &str) -> Option<Rgba> {
    let (group, name) = name.split_once('.')?;
    table.get(group)?.get(name)?.as_str().and_then(design::hex)
}

/// What a theme's table holds at a dotted name.
fn value(table: &Table, name: &str) -> Option<Value> {
    let (group, name) = name.split_once('.')?;
    table.get(group)?.get(name).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A theme's table over its parent's, with the names the files set, as
    /// `overlay` reads them.
    fn child(
        (parent, set): &(Table, HashMap<String, Chosen>),
        sets: &[(&str, &str)],
    ) -> (Table, HashMap<String, Chosen>) {
        let mut open = open(parent, set);
        open.retain(|rule| rule.name.starts_with("terminal."));
        let (mut table, mut set) = (parent.clone(), set.clone());
        for (name, hex) in sets {
            put(&mut table, name, design::hex(hex).unwrap());
        }
        let own = sets.iter().map(|(name, _)| (*name).to_owned()).collect();
        fill(&mut table, &open, &mut set, &own);
        (table, set)
    }

    /// What the terminal's pair follows from, over Dark or Light.
    fn root(light: bool) -> (Table, HashMap<String, Chosen>) {
        let mut table = Table::new();
        for name in [
            SURFACE,
            TEXT,
            "color.accent",
            TERMINAL_GROUND,
            TERMINAL_TEXT,
        ] {
            let (group, _) = name.split_once('.').unwrap();
            table.entry(group).or_insert(Value::Table(Table::new()));
            put(&mut table, name, colour(design::base(light), name).unwrap());
        }
        (table, HashMap::new())
    }

    fn terminal(table: &Table) -> (String, String) {
        let hex = |name| design::to_hex(colour(table, name).unwrap());
        (hex(TERMINAL_GROUND), hex(TERMINAL_TEXT))
    }

    #[test]
    fn a_child_that_chooses_half_a_terminal_gets_a_half_that_reads() {
        // The parent's rule made the text black; the child's ground is black.
        let parent = child(&root(false), &[(SURFACE, "#ffffff"), (TEXT, "#000000")]);
        let (table, _) = child(&parent, &[(TERMINAL_GROUND, "#000000")]);
        assert_eq!(terminal(&table), ("#000000".into(), "#ffffff".into()));
    }

    #[test]
    fn a_text_still_reads_on_a_see_through_ground_when_a_child_changes_the_pane() {
        for (light, ground, surface) in [
            (false, "#ffffff66", "#646464"),
            (true, "#00000080", "#848484"),
        ] {
            let parent = child(&root(light), &[(TERMINAL_GROUND, ground)]);
            let (table, _) = child(&parent, &[(SURFACE, surface)]);
            let seen = |name| colour(&table, name).unwrap();
            let ratio = contrast(seen(TERMINAL_TEXT), seen(TERMINAL_GROUND));
            assert!(ratio >= STAYS, "{ground} on {surface}: {ratio:.2}");
        }
    }

    #[test]
    fn a_dim_pair_a_parent_wrote_whole_stays_when_a_child_changes_the_pane() {
        // Its ground is what the rule makes of its pane, so it is open again.
        let whole = [
            (SURFACE, "#000000"),
            (TERMINAL_GROUND, "#000000"),
            (TERMINAL_TEXT, "#404040"),
        ];
        let parent = child(&root(false), &whole);
        let (table, _) = child(&parent, &[(SURFACE, "#101010")]);
        assert_eq!(terminal(&table), ("#000000".into(), "#404040".into()));
    }

    #[test]
    fn a_terminal_nobody_chose_whole_always_reads() {
        const TOKENS: [&str; 4] = [SURFACE, TEXT, TERMINAL_GROUND, TERMINAL_TEXT];
        let colours = [
            None,
            Some("#000000"),
            Some("#757575"),
            Some("#ffffff"),
            Some("#2aa198"),
        ];
        let count = colours.len();
        for light in [false, true] {
            let root = root(light);
            for pick in 0..count.pow(4) {
                let picked: Vec<(&str, &str)> = (0..4)
                    .filter_map(|at| {
                        Some((TOKENS[at], colours[pick / count.pow(at as u32) % count]?))
                    })
                    .collect();
                let sets = |name| picked.iter().any(|(picked, _)| *picked == name);
                let least = match (sets(TERMINAL_GROUND), sets(TERMINAL_TEXT)) {
                    (true, true) => continue,
                    (false, false) => READS,
                    _ => STAYS,
                };
                // Each colour set by the theme's parent or by the theme.
                for split in 0..1usize << picked.len() {
                    let part = |own: usize| -> Vec<(&str, &str)> {
                        let picked = picked.iter().enumerate();
                        let part = picked.filter(|(at, _)| (split >> at) & 1 == own);
                        part.map(|(_, set)| *set).collect()
                    };
                    let (table, _) = child(&child(&root, &part(0)), &part(1));
                    let ground = colour(&table, TERMINAL_GROUND).unwrap();
                    let ratio = contrast(ground, colour(&table, TERMINAL_TEXT).unwrap());
                    let theme = (light, part(0), part(1), terminal(&table));
                    assert!(ratio >= least, "{theme:?}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn a_see_through_label_a_parent_chose_counts_as_it_lies_on_its_fill() {
        const FILL: &str = "color.accent";
        const LABEL: &str = "color.on_accent";
        let mut set = HashMap::from([(LABEL.to_owned(), Chosen::by(false))]);
        let mut table = design::base(false).clone();
        put(&mut table, LABEL, design::hex("#00000080").unwrap());
        let open = open(&table, &set);
        put(&mut table, FILL, design::hex("#f0c040").unwrap());
        let own = HashSet::from([FILL.to_owned()]);
        fill(&mut table, &open, &mut set, &own);
        let ground = colour(&table, FILL).unwrap();
        let label = over(written(&table, LABEL).unwrap(), ground);
        assert!(contrast(label, ground) >= READS);
    }

    #[test]
    fn the_rules_make_the_built_in_themes_from_themselves() {
        for light in [false, true] {
            let base = design::base(light);
            for rule in RULES {
                let own = written(base, rule.name).expect(rule.name);
                let made = rule.make(base).expect(rule.name);
                // The built-in themes' words and dots are picked by eye.
                let near = match rule.how {
                    How::Step(..) | How::Menu | How::Window => 6.5,
                    _ => 24.5,
                };
                for (own, made) in [(own.r, made.r), (own.g, made.g), (own.b, made.b)] {
                    let off = (own - made.clamp(0.0, 1.0)).abs() * 255.0;
                    assert!(off <= near, "light {light}, {}: {off}", rule.name);
                }
                // Dark's comments stand just under their floor on words put in.
                let near = match rule.how {
                    How::Behind(..) => 2.5,
                    _ => 0.0,
                };
                let off = (own.a - made.a).abs() * 255.0;
                assert!(off <= near, "light {light}, {}: alpha {off}", rule.name);
            }
        }
    }
}
