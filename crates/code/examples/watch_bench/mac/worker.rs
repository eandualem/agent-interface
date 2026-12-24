//! The process that has the watch. It gives one line for each line it gets and
//! does nothing on its own, so no answer is on its way while something is
//! measured. It ends when there are no more lines, also if the driver died.

use std::{
    io,
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex, PoisonError},
};

use agent_interface_code::{
    git,
    place::{self, Place},
    watch::{Touched, Watch},
};

use super::{
    hex,
    system::{memory, now, own_time, time_of_children},
};

/// Calls of the watch are at least so far apart, in nanoseconds.
const APART: u64 = 40_000_000;

/// A call of the watch.
struct Call {
    at: u64,
    touched: Touched,
}

struct Worker {
    place: Place,
    watch: Option<Watch>,
    calls: Arc<Mutex<Vec<Call>>>,
}

pub fn run(top: &Path) -> ExitCode {
    let Some(place) = place::find(top) else {
        eprintln!("{} is no worktree", top.display());
        return ExitCode::FAILURE;
    };
    let mut worker = Worker {
        place,
        watch: None,
        calls: Arc::default(),
    };
    for line in io::stdin().lines() {
        let Ok(line) = line else { break };
        println!("{}", worker.answer(&line));
    }
    ExitCode::SUCCESS
}

impl Worker {
    fn answer(&mut self, line: &str) -> String {
        let (question, rest) = line.split_once(' ').unwrap_or((line, ""));
        let calls = Arc::clone(&self.calls);
        let mut calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
        match question {
            "start" => {
                drop(calls);
                self.start()
            }
            // Whether every change is told, and if not, why.
            "complete" => {
                let watch = self.watch.as_ref();
                match watch.map(|watch| (watch.complete(), watch.refused())) {
                    Some((true, _)) => "yes".to_owned(),
                    Some((false, why)) => format!("no: {}", why.unwrap_or_default()),
                    None => "no: not started".to_owned(),
                }
            }
            // The time of the last call.
            "last" => calls.last().map_or(0, |call| call.at).to_string(),
            "forget" => {
                calls.clear();
                "forgotten".to_owned()
            }
            // All calls, those that say `all`, and those too soon after another.
            "counts" => {
                let all = calls.iter().filter(|call| call.touched.all).count();
                let close = calls.windows(2).filter(|two| two[1].at - two[0].at < APART);
                format!("{} {all} {}", calls.len(), close.count())
            }
            // The first call between two times that is about something.
            "covers" => covers(&calls, rest),
            // The names told between two times of what lies in a folder.
            "named" => named(&calls, rest),
            // The calls about more than one file. A folder above it may be told too.
            "besides" => {
                let is_about_more = |call: &&Call| {
                    let Touched { paths, git, all } = &call.touched;
                    let is_other = |path: &PathBuf| !Path::new(rest).starts_with(path);
                    *git || *all || paths.iter().any(is_other)
                };
                calls.iter().filter(is_about_more).count().to_string()
            }
            "used" => used(),
            _ => format!("{line:?} is no question"),
        }
    }

    fn start(&mut self) -> String {
        let calls = Arc::clone(&self.calls);
        let before = now();
        self.watch = Some(Watch::start(&self.place, move |touched| {
            let at = now();
            let mut calls = calls.lock().unwrap_or_else(PoisonError::into_inner);
            calls.push(Call { at, touched });
        }));
        format!("{before} {}", now())
    }
}

/// The calls from a first time until just before a second one, and what is asked
/// of them. Both times stand first in `rest`.
fn between<'a>(
    calls: &'a [Call],
    rest: &'a str,
) -> Option<(impl Iterator<Item = &'a Call>, &'a str)> {
    let mut words = rest.splitn(3, ' ');
    let since = words.next()?.parse::<u64>().ok()?;
    let until = words.next()?.parse::<u64>().ok()?;
    let what = words.next()?;
    let between = calls
        .iter()
        .filter(move |call| (since..until).contains(&call.at));
    Some((between, what))
}

/// Whether one of them is about `all`, `git`, or `at PATH`.
fn covers(calls: &[Call], rest: &str) -> String {
    let Some((mut calls, what)) = between(calls, rest) else {
        return format!("{rest:?} has no times");
    };
    let how = |touched: &Touched| {
        if touched.all {
            return Some("all");
        }
        let Some(path) = what.strip_prefix("at ").map(Path::new) else {
            return (what == "git" && touched.git).then_some("exact");
        };
        if touched.paths.contains(path) {
            return Some("exact");
        }
        touched.has(path).then_some("ancestor")
    };
    let found = calls.find_map(|call| Some((how(&call.touched)?, call.at)));
    found.map_or("none".to_owned(), |(how, at)| format!("{how} {at}"))
}

fn named(calls: &[Call], rest: &str) -> String {
    let Some((calls, folder)) = between(calls, rest) else {
        return format!("{rest:?} has no times");
    };
    let paths = calls.flat_map(|call| &call.touched.paths);
    let inside = paths.filter(|path| path.parent() == Some(Path::new(folder)));
    let names = inside.filter_map(|path| path.file_name()).map(hex);
    names.collect::<Vec<_>>().join(" ")
}

/// Own time, that of Git, memory now and at most, and how many times Git ran. A
/// dash stands for what cannot be read.
fn used() -> String {
    let memory = memory();
    let values = [
        own_time(),
        time_of_children(),
        memory.map(|(now, _)| now),
        memory.map(|(_, most)| most),
        Some(git::spawned_count()),
    ];
    let texts = values.map(|value| value.map_or("-".to_owned(), |value| value.to_string()));
    texts.join(" ")
}
