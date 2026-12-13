//! Detached workspace choices for the native chooser.

use crate::library::WindowLayout;
use agent_interface_model::{Layout, RenameOutcome};
use agent_interface_store::Document;

pub(super) fn create(window: &WindowLayout, name: &str) -> Option<(Document, Layout)> {
    let (base, mut proposed) = window.save_snapshot();
    proposed.add_workspace(String::new());
    // Use the same printable-name normalization as native renaming.
    let edit = proposed.edit_workspace_name()?;
    (edit.apply(&mut proposed, name) == RenameOutcome::Applied).then_some((base, proposed))
}

/// Provider labels may normalize to empty under native workspace name rules.
pub(super) fn create_profile(window: &WindowLayout, label: &str) -> Option<(Document, Layout)> {
    create(window, label).or_else(|| create(window, "Profile workspace"))
}

/// First run's library holds only the untouched empty starting workspace:
/// give that one to the first profile instead of leaving it beside a new one.
/// Never overwrite a workspace the user has renamed.
pub(super) fn claim_first(window: &WindowLayout, label: &str) -> Option<(Document, Layout)> {
    let (base, mut proposed) = window.save_snapshot();
    let [only] = proposed.workspaces.as_slice() else {
        return None;
    };
    if only.name != "Workspace 1"
        || only.icon.is_some()
        || only.symbol.is_some()
        || !only.tabs.is_empty()
        || only.profile_id.is_some()
        || proposed.selected != only.id
    {
        return None;
    }
    let edit = proposed.edit_workspace_name()?;
    (edit.apply(&mut proposed, label) == RenameOutcome::Applied).then_some((base, proposed))
}

pub(super) fn delete(window: &WindowLayout, expected: &str) -> Option<(Document, Layout)> {
    let (base, mut proposed) = window.save_snapshot();
    (proposed.selected == expected && proposed.delete_workspace()).then_some((base, proposed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn window() -> WindowLayout {
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#;
        WindowLayout::new(Document::parse(raw.into(), Path::new("layouts.db")).unwrap())
    }

    #[test]
    fn deletion_rejects_tabs_last_workspace_and_stale_selection() {
        let mut window = window();
        let first = window.model().selected.clone();
        assert!(delete(&window, &first).is_none());
        window.model_mut().add_workspace("Other".into());
        let other = window.model().selected.clone();
        assert!(delete(&window, &first).is_none());
        let (_, deleted) = delete(&window, &other).unwrap();
        assert_eq!(window.model().workspaces.len(), 2);
        assert_eq!(deleted.workspaces.len(), 1);
        assert_eq!(deleted.selected, first);
        assert!(!deleted.focus_mode());
        window.model_mut().add_tab(None, "/tmp".into(), true);
        assert!(delete(&window, &other).is_none());
    }

    #[test]
    fn claim_first_claims_only_untouched_default_workspace() {
        let default_raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace 1","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#;
        let untouched = WindowLayout::new(
            Document::parse(default_raw.into(), Path::new("layouts.db")).unwrap(),
        );
        let (_, claimed) = claim_first(&untouched, "Personal").expect("claims default Workspace 1");
        assert_eq!(claimed.workspaces[0].name, "Personal");

        // A user-renamed or icon/symbol-customized empty workspace must never
        // be overwritten by claim_first.
        let customized = window();
        assert!(claim_first(&customized, "Personal").is_none());

        let with_icon_raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace 1","icon":"★","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#;
        let with_icon = WindowLayout::new(
            Document::parse(with_icon_raw.into(), Path::new("layouts.db")).unwrap(),
        );
        assert!(claim_first(&with_icon, "Personal").is_none());

        let with_symbol_raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace 1","symbol":"folder","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#;
        let with_symbol = WindowLayout::new(
            Document::parse(with_symbol_raw.into(), Path::new("layouts.db")).unwrap(),
        );
        assert!(claim_first(&with_symbol, "Personal").is_none());
    }
}
