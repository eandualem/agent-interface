//! What is asked of Git: which of the changed files and folders count, and in
//! which folders nothing does. What is left out here costs nothing from then on.

use std::{
    collections::{BTreeSet, HashSet},
    io, mem,
    path::{Path, PathBuf},
};

use super::{
    above,
    ear::{Ear, LeftOut},
    found, is_folder, is_there,
    system::Streams,
};
use crate::{
    Until,
    git::ReadError,
    place::Place,
    tree::TIMEOUT,
    watch::{
        MOST, Touched,
        desk::{Shared, Work},
        records::Records,
        rules::{Rules, outermost},
    },
};

/// How often everything is gone through for one call, at most, because the
/// stream had to be exchanged again.
const ROUNDS: usize = 4;

pub(super) struct Judge<'a> {
    shared: &'a Shared,
    ear: &'a Ear,
    streams: Streams<'a>,
    rules: Option<Rules>,
}

/// Why not everything could be judged.
enum Failed {
    /// Git did not answer.
    Git,
    /// The worktree is gone, or no other stream could start.
    Ended(io::Error),
}

impl From<ReadError> for Failed {
    fn from(_: ReadError) -> Self {
        Self::Git
    }
}

impl From<io::Error> for Failed {
    fn from(error: io::Error) -> Self {
        Self::Ended(error)
    }
}

impl<'a> Judge<'a> {
    pub(super) fn new(shared: &'a Shared, ear: &'a Ear, streams: Streams<'a>) -> Self {
        Self {
            shared,
            ear,
            streams,
            rules: None,
        }
    }

    /// Answer the questions in `work` and have it told. An error says that
    /// nothing is heard any more.
    pub(super) fn answer(&mut self, mut work: Work) -> io::Result<()> {
        let mut learned = Touched::default();
        let mut done = self.go_through(&mut work, &mut learned);
        if matches!(done, Err(Failed::Git)) {
            count_all(&mut work, &mut learned);
            // Git also gives up when a folder it is asked about has just become
            // a link. A second look finds what is there now.
            work.anew = true;
            done = self.go_through(&mut work, &mut learned);
        }
        // A new stream has not heard what was written just before it began, and
        // that can have been a rule. So it is as at a start: all is gone through
        // while it runs, and only then everything counts as changed.
        for _ in 1..ROUNDS {
            if !matches!(done, Ok(true)) {
                break;
            }
            learned.lose();
            work.anew = true;
            done = self.go_through(&mut work, &mut learned);
        }
        match done {
            Ok(false) if work.anew => self.shared.settle(true),
            Ok(false) => {}
            Ok(true) => {
                learned.lose();
                self.shared.settle(false);
                self.shared.desk().work.anew = true;
            }
            Err(Failed::Git) => self.shared.settle(false),
            Err(Failed::Ended(error)) => return Err(error),
        }
        self.shared.finish(learned);
        Ok(())
    }

    /// Says whether another stream took over.
    fn go_through(&mut self, work: &mut Work, learned: &mut Touched) -> Result<bool, Failed> {
        // First of all, since the rules stay if they cannot be read anew.
        if (work.anew || work.index)
            && let Some(rules) = &mut self.rules
        {
            rules.forget_tracked();
        }
        if work.anew || work.git {
            self.look_at_git(learned)?;
        }
        if work.anew || self.rules.is_none() {
            self.rules = Some(Rules::read(&self.shared.place.top, &self.soon())?);
        }
        let Some(rules) = &self.rules else {
            return Ok(false);
        };

        let before = self.ear.left_out();
        let mut left_out = before.clone();
        if work.anew {
            left_out = LeftOut {
                ignored: rules.ignored_folders(&self.soon())?,
                others: BTreeSet::new(),
            };
        } else if work.index && !before.ignored.is_empty() {
            let tracked = rules.tracked_though_ignored(&self.soon())?;
            left_out.ignored.retain(|folder| !tracked.contains(folder));
        }
        let ignored = self.ask(rules, work, &mut left_out, learned)?;

        {
            // Looked at and put in under one lock: rules that change after this
            // bring the next questions, and those begin with these folders.
            let mut desk = self.shared.desk();
            if !desk.answered(work, |name| ignored.contains(name)) {
                desk.work.anew |= work.anew;
                desk.work.folders.extend(work.folders.iter().cloned());
                drop(desk);
                count_all(work, learned);
                return Ok(false);
            }
            self.ear.leave_out(left_out.clone());
        }
        let place = &self.shared.place;
        for folder in &before.ignored {
            let stays = left_out.ignored.contains(folder) || left_out.holds(folder);
            if !stays && is_folder(place, folder) {
                learned.add(folder.clone());
            }
        }
        let told = [&mut work.names, &mut work.folders];
        for path in told.into_iter().flat_map(mem::take) {
            if !ignored.contains(&path) {
                learned.add(path);
            }
        }
        Ok(left_out != before && self.streams.leave_out(&left_out.ignored)?)
    }

    /// Learn which of Git's own files count, and whether the worktree is there.
    fn look_at_git(&self, learned: &mut Touched) -> Result<(), Failed> {
        let place = &self.shared.place;
        loop {
            is_there(place)?;
            let records = Records::of(place);
            let mut desk = self.shared.desk();
            if desk.records == records {
                return Ok(());
            }
            // What came before the ear knew of these is found by looking again.
            desk.records = records;
            learned.git = true;
        }
    }

    /// Ask about the names and folders in `work`, and change `left_out` by the
    /// answers. Gives all of them that are ignored.
    fn ask(
        &self,
        rules: &Rules,
        work: &mut Work,
        left_out: &mut LeftOut,
        learned: &mut Touched,
    ) -> Result<HashSet<PathBuf>, ReadError> {
        let place = &self.shared.place;
        left_out
            .others
            .retain(|folder| is_other_repository(place, folder));
        // For another folder at the same path the same rules hold, and none for
        // one that went. For a file or a link there are others.
        work.folders
            .retain(|folder| !left_out.ignored.contains(folder));
        left_out.ignored.retain(|folder| {
            !work.names.contains(folder) || found(place, folder).is_none_or(|found| found.is_dir())
        });

        // What lies in a folder that is told, or left out, is not asked about.
        let mut plain = HashSet::new();
        let mut is_inside = |path: &Path| {
            left_out.holds(path)
                || above(path).any(|above| {
                    let is_other = !plain.contains(above) && is_other_repository(place, above);
                    if is_other {
                        left_out.others.insert(above.to_path_buf());
                    } else {
                        plain.insert(above.to_path_buf());
                    }
                    is_other
                })
        };
        work.folders = outermost(mem::take(&mut work.folders));
        work.folders.retain(|folder| !is_inside(folder));
        let told = &work.folders;
        work.names
            .retain(|name| !above(name).any(|above| told.contains(above)) && !is_inside(name));

        // With them the folders above, as one of those may be ignored, and what
        // was left out in a folder that may have other rules now.
        let mut folders = BTreeSet::new();
        for path in work.folders.iter().chain(&work.names) {
            folders.extend(above(path).map(Path::to_path_buf));
        }
        for folder in &work.folders {
            let below = left_out.ignored.iter();
            folders.extend(below.filter(|other| other.starts_with(folder)).cloned());
            folders.insert(folder.clone());
        }
        // A file that took the place of a folder tells for both.
        folders.retain(|folder| !work.names.contains(folder));
        let asked = folders.iter().map(|folder| {
            // Git cannot see any more that this was a folder, and the slash says
            // so. Of one that is there it would make Git ask the rules in it.
            if is_folder(place, folder) {
                folder.clone()
            } else {
                folder.join("")
            }
        });
        let asked: Vec<PathBuf> = asked.chain(work.names.iter().cloned()).collect();
        let ignored = rules.ignored(&asked, &self.soon())?;

        left_out
            .ignored
            .retain(|folder| !folders.contains(folder) || ignored.contains(folder));
        for folder in folders.iter().chain(&work.names) {
            if ignored.contains(folder) && is_folder(place, folder) {
                left_out.ignore(folder);
            }
        }
        for folder in &work.folders {
            if !ignored.contains(folder) && is_other_repository(place, folder) {
                left_out.ignored.retain(|other| !other.starts_with(folder));
                left_out.others.insert(folder.clone());
            }
        }
        // Folders that come and go under ever new names do not add up.
        if left_out.ignored.len() > MOST {
            left_out.ignored.retain(|folder| is_folder(place, folder));
        }
        // Git looks at the disk. Where a folder has taken the place of a file, it
        // speaks of the folder, and nobody knows of the file.
        work.names.retain(|name| {
            let replaced = ignored.contains(name) && is_folder(place, name);
            if replaced {
                learned.add(name.clone());
            }
            !replaced
        });
        Ok(ignored)
    }

    /// The time by which one question to Git has to be answered.
    fn soon(&self) -> Until {
        self.shared.until.renewed(TIMEOUT)
    }
}

/// What nobody could judge counts.
fn count_all(work: &mut Work, learned: &mut Touched) {
    let unjudged = [&mut work.names, &mut work.folders];
    for path in unjudged.into_iter().flat_map(mem::take) {
        learned.add(path);
    }
}

fn is_other_repository(place: &Place, folder: &Path) -> bool {
    found(place, &folder.join(".git")).is_some()
}
