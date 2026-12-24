//! What the kernel reports, through `inotify(7)`.
//!
//! A person has few inotify instances for all their programs together, 128 on
//! many systems, and a program that finds none left fails with "Too many open
//! files". So every `Watch` of this process shares one: one descriptor, one
//! thread that reads it, and one map from the kernel's watch numbers to the
//! folders they stand for. It is there while any `Watch` is.

mod cover;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, HashMap},
    ffi::OsStr,
    fs, io,
    mem::MaybeUninit,
    os::{fd::OwnedFd, unix::ffi::OsStrExt},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, Weak},
    thread,
    time::Instant,
};

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll},
    fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags},
    io::Errno,
};

use super::{
    Touched,
    desk::{PAUSE, Shared, lock},
    records,
};
use crate::place::Place;
use cover::run;

/// The most folders watched for all worktrees together, however many the
/// system allows. A person's other programs need some too.
const MOST_FOLDERS: usize = 32_768;
/// The most events taken in at once. The kernel holds as many by default.
const MOST_EVENTS: usize = 16_384;
const BUFFER: usize = 64 * 1024;

const MASK: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVE)
    .union(WatchFlags::MODIFY)
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::ATTRIB)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF)
    .union(WatchFlags::ONLYDIR)
    .union(WatchFlags::DONT_FOLLOW)
    .union(WatchFlags::EXCL_UNLINK);
const MADE: ReadFlags = ReadFlags::CREATE.union(ReadFlags::MOVED_TO);
const GONE: ReadFlags = ReadFlags::DELETE.union(ReadFlags::MOVED_FROM);
const WRITTEN: ReadFlags = ReadFlags::MODIFY.union(ReadFlags::CLOSE_WRITE);
const SELF_GONE: ReadFlags = ReadFlags::DELETE_SELF
    .union(ReadFlags::MOVE_SELF)
    .union(ReadFlags::IGNORED);

/// Watches one worktree until it is dropped.
///
/// The first call comes once every folder is watched, and has `all` set. From
/// then on each change is followed by a call that comes after it, so a read
/// begun on that call sees the change. Calls are at least 40 ms apart, and
/// changes that go on without a pause do not hold them back.
pub struct Watch {
    pub(super) shared: Arc<Shared>,
    home: &'static Home,
}

impl Watch {
    /// Watch the worktree at `place`. This returns at once. `changed` runs on a
    /// thread that serves every `Watch`, so it must not block; one call may
    /// still be under way when the `Watch` is dropped.
    pub fn start(place: &Place, changed: impl Fn(Touched) + Send + 'static) -> Self {
        Self::start_in(&HOME, place, changed)
    }

    pub(super) fn start_in(
        home: &'static Home,
        place: &Place,
        changed: impl Fn(Touched) + Send + 'static,
    ) -> Self {
        let watch = Self {
            shared: Arc::new(Shared::new(place.clone(), Box::new(changed))),
            home,
        };
        watch.set_active(true);
        watch
    }

    /// Whether every change is told. If not, the caller has to look by itself:
    /// the first look at the worktree has not ended, the system watches no more
    /// folders, or the worktree is gone. Setting it active tries once more.
    pub fn complete(&self) -> bool {
        self.shared.complete()
    }

    /// Pause, or go on. A paused `Watch` calls nobody and costs nothing; what
    /// changed meanwhile is told when it goes on.
    pub fn set_active(&self, active: bool) {
        if !self.shared.set_active(active) {
            return;
        }
        let shared = Arc::clone(&self.shared);
        let home = self.home;
        let started = thread::Builder::new()
            .name("code-watch git".into())
            .spawn(move || run(home, &shared));
        if started.is_err() {
            self.shared.leave();
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.shared.end();
    }
}

/// Wakes the thread that reads events.
#[derive(Clone)]
struct Bell(Arc<OwnedFd>);

impl Bell {
    fn new() -> io::Result<Self> {
        let bell = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?;
        Ok(Self(Arc::new(bell)))
    }

    fn ring(&self) {
        // This fails only when it has rung for longer than anyone can count.
        let _ = rustix::io::write(&*self.0, &1_u64.to_ne_bytes());
    }

    fn quiet(&self) {
        let _ = rustix::io::read(&*self.0, &mut [0_u8; 8]);
    }
}

/// An inotify instance, and the most folders to watch with it.
pub(super) struct Instance {
    descriptor: OwnedFd,
    pub(super) most: usize,
}

pub(super) fn open() -> io::Result<Instance> {
    let allowed = fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()
        .and_then(|text| text.trim().parse::<usize>().ok())
        .unwrap_or(8_192);
    Ok(Instance {
        descriptor: inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?,
        most: (allowed / 4).min(MOST_FOLDERS),
    })
}

/// Where the shared instance is found, while there is one.
pub(super) struct Home {
    hub: Mutex<Weak<Hub>>,
    open: fn() -> io::Result<Instance>,
}

pub(super) static HOME: Home = Home::new(open);

impl Home {
    pub(super) const fn new(open: fn() -> io::Result<Instance>) -> Self {
        Self {
            hub: Mutex::new(Weak::new()),
            open,
        }
    }

    /// Have the shared instance serve `shared`, and open it if there is none.
    fn join(&self, shared: &Arc<Shared>) -> Option<(Arc<Hub>, u64)> {
        let mut standing = lock(&self.hub);
        if let Some(hub) = standing.upgrade()
            && let Some(id) = hub.add(shared)
        {
            return Some((hub, id));
        }
        let hub = Arc::new(Hub {
            instance: (self.open)().ok()?,
            bell: Bell::new().ok()?,
            state: Mutex::default(),
        });
        let id = hub.add(shared)?;
        let reader = Arc::clone(&hub);
        thread::Builder::new()
            .name("code-watch".into())
            .spawn(move || reader.serve())
            .ok()?;
        *standing = Arc::downgrade(&hub);
        Some((hub, id))
    }
}

/// The one instance, and all that is watched with it.
struct Hub {
    instance: Instance,
    bell: Bell,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    members: BTreeMap<u64, Member>,
    /// Who watches the folder behind each of the kernel's numbers. The kernel
    /// has one number for a folder, however many ask for it.
    holders: HashMap<i32, Vec<(u64, Folder)>>,
    last: u64,
    closed: bool,
}

struct Member {
    shared: Arc<Shared>,
    /// In order, so that a folder and everything below it stand together.
    folders: BTreeMap<Folder, Held>,
}

/// A folder one `Watch` watches: one of its worktree, relative to the top, or
/// one of Git's own, with its whole path.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Folder {
    git: bool,
    path: Arc<Path>,
}

struct Held {
    number: i32,
    /// The last time all folders were gone through and this one was there.
    pass: u64,
    /// Another repository. Only whether it stays one is of interest.
    shut: bool,
}

/// What came of asking the kernel to watch a folder.
enum Hold {
    /// Watched from now on. The folder may have stood elsewhere before.
    New(Option<Folder>),
    Standing,
    /// There is no such folder, or it may not be read.
    Missing,
}

/// Why not all folders could be gone through.
enum Failed {
    /// Git did not answer.
    Git,
    /// No more folders can be watched, or the worktree is gone.
    Ended,
}

impl Folder {
    fn of_files(path: &Path) -> Self {
        Self {
            git: false,
            path: path.into(),
        }
    }

    fn of_git(path: &Path) -> Self {
        Self {
            git: true,
            path: path.into(),
        }
    }

    fn holds(&self, other: &Self) -> bool {
        self.git == other.git && other.path.starts_with(&self.path)
    }

    /// Whether everything is lost with this folder.
    fn is_root(&self, shared: &Shared) -> bool {
        if self.git {
            *self.path == *shared.place.common || *self.path == *shared.place.git_dir
        } else {
            self.path.as_os_str().is_empty()
        }
    }
}

impl Hub {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn add(&self, shared: &Arc<Shared>) -> Option<u64> {
        let mut state = self.state();
        if state.closed {
            return None;
        }
        state.last += 1;
        let id = state.last;
        let bell = self.bell.clone();
        shared.joined(Box::new(move || bell.ring()));
        let member = Member {
            shared: Arc::clone(shared),
            folders: BTreeMap::new(),
        };
        state.members.insert(id, member);
        Some(id)
    }

    /// Watch the folder at `at`, which `folder` names. The map changes under
    /// the same lock, so no event comes for a number it does not know yet.
    fn hold(
        &self,
        id: u64,
        folder: Folder,
        at: &Path,
        pass: u64,
        shut: bool,
    ) -> Result<Hold, Failed> {
        let mut state = self.state();
        let state = &mut *state;
        let Some(member) = state.members.get_mut(&id) else {
            return Err(Failed::Ended);
        };
        let number = match inotify::add_watch(&self.instance.descriptor, at, MASK) {
            Ok(number) => number,
            Err(Errno::NOENT | Errno::NOTDIR | Errno::ACCESS | Errno::LOOP) => {
                return Ok(Hold::Missing);
            }
            Err(_) => return Err(Failed::Ended),
        };
        if !state.holders.contains_key(&number) && state.holders.len() >= self.instance.most {
            let _ = inotify::remove_watch(&self.instance.descriptor, number);
            return Err(Failed::Ended);
        }
        if let Some(held) = member.folders.get_mut(&folder)
            && held.number == number
        {
            held.pass = pass;
            let opened = std::mem::replace(&mut held.shut, shut) && !shut;
            return Ok(if opened {
                Hold::New(None)
            } else {
                Hold::Standing
            });
        }
        // A folder that was moved keeps its number: forget where it stood.
        let holders = state.holders.entry(number).or_default();
        let before = holders
            .iter()
            .position(|(holder, held)| *holder == id && held.git == folder.git)
            .map(|at| holders.swap_remove(at).1);
        holders.push((id, folder.clone()));
        if let Some(before) = &before {
            member.folders.remove(before);
        }
        let held = Held { number, pass, shut };
        if let Some(old) = member.folders.insert(folder.clone(), held) {
            state.unhold(&self.instance, old.number, id, &folder);
        }
        Ok(Hold::New(before))
    }

    fn holds(&self, id: u64, folder: &Folder) -> bool {
        let state = self.state();
        state
            .members
            .get(&id)
            .is_some_and(|member| member.folders.contains_key(folder))
    }

    fn is_shut(&self, id: u64, folder: &Folder) -> bool {
        let state = self.state();
        let member = state.members.get(&id);
        member
            .and_then(|member| member.folders.get(folder))
            .is_some_and(|held| held.shut)
    }

    /// Stop watching `folder` and everything below it.
    fn let_go(&self, id: u64, folder: &Folder) {
        self.state().let_go(&self.instance, id, folder);
    }

    /// Stop watching what was not there in the pass that has just ended.
    fn let_go_before(&self, id: u64, git: bool, pass: u64) {
        let mut state = self.state();
        let Some(member) = state.members.get(&id) else {
            return;
        };
        let old: Vec<Folder> = member
            .folders
            .iter()
            .filter(|(folder, held)| folder.git == git && held.pass != pass)
            .map(|(folder, _)| folder.clone())
            .collect();
        for folder in old {
            state.release(&self.instance, id, &folder);
        }
    }

    /// Say whether every folder is watched. They are not if the worktree went
    /// away while they were gone through.
    fn settle(&self, id: u64, complete: bool) {
        let state = self.state();
        if let Some(member) = state.members.get(&id) {
            let place = &member.shared.place;
            let roots = [
                Folder::of_files(Path::new("")),
                Folder::of_git(&place.common),
                Folder::of_git(&place.git_dir),
            ];
            let stand = roots.iter().all(|root| member.folders.contains_key(root));
            member.shared.set_complete(complete && stand);
        }
    }

    /// The life of the thread that reads events.
    fn serve(&self) {
        let _closing = Closing(self);
        // An error ends it as the last `Watch` does: `complete` says so.
        let _ = self.read();
    }

    fn read(&self) -> io::Result<()> {
        let mut buffer = vec![MaybeUninit::uninit(); BUFFER];
        let mut events = inotify::Reader::new(&self.instance.descriptor, &mut buffer);
        let mut pause = PAUSE;
        // Events are waiting, and are taken in at this time.
        let mut take_at: Option<Instant> = None;
        loop {
            let members = self.members();
            if members.is_empty() {
                return Ok(());
            }
            let tell_at = members.iter().filter_map(|shared| shared.tell()).min();
            // With every `Watch` paused the kernel keeps the events.
            let listening = members.iter().any(|shared| shared.desk().is_active());
            if !listening {
                take_at = None;
            }
            let until = take_at.into_iter().chain(tell_at).min();
            if self.wait(listening && take_at.is_none(), until)? {
                // What follows a first event at once is told with it.
                take_at = Some(Instant::now() + pause);
            }
            let now = Instant::now();
            if take_at.is_some_and(|at| at <= now) {
                take_at = None;
                self.take(&mut events)?;
                // Also whoever has joined since the start of this turn.
                self.members().iter().for_each(|shared| shared.nudge());
                // However much there is, half of the time is left to others.
                pause = PAUSE.max(now.elapsed());
            }
        }
    }

    /// Those who are served. Whoever has ended is let go of.
    fn members(&self) -> Vec<Arc<Shared>> {
        let mut state = self.state();
        let ended: Vec<u64> = state
            .members
            .iter()
            .filter(|(_, member)| member.shared.desk().has_ended())
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            let everything = [
                Folder::of_files(Path::new("")),
                Folder::of_git(Path::new("/")),
            ];
            for folder in everything {
                state.let_go(&self.instance, id, &folder);
            }
            state.members.remove(&id);
        }
        // Whoever comes now opens an instance of their own.
        state.closed = state.members.is_empty();
        let members = state.members.values();
        members.map(|member| Arc::clone(&member.shared)).collect()
    }

    /// Sleep until the bell rings, `until` comes or, if `listening`, events
    /// are there. Says whether they are.
    fn wait(&self, listening: bool, until: Option<Instant>) -> io::Result<bool> {
        let timeout = until
            .map(|until| until.saturating_duration_since(Instant::now()))
            .map(Timespec::try_from)
            .transpose()
            .map_err(io::Error::other)?;
        let mut ends = [
            PollFd::new(&*self.bell.0, PollFlags::IN),
            PollFd::new(&self.instance.descriptor, PollFlags::IN),
        ];
        let asked = if listening { 2 } else { 1 };
        match poll(&mut ends[..asked], timeout.as_ref()) {
            Ok(_) => {}
            Err(Errno::INTR) => return Ok(false),
            Err(error) => return Err(error.into()),
        }
        if !ends[0].revents().is_empty() {
            self.bell.quiet();
        }
        Ok(listening && !ends[1].revents().is_empty())
    }

    /// Take in the events that wait.
    fn take(&self, events: &mut inotify::Reader<'_, &OwnedFd>) -> io::Result<()> {
        for taken in 0.. {
            if taken >= MOST_EVENTS && events.is_buffer_empty() {
                break;
            }
            match events.next() {
                Ok(event) => self.state().note(&self.instance, &event),
                Err(Errno::AGAIN) => break,
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

/// Tells everyone still served that nothing more will come.
struct Closing<'a>(&'a Hub);

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.closed = true;
        for member in std::mem::take(&mut state.members).into_values() {
            member.shared.cut();
        }
    }
}

impl State {
    /// Remove one holder of a number, and the kernel's watch with the last.
    fn unhold(&mut self, instance: &Instance, number: i32, id: u64, folder: &Folder) {
        let Some(holders) = self.holders.get_mut(&number) else {
            return;
        };
        holders.retain(|(holder, held)| *holder != id || held != folder);
        if holders.is_empty() {
            self.holders.remove(&number);
            // The kernel has done so already when the folder was deleted.
            let _ = inotify::remove_watch(&instance.descriptor, number);
        }
    }

    fn release(&mut self, instance: &Instance, id: u64, folder: &Folder) {
        let member = self.members.get_mut(&id);
        if let Some(held) = member.and_then(|member| member.folders.remove(folder)) {
            self.unhold(instance, held.number, id, folder);
        }
    }

    /// Stop watching `folder` and everything below it. Says whether any of it
    /// was watched.
    fn let_go(&mut self, instance: &Instance, id: u64, folder: &Folder) -> bool {
        let Some(member) = self.members.get(&id) else {
            return false;
        };
        let below: Vec<Folder> = member
            .folders
            .range(folder.clone()..)
            .map(|(held, _)| held)
            .take_while(|held| folder.holds(held))
            .cloned()
            .collect();
        for folder in &below {
            self.release(instance, id, folder);
        }
        !below.is_empty()
    }

    fn note(&mut self, instance: &Instance, event: &inotify::Event<'_>) {
        let flags = event.events();
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            for member in self.members.values() {
                member.shared.desk().lost();
            }
            return;
        }
        // A number is unknown only after its folder was let go of, and then the
        // folder itself was told.
        let Some(holders) = self.holders.get(&event.wd()).cloned() else {
            return;
        };
        let name = event
            .file_name()
            .map(|name| OsStr::from_bytes(name.to_bytes()));
        for (id, folder) in &holders {
            match name {
                Some(name) if folder.git => self.note_record(*id, folder, name, flags),
                Some(name) => self.note_file(instance, *id, folder, name, flags),
                None if flags.intersects(SELF_GONE) => self.note_gone(instance, *id, folder),
                None => {}
            }
            if flags.contains(ReadFlags::IGNORED) {
                self.release(instance, *id, folder);
            }
        }
    }

    /// Something happened to `name` in a folder of the worktree.
    fn note_file(
        &mut self,
        instance: &Instance,
        id: u64,
        folder: &Folder,
        name: &OsStr,
        flags: ReadFlags,
    ) {
        let Some(member) = self.members.get(&id) else {
            return;
        };
        let shared = Arc::clone(&member.shared);
        let moved = flags.intersects(MADE.union(GONE));
        if name == ".git" {
            // Another repository begins or ends here. The top's own `.git` is
            // among Git's folders.
            if moved && !folder.is_root(&shared) {
                let mut desk = shared.desk();
                desk.out.add(folder.path.to_path_buf());
                desk.folder(folder.path.to_path_buf());
            }
            return;
        }
        if member.folders.get(folder).is_none_or(|held| held.shut) {
            return;
        }
        let path = folder.path.join(name);
        if flags.contains(ReadFlags::ISDIR) {
            // It, or what is in it, may be readable only now.
            let allowed = flags.contains(ReadFlags::ATTRIB);
            // Watched while it was shut, so its files could not be read.
            let watched = member
                .folders
                .get(&Folder::of_files(&path))
                .is_some_and(|held| !held.shut);
            let gone = flags.intersects(GONE);
            let held = gone && self.let_go(instance, id, &Folder::of_files(&path));
            let mut desk = shared.desk();
            if held {
                desk.out.add(path);
            } else if gone {
                // Ignored, or gone before it was watched. Git has to say.
                desk.folder_gone(path);
            } else if allowed || flags.intersects(MADE) {
                if allowed && watched {
                    desk.out.add(path.clone());
                }
                desk.folder(path);
            }
            return;
        }
        let mut desk = shared.desk();
        if name == ".gitignore" && (moved || flags.intersects(WRITTEN)) {
            desk.rules_changed();
        }
        desk.file(path);
    }

    /// Something happened to `name` in one of Git's own folders.
    fn note_record(&self, id: u64, folder: &Folder, name: &OsStr, flags: ReadFlags) {
        let moved = flags.intersects(MADE.union(GONE));
        // Git writes beside a file and then renames. Only the end of it counts.
        let unfinished = name.as_bytes().ends_with(b".lock");
        if unfinished || !(moved || flags.intersects(WRITTEN)) {
            return;
        }
        let Some(Member { shared, .. }) = self.members.get(&id) else {
            return;
        };
        let path = folder.path.join(name);
        let mut desk = shared.desk();
        if path == records::index(&shared.place) {
            desk.index_changed();
        } else if path == records::exclude(&shared.place) {
            desk.rules_changed();
        } else if desk.records.count(&path, moved) {
            desk.records_changed();
        }
    }

    /// A folder itself was deleted or moved away. The folder above it tells
    /// that too, except for those that stand first.
    fn note_gone(&mut self, instance: &Instance, id: u64, folder: &Folder) {
        let Some(shared) = self
            .members
            .get(&id)
            .map(|member| Arc::clone(&member.shared))
        else {
            return;
        };
        if !folder.is_root(&shared) {
            return;
        }
        self.let_go(instance, id, folder);
        shared.set_complete(false);
        let mut desk = shared.desk();
        if folder.git {
            desk.records_changed();
        } else {
            desk.out.lose();
        }
    }
}
