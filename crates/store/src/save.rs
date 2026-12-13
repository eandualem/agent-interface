//! Transactional saving of an already initialized version-2 library.

use std::{path::Path, time::Duration};

use agent_interface_model::Layout;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::{Document, Error, Reconciliation, Store};

impl Store {
    /// Open an existing initialized library for transactional updates. This never
    /// creates a database, imports legacy tables or changes the journal mode.
    /// The product's read-only connection is never upgraded implicitly.
    pub fn open_existing_writable(directory: &Path) -> Result<Self, Error> {
        let path = directory.join("layouts.db");
        let connection = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
            .map_err(|error| Error {
                path: path.clone(),
                detail: error.to_string(),
            })?;
        let store = Self { connection, path };
        store
            .connection
            .set_limit(
                rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
                (crate::MAX_RECORD_BYTES + 1024) as i32,
            )
            .map_err(|error| store.failure(error))?;
        store
            .connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| store.failure(error))?;
        // A save replaces the layout row. With foreign keys on, that would also
        // delete the rows of other tables that reference it, so they stay off.
        store
            .connection
            .pragma_update(None, "foreign_keys", false)
            .map_err(|error| store.failure(error))?;
        // A cheap readiness check. `save` validates the schema and the current
        // row again inside its transaction, so the row is not read here.
        store.check_writable_schema()?;
        Ok(store)
    }

    /// Save edits against the current row under one immediate transaction.
    /// On success, apply the returned document to the local model. A conflict
    /// writes nothing, advances `base` to the latest row and returns that row with
    /// local navigation retained; tell the user to retry the conflicting edit.
    /// Other errors leave `base` and the caller's local model untouched. A successful
    /// commit advances `base` only after SQLite has committed the merged document.
    pub fn save(&mut self, base: &mut Document, local: &Layout) -> Result<Reconciliation, Error> {
        // Validate local edits before acquiring the write lock.
        let mine = base.with_model(local, &self.path)?;
        let transaction =
            Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)
                .map_err(|error| self.failure(error))?;
        self.check_writable_schema()?;
        let latest = self.load()?;
        let result = base.reconcile_projected(local, &mine, &latest, &self.path)?;
        if result.conflict {
            transaction
                .rollback()
                .map_err(|error| self.failure(error))?;
            *base = latest;
        } else {
            // Allocate the next base before committing, so no fallible operation
            // remains between a successful commit and updating the caller's base.
            let committed = result.document.clone();
            transaction
                .execute(
                    "INSERT OR REPLACE INTO terminal_layout (id, value) VALUES (1, ?1)",
                    [committed.raw_json()],
                )
                .map_err(|error| self.failure(error))?;
            transaction.commit().map_err(|error| self.failure(error))?;
            *base = committed;
        }
        Ok(result)
    }

    fn check_writable_schema(&self) -> Result<(), Error> {
        let mut statement = self
            .connection
            .prepare("PRAGMA main.table_xinfo('terminal_layout')")
            .map_err(|error| self.failure(error))?;
        let columns = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?.to_ascii_uppercase(),
                    row.get::<_, bool>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })
            .map_err(|error| self.failure(error))?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|error| self.failure(error))?;
        let expected = vec![
            ("id".into(), "INTEGER".into(), false, None, 1, 0),
            ("value".into(), "TEXT".into(), false, None, 0, 0),
        ];
        let extra_objects: bool = self
            .connection
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE tbl_name='terminal_layout' COLLATE NOCASE AND type IN ('trigger', 'index'))",
                [],
                |row| row.get(0),
            )
            .map_err(|error| self.failure(error))?;
        let definition: String = self
            .connection
            .query_row(
                "SELECT sql FROM sqlite_schema WHERE type='table' AND name='terminal_layout'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| self.failure(error))?;
        // Column metadata cannot reveal executable CHECK constraints. Only the
        // supported table declaration may be written; preserve other libraries.
        let canonical = definition
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        if columns != expected
            || extra_objects
            || canonical != "createtableterminal_layout(idintegerprimarykey,valuetext)"
        {
            return Err(self
                .failure("transactional saving requires the initialized version-2 table schema"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save must not delete rows of other tables that reference the layout row.
    #[test]
    fn the_writer_saves_with_foreign_keys_off() {
        let directory = tempfile::tempdir().unwrap();
        let database = Connection::open(directory.path().join("layouts.db")).unwrap();
        database.execute_batch(r#"CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT);
            INSERT INTO terminal_layout VALUES(1, '{"version":2,"selected":"000000000001","focus":false,"workspaces":[{"id":"000000000001","name":"Workspace","selected":"","tabs":[]}]}');"#).unwrap();
        let writer = Store::open_existing_writable(directory.path()).unwrap();
        let enabled: bool = writer
            .connection
            .pragma_query_value(None, "foreign_keys", |row| row.get(0))
            .unwrap();
        assert!(!enabled);
    }

    #[test]
    fn save_preserves_window_local_expansion_extension_fields_and_reconcile_parity() {
        let directory = tempfile::tempdir().unwrap();
        let raw = serde_json::json!({
            "version": 2,
            "focus": false,
            "selected": "000000000001",
            "extension": {"nullable": null, "tag": "kept"},
            "workspaces": [
                {
                    "id": "000000000001",
                    "name": "First",
                    "selected": "000000000002",
                    "tabs": [{
                        "id": "000000000002",
                        "name": "Tab 1",
                        "focus": "000000000004",
                        "tree": {
                            "id": "000000000003",
                            "direction": "right",
                            "first": {"id": "000000000004", "agent": null, "cwd": "/tmp"},
                            "second": {"id": "000000000005", "agent": null, "empty": true}
                        }
                    }]
                },
                {
                    "id": "000000000006",
                    "name": "Second",
                    "selected": "000000000007",
                    "tabs": [{
                        "id": "000000000007",
                        "name": "Tab 2",
                        "focus": "000000000009",
                        "tree": {
                            "id": "000000000008",
                            "direction": "right",
                            "first": {"id": "000000000009", "agent": null, "cwd": "/tmp"},
                            "second": {"id": "00000000000a", "agent": null, "empty": true}
                        }
                    }]
                }
            ]
        })
        .to_string();
        let database = Connection::open(directory.path().join("layouts.db")).unwrap();
        database
            .execute_batch("CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT);")
            .unwrap();
        database
            .execute(
                "INSERT INTO terminal_layout (id, value) VALUES (1, ?1)",
                [&raw],
            )
            .unwrap();

        let mut writer = Store::open_existing_writable(directory.path()).unwrap();
        let initial = writer.load().unwrap();
        let mut local = initial.model().clone();
        local.workspaces[1].tabs[0].name = "Renamed".into();
        // Expansion on a non-selected workspace's tab is window-local and omitted
        // from the serialized snapshot; save must still retain it from `local`.
        local.workspaces[1].tabs[0].expanded = true;

        let expected = initial
            .reconcile(&local, &initial, &directory.path().join("layouts.db"))
            .unwrap();
        let mut base = initial.clone();
        let actual = writer.save(&mut base, &local).unwrap();
        assert!(!actual.conflict);
        assert_eq!(actual.active_tree_changed, expected.active_tree_changed);
        assert_eq!(actual.document.raw_json(), expected.document.raw_json());
        assert_eq!(actual.document.model(), expected.document.model());
        assert!(actual.document.model().workspaces[1].tabs[0].expanded);
        let stored: serde_json::Value =
            serde_json::from_str(writer.load().unwrap().raw_json()).unwrap();
        assert_eq!(
            stored["extension"],
            serde_json::json!({"nullable": null, "tag": "kept"})
        );
    }

    #[test]
    fn a_pinned_tab_is_saved_and_read_back() {
        let directory = tempfile::tempdir().unwrap();
        let database = Connection::open(directory.path().join("layouts.db")).unwrap();
        database.execute_batch(r#"CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT);
            INSERT INTO terminal_layout VALUES(1, '{"version":2,"selected":"000000000001","focus":false,"workspaces":[{"id":"000000000001","name":"Workspace","selected":"000000000002","tabs":[{"id":"000000000002","name":"Tab","focus":"000000000003","tree":{"id":"000000000003","agent":null,"cwd":"/tmp"}}]}]}');"#).unwrap();
        let mut writer = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = writer.load().unwrap();
        assert!(!base.model().workspaces[0].tabs[0].pinned);
        assert!(!base.raw_json().contains("pinned"));
        let mut local = base.model().clone();
        local.workspaces[0].tabs[0].pinned = true;
        assert!(!writer.save(&mut base, &local).unwrap().conflict);
        let stored = writer.load().unwrap();
        assert!(stored.model().workspaces[0].tabs[0].pinned);
        assert!(stored.raw_json().contains(r#""pinned":true"#));
        // A pinned tab merged below an unpinned one reads back first.
        let raw = r#"{"version":2,"selected":"000000000001","focus":false,"workspaces":[{"id":"000000000001","name":"Workspace","selected":"000000000002","tabs":[{"id":"000000000002","name":"A","focus":"000000000003","tree":{"id":"000000000003","agent":null,"cwd":"/tmp"}},{"id":"000000000004","name":"B","pinned":true,"focus":"000000000005","tree":{"id":"000000000005","agent":null,"cwd":"/tmp"}}]}]}"#;
        let document =
            crate::Document::parse(raw.into(), &directory.path().join("layouts.db")).unwrap();
        let names: Vec<_> = document.model().workspaces[0]
            .tabs
            .iter()
            .map(|tab| tab.name.as_str())
            .collect();
        assert_eq!(names, ["B", "A"]);
        // A `pinned` of another form, which 0.4.2 read and kept as its
        // own, still loads, unpinned.
        let other = raw.replace(r#""pinned":true"#, r#""pinned":null"#);
        let document = crate::Document::parse(other, &directory.path().join("layouts.db")).unwrap();
        assert!(
            document.model().workspaces[0]
                .tabs
                .iter()
                .all(|tab| !tab.pinned)
        );
        // `1` pins, as the layout merge counts it the same as `true`.
        let one = raw.replace(r#""pinned":true"#, r#""pinned":1"#);
        let document = crate::Document::parse(one, &directory.path().join("layouts.db")).unwrap();
        assert!(document.model().workspaces[0].tabs[0].pinned);
    }

    #[test]
    fn a_pinned_of_another_form_is_kept_until_the_pin_changes() {
        let directory = tempfile::tempdir().unwrap();
        let database = Connection::open(directory.path().join("layouts.db")).unwrap();
        database.execute_batch(r#"CREATE TABLE terminal_layout(id INTEGER PRIMARY KEY, value TEXT);
            INSERT INTO terminal_layout VALUES(1, '{"version":2,"selected":"000000000001","focus":false,"workspaces":[{"id":"000000000001","name":"Workspace","selected":"000000000002","tabs":[{"id":"000000000002","name":"Tab","pinned":{"source":"custom"},"focus":"000000000003","tree":{"id":"000000000003","agent":null,"cwd":"/tmp"}}]}]}');"#).unwrap();
        let mut writer = Store::open_existing_writable(directory.path()).unwrap();
        let mut base = writer.load().unwrap();
        assert!(!base.model().workspaces[0].tabs[0].pinned);
        // An unrelated edit keeps it as it was.
        let mut local = base.model().clone();
        local.workspaces[0].name = "Renamed".into();
        assert!(!writer.save(&mut base, &local).unwrap().conflict);
        let stored = writer.load().unwrap();
        assert!(
            stored
                .raw_json()
                .contains(r#""pinned":{"source":"custom"}"#)
        );
        // Pinning replaces it.
        let mut base = stored;
        let mut local = base.model().clone();
        local.workspaces[0].tabs[0].pinned = true;
        assert!(!writer.save(&mut base, &local).unwrap().conflict);
        let stored = writer.load().unwrap();
        assert!(stored.model().workspaces[0].tabs[0].pinned);
        assert!(stored.raw_json().contains(r#""pinned":true"#));
    }
}
