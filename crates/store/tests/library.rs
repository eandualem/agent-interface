//! Schema-v2 and read-only SQLite compatibility.

use agent_interface_model::{AgentSection, Direction, Feed, Node, View, ViewKind};
use agent_interface_store::{Document, MAX_RECORD_BYTES, Store};
use rusqlite::Connection;
use std::path::Path;

const RECORD: &str = r#"{
  "version": 2, "selected": "000000000001", "focus": false,
  "extension": {"nullable": null, "large": 123456789012345678901234567890},
  "workspaces": [{
    "id": "000000000001", "name": "Development", "icon": "λ",
    "selected": "000000000002", "tabs": [{
      "id": "000000000002", "name": "Editor", "focus": "000000000004",
      "tree": {"id": "000000000003", "direction": "right",
        "first": {"id": "000000000004", "agent": "build worker", "cwd": "/tmp", "source_socket": "/tmp/example.sock"},
        "second": {"id": "000000000005", "agent": null, "empty": true}}
    }]
  }, {"id": "000000000006", "name": "Empty", "tabs": [], "selected": ""}]
}"#;

fn parse(text: &str) -> Result<Document, agent_interface_store::Error> {
    Document::parse(text.to_owned(), Path::new("layouts.db"))
}

fn database(directory: &Path, record: &str) -> Connection {
    let db = Connection::open(directory.join("layouts.db")).unwrap();
    db.execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        .unwrap();
    db.execute("INSERT INTO terminal_layout VALUES (1, ?1)", [record])
        .unwrap();
    db
}

#[test]
fn transactional_edits_merge_and_conflicts_reset_before_an_explicit_retry() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    db.execute_batch("CREATE TABLE extension_row(parent INTEGER REFERENCES terminal_layout(id) ON DELETE CASCADE, value TEXT); INSERT INTO extension_row VALUES(1, 'retained')").unwrap();
    let mut first = Store::open_existing_writable(directory.path()).unwrap();
    let mut second = Store::open_existing_writable(directory.path()).unwrap();
    let mut first_base = first.load().unwrap();
    let mut second_base = second.load().unwrap();
    let mut a = first_base.model().clone();
    let mut b = second_base.model().clone();
    a.workspaces[0].name = "Workspace edit".into();
    b.workspaces[0].tabs[0].name = "Tab edit".into();
    b.selected = b.workspaces[1].id.clone();
    assert!(!first.save(&mut first_base, &a).unwrap().conflict);
    let saved = second.save(&mut second_base, &b).unwrap();
    assert!(!saved.conflict);
    assert_eq!(saved.document.model().workspaces[0].name, "Workspace edit");
    assert_eq!(
        saved.document.model().workspaces[0].tabs[0].name,
        "Tab edit"
    );
    assert_eq!(saved.document.model().selected, b.selected);
    assert_eq!(second_base.raw_json(), second.load().unwrap().raw_json());

    a.workspaces[0].name = "First conflicting edit".into();
    assert!(!first.save(&mut first_base, &a).unwrap().conflict);
    b = saved.document.model().clone();
    b.workspaces[0].name = "Second conflicting edit".into();
    let committed = first.load().unwrap();
    let conflict = second.save(&mut second_base, &b).unwrap();
    assert!(conflict.conflict);
    assert_eq!(second_base.raw_json(), committed.raw_json());
    assert_eq!(second.load().unwrap().raw_json(), committed.raw_json());
    assert_eq!(conflict.document.model().selected, b.selected);
    b = conflict.document.model().clone();
    b.workspaces[0].name = "Explicit retry".into();
    let retry = second.save(&mut second_base, &b).unwrap();
    assert!(!retry.conflict);
    assert_eq!(retry.document.model().workspaces[0].name, "Explicit retry");
    let value: serde_json::Value = serde_json::from_str(second_base.raw_json()).unwrap();
    assert_eq!(value["extension"]["nullable"], serde_json::Value::Null);
    assert_eq!(
        value["extension"]["large"].to_string(),
        "123456789012345678901234567890"
    );
    assert!(!db.is_busy());
    // The row of another table that references the layout row survives the saves.
    assert_eq!(
        db.query_row("SELECT value FROM extension_row", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "retained"
    );
}

#[test]
fn writable_open_never_initializes_or_imports_and_save_rechecks_the_current_row() {
    let directory = tempfile::tempdir().unwrap();
    assert!(Store::open_existing_writable(directory.path()).is_err());
    assert!(!directory.path().join("layouts.db").exists());
    let legacy_db = Connection::open(directory.path().join("layouts.db")).unwrap();
    assert!(Store::open_existing_writable(directory.path()).is_err());
    assert_eq!(
        legacy_db
            .query_row("SELECT count(*) FROM sqlite_schema", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let legacy = format!(" {RECORD} ");
    for table in ["layout", "shared_layout"] {
        legacy_db
            .execute_batch(&format!(
                "CREATE TABLE {table}(id INTEGER PRIMARY KEY, value TEXT)"
            ))
            .unwrap();
        legacy_db
            .execute(&format!("INSERT INTO {table} VALUES(1, ?1)"), [&legacy])
            .unwrap();
        assert!(Store::open_existing_writable(directory.path()).is_err());
    }
    assert_eq!(
        legacy_db
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name='terminal_layout'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    drop(legacy_db);
    let db = database(directory.path(), RECORD);
    let mut writer = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = writer.load().unwrap();
    let original = base.raw_json().to_owned();
    let mut local = base.model().clone();
    local.workspaces[0].name = "Unsaved edit".into();
    for invalid in ["{}", "null"] {
        db.execute("UPDATE terminal_layout SET value=?1 WHERE id=1", [invalid])
            .unwrap();
        // Opening checks only the schema. Saving refuses the row with the text
        // a read reports for it.
        let refused = Store::open(directory.path()).unwrap().load().unwrap_err();
        assert_eq!(
            writer.save(&mut base, &local).unwrap_err().detail,
            refused.detail
        );
        assert!(Store::open_existing_writable(directory.path()).is_ok());
        assert_eq!(base.raw_json(), original);
        assert_eq!(local.workspaces[0].name, "Unsaved edit");
        assert_eq!(
            db.query_row("SELECT value FROM terminal_layout WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            invalid
        );
    }
    db.execute("DELETE FROM terminal_layout", []).unwrap();
    assert_eq!(
        writer.save(&mut base, &local).unwrap_err().detail,
        "current layout row is missing"
    );
    assert!(Store::open_existing_writable(directory.path()).is_ok());
    db.execute("INSERT INTO terminal_layout VALUES(1, ?1)", [RECORD])
        .unwrap();
    db.execute_batch("ALTER TABLE terminal_layout ADD COLUMN extra TEXT DEFAULT 'retained'")
        .unwrap();
    assert!(writer.save(&mut base, &local).is_err());
    assert!(Store::open_existing_writable(directory.path()).is_err());
    for table in ["layout", "shared_layout"] {
        assert_eq!(
            db.query_row(&format!("SELECT value FROM {table}"), [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            legacy
        );
    }
    assert_eq!(base.raw_json(), original);
}

#[test]
fn failed_commit_preserves_base_and_unsaved_edits_and_releases_the_transaction() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    let mut writer = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = writer.load().unwrap();
    let mut local = base.model().clone();
    local.workspaces[0].name = "Retry after reader closes".into();
    db.execute_batch("BEGIN; SELECT value FROM terminal_layout")
        .unwrap();
    assert!(writer.save(&mut base, &local).is_err());
    assert_eq!(base.raw_json(), RECORD);
    assert_eq!(writer.load().unwrap().raw_json(), RECORD);
    db.execute_batch("ROLLBACK").unwrap();
    assert!(!writer.save(&mut base, &local).unwrap().conflict);
    assert_eq!(writer.load().unwrap().model(), &local);
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
}

#[test]
fn oversized_merge_rolls_back_without_losing_the_peer_commit_or_local_edits() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    let mut writer = Store::open_existing_writable(directory.path()).unwrap();
    let mut peer = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = writer.load().unwrap();
    let mut peer_base = peer.load().unwrap();
    let mut local = base.model().clone();
    let mut other = peer_base.model().clone();
    local.workspaces[0].name = "a".repeat(9 * 1024 * 1024);
    other.workspaces[1].name = "b".repeat(9 * 1024 * 1024);
    assert!(base.with_model(&local, Path::new("layouts.db")).is_ok());
    assert!(!peer.save(&mut peer_base, &other).unwrap().conflict);
    assert!(
        writer
            .save(&mut base, &local)
            .unwrap_err()
            .detail
            .contains("16 MiB")
    );
    assert_eq!(base.raw_json(), RECORD);
    assert_eq!(local.workspaces[0].name.len(), 9 * 1024 * 1024);
    assert_eq!(writer.load().unwrap().raw_json(), peer_base.raw_json());
    db.execute_batch("BEGIN EXCLUSIVE; ROLLBACK").unwrap();
    local.workspaces[0].name = "Smaller retry".into();
    let saved = writer.save(&mut base, &local).unwrap();
    assert!(!saved.conflict);
    assert_eq!(saved.document.model().workspaces[0].name, "Smaller retry");
    assert_eq!(
        saved.document.model().workspaces[1].name,
        other.workspaces[1].name
    );
}

#[test]
fn schema_v2_keeps_order_attachments_navigation_and_original_json() {
    let document = parse(RECORD).unwrap();
    assert_eq!(document.raw_json(), RECORD);
    let layout = document.model();
    assert_eq!(layout.selected, "000000000001");
    // An absent preference shows the agents, the app's default.
    assert!(layout.show_agents);
    assert!(layout.workspaces[1].tabs.is_empty());
    let tab = &layout.workspaces[0].tabs[0];
    assert_eq!(tab.name, "Editor");
    assert_eq!(tab.focus, "000000000004");
    let Node::Split {
        direction,
        ratio,
        first,
        second,
        ..
    } = &tab.tree
    else {
        panic!()
    };
    assert_eq!(*direction, Direction::Right);
    assert_eq!(*ratio, 0.5);
    let Node::Leaf(first) = first.as_ref() else {
        panic!()
    };
    let attachment = first.attachment.as_ref().unwrap();
    assert_eq!(attachment.session, "build worker");
    assert_eq!(
        attachment.source_socket.as_deref(),
        Some("/tmp/example.sock")
    );
    let Node::Leaf(second) = second.as_ref() else {
        panic!()
    };
    assert!(second.empty);
    assert!(second.cwd.is_none());
}

#[test]
fn retired_views_and_sections_still_open() {
    let second = |record: String| match &parse(&record).unwrap().model().workspaces[0].tabs[0].tree
    {
        Node::Split { second, .. } => match second.as_ref() {
            Node::Leaf(pane) => pane.clone(),
            Node::Split { .. } => panic!(),
        },
        Node::Leaf(_) => panic!(),
    };
    let pane = second(RECORD.replacen("\"empty\": true", "\"view\": \"artifacts\"", 1));
    assert!(pane.empty && pane.view.is_none());
    let pane = second(RECORD.replacen(
        "\"empty\": true",
        "\"view\": \"agent\", \"view_agent\": \"builder\", \"view_section\": \"permissions\"",
        1,
    ));
    assert_eq!(
        pane.view.and_then(|view| view.section),
        Some(AgentSection::Overview)
    );
    // Views the status row alone opens now, and the Tags view, leave their
    // panes on the chooser.
    for keys in [
        "\"view\": \"tags\"",
        "\"view\": \"team\"",
        "\"view\": \"policies\"",
        "\"view\": \"access\"",
        "\"view\": \"reports\"",
        "\"view\": \"reports\", \"view_feed\": \"plans\"",
        "\"view\": \"reports\", \"view_feed\": \"interactions\"",
    ] {
        let pane = second(RECORD.replacen("\"empty\": true", keys, 1));
        assert!(pane.empty && pane.view.is_none(), "{keys}");
    }
}

#[test]
fn workspace_view_keeps_a_documents_or_sheets_feed() {
    let pane = |record: &str| match &parse(record).unwrap().model().workspaces[0].tabs[0].tree {
        Node::Split { second, .. } => match second.as_ref() {
            Node::Leaf(pane) => pane.clone(),
            Node::Split { .. } => panic!(),
        },
        Node::Leaf(_) => panic!(),
    };
    let feed = |keys: &str| {
        pane(&RECORD.replacen("\"empty\": true", keys, 1))
            .view
            .and_then(|view| view.feed)
    };
    assert_eq!(
        feed("\"view\": \"reports\", \"view_feed\": \"sheets\""),
        Some(Feed::Sheets)
    );
    assert_eq!(
        feed("\"view\": \"reports\", \"view_feed\": \"code\""),
        Some(Feed::Code)
    );
    // From a later version: the chooser, not a failure.
    let later = pane(&RECORD.replacen(
        "\"empty\": true",
        "\"view\": \"reports\", \"view_feed\": \"later\"",
        1,
    ));
    assert!(later.empty && later.view.is_none());

    let base = parse(&RECORD.replacen(
        "\"empty\": true",
        "\"view\": \"reports\", \"view_feed\": \"sheets\"",
        1,
    ))
    .unwrap();
    let mut local = base.model().clone();
    assert!(local.set_feeds(|id| (id == "000000000005").then_some(Some(Feed::Documents))));
    let saved = base.with_model(&local, Path::new("layouts.db")).unwrap();
    assert_eq!(
        pane(saved.raw_json()).view.and_then(|view| view.feed),
        Some(Feed::Documents)
    );
    // A feed no pane shows is never saved.
    assert!(!local.set_feeds(|_| Some(Some(Feed::Plans))));
    assert!(!local.set_feeds(|_| Some(None)));
}

#[test]
fn rejects_schema_violations_including_unknown_duplicate_fields() {
    for (before, after) in [
        ("\"version\": 2", "\"version\": 2.0"),
        ("\"version\": 2", "\"version\": true"),
        (
            "\"nullable\": null",
            "\"nullable\": null, \"nullable\": true",
        ),
        ("\"nullable\": null", "\"nullable\": NaN"),
        ("\"nullable\": null", "\"nullable\": 1e400"),
        ("\"id\": \"000000000005\"", "\"id\": \"000000000004\""),
        (
            "\"direction\": \"right\"",
            "\"direction\": \"right\", \"ratio\": true",
        ),
        (
            "\"direction\": \"right\"",
            "\"direction\": \"right\", \"ratio\": 1.0",
        ),
        ("\"name\": \"Editor\"", "\"name\": \"\\u00a0\""),
        ("\"agent\": \"build worker\"", "\"agent\": \"build:worker\""),
        ("\"agent\": \"build worker\"", "\"agent\": null"),
        ("\"cwd\": \"/tmp\"", "\"cwd\": null"),
        ("\"cwd\": \"/tmp\"", "\"cwd\": \"relative\""),
        ("\"cwd\": \"/tmp\"", "\"cwd\": \"/tmp\\u0000x\""),
        ("\"empty\": true", "\"empty\": false"),
        ("\"empty\": true", "\"empty\": true, \"ratio\": 0.5"),
        ("\"focus\": \"000000000004\"", "\"focus\": \"000000000003\""),
    ] {
        let text = RECORD.replacen(before, after, 1);
        assert_ne!(text, RECORD);
        assert!(parse(&text).is_err(), "accepted {after}");
    }
}

#[test]
fn readonly_connection_does_not_hold_locks_or_change_saved_data() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    db.busy_timeout(std::time::Duration::ZERO).unwrap();
    let bytes = std::fs::read(directory.path().join("layouts.db")).unwrap();
    let store = Store::open(directory.path()).unwrap();
    let before = store.data_version().unwrap();
    assert_eq!(store.load().unwrap().raw_json(), RECORD);
    assert_eq!(
        std::fs::read(directory.path().join("layouts.db")).unwrap(),
        bytes
    );
    let changed = RECORD.replace("Development", "Updated");
    db.execute("UPDATE terminal_layout SET value=?1", [&changed])
        .unwrap();
    assert_ne!(store.data_version().unwrap(), before);
    assert_eq!(store.load().unwrap().model().workspaces[0].name, "Updated");
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "delete"
    );
}

#[test]
fn wal_reads_keep_committed_data_and_observe_later_writes() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0")
        .unwrap();
    let changed = RECORD.replace("Development", "WAL commit");
    db.execute("UPDATE terminal_layout SET value=?1", [&changed])
        .unwrap();

    // The only writer is idle and stays open, so no write or checkpoint races
    // these copies. The separate fixture deliberately has no shared-memory file.
    let copy = tempfile::tempdir().unwrap();
    let names = ["layouts.db", "layouts.db-wal"];
    let before = names.map(|name| {
        let bytes = std::fs::read(directory.path().join(name)).unwrap();
        std::fs::write(copy.path().join(name), &bytes).unwrap();
        bytes
    });
    assert!(!copy.path().join("layouts.db-shm").exists());
    let copied = Store::open(copy.path()).unwrap();
    assert_eq!(copied.load().unwrap().raw_json(), changed);
    assert!(copy.path().join("layouts.db-shm").exists());
    drop(copied);
    for (name, expected) in names.into_iter().zip(before) {
        assert_eq!(std::fs::read(copy.path().join(name)).unwrap(), expected);
    }

    let store = Store::open(directory.path()).unwrap();
    let version = store.data_version().unwrap();
    assert_eq!(store.load().unwrap().raw_json(), changed);
    db.execute("UPDATE terminal_layout SET value=?1", [RECORD])
        .unwrap();
    assert_ne!(store.data_version().unwrap(), version);
    assert_eq!(store.load().unwrap().raw_json(), RECORD);
}

#[test]
fn missing_legacy_malformed_and_oversized_databases_are_not_initialized_or_repaired() {
    let directory = tempfile::tempdir().unwrap();
    assert!(Store::open(directory.path()).is_err());
    assert!(!directory.path().join("layouts.db").exists());
    let db = Connection::open(directory.path().join("layouts.db")).unwrap();
    db.execute_batch("CREATE TABLE layout (id INTEGER PRIMARY KEY, value TEXT)")
        .unwrap();
    let store = Store::open(directory.path()).unwrap();
    assert!(
        store
            .load()
            .unwrap_err()
            .detail
            .contains("terminal_layout table is missing")
    );
    assert!(!db.table_exists(None, "terminal_layout").unwrap());
    db.execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
        .unwrap();
    assert!(store.load().unwrap_err().detail.contains("row is missing"));
    db.execute(
        "INSERT INTO terminal_layout VALUES (1, ?1)",
        [vec![b'x'; 4]],
    )
    .unwrap();
    assert!(store.load().is_err());
    db.execute(
        "UPDATE terminal_layout SET value=?1",
        [" ".repeat(MAX_RECORD_BYTES + 1)],
    )
    .unwrap();
    assert!(store.load().unwrap_err().detail.contains("16 MiB"));
    assert_eq!(
        db.query_row("SELECT length(value) FROM terminal_layout", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        (MAX_RECORD_BYTES + 1) as i64
    );
}

#[test]
fn mixed_case_triggers_are_rejected_on_open_and_before_save() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    db.execute_batch(
        "CREATE TABLE unrelated(value TEXT); INSERT INTO unrelated VALUES('retained')",
    )
    .unwrap();
    let mut writer = Store::open_existing_writable(directory.path()).unwrap();
    let mut base = writer.load().unwrap();
    let mut local = base.model().clone();
    local.workspaces[0].name = "Edit".into();
    db.execute_batch(
        "CREATE TRIGGER mixed AFTER INSERT ON TERMINAL_LAYOUT BEGIN DELETE FROM unrelated; END",
    )
    .unwrap();
    assert!(Store::open_existing_writable(directory.path()).is_err());
    assert!(writer.save(&mut base, &local).is_err());
    assert_eq!(base.raw_json(), RECORD);
    assert_eq!(writer.load().unwrap().raw_json(), RECORD);
    assert_eq!(
        db.query_row("SELECT value FROM unrelated", [], |row| row
            .get::<_, String>(0))
            .unwrap(),
        "retained"
    );
}

#[test]
fn metadata_validation_does_not_resolve_database_defined_pragma_views() {
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), RECORD);
    // These harmless views fail if evaluated. Metadata inspection must not
    // execute schema objects supplied by the library being inspected.
    for name in ["pragma_table_list", "pragma_table_xinfo"] {
        db.execute_batch(&format!(
            "CREATE VIEW {name} AS SELECT missing_metadata_function();"
        ))
        .unwrap();
        assert_eq!(
            Store::open(directory.path())
                .unwrap()
                .load()
                .unwrap()
                .raw_json(),
            RECORD
        );
        assert!(Store::open_existing_writable(directory.path()).is_ok());
        db.execute_batch(&format!("DROP VIEW {name}")).unwrap();
    }
}

#[test]
fn generated_values_and_executable_write_constraints_are_not_evaluated() {
    let directory = tempfile::tempdir().unwrap();
    let db = Connection::open(directory.path().join("layouts.db")).unwrap();
    // Small benign expressions suffice to exercise schema rejection.
    db.execute_batch("CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT GENERATED ALWAYS AS ('{}') VIRTUAL); INSERT INTO terminal_layout(id) VALUES(1)").unwrap();
    let error = Store::open(directory.path()).unwrap().load().unwrap_err();
    assert!(error.detail.contains("ordinary stored columns"));
    db.execute_batch("DROP TABLE terminal_layout; CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT CHECK(length(value)>0))").unwrap();
    db.execute("INSERT INTO terminal_layout VALUES(1, ?1)", [RECORD])
        .unwrap();
    assert_eq!(
        Store::open(directory.path())
            .unwrap()
            .load()
            .unwrap()
            .raw_json(),
        RECORD
    );
    assert!(Store::open_existing_writable(directory.path()).is_err());
}

#[test]
fn concurrent_profile_changes_cannot_retarget_tab_transfers_or_view_edits() {
    let path = Path::new("layouts.db");
    let source = parse(RECORD).unwrap();
    let mut initial = source.model().clone();
    let first = initial.selected.clone();
    initial.add_workspace("Destination".into());
    let destination = initial.selected.clone();
    initial.choose_workspace(&first);
    let base = source.with_model(&initial, path).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let db = database(directory.path(), base.raw_json());
    let mut writer = Store::open_existing_writable(directory.path()).unwrap();
    let mut held_base = writer.load().unwrap();
    let mut transfer = held_base.model().clone();
    assert!(transfer.transfer_tab(&destination));
    let mut remote = held_base.model().clone();
    remote
        .workspaces
        .iter_mut()
        .find(|space| space.id == destination)
        .unwrap()
        .profile_id = Some("profile-a".into());
    let latest = held_base.with_model(&remote, path).unwrap();
    db.execute(
        "UPDATE terminal_layout SET value=?1 WHERE id=1",
        [latest.raw_json()],
    )
    .unwrap();
    let saved = writer.save(&mut held_base, &transfer).unwrap();
    assert!(saved.conflict);
    assert!(
        writer
            .load()
            .unwrap()
            .model()
            .workspaces
            .iter()
            .find(|space| space.id == destination)
            .unwrap()
            .tabs
            .is_empty()
    );

    // Conversely, an A-owned view edit cannot merge with removal of A's binding.
    let mut bound = initial.clone();
    bound.workspaces[0].profile_id = Some("profile-a".into());
    let base = source.with_model(&bound, path).unwrap();
    let mut view = bound.clone();
    let tab = view.tab().unwrap().id.clone();
    let pane = view
        .tab()
        .unwrap()
        .tree
        .leaves()
        .into_iter()
        .find(|leaf| leaf.empty)
        .unwrap()
        .id
        .clone();
    let mut documents = View::of(ViewKind::Reports);
    documents.feed = Some(Feed::Documents);
    assert!(view.show_view(&tab, &pane, documents));
    let latest = base.with_model(&initial, path).unwrap();
    assert!(base.reconcile(&view, &latest, path).unwrap().conflict);
    // Reverse writer order is equally unsafe.
    let latest = base.with_model(&view, path).unwrap();
    assert!(base.reconcile(&initial, &latest, path).unwrap().conflict);
    // Binding-only changes still merge with unrelated workspace naming.
    let mut rename = bound.clone();
    rename.workspaces[1].name = "Renamed".into();
    assert!(
        !base
            .reconcile(&rename, &base.with_model(&initial, path).unwrap(), path)
            .unwrap()
            .conflict
    );
}
