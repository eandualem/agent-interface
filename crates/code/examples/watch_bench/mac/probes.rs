//! What Apple's documentation leaves open and a watch depends on: a file that is
//! kept open, a name with an accent, and a left-out folder that is replaced.

use std::{
    ffi::OsStr, fs, io::Write as _, os::unix::ffi::OsStrExt as _, path::Path, thread,
    time::Duration,
};

use super::{
    block::{Bench, Told},
    driver::SETTLE,
    fixture::Fixture,
    hex,
    listener::{CALL, How, What, millis},
    report::Report,
    system::now,
};

/// Up to so many milliseconds for 5,000 ignored files the system left them out.
/// Dropping them took 35 in the trial.
const LEFT_OUT: f64 = 10.0;

pub fn run(report: &mut Report, fixture: &Fixture, program: &Path) {
    let mut bench = Bench::new(fixture, program);
    bench.whole(report, "open", &mut open_file);
    bench.whole(report, "accent", &mut accents);
    bench.whole(report, "target_rebuilt", &mut rebuilt);
    bench.whole(report, "target_file", &mut replaced);
    bench.listener.end();
}

/// By Apple's kernel source a write is told when the file is closed.
fn open_file(bench: &mut Bench<'_>, report: &mut Report, key: &str) {
    let name = "src/open.txt";
    let what = What::At(name.to_owned());
    let mut file = None;
    let begun = now();
    let told = bench.make(|fixture| {
        let mut made = fs::File::create(fixture.top.join(name)).expect("a file");
        made.write_all(b"one\n").expect("a write");
        file = Some(made);
        What::At(name.to_owned())
    });
    say_told(report, &format!("{key}.create"), told.as_ref());
    bench.listener.quiet();
    let mut file = file.expect("the file");
    if told.is_none() {
        // A later call could be about this as well as about a second write, so
        // there is none. But a file that is never told is a lost edit.
        report.say(&format!("{key}.write"), "not_asked");
        drop(file);
        let end = now() + CALL.as_nanos() as u64;
        // From the beginning, as it can have been told late but before the close.
        let call = bench.listener.wait(&what, begun, end);
        let told = call.map(|(how, at)| Told::After(how, millis(begun, at)));
        say_told(report, &format!("{key}.create_at_last"), told.as_ref());
        report.demand(&format!("{key}.create_is_told"), told.is_some());
        bench.listener.quiet();
        return;
    }

    let written = now();
    file.write_all(b"two\n").expect("a write");
    thread::sleep(Duration::from_secs(2));
    let closing = now();
    drop(file);
    let closed = now();
    let end = closed + CALL.as_nanos() as u64;
    let after = bench.listener.wait(&what, closed, end);
    let before = bench.listener.covered(&what, written, closing);
    let unclear = bench.listener.covered(&what, closing, closed);
    let is_told = [before, unclear, after].iter().any(Option::is_some);
    for (when, since, call) in [
        ("write_before_close", written, before),
        ("write_unclear", closing, unclear),
        ("write_after_close", closed, after),
    ] {
        let told = call.map(|(how, at)| Told::After(how, millis(since, at)));
        say_told(report, &format!("{key}.{when}"), told.as_ref());
    }
    report.demand(&format!("{key}.write_is_told"), is_told);
    bench.listener.quiet();
}

fn say_told(report: &Report, key: &str, told: Option<&Told>) {
    match told {
        Some(Told::After(how, waited)) => {
            let how = match how {
                How::Exact => "exact",
                How::Ancestor => "by_folder",
                How::All => "by_all",
            };
            report.say(key, format_args!("{how} {waited:.1}"));
        }
        Some(Told::During) => report.say(key, "during"),
        None => report.say(key, "not_told"),
    }
}

/// `é` can be one letter or two. Each in a folder of its own, as the disk takes
/// both for one name.
fn accents(bench: &mut Bench<'_>, report: &mut Report, key: &str) {
    let names = [("nfc", "caf\u{e9}.txt"), ("nfd", "cafe\u{301}.txt")];
    for (folder, name) in names {
        let told = bench.make(|fixture| {
            fs::create_dir(fixture.top.join(folder)).expect("a folder");
            fixture.write(&format!("{folder}/{name}"), "one\n");
            What::At(folder.to_owned())
        });
        say_told(report, &format!("{key}.{folder}.create"), told.as_ref());
        bench.listener.quiet();
    }
    // Git has to know the names, and the calls about that are to be over.
    let told = bench.make(|fixture| {
        fixture.git(&["add", "-A"]);
        fixture.git(&["commit", "-qm", "accents"]);
        What::Git
    });
    say_told(report, &format!("{key}.setup"), told.as_ref());
    bench.listener.quiet();
    let asked = ["config", "--default", "unset", "core.precomposeunicode"];
    let setting = bench.fixture.git(&asked);
    let setting = String::from_utf8_lossy(&setting);
    report.say(&format!("{key}.core_precomposeunicode"), setting.trim());
    for (folder, name) in names {
        spelling(bench, report, &format!("{key}.{folder}"), folder, name);
    }
}

/// Compare the name that is told of an edit with those Git and the disk have.
fn spelling(bench: &mut Bench<'_>, report: &mut Report, key: &str, folder: &str, name: &str) {
    let (fixture, listener) = (bench.fixture, &mut bench.listener);
    listener.forget();
    let since = now();
    fixture.write(&format!("{folder}/{name}"), "two\n");
    let end = now() + CALL.as_nanos() as u64;
    // Any name in the folder will do, and the folder or `all` is told as well.
    let what = What::At(folder.to_owned());
    let (told, is_told) = loop {
        let told = listener.named(folder, since, end);
        let is_told = !told.is_empty() || listener.covered(&what, since, end).is_some();
        if is_told || now() >= end {
            break (told, is_told);
        }
        thread::sleep(Duration::from_millis(5));
    };
    let listed = fixture.git(&["ls-files", "-z", "--", folder]);
    let listed = listed.split(|&byte| byte == b'/').next_back();
    let listed = listed.and_then(|name| name.strip_suffix(b"\0"));
    let of_git = hex(OsStr::from_bytes(listed.unwrap_or_default()));
    let entries = fs::read_dir(fixture.top.join(folder)).expect("the folder");
    let names = entries.flatten().map(|entry| hex(&entry.file_name()));
    let on_disk: Vec<String> = names.collect();
    let spelling = if told.is_empty() {
        "inconclusive"
    } else if told.split(' ').all(|name| name == of_git) {
        "exact"
    } else {
        "differs"
    };
    let told = if told.is_empty() { "-" } else { &told };
    report.say(&format!("{key}.git"), &of_git);
    report.say(&format!("{key}.disk"), on_disk.join(" "));
    report.say(&format!("{key}.told"), told);
    report.say(&format!("{key}.spelling"), spelling);
    report.demand(&format!("{key}.is_told"), is_told);
    listener.quiet();
}

/// `target/` is deleted and built again while the system leaves it out.
fn rebuilt(bench: &mut Bench<'_>, report: &mut Report, key: &str) {
    bench.silent(report, &format!("{key}.deleted"), |fixture| {
        fs::remove_dir_all(fixture.top.join("target")).expect("it is there");
        thread::sleep(SETTLE);
    });
    // By itself, as it says whether the system leaves the new folder out.
    let used = bench.silent(report, key, |fixture| {
        fixture.build(5_000, "object");
        thread::sleep(SETTLE);
    });
    report.number(&format!("{key}.cpu_ms"), used);
    report.demand(&format!("{key}.cpu_is_readable"), used.is_some());
    let by = match used {
        Some(used) if used <= LEFT_OUT => "system",
        Some(_) => "filter",
        None => "unreadable",
    };
    report.say(&format!("{key}.left_out_by"), by);
}

/// And it gives way to a file, which is then written to twice.
fn replaced(bench: &mut Bench<'_>, report: &mut Report, key: &str) {
    fs::remove_dir_all(bench.fixture.top.join("target")).expect("it is there");
    for step in ["create", "edit1", "edit2"] {
        let told = bench.make(|fixture| {
            fixture.write("target", step);
            What::At("target".to_owned())
        });
        say_told(report, &format!("{key}.{step}"), told.as_ref());
        report.demand(&format!("{key}.{step}_is_told"), told.is_some());
        bench.listener.quiet();
    }
}
