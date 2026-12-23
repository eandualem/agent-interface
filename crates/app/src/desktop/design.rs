//! The design language, loaded from `assets/design/tokens.toml`, and the
//! theme in use.
//!
//! Every colour, size, radius, type style and timing the chrome uses comes
//! from the current theme through the typed tokens here, so the look can
//! change without touching the views. The built-in Dark and Light themes are
//! the tokens file; other themes are JSON files that change some of those
//! values (see `themes`). `docs/THEMES.md` describes the tokens.

use std::sync::{LazyLock, Mutex, RwLock};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, FontWeight, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Rgba, Window, px,
};
use toml::{Table, Value};

const SOURCE: &str = include_str!("../../assets/design/tokens.toml");

/// A token that is missing or malformed, by its dotted path.
#[derive(Clone, Debug, PartialEq)]
pub struct TokenError {
    /// The token's path, such as `color.ground`.
    pub path: String,
    /// What is wrong with it.
    pub message: String,
}

impl std::fmt::Display for TokenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.path, self.message)
    }
}

fn wrong(at: &str, key: &str, message: &str) -> TokenError {
    TokenError {
        path: if at.is_empty() {
            key.to_owned()
        } else {
            format!("{at}.{key}")
        },
        message: message.to_owned(),
    }
}

/// A token value that can be written back as JSON.
trait Json {
    fn json(&self, out: &mut String, indent: usize);
}

impl Json for Rgba {
    fn json(&self, out: &mut String, _: usize) {
        out.push('"');
        out.push_str(&to_hex(*self));
        out.push('"');
    }
}

impl Json for f32 {
    fn json(&self, out: &mut String, _: usize) {
        // The shortest text that reads back as the same number, as 0.8, not 0.800000011920929.
        out.push_str(&self.to_string());
    }
}

impl Json for String {
    fn json(&self, out: &mut String, _: usize) {
        out.push_str(&serde_json::Value::from(self.as_str()).to_string());
    }
}

impl Json for [Rgba; 16] {
    fn json(&self, out: &mut String, indent: usize) {
        out.push('[');
        for (at, colour) in self.iter().enumerate() {
            out.push_str(if at % 8 == 0 { "\n" } else { " " });
            if at % 8 == 0 {
                out.push_str(&" ".repeat(indent + 2));
            }
            colour.json(out, indent);
            if at < 15 {
                out.push(',');
            }
        }
        out.push('\n');
        out.push_str(&" ".repeat(indent));
        out.push(']');
    }
}

/// Define a token group: a struct whose fields are read from the TOML table
/// of the same names, each with the reader that checks its kind.
macro_rules! group {
    ($(#[$doc:meta])* $name:ident { $($field:ident: $ty:ty = $read:ident),* $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name {
            $(pub $field: $ty,)*
        }

        impl $name {
            fn read(table: &Table, at: &str) -> Result<Self, TokenError> {
                Ok(Self {
                    $($field: $read(table, stringify!($field), at)?,)*
                })
            }
        }

        impl Json for $name {
            fn json(&self, out: &mut String, indent: usize) {
                let fields: &[(&str, &dyn Json)] = &[$((stringify!($field), &self.$field)),*];
                write_object(out, indent, fields);
            }
        }

        impl $name {
            /// Write the fields that differ from `base`, if any differ.
            #[allow(dead_code, reason = "theme files write colours in full")]
            fn changed_json(&self, base: &Self, out: &mut String, indent: usize) -> bool {
                let mut fields: Vec<(&str, &dyn Json)> = Vec::new();
                $(if self.$field != base.$field {
                    fields.push((stringify!($field), &self.$field));
                })*
                if fields.is_empty() {
                    return false;
                }
                write_object(out, indent, &fields);
                true
            }
        }
    };
}

fn write_object(out: &mut String, indent: usize, fields: &[(&str, &dyn Json)]) {
    out.push_str("{\n");
    for (at, (key, value)) in fields.iter().enumerate() {
        out.push_str(&" ".repeat(indent + 2));
        out.push_str(&format!("\"{key}\": "));
        value.json(out, indent + 2);
        if at + 1 < fields.len() {
            out.push(',');
        }
        out.push('\n');
    }
    out.push_str(&" ".repeat(indent));
    out.push('}');
}

group!(
    /// One theme's colours.
    Colors {
        outgoing_surface: Rgba = color, outgoing_border: Rgba = color,
        ground: Rgba = color, chrome: Rgba = color, panel: Rgba = color, surface: Rgba = color,
        field: Rgba = color, hover: Rgba = color, selected: Rgba = color,
        raised: Rgba = color, raised_hover: Rgba = color,
        line: Rgba = color, line_strong: Rgba = color,
        text: Rgba = color, text_2: Rgba = color, muted: Rgba = color,
        faint: Rgba = color, accent: Rgba = color, accent_text: Rgba = color,
        on_accent: Rgba = color, accent_soft: Rgba = color, focus: Rgba = color,
        focus_halo: Rgba = color, attention: Rgba = color,
        attention_text: Rgba = color, on_attention: Rgba = color,
        attention_soft: Rgba = color, ok: Rgba = color, info: Rgba = color,
        violet: Rgba = color, green: Rgba = color, code: Rgba = color,
        code_string: Rgba = color, code_number: Rgba = color, added_wash: Rgba = color,
        added_strong: Rgba = color, removed_wash: Rgba = color, removed_strong: Rgba = color,
        shadow: Rgba = color,
        mark_from: Rgba = color, mark_to: Rgba = color, mark_edge: Rgba = color,
        mark_glyph: Rgba = color, mark_eye: Rgba = color, mark_glow: Rgba = color,
        pane_dim: f32 = number, chrome_fade: f32 = number, wash: f32 = number, wash_strong: f32 = number, thumb: f32 = number,
        well: Rgba = color, layout_agent: f32 = number, layout_pane: f32 = number,
        menu: Rgba = color, menu_line: Rgba = color,
    }
);

group!(
    /// A theme's terminal defaults.
    Terminal {
        text: Rgba = color, background: Rgba = color,
        cursor: Rgba = color, selection: Rgba = color, selection_text: Rgba = color,
        palette: [Rgba; 16] = palette,
    }
);

group!(
    /// Font families and the default terminal size.
    Fonts { ui: String = string, mono: String = string, mono_linux: String = string, terminal_size: f32 = number }
);

group!(
    /// A size and weight.
    TextStyle { size: f32 = number, weight: f32 = number }
);

group!(
    /// Named type styles.
    Texts {
        page_title: TextStyle = style, workspace: TextStyle = style,
        row: TextStyle = style, row_selected: TextStyle = style,
        status: TextStyle = style, meta: TextStyle = style, label: TextStyle = style,
        clock: TextStyle = style, code: TextStyle = style,
        key: TextStyle = style, mark: TextStyle = style, empty_title: TextStyle = style,
        body: TextStyle = style,
        figure: TextStyle = style, group_title: TextStyle = style, doc_title: TextStyle = style,
        reader_title: TextStyle = style,
        doc_heading: TextStyle = style, doc_body: TextStyle = style, quote: TextStyle = style,
        view_title: TextStyle = style,
        card_title: TextStyle = style, step_mark: TextStyle = style,
        scene_title: TextStyle = style, setup_title: TextStyle = style, scene_line: TextStyle = style,
    }
);

group!(
    /// The spacing scale, on a 2 px base.
    Space {
        s2: f32 = number, s4: f32 = number, s6: f32 = number, s8: f32 = number,
        s10: f32 = number, s12: f32 = number, s14: f32 = number, s16: f32 = number,
        s18: f32 = number, s20: f32 = number, s24: f32 = number, s28: f32 = number,
    }
);

group!(
    /// Corner radii by use.
    Radius {
        key: f32 = number, icon_button: f32 = number, menu_item: f32 = number,
        row: f32 = number,
        slot: f32 = number, pane: f32 = number, popover: f32 = number, pill: f32 = number,
        bubble: f32 = number, card: f32 = number, composer: f32 = number, over: f32 = number,
        well: f32 = number, status_row: f32 = number, tab_cell: f32 = number,
        tab: f32 = number,
    }
);

group!(
    /// Component sizes.
    Size {
        connections_narrow: f32 = number, peer_row: f32 = number, peer_header: f32 = number,
        connection_steps: f32 = number,
        connection_facts: f32 = number, connection_name: f32 = number,
        message_avatar: f32 = number,
        review_strip: f32 = number, connect_popover: f32 = number, request_card: f32 = number,
        access_header: f32 = number,
        access_label: f32 = number, access_filter: f32 = number, access_mark: f32 = number,
        access_mark_large: f32 = number, access_menu: f32 = number, accounts_share: f32 = number, accounts_starts: f32 = number, accounts_cell: f32 = number,
        accounts_narrow: f32 = number,
        usage_group: f32 = number, usage_left: f32 = number, usage_meter: f32 = number,
        usage_resets: f32 = number, usage_account: f32 = number, usage_used: f32 = number,
        browser_column: f32 = number, browser_mark: f32 = number, browser_band: f32 = number,
        browser_line: f32 = number,
        browser_when: f32 = number, browser_name: f32 = number,
        glance_icon: f32 = number, run_mark: f32 = number,
        titlebar: f32 = number, window_controls_x: f32 = number,
        window_controls_y: f32 = number, controls_row: f32 = number, controls_row_y: f32 = number,
        panel_width: f32 = number,
        panel_min: f32 = number,
        panel_max: f32 = number, rail: f32 = number, workspace_tile: f32 = number, row: f32 = number,
        jump_field: f32 = number, slot: f32 = number,
        slot_row: f32 = number, slot_gap: f32 = number, slot_dot: f32 = number,
        icon_button: f32 = number, icon: f32 = number,
        icon_large: f32 = number, pane_header: f32 = number, pane_gap: f32 = number,
        pane_chip: f32 = number, pane_account: f32 = number, pane_account_inset: f32 = number,
        pane_account_gap: f32 = number, account_pop: f32 = number, account_use_gap: f32 = number,
        account_use_name: f32 = number, account_use_left: f32 = number,
        account_use_again: f32 = number, account_pick_bar: f32 = number,
        account_pick_left: f32 = number, presence_menu: f32 = number,
        workspace_menu: f32 = number, tab_menu: f32 = number, agent_menu: f32 = number,
        window_inset: f32 = number, status_row: f32 = number, status_item: f32 = number,
        status_item_inset: f32 = number, status_edit: f32 = number, status_dot: f32 = number,
        popover_min_width: f32 = number, popover_padding: f32 = number,
        popover_shadow_blur: f32 = number, popover_shadow_offset: f32 = number,
        button: f32 = number, agent_symbol: f32 = number, dot: f32 = number,
        focus_ring: f32 = number, focus_halo: f32 = number,
        window_width: f32 = number, window_height: f32 = number,
        window_min_width: f32 = number, window_min_height: f32 = number,
        caret: f32 = number,
        settings_width: f32 = number, settings_height: f32 = number,
        settings_min_height: f32 = number, setting_row: f32 = number, setting_name: f32 = number,
        quick_width: f32 = number, quick_height: f32 = number,
        quick_header: f32 = number, quick_actions: f32 = number,
        notes_width: f32 = number, notes_height: f32 = number, notes_list: f32 = number,
        quick_list: f32 = number, quick_list_row: f32 = number, quick_split: f32 = number,
        quick_messages: f32 = number, quick_reader: f32 = number,
        scene_mark: f32 = number, setup_column: f32 = number, setup_stage: f32 = number,
        setup_mark: f32 = number, setup_control: f32 = number, settings_nav: f32 = number, theme_card: f32 = number,
        empty_icon: f32 = number, empty_width: f32 = number,
        menu_heading: f32 = number, menu_heading_foot: f32 = number, keycap: f32 = number,
        hairline: f32 = number,
        menu_row: f32 = number, menu_padding: f32 = number, menu_icon: f32 = number,
        profile_popover: f32 = number, profile_mark: f32 = number,
        minimap_stroke: f32 = number, workspace_block_padding: f32 = number,
        pane_number_width: f32 = number, view_toolbar: f32 = number, toolbar_title: f32 = number, view_bar: f32 = number,
        view_tab: f32 = number,
        reader_back: f32 = number, reader_control: f32 = number, reader_gap: f32 = number,
        versions_menu: f32 = number, version_stamp: f32 = number,
        bar_menu_max: f32 = number,
        more_menu: f32 = number,
        outline_menu: f32 = number, outline_step: f32 = number,
        share_menu: f32 = number, share_mark: f32 = number, share_save: f32 = number,
        view_footer: f32 = number, view_tile: f32 = number,
        choice_tile: f32 = number,
        chip: f32 = number, meter: f32 = number, meter_large: f32 = number,
        fact_label: f32 = number, prompt: f32 = number, entry_row: f32 = number, entry_name: f32 = number,
        entry_state: f32 = number, access_stacked: f32 = number,
        activity_width: f32 = number, activity_height: f32 = number, activity_clock: f32 = number,
        activity_name: f32 = number, activity_row: f32 = number, activity_sub: f32 = number,
        activity_member: f32 = number, activity_icon: f32 = number, activity_line: f32 = number,
        activity_strip: f32 = number, activity_bar: f32 = number, activity_pause: f32 = number,
        team_cli: f32 = number, team_action: f32 = number,
        filter: f32 = number,
        choice_row: f32 = number,
        grouped_width: f32 = number,
        group_row: f32 = number, reader_width: f32 = number, quick_prose: f32 = number,
        card_row: f32 = number, version_when: f32 = number,
        list_width: f32 = number, list_side: f32 = number, list_slim: f32 = number, list_two_tags: f32 = number, list_slim_search: f32 = number,
        list_menu: f32 = number, list_card_height: f32 = number,
        list_cover: f32 = number, list_video_words: f32 = number, list_slim_card: f32 = number, list_slim_pair: f32 = number, list_slim_bare: f32 = number, list_slim_cover: f32 = number, list_preview_row: f32 = number,
        list_group: f32 = number, list_row: f32 = number, list_who: f32 = number, list_when: f32 = number, list_empty: f32 = number,
        list_head: f32 = number, list_search: f32 = number,
        list_note: f32 = number, list_dialog: f32 = number, list_tip: f32 = number, share_note: f32 = number,
        conversation_avatar: f32 = number,
        conversation_chip: f32 = number, thread_day: f32 = number, thread_new: f32 = number, thread_new_rule: f32 = number, thread_new_at: f32 = number, thread_least: f32 = number,
        latest_away: f32 = number, latest_button: f32 = number,
        conversation_width: f32 = number, conversation_page_min: f32 = number,
        conversation_wide: f32 = number, conversation_slim: f32 = number,
        conversation_slim_pane: f32 = number, conversation_header: f32 = number,
        writing_most: f32 = number, send_button: f32 = number, scroll_thumb: f32 = number, anchor: f32 = number, message_action: f32 = number,
        chooser_height: f32 = number, keep_owners: f32 = number,
        plan_dot: f32 = number, plan_peek: f32 = number, plan_segment: f32 = number, plan_row: f32 = number, plan_name: f32 = number, plan_track: f32 = number, action: f32 = number, revision_step: f32 = number,
        sheet_tabs: f32 = number, sheet_header: f32 = number, sheet_row: f32 = number,
        sheet_number: f32 = number,
        sheet_pill: f32 = number, sheet_column: f32 = number, sheet_short: f32 = number,
        sheet_prose: f32 = number, sheet_prose_max: f32 = number,
        sheet_range: f32 = number, change_mark: f32 = number,
        decision_heading: f32 = number,
        decision_mark: f32 = number, decision_option: f32 = number,
        decision_radio: f32 = number, decision_radio_dot: f32 = number,
        decision_note: f32 = number, decision_note_min: f32 = number,
        decision_prose: f32 = number, decision_submit: f32 = number,
        decision_trace: f32 = number, decision_when: f32 = number,
        decision_find: f32 = number,
        inbox_list: f32 = number,
        inbox_lead: f32 = number,
        inbox_reader: f32 = number,
        over_room: f32 = number, over_width: f32 = number, start_menu: f32 = number,
        tab_mark_width: f32 = number, tab_mark_height: f32 = number,
        tab_cell_gap: f32 = number, tab_cell_least: f32 = number,
        table_column: f32 = number,
        code_row: f32 = number, code_fold: f32 = number, code_next: f32 = number,
        code_gutter: f32 = number,
        code_bar: f32 = number, code_past: f32 = number, code_foot: f32 = number,
        code_foot_whole: f32 = number, code_foot_share: f32 = number,
        interaction_rail: f32 = number,
        interaction_rail_compact: f32 = number,
        interaction_compact: f32 = number,
        interaction_preview: f32 = number,
        interaction_gutter: f32 = number,
        interaction_gap_unit: f32 = number,
        interaction_gap_max: f32 = number,
        interaction_group_label: f32 = number,
        interaction_member_row: f32 = number,
        interaction_agent: f32 = number,
        interaction_swarm: f32 = number,
        interaction_edge_row: f32 = number,
        interaction_time: f32 = number,
        interaction_who: f32 = number,
        interaction_status: f32 = number,
        interaction_quiet_row: f32 = number,
        interaction_burst_row: f32 = number,
        interaction_lifecycle_mark: f32 = number,
        interaction_strip: f32 = number,
        interaction_band: f32 = number,
        interaction_tick: f32 = number,
    }
);

group!(
    /// Timings for the working-agent indicator and the opening scene.
    Motion {
        spinner_ms: f32 = number, scene_ms: f32 = number, scene_face_ms: f32 = number,
        scene_words_ms: f32 = number, scene_handoff_ms: f32 = number,
        scene_settle_ms: f32 = number, step_ms: f32 = number, reveal_ms: f32 = number,
    }
);

/// One theme: the whole design language as it is drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct Design {
    /// The theme's name, as Settings shows it.
    pub name: String,
    /// Whether the theme is light, for web views and window captions.
    pub light: bool,
    pub colors: Colors,
    pub terminal: Terminal,
    pub font: Fonts,
    pub text: Texts,
    pub space: Space,
    pub radius: Radius,
    pub size: Size,
    pub motion: Motion,
}

/// The widest the conversation panel may be dragged, in pixels.
pub const CONVERSATION_WIDTH_MAX: u32 = 4000;

/// The token groups a theme table holds, in the order they are written.
pub const GROUPS: [&str; 8] = [
    "color", "terminal", "font", "text", "space", "radius", "size", "motion",
];

impl Design {
    /// Read a theme from a table holding every token group.
    pub fn from_table(table: &Table, name: &str, light: bool) -> Result<Self, TokenError> {
        let group = |key: &str| -> Result<&Table, TokenError> {
            table
                .get(key)
                .and_then(Value::as_table)
                .ok_or_else(|| wrong("", key, "is missing"))
        };
        Ok(Self {
            name: name.to_owned(),
            light,
            colors: Colors::read(group("color")?, "color")?,
            terminal: Terminal::read(group("terminal")?, "terminal")?,
            font: Fonts::read(group("font")?, "font")?,
            text: Texts::read(group("text")?, "text")?,
            space: Space::read(group("space")?, "space")?,
            radius: Radius::read(group("radius")?, "radius")?,
            size: Size::read(group("size")?, "size")?,
            motion: Motion::read(group("motion")?, "motion")?,
        })
        .and_then(Self::check)
    }

    /// Settings clamp panel widths between these, so they must be in order.
    fn check(self) -> Result<Self, TokenError> {
        if self.size.panel_min as u32 > self.size.panel_max as u32 {
            return Err(wrong(
                "size",
                "panel_min",
                "must not be larger than size.panel_max",
            ));
        }
        // A sheet's short columns are clamped between these.
        if self.size.sheet_column > self.size.sheet_short {
            return Err(wrong(
                "size",
                "sheet_column",
                "must not be larger than size.sheet_short",
            ));
        }
        // A menu from a reader's bar is clamped between these.
        if self.size.bar_menu_max < self.size.row {
            return Err(wrong(
                "size",
                "bar_menu_max",
                "must not be smaller than size.row",
            ));
        }
        if self.size.conversation_width as u32 > CONVERSATION_WIDTH_MAX {
            return Err(wrong("size", "conversation_width", "must be 4000 or less"));
        }
        // Animations divide by their duration.
        let m = &self.motion;
        for (key, value) in [
            ("spinner_ms", m.spinner_ms),
            ("scene_ms", m.scene_ms),
            ("scene_face_ms", m.scene_face_ms),
            ("scene_words_ms", m.scene_words_ms),
            ("scene_handoff_ms", m.scene_handoff_ms),
            ("scene_settle_ms", m.scene_settle_ms),
            ("step_ms", m.step_ms),
            ("reveal_ms", m.reveal_ms),
        ] {
            if value < 1.0 {
                return Err(wrong("motion", key, "must be 1 or more"));
            }
        }
        Ok(self)
    }

    /// The theme as the members of a theme file over `base`: every colour
    /// and terminal colour, then only the other tokens that differ.
    pub fn theme_json(&self, base: &Design) -> String {
        let mut out = String::from("  \"color\": ");
        self.colors.json(&mut out, 2);
        out.push_str(",\n  \"terminal\": ");
        self.terminal.json(&mut out, 2);
        let mut group = |name: &str, write: &dyn Fn(&mut String) -> bool| {
            let mut text = String::new();
            if write(&mut text) {
                out.push_str(&format!(",\n  \"{name}\": {text}"));
            }
        };
        group("font", &|out| self.font.changed_json(&base.font, out, 2));
        group("text", &|out| self.text.changed_json(&base.text, out, 2));
        group("space", &|out| self.space.changed_json(&base.space, out, 2));
        group("radius", &|out| {
            self.radius.changed_json(&base.radius, out, 2)
        });
        group("size", &|out| self.size.changed_json(&base.size, out, 2));
        group("motion", &|out| {
            self.motion.changed_json(&base.motion, out, 2)
        });
        out
    }
}

impl TextStyle {
    pub fn size(&self) -> Pixels {
        px(self.size)
    }

    pub fn weight(&self) -> FontWeight {
        FontWeight(self.weight)
    }
}

/// The tables of the built-in dark and light themes, from the tokens file.
static BASES: LazyLock<[Table; 2]> = LazyLock::new(|| {
    // The bundled file is checked by a test, so this cannot fail at runtime.
    bases(SOURCE).expect("bundled design tokens are valid")
});

fn bases(source: &str) -> Result<[Table; 2], String> {
    let root: Table = source.parse().map_err(|e| format!("tokens.toml: {e}"))?;
    let theme = |variant: &str| -> Result<Table, String> {
        let mut table = Table::new();
        for group in GROUPS {
            let value = match group {
                "color" | "terminal" => root
                    .get(group)
                    .and_then(Value::as_table)
                    .and_then(|table| table.get(variant)),
                _ => root.get(group),
            }
            .filter(|value| value.is_table())
            .ok_or_else(|| format!("tokens.toml: missing [{group}]"))?;
            table.insert(group.into(), value.clone());
        }
        if cfg!(target_os = "linux")
            && let Some(Value::Table(font)) = table.get_mut("font")
            && let Some(linux) = font.get("mono_linux").cloned()
        {
            font.insert("mono".into(), linux);
        }
        Design::from_table(&table, variant, variant == "light")
            .map_err(|e| format!("tokens.toml: {e}"))?;
        Ok(table)
    };
    Ok([theme("dark")?, theme("light")?])
}

/// The table of the built-in dark or light theme.
pub fn base(light: bool) -> &'static Table {
    &BASES[usize::from(light)]
}

/// The built-in dark or light theme.
pub fn builtin(light: bool) -> &'static Design {
    static BUILTIN: LazyLock<[&'static Design; 2]> = LazyLock::new(|| {
        [false, true].map(|light| {
            let name = if light { "Light" } else { "Dark" };
            intern(
                Design::from_table(base(light), name, light)
                    .expect("bundled design tokens are valid"),
            )
        })
    });
    BUILTIN[usize::from(light)]
}

/// Every theme applied so far. A theme is kept for the life of the process,
/// so the tokens can be handed out as plain references; applying the same
/// theme again reuses its copy.
static INTERNED: Mutex<Vec<&'static Design>> = Mutex::new(Vec::new());
static CURRENT: RwLock<Option<&'static Design>> = RwLock::new(None);

fn intern(design: Design) -> &'static Design {
    let mut interned = INTERNED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(known) = interned.iter().find(|known| ***known == design) {
        return known;
    }
    let design = Box::leak(Box::new(design));
    interned.push(design);
    design
}

/// The theme in use.
pub fn tokens() -> &'static Design {
    let current = *CURRENT
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    current.unwrap_or_else(|| builtin(false))
}

thread_local! {
    /// The colours of a view being drawn lifted over the panes, if one is.
    static LIFTED: std::cell::Cell<Option<&'static Colors>> = const { std::cell::Cell::new(None) };
}

/// The current theme's colours: the lifted ones while a lifted view draws.
pub fn colors() -> &'static Colors {
    LIFTED
        .with(std::cell::Cell::get)
        .unwrap_or(&tokens().colors)
}

/// Run `draw` with the current theme's colours for a view lifted over the
/// panes, such as a menu or Settings.
pub fn with_lifted<R>(draw: impl FnOnce() -> R) -> R {
    with_palette(false, draw)
}

/// Run `draw` with the current theme's colours for a quick view: its own
/// page, wells and rules, lifted over the panes as the boards draw it.
pub fn with_quick<R>(draw: impl FnOnce() -> R) -> R {
    with_palette(true, draw)
}

/// Run `draw` with the lifted colours, or a quick view's when `quick`.
fn with_palette<R>(quick: bool, draw: impl FnOnce() -> R) -> R {
    static LIFTED_OF: Mutex<Vec<(usize, bool, &'static Colors)>> = Mutex::new(Vec::new());
    let design = tokens();
    let key = std::ptr::from_ref(design) as usize;
    let lifted = {
        let mut known = LIFTED_OF
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match known
            .iter()
            .find(|(of, kind, _)| *of == key && *kind == quick)
        {
            Some((_, _, colors)) => *colors,
            None => {
                let colors = if quick {
                    quick_colors(design)
                } else {
                    lift(design)
                };
                let colors: &'static Colors = Box::leak(Box::new(colors));
                known.push((key, quick, colors));
                colors
            }
        }
    };
    // Put back on the way out, also if `draw` unwinds.
    struct Restore(Option<&'static Colors>);
    impl Drop for Restore {
        fn drop(&mut self) {
            LIFTED.with(|scope| scope.set(self.0));
        }
    }
    let _restore = Restore(LIFTED.with(|scope| scope.replace(Some(lifted))));
    draw()
}

/// An element drawn in the lifted colours, as an overlay: views and entities
/// inside it read them from [`colors`] unaware.
pub struct Lifted(pub AnyElement);

impl IntoElement for Lifted {
    type Element = Scoped;

    fn into_element(self) -> Scoped {
        Scoped(self.0, false)
    }
}

/// An element drawn in a quick view's colours, as [`Lifted`] is in the
/// lifted ones.
pub struct QuickPage(pub AnyElement);

impl IntoElement for QuickPage {
    type Element = Scoped;

    fn into_element(self) -> Scoped {
        Scoped(self.0, true)
    }
}

/// An element drawn in the lifted colours, or a quick view's when its flag
/// is set.
pub struct Scoped(AnyElement, bool);

impl IntoElement for Scoped {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Scoped {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (
            with_palette(self.1, || self.0.request_layout(window, cx)),
            (),
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        with_palette(self.1, || self.0.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        with_palette(self.1, || self.0.paint(window, cx));
    }
}

/// `top` laid over `under` by `amount`, from none at 0 to all of it at 1.
fn over(under: Rgba, top: Rgba, amount: f32) -> Rgba {
    Rgba {
        r: under.r + (top.r - under.r) * amount,
        g: under.g + (top.g - under.g) * amount,
        b: under.b + (top.b - under.b) * amount,
        a: 1.0,
    }
}

const BLACK: Rgba = Rgba {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 1.0,
};

/// A dark theme's colours for a lifted view: its page a step lighter than
/// the window, with darker wells, lighter rows and white rules laid over it.
/// A light theme's lifted views keep its colours.
pub(super) fn lift(design: &Design) -> Colors {
    let c = &design.colors;
    if design.light {
        return c.clone();
    }
    let white = Rgba {
        r: 1.0,
        g: 1.0,
        b: 1.0,
        a: 1.0,
    };
    let page = over(c.chrome, c.text, 0.03);
    let well = over(page, BLACK, 0.2);
    Colors {
        surface: page,
        panel: well,
        field: well,
        hover: over(page, c.text, 0.045),
        selected: over(page, c.text, 0.1),
        line: over(page, white, 0.08),
        line_strong: over(page, white, 0.12),
        // A step lighter, so muted text keeps 4.5:1 on the lifted ground.
        muted: over(c.muted, c.text, 0.1),
        ..c.clone()
    }
}

/// A theme's colours for a quick view, as the boards draw one. A dark
/// theme's page is a step lighter than the window, with darker wells, rules
/// a step toward its muted text and rows lighter still; a light theme keeps
/// its page, with wells a step toward the window and rules a step toward its
/// strong lines.
pub(super) fn quick_colors(design: &Design) -> Colors {
    let c = &design.colors;
    if design.light {
        let rule = over(c.surface, c.line_strong, 0.72);
        return Colors {
            panel: over(c.surface, c.chrome, 0.42),
            line: rule,
            line_strong: rule,
            ..c.clone()
        };
    }
    let page = over(c.chrome, c.text, 0.01);
    let well = over(page, BLACK, 0.13);
    // Wells are edged as rules are.
    let rule = over(page, c.muted, 0.17);
    Colors {
        surface: page,
        panel: well,
        field: well,
        hover: over(page, c.text, 0.045),
        selected: over(page, c.text, 0.1),
        line: rule,
        line_strong: rule,
        // A step lighter, so muted text keeps 4.5:1 on the quick page.
        muted: over(c.muted, c.text, 0.1),
        ..c.clone()
    }
}

/// The current theme's terminal defaults.
pub fn terminal() -> &'static Terminal {
    &tokens().terminal
}

/// Whether the theme in use is light.
pub fn is_light() -> bool {
    tokens().light
}

/// Use `design` in every window; windows repaint on their next frame.
pub fn set_theme(design: Design) {
    let design = intern(design);
    *CURRENT
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(design);
}

fn value<'a>(table: &'a Table, key: &str, at: &str) -> Result<&'a Value, TokenError> {
    table.get(key).ok_or_else(|| wrong(at, key, "is missing"))
}

fn number(table: &Table, key: &str, at: &str) -> Result<f32, TokenError> {
    let number = match value(table, key, at)? {
        Value::Float(n) => *n as f32,
        Value::Integer(n) => *n as f32,
        _ => return Err(wrong(at, key, "must be a number")),
    };
    if number.is_finite() {
        Ok(number)
    } else {
        Err(wrong(at, key, "must be a finite number"))
    }
}

fn string(table: &Table, key: &str, at: &str) -> Result<String, TokenError> {
    value(table, key, at)?
        .as_str()
        .filter(|text| !text.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| wrong(at, key, "must be text"))
}

fn style(table: &Table, key: &str, at: &str) -> Result<TextStyle, TokenError> {
    let style = value(table, key, at)?
        .as_table()
        .ok_or_else(|| wrong(at, key, "must be an object with size and weight"))?;
    TextStyle::read(style, &format!("{at}.{key}"))
}

fn color(table: &Table, key: &str, at: &str) -> Result<Rgba, TokenError> {
    value(table, key, at)?
        .as_str()
        .and_then(hex)
        .ok_or_else(|| wrong(at, key, "must be a colour, #rrggbb or #rrggbbaa"))
}

fn palette(table: &Table, key: &str, at: &str) -> Result<[Rgba; 16], TokenError> {
    let colours = value(table, key, at)?
        .as_array()
        .filter(|list| list.len() == 16)
        .ok_or_else(|| wrong(at, key, "must list 16 colours"))?;
    let mut palette = [Rgba::default(); 16];
    for (slot, colour) in palette.iter_mut().zip(colours) {
        *slot = colour
            .as_str()
            .and_then(hex)
            .ok_or_else(|| wrong(at, key, "has a colour that is not #rrggbb or #rrggbbaa"))?;
    }
    Ok(palette)
}

/// `#rrggbb` or `#rrggbbaa`.
pub fn hex(text: &str) -> Option<Rgba> {
    let digits = text.strip_prefix('#')?;
    if !matches!(digits.len(), 6 | 8) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let channel = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    let alpha = if digits.len() == 8 { channel(6)? } else { 255 };
    Some(Rgba {
        r: f32::from(channel(0)?) / 255.0,
        g: f32::from(channel(2)?) / 255.0,
        b: f32::from(channel(4)?) / 255.0,
        a: f32::from(alpha) / 255.0,
    })
}

/// `colour` with each channel rounded to the byte it is written in, so that
/// what is measured of it, such as its contrast, holds for what is drawn.
pub fn byte_exact(colour: Rgba) -> Rgba {
    let part = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() / 255.0;
    Rgba {
        r: part(colour.r),
        g: part(colour.g),
        b: part(colour.b),
        a: colour.a,
    }
}

/// A colour as `#rrggbb`, with `aa` added when it is not opaque.
pub fn to_hex(colour: Rgba) -> String {
    let byte = |channel: f32| (channel.clamp(0.0, 1.0) * 255.0).round() as u8;
    let mut text = format!(
        "#{:02x}{:02x}{:02x}",
        byte(colour.r),
        byte(colour.g),
        byte(colour.b)
    );
    if byte(colour.a) != 255 {
        text.push_str(&format!("{:02x}", byte(colour.a)));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lifted_view_in_the_dark_theme_takes_the_designed_lifted_page() {
        let dark = builtin(false);
        let lifted = lift(dark);
        // The design's #2f3035, to within a step of one channel.
        let designed = Rgba {
            r: 47.0 / 255.0,
            g: 48.0 / 255.0,
            b: 53.0 / 255.0,
            a: 1.0,
        };
        let near = |one: f32, two: f32| (one - two).abs() <= 1.5 / 255.0;
        let s = lifted.surface;
        assert!(
            near(s.r, designed.r) && near(s.g, designed.g) && near(s.b, designed.b),
            "{}",
            to_hex(s)
        );
        // Its wells sit below its page, as fields and cards in it.
        assert!(lifted.field.r < lifted.surface.r);
        assert_eq!(lift(builtin(true)), builtin(true).colors);
    }

    #[test]
    fn a_theme_whose_bar_menus_are_shorter_than_a_row_is_refused() {
        let mut design = builtin(false).clone();
        assert!(design.clone().check().is_ok());
        design.size.bar_menu_max = design.size.row - 6.0;
        let refused = design.check().unwrap_err();
        assert_eq!(refused.path, "size.bar_menu_max");
    }

    #[test]
    fn a_quick_view_in_the_dark_theme_takes_the_boards_page() {
        let quick = quick_colors(builtin(false));
        assert_eq!(to_hex(quick.surface), "#2b2c30");
        assert_eq!(to_hex(quick.panel), "#25262a");
        // A light theme keeps its page, with its wells below it.
        let light = quick_colors(builtin(true));
        assert_eq!(light.surface, builtin(true).colors.surface);
        assert!(light.panel.r < light.surface.r);
    }
}
