use agent_interface_core::{
    AgentSection, Attachment, Direction, Feed, Layout, Leaf, Node, Tab, View, ViewKind, Workspace,
};
use serde_json::{Map, Value};
use std::collections::HashSet;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory};

type Result<T> = std::result::Result<T, String>;
type Object = Map<String, Value>;

fn object<'a>(value: &'a Value, at: &str) -> Result<&'a Object> {
    value
        .as_object()
        .ok_or_else(|| format!("{at}: expected an object"))
}

fn string(item: &Object, key: &str, at: &str) -> Result<String> {
    item.get(key)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("{at}.{key}: expected a string"))
}

fn printable(value: &str) -> bool {
    value.chars().all(|ch| {
        ch == ' '
            || !matches!(
                ch.general_category_group(),
                GeneralCategoryGroup::Other | GeneralCategoryGroup::Separator
            )
    })
}

fn name(item: &Object, at: &str) -> Result<String> {
    let value = string(item, "name", at)?;
    if value.trim().is_empty() || !printable(&value) {
        return Err(format!("{at}.name: expected a nonempty printable name"));
    }
    Ok(value)
}

/// A reserved directory, never a usable socket for an older layout reader.
pub(super) const REMOTE_SOURCE: &str = "/";
fn path(item: &Object, key: &str, at: &str) -> Result<Option<String>> {
    if !item.contains_key(key) {
        return Ok(None);
    }
    let value = string(item, key, at)?;
    if !value.starts_with('/') || value.contains('\0') {
        return Err(format!("{at}.{key}: expected an absolute path without NUL"));
    }
    Ok(Some(value))
}

fn identify(item: &Object, at: &str, identities: &mut HashSet<String>) -> Result<String> {
    let id = string(item, "id", at)?;
    if id.len() != 12
        || !id
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(format!(
            "{at}.id: expected a 12-character lowercase hexadecimal identity"
        ));
    }
    if !identities.insert(id.clone()) {
        return Err(format!("{at}.id: duplicate identity"));
    }
    Ok(id)
}

// A view pane has neither an attachment nor the new-pane chooser. Only an
// agent view names an agent, with Backbone's agent-name rule, and only it
// may name the section it opens on.
fn view(item: &Object, occupied: bool, at: &str) -> Result<Option<View>> {
    let registration_id = match item.get("view_registration_id") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| format!("{at}.view_registration_id: invalid registration"))?
                .to_owned(),
        ),
    };
    let agent = match item.get("view_agent") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|name| {
                    name.len() <= 200
                        && name
                            .as_bytes()
                            .first()
                            .is_some_and(u8::is_ascii_alphanumeric)
                        && name
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
                })
                .ok_or_else(|| format!("{at}.view_agent: invalid agent name"))?
                .to_owned(),
        ),
    };
    let Some(kind) = item.get("view") else {
        if registration_id.is_some() {
            return Err(format!(
                "{at}.view_registration_id: registration without a view"
            ));
        }
        return match (agent, item.contains_key("view_section")) {
            (Some(_), _) => Err(format!("{at}.view_agent: agent without a view")),
            (None, true) => Err(format!("{at}.view_section: section without a view")),
            (None, false) => Ok(None),
        };
    };
    let mut kind = kind
        .as_str()
        .and_then(ViewKind::parse)
        .ok_or_else(|| format!("{at}.view: unknown view"))?;
    let mut section = match item.get("view_section") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                // Earlier versions had a Permissions section with nothing in it.
                .and_then(|name| match name {
                    "permissions" => Some(AgentSection::Overview),
                    name => AgentSection::parse(name),
                })
                .ok_or_else(|| format!("{at}.view_section: unknown section"))?,
        ),
    };
    if occupied {
        return Err(format!(
            "{at}.view: a view pane has no attachment and is not empty"
        ));
    }
    // Earlier versions showed one agent's policies as their own view; that is
    // now a section of the agent's view, and is saved that way next time.
    if kind == ViewKind::Policies && agent.is_some() && section.is_none() {
        kind = ViewKind::Agent;
        section = Some(AgentSection::Policies);
    }
    // The feed a Workspace view was left on. One this version does not know,
    // or on another kind, is dropped rather than failing; a Workspace view
    // without a Documents or Sheets feed then loads as an empty pane.
    let feed = item
        .get("view_feed")
        .and_then(Value::as_str)
        .and_then(Feed::parse)
        .filter(|feed| kind == ViewKind::Reports && *feed != Feed::Waiting);
    let view = View {
        kind,
        agent,
        section,
        registration_id,
        feed,
    };
    if !view.is_valid() {
        return Err(format!(
            "{at}.view_agent: only an agent view names an agent or a section"
        ));
    }
    Ok(Some(view))
}

fn node(
    value: &Value,
    at: &str,
    depth: usize,
    ids: &mut HashSet<String>,
    leaves: &mut Vec<String>,
) -> Result<Node> {
    if depth > 64 {
        return Err(format!("{at}: split nesting exceeds 64 levels"));
    }
    let item = object(value, at)?;
    let id = identify(item, at, ids)?;
    if let Some(agent) = item.get("agent") {
        if ["first", "second", "direction", "ratio"]
            .iter()
            .any(|key| item.contains_key(*key))
        {
            return Err(format!("{at}: leaf also contains split fields"));
        }
        let session = if agent.is_null() {
            None
        } else {
            let session = agent
                .as_str()
                .filter(|s| !s.is_empty() && printable(s) && !s.contains(':'))
                .ok_or_else(|| format!("{at}.agent: invalid session name"))?;
            Some(session.to_owned())
        };
        let empty = match item.get("empty") {
            None => false,
            Some(Value::Bool(true)) if session.is_none() => true,
            _ => {
                return Err(format!(
                    "{at}.empty: an empty pane is true and has no attachment"
                ));
            }
        };
        let socket = path(item, "source_socket", at)?;
        if socket.is_some() && session.is_none() {
            return Err(format!("{at}.source_socket: socket without an attachment"));
        }
        // Earlier versions had a local Artifacts view and a Tags view; their
        // panes open on the chooser.
        let retired = session.is_none()
            && !empty
            && matches!(
                item.get("view").and_then(Value::as_str),
                Some("artifacts" | "tags")
            );
        let view = if retired {
            None
        } else {
            view(item, session.is_some() || empty, at)?
        };
        // Earlier versions opened every view in a pane; one the status row
        // alone opens now leaves its pane on the chooser.
        let moved = view.as_ref().is_some_and(|view| !view.opens_in_pane());
        let view = view.filter(View::opens_in_pane);
        // Previous schema-v2 readers show this extension as an empty chooser.
        // An occupied leaf written by an older reader takes precedence.
        let connections = empty && item.get("connections_pane") == Some(&Value::Bool(true));
        let view = if connections {
            Some(View::of(ViewKind::Connections))
        } else {
            view
        };
        let empty = (empty || retired || moved) && !connections;
        let remote_profile = if socket.as_deref() == Some(REMOTE_SOURCE) {
            item.get("remote_profile")
                .map(|value| {
                    value
                        .as_str()
                        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic()))
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{at}.remote_profile: invalid profile"))
                })
                .transpose()?
        } else {
            None
        };
        leaves.push(id.clone());
        Ok(Node::Leaf(Leaf {
            id,
            attachment: session.map(|session| Attachment {
                source_socket: if remote_profile.is_some() {
                    None
                } else {
                    socket
                },
                remote_profile,
                session,
            }),
            cwd: path(item, "cwd", at)?,
            empty,
            view,
        }))
    } else {
        let direction = match item.get("direction").and_then(Value::as_str) {
            Some("right") => Direction::Right,
            Some("below") => Direction::Below,
            _ => return Err(format!("{at}.direction: expected right or below")),
        };
        let ratio = match item.get("ratio") {
            None => 0.5,
            Some(value) => value
                .as_f64()
                .ok_or_else(|| format!("{at}.ratio: expected a number"))?,
        };
        if !ratio.is_finite() || !(0.01..=0.99).contains(&ratio) {
            return Err(format!(
                "{at}.ratio: expected a finite split ratio from 0.01 to 0.99"
            ));
        }
        if [
            "cwd",
            "source_socket",
            "view",
            "view_agent",
            "view_section",
            "view_registration_id",
            "view_feed",
        ]
        .iter()
        .any(|key| item.contains_key(*key))
        {
            return Err(format!("{at}: split also contains leaf fields"));
        }
        Ok(Node::Split {
            id,
            direction,
            ratio,
            first: Box::new(node(
                item.get("first").unwrap_or(&Value::Null),
                &format!("{at}.first"),
                depth + 1,
                ids,
                leaves,
            )?),
            second: Box::new(node(
                item.get("second").unwrap_or(&Value::Null),
                &format!("{at}.second"),
                depth + 1,
                ids,
                leaves,
            )?),
        })
    }
}

pub(crate) fn layout(value: &Value) -> Result<Layout> {
    read_layout(value, true)
}

/// Validate shared fields and seed valid defaults before restoring local navigation.
pub(crate) fn shared_layout(value: &Value) -> Result<Layout> {
    read_layout(value, false)
}

fn read_layout(value: &Value, navigation: bool) -> Result<Layout> {
    let root = object(value, "layout")?;
    if root.get("version").and_then(Value::as_u64) != Some(2) {
        return Err("layout.version: unsupported version".into());
    }
    let spaces = root
        .get("workspaces")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty())
        .ok_or("layout.workspaces: expected a nonempty list")?;
    // Agents are shown unless the preference was turned off.
    let show_agents = match root.get("show_agents") {
        None => true,
        Some(Value::Bool(value)) => *value,
        _ => return Err("layout.show_agents: expected a boolean".into()),
    };
    let show_connections = match root.get("show_connections") {
        None => true,
        Some(Value::Bool(value)) => *value,
        _ => return Err("layout.show_connections: expected a boolean".into()),
    };
    let mut ids = HashSet::new();
    let mut workspaces = Vec::new();
    for (i, space) in spaces.iter().enumerate() {
        let at = format!("workspaces[{i}]");
        let item = object(space, &at)?;
        let id = identify(item, &at, &mut ids)?;
        let name = name(item, &at)?;
        let icon = match item.get("icon") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if (1..=2).contains(&s.chars().count()) && printable(s) => {
                Some(s.clone())
            }
            _ => {
                return Err(format!(
                    "{at}.icon: expected a printable icon of one or two characters"
                ));
            }
        };
        let symbol = match item.get("symbol") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if is_symbol(s) => Some(s.clone()),
            _ => {
                return Err(format!(
                    "{at}.symbol: expected an icon name of lowercase letters, digits and hyphens"
                ));
            }
        };
        let profile_id = match item.get("profile_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(id))
                if !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_graphic()) =>
            {
                Some(id.clone())
            }
            _ => {
                return Err(format!(
                    "{at}.profile_id: expected a nonempty ASCII profile identifier"
                ));
            }
        };
        let raw_tabs = item
            .get("tabs")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{at}.tabs: expected a list"))?;
        let mut tabs = Vec::new();
        for (j, tab) in raw_tabs.iter().enumerate() {
            let at = format!("{at}.tabs[{j}]");
            let tab = object(tab, &at)?;
            let id = identify(tab, &at, &mut ids)?;
            let name = self::name(tab, &at)?;
            let mut leaves = Vec::new();
            let tree = node(
                tab.get("tree").unwrap_or(&Value::Null),
                &format!("{at}.tree"),
                0,
                &mut ids,
                &mut leaves,
            )?;
            let focus = if navigation {
                string(tab, "focus", &at)?
            } else {
                leaves[0].clone()
            };
            if !leaves.contains(&focus) {
                return Err(format!("{at}.focus: expected an existing leaf identity"));
            }
            let pinned = tab.get("pinned").is_some_and(pins);
            tabs.push(Tab {
                id,
                name,
                tree,
                focus,
                expanded: false,
                pinned,
            });
        }
        // Pinned tabs come first, whatever order two merged edits left.
        tabs.sort_by_key(|tab| !tab.pinned);
        let selected = if navigation {
            string(item, "selected", &at)?
        } else {
            tabs.first().map(|tab| tab.id.clone()).unwrap_or_default()
        };
        if !(tabs.is_empty() && selected.is_empty() || tabs.iter().any(|t| t.id == selected)) {
            return Err(format!(
                "{at}.selected: expected an existing tab identity (or empty for an empty workspace)"
            ));
        }
        let space = Workspace {
            id,
            name,
            icon,
            symbol,
            profile_id,
            tabs,
            selected,
        };
        if space.connections_panes().nth(1).is_some() {
            return Err(format!(
                "{at}: a workspace may have only one Connections pane"
            ));
        }
        workspaces.push(space);
    }
    let selected = if navigation {
        string(root, "selected", "layout")?
    } else {
        workspaces[0].id.clone()
    };
    if !workspaces.iter().any(|w| w.id == selected) {
        return Err("layout.selected: expected an existing workspace identity".into());
    }
    let focus = if navigation {
        root.get("focus")
            .and_then(Value::as_bool)
            .ok_or("layout.focus: expected a boolean")?
    } else {
        false
    };
    let mut model = Layout {
        workspaces,
        selected,
        show_agents,
        show_connections,
    };
    // The legacy flag seeds only the selected tab, never every tab in the window.
    model.set_focus_mode(focus);
    Ok(model)
}

/// Whether a tab's stored `pinned` pins it. Read leniently: a library 0.4.2
/// kept may carry its own `pinned` of another form, which must not stop the
/// library loading. `true` pins, and so does `1`, which the layout merge
/// counts as the same value.
pub(crate) fn pins(value: &Value) -> bool {
    match value {
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64() == Some(1.0),
        _ => false,
    }
}

/// A native icon name: 1 to 40 lowercase ASCII letters, digits and hyphens.
fn is_symbol(value: &str) -> bool {
    (1..=40).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
