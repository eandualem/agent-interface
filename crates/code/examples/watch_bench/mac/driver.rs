//! The order of all that is measured, and what comes of it.

use std::{
    env, fs,
    path::Path,
    process::ExitCode,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::Duration,
};

use super::{
    block::{Bench, SLOWEST, edit},
    fixture::{Fixture, source},
    listener::{Listener, What, millis},
    load::Load,
    probes,
    report::Report,
    system::now,
};

/// Time for what the system still has to say, while nobody asks the process that
/// watches anything.
pub const SETTLE: Duration = Duration::from_millis(500);
/// The other build is sooner if it is so by so many milliseconds, each time.
const SOONER: f64 = 25.0;
/// How often each build tells of a folder that is deleted and made again.
const TURNS: usize = 6;

/// Measure this build, and compare it with another one if there is one.
pub fn run(other: Option<&Path>) -> ExitCode {
    let begun = now();
    let own = env::current_exe().expect("the path of this program");
    let fixture = Fixture::new();
    let mut report = Report::default();
    // Of this build alone, as what the other one costs decides nothing.
    costs(&mut report, &fixture, &own);
    let is_sooner = other.map(|other| {
        let programs = [("default", own.as_path()), ("qos", other)];
        // Both, also if the first one decides.
        let sooner = ["quiet", "load"].map(|under| compare(&mut report, &fixture, programs, under));
        // Whether it is so in one of them, if both could be compared.
        sooner.into_iter().collect::<Option<Vec<bool>>>()
    });
    probes::run(&mut report, &fixture, &own);
    report.number("bench_seconds", Some(millis(begun, now()) / 1_000.0));
    // The rule was fixed before any number was seen. It says nothing of numbers
    // among which something is wrong, nor what is to be done with its answer.
    let answer = match is_sooner {
        None => "not compared",
        Some(Some(sooner)) if !report.is_unmet() => {
            if sooner.contains(&true) {
                "yes"
            } else {
                "no"
            }
        }
        Some(_) => "undecided",
    };
    report.say("qos.sooner_both_times", answer);
    report.end()
}

/// Delete a folder and make it again, with the one build, twice with the other,
/// and with the first once more. Says whether the other was sooner both times.
/// None if not every file was told by a call after it was written: the median of
/// the rest is that of something else.
fn compare(
    report: &mut Report,
    fixture: &Fixture,
    [first, other]: [(&str, &Path); 2],
    under: &str,
) -> Option<bool> {
    let load = (under == "load").then(Load::start);
    let mut medians = Vec::new();
    for (number, (name, program)) in [first, other, other, first].into_iter().enumerate() {
        let key = format!("{under}.{}.{name}.recreate_folder", number + 1);
        let mut bench = Bench::new(fixture, program);
        let written = load.as_ref().map(Load::written);
        let turns = bench.changes(report, &key, TURNS, ready, |bench, turn| {
            let name = source(20 + turn, 0);
            let folder = bench.fixture.top.join(&name);
            let folder = folder.parent().expect("a folder");
            fs::remove_dir_all(folder).expect("it is there");
            fs::create_dir(folder).expect("a folder");
            // Timed from here, as a call about the above is none about the file.
            bench.make(|fixture| {
                fixture.write(&name, "new\n");
                What::At(name)
            })
        });
        if let (Some(load), Some(before)) = (&load, written) {
            let written = load.written() - before;
            report.say(&format!("{key}.load_files_written"), written);
        }
        bench.listener.end();
        let is_whole = turns.told_after() == TURNS;
        medians.push(turns.median().filter(|_| is_whole));
    }
    if let Some(load) = load {
        load.end();
    }
    let key = format!("{under}.qos_sooner_ms");
    let [Some(before), Some(one), Some(two), Some(after)] = medians[..] else {
        report.say(&key, "undecided");
        return None;
    };
    let sooner = [before - one, after - two];
    report.say(&key, format_args!("{:.1} {:.1}", sooner[0], sooner[1]));
    Some(sooner.iter().all(|by| *by >= SOONER))
}

/// There is nothing to prepare.
fn ready(_: &mut Bench<'_>, _: usize) -> bool {
    true
}

/// What each kind of change takes, and what it costs to watch.
fn costs(report: &mut Report, fixture: &Fixture, program: &Path) {
    fixture.restore();
    let mut listener = Listener::new(program, &fixture.top);
    report.number("memory_before_start_mb", listener.used().held);
    let (returned, first) = listener.start();
    report.number("start_return_ms", Some(returned));
    report.number("first_call_ms", Some(first));
    let used = listener.used();
    report.say("first_git_runs", used.runs);
    report.number("memory_at_rest_mb", used.held);
    let mut bench = Bench {
        fixture,
        program,
        listener,
    };

    bench.changes(report, "edit_known", 10, known, |bench, _| {
        bench.make(|fixture| edit(fixture, 1))
    });
    bench.changes(report, "edit_other", 5, ready, |bench, turn| {
        bench.make(|fixture| edit(fixture, 2 + turn))
    });
    bench.changes(report, "git_add", 3, write, |bench, _| bench.make(add));
    bench.changes(report, "git_commit", 3, write_and_add, |bench, _| {
        bench.make(|fixture| {
            fixture.git(&["commit", "-qm", "work"]);
            What::Git
        })
    });
    bench.changes(report, "gitignore_edit", 3, ready, |bench, _| {
        bench.make(|fixture| {
            fixture.write(".gitignore", &format!("/target/\n*.log\n# {}\n", now()));
            What::Git
        })
    });

    let mut round = 0;
    bench.within(
        report,
        "target_5000",
        "cpu_ms",
        100.0,
        |bench, report, key| {
            round += 1;
            let used = bench.silent(report, key, |fixture| {
                fixture.build(5_000, &format!("object {round}"));
                thread::sleep(SETTLE);
            });
            (used, ())
        },
    );
    beside(&mut bench, report);
    // The last words about the build are not of the idle time.
    bench.listener.quiet();
    thread::sleep(SETTLE);
    bench.within(report, "idle_2s", "cpu_ms", 10.0, |bench, report, key| {
        let used = bench.silent(report, key, |_| thread::sleep(Duration::from_secs(2)));
        (used, ())
    });
    let used = bench.listener.used();
    report.number("memory_most_mb", used.most);
    report.number("git_cpu_ms", used.git);
    bench.listener.end();
}

/// Have Git asked about the file before the first edit, which would wait for it.
fn known(bench: &mut Bench<'_>, turn: usize) -> bool {
    if turn > 0 {
        return true;
    }
    let told = bench.make(|fixture| edit(fixture, 1));
    bench.listener.quiet();
    told.is_some()
}

/// Have something new to add. Says whether it was told, and it is quiet then, so
/// that no call about it is taken for one about what follows.
fn write(bench: &mut Bench<'_>, turn: usize) -> bool {
    let told = bench.make(|fixture| edit(fixture, 10 + turn));
    bench.listener.quiet();
    told.is_some()
}

/// The same, and have it added.
fn write_and_add(bench: &mut Bench<'_>, turn: usize) -> bool {
    let is_written = write(bench, turn);
    let told = bench.make(add);
    bench.listener.quiet();
    is_written && told.is_some()
}

fn add(fixture: &Fixture) -> What {
    fixture.git(&["add", "-u"]);
    What::Git
}

/// Edits are told as soon while a build goes on writing.
fn beside(bench: &mut Bench<'_>, report: &mut Report) {
    let key = "target_beside_edits";
    bench.within(report, key, "max_ms", SLOWEST, |bench, report, key| {
        let (ends, written) = (AtomicBool::new(false), AtomicU64::new(0));
        let fixture = bench.fixture;
        let turns = thread::scope(|scope| {
            scope.spawn(|| {
                while !ends.load(Ordering::Relaxed) {
                    // A hundred files in one folder, as a compiler may.
                    let round = written.fetch_add(100, Ordering::Relaxed);
                    fixture.build(100, &format!("object {round}"));
                    thread::sleep(Duration::from_millis(20));
                }
            });
            let turns = bench.turns(6, &mut ready, &mut |bench, turn| {
                bench.make(|fixture| edit(fixture, 30 + turn))
            });
            ends.store(true, Ordering::Relaxed);
            turns
        });
        turns.tell(report, key);
        let written = written.load(Ordering::Relaxed);
        report.say(&format!("{key}.files_written"), written);
        (turns.slowest(), ())
    });
}
