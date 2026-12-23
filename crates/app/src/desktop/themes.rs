//! Themes: the built-in Dark and Light, the themes bundled with the app and
//! the person's own theme files.
//!
//! A theme is JSON that names another theme it `extends` and changes any of
//! its tokens, from a single colour to fonts, type sizes and spacing. Its own
//! files live in `agent-interface/themes/` beside the settings file; the
//! bundled themes are read-only and can be copied there to change them.

pub mod jsonc;
pub mod vscode;

use std::{
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use gpui::Rgba;
use toml::{Table, Value};

use super::design::{self, Design, GROUPS};
pub use jsonc::Error;

/// Where a theme comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Dark or Light, from the design tokens.
    BuiltIn,
    /// Shipped with the app as JSON.
    Bundled,
    /// A file in the themes folder, which the person may edit.
    User,
}

/// A theme Settings can offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub origin: Origin,
}

/// The themes shipped with the app, by id. Each one's source and licence is
/// listed in `packaging/extra-notices.txt`.
const BUNDLED: &[(&str, &str)] = &[
    ("dracula", include_str!("../../assets/themes/dracula.json")),
    (
        "one-dark",
        include_str!("../../assets/themes/one-dark.json"),
    ),
    (
        "tokyo-night",
        include_str!("../../assets/themes/tokyo-night.json"),
    ),
    (
        "catppuccin-mocha",
        include_str!("../../assets/themes/catppuccin-mocha.json"),
    ),
    ("nord", include_str!("../../assets/themes/nord.json")),
    (
        "gruvbox-dark",
        include_str!("../../assets/themes/gruvbox-dark.json"),
    ),
    (
        "solarized-dark",
        include_str!("../../assets/themes/solarized-dark.json"),
    ),
    (
        "github-dark",
        include_str!("../../assets/themes/github-dark.json"),
    ),
    (
        "catppuccin-latte",
        include_str!("../../assets/themes/catppuccin-latte.json"),
    ),
    (
        "solarized-light",
        include_str!("../../assets/themes/solarized-light.json"),
    ),
    (
        "github-light",
        include_str!("../../assets/themes/github-light.json"),
    ),
    (
        "one-light",
        include_str!("../../assets/themes/one-light.json"),
    ),
];

/// The largest theme file read.
pub const MAX_THEME_BYTES: u64 = 256 * 1024;
/// How many themes a theme may extend in a chain.
const MAX_CHAIN: usize = 8;

/// The theme in use and why it could not be used, if it could not.
static CURRENT: Mutex<(String, Option<String>)> = Mutex::new((String::new(), None));

/// The folder of the person's own themes, beside the settings file.
pub fn dir() -> Option<PathBuf> {
    Some(super::settings::path()?.parent()?.join("themes"))
}

/// Whether `id` can name a theme file: lowercase letters, digits and hyphens.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !id.starts_with('-')
}

fn bundled(id: &str) -> Option<&'static str> {
    BUNDLED
        .iter()
        .find(|(bundled, _)| *bundled == id)
        .map(|(_, text)| *text)
}

fn reserved(id: &str) -> bool {
    matches!(id, "dark" | "light") || bundled(id).is_some()
}

/// Where the person's theme `id` is saved.
pub fn file(id: &str) -> Option<PathBuf> {
    (valid_id(id) && !reserved(id)).then(|| dir().map(|dir| dir.join(format!("{id}.json"))))?
}

/// Every theme: Dark and Light, the bundled ones, then the person's own by name.
pub fn list() -> Vec<Entry> {
    let mut entries = vec![
        Entry {
            id: "dark".into(),
            name: "Dark".into(),
            origin: Origin::BuiltIn,
        },
        Entry {
            id: "light".into(),
            name: "Light".into(),
            origin: Origin::BuiltIn,
        },
    ];
    for (id, text) in BUNDLED {
        entries.push(Entry {
            id: (*id).into(),
            name: name_of(text).unwrap_or_else(|| (*id).into()),
            origin: Origin::Bundled,
        });
    }
    let mut own = Vec::new();
    if let Some(dir) = dir()
        && let Ok(files) = std::fs::read_dir(dir)
    {
        for file in files.flatten() {
            let path = file.path();
            let Some(id) = path
                .extension()
                .filter(|extension| *extension == "json")
                .and_then(|_| path.file_stem()?.to_str())
                .filter(|id| valid_id(id) && !reserved(id))
            else {
                continue;
            };
            let name = read(&path)
                .ok()
                .and_then(|text| name_of(&text))
                .unwrap_or_else(|| id.to_owned());
            own.push(Entry {
                id: id.to_owned(),
                name,
                origin: Origin::User,
            });
        }
    }
    own.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    entries.extend(own);
    entries
}

fn name_of(text: &str) -> Option<String> {
    jsonc::parse(text)
        .ok()?
        .get("name")?
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// Read a theme file, bounded, refusing anything but a regular file.
fn read(path: &Path) -> io::Result<String> {
    super::settings::read_regular_text(path, MAX_THEME_BYTES).map_err(|error| match error {
        super::settings::RegularFileError::Io(error) => error,
        super::settings::RegularFileError::NotRegular => io::Error::other("not a regular file"),
        super::settings::RegularFileError::TooLarge => {
            io::Error::other("the theme is larger than 256 KiB")
        }
    })
}

/// The JSON of theme `id`, or `None` for Dark and Light, which have none.
pub fn source(id: &str) -> Result<Option<String>, Error> {
    if matches!(id, "dark" | "light") {
        return Ok(None);
    }
    if let Some(text) = bundled(id) {
        return Ok(Some(text.to_owned()));
    }
    let path = file(id).ok_or_else(|| Error::new(format!("There is no theme \"{id}\"")))?;
    match read(&path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Err(Error::new(format!("There is no theme \"{id}\"")))
        }
        Err(error) => Err(Error::new(format!("{}: {error}", path.display()))),
    }
}

/// Theme `id`, resolved through the themes it extends.
pub fn resolve(id: &str) -> Result<Design, Error> {
    let (table, light, name) = table(id, &mut Vec::new())?;
    Design::from_table(&table, &name, light).map_err(|error| Error::new(error.to_string()))
}

/// The theme `text` would be if it were saved as `id`; errors in `text`
/// carry their line and column.
pub fn resolve_text(id: &str, text: &str) -> Result<Design, Error> {
    if text.len() as u64 > MAX_THEME_BYTES {
        return Err(Error::new("A theme must be 256 KiB or smaller"));
    }
    let (table, light, name) = overlay(text, id, &mut vec![id.to_owned()])?;
    Design::from_table(&table, &name, light).map_err(|error| {
        let path: Vec<&str> = error.path.split('.').collect();
        let place = jsonc::locate(text, &path);
        Error {
            message: error.to_string(),
            line: place.map(|(line, _)| line),
            column: place.map(|(_, column)| column),
        }
    })
}

fn table(id: &str, chain: &mut Vec<String>) -> Result<(Table, bool, String), Error> {
    match id {
        "dark" => return Ok((design::base(false).clone(), false, "Dark".into())),
        "light" => return Ok((design::base(true).clone(), true, "Light".into())),
        _ => {}
    }
    if chain.iter().any(|seen| seen == id) {
        return Err(Error::new(format!(
            "The themes extend each other in a circle: {} → {id}",
            chain.join(" → ")
        )));
    }
    if chain.len() >= MAX_CHAIN {
        return Err(Error::new(format!(
            "More than {MAX_CHAIN} themes extend each other"
        )));
    }
    chain.push(id.to_owned());
    let text = source(id)?.unwrap_or_default();
    overlay(&text, id, chain)
}

/// Colours a theme need not set: each name, the colours it is made from,
/// and how it is made from the theme's lightness, ground, surface and text.
type Made = (&'static str, &'static [&'static str], Make);

type Make = fn(bool, Rgba, Rgba, Rgba) -> Rgba;

const MADE: [Made; 5] = [
    ("chrome", &["ground", "surface", "text"], vscode::chrome),
    ("menu", &["surface", "text"], vscode::menu),
    ("menu_line", &["surface", "text"], vscode::menu_line),
    ("raised", &["surface", "text"], vscode::raised),
    ("raised_hover", &["surface", "text"], vscode::raised_hover),
];

fn colour(table: &Table, key: &str) -> Option<Rgba> {
    table
        .get("color")
        .and_then(|colour| colour.get(key))
        .and_then(Value::as_str)
        .and_then(design::hex)
}

/// A colour made from `table`'s own ground, surface and text.
fn made_from(table: &Table, light: bool, make: Make) -> Option<Rgba> {
    Some(make(
        light,
        colour(table, "ground")?,
        colour(table, "surface")?,
        colour(table, "text")?,
    ))
}

/// Read theme JSON over the theme it extends.
fn overlay(text: &str, id: &str, chain: &mut Vec<String>) -> Result<(Table, bool, String), Error> {
    let at = |path: &[&str], message: String| {
        let place = jsonc::locate(text, path);
        Error {
            message,
            line: place.map(|(line, _)| line),
            column: place.map(|(_, column)| column),
        }
    };
    let value = jsonc::parse(text)?;
    let object = value
        .as_object()
        .ok_or_else(|| Error::new("A theme is a JSON object, { … }"))?;
    let extends = match object.get("extends") {
        None => "dark",
        Some(serde_json::Value::String(extends)) => extends.as_str(),
        Some(_) => return Err(at(&["extends"], "extends must be a theme's id".into())),
    };
    if !matches!(extends, "dark" | "light") && !valid_id(extends) {
        return Err(at(
            &["extends"],
            format!("extends: \"{extends}\" is not a theme id"),
        ));
    }
    let (mut table, mut light, base_name) = table(extends, chain).map_err(|error| {
        if error.line.is_some() {
            Error::new(format!("In theme \"{extends}\": {error}"))
        } else {
            error
        }
    })?;
    // A made colour some theme in the chain set is kept; one made from a
    // base's or a parent's own colours is made again from this theme's.
    let remade: Vec<&Made> = MADE
        .iter()
        .filter(|(name, _, make)| {
            matches!(extends, "dark" | "light")
                || match (colour(&table, name), made_from(&table, light, *make)) {
                    (Some(set), Some(made)) => design::to_hex(set) == design::to_hex(made),
                    _ => true,
                }
        })
        .collect();
    let mut name = None;
    for (key, value) in object {
        match key.as_str() {
            "extends" | "$schema" => {}
            "name" => {
                name = Some(
                    value
                        .as_str()
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .ok_or_else(|| at(&["name"], "name must be text".into()))?
                        .to_owned(),
                )
            }
            "type" => {
                light = match value.as_str() {
                    Some("light") => true,
                    Some("dark") => false,
                    _ => return Err(at(&["type"], "type must be \"dark\" or \"light\"".into())),
                }
            }
            group if GROUPS.contains(&group) => {
                let mut path = vec![group.to_owned()];
                merge(&mut table, key, value, &mut path).map_err(|(path, message)| {
                    let path: Vec<&str> = path.iter().map(String::as_str).collect();
                    at(&path, format!("{} {message}", path.join(".")))
                })?;
            }
            other => {
                return Err(at(
                    &[other],
                    format!(
                        "\"{other}\" is not a theme setting; a theme has name, extends, type and {}",
                        GROUPS.join(", ")
                    ),
                ));
            }
        }
    }
    // A theme that changes the colours one is made from without setting it,
    // such as one written before it, gets it made from its own colours
    // rather than the base's.
    if let Some(serde_json::Value::Object(colours)) = object.get("color") {
        for (name, from, make) in remade {
            if colours.contains_key(*name) || !from.iter().any(|key| colours.contains_key(*key)) {
                continue;
            }
            if let Some(made) = made_from(&table, light, *make)
                && let Some(Value::Table(colour)) = table.get_mut("color")
            {
                colour.insert((*name).into(), Value::String(design::to_hex(made)));
            }
        }
    }
    let name = name.unwrap_or_else(|| {
        if id.is_empty() {
            base_name
        } else {
            id.to_owned()
        }
    });
    Ok((table, light, name))
}

type MergeError = (Vec<String>, String);

/// Tokens since removed, as group and name. A theme written for an earlier
/// version may still set them (a customized 0.4.2 theme always carries
/// `color.edge`, the pane outline); they change nothing.
const RETIRED: [(&str, &str); 50] = [
    ("color", "edge"),
    ("size", "access_list"),
    ("size", "access_row"),
    ("size", "activity_axis"),
    ("size", "activity_hint"),
    ("size", "activity_label"),
    ("size", "browser_head"),
    ("size", "browser_header"),
    ("size", "browser_heading"),
    ("size", "browser_label"),
    ("size", "browser_list"),
    ("size", "browser_row"),
    ("size", "browser_sheet"),
    ("size", "choice_button"),
    ("size", "composer_dock"),
    ("size", "composer_field"),
    ("size", "connections_split"),
    ("size", "interaction_lifecycle_row"),
    ("size", "interaction_reader"),
    ("size", "interaction_reader_chat"),
    ("size", "interaction_split"),
    ("size", "list_actions"),
    ("size", "list_card"),
    ("size", "list_compact"),
    ("size", "list_rows"),
    ("size", "minimap_height"),
    ("size", "minimap_width"),
    ("size", "panel_shadow_blur"),
    ("size", "panel_shadow_offset"),
    ("size", "peer_list"),
    ("size", "peer_strip"),
    ("size", "plan_arrow"),
    ("size", "plan_column"),
    ("size", "plan_edge"),
    ("size", "plan_node_height"),
    ("size", "plan_node_width"),
    ("size", "plan_step"),
    ("size", "plan_tag"),
    ("size", "question_row"),
    ("size", "quick_agents"),
    ("size", "quick_agents_narrow"),
    ("size", "reader_label"),
    ("size", "record_age"),
    ("size", "record_who"),
    ("size", "reference_row"),
    ("size", "section_label"),
    ("size", "shelf_card"),
    ("size", "tag_card_label"),
    ("size", "view_choice"),
    ("text", "step_key"),
];

/// Put `value` at `key` in `table`, which must already hold that token.
fn merge(
    table: &mut Table,
    key: &str,
    value: &serde_json::Value,
    path: &mut Vec<String>,
) -> Result<(), MergeError> {
    let fail = |path: &[String], message: &str| Err((path.to_vec(), message.to_owned()));
    if path.as_slice() == ["font", "terminal_size"] {
        return fail(
            path,
            "is not a theme setting: set the terminal text size in Settings › Appearance",
        );
    }
    if path.as_slice() == ["font", "mono_linux"] {
        return fail(
            path,
            "is not a theme setting: font.mono applies on every system",
        );
    }
    if let [group, name] = path.as_slice()
        && RETIRED.contains(&(group.as_str(), name.as_str()))
    {
        return Ok(());
    }
    let Some(existing) = table.get_mut(key) else {
        return fail(path, "is not a theme setting");
    };
    match (existing, value) {
        (Value::Table(inner), serde_json::Value::Object(members)) => {
            for (key, value) in members {
                path.push(key.clone());
                merge(inner, key, value, path)?;
                path.pop();
            }
            Ok(())
        }
        (Value::Table(_), _) => fail(path, "must be an object, { … }"),
        (existing, value) => {
            *existing = toml_value(value).map_err(|message| (path.clone(), message))?;
            Ok(())
        }
    }
}

fn toml_value(value: &serde_json::Value) -> Result<Value, String> {
    Ok(match value {
        serde_json::Value::String(text) => Value::String(text.clone()),
        serde_json::Value::Number(number) => {
            let number = number
                .as_f64()
                .filter(|number| number.is_finite() && *number >= 0.0)
                .ok_or("must be a number of zero or more")?;
            Value::Float(number)
        }
        serde_json::Value::Array(items) => {
            Value::Array(items.iter().map(toml_value).collect::<Result<_, _>>()?)
        }
        serde_json::Value::Bool(_) => return Err("must not be true or false".into()),
        serde_json::Value::Null => return Err("must not be null".into()),
        serde_json::Value::Object(_) => return Err("must not be an object".into()),
    })
}

/// A theme file for `design` named `name`, over the built-in theme of its
/// kind: every colour, and the other tokens where they differ from it.
pub fn full_json(design: &Design, name: &str) -> String {
    format!(
        "{{\n  \"name\": {},\n  \"extends\": \"{}\",\n{}\n}}\n",
        serde_json::Value::from(name),
        if design.light { "light" } else { "dark" },
        design.theme_json(design::builtin(design.light))
    )
}

/// A new theme id for `name` that no theme uses yet.
pub fn new_id(name: &str) -> String {
    let mut stem: String = name
        .to_lowercase()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    while stem.contains("--") {
        stem = stem.replace("--", "-");
    }
    let stem = stem.trim_matches('-');
    let stem = if stem.is_empty() { "theme" } else { stem };
    let stem: String = stem.chars().take(48).collect();
    let taken: Vec<String> = list().into_iter().map(|entry| entry.id).collect();
    let free = |id: &str| valid_id(id) && !reserved(id) && !taken.iter().any(|taken| taken == id);
    let stem = stem.trim_end_matches('-').to_owned();
    if free(&stem) {
        return stem;
    }
    (2..)
        .map(|n| format!("{stem}-{n}"))
        .find(|id| free(id))
        .unwrap_or_else(|| "theme".into())
}

/// Save `text` as the person's theme `id`, replacing the file whole.
pub fn save(id: &str, text: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_THEME_BYTES {
        return Err(io::Error::other("a theme must be 256 KiB or smaller"));
    }
    let path = file(id).ok_or_else(|| io::Error::other(format!("\"{id}\" cannot be saved")))?;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no themes folder"))?;
    std::fs::DirBuilder::new().recursive(true).create(dir)?;
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(text.as_bytes())?;
    temporary.as_file().sync_all()?;
    temporary.persist(&path).map_err(|error| error.error)?;
    Ok(())
}

/// Copy theme `id` as a new theme of the person's own, and return its id.
pub fn customize(id: &str) -> Result<String, Error> {
    let design = resolve(id)?;
    let name = format!("{} (custom)", design.name);
    let new = new_id(&name);
    save(&new, &full_json(&design, &name))
        .map_err(|error| Error::new(format!("Not saved: {error}")))?;
    Ok(new)
}

/// Use theme `id` in every window. A theme that cannot be read leaves the
/// built-in Dark theme in use, and Settings shows why.
pub fn apply(id: &str) {
    let (design, problem) = match resolve(id) {
        Ok(design) => (design, None),
        Err(error) => (
            design::builtin(false).clone(),
            Some(format!("Theme \"{id}\" is not in use. {error}")),
        ),
    };
    design::set_theme(design);
    *CURRENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = (id.to_owned(), problem);
}

/// The id of the theme chosen in Settings.
pub fn current() -> String {
    let current = CURRENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if current.0.is_empty() {
        "dark".into()
    } else {
        current.0.clone()
    }
}

/// Why the chosen theme is not in use, if it is not.
pub fn problem() -> Option<String> {
    CURRENT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .1
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_theme_setting_retired_tokens_still_loads_and_keeps_the_rest() {
        let theme = r##"{ "color": { "edge": "#232529", "accent": "#112233" },
            "size": { "plan_column": 20, "peer_strip": 30, "browser_sheet": 500 },
            "text": { "step_key": { "size": 11, "weight": 600 } } }"##;
        let design = resolve_text("mine", theme).expect("a 0.4.2 theme loads");
        let accent = resolve_text("mine", r##"{ "color": { "accent": "#112233" } }"##).unwrap();
        assert_eq!(design.colors.accent, accent.colors.accent);
    }

    #[test]
    fn every_shipped_theme_keeps_its_words_readable_on_the_window() {
        // The navigation panel and the status row stand on the window, from
        // its top to its accent-faded foot.
        let mut designs = vec![
            ("dark", design::builtin(false).clone()),
            ("light", design::builtin(true).clone()),
        ];
        for (id, text) in BUNDLED {
            designs.push((id, resolve_text(id, text).unwrap()));
        }
        for (id, design) in designs {
            let c = &design.colors;
            let foot = crate::desktop::components::mix(c.chrome, c.accent, c.chrome_fade);
            for (name, colour, floor) in [
                ("text", c.text, 4.5),
                ("text_2", c.text_2, 4.5),
                ("muted", c.muted, 3.5),
                ("attention_text", c.attention_text, 3.5),
            ] {
                for window in [c.chrome, foot] {
                    let ratio = vscode::contrast(colour, window);
                    assert!(ratio >= floor, "{id} {name}: {ratio:.2} < {floor}");
                }
            }
        }
    }

    #[test]
    fn code_is_readable_on_the_pane_and_on_changed_lines() {
        for light in [false, true] {
            let c = &design::builtin(light).colors;
            let washed = |wash: Rgba| {
                let full = Rgba { a: 1.0, ..wash };
                crate::desktop::components::mix(c.surface, full, wash.a)
            };
            for (name, colour) in [
                ("violet", c.violet),
                ("info", c.info),
                ("code", c.code),
                ("muted", c.muted),
                ("text_2", c.text_2),
                ("code_string", c.code_string),
                ("code_number", c.code_number),
            ] {
                for ground in [c.surface, washed(c.added_wash), washed(c.removed_wash)] {
                    let ratio = vscode::contrast(colour, ground);
                    assert!(ratio >= 4.5, "light {light}, {name}: {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn a_theme_without_chrome_takes_its_window_from_its_own_colours() {
        let dark = resolve_text(
            "mine",
            r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(dark.colors.chrome), "#171717");
        let light = resolve_text(
            "mine",
            r##"{ "extends": "light", "color": { "ground": "#cccccc" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(light.colors.chrome), "#cccccc");
        let set = resolve_text(
            "mine",
            r##"{ "color": { "surface": "#000000", "chrome": "#123456" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(set.colors.chrome), "#123456");
        // A child of a theme that set its window keeps that window.
        let parent = resolve_text("github-dark", bundled("github-dark").unwrap()).unwrap();
        let child = resolve_text(
            "mine",
            r##"{ "extends": "github-dark", "color": { "text": "#ffffff" } }"##,
        )
        .unwrap();
        assert_eq!(child.colors.chrome, parent.colors.chrome);
    }

    #[test]
    fn a_theme_without_menu_colours_takes_them_from_its_own() {
        let own = resolve_text(
            "mine",
            r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(own.colors.menu), "#242424");
        assert_eq!(design::to_hex(own.colors.menu_line), "#383838");
        let set = resolve_text(
            "mine",
            r##"{ "color": { "surface": "#000000", "text": "#ffffff", "menu": "#123456" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(set.colors.menu), "#123456");
        assert_eq!(set.colors.menu_line, own.colors.menu_line);
    }

    #[test]
    fn a_theme_without_raised_colours_takes_them_from_its_own() {
        let own = resolve_text(
            "mine",
            r##"{ "color": { "surface": "#000000", "text": "#ffffff" } }"##,
        )
        .unwrap();
        assert_eq!(design::to_hex(own.colors.raised), "#0d0d0d");
        assert_eq!(design::to_hex(own.colors.raised_hover), "#141414");
    }

    #[test]
    fn theme_files_are_bounded_and_pipes_are_refused_without_waiting() {
        let directory = tempfile::tempdir().unwrap();
        let pipe = directory.path().join("pipe.json");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        assert!(read(&pipe).is_err());
        let large = directory.path().join("large.json");
        std::fs::write(&large, " ".repeat(MAX_THEME_BYTES as usize + 1)).unwrap();
        assert!(read(&large).is_err());
    }
}
