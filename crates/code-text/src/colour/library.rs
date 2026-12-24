//! The colours of a line from a library: `syntect` reads it by the syntaxes of
//! Sublime Text that `two-face` brings. It says what stands where by scopes,
//! as `string.quoted.double.rust` in `source.rust`, and here each of them is
//! turned into a [`Class`].
//!
//! The library reads a line as a whole: it can neither be stopped inside one
//! nor go on there. No view uses it yet. `examples/library.rs` measures it
//! beside the lexers of this project.

mod classes;

#[cfg(test)]
mod tests;

use std::sync::LazyLock;

use syntect::parsing::{BasicScopeStackOp, ParseState, ScopeStack, SyntaxSet};

use self::classes::Around;
use super::{Class, Language, Sink};

static SYNTAXES: LazyLock<SyntaxSet> = LazyLock::new(two_face::syntax::extra_newlines);

/// Load the syntaxes, which the first line has to wait for otherwise.
pub fn load() {
    LazyLock::force(&SYNTAXES);
}

/// What a line starts inside of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    parser: ParseState,
    scopes: ScopeStack,
}

impl State {
    /// The start of a file.
    pub fn start(language: Language) -> Self {
        let syntax = SYNTAXES
            .find_syntax_by_name(syntax(language))
            .expect("a syntax that two-face brings");
        Self {
            parser: ParseState::new(syntax),
            scopes: ScopeStack::new(),
        }
    }

    /// Read one line, with its line feed if it has one, that starts in this
    /// state. Afterwards this is the state the next line starts in.
    pub fn line(&mut self, line: &str, out: &mut impl Sink) {
        let mut around = Around::new(&self.scopes.scopes);
        // It only fails if a syntax asks for one that is missing.
        let Ok(changes) = self.parser.parse_line(line, &SYNTAXES) else {
            return;
        };
        let end = line.strip_suffix('\n').unwrap_or(line).len();
        let mut spans = Spans::new(out);
        for (at, change) in &changes {
            spans.up_to((*at).min(end), around.class());
            let first = line.as_bytes().get(*at).copied();
            // The syntaxes put nothing back that they did not take away.
            let _ = self
                .scopes
                .apply_with_hook(change, |change, _| match change {
                    BasicScopeStackOp::Push(scope) => around.push(scope, first),
                    BasicScopeStackOp::Pop => around.pop(),
                });
        }
        spans.up_to(end, around.class());
        spans.finish();
    }
}

/// The name of the syntax for a language.
fn syntax(language: Language) -> &'static str {
    match language {
        Language::Rust => "Rust",
        // The one for JavaScript knows no JSX.
        Language::Script => "TypeScriptReact",
        Language::TypeScript => "TypeScript",
        Language::Python => "Python",
        Language::Shell => "Bourne Again Shell (bash)",
        Language::Json => "JSON",
        Language::Toml => "TOML",
        Language::Markdown => "Markdown",
        Language::Yaml => "YAML",
    }
}

/// Joins what follows each other in the same class to one span.
struct Spans<'a, S> {
    out: &'a mut S,
    /// Where the last span starts and ends, and its class.
    start: usize,
    end: usize,
    class: Option<Class>,
}

impl<'a, S: Sink> Spans<'a, S> {
    fn new(out: &'a mut S) -> Self {
        Self {
            out,
            start: 0,
            end: 0,
            class: None,
        }
    }

    /// All from the last end up to `end` has a class.
    fn up_to(&mut self, end: usize, class: Option<Class>) {
        if end <= self.end {
            return;
        }
        if class != self.class {
            self.finish();
            self.start = self.end;
            self.class = class;
        }
        self.end = end;
    }

    fn finish(&mut self) {
        if let Some(class) = self.class
            && self.start < self.end
        {
            self.out.span(self.start..self.end, class);
        }
    }
}
