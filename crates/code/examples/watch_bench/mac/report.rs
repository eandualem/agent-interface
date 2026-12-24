//! What is printed: a key and its value on each line. A demand that is not met
//! has the bench fail in the end, after everything was measured.

use std::{fmt::Display, process::ExitCode};

#[derive(Default)]
pub struct Report {
    unmet: Vec<String>,
}

impl Report {
    pub fn say(&self, key: &str, value: impl Display) {
        println!("{key} {value}");
    }

    /// Zero is a value, so what cannot be read has a word of its own.
    pub fn number(&self, key: &str, value: Option<f64>) {
        match value {
            Some(value) => println!("{key} {value:.1}"),
            None => println!("{key} unreadable"),
        }
    }

    pub fn demand(&mut self, key: &str, met: bool) {
        println!("{key} {}", if met { "ok" } else { "FAILED" });
        if !met {
            self.unmet.push(key.to_owned());
        }
    }

    /// Whether something was not as it has to be until now.
    pub fn is_unmet(&self) -> bool {
        !self.unmet.is_empty()
    }

    pub fn end(self) -> ExitCode {
        if self.unmet.is_empty() {
            println!("bench ok");
            return ExitCode::SUCCESS;
        }
        println!("bench FAILED: {}", self.unmet.join(", "));
        ExitCode::FAILURE
    }
}
