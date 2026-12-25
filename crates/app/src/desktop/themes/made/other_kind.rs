//! What a theme keeps of the colours one of the other kind chose, a light one
//! of a dark one's or a dark one of a light one's: those that do here too.

use std::collections::{HashMap, HashSet};

use gpui::Rgba;
use toml::{Table, Value};

use super::{
    CURSOR, FIELD, MUTED, READS, Rule, TERMINAL_GROUND, TERMINAL_TEXT, TEXT, colour, foot,
    is_light, put_value, written,
};
use crate::desktop::{
    components::over,
    reads::{contrast, step_that_reads},
};

/// A token a theme's file set.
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

    /// Remember what `table` has at `name`, which it is about to lose.
    pub(super) fn give_up(&mut self, table: &Table, name: &str) {
        self.given_up = name
            .split_once('.')
            .and_then(|(group, name)| table.get(group)?.get(name))
            .cloned();
    }
}

/// Put back all that `set` remembers as given up, but for what the theme sets
/// itself (`own`), and name it.
pub(super) fn put_back(
    table: &mut Table,
    set: &mut HashMap<String, Chosen>,
    own: &HashSet<String>,
) -> Vec<String> {
    set.iter_mut()
        .filter(|(name, _)| !own.contains(*name))
        .filter_map(|(name, chosen)| {
            put_value(table, name, chosen.given_up.take()?);
            Some(name.clone())
        })
        .collect()
}

/// Words drawn on the window too, though they are made to read on the pane
/// (see `ACCENTED`), and the contrast they need there.
const ON_WINDOW: &[&str] = &[MUTED, "color.accent_text", "color.attention_text"];
const WINDOW_READS: f32 = 3.5;
/// The contrast labels need on a changed line, as line numbers do.
const LABELS_SHOW: f32 = 2.9;
/// The contrast a cursor needs in its terminal.
const CURSOR_SHOWS: f32 = 3.0;

/// The colour `rule` makes in the place of the one `table` has, which a theme
/// of the other kind chose, or none where that one does here.
pub(super) fn instead(rule: &Rule, table: &Table) -> Option<Rgba> {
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
    if ON_WINDOW.contains(&rule.name) {
        let window = [colour(table, "color.chrome")?, foot(table)?];
        grounds.extend(window.map(|ground| (ground, WINDOW_READS)));
    }
    let made = rule.make(table)?;
    grounds
        .iter()
        .all(|&(ground, least)| contrast(made, ground) >= least.min(contrast(kept, ground)))
        .then_some(made)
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

/// The accent, made to show in the terminal, in the place of a cursor that does
/// not.
pub(super) fn cursor(table: &Table) -> Option<Rgba> {
    let ground = colour(table, TERMINAL_GROUND)?;
    if contrast(over(written(table, CURSOR)?, ground), ground) >= CURSOR_SHOWS {
        return None;
    }
    let end = if is_light(table, TERMINAL_GROUND, TERMINAL_TEXT) {
        gpui::rgb(0x000000)
    } else {
        gpui::rgb(0xffffff)
    };
    let accent = colour(table, "color.accent")?;
    Some(step_that_reads(accent, end, &[(ground, CURSOR_SHOWS)]))
}
