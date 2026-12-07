//! Detached structural edits and ordinary-shell snapshots for native controls.

use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, Instant},
};

use agent_interface_core::{Direction, Layout, Node, Tab};

use crate::library;
use agent_interface_store::{Document, Error, Reconciliation, Store};

static PENDING: AtomicU32 = AtomicU32::new(0);

/// Keep an accepted write alive in the shutdown count, even after its window closes.
pub(super) struct PendingSave;

impl PendingSave {
    pub fn start() -> Self {
        PENDING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for PendingSave {
    fn drop(&mut self) {
        PENDING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Wait only for file workers, never their foreground result handlers.
pub(super) fn finish_saves(limit: Duration) {
    let deadline = Instant::now() + limit;
    while PENDING.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Clone, Copy)]
pub(super) enum Create {
    Tab,
    Split(Direction),
}

impl Create {
    pub fn apply(self, model: &mut Layout, launch_directory: &str) -> bool {
        match self {
            Self::Tab => model.add_tab(None, launch_directory.into(), true),
            Self::Split(direction) => {
                let cwd = model
                    .pane()
                    .and_then(|pane| pane.cwd.as_deref())
                    .filter(|cwd| !cwd.is_empty())
                    .unwrap_or(launch_directory)
                    .to_owned();
                model.split(direction, cwd, true)
            }
        }
    }
}

/// Run on the save worker, including on retry. Creation is consumed exactly once;
/// even an opening failure leaves its generated proposal available for retry.
pub(super) fn save(
    directory: Option<&Path>,
    base: &mut Document,
    local: &mut Layout,
    previous: Option<&Tab>,
    profile_shells: Option<&Path>,
    creation: Option<(Create, String)>,
) -> Result<Reconciliation, Error> {
    let started = Instant::now();
    let directory = library::library_directory(directory);
    let bound = |local: &Layout, previous: &Tab, bound: bool| {
        local.workspaces.iter().any(|space| {
            space.profile_id.is_some() == bound
                && space.tabs.iter().any(|tab| tab.id == previous.id)
        })
    };
    if let Some(socket) = profile_shells
        && let Some(previous) = previous
        && bound(local, previous, true)
    {
        // A profile's own shell is the session named after its pane, on the
        // profile's tmux server.
        remember_directories(local, previous, |leaf| {
            if leaf.attachment.is_some() {
                return Err(std::io::Error::other("Not the profile's own shell"));
            }
            let session = format!("shell-{}", leaf.id);
            leaf.cwd = Some(agent_interface_tmux::discovery::read_session_directory(
                socket, &session,
            )?);
            Ok(())
        });
    } else if let Ok(directory) = &directory
        && let Some(previous) = previous
        && bound(local, previous, false)
    {
        remember_ordinary_directories(
            local,
            previous,
            || library::existing_shell_sessions(directory),
            library::remember_shell_directory,
        );
    }
    if let Some((action, cwd)) = creation {
        action.apply(local, &cwd);
    }
    let result = directory
        .and_then(|directory| Store::open_existing_writable(&directory))
        .and_then(|mut store| store.save(base, local));
    match &result {
        Ok(saved) if saved.conflict => tracing::warn!(
            event = "layout_save_conflict",
            "Layout save conflicted with another writer"
        ),
        Ok(_) => tracing::debug!(event = "layout_saved", "Layout saved"),
        Err(_) => tracing::warn!(
            event = "layout_save_failed",
            "Layout save failed; the existing layout is retained"
        ),
    }
    tracing::trace!(
        event = "layout_save_finished",
        elapsed_ms = started.elapsed().as_millis() as u64,
        "Layout save finished"
    );
    result
}

/// The visible selection before creation, used to respect navigation during save.
#[derive(Clone, PartialEq)]
pub(super) struct Selection {
    workspace: String,
    tab: Option<String>,
    pane: Option<String>,
    focus: bool,
}

impl Selection {
    pub fn capture(model: &Layout) -> Self {
        Self {
            workspace: model.selected.clone(),
            tab: model.tab().map(|tab| tab.id.clone()),
            pane: model.pane().map(|pane| pane.id.clone()),
            focus: model.focus_mode(),
        }
    }

    pub fn unchanged(&self, model: &Layout) -> bool {
        *self == Self::capture(model)
    }
}

pub(super) fn select_created(model: &mut Layout, created: &Layout) {
    // Do not reset remembered selections in other workspaces or tabs.
    if !model.choose_workspace(&created.selected) {
        return;
    }
    if let (Some(tab), Some(pane)) = (created.tab(), created.pane()) {
        if model.choose_tab(&tab.id) && model.choose_pane(&pane.id) {
            model.set_focus_mode(created.focus_mode());
        }
    } else {
        model.set_focus_mode(created.focus_mode());
    }
}

/// Refresh the previous tab's leaves from the library's ordinary shells. The
/// socket and session list are read once for the whole tab. When that read
/// fails or no server is registered, nothing is refreshed: a failed query is
/// not evidence that a session is absent.
fn remember_ordinary_directories(
    model: &mut Layout,
    previous: &Tab,
    shells: impl FnOnce() -> std::io::Result<Option<(std::path::PathBuf, Vec<String>)>>,
    mut read: impl FnMut(&mut agent_interface_core::Leaf, &Path) -> std::io::Result<()>,
) {
    // The listing counts against the same deadline as the reads.
    let deadline = Instant::now() + DIRECTORY_DEADLINE;
    if !previous
        .tree
        .leaves()
        .iter()
        .any(|leaf| leaf.runs_terminal())
    {
        return;
    }
    let (socket, sessions) = match shells() {
        Ok(Some(shells)) => shells,
        Ok(None) => return,
        Err(error) => {
            tracing::debug!(%error, event = "shell_sessions_unavailable", "Could not list ordinary shells");
            return;
        }
    };
    remember_directories_until(model, previous, deadline, |leaf| {
        if !library::ordinary_session(&leaf.id).is_some_and(|session| sessions.contains(&session)) {
            return Err(std::io::Error::other("Ordinary shell is not running"));
        }
        read(leaf, &socket)
    });
}

/// Refresh only previously nonempty leaves from their own ordinary shells.
/// Reads run before creation on the save worker. Failures retain saved paths.
pub(super) fn remember_directories(
    model: &mut Layout,
    previous: &Tab,
    refresh: impl FnMut(&mut agent_interface_core::Leaf) -> std::io::Result<()>,
) {
    remember_directories_until(
        model,
        previous,
        Instant::now() + DIRECTORY_DEADLINE,
        refresh,
    );
}

const DIRECTORY_DEADLINE: Duration = Duration::from_secs(3);

fn remember_directories_until(
    model: &mut Layout,
    previous: &Tab,
    deadline: Instant,
    mut refresh: impl FnMut(&mut agent_interface_core::Leaf) -> std::io::Result<()>,
) {
    let mut directories = HashMap::new();
    for leaf in previous
        .tree
        .leaves()
        .into_iter()
        .filter(|leaf| leaf.runs_terminal())
    {
        if Instant::now() >= deadline {
            break;
        }
        let mut observed = leaf.clone();
        if refresh(&mut observed).is_ok() {
            directories.insert(observed.id, observed.cwd);
        } else {
            tracing::debug!(event = "shell_directory_unavailable", pane_id = %leaf.id, "Could not refresh saved shell directory");
        }
    }
    fn apply(node: &mut Node, directories: &HashMap<String, Option<String>>) {
        match node {
            Node::Leaf(leaf) => {
                if let Some(cwd) = directories.get(&leaf.id) {
                    leaf.cwd.clone_from(cwd);
                }
            }
            Node::Split { first, second, .. } => {
                apply(first, directories);
                apply(second, directories);
            }
        }
    }
    for workspace in &mut model.workspaces {
        if let Some(tab) = workspace.tabs.iter_mut().find(|tab| tab.id == previous.id) {
            apply(&mut tab.tree, &directories);
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::WindowLayout;
    use agent_interface_core::Attachment;

    #[test]
    fn shutdown_waits_for_an_accepted_layout_write_behind_a_database_lock() {
        let directory = tempfile::tempdir().unwrap();
        let mut base = Store::open_or_create(directory.path())
            .unwrap()
            .load()
            .unwrap();
        let mut local = base.model().clone();
        local.workspaces[0].name = "Saved before quit".into();
        let lock = rusqlite::Connection::open(directory.path().join("layouts.db")).unwrap();
        lock.execute_batch("BEGIN IMMEDIATE").unwrap();
        let pending = PendingSave::start();
        let path = directory.path().to_owned();
        let write = std::thread::spawn(move || {
            let _pending = pending;
            let result = save(Some(&path), &mut base, &mut local, None, None, None).unwrap();
            assert!(!result.conflict);
        });
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            lock.execute_batch("COMMIT").unwrap();
        });
        finish_saves(Duration::from_secs(2));
        assert_eq!(
            Store::open(directory.path())
                .unwrap()
                .load()
                .unwrap()
                .model()
                .workspaces[0]
                .name,
            "Saved before quit"
        );
        write.join().unwrap();
        release.join().unwrap();
    }

    #[test]
    fn creation_waits_for_commit_retries_the_same_ids_and_respects_navigation() {
        let directory = tempfile::tempdir().unwrap();
        let db = directory.path().join("layouts.db");
        let raw = r#"{"version":2,"workspaces":[{"id":"000000000001","name":"Workspace","tabs":[],"selected":""}],"selected":"000000000001","focus":false}"#;
        let initial = Document::parse(raw.into(), &db).unwrap();
        let mut model = initial.model().clone();
        model.add_tab(Some("First".into()), "/saved".into(), false);
        model.add_tab(Some("Second".into()), "/saved".into(), true);
        let second = model.tab().unwrap().id.clone();
        let first = model.workspace().unwrap().tabs[0].id.clone();
        model.choose_tab(&first);
        let initial = initial.with_model(&model, &db).unwrap();
        let mut window = WindowLayout::new(initial.clone());
        let original = Selection::capture(window.model());
        let (mut base, mut local) = window.save_snapshot();
        let previous = local.tab().cloned();
        // A missing store fails after producing the complete detached candidate.
        assert!(
            save(
                Some(directory.path()),
                &mut base,
                &mut local,
                previous.as_ref(),
                None,
                Some((Create::Tab, "/launch".into()))
            )
            .is_err()
        );
        let created = local.tab().unwrap().clone();
        assert_eq!(created.tree.leaves()[0].cwd.as_deref(), Some("/launch"));
        assert!(created.tree.leaves()[0].empty);
        assert_eq!(window.model().workspace().unwrap().tabs.len(), 2);
        let connection = rusqlite::Connection::open(&db).unwrap();
        connection
            .execute_batch("CREATE TABLE terminal_layout (id INTEGER PRIMARY KEY, value TEXT)")
            .unwrap();
        connection
            .execute(
                "INSERT INTO terminal_layout VALUES (1, ?1)",
                [initial.raw_json()],
            )
            .unwrap();
        let result = save(
            Some(directory.path()),
            &mut base,
            &mut local,
            previous.as_ref(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            local.tab().unwrap(),
            &created,
            "retry does not allocate another tab"
        );
        window.model_mut().choose_tab(&second);
        assert!(!original.unchanged(window.model()));
        window.saved(base, &result);
        assert_eq!(window.model().tab().unwrap().id, second);
        assert_eq!(window.model().workspace().unwrap().tabs.len(), 3);

        window.model_mut().choose_tab(&first);
        window.model_mut().set_focus_mode(true);
        let original = Selection::capture(window.model());
        let (mut base, mut local) = window.save_snapshot();
        let previous = local.tab().cloned();
        let result = save(
            Some(directory.path()),
            &mut base,
            &mut local,
            previous.as_ref(),
            None,
            Some((Create::Split(Direction::Right), "/launch".into())),
        )
        .unwrap();
        assert!(original.unchanged(window.model()));
        assert_eq!(window.model().tab().unwrap().tree.leaves().len(), 1);
        window.saved(base, &result);
        select_created(window.model_mut(), &local);
        assert!(!window.model().focus_mode());
        let leaves = window.model().tab().unwrap().tree.leaves();
        assert_eq!(leaves[0], previous.as_ref().unwrap().tree.leaves()[0]);
        assert!(leaves[1].empty);
        assert_eq!(leaves[1].cwd.as_deref(), Some("/saved"));
        assert_eq!(window.model().pane(), Some(leaves[1]));
    }

    #[test]
    fn snapshots_use_only_nonempty_ordinary_sessions_in_the_previous_tab() {
        use agent_interface_test_support::TmuxServer;
        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let directory = server.address().0.join("current directory");
        std::fs::create_dir(&directory).unwrap();
        let directory = directory.canonicalize().unwrap();
        let mut model = Layout::initial("/saved".into());
        model.attach(Some(Attachment {
            remote_profile: None,
            session: "external".into(),
            source_socket: Some("/external/socket".into()),
        }));
        model.split(Direction::Right, "/saved".into(), false);
        model.split(Direction::Below, "/saved".into(), true);
        let previous = model.tab().unwrap().clone();
        // Even an existing orphan session for the empty leaf must not be read.
        for leaf in previous.tree.leaves() {
            server
                .run(&[
                    "new-session",
                    "-d",
                    "-s",
                    &library::ordinary_session(&leaf.id).unwrap(),
                    "-c",
                    directory.to_str().unwrap(),
                    "sleep 60",
                ])
                .unwrap();
            let session = library::ordinary_session(&leaf.id).unwrap();
            server
                .wait_for_pane_path(&format!("={session}:"), &directory)
                .unwrap();
        }
        remember_directories(&mut model, &previous, |leaf| {
            library::remember_shell_directory(leaf, &socket)
        });
        let leaves = model.tab().unwrap().tree.leaves();
        assert_eq!(leaves[0].cwd.as_deref(), directory.to_str());
        assert_eq!(leaves[1].cwd.as_deref(), directory.to_str());
        assert_eq!(leaves[2].cwd.as_deref(), Some("/saved"));
        assert_eq!(leaves[0].attachment, previous.tree.leaves()[0].attachment);
        assert!(server.run(&["list-clients"]).unwrap().is_empty());
    }

    #[test]
    fn a_multi_leaf_tab_lists_the_ordinary_shells_once() {
        let mut model = Layout::initial("/saved".into());
        model.split(Direction::Right, "/saved".into(), false);
        model.split(Direction::Below, "/saved".into(), false);
        let previous = model.tab().unwrap().clone();
        let ids: Vec<String> = previous
            .tree
            .leaves()
            .iter()
            .map(|leaf| leaf.id.clone())
            .collect();
        // The last leaf's shell is not running.
        let running: Vec<String> = ids[..2]
            .iter()
            .map(|id| library::ordinary_session(id).unwrap())
            .collect();
        let lists = std::cell::Cell::new(0);
        let mut reads = Vec::new();
        remember_ordinary_directories(
            &mut model,
            &previous,
            || {
                lists.set(lists.get() + 1);
                Ok(Some(("/shells.sock".into(), running)))
            },
            |leaf, socket| {
                assert_eq!(socket, Path::new("/shells.sock"));
                reads.push(leaf.id.clone());
                leaf.cwd = Some("/current".into());
                Ok(())
            },
        );
        assert_eq!(lists.get(), 1);
        assert_eq!(reads, ids[..2]);
        let cwds: Vec<_> = model
            .tab()
            .unwrap()
            .tree
            .leaves()
            .iter()
            .map(|leaf| leaf.cwd.clone().unwrap())
            .collect();
        assert_eq!(cwds, ["/current", "/current", "/saved"]);
        // A failed listing is not an absent session: nothing is refreshed.
        let mut model = Layout::initial("/saved".into());
        let before = model.clone();
        let tab = model.tab().unwrap().clone();
        remember_ordinary_directories(
            &mut model,
            &tab,
            || Err(std::io::Error::other("timed out")),
            |_, _| panic!("no session is read"),
        );
        assert_eq!(model, before);
        // A tab with no terminal leaf runs no tmux at all.
        let mut model = Layout::initial("/saved".into());
        model.add_tab(None, "/saved".into(), true);
        let tab = model.tab().unwrap().clone();
        assert!(!tab.tree.leaves()[0].runs_terminal());
        remember_ordinary_directories(
            &mut model,
            &tab,
            || panic!("no shells are listed"),
            |_, _| panic!("no session is read"),
        );
    }

    #[test]
    fn a_split_in_a_profile_workspace_starts_in_its_shells_folder() {
        use agent_interface_test_support::TmuxServer;
        let server = TmuxServer::start().unwrap();
        let socket = server.socket().unwrap();
        let directory = server.address().0.join("current directory");
        std::fs::create_dir(&directory).unwrap();
        let directory = directory.canonicalize().unwrap();
        let store = tempfile::tempdir().unwrap();
        let mut base = Store::open_or_create(store.path()).unwrap().load().unwrap();
        let mut local = base.model().clone();
        local.workspaces[0].profile_id = Some("0a1b2c3d4e5f".into());
        local.add_tab(None, "/".into(), false);
        let previous = local.tab().unwrap().clone();
        let session = format!("shell-{}", previous.tree.leaves()[0].id);
        let folder = directory.to_str().unwrap();
        server
            .run(&[
                "new-session",
                "-d",
                "-s",
                &session,
                "-c",
                folder,
                "sleep 60",
            ])
            .unwrap();
        // tmux reports no folder until the pane's process has started, which
        // can come after new-session returns on a busy machine.
        let target = format!("={session}:");
        let deadline = Instant::now() + Duration::from_secs(5);
        while server
            .run(&[
                "display-message",
                "-p",
                "-t",
                &target,
                "#{pane_current_path}",
            ])
            .unwrap()
            .trim_end()
            != folder
        {
            assert!(Instant::now() < deadline, "the shell did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = save(
            Some(store.path()),
            &mut base,
            &mut local,
            Some(&previous),
            Some(socket.as_path()),
            Some((Create::Split(Direction::Right), "/launch".into())),
        )
        .unwrap();
        let leaves = local.tab().unwrap().tree.leaves();
        assert_eq!(leaves.len(), 2);
        assert!(
            leaves
                .iter()
                .all(|leaf| leaf.cwd.as_deref() == Some(folder))
        );
    }
}
