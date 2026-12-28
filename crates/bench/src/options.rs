//! Command-line options: `--name value` pairs.

use std::collections::HashMap;
use std::str::FromStr;

/// Parsed `--name value` pairs.
pub struct Options(HashMap<String, String>);

impl Options {
    /// Parses `args`, which must be `--name value` pairs or known boolean flags.
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = HashMap::new();
        let mut args = args.iter().peekable();
        while let Some(name) = args.next() {
            let name = name
                .strip_prefix("--")
                .ok_or_else(|| format!("unexpected argument {name}"))?;
            let value = if matches!(name, "freeze" | "plain-images" | "show-agents") {
                match args.peek().map(|arg| arg.as_str()) {
                    Some("true" | "false") => args.next().unwrap().clone(),
                    _ => "true".to_owned(),
                }
            } else {
                args.next()
                    .ok_or_else(|| format!("--{name} needs a value"))?
                    .clone()
            };
            options.insert(name.to_owned(), value);
        }
        Ok(Self(options))
    }

    /// Returns whether boolean flag `name` is enabled (defaults to `false`).
    pub fn flag(&self, name: &str) -> Result<bool, String> {
        self.get(name, false)
    }

    /// Returns option `name`, or an error naming it if it is missing.
    pub fn required(&self, name: &str) -> Result<&str, String> {
        self.0
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| format!("--{name} is required"))
    }

    /// Returns option `name` parsed, or `default` if it is missing.
    pub fn get<T: FromStr>(&self, name: &str, default: T) -> Result<T, String> {
        match self.0.get(name) {
            Some(value) => value
                .parse()
                .map_err(|_| format!("--{name}: cannot use {value:?}")),
            None => Ok(default),
        }
    }
}
