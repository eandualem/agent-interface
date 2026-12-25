//! What a theme keeps of the colours one of the other kind chose, a light one
//! of a dark one's or a dark one of a light one's: those that do here too.

use std::collections::{HashMap, HashSet};

use gpui::Rgba;
use toml::{Table, Value};

use super::{
    CURSOR, FIELD, How, MUTED, READS, RULES, Rule, SURFACE, TERMINAL_GROUND, TERMINAL_TEXT, TEXT,
    colour, foot, is_light, put, put_value, value, written,
};
use crate::desktop::{
    components::over,
    design,
    reads::{contrast, step_that_reads},
};

const ACCENT: &str = "color.accent";
const ATTENTION: &str = "color.attention";

/// A token a theme's file set, or one of the few that Dark and Light choose.
#[derive(Clone)]
pub struct Chosen {
    /// Whether that theme was light by its own colours: its terminal for a
    /// token of the terminal, its pane for any other.
    pub(super) light: bool,
    /// Its value, where the theme at hand has another.
    given_up: Option<Value>,
}

impl Chosen {
    pub(super) fn by(light: bool) -> Self {
        Self {
            light,
            given_up: None,
        }
    }

    pub(super) fn is_given_up(&self) -> bool {
        self.given_up.is_some()
    }

    /// Remember its value, which the theme at hand is about to lose.
    pub(super) fn give_up(&mut self, value: Option<Value>) {
        self.given_up = value;
    }
}

/// What counts as chosen by Dark or Light: the colours no other makes. Their
/// surface and text are not among them, as those tell the kind.
pub fn built_in(light: bool) -> HashMap<String, Chosen> {
    RULES
        .iter()
        .filter(|rule| matches!(rule.how, How::BuiltIn))
        .map(|rule| (rule.name.to_owned(), Chosen::by(light)))
        .collect()
}

/// Put back all that `set` remembers as given up, and return what `table` had in
/// its place. What the theme sets itself (`own`) is only forgotten.
pub(super) fn put_back(
    table: &mut Table,
    set: &mut HashMap<String, Chosen>,
    own: &HashSet<String>,
) -> HashMap<String, Option<Value>> {
    set.iter_mut()
        .filter_map(|(name, chosen)| {
            let first = chosen.given_up.take()?;
            if own.contains(name) {
                return None;
            }
            let parents = value(table, name);
            put_value(table, name, first);
            Some((name.clone(), parents))
        })
        .collect()
}

/// Words and dots drawn on the window too, though they are made to show on the
/// pane (see `ACCENTED`), and the contrast they need there.
const ON_WINDOW: &[(&str, f32)] = &[
    (MUTED, 3.5),
    ("color.accent_text", 3.5),
    ("color.attention_text", 3.5),
    (ACCENT, 3.0),
    (ATTENTION, 3.0),
    ("color.ok", 3.0),
];
/// The contrast labels need on a changed line, as line numbers do.
const LABELS_SHOW: f32 = 2.9;
/// The contrast a cursor needs in its terminal.
const CURSOR_SHOWS: f32 = 3.0;

/// The colour for `rule` in the place of the one `table` has, if a theme of the
/// other kind chose that and it does not do here. `set` then remembers it.
pub(super) fn instead(
    rule: &Rule,
    table: &Table,
    set: &mut HashMap<String, Chosen>,
    own: &HashSet<String>,
) -> Option<Rgba> {
    let light = is_light(table, SURFACE, TEXT);
    if set.get(rule.name)?.light == light {
        return None;
    }
    // What follows from an accent belongs to one of its own kind.
    let another = |accent: &str| {
        let other = |chosen: &Chosen| chosen.is_given_up() || chosen.light == light;
        own.contains(accent) || set.get(accent).is_some_and(other)
    };
    let made = made(rule, table, another)?;
    set.get_mut(rule.name)?.give_up(value(table, rule.name));
    Some(made)
}

/// `another` tells whether the accent, or attention, is no longer the one that
/// the kind of `rule`'s colour has.
fn made(rule: &Rule, table: &Table, another: impl Fn(&str) -> bool) -> Option<Rgba> {
    let kept = colour(table, rule.name)?;
    let on = |ground, words| Some(contrast(colour(table, words)?, ground));
    let hides_text = |ground| Some(on(ground, TEXT)? < READS);
    let hides_code = |ground| Some(hides_text(ground)? || on(ground, MUTED)? < LABELS_SHOW);
    let changed_words = |line| Some(over(written(table, rule.name)?, colour(table, line)?));
    let given_up = match rule.name {
        // Each is a small step from its pane, so on a pane of the other kind it
        // is a hard line.
        "color.line" | "color.line_strong" | "color.menu_line" | "color.outgoing_border" => true,
        "color.well" => return well_instead(rule, table),
        "color.ground"
        | "color.chrome"
        | "color.panel"
        | "color.outgoing_surface"
        | FIELD
        | "color.hover"
        | "color.selected"
        | "color.raised"
        | "color.raised_hover"
        | "color.menu" => hides_text(kept)?,
        "color.added_wash" | "color.removed_wash" => hides_code(kept)?,
        "color.added_strong" => hides_code(changed_words("color.added_wash")?)?,
        "color.removed_strong" => hides_code(changed_words("color.removed_wash")?)?,
        "color.accent_soft" | "color.focus" | "color.focus_halo" => another(ACCENT),
        "color.attention_soft" => another(ATTENTION),
        _ => return words_instead(rule, table, kept),
    };
    given_up.then(|| rule.make(table)).flatten()
}

/// The same for words and shapes: they are given up where they do not show on
/// all they stand on. Never for ones that show less than the kept ones and less
/// than they need on any of their grounds, or on the window (see `ON_WINDOW`).
fn words_instead(rule: &Rule, table: &Table, kept: Rgba) -> Option<Rgba> {
    let mut grounds = rule.grounds(table)?;
    if grounds
        .iter()
        .all(|&(ground, least)| contrast(kept, ground) >= least)
    {
        return None;
    }
    if let Some(&(_, least)) = ON_WINDOW.iter().find(|(name, _)| *name == rule.name) {
        let window = [colour(table, "color.chrome")?, foot(table)?];
        grounds.extend(window.map(|ground| (ground, least)));
    }
    // An accent somebody chose stays recognisable: its hue is kept.
    let hue = [ACCENT, ATTENTION].contains(&rule.name) && !is_built_in(kept, rule.name);
    let made = if hue {
        rule.read(table, kept)?
    } else {
        rule.make(table)?
    };
    grounds
        .iter()
        .all(|&(ground, least)| contrast(made, ground) >= least.min(contrast(kept, ground)))
        .then_some(made)
}

/// Whether `kept` is what Dark or Light has at `name`, so nobody's own choice.
fn is_built_in(kept: Rgba, name: &str) -> bool {
    [false, true]
        .into_iter()
        .any(|light| colour(design::base(light), name) == Some(kept))
}

/// The same for the block the pinned tabs and the status row lie in: always, but
/// for one that hides names more than the kept one does. It lies on the window,
/// which may be of another kind than the pane.
fn well_instead(rule: &Rule, table: &Table) -> Option<Rgba> {
    let (kept, made) = (written(table, rule.name)?, rule.make(table)?);
    let names = colour(table, "color.text_2")?;
    let show = |well, window| contrast(names, over(well, window));
    [colour(table, "color.chrome")?, foot(table)?]
        .into_iter()
        .all(|window| show(made, window) >= READS.min(show(kept, window)))
        .then_some(made)
}

/// Settle the cursor, once the terminal's pair is. One in `set` was chosen for a
/// terminal of its kind, and is given up in another where it does not show. Any
/// other follows the accent, and is made to show in a terminal that is not of
/// the kind the accent is of.
pub(super) fn settle_cursor(
    table: &mut Table,
    set: &mut HashMap<String, Chosen>,
    own: &HashSet<String>,
) {
    let terminal = is_light(table, TERMINAL_GROUND, TERMINAL_TEXT);
    let accent_is_light = if own.contains(ACCENT) {
        is_light(table, SURFACE, TEXT)
    } else {
        // What is made in the place of one given up is of this kind too.
        set.get(ACCENT).map_or(terminal, |accent| {
            if accent.is_given_up() {
                is_light(table, SURFACE, TEXT)
            } else {
                accent.light
            }
        })
    };
    let (Some(accent), Some(ground)) = (colour(table, ACCENT), colour(table, TERMINAL_GROUND))
    else {
        return;
    };
    let end = if terminal {
        gpui::rgb(0x000000)
    } else {
        gpui::rgb(0xffffff)
    };
    let shown = step_that_reads(accent, end, &[(ground, CURSOR_SHOWS)]);
    let made = match set.get_mut(CURSOR) {
        Some(chosen) => {
            let shows = |cursor| contrast(over(cursor, ground), ground) >= CURSOR_SHOWS;
            if chosen.light == terminal || written(table, CURSOR).is_none_or(shows) {
                return;
            }
            chosen.give_up(value(table, CURSOR));
            shown
        }
        None if accent_is_light == terminal => accent,
        None => shown,
    };
    put(table, CURSOR, made);
}
