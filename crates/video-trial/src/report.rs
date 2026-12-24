//! The table at the end.

use std::fmt;

use crate::plan::{Case, Facts, Kind, PLAYED, Player};

/// What every case printed, or why it failed, in the order they ran.
#[derive(Default)]
pub struct Report {
    cases: Vec<(Case, Result<Facts, String>)>,
}

impl Report {
    pub fn add(&mut self, case: Case, facts: Result<Facts, String>) {
        self.cases.push((case, facts));
    }

    pub fn failed(&self) -> bool {
        self.cases.iter().any(|(_, facts)| facts.is_err())
    }

    fn of(&self, kind: Kind) -> impl Iterator<Item = &(Case, Result<Facts, String>)> {
        self.cases.iter().filter(move |(case, _)| case.kind == kind)
    }

    /// What the machine does by itself around the case at `place`: the mean of
    /// the readings before and after it, in hundredths of one core.
    fn idle(&self, place: usize) -> Option<f64> {
        let reading = |(case, facts): &(Case, Result<Facts, String>)| {
            (case.kind == Kind::Idle).then(|| {
                let facts = facts.as_ref().ok()?;
                numbers(facts, "machine").first().copied()
            })
        };
        let before = self.cases[..place].iter().rev().find_map(reading)??;
        let after = self.cases[place..].iter().find_map(reading)??;
        Some((before + after) / 2.0)
    }

    /// The openings of `kind`: for each clip, player and piece a row for each
    /// moment, which says in how many of them it was not told.
    fn openings(&self, out: &mut fmt::Formatter<'_>, kind: Kind) -> fmt::Result {
        let mut told: Vec<&Case> = Vec::new();
        for (case, _) in self.of(kind) {
            if told.contains(&case) {
                continue;
            }
            told.push(case);
            writeln!(out, "{}", name(case))?;
            let (mut opened, mut failed) = (Vec::new(), Vec::new());
            for (_, facts) in self.of(kind).filter(|(other, _)| other == case) {
                match facts {
                    Ok(facts) => opened.push(facts),
                    Err(why) => failed.push(why),
                }
            }
            let all = |moment| -> Vec<f64> {
                opened
                    .iter()
                    .flat_map(|facts| numbers(facts, moment))
                    .collect()
            };
            // Each opening that went through has a picture.
            let count = all("picture").len();
            for (moment, title) in MOMENTS {
                if count == 0 || (moment == "loadeddata" && case.player == Player::Native) {
                    continue;
                }
                let values = all(moment);
                write!(out, "    {title:<16} {}", spread(&values))?;
                if values.len() < count {
                    write!(out, "; not told in {} of {count}", count - values.len())?;
                }
                writeln!(out)?;
            }
            for (_, why) in opened
                .iter()
                .flat_map(|facts| facts.iter())
                .filter(|(name, _)| name == "missing")
            {
                writeln!(out, "    not told: {why}")?;
            }
            for why in failed {
                writeln!(out, "    FAILED: {why}")?;
            }
        }
        Ok(())
    }

    /// What played, with the readings of the idle machine where they were
    /// taken.
    fn playing(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (place, (case, facts)) in self.cases.iter().enumerate() {
            match (case.kind, facts) {
                (Kind::Idle, Ok(facts)) => writeln!(
                    out,
                    "  nothing plays: {} % of one core {}",
                    shown(facts, "machine"),
                    value(facts, "quiet").unwrap_or_default()
                )?,
                (Kind::Idle, Err(why)) => writeln!(out, "  nothing plays: FAILED: {why}")?,
                (Kind::Play, Ok(facts)) => {
                    let machine = numbers(facts, "machine").first().copied();
                    let machine = match (machine, self.idle(place)) {
                        (Some(machine), Some(idle)) => format!(
                            "{:.0} % of one core above the {idle:.0} % beside it",
                            machine - idle
                        ),
                        _ => "not available".to_owned(),
                    };
                    writeln!(out, "{}", name(case))?;
                    writeln!(out, "    frames dropped   {}", shown(facts, "frames"))?;
                    writeln!(out, "    time             {}", shown(facts, "time"))?;
                    writeln!(out, "    CPU, machine     {machine}")?;
                    writeln!(out, "    CPU, processes   {}", shown(facts, "cpu"))?;
                    writeln!(out, "    memory           {}", shown(facts, "memory"))?;
                    writeln!(out, "    file             {}", shown(facts, "reads"))?;
                }
                (Kind::Play, Err(why)) => writeln!(out, "{}  FAILED: {why}", name(case))?,
                (Kind::Cold | Kind::Warm | Kind::Seek, _) => {}
            }
        }
        Ok(())
    }
}

/// The moments of an opening: their names in the facts and in the table.
const MOMENTS: [(&str, &str); 3] = [
    ("picture", "picture"),
    ("loadeddata", "loadeddata"),
    ("second", "1 s played"),
];

impl fmt::Display for Report {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let display = self
            .cases
            .iter()
            .filter_map(|(_, facts)| facts.as_ref().ok())
            .find_map(|facts| value(facts, "display"));
        writeln!(out, "display: {}", display.unwrap_or("not known"))?;
        writeln!(
            out,
            "The clips are read from their files. Agent Interface Core's socket is not in these numbers."
        )?;

        writeln!(out, "\nOpened in a new process, ms")?;
        writeln!(
            out,
            "picture: web requestVideoFrameCallback, native readyForDisplay; loadeddata: web only"
        )?;
        writeln!(
            out,
            "WebKit lets its player wait until it expects no stall; the native one starts at once, as\nApple asks where the app loads the media itself."
        )?;
        self.openings(out, Kind::Cold)?;
        writeln!(out, "\nOpened again in one process, ms")?;
        self.openings(out, Kind::Warm)?;

        writeln!(out, "\nPlaying for {PLAYED} s")?;
        writeln!(
            out,
            "frames: web getVideoPlaybackQuality, native the layer's videoPerformanceMetrics (private)"
        )?;
        writeln!(
            out,
            "memory: while playing. macOS's own media services work for both players; they are in\nthe machine's CPU, but not in the processes and not in the memory."
        )?;
        self.playing(out)?;

        writeln!(out, "\nSeeking to exact places, ms, in their order")?;
        for (case, facts) in self.of(Kind::Seek) {
            match facts {
                Ok(facts) => {
                    let seeks = numbers(facts, "seek");
                    writeln!(out, "{}  {}", name(case), spread(&seeks))?;
                    writeln!(out, "    file before      {}", shown(facts, "before"))?;
                    for (_, place) in facts.iter().filter(|(name, _)| name == "place") {
                        writeln!(out, "    {place}")?;
                    }
                    writeln!(out, "    file, all of it  {}", shown(facts, "reads"))?;
                    writeln!(out, "    memory           {}", shown(facts, "memory"))?;
                }
                Err(why) => writeln!(out, "{}  FAILED: {why}", name(case))?,
            }
        }

        writeln!(
            out,
            "\nHow the file was asked for, the first time each: until the picture, then read by read"
        )?;
        let mut told: Vec<&Case> = Vec::new();
        for (case, facts) in self.of(Kind::Cold) {
            let Ok(facts) = facts else { continue };
            if told.contains(&case) {
                continue;
            }
            told.push(case);
            writeln!(
                out,
                "{}  picture at {} ms: {}",
                name(case),
                shown(facts, "picture"),
                shown(facts, "reads")
            )?;
            for (_, read) in facts.iter().filter(|(name, _)| name == "read") {
                writeln!(out, "    {read}")?;
            }
        }
        Ok(())
    }
}

fn name(case: &Case) -> String {
    format!(
        "  {:<9} {:<7} {} MiB",
        case.clip.name,
        case.player.word(),
        case.piece
    )
}

fn value<'a>(facts: &'a Facts, name: &str) -> Option<&'a str> {
    let (_, value) = facts.iter().find(|(known, _)| known == name)?;
    Some(value)
}

fn shown<'a>(facts: &'a Facts, name: &str) -> &'a str {
    value(facts, name).unwrap_or("not available")
}

fn numbers(facts: &Facts, name: &str) -> Vec<f64> {
    facts
        .iter()
        .filter(|(known, _)| known == name)
        .filter_map(|(_, value)| value.parse().ok())
        .collect()
}

/// The least, the median and the most of `values`.
fn spread(values: &[f64]) -> String {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let (Some(least), Some(most)) = (values.first(), values.last()) else {
        return "none".to_owned();
    };
    let median = (values[(count - 1) / 2] + values[count / 2]) / 2.0;
    format!("least {least:>5.0}  median {median:>5.0}  most {most:>5.0}  of {count}")
}

#[cfg(test)]
mod tests {
    use super::{Report, spread};
    use crate::plan::Case;

    #[test]
    fn a_clip_is_measured_against_the_readings_beside_it() {
        let mut report = Report::default();
        for (kind, machine) in [("idle", 10), ("play", 90), ("idle", 20), ("idle", 80)] {
            let case = Case::read([kind, "web", "hd30", "1"]).unwrap();
            report.add(case, Ok(vec![("machine".into(), machine.to_string())]));
        }
        assert_eq!(report.idle(1), Some(15.0));
        report.cases.truncate(2);
        assert_eq!(report.idle(1), None);
    }

    #[test]
    fn an_opening_without_its_first_second_keeps_its_picture() {
        let mut report = Report::default();
        for second in [("second", "1100.0"), ("missing", "no first second")] {
            let facts = [("picture", "90.0"), second]
                .map(|(name, value)| (name.to_owned(), value.to_owned()));
            let case = Case::read(["cold", "native", "hd30", "1"]).unwrap();
            report.add(case, Ok(facts.to_vec()));
        }
        let table = report.to_string();
        assert!(table.contains("picture          least    90  median    90  most    90  of 2\n"));
        assert!(table.contains("most  1100  of 1; not told in 1 of 2\n"));
        assert!(table.contains("    not told: no first second\n"));
        assert!(!report.failed());
    }

    #[test]
    fn the_median_stands_between_the_middle_two() {
        assert_eq!(
            spread(&[40.0, 10.0, 20.0, 90.0]),
            "least    10  median    30  most    90  of 4"
        );
        assert_eq!(spread(&[]), "none");
    }
}
