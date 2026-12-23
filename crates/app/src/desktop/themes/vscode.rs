//! Import a VS Code colour theme: its `colors` map, and the string and number
//! colours of its `tokenColors`, read onto the app's tokens. Only what the
//! theme has is read here; it then resolves like any theme file, so what it
//! leaves out is made from its own colours (see `made`). A theme file's
//! `include`d parents are read first, and the theme chosen in VS Code on this
//! machine can be found without asking for its file.

use std::path::{Path, PathBuf};

use gpui::Rgba;
use serde_json::{Map, Value};

use super::{
    Error, jsonc,
    made::{self, contrast, luminance},
};
use crate::desktop::{
    components::over,
    design::{self, Design},
};

/// The largest VS Code file read: a theme, a settings file or an
/// extension's manifest.
pub const MAX_BYTES: u64 = 1024 * 1024;
/// How many parents a theme file may include in a chain.
const MAX_INCLUDES: usize = 8;

/// The theme in the file at `path`, with the parents it includes. `light`
/// says which kind it is when the file does not.
pub fn import_file(
    path: &Path,
    light: Option<bool>,
    name: Option<&str>,
) -> Result<(String, String), Error> {
    let mut colors = Map::new();
    let mut tokens = Vec::new();
    let mut found_light = None;
    let mut found_name = None;
    let mut found_colors = false;
    let mut next = Some(path.to_path_buf());
    let mut layers = Vec::new();
    while let Some(file) = next.take() {
        if layers.len() > MAX_INCLUDES {
            return Err(Error::new("The theme includes too many parent themes"));
        }
        let text = read(&file)?;
        let value = jsonc::parse(&text)
            .map_err(|error| Error::new(format!("{}: {error}", file.display())))?;
        let object = value.as_object().cloned().unwrap_or_default();
        if let Some(include) = object.get("include").and_then(Value::as_str) {
            next = file.parent().map(|folder| folder.join(include));
        }
        layers.push(object);
    }
    // Parents first, so each theme's own colours win.
    for object in layers.iter().rev() {
        if let Some(Value::Object(own)) = object.get("colors") {
            found_colors = true;
            colors.extend(own.clone());
        }
        // A file may instead name a TextMate theme here, which is not read.
        if let Some(Value::Array(own)) = object.get("tokenColors") {
            tokens.extend(own.iter().cloned());
        }
        if let Some(kind) = object.get("type").and_then(Value::as_str) {
            found_light = Some(is_light(kind));
        }
        if let Some(own) = object.get("name").and_then(Value::as_str) {
            found_name = Some(own.to_owned());
        }
    }
    if !found_colors {
        return Err(Error::new(
            "This file has no \"colors\" map, so it is not a VS Code colour theme",
        ));
    }
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(|stem| {
            stem.trim_end_matches("-color-theme")
                .replace(['-', '_'], " ")
        })
        .unwrap_or_else(|| "Imported".into());
    let name = name.map(str::to_owned).or(found_name).unwrap_or(stem);
    build(&colors, &tokens, found_light.or(light), &name)
}

fn is_light(kind: &str) -> bool {
    matches!(kind, "light" | "vs" | "hc-light")
}

/// The app's theme file for a VS Code theme's `colors` and `tokenColors`. A
/// theme that does not say whether it is light is judged by its editor
/// background.
fn build(
    colors: &Map<String, Value>,
    tokens: &[Value],
    light: Option<bool>,
    name: &str,
) -> Result<(String, String), Error> {
    let light = light.unwrap_or_else(|| {
        colors
            .get("editor.background")
            .and_then(Value::as_str)
            .and_then(colour)
            .is_some_and(|background| luminance(background) > 0.5)
    });
    let name = name.trim();
    let name = if name.is_empty() { "Imported" } else { name };
    let (color, terminal) = found(design::builtin(light), colors, tokens);
    let theme = serde_json::json!({
        "name": name,
        "extends": if light { "light" } else { "dark" },
        "color": color,
        "terminal": terminal,
    });
    let mut theme = super::overlay(&theme.to_string(), "", &mut Vec::new())?;
    made::read_import(&mut theme.table);
    let design = Design::from_table(&theme.table, name, light)
        .map_err(|error| Error::new(error.to_string()))?;
    Ok((name.to_owned(), super::full_json(&design, name)))
}

/// Read one of VS Code's files, bounded, without waiting on a pipe.
fn read(path: &Path) -> Result<String, Error> {
    crate::desktop::settings::read_regular_text(path, MAX_BYTES).map_err(|error| match error {
        crate::desktop::settings::RegularFileError::Io(error) => {
            Error::new(format!("{}: {error}", path.display()))
        }
        crate::desktop::settings::RegularFileError::NotRegular => {
            Error::new(format!("{} is not a file", path.display()))
        }
        crate::desktop::settings::RegularFileError::TooLarge => {
            Error::new(format!("{} is larger than 1 MiB", path.display()))
        }
    })
}

/// The colour theme chosen in VS Code on this machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    /// The theme's name as VS Code's settings give it.
    pub name: String,
    /// The theme's file inside the extension that provides it.
    pub path: PathBuf,
    /// Whether the extension lists it as a light theme.
    pub light: Option<bool>,
}

/// Find the colour theme chosen in VS Code: `workbench.colorTheme` in its
/// user settings, looked up among the installed and built-in extensions.
pub fn chosen() -> Option<Chosen> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|home| !home.is_empty())?);
    let (settings, builtin) = if cfg!(target_os = "macos") {
        (
            home.join("Library/Application Support/Code/User/settings.json"),
            vec![
                PathBuf::from(
                    "/Applications/Visual Studio Code.app/Contents/Resources/app/extensions",
                ),
                home.join("Applications/Visual Studio Code.app/Contents/Resources/app/extensions"),
            ],
        )
    } else {
        let config = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|config| !config.is_empty())
            .map_or_else(|| home.join(".config"), PathBuf::from);
        (
            config.join("Code/User/settings.json"),
            vec![
                PathBuf::from("/usr/share/code/resources/app/extensions"),
                PathBuf::from("/usr/lib/code/extensions"),
            ],
        )
    };
    let mut folders = vec![home.join(".vscode/extensions")];
    folders.extend(builtin);
    chosen_in(&settings, &folders)
}

fn chosen_in(settings: &Path, folders: &[PathBuf]) -> Option<Chosen> {
    let settings = jsonc::parse(&read(settings).ok()?).ok()?;
    let name = settings.get("workbench.colorTheme")?.as_str()?.to_owned();
    for folder in folders {
        let Ok(extensions) = std::fs::read_dir(folder) else {
            continue;
        };
        for extension in extensions.flatten() {
            let root = extension.path();
            let Some(manifest) = read(&root.join("package.json"))
                .ok()
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            else {
                continue;
            };
            let Some(themes) = manifest
                .pointer("/contributes/themes")
                .and_then(Value::as_array)
            else {
                continue;
            };
            // Built-in themes label themselves through a translation file.
            let mut labels: Option<Value> = None;
            for theme in themes {
                let text = |key: &str| theme.get(key).and_then(Value::as_str);
                let label = text("label").map(|label| {
                    match label
                        .strip_prefix('%')
                        .and_then(|key| key.strip_suffix('%'))
                    {
                        Some(key) => labels
                            .get_or_insert_with(|| {
                                read(&root.join("package.nls.json"))
                                    .ok()
                                    .and_then(|text| serde_json::from_str(&text).ok())
                                    .unwrap_or(Value::Null)
                            })
                            .get(key)
                            .and_then(Value::as_str)
                            .unwrap_or(label)
                            .to_owned(),
                        None => label.to_owned(),
                    }
                });
                if text("id") != Some(name.as_str()) && label.as_deref() != Some(name.as_str()) {
                    continue;
                }
                let Some(path) = text("path") else {
                    continue;
                };
                return Some(Chosen {
                    name,
                    path: root.join(path),
                    light: text("uiTheme").map(is_light),
                });
            }
        }
    }
    None
}

/// A VS Code colour: `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`.
fn colour(text: &str) -> Option<Rgba> {
    let digits = text.trim().strip_prefix('#')?;
    let long: String = match digits.len() {
        3 | 4 => digits.chars().flat_map(|ch| [ch, ch]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    design::hex(&format!("#{long}"))
}

/// The colour `tokens` give the TextMate scope `scope`: that of the longest
/// selector naming it or a parent of it, the last of two alike.
fn token_colour(tokens: &[Value], scope: &str) -> Option<Rgba> {
    let mut best = (0, None);
    for token in tokens {
        let Some(found) = token
            .pointer("/settings/foreground")
            .and_then(Value::as_str)
            .and_then(colour)
        else {
            continue;
        };
        let selectors: Vec<&str> = match token.get("scope") {
            Some(Value::String(one)) => one.split(',').collect(),
            Some(Value::Array(list)) => list.iter().filter_map(Value::as_str).collect(),
            _ => continue,
        };
        for selector in selectors.iter().map(|selector| selector.trim()) {
            let names = scope
                .strip_prefix(selector)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'));
            if names && !selector.is_empty() && selector.len() >= best.0 {
                best = (selector.len(), Some(found));
            }
        }
    }
    best.1
}

/// The `color` and `terminal` members of a theme file over `base`, with only
/// the colours the VS Code theme has and the app can use.
fn found(
    base: &Design,
    colors: &Map<String, Value>,
    tokens: &[Value],
) -> (Map<String, Value>, Map<String, Value>) {
    let get = |key: &str| colors.get(key).and_then(Value::as_str).and_then(colour);
    let first = |keys: &[&str]| keys.iter().find_map(|key| get(key));
    let mut color = Map::new();
    let mut put = |token: &str, found: Option<Rgba>| {
        if let Some(found) = found {
            color.insert(token.into(), design::to_hex(found).into());
        }
    };
    let surface = get("editor.background").map(|colour| over(colour, base.colors.surface));
    put("surface", surface);
    let surface = surface.unwrap_or(base.colors.surface);
    let own = |keys: &[&str]| first(keys).map(|colour| over(colour, surface));
    let reads = |keys: &[&str]| own(keys).filter(|colour| contrast(*colour, surface) >= 3.0);
    // A border or fill only counts when it can be seen.
    let solid = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| get(key).filter(|colour| colour.a >= 0.5))
            .map(|colour| over(colour, surface))
    };
    let text = own(&["foreground", "editor.foreground"]);
    put("text", text);
    let text = text.unwrap_or(base.colors.text);
    let panel = own(&["sideBar.background"]);
    put("panel", panel);
    let panel = panel.unwrap_or(surface);
    put(
        "ground",
        own(&[
            "titleBar.activeBackground",
            "activityBar.background",
            "sideBar.background",
        ]),
    );
    put("text_2", own(&["sideBar.foreground"]));
    put("muted", reads(&["descriptionForeground"]));
    put(
        "faint",
        own(&["editorLineNumber.foreground", "disabledForeground"]),
    );
    put(
        "field",
        own(&[
            "input.background",
            "dropdown.background",
            "editorWidget.background",
        ]),
    );
    put(
        "hover",
        get("list.hoverBackground").map(|colour| over(colour, panel)),
    );
    // Some themes fill the active row with the accent; the app keeps its
    // text colour on a selected row, so the quieter selection comes first.
    put(
        "selected",
        first(&[
            "list.inactiveSelectionBackground",
            "list.activeSelectionBackground",
        ])
        .map(|colour| over(colour, panel))
        .filter(|colour| contrast(text, *colour) >= 4.5),
    );
    put(
        "line",
        solid(&["sideBar.border", "panel.border", "editorGroup.border"]),
    );
    let edge = |keys: &[&str]| solid(keys).filter(|colour| contrast(*colour, surface) > 1.1);
    put("line_strong", edge(&["input.border", "contrastBorder"]));
    put(
        "menu",
        own(&["menu.background"]).filter(|colour| contrast(text, *colour) >= 4.5),
    );
    put("menu_line", edge(&["menu.border"]));
    // The accent is the first of the theme's highlights that stands out.
    let accent = [
        "activityBarBadge.background",
        "progressBar.background",
        "button.background",
        "focusBorder",
        "badge.background",
        "textLink.foreground",
    ]
    .iter()
    .filter_map(|&key| solid(&[key]))
    .find(|colour| contrast(*colour, surface) >= 2.0);
    put("accent", accent);
    if accent.is_some() {
        put("accent_text", reads(&["textLink.foreground"]));
    }
    put(
        "attention",
        reads(&[
            "errorForeground",
            "editorError.foreground",
            "terminal.ansiRed",
        ]),
    );
    put(
        "ok",
        reads(&[
            "gitDecoration.addedResourceForeground",
            "terminal.ansiGreen",
        ]),
    );
    put(
        "info",
        reads(&["editorInfo.foreground", "terminal.ansiBlue"]),
    );
    put("violet", reads(&["terminal.ansiMagenta"]));
    put("green", reads(&["terminal.ansiGreen"]));
    put(
        "code",
        reads(&["textPreformat.foreground", "terminal.ansiYellow"]),
    );
    for (token, scope) in [
        ("code_string", "string.quoted"),
        ("code_number", "constant.numeric"),
    ] {
        // However dim: `made::read_import` makes it read once all is known.
        put(
            token,
            token_colour(tokens, scope).map(|colour| over(colour, surface)),
        );
    }
    // The code is drawn on these, so they must let it through.
    for (token, key) in [
        ("added_wash", "diffEditor.insertedLineBackground"),
        ("added_strong", "diffEditor.insertedTextBackground"),
        ("removed_wash", "diffEditor.removedLineBackground"),
        ("removed_strong", "diffEditor.removedTextBackground"),
    ] {
        put(
            token,
            get(key).filter(|colour| {
                (0.05..1.0).contains(&colour.a) && contrast(text, over(*colour, surface)) >= 4.5
            }),
        );
    }
    put(
        "shadow",
        get("widget.shadow").filter(|colour| colour.a > 0.0),
    );

    let mut terminal = Map::new();
    let mut put = |token: &str, found: Option<Rgba>| {
        if let Some(found) = found {
            terminal.insert(token.into(), design::to_hex(found).into());
        }
    };
    let background = own(&["terminal.background", "editor.background"]);
    put("background", background);
    let background = background.unwrap_or(surface);
    let own = |keys: &[&str]| first(keys).map(|colour| over(colour, background));
    let words = own(&["terminal.foreground", "editor.foreground", "foreground"]);
    put("text", words);
    put(
        "cursor",
        own(&["terminalCursor.foreground", "editorCursor.foreground"]),
    );
    if let Some(selection) = own(&["terminal.selectionBackground", "editor.selectionBackground"]) {
        put("selection", Some(selection));
        let chosen = get("terminal.selectionForeground").map(|colour| over(colour, selection));
        put(
            "selection_text",
            chosen.or(words).or(Some(base.terminal.text)),
        );
    }
    const ANSI: [&str; 16] = [
        "terminal.ansiBlack",
        "terminal.ansiRed",
        "terminal.ansiGreen",
        "terminal.ansiYellow",
        "terminal.ansiBlue",
        "terminal.ansiMagenta",
        "terminal.ansiCyan",
        "terminal.ansiWhite",
        "terminal.ansiBrightBlack",
        "terminal.ansiBrightRed",
        "terminal.ansiBrightGreen",
        "terminal.ansiBrightYellow",
        "terminal.ansiBrightBlue",
        "terminal.ansiBrightMagenta",
        "terminal.ansiBrightCyan",
        "terminal.ansiBrightWhite",
    ];
    if own(&ANSI).is_some() {
        let palette = ANSI
            .iter()
            .zip(base.terminal.palette)
            .map(|(&key, base)| design::to_hex(own(&[key]).unwrap_or(base)).into())
            .collect();
        terminal.insert("palette".into(), Value::Array(palette));
    }
    (color, terminal)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn import_file_merges_included_parents_infers_lightness_maps_colours_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("base.json");
        let child = dir.path().join("my-custom-color-theme.json");
        fs::write(
            &parent,
            r##"{
                // Parent sets dark type, base editor background, and a sidebar colour child overrides
                "type": "dark",
                "colors": {
                    "editor.background": "#101218",
                    "sideBar.background": "#111111",
                    "foreground": "#e8ecf4",
                    "terminal.ansiRed": "#ff5566",
                }
            }"##,
        )
        .unwrap();
        fs::write(
            &child,
            r##"{
                "include": "base.json",
                "colors": {
                    "sideBar.background": "#161922",
                    "button.background": "#3b82f6",
                    "editor.foreground": "#f0f4ff",
                    // Low-contrast descriptionForeground should be rejected in favour of mixed muted colour
                    "descriptionForeground": "#101218",
                }
            }"##,
        )
        .unwrap();

        let (name, json_text) = import_file(&child, None, None).expect("import theme with parent");
        // Stem strips `-color-theme` and turns hyphens into spaces.
        assert_eq!(name, "my custom");
        let parsed: serde_json::Value = serde_json::from_str(&json_text).expect("valid full_json");
        assert_eq!(parsed["color"]["surface"], "#101218");
        assert_eq!(parsed["color"]["panel"], "#161922");
        assert_eq!(parsed["color"]["accent"], "#3b82f6");
        // Low-contrast descriptionForeground was discarded in favour of a valid hex muted colour.
        let muted = parsed["color"]["muted"].as_str().expect("muted hex colour");
        assert!(muted.starts_with('#') && muted.len() == 7, "{muted}");
        assert_ne!(muted, "#101218");
        // Parent's terminal ANSI red carried through into palette[1].
        assert_eq!(parsed["terminal"]["palette"][1], "#ff5566");

        // File without a `colors` map is rejected.
        let no_colors = dir.path().join("empty.json");
        fs::write(&no_colors, r#"{"name": "Not a theme"}"#).unwrap();
        assert!(import_file(&no_colors, None, None).is_err());

        // Cyclic includes hit MAX_INCLUDES and return an error instead of looping forever.
        let loop_a = dir.path().join("loop-a.json");
        let loop_b = dir.path().join("loop-b.json");
        fs::write(&loop_a, r#"{"include": "loop-b.json", "colors": {}}"#).unwrap();
        fs::write(&loop_b, r#"{"include": "loop-a.json", "colors": {}}"#).unwrap();
        let err = import_file(&loop_a, None, None).unwrap_err();
        assert!(err.message.contains("too many parent themes"));

        // Lightness inferred from bright editor.background when neither file nor caller specifies type.
        let bright = dir.path().join("bright.json");
        fs::write(
            &bright,
            r##"{"colors": {"editor.background": "#fafbfc", "foreground": "#111"}}"##,
        )
        .unwrap();
        let (bright_name, bright_json) =
            import_file(&bright, None, Some("  ")).expect("bright theme");
        assert_eq!(bright_name, "Imported");
        let bright_val: serde_json::Value = serde_json::from_str(&bright_json).unwrap();
        assert_eq!(bright_val["extends"], "light");
        assert_eq!(bright_val["color"]["surface"], "#fafbfc");
        assert_eq!(bright_val["color"]["text"], "#111111");
        // Its ground is its editor colour, so the window steps away from the panes.
        assert_ne!(
            bright_val["color"]["chrome"],
            bright_val["color"]["surface"]
        );
    }

    #[test]
    fn an_import_takes_its_code_and_menu_colours_and_makes_the_rest_from_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("base.json");
        let child = dir.path().join("child.json");
        fs::write(
            &parent,
            r##"{
                "colors": { "editor.background": "#101830", "editor.foreground": "#e0e8ff" },
                "tokenColors": [
                    { "scope": ["comment", "string"], "settings": { "foreground": "#ffaa66" } },
                    { "scope": "constant", "settings": { "foreground": "#66ddff" } },
                    { "scope": "string.regexp", "settings": { "foreground": "#ff0000" } }
                ]
            }"##,
        )
        .unwrap();
        fs::write(
            &child,
            r##"{
                "include": "base.json",
                "colors": {
                    "menu.background": "#203060",
                    "diffEditor.insertedLineBackground": "#00ff0020",
                    "diffEditor.removedLineBackground": "#ff0000"
                },
                "tokenColors": [
                    { "scope": "keyword, constant.numeric", "settings": { "foreground": "#ddff66" } }
                ]
            }"##,
        )
        .unwrap();
        let (_, json) = import_file(&child, None, None).unwrap();
        let color = &serde_json::from_str::<Value>(&json).unwrap()["color"];
        assert_eq!(color["menu"], "#203060");
        assert_eq!(color["code_string"], "#ffaa66");
        assert_eq!(color["code_number"], "#ddff66");
        assert_eq!(color["added_wash"], "#00ff0020");
        // An opaque ground would hide the code's own marks: not taken.
        let dark = design::builtin(false);
        assert_eq!(
            color["removed_wash"],
            design::to_hex(dark.colors.removed_wash)
        );
        // Nothing drawn off the pane is the built-in theme's grey.
        for token in [
            "ground", "chrome", "panel", "field", "raised", "line", "well",
        ] {
            let made = design::hex(color[token].as_str().unwrap()).unwrap();
            assert!(made.b > made.r + 0.05, "{token}: {}", color[token]);
        }
    }

    #[test]
    fn imported_line_numbers_become_quiet_shapes_that_show() {
        // Tokyo Night's: 1.6:1 on its editor.
        let theme = r##"{ "colors": { "editor.background": "#1a1b26",
            "foreground": "#a9b1d6", "editorLineNumber.foreground": "#363b54" } }"##;
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), theme).unwrap();
        let (_, json) = import_file(file.path(), None, None).unwrap();
        let c = super::super::resolve_text("mine", &json).unwrap().colors;
        assert!(contrast(c.faint, c.surface) >= 3.0);
        assert!(contrast(c.faint, c.surface) < contrast(c.muted, c.surface));
        // Ones brighter than the labels are drawn as the labels are.
        let bright = r##"{ "colors": { "editorLineNumber.foreground": "#ffffff" } }"##;
        fs::write(file.path(), bright).unwrap();
        let (_, json) = import_file(file.path(), Some(false), None).unwrap();
        let c = super::super::resolve_text("mine", &json).unwrap().colors;
        assert_eq!(c.faint, c.muted);
    }

    #[test]
    fn imported_code_colours_read_on_changed_lines_the_theme_does_not_colour() {
        // Solarized Dark's own: its numbers read on neither made ground.
        let theme = r##"{
            "colors": { "editor.background": "#002b36" },
            "tokenColors": [
                { "scope": "string", "settings": { "foreground": "#2aa198" } },
                { "scope": "constant.numeric", "settings": { "foreground": "#d33682" } }
            ]
        }"##;
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(file.path(), theme).unwrap();
        let (_, json) = import_file(file.path(), None, None).unwrap();
        let c = super::super::resolve_text("mine", &json).unwrap().colors;
        for ground in [c.surface, c.added_wash, c.removed_wash] {
            for words in [c.code_string, c.code_number] {
                assert!(contrast(words, over(ground, c.surface)) >= 4.5);
            }
        }
        // Only lighter: still a cyan and a magenta.
        let (string, number) = (c.code_string, c.code_number);
        assert!(string.g > string.b && string.b > string.r + 0.2);
        assert!(number.r > number.b && number.b > number.g + 0.1);
        // The same cyan on Solarized Light has 2.9:1 there and is kept too.
        let light = theme
            .replace("#002b36", "#fdf6e3")
            .replace("\"colors\"", "\"type\": \"light\", \"colors\"");
        fs::write(file.path(), light).unwrap();
        let (_, json) = import_file(file.path(), None, None).unwrap();
        let c = super::super::resolve_text("mine", &json).unwrap().colors;
        let string = c.code_string;
        assert!(contrast(string, over(c.added_wash, c.surface)) >= 4.5);
        assert!(string.g > string.b && string.b > string.r + 0.2);
    }

    #[test]
    fn chosen_in_resolves_theme_from_settings_and_extension_nls_labels() {
        let dir = tempfile::tempdir().unwrap();
        let settings = dir.path().join("settings.json");
        fs::write(
            &settings,
            r#"{
                // JSONC comment in VS Code user settings
                "workbench.colorTheme": "Quiet Light Localized",
            }"#,
        )
        .unwrap();
        let ext_root = dir.path().join("extensions");
        let theme_ext = ext_root.join("theme-ext");
        fs::create_dir_all(&theme_ext).unwrap();
        fs::write(
            theme_ext.join("package.json"),
            r#"{
                "contributes": {
                    "themes": [
                        {
                            "label": "%theme.label%",
                            "uiTheme": "vs",
                            "path": "./themes/quiet.json"
                        }
                    ]
                }
            }"#,
        )
        .unwrap();
        fs::write(
            theme_ext.join("package.nls.json"),
            r#"{"theme.label": "Quiet Light Localized"}"#,
        )
        .unwrap();

        let chosen = chosen_in(&settings, &[ext_root]).expect("found chosen theme");
        assert_eq!(chosen.name, "Quiet Light Localized");
        assert_eq!(chosen.path, theme_ext.join("./themes/quiet.json"));
        assert_eq!(chosen.light, Some(true));
    }
}
