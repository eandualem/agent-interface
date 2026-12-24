//! One block of the bench: changes, or a time in which nothing may be told, what
//! was told of it, and what it took the process that watches.

use std::{mem, path::Path, time::Duration};

use super::{
    fixture::{Fixture, source},
    listener::{CALL, How, Listener, What, millis},
    report::Report,
    system::now,
};

/// The most milliseconds from a change to its call.
pub const SLOWEST: f64 = 2_000.0;

/// The worktree, and a process that watches it.
pub struct Bench<'a> {
    pub fixture: &'a Fixture,
    pub program: &'a Path,
    pub listener: Listener,
}

/// How a change was told.
pub enum Told {
    /// By a call after its end, so many milliseconds later.
    After(How, f64),
    /// Only by a call that came before its end. Git, or this process if it was
    /// held up, can go on for a while after the last write.
    During,
}

/// Changes made one after another, and the calls about them.
#[derive(Default)]
pub struct Turns {
    /// Milliseconds from the end of a change to its call, in order.
    waited: Vec<f64>,
    exact: usize,
    ancestor: usize,
    all: usize,
    during: usize,
    /// Also what came before a change to prepare it.
    lost: usize,
    /// Calls less than 40 ms after the one before.
    close: u64,
    /// For each change alone, without what prepared it.
    calls: Vec<u64>,
    alls: Vec<u64>,
    git_runs: Vec<u64>,
}

impl<'a> Bench<'a> {
    /// All files as at the start, and a new process that watches them.
    pub fn new(fixture: &'a Fixture, program: &'a Path) -> Self {
        fixture.restore();
        let mut listener = Listener::new(program, &fixture.top);
        listener.start();
        Self {
            fixture,
            program,
            listener,
        }
    }

    /// Do a block, and see that every change is told at its start and its end.
    pub fn whole<T>(
        &mut self,
        report: &mut Report,
        key: &str,
        block: &mut impl FnMut(&mut Self, &mut Report, &str) -> T,
    ) -> T {
        self.demand_complete(report, &format!("{key}.complete_at_start"));
        let found = block(self, report, key);
        self.demand_complete(report, &format!("{key}.complete_at_end"));
        found
    }

    pub fn demand_complete(&mut self, report: &mut Report, key: &str) {
        let answer = self.listener.ask("complete");
        if answer != "yes" {
            report.say(&format!("{key}.why"), &answer);
        }
        report.demand(key, answer == "yes");
    }

    /// Do a block that gives a number with a limit, and something else. If the
    /// number is over the limit the block is done once more, as a Mac may be busy
    /// with something else, and that counts. It begins from the start then, with
    /// all files as they were and a new process, or it would be another block.
    pub fn within<T>(
        &mut self,
        report: &mut Report,
        key: &str,
        what: &str,
        limit: f64,
        mut block: impl FnMut(&mut Self, &mut Report, &str) -> (Option<f64>, T),
    ) -> T {
        let mut key = key.to_owned();
        let (mut value, mut found) = self.whole(report, &key, &mut block);
        if value.is_some_and(|value| value > limit) {
            report.number(&format!("{key}.{what}"), value);
            let anew = Self::new(self.fixture, self.program);
            mem::replace(self, anew).listener.end();
            self.listener.quiet();
            key.push_str(".again");
            (value, found) = self.whole(report, &key, &mut block);
        }
        report.number(&format!("{key}.{what}"), value);
        // What cannot be read is not within it.
        let is_within = value.is_some_and(|value| value <= limit);
        report.demand(&format!("{key}.{what}_at_most_{limit}"), is_within);
        found
    }

    /// Make a change `count` times, each time when all is quiet. `prepare` comes
    /// before each and says whether it was told. `change` ends with a [`make`],
    /// and what it does ahead of that belongs to the turn but is not timed.
    ///
    /// [`make`]: Self::make
    pub fn changes(
        &mut self,
        report: &mut Report,
        key: &str,
        count: usize,
        mut prepare: impl FnMut(&mut Self, usize) -> bool,
        mut change: impl FnMut(&mut Self, usize) -> Option<Told>,
    ) -> Turns {
        self.within(report, key, "max_ms", SLOWEST, |bench, report, key| {
            let turns = bench.turns(count, &mut prepare, &mut change);
            turns.tell(report, key);
            (turns.slowest(), turns)
        })
    }

    pub fn turns(
        &mut self,
        count: usize,
        prepare: &mut impl FnMut(&mut Self, usize) -> bool,
        change: &mut impl FnMut(&mut Self, usize) -> Option<Told>,
    ) -> Turns {
        let mut turns = Turns::default();
        for turn in 0..count {
            self.listener.forget();
            if !prepare(self, turn) {
                turns.lost += 1;
            }
            turns.close += self.listener.counts().close;
            self.listener.forget();
            let runs = self.listener.used().runs;
            match change(self, turn) {
                Some(Told::After(how, waited)) => {
                    turns.waited.push(waited);
                    match how {
                        How::Exact => turns.exact += 1,
                        How::Ancestor => turns.ancestor += 1,
                        How::All => turns.all += 1,
                    }
                }
                Some(Told::During) => turns.during += 1,
                None => turns.lost += 1,
            }
            self.listener.quiet();
            let counts = self.listener.counts();
            turns.close += counts.close;
            turns.calls.push(counts.calls);
            turns.alls.push(counts.alls);
            turns.git_runs.push(self.listener.used().runs - runs);
        }
        turns.waited.sort_by(f64::total_cmp);
        turns
    }

    /// Make a change and wait for the call about it. None if it was not told.
    pub fn make(&mut self, change: impl FnOnce(&Fixture) -> What) -> Option<Told> {
        let before = now();
        let what = change(self.fixture);
        let after = now();
        let listener = &mut self.listener;
        // If it was told already there may be no other call.
        let wait = if listener.covered(&what, before, after).is_some() {
            Duration::from_millis(SLOWEST as u64)
        } else {
            CALL
        };
        let told = listener.wait(&what, after, after + wait.as_nanos() as u64);
        if let Some((how, at)) = told {
            return Some(Told::After(how, millis(after, at)));
        }
        let during = listener.covered(&what, before, after);
        during.map(|_| Told::During)
    }

    /// Do something nothing may be told of and Git may not run for, and see that an
    /// edit after it is told by its name. Gives the milliseconds of processor time
    /// it took the process that watches.
    pub fn silent(
        &mut self,
        report: &mut Report,
        key: &str,
        what: impl FnOnce(&Fixture),
    ) -> Option<f64> {
        self.listener.forget();
        let before = self.listener.used();
        what(self.fixture);
        let after = self.listener.used();
        report.demand(&format!("{key}.without_git"), after.runs == before.runs);
        let since = now();
        self.make(|fixture| edit(fixture, 0));
        self.listener.quiet();
        // Until now, as its folder can be told before it, and a word about the
        // silence can come late.
        let edited = source(0, 1);
        let is_named = self.listener.is_named(&edited, since, now());
        report.demand(&format!("{key}.then_an_edit_is_named"), is_named);
        let calls = self.listener.calls_besides(&edited);
        report.say(&format!("{key}.calls"), calls);
        report.demand(&format!("{key}.is_silent"), calls == 0);
        Some(after.own? - before.own?)
    }
}

impl Turns {
    /// How many were told by a call after their end.
    pub fn told_after(&self) -> usize {
        self.waited.len()
    }

    /// Of those alone. None if there are none.
    pub fn median(&self) -> Option<f64> {
        let middle = self.waited.len() / 2;
        let above = *self.waited.get(middle)?;
        if self.waited.len().is_multiple_of(2) {
            return Some((self.waited[middle - 1] + above) / 2.0);
        }
        Some(above)
    }

    /// Nobody waited for a call that came before the end of its change.
    pub fn slowest(&self) -> Option<f64> {
        let waited = self.waited.last().copied();
        waited.or((self.during > 0).then_some(0.0))
    }

    pub fn tell(&self, report: &mut Report, key: &str) {
        let each = |counts: &[u64]| {
            let counts: Vec<String> = counts.iter().map(u64::to_string).collect();
            counts.join(" ")
        };
        report.number(&format!("{key}.median_ms"), self.median());
        report.say(&format!("{key}.told_exact"), self.exact);
        report.say(&format!("{key}.told_by_folder"), self.ancestor);
        report.say(&format!("{key}.told_by_all"), self.all);
        report.say(&format!("{key}.told_during"), self.during);
        report.say(&format!("{key}.calls"), each(&self.calls));
        report.say(&format!("{key}.calls_with_all"), each(&self.alls));
        report.say(&format!("{key}.git_runs"), each(&self.git_runs));
        report.demand(&format!("{key}.nothing_lost"), self.lost == 0);
        report.demand(&format!("{key}.calls_apart"), self.close == 0);
    }
}

/// Write over a tracked file of this folder, each time with something else.
pub fn edit(fixture: &Fixture, folder: usize) -> What {
    let name = source(folder, 1);
    fixture.write(&name, &format!("{}\n", now()));
    What::At(name)
}
