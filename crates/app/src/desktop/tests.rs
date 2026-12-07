//! Unit tests for the desktop browser and layout workflows.

use super::{launch::application_bindings, pane_open::setup_agent_layout, render::navigate_key, *};
use crate::library::Update;
use agent_interface_core::Direction;
use agent_interface_store::{Document, Error, Store};
use gpui::KeyBinding;

#[test]
fn an_opening_opens_only_where_it_was_chosen_and_is_dropped_once_owed_nowhere() {
    use workspace_profiles::Owner;
    let (_first_dir, first) = crate::roster::content::tests::provider_joined("a");
    let (_second_dir, second) = crate::roster::content::tests::provider_joined("b");
    let owed = |workspace: &str, owner: Owner| Owed {
        workspace: workspace.into(),
        owner,
        opening: views::Opening::Section(views::Section::Plans),
    };
    let bound = owed("space", Owner::Bound(first.connection_key()));
    assert!(bound.fits("space", Some(&Owner::Bound(first.connection_key())), true));
    // Another workspace, another profile, a profile gone, or a pane
    // that no longer shows the workspace pane: never there.
    assert!(!bound.fits("other", Some(&Owner::Bound(first.connection_key())), true));
    assert!(!bound.fits("space", Some(&Owner::Bound(second.connection_key())), true));
    assert!(!bound.fits("space", Some(&Owner::Standalone), true));
    assert!(!bound.fits("space", None, true));
    assert!(!bound.fits("space", Some(&Owner::Bound(first.connection_key())), false));
    assert!(owed("space", Owner::Standalone).fits("space", Some(&Owner::Standalone), true));
    // The pane whose save is out keeps its opening; of the others, only
    // those whose pane still fits them.
    let mut openings = HashMap::from([
        ("saving".to_owned(), owed("space", Owner::Standalone)),
        ("shown".to_owned(), owed("space", Owner::Standalone)),
        ("closed".to_owned(), owed("space", Owner::Standalone)),
        ("moved".to_owned(), owed("space", Owner::Standalone)),
    ]);
    let panes = [("shown", "space"), ("moved", "other")];
    keep_owed(&mut openings, Some("saving"), |pane, owed| {
        panes
            .iter()
            .any(|(id, space)| *id == pane && owed.fits(space, Some(&Owner::Standalone), true))
    });
    let mut kept: Vec<&str> = openings.keys().map(String::as_str).collect();
    kept.sort_unstable();
    assert_eq!(kept, ["saving", "shown"]);
    // With no save out, the pane that was saving keeps it only if it fits.
    keep_owed(&mut openings, None, |pane, _| pane == "shown");
    assert_eq!(openings.keys().collect::<Vec<_>>(), ["shown"]);
}

#[test]
fn a_runs_label_becomes_a_name_the_library_keeps() {
    assert_eq!(tab_name("Research\u{a0}sizing\tnow"), "Research sizing now");
    assert_eq!(tab_name("gpt-example"), "gpt-example");
    assert_eq!(tab_name("\u{200b} \n"), "Run");
}

#[test]
fn saved_reader_survives_tab_navigation_but_not_detach() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::open_or_create(directory.path()).unwrap();
    let mut model = store.load().unwrap().model().clone();
    model.add_tab(None, "/work".into(), true);
    let tab = model.tab().unwrap().id.clone();
    let id = model.pane().unwrap().id.clone();
    let view = View::of(agent_interface_core::ViewKind::Reports);
    assert!(model.show_view(&tab, &id, view.clone()));
    model.add_tab(None, "/work".into(), true);
    assert_ne!(model.tab().unwrap().id, tab);
    assert!(saved_view(&model, &id, &view));
    model.choose_tab(&tab);
    assert!(model.detach_pane());
    assert!(!saved_view(&model, &id, &view));
}

#[test]
fn a_watched_swarm_keeps_past_members_and_starts_over_on_another_server() {
    let mut watched = HashMap::new();
    let key = || ("space".to_owned(), "fix".to_owned());
    watch_swarm(&mut watched, key(), "/one", "lead", &["coder".into()]);
    watch_swarm(&mut watched, key(), "/one", "lead", &["helper".into()]);
    let (source, sessions) = &watched[&key()];
    assert_eq!(source, "/one");
    assert_eq!(sessions.len(), 3);
    watch_swarm(&mut watched, key(), "/two", "lead", &[]);
    let (source, sessions) = &watched[&key()];
    assert_eq!(source, "/two");
    assert_eq!(sessions.len(), 1);
}

#[test]
fn close_tab_does_not_remove_the_refresh_fallback() {
    let path = std::path::Path::new("layouts.db");
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
    let document = Document::parse(raw.into(), path).unwrap();
    let mut model = document.model().clone();
    model.add_tab(Some("Closing".into()), "/tmp".into(), true);
    let mut peer = model.clone();
    peer.add_tab(Some("Survivor".into()), "/tmp".into(), true);
    let survivor = peer.tab().unwrap().id.clone();
    peer.choose_tab(&model.tab().unwrap().id);
    let document = document.with_model(&peer, path).unwrap();
    let mut layout = WindowLayout::new(document.clone());
    let workspace = layout.model().selected.clone();
    let tab = layout.model().tab().unwrap().id.clone();
    assert!(close_tab_proposal(&layout, &workspace, &tab).is_some());

    peer.close_tab();
    let refreshed = layout
        .refresh(document.with_model(&peer, path).unwrap(), path)
        .unwrap();
    assert!(!refreshed.conflict);
    assert!(refreshed.active_tree_changed);
    assert_eq!(layout.model().tab().unwrap().id, survivor);
    assert!(close_tab_proposal(&layout, &workspace, &tab).is_none());
    assert_eq!(layout.model().workspace().unwrap().tabs.len(), 1);
}

#[test]
fn a_pinned_tab_keeps_its_last_pane_and_stays_open() {
    let path = std::path::Path::new("layouts.db");
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
    let document = Document::parse(raw.into(), path).unwrap();
    let mut model = document.model().clone();
    model.add_tab(None, "/tmp".into(), true);
    let tab = model.tab().unwrap().id.clone();
    assert!(model.set_tab_pinned(&tab, true));
    let pane = model.pane().unwrap().clone();
    let layout = WindowLayout::new(document.with_model(&model, path).unwrap());
    let workspace = model.selected.clone();
    assert!(close_pane_proposal(&layout, &workspace, &tab, &pane).is_none());
    assert!(close_tab_proposal(&layout, &workspace, &tab).is_none());
}

#[test]
fn leaving_a_view_detaches_only_the_pane_as_shown() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    let first = model.pane().unwrap().id.clone();
    model.split(Direction::Right, "/work".into(), true);
    let tab = model.tab().unwrap().id.clone();
    let viewing = model.pane().unwrap().id.clone();
    let reports = View::of(agent_interface_core::ViewKind::Reports);
    assert!(model.show_view(&tab, &viewing, reports.clone()));
    assert!(model.choose_pane(&first));
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let layout = WindowLayout::new(store.load().unwrap());
    let workspace = model.selected.clone();
    let profile = model.workspace().unwrap().profile_id.clone();
    let shown = layout
        .model()
        .tab()
        .unwrap()
        .tree
        .leaves()
        .into_iter()
        .find(|pane| pane.id == viewing)
        .unwrap()
        .clone();
    // Another workspace, or another profile, refuses the edit.
    assert!(leave_view_proposal(&layout, "elsewhere", &profile, &shown, &reports).is_none());
    assert!(
        leave_view_proposal(&layout, &workspace, &Some("other".into()), &shown, &reports).is_none()
    );
    // A pane changed since it was drawn refuses it too.
    let mut replaced = shown.clone();
    replaced.view = None;
    assert!(leave_view_proposal(&layout, &workspace, &profile, &replaced, &reports).is_none());
    // A view that is no longer the one shown cannot leave.
    let skills = View::of(agent_interface_core::ViewKind::Skills);
    assert!(leave_view_proposal(&layout, &workspace, &profile, &shown, &skills).is_none());
    let (_, proposed) =
        leave_view_proposal(&layout, &workspace, &profile, &shown, &reports).unwrap();
    let left = proposed
        .tab()
        .unwrap()
        .tree
        .leaves()
        .into_iter()
        .find(|pane| pane.id == viewing)
        .unwrap()
        .clone();
    assert!(left.empty && left.view.is_none());
    assert_eq!(proposed.tab().unwrap().tree.leaves().len(), 2);
}

#[test]
fn close_pane_preserves_siblings_and_rejects_a_refreshed_target() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    let first = model.pane().unwrap().clone();
    model.split(Direction::Right, "/work".into(), true);
    let closing = model.pane().unwrap().clone();
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let mut layout = WindowLayout::new(store.load().unwrap());
    let workspace = model.selected.clone();
    let tab = model.tab().unwrap().id.clone();
    let (mut base, proposed) = close_pane_proposal(&layout, &workspace, &tab, &closing).unwrap();
    assert_eq!(layout.model().tab().unwrap().tree.leaves().len(), 2);
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert_eq!(layout.model().tab().unwrap().id, tab);
    assert_eq!(layout.model().pane(), Some(&first));
    assert_eq!(store.load().unwrap().model().pane(), Some(&first));
    assert!(close_pane_proposal(&layout, &workspace, &tab, &closing).is_none());
    let (_, proposed) = close_pane_proposal(&layout, &workspace, &tab, &first).unwrap();
    assert!(
        proposed.tab().is_none(),
        "closing the final pane closes its tab"
    );
}

#[test]
fn detach_saves_ordinary_terminals_and_views_as_the_same_empty_pane() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    model.open_terminal();
    let pane = model.pane().unwrap().clone();
    let tab = model.tab().unwrap().id.clone();
    for view in [None, Some(View::of(agent_interface_core::ViewKind::Skills))] {
        if let Some(view) = view {
            assert!(model.detach_pane());
            assert!(model.show_view(&tab, &pane.id, view));
        }
        let mut base = store.load().unwrap();
        assert!(!store.save(&mut base, &model).unwrap().conflict);
        let mut layout = WindowLayout::new(store.load().unwrap());
        let target = Target {
            connection: None,
            leaf: layout.model().pane().unwrap().clone(),
            directory: None,
            source: Err("No source socket".into()),
        };
        let (mut base, mut proposed) = layout.save_snapshot();
        assert!(target.detach_from(&mut proposed));
        assert_eq!(layout.model().pane(), Some(&target.leaf));
        let result = store.save(&mut base, &proposed).unwrap();
        assert!(!result.conflict);
        layout.saved(base, &result);
        let saved = store.load().unwrap();
        let empty = saved.model().pane().unwrap();
        assert!(empty.empty && empty.view.is_none() && empty.attachment.is_none());
        assert_eq!(empty.id, pane.id);
        assert_eq!(empty.cwd, pane.cwd);
        assert_eq!(layout.model().pane(), Some(empty));
        assert_eq!(layout.model().tab().unwrap().id, tab);
        assert!(!target.detach_from(layout.model_mut()));
        assert!(layout.model_mut().show_view(
            &tab,
            &pane.id,
            View::of(agent_interface_core::ViewKind::Reports)
        ));
        assert!(!target.detach_from(layout.model_mut()));
    }
}

#[test]
fn edited_close_shortcuts_replace_native_bindings_and_round_trip() {
    use shortcuts::{Bindings, Chord, Command};
    let key = |text| gpui::Keystroke::parse(shortcuts::platform_key(text)).unwrap();
    let mut bindings = Bindings::default();
    assert_eq!(
        bindings.command_for(&key("cmd-w")),
        Some(Command::ClosePane)
    );
    assert_eq!(
        bindings.command_for(&key("cmd-shift-w")),
        Some(Command::CloseTab)
    );
    assert_eq!(
        bindings.command_for(&key("cmd-shift-x")),
        Some(Command::Detach)
    );
    bindings
        .assign(Command::ClosePane, Chord::parse("ctrl-alt-w").unwrap())
        .unwrap();
    bindings
        .assign(
            Command::NewTab,
            Chord::parse(shortcuts::platform_key("cmd-w")).unwrap(),
        )
        .unwrap();
    let changes = bindings.changed();
    let restored = Bindings::from_entries(changes.iter().map(|(id, chord)| (*id, chord.as_str())));
    assert_eq!(restored, bindings);
    assert_eq!(restored.command_for(&key("cmd-w")), Some(Command::NewTab));
    let native = application_bindings(&restored);
    assert!(
        native
            .iter()
            .all(|binding| binding.match_keystrokes(&[key("cmd-w")]).is_none())
    );
    assert!(
        native
            .iter()
            .any(|binding| binding.match_keystrokes(&[key("ctrl-alt-w")]) == Some(false))
    );

    // New defaults must not take keys away from previously saved commands.
    let upgraded = Bindings::from_entries([
        ("jump", shortcuts::platform_key("cmd-shift-x")),
        ("new-tab", shortcuts::platform_key("cmd-shift-w")),
    ]);
    assert_eq!(
        upgraded.command_for(&key("cmd-shift-x")),
        Some(Command::Jump)
    );
    assert_eq!(
        upgraded.command_for(&key("cmd-shift-w")),
        Some(Command::NewTab)
    );
    assert_eq!(upgraded.chord(Command::Detach), None);
    assert_eq!(upgraded.chord(Command::CloseTab), None);
    let native = application_bindings(&upgraded);
    assert!(native.iter().all(|binding| {
        binding.match_keystrokes(&[key("cmd-shift-x")]).is_none()
            && binding.match_keystrokes(&[key("cmd-shift-w")]).is_none()
    }));
    let changes = upgraded.changed();
    assert_eq!(
        Bindings::from_entries(changes.iter().map(|(id, chord)| (*id, chord.as_str()))),
        upgraded
    );
}

#[test]
fn detaching_and_closing_a_tab_apply_only_after_saving() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open_or_create(directory.path()).unwrap());
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = store.load().unwrap();
    let mut model = base.model().clone();
    model.add_tab(None, "/work".into(), true);
    model.attach(Some(Attachment {
        remote_profile: None,
        session: "worker".into(),
        source_socket: Some("/fixture/source".into()),
    }));
    assert!(!store.save(&mut base, &model).unwrap().conflict);
    let mut layout = WindowLayout::new(store.load().unwrap());
    let target = Target {
        connection: None,
        leaf: layout.model().pane().unwrap().clone(),
        directory: Some(directory.path().into()),
        source: Ok("/fixture/source".into()),
    };
    let (mut base, mut proposed) = layout.save_snapshot();
    assert!(target.detach_from(&mut proposed));
    assert!(layout.model().pane().unwrap().attachment.is_some());
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert!(layout.model().pane().unwrap().empty);
    assert!(store.load().unwrap().model().pane().unwrap().empty);
    let (mut base, mut proposed) = layout.save_snapshot();
    assert!(proposed.close_tab());
    assert!(layout.model().tab().is_some());
    let result = store.save(&mut base, &proposed).unwrap();
    layout.saved(base, &result);
    assert!(layout.model().tab().is_none());
    assert_eq!(layout.model().workspaces.len(), 1);
    assert!(store.load().unwrap().model().tab().is_none());
}

#[test]
fn attachment_guards_empty_displayed_panes_and_keeps_the_original_destination() {
    let mut model = Layout::initial("/tmp".into());
    model.split(Direction::Right, "/tmp".into(), true);
    let pane = model.pane().unwrap().id.clone();
    let edit = AttachmentEdit::capture(&model).unwrap();
    let attachment = Attachment {
        remote_profile: None,
        session: "existing worker".into(),
        source_socket: Some("/fixture/source".into()),
    };
    model.next_pane(1);
    assert!(edit.apply(&mut model, attachment.clone()));
    assert_eq!(model.pane().unwrap().id, pane);
    assert_eq!(model.pane().unwrap().cwd.as_deref(), Some("/tmp"));
    assert!(!model.pane().unwrap().empty);

    model.split(Direction::Right, "/tmp".into(), true);
    let empty = AttachmentEdit::capture(&model).unwrap();
    model.open_terminal();
    let before = model.clone();
    assert!(!empty.apply(&mut model, attachment.clone()));
    assert_eq!(
        model, before,
        "peer-filled ordinary shell must not be overwritten"
    );

    model.split(Direction::Right, "/tmp".into(), true);
    let hidden = AttachmentEdit::capture(&model).unwrap();
    model.next_pane(1);
    model.set_focus_mode(true);
    assert!(!hidden.apply(&mut model, attachment.clone()));
    model.set_focus_mode(false);
    assert!(hidden.apply(&mut model, attachment.clone()));

    let menu = AttachmentEdit::capture(&model).unwrap();
    model.split(Direction::Below, "/tmp".into(), true);
    assert!(
        menu.apply(&mut model, attachment),
        "safe refreshed changes to another pane remain valid"
    );
}

#[test]
fn ordinary_shell_proposals_keep_the_empty_pane_until_saved_and_reject_stale_targets() {
    let path = std::path::Path::new("layouts.db");
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"Tab","tree":{"id":"000000000003","agent":null,"empty":true,"cwd":"/tmp"},"focus":"000000000003"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
    let mut window = WindowLayout::new(Document::parse(raw.into(), path).unwrap());
    let destination = AttachmentEdit::capture(window.model()).unwrap();
    let before = window.model().pane().unwrap().clone();
    let (_, proposed) = destination.propose_shell(&mut window).unwrap();
    assert_eq!(window.model().pane(), Some(&before));
    let ordinary = proposed.pane().unwrap();
    assert!(!ordinary.empty);
    assert!(ordinary.attachment.is_none());
    assert_eq!(ordinary.id, before.id);
    assert_eq!(ordinary.cwd, before.cwd);
    window.model_mut().open_terminal();
    assert!(destination.propose_shell(&mut window).is_none());
    let ordinary = AttachmentEdit::capture(window.model()).unwrap();
    assert!(ordinary.propose_shell(&mut window).is_some());
    window.model_mut().attach(Some(Attachment {
        remote_profile: None,
        session: "external".into(),
        source_socket: Some("/fixture/source".into()),
    }));
    assert!(ordinary.propose_shell(&mut window).is_none());
    let external = AttachmentEdit::capture(window.model()).unwrap();
    assert!(external.propose_shell(&mut window).is_none());
    window.model_mut().add_tab(None, "/tmp".into(), true);
    assert!(destination.propose_shell(&mut window).is_none());
}

#[test]
fn an_attachment_proposal_is_displayed_only_after_a_successful_save() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("layouts.db");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        .unwrap();
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"Tab","tree":{"id":"000000000003","direction":"right","first":{"id":"000000000004","agent":null,"empty":true,"cwd":"/tmp","extension":"keep"},"second":{"id":"000000000005","agent":null,"cwd":"/tmp"}},"focus":"000000000004"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
    connection
        .execute("INSERT INTO terminal_layout VALUES (1, ?1)", [raw])
        .unwrap();
    let mut store = Store::open_existing_writable(directory.path()).unwrap();
    let mut window = WindowLayout::new(store.load().unwrap());
    let destination = AttachmentEdit::capture(window.model()).unwrap();
    window.model_mut().next_pane(1);
    assert_ne!(window.model().pane().unwrap().id, destination.pane);
    let (mut base, proposed) = destination
        .propose(
            &mut window,
            Attachment {
                remote_profile: None,
                session: "worker".into(),
                source_socket: Some("/fixture/source".into()),
            },
        )
        .unwrap();
    assert_eq!(window.model().pane().unwrap().id, destination.pane);
    assert!(
        window.model().pane().unwrap().empty,
        "pre-commit display retains the existing model"
    );
    // An invalid peer document makes saving fail without exposing the proposal.
    connection
        .execute("UPDATE terminal_layout SET value = '{}'", [])
        .unwrap();
    assert!(store.save(&mut base, &proposed).is_err());
    assert!(window.model().pane().unwrap().empty);
    connection
        .execute("UPDATE terminal_layout SET value = ?1", [raw])
        .unwrap();
    let result = store.save(&mut base, &proposed).unwrap();
    assert!(window.model().pane().unwrap().empty);
    assert!(window.saved(base, &result));
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "worker"
    );
    let saved = store.load().unwrap();
    assert!(saved.raw_json().contains("\"extension\":\"keep\""));
    assert!(!saved.raw_json().contains("\"empty\""));

    // Returning to the captured shell preserves the attachment until commit,
    // even after focus moves, and never redirects to a different pane.
    let menu = TabMenu {
        origin: None,
        ticket: Rc::new(()),
        creation: None,
        workspace: window.model().selected.clone(),
        tab: window.model().tab().unwrap().clone(),
        shell: window.model().attachment_target(),
    };
    let attached = window.model().pane().unwrap().clone();
    window.model_mut().next_pane(1);
    let (mut shell_base, shell_model) = menu.shell_proposal(&mut window).unwrap();
    assert_eq!(window.model().pane().unwrap(), &attached);
    assert_eq!(shell_model.pane().unwrap().attachment, None);
    assert_eq!(shell_model.pane().unwrap().id, attached.id);
    assert_eq!(shell_model.pane().unwrap().cwd, attached.cwd);
    let shell_result = store.save(&mut shell_base, &shell_model).unwrap();
    assert_eq!(window.model().pane().unwrap(), &attached);
    assert!(window.saved(shell_base, &shell_result));
    assert_eq!(window.model().pane().unwrap().attachment, None);
    assert!(menu.shell_proposal(&mut window).is_none());
    assert!(
        store
            .load()
            .unwrap()
            .raw_json()
            .contains("\"extension\":\"keep\"")
    );
    let (mut base, mut restored) = window.save_snapshot();
    restored.attach(attached.attachment);
    let result = store.save(&mut base, &restored).unwrap();
    window.saved(base, &result);

    // A later conflict adopts the peer attachment, never the rejected choice.
    let destination = AttachmentEdit::capture(window.model()).unwrap();
    let (mut base, mut proposed) = window.save_snapshot();
    destination.apply(
        &mut proposed,
        Attachment {
            remote_profile: None,
            session: "local".into(),
            source_socket: Some("/fixture/source".into()),
        },
    );
    let mut peer = store.load().unwrap();
    let mut peer_model = peer.model().clone();
    peer_model.attach(Some(Attachment {
        remote_profile: None,
        session: "peer".into(),
        source_socket: Some("/fixture/source".into()),
    }));
    assert!(!store.save(&mut peer, &peer_model).unwrap().conflict);
    let result = store.save(&mut base, &proposed).unwrap();
    assert!(result.conflict);
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "worker"
    );
    assert!(window.saved(base, &result));
    assert_eq!(
        window
            .model()
            .pane()
            .unwrap()
            .attachment
            .as_ref()
            .unwrap()
            .session,
        "peer"
    );
}

#[test]
fn tab_options_reject_changed_targets_and_moves_keep_the_terminal_tree() {
    let mut model = agent_interface_core::Layout::initial("/tmp".into());
    model.split(Direction::Right, "/tmp".into(), true);
    let tab = model.tab().unwrap().clone();
    let source = model.selected.clone();
    let menu = TabMenu {
        origin: None,
        ticket: Rc::new(()),
        creation: None,
        workspace: source.clone(),
        tab: tab.clone(),
        shell: None,
    };
    assert!(menu.current(&model));
    model.rename_tab("Peer rename");
    assert!(!menu.current(&model));
    model.rename_tab(&tab.name);
    model.add_tab(Some("Other".into()), "/tmp".into(), true);
    assert!(!menu.current(&model));
    model.choose_tab(&tab.id);
    model.workspaces[0].tabs.swap(0, 1);
    assert!(menu.current(&model));
    assert_eq!(model.workspace().unwrap().tabs[1], tab);
    model.add_workspace("Destination".into());
    let destination = model.selected.clone();
    model.choose_workspace(&source);
    assert!(model.transfer_tab(&destination));
    assert_eq!(model.tab(), Some(&tab));
    assert!(!menu.current(&model));
}

#[test]
fn the_first_setup_agent_opens_in_a_workspace_bound_to_its_profile() {
    let window = |raw: &str| {
        WindowLayout::new(Document::parse(raw.into(), std::path::Path::new("layouts.db")).unwrap())
    };
    // An untouched window's workspace takes the binding.
    let fresh = window(
        r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":true}"#,
    );
    let (_, opened) = setup_agent_layout(&fresh, "guide", "default-id", "Default", true).unwrap();
    assert_eq!(opened.workspaces.len(), 1);
    let space = &opened.workspaces[0];
    assert_eq!(space.profile_id.as_deref(), Some("default-id"));
    let attachment = opened.pane().unwrap().attachment.clone().unwrap();
    assert_eq!(attachment.session, "guide");
    assert_eq!(attachment.source_socket, None);
    // Outside first run, such as from Settings, it gets a workspace of its own.
    let (_, own) = setup_agent_layout(&fresh, "guide", "default-id", "Default", false).unwrap();
    assert_eq!(own.workspaces.len(), 2);
    assert_eq!(own.workspaces[0].profile_id, None);
    // A repeat with that workspace saved adds nothing.
    let with = |model: &Layout| {
        let path = std::path::Path::new("layouts.db");
        WindowLayout::new(fresh.save_snapshot().0.with_model(model, path).unwrap())
    };
    let saved = with(&opened);
    assert!(setup_agent_layout(&saved, "guide", "default-id", "Default", true).is_none());
    // Another agent joins the same workspace.
    let (_, second) = setup_agent_layout(&saved, "second", "default-id", "Default", true).unwrap();
    assert_eq!(second.workspaces.len(), 1);
    assert_eq!(second.workspaces[0].tabs.len(), 2);
    // Work in an unbound workspace stays put, unbound.
    let mut busy = opened.clone();
    busy.workspaces[0].profile_id = None;
    let busy = with(&busy);
    let (_, separate) = setup_agent_layout(&busy, "guide", "default-id", "Default", true).unwrap();
    assert_eq!(separate.workspaces.len(), 2);
    assert_eq!(separate.workspaces[0].profile_id, None);
    assert_eq!(
        separate.workspace().unwrap().profile_id.as_deref(),
        Some("default-id")
    );
}

#[test]
fn settings_binding_matches_the_platform_event() {
    // Linux XKB reports an unshifted comma with Control unchanged. Avoid
    // Shift-comma: punctuation loses its Shift flag and arrives as `<`.
    let event = gpui::Keystroke {
        key: ",".into(),
        key_char: None,
        modifiers: gpui::Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..Default::default()
        },
    };
    let binding = KeyBinding::new(shortcuts::platform_key("cmd-,"), OpenSettings, None);
    assert_eq!(binding.match_keystrokes(&[event]), Some(false));
}

#[test]
fn native_navigation_cycles_saved_selections_without_editing_the_tree() {
    let mut model = agent_interface_core::Layout::initial("/tmp".into());
    let first = model.pane().unwrap().id.clone();
    model.split(Direction::Right, "/tmp".into(), true);
    let second = model.pane().unwrap().id.clone();
    let tree = model.tab().unwrap().tree.clone();
    let key = |value| gpui::Keystroke::parse(value).unwrap();
    assert!(navigate_key(
        &mut model,
        &key(shortcuts::platform_key("cmd-]"))
    ));
    assert_eq!(model.pane().unwrap().id, first);
    assert!(navigate_key(
        &mut model,
        &key(shortcuts::platform_key("cmd-["))
    ));
    assert_eq!(model.pane().unwrap().id, second);
    navigate_key(&mut model, &key(shortcuts::platform_key("cmd-shift-enter")));
    assert!(model.focus_mode());
    assert_eq!(model.tab().unwrap().tree, tree);
    let tab = model.tab().unwrap().id.clone();
    model.add_tab(None, "/tmp".into(), true);
    navigate_key(&mut model, &key(shortcuts::platform_key("cmd-shift-]")));
    assert_eq!(model.tab().unwrap().id, tab);
    let workspace = model.selected.clone();
    model.add_workspace("Other".into());
    navigate_key(&mut model, &key(shortcuts::platform_key("cmd-alt-right")));
    assert_eq!(model.selected, workspace);
    let tab_number = if cfg!(target_os = "macos") {
        "cmd-2"
    } else {
        "alt-2"
    };
    assert!(navigate_key(&mut model, &key(tab_number)));
    assert_eq!(
        model.tab().unwrap().id,
        model.workspace().unwrap().tabs[1].id
    );
    let space_number = if cfg!(target_os = "macos") {
        "cmd-alt-2"
    } else {
        "ctrl-alt-2"
    };
    assert!(navigate_key(&mut model, &key(space_number)));
    assert_eq!(model.selected, model.workspaces[1].id);
    let before = model.clone();
    let missing = if cfg!(target_os = "macos") {
        "cmd-9"
    } else {
        "alt-9"
    };
    assert!(navigate_key(&mut model, &key(missing)));
    assert!(!navigate_key(&mut model, &key("ctrl-]")));
    assert!(!navigate_key(&mut model, &key("cmd-alt-]")));
    assert!(!navigate_key(&mut model, &key("cmd-ctrl-1")));
    assert_eq!(model, before);
}

#[test]
fn agent_state_lookup_omits_offline_and_unavailable_states() {
    let (_directory, connection) = crate::roster::content::tests::provider_joined("a");
    let mut model = Layout::initial("/".into());
    model.workspaces[0].profile_id = Some(connection.identity().profile_id.clone());
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
    let path = std::path::Path::new("layouts.db");
    let base = Document::parse(raw.into(), path).unwrap();
    let mut browser = Browser {
        layout: Some(WindowLayout::new(base.with_model(&model, path).unwrap())),
        ..Browser::default()
    };
    browser
        .workspace_profiles
        .bind(&model.workspaces[0], connection.clone());
    let mut snapshot = agent_interface_roster::Snapshot::default();
    snapshot.update(br#"{"items":[{"name":"worker","state":"busy"},{"name":"idle","state":""},{"name":"gone","state":"offline"}]}"#);
    let roster = agent_status::LiveAgents::default();
    roster.update(snapshot.clone());
    browser.workspace_rosters.insert(
        model.workspaces[0].id.clone(),
        (connection.connection_key(), roster.clone()),
    );
    let states = browser.agent_states().unwrap();
    assert_eq!(states.len(), 2);
    assert_eq!(states["worker"], components::AgentState::Working);
    assert_eq!(
        states["idle"],
        components::AgentState::from_runtime("unknown")
    );
    snapshot.update(b"invalid");
    snapshot.observed_at = std::time::Instant::now().checked_sub(agent_status::TOLERANCE);
    roster.update(snapshot);
    assert!(browser.agent_states().is_none());
}

#[test]
fn refresh_keeps_local_navigation_and_read_errors_keep_the_last_good_layout() {
    let path = std::path::Path::new("layouts.db");
    let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[{"id":"000000000002","name":"First","tree":{"id":"000000000003","agent":null},"focus":"000000000003"}],"selected":"000000000002"}],"selected":"000000000001","focus":false}"#;
    let base = Document::parse(raw.into(), path).unwrap();
    let mut saved = base.model().clone();
    saved.add_tab(Some("Second".into()), "/tmp".into(), true);
    let second = saved.tab().unwrap().id.clone();
    saved.choose_tab("000000000002");
    let mut browser = Browser::default();
    let mut other = Browser::default();
    for window in [&mut browser, &mut other] {
        window.apply(Update {
            document: Some(base.with_model(&saved, path).unwrap()),
            error: None,
        });
    }
    browser
        .layout
        .as_mut()
        .unwrap()
        .model_mut()
        .choose_tab(&second);
    saved.rename_workspace("Updated workspace");
    browser.apply(Update {
        document: Some(base.with_model(&saved, path).unwrap()),
        error: None,
    });
    let model = browser.layout.as_ref().unwrap().model();
    assert_eq!(model.workspace().unwrap().name, "Updated workspace");
    assert_eq!(model.tab().unwrap().id, second);
    assert_eq!(
        other.layout.as_ref().unwrap().model().tab().unwrap().id,
        "000000000002"
    );

    let before = model.clone();
    browser.apply(Update {
        document: None,
        error: Some(Error {
            path: path.into(),
            detail: "fixture read failure".into(),
        }),
    });
    assert_eq!(browser.layout.as_ref().unwrap().model(), &before);
    assert!(
        browser
            .error
            .as_ref()
            .unwrap()
            .contains("fixture read failure")
    );
    browser.apply(Update {
        document: Some(base.with_model(&saved, path).unwrap()),
        error: None,
    });
    assert!(browser.error.is_none());
    assert_eq!(
        browser.layout.as_ref().unwrap().model().tab().unwrap().id,
        second
    );
}
