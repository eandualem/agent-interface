//! Unit tests for the desktop browser and layout workflows.

use super::*;
use crate::library::Update;
use agent_interface_core::Direction;
use agent_interface_store::{Document, Error, Store};

/// Write an executable test script at `dir/{name}` without this process holding
/// the target open for writing.
///
/// Executing a file that any process holds open for writing fails on Linux with
/// ETXTBSY, and a child another test thread forks while this one writes inherits
/// the descriptor. Writing a sibling `.sh` file and copying it with `/bin/cp`
/// keeps the executed file out of this process's write descriptors.
pub(in crate::desktop) fn write_test_script(
    dir: &std::path::Path,
    name: &str,
    body: &str,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let source = dir.join(format!("{name}.sh"));
    std::fs::write(&source, body).unwrap();
    let target = dir.join(name);
    let copied = std::process::Command::new("/bin/cp")
        .arg(&source)
        .arg(&target)
        .status()
        .unwrap();
    assert!(copied.success());
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
    target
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
