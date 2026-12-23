//! Which folders to watch, and which changed files count. Git is asked for
//! both, on a thread of the `Watch` it is for, so that a slow answer holds up
//! no other.
//!
//! A folder is watched first and listed for the folders in it afterwards, so
//! nothing made in between is missed. What stood in a folder before it was
//! watched is told by naming the folder.

use std::{
    collections::HashSet,
    fs, mem,
    path::{Path, PathBuf},
    sync::Arc,
};

use super::{Failed, Folder, Hold, Home, Hub};
use crate::{
    Until,
    git::ReadError,
    tree::TIMEOUT,
    watch::{
        Touched,
        desk::{Shared, Work},
        records::{self, Records},
        rules::Rules,
    },
};

/// The life of the thread that asks Git for one `Watch`.
pub(in crate::watch) fn run(home: &Home, shared: &Arc<Shared>) {
    loop {
        if let Some((hub, id)) = home.join(shared) {
            let mut cover = Cover {
                hub,
                id,
                shared: Arc::clone(shared),
                rules: None,
                pass: 0,
            };
            while let Some(work) = shared.next_work() {
                cover.answer(work);
            }
        }
        if shared.leave() {
            return;
        }
    }
}

struct Cover {
    hub: Arc<Hub>,
    id: u64,
    shared: Arc<Shared>,
    rules: Option<Rules>,
    /// Counts how often folders were gone through.
    pass: u64,
}

impl From<ReadError> for Failed {
    fn from(_: ReadError) -> Self {
        Self::Git
    }
}

impl Cover {
    fn answer(&mut self, mut work: Work) {
        let mut learned = Touched::default();
        let mut done = self.go_through(&mut work, &mut learned);
        if done.is_err() {
            // What nobody could judge counts.
            let unjudged = [&mut work.names, &mut work.gone, &mut work.folders];
            for path in unjudged.into_iter().flat_map(mem::take) {
                learned.add(path);
            }
        }
        if matches!(done, Err(Failed::Git)) {
            // Git also gives up when a folder it is asked about has just become
            // a link. A second look finds what is there now.
            work.anew = true;
            done = self.go_through(&mut work, &mut learned);
        }
        match done {
            Ok(()) if work.anew => self.hub.settle(self.id, true),
            Ok(()) => {}
            Err(_) => self.hub.settle(self.id, false),
        }
        self.shared.finish(learned);
    }

    fn go_through(&mut self, work: &mut Work, learned: &mut Touched) -> Result<(), Failed> {
        self.pass += 1;
        // First of all, since the rules stay if they cannot be read anew.
        if (work.anew || work.index)
            && let Some(rules) = &mut self.rules
        {
            rules.forget_tracked();
        }
        if work.anew || work.git {
            self.go_through_git(work.anew, learned)?;
        }
        if work.anew || self.rules.is_none() {
            self.rules = Some(Rules::read(&self.shared.place.top, &self.soon())?);
        }
        let Some(rules) = &self.rules else {
            return Ok(());
        };

        let mut with_files = HashSet::new();
        let mut enter = vec![PathBuf::new()];
        let mut unsure = Vec::new();
        if work.anew {
            with_files = rules.with_files(&[], &self.soon())?;
        } else {
            let mut from = self.outermost(work);
            if !from.is_empty() {
                with_files = rules.with_files(&from, &self.soon())?;
            }
            if work.index {
                for folder in rules.tracked_though_ignored(&self.soon())? {
                    if !self.hub.holds(self.id, &Folder::of_files(&folder)) {
                        from.push(folder.clone());
                    }
                    with_files.insert(folder);
                }
            }
            (enter, unsure) = from
                .into_iter()
                .partition(|folder| with_files.contains(folder));
        }
        // What a name stood in is gone if it is not watched, and was told.
        let stands = |name: &PathBuf| {
            let folder = name.parent().unwrap_or(Path::new(""));
            self.hub.holds(self.id, &Folder::of_files(folder))
        };
        work.names.retain(stands);
        // A file that took the place of a folder tells for both.
        let names = &work.names;
        work.gone
            .retain(|folder| stands(folder) && !names.contains(folder));

        loop {
            while let Some(folder) = enter.pop() {
                for below in self.enter(&folder, learned)? {
                    if with_files.contains(&below) {
                        enter.push(below);
                    } else {
                        unsure.push(below);
                    }
                }
            }
            if unsure.is_empty() && work.names.is_empty() && work.gone.is_empty() {
                break;
            }
            // Git cannot see any more that these were folders. A slash at the
            // end says so, and is no part of the path that is told.
            let gone = work.gone.iter().map(|folder| folder.join(""));
            let there = unsure.iter().chain(&work.names).cloned();
            let asked: Vec<PathBuf> = there.chain(gone).collect();
            let ignored = rules.ignored(&asked, &self.soon())?;
            // Git looks at the disk. Where a folder has taken the place of a
            // file, it speaks of the folder, and nobody knows of the file.
            work.names.retain(|name| {
                let replaced = ignored.contains(name) && self.is_folder(name);
                if replaced {
                    learned.add(name.clone());
                }
                !replaced
            });
            self.shared
                .desk()
                .answered(work, |name| ignored.contains(name));
            let changed = [&mut work.names, &mut work.gone];
            for path in changed.into_iter().flat_map(mem::take) {
                if !ignored.contains(&path) {
                    learned.add(path);
                }
            }
            for folder in mem::take(&mut unsure) {
                if ignored.contains(&folder) {
                    self.hub.let_go(self.id, &Folder::of_files(&folder));
                } else if self.is_other_repository(&folder) {
                    self.shut(&folder, learned)?;
                } else {
                    enter.push(folder);
                }
            }
        }
        if work.anew {
            self.hub.let_go_before(self.id, false, self.pass);
        }
        Ok(())
    }

    /// The time by which one question to Git has to be answered.
    fn soon(&self) -> Until {
        self.shared.until.renewed(TIMEOUT)
    }

    /// The new folders of `work` that are not below another of them. Those that
    /// are gone again, or stand in a folder that is not watched, do not count.
    fn outermost(&self, work: &Work) -> Vec<PathBuf> {
        let mut outermost: Vec<PathBuf> = Vec::new();
        for folder in &work.folders {
            let below = outermost
                .last()
                .is_some_and(|above| folder.starts_with(above));
            let above = folder.parent().unwrap_or(Path::new(""));
            if !below && self.hub.holds(self.id, &Folder::of_files(above)) && self.is_folder(folder)
            {
                outermost.push(folder.clone());
            }
        }
        outermost
    }

    /// Watch `folder`, and tell it if it was not watched there before. Says
    /// whether it is there.
    fn watch(&self, folder: &Path, shut: bool, learned: &mut Touched) -> Result<bool, Failed> {
        let at = self.shared.place.top.join(folder);
        match self.hold(Folder::of_files(folder), &at, shut)? {
            Hold::New(before) => {
                if let Some(before) = before {
                    learned.add(before.path.to_path_buf());
                }
                if !learned.has(folder) {
                    learned.add(folder.to_path_buf());
                }
            }
            Hold::Standing => {}
            Hold::Missing => return Ok(false),
        }
        Ok(true)
    }

    /// Watch `folder` and say which folders stand in it.
    fn enter(&self, folder: &Path, learned: &mut Touched) -> Result<Vec<PathBuf>, Failed> {
        if !self.watch(folder, false, learned)? {
            if folder.as_os_str().is_empty() {
                return Err(Failed::Ended);
            }
            return Ok(Vec::new());
        }
        let Ok(entries) = fs::read_dir(self.shared.place.top.join(folder)) else {
            return Ok(Vec::new());
        };
        Ok(entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.file_name())
            .filter(|name| name != ".git")
            .map(|name| folder.join(name))
            .collect())
    }

    fn is_folder(&self, path: &Path) -> bool {
        fs::symlink_metadata(self.shared.place.top.join(path)).is_ok_and(|found| found.is_dir())
    }

    fn is_other_repository(&self, folder: &Path) -> bool {
        let git = self.shared.place.top.join(folder).join(".git");
        fs::symlink_metadata(git).is_ok()
    }

    /// Watch another repository only for whether it stays one.
    fn shut(&self, folder: &Path, learned: &mut Touched) -> Result<(), Failed> {
        let held = Folder::of_files(folder);
        if !self.hub.is_shut(self.id, &held) {
            self.hub.let_go(self.id, &held);
        }
        self.watch(folder, true, learned)?;
        Ok(())
    }

    fn go_through_git(&self, anew: bool, learned: &mut Touched) -> Result<(), Failed> {
        let place = &self.shared.place;
        let exclude = records::exclude(place);
        let mut found = false;
        // What was made before its folder was watched is found by looking again.
        let records = loop {
            let records = Records::of(place);
            let mut more = false;
            for home in records.homes() {
                match self.hold(Folder::of_git(home), home, false)? {
                    Hold::New(_) => {
                        more = true;
                        if !anew && exclude.parent() == Some(home) {
                            self.shared.desk().rules_changed();
                        }
                    }
                    Hold::Standing => {}
                    Hold::Missing if home == place.common || home == place.git_dir => {
                        return Err(Failed::Ended);
                    }
                    Hold::Missing => {}
                }
            }
            if !more {
                break records;
            }
            found = true;
        };
        self.hub.let_go_before(self.id, true, self.pass);
        let mut desk = self.shared.desk();
        if found || desk.records != records {
            learned.git = true;
            desk.records = records;
        }
        Ok(())
    }

    fn hold(&self, folder: Folder, at: &Path, shut: bool) -> Result<Hold, Failed> {
        self.hub.hold(self.id, folder, at, self.pass, shut)
    }
}
