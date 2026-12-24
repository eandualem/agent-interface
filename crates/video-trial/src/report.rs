//! The table at the end.

use std::fmt;

use crate::plan::{Case, Facts, Kind, PLAYED};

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

    /// What the machine does by itself, the mean of before and after, in
    /// hundredths of one core.
    fn idle(&self) -> Option<f64> {
        let machine: Vec<f64> = self
            .of(Kind::Idle)
            .filter_map(|(_, facts)| facts.as_ref().ok())
            .flat_map(|facts| numbers(facts, "machine"))
            .collect();
        (!machine.is_empty()).then(|| machine.iter().sum::<f64>() / machine.len() as f64)
    }

    /// The first pictures of `kind`: a row for each clip, player and piece.
    fn pictures(&self, out: &mut fmt::Formatter<'_>, kind: Kind) -> fmt::Result {
        let mut rows: Vec<(Case, Vec<f64>, Option<&str>)> = Vec::new();
        for (case, facts) in self.of(kind) {
            let at = rows
                .iter()
                .position(|(row, ..)| row == case)
                .unwrap_or_else(|| {
                    rows.push((*case, Vec::new(), None));
                    rows.len() - 1
                });
            match facts {
                Ok(facts) => rows[at].1.extend(numbers(facts, "picture")),
                Err(why) => rows[at].2 = Some(why),
            }
        }
        for (case, pictures, why) in rows {
            write!(out, "{}  {}", name(&case), spread(&pictures))?;
            match why {
                Some(why) => writeln!(out, "  FAILED: {why}")?,
                None => writeln!(out)?,
            }
        }
        Ok(())
    }
}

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

        writeln!(out, "\nFirst picture after opening, in a new process, ms")?;
        self.pictures(out, Kind::Cold)?;
        writeln!(
            out,
            "\nFirst picture after opening, again in one process, ms"
        )?;
        self.pictures(out, Kind::Warm)?;

        writeln!(out, "\nThe machine by itself, % of one core")?;
        for (_, facts) in self.of(Kind::Idle) {
            match facts {
                Ok(facts) => writeln!(
                    out,
                    "  {}  {}",
                    value(facts, "machine").unwrap_or("not available"),
                    value(facts, "quiet").unwrap_or_default()
                )?,
                Err(why) => writeln!(out, "  FAILED: {why}")?,
            }
        }

        writeln!(out, "\nPlaying for {PLAYED} s")?;
        for (case, facts) in self.of(Kind::Play) {
            writeln!(out, "{}", name(case))?;
            match facts {
                Ok(facts) => {
                    let machine = numbers(facts, "machine").first().copied();
                    let machine = match (machine, self.idle()) {
                        (Some(machine), Some(idle)) => format!("{:.0}", machine - idle),
                        _ => "not available".to_owned(),
                    };
                    writeln!(out, "    frames dropped   {}", shown(facts, "frames"))?;
                    writeln!(out, "    time             {}", shown(facts, "time"))?;
                    writeln!(
                        out,
                        "    CPU, machine     {machine} % of one core above idle"
                    )?;
                    writeln!(out, "    CPU, processes   {}", shown(facts, "cpu"))?;
                    writeln!(out, "    memory           {}", shown(facts, "memory"))?;
                    writeln!(out, "    file             {}", shown(facts, "reads"))?;
                }
                Err(why) => writeln!(out, "    FAILED: {why}")?,
            }
        }

        writeln!(out, "\nSeeking to exact places, ms")?;
        for (case, facts) in self.of(Kind::Seek) {
            match facts {
                Ok(facts) => {
                    let seeks = numbers(facts, "seek");
                    writeln!(out, "{}  {}", name(case), spread(&seeks))?;
                    writeln!(out, "    memory           {}", shown(facts, "memory"))?;
                    writeln!(out, "    file             {}", shown(facts, "reads"))?;
                }
                Err(why) => writeln!(out, "{}  FAILED: {why}", name(case))?,
            }
        }

        writeln!(out, "\nHow the file was asked for, the first time each")?;
        let mut told: Vec<&Case> = Vec::new();
        for (case, facts) in self.of(Kind::Cold) {
            let Ok(facts) = facts else { continue };
            if told.contains(&case) {
                continue;
            }
            told.push(case);
            writeln!(out, "{}  {}", name(case), shown(facts, "reads"))?;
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

/// The median and the worst of `values`.
fn spread(values: &[f64]) -> String {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    let count = values.len();
    let Some(worst) = values.last() else {
        return "none".to_owned();
    };
    let median = (values[(count - 1) / 2] + values[count / 2]) / 2.0;
    format!("median {median:>6.0}  worst {worst:>6.0}  of {count}")
}

#[cfg(test)]
mod tests {
    use super::spread;

    #[test]
    fn the_median_stands_between_the_middle_two() {
        assert_eq!(
            spread(&[40.0, 10.0, 20.0, 90.0]),
            "median     30  worst     90  of 4"
        );
        assert_eq!(spread(&[]), "none");
    }
}
