//! Our lexer beside tree-sitter: what each colours wrongly in the cases of
//! `examples/cases`, and what each costs.
//!
//! The costs are measured on a small sample repeated, the same for both. A
//! processor predicts that better than real files, so take them as a
//! comparison and not as what a real file takes.
//!
//! `cargo run --release --example compare-colour`. The part after `===HTML===`
//! is a page that shows both.

use std::{
    collections::BTreeMap, fmt::Write as _, fs, hint::black_box, ops::Range, path::Path,
    process::Command, time::Instant,
};

use agent_interface_code_text::colour::{Class, Kind, Language, Sink, State};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree, TreeCursor};

/// The class of every byte of a file, and its names with their lines.
struct Coloured {
    classes: Vec<Option<Class>>,
    names: Vec<(usize, String, Kind)>,
}

// ---------------------------------------------------------------- the lexer

struct Whole<'a> {
    from: usize,
    line: usize,
    text: &'a str,
    out: Coloured,
}

impl Sink for Whole<'_> {
    fn span(&mut self, range: Range<usize>, class: Class) {
        self.out.classes[self.from + range.start..self.from + range.end].fill(Some(class));
    }

    fn name(&mut self, range: Range<usize>, kind: Kind, _: usize) {
        let name = &self.text[self.from + range.start..self.from + range.end];
        self.out.names.push((self.line, name.to_owned(), kind));
    }
}

fn lexed(language: Language, text: &str) -> Coloured {
    let mut whole = Whole {
        from: 0,
        line: 0,
        text,
        out: Coloured {
            classes: vec![None; text.len()],
            names: Vec::new(),
        },
    };
    let mut state = State::default();
    for line in text.split_inclusive('\n') {
        whole.line += 1;
        let bytes = line.trim_end_matches('\n').as_bytes();
        state = language.line(state, bytes, &mut whole);
        whole.from += line.len();
    }
    whole.out
}

// -------------------------------------------------------------- tree-sitter

fn grammar(language: Language) -> Option<tree_sitter::Language> {
    Some(match language {
        Language::Rust => tree_sitter_rust::LANGUAGE.into(),
        // The grammar for plain TypeScript reads `<T>x` otherwise, but the
        // files here are also JavaScript and JSX.
        Language::Script => tree_sitter_typescript::LANGUAGE_TSX.into(),
        Language::Python => tree_sitter_python::LANGUAGE.into(),
        _ => return None,
    })
}

fn parser(language: Language) -> Option<Parser> {
    let mut parser = Parser::new();
    parser.set_language(&grammar(language)?).expect("a grammar");
    Some(parser)
}

fn calls(node: Node, field: Option<&str>, parent: Option<Node>) -> bool {
    let Some(parent) = parent else { return false };
    match (parent.kind(), field) {
        ("call_expression" | "call" | "generic_function", Some("function"))
        | ("macro_invocation", Some("macro")) => true,
        ("field_expression", Some("field"))
        | ("member_expression", Some("property"))
        | ("attribute", Some("attribute"))
        | ("scoped_identifier", Some("name")) => parent.parent().is_some_and(|above| {
            let function = above.child_by_field_name("function");
            let called = function.or_else(|| above.child_by_field_name("macro"));
            called.is_some_and(|called| called.id() == parent.id()) || (above.kind() == "decorator")
        }),
        ("decorator", _) => true,
        // Arguments of a macro have no structure.
        ("token_tree", _) => node.next_sibling().is_some_and(|next| {
            next.kind() == "token_tree" && next.start_byte() == node.end_byte()
        }),
        _ => false,
    }
}

fn defines(node: Node) -> Option<Kind> {
    Some(match node.kind() {
        "function_item"
        | "function_signature_item"
        | "macro_definition"
        | "function_declaration"
        | "generator_function_declaration"
        | "function_signature"
        | "method_definition"
        | "method_signature"
        | "abstract_method_signature"
        | "function_definition" => Kind::Function,
        "struct_item"
        | "enum_item"
        | "union_item"
        | "trait_item"
        | "type_item"
        | "associated_type"
        | "class_declaration"
        | "abstract_class_declaration"
        | "interface_declaration"
        | "type_alias_declaration"
        | "enum_declaration"
        | "class_definition"
        | "type_alias_statement" => Kind::Type,
        "mod_item" | "internal_module" => Kind::Module,
        "const_item" | "static_item" => Kind::Value,
        "impl_item" => Kind::Implementation,
        "variable_declarator" => {
            let function = node.child_by_field_name("value").is_some_and(|value| {
                matches!(
                    value.kind(),
                    "arrow_function" | "function_expression" | "generator_function"
                )
            });
            let top = node
                .parent()
                .and_then(|declaration| declaration.parent())
                .is_some_and(|above| matches!(above.kind(), "program" | "export_statement"));
            match (function, top) {
                (true, _) => Kind::Function,
                (_, true) => Kind::Value,
                _ => return None,
            }
        }
        _ => return None,
    })
}

struct Walk<'a> {
    text: &'a str,
    out: &'a mut Coloured,
    /// The bytes of the lines in sight; `classes` starts there.
    range: Range<usize>,
}

impl Walk<'_> {
    fn paint(&mut self, range: Range<usize>, class: Option<Class>) {
        let start = range.start.max(self.range.start);
        let end = range.end.min(self.range.end);
        if start < end {
            self.out.classes[start - self.range.start..end - self.range.start].fill(class);
        }
    }

    fn visit(&mut self, cursor: &mut TreeCursor, parent: Option<Node>) {
        let node = cursor.node();
        if let Some(kind) = defines(node) {
            self.define(node, kind);
        }
        let kind = node.kind();
        let whole = match kind {
            "line_comment" | "block_comment" | "comment" | "hash_bang_line" | "shebang" => {
                Some(Class::Comment)
            }
            "raw_string_literal" | "char_literal" | "regex" => Some(Class::String),
            "integer_literal" | "float_literal" | "number" | "integer" | "float" => {
                Some(Class::Number)
            }
            "attribute_item" | "inner_attribute_item" => Some(Class::Punctuation),
            "lifetime" => Some(Class::Type),
            "self" | "super" | "crate" | "mutable_specifier" | "boolean_literal" | "this"
            | "true" | "false" | "null" | "undefined" | "none"
                if node.is_named() =>
            {
                Some(Class::Keyword)
            }
            _ => None,
        };
        if whole.is_some() {
            return self.paint(node.byte_range(), whole);
        }
        match kind {
            "primitive_type" | "predefined_type" => return,
            "template_substitution" | "interpolation" => self.paint(node.byte_range(), None),
            "string_literal" | "string" | "template_string" if node.is_named() => {
                self.paint(node.byte_range(), Some(Class::String));
                return self.children(cursor, node, |kind| {
                    matches!(kind, "template_substitution" | "interpolation")
                });
            }
            _ => {}
        }
        if node.child_count() > 0 {
            return self.children(cursor, node, |_| true);
        }
        let text = &self.text[node.byte_range()];
        let Some(first) = text.chars().next() else {
            return;
        };
        let class = if !node.is_named() {
            let macro_mark = kind == "!" && parent.is_some_and(|p| p.kind() == "macro_invocation");
            if macro_mark || (kind == "@" && parent.is_some_and(|p| p.kind() == "decorator")) {
                Some(Class::Function)
            } else if first.is_alphabetic() {
                Some(Class::Keyword)
            } else {
                Some(Class::Punctuation)
            }
        } else if kind.ends_with("identifier") || kind.ends_with("identifier_pattern") {
            let named = parent.is_some_and(|parent| {
                defines(parent) == Some(Kind::Function) && cursor.field_name() == Some("name")
            });
            if named {
                Some(Class::Function)
            } else if text.len() > 1
                && first.is_uppercase()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                Some(Class::Number)
            } else if first.is_uppercase() || kind == "type_identifier" {
                Some(Class::Type)
            } else if text == "self" && kind == "identifier" {
                Some(Class::Keyword)
            } else if calls(node, cursor.field_name(), parent) {
                Some(Class::Function)
            } else {
                None
            }
        } else {
            None
        };
        if class.is_some() {
            self.paint(node.byte_range(), class);
        }
    }

    fn children(&mut self, cursor: &mut TreeCursor, node: Node, wanted: impl Fn(&str) -> bool) {
        if cursor.goto_first_child_for_byte(self.range.start).is_none() {
            return;
        }
        loop {
            if cursor.node().start_byte() >= self.range.end {
                break;
            }
            if wanted(cursor.node().kind()) {
                self.visit(cursor, Some(node));
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
        cursor.goto_parent();
    }

    fn define(&mut self, node: Node, kind: Kind) {
        let range = if kind == Kind::Implementation {
            let of = node.child_by_field_name("type");
            let start = node.child_by_field_name("trait").or(of);
            start
                .zip(of)
                .map(|(a, b)| (a.start_position().row, a.start_byte()..b.end_byte()))
        } else {
            let name = node.child_by_field_name("name");
            name.or_else(|| node.child_by_field_name("left"))
                .filter(|name| name.kind() != "object_pattern" && name.kind() != "array_pattern")
                .map(|name| (name.start_position().row, name.byte_range()))
        };
        if let Some((row, range)) = range
            && &self.text[range.clone()] != "_"
        {
            self.out
                .names
                .push((row + 1, self.text[range].to_owned(), kind));
        }
    }
}

fn walked(tree: &Tree, text: &str, range: Range<usize>) -> Coloured {
    let mut out = Coloured {
        classes: vec![None; range.len()],
        names: Vec::new(),
    };
    let mut walk = Walk {
        text,
        out: &mut out,
        range,
    };
    walk.visit(&mut tree.walk(), None);
    out
}

// ---------------------------------------------------------------- the cases

fn class(name: &str) -> Option<Class> {
    Some(match name {
        "keyword" => Class::Keyword,
        "type" => Class::Type,
        "function" => Class::Function,
        "comment" => Class::Comment,
        "punctuation" => Class::Punctuation,
        "string" => Class::String,
        "number" => Class::Number,
        "plain" => return None,
        _ => panic!("no class {name}"),
    })
}

fn kind(name: &str) -> Kind {
    match name {
        "function" => Kind::Function,
        "type" => Kind::Type,
        "module" => Kind::Module,
        "value" => Kind::Value,
        "implementation" => Kind::Implementation,
        "section" => Kind::Section,
        _ => panic!("no kind {name}"),
    }
}

#[derive(Default)]
struct Score {
    cases: usize,
    passed: usize,
    below: usize,
    on_line: usize,
    missed: usize,
    too_many: usize,
}

/// Compare with what a person should see, and say what differs.
fn judge(who: &str, case: &str, text: &str, expected: &str, seen: &Coloured, score: &mut Score) {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let below = expected.starts_with("# risk: below");
    let (mut wrong, mut names) = (Vec::new(), Vec::new());
    for entry in expected.lines().filter(|line| !line.starts_with('#')) {
        let mut fields = entry.split('\t');
        let line: usize = fields.next().unwrap().parse().unwrap();
        let (words, what) = (fields.next().unwrap(), fields.next().unwrap());
        if let Some(what) = what.strip_prefix("name:") {
            names.push((line, words.to_owned(), kind(what)));
            continue;
        }
        let occurrence: usize = fields.next().map_or(1, |n| n.parse().unwrap());
        let start = starts[line - 1];
        let row = text[start..].lines().next().unwrap_or("");
        let at = row
            .match_indices(words)
            .nth(occurrence - 1)
            .unwrap_or_else(|| panic!("{case}: {words:?} is not on line {line}"))
            .0;
        let same = words
            .bytes()
            .zip(&seen.classes[start + at..])
            .all(|(byte, got)| byte == b' ' || *got == class(what));
        if !same {
            let got = seen.classes[start + at];
            wrong.push((line, format!("{words:?} is {got:?}, not {what}")));
        }
    }
    let missed: Vec<_> = names.iter().filter(|n| !seen.names.contains(n)).collect();
    let extra: Vec<_> = seen.names.iter().filter(|n| !names.contains(n)).collect();
    score.cases += 1;
    score.passed += usize::from(wrong.is_empty() && missed.is_empty() && extra.is_empty());
    let lines = wrong.iter().map(|(line, _)| line);
    if below && lines.clone().min() != lines.max() {
        score.below += 1;
    } else if !wrong.is_empty() {
        score.on_line += 1;
    }
    score.missed += missed.len();
    score.too_many += extra.len();
    for (line, what) in wrong {
        println!("  {who}, {case}:{line}: {what}");
    }
    for (line, name, kind) in missed {
        println!("  {who}, {case}:{line}: misses the {kind:?} {name:?}");
    }
    for (line, name, kind) in extra {
        println!("  {who}, {case}:{line}: takes {name:?} for a {kind:?}");
    }
}

fn html(text: &str, seen: &Coloured) -> String {
    let mut page = String::from("<pre>");
    let mut open = None;
    for (at, ch) in text.char_indices() {
        let class = seen.classes[at];
        if class != open {
            if open.is_some() {
                page.push_str("</i>");
            }
            if let Some(class) = class {
                let _ = write!(page, "<i class={class:?}>");
            }
            open = class;
        }
        match ch {
            '<' => page.push_str("&lt;"),
            '&' => page.push_str("&amp;"),
            _ => page.push(ch),
        }
    }
    if open.is_some() {
        page.push_str("</i>");
    }
    page + "</pre>"
}

fn cases() -> String {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/cases");
    let mut files: Vec<_> = fs::read_dir(&folder)
        .expect("the cases")
        .map(|entry| entry.unwrap().path())
        .filter(|path| !matches!(path.extension().unwrap().to_str(), Some("expect" | "md")))
        .collect();
    files.sort();
    let mut scores: BTreeMap<(String, &str), Score> = BTreeMap::new();
    let mut page = String::new();
    for path in files {
        let case = path.file_name().unwrap().to_str().unwrap().to_owned();
        let text = fs::read_to_string(&path).unwrap();
        let expected = fs::read_to_string(path.with_extension("expect")).unwrap();
        let language = Language::of(&path, text.as_bytes()).expect("a language");
        let ours = lexed(language, &text);
        let mut score = |who: &'static str, seen: &Coloured| {
            let score = scores.entry((format!("{language:?}"), who)).or_default();
            judge(who, &case, &text, &expected, seen, score);
        };
        score("lexer", &ours);
        let theirs = parser(language).map(|mut parser| {
            let tree = parser.parse(&text, None).unwrap();
            walked(&tree, &text, 0..text.len())
        });
        if let Some(theirs) = &theirs {
            score("tree-sitter", theirs);
        }
        let _ = write!(
            page,
            "<h2>{case}</h2><div>{}{}</div>",
            html(&text, &ours),
            theirs.map_or("<pre>no grammar here</pre>".into(), |seen| html(
                &text, &seen
            ))
        );
    }
    println!();
    println!(
        "language, colourer: passed of cases | cases with a colour that runs on below | cases wrong on a line | names missed | names too many"
    );
    for ((language, who), s) in scores {
        println!(
            "{language}, {who}: {} of {} | {} | {} | {} | {}",
            s.passed, s.cases, s.below, s.on_line, s.missed, s.too_many
        );
    }
    page
}

// ---------------------------------------------------------------- the costs

const RUST: &str = r##"/// How far the ferry is from `quay`, in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct Ferry<'a> {
    name: &'a str,
    speed: f32,
}

impl<'a> Ferry<'a> {
    pub fn arrives(&self, quay: &Quay, now: u64) -> Option<u64> {
        let left = quay.distance.checked_sub(self.speed as u64 * now)?;
        if left == 0 || self.name.starts_with("north \"wind\"") {
            return None; // Already there.
        }
        /* A slow crossing counts double. */
        Some(now + left.max(MIN_CROSSING) * 2 + 0x1f)
    }
}

"##;

const SCRIPT: &str = r#"/** A crossing on the board. */
export class Crossing extends Row<Ferry> {
  private readonly label = `to ${this.quay.name ?? "nowhere"}`;

  async arrive(now: number): Promise<boolean> {
    const left = this.path.replace(/[^\d]+/g, "").length / 2;
    if (left === 0 || now > 1.5e3) return false; // Too late.
    return await this.board({ label: this.label, left });
  }
}

"#;

const PYTHON: &str = r#"@app.route("/crossings")
async def arrives(self, quay, now: int = 0) -> int:
    """How far the ferry is from the quay."""
    left = quay.distance - self.speed * now
    if left <= 0 or self.name.startswith(f"north {now}"):
        return None  # Already there.
    return now + max(left, MIN_CROSSING) * 2

"#;

/// The middle time of `rounds`, in milliseconds.
fn time(rounds: usize, mut work: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[rounds / 2]
}

/// Resident memory, in bytes.
fn resident() -> usize {
    let pages = fs::read_to_string("/proc/self/statm").unwrap_or_default();
    pages
        .split(' ')
        .nth(1)
        .and_then(|pages| pages.parse::<usize>().ok())
        .unwrap_or(0)
        * 4096
}

struct Quiet;

impl Sink for Quiet {
    fn span(&mut self, range: Range<usize>, class: Class) {
        black_box((range, class));
    }

    fn name(&mut self, range: Range<usize>, kind: Kind, _: usize) {
        black_box((range, kind));
    }
}

fn states(language: Language, text: &[u8]) -> Vec<State> {
    let mut states = vec![State::default()];
    let mut from = 0;
    for end in memchr::memchr_iter(b'\n', text) {
        let state = states[states.len() - 1];
        states.push(language.line(state, &text[from..end], &mut Quiet));
        from = end + 1;
    }
    states
}

/// Type `typed` at `at`: a tree told of the edit, and the new text.
fn typed(tree: &Tree, text: &str, at: usize, typed: &str) -> (Tree, String) {
    let mut new = text.to_owned();
    new.insert_str(at, typed);
    let row = memchr::memchr_iter(b'\n', &text.as_bytes()[..at]).count();
    let column = at - text[..at].rfind('\n').map_or(0, |line| line + 1);
    let mut tree = tree.clone();
    tree.edit(&InputEdit {
        start_byte: at,
        old_end_byte: at,
        new_end_byte: at + typed.len(),
        start_position: Point { row, column },
        old_end_position: Point { row, column },
        new_end_position: Point {
            row,
            column: column + typed.len(),
        },
    });
    (tree, new)
}

fn costs() {
    println!("\nmilliseconds, the middle one of several rounds, on a small sample repeated");
    for (name, language, unit) in [
        ("Rust", Language::Rust, RUST),
        ("TypeScript", Language::Script, SCRIPT),
        ("Python", Language::Python, PYTHON),
    ] {
        for megabytes in [1, 10] {
            let text = unit.repeat((megabytes << 20) / unit.len());
            let rounds = if megabytes == 1 { 9 } else { 3 };
            let mut parser = parser(language).unwrap();
            let lexer = time(rounds, || {
                black_box(states(language, text.as_bytes()));
            });
            let parse = time(rounds, || {
                black_box(parser.parse(&text, None));
            });

            let before = resident();
            let tree = parser.parse(&text, None).unwrap();
            let tree_held = resident().saturating_sub(before);
            let held = states(language, text.as_bytes()).len() * size_of::<State>();
            println!(
                "{name}, {megabytes} MB, whole file: lexer {lexer:.2}, tree-sitter {parse:.2}; held: lexer {:.2} MB, tree-sitter {:.1} MB",
                held as f64 / 1e6,
                tree_held as f64 / 1e6
            );

            let line = |at: usize| text[at..].find('\n').map_or(text.len(), |end| at + end + 1);
            let middle = line(text.len() / 2);
            let mut sight = middle;
            for _ in 0..60 {
                sight = line(sight);
            }
            let lexer = time(99, || {
                let mut state = State::default();
                for line in text[middle..sight].lines() {
                    state = language.line(state, line.as_bytes(), &mut Quiet);
                }
                black_box(state);
            });
            let walk = time(99, || {
                black_box(walked(&tree, &text, middle..sight).classes.len());
            });
            println!("  60 lines in sight: lexer {lexer:.3}, tree-sitter {walk:.3}");

            let word = middle
                + text[middle..]
                    .find("self")
                    .or(text[middle..].find("this"))
                    .unwrap();
            let (edited, new) = typed(&tree, &text, word, "x");
            let parse = time(rounds, || {
                black_box(parser.parse(&new, Some(&edited)));
            });
            let end = line(word);
            let lexer = time(99, || {
                black_box(language.line(
                    State::default(),
                    &text.as_bytes()[middle..end],
                    &mut Quiet,
                ));
            });
            println!("  a letter in the middle: lexer {lexer:.4}, tree-sitter {parse:.3}");

            let third = text.match_indices('\n').nth(2).unwrap().0;
            let quote = match language {
                Language::Script => "`",
                Language::Python => "\"\"\"",
                _ => "\"",
            };
            let (edited, new) = typed(&tree, &text, third, quote);
            let parse = time(rounds, || {
                black_box(parser.parse(&new, Some(&edited)));
            });
            let lexer = time(rounds, || {
                black_box(states(language, new.as_bytes()));
            });
            println!(
                "  a string opened in line 3 of {}: lexer {lexer:.2}, tree-sitter {parse:.2}",
                text.lines().count()
            );
        }
    }
}

fn run(program: &str, arguments: &[&str]) -> String {
    Command::new(program)
        .args(arguments)
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

fn sizes() {
    println!("\nbytes in the program");
    let program = std::env::current_exe().unwrap();
    let symbols = run(
        "nm",
        &["-S", "--defined-only", "-C", program.to_str().unwrap()],
    );
    let lexer: u64 = symbols
        .lines()
        .filter(|line| line.contains("code_text::colour"))
        .filter_map(|line| u64::from_str_radix(line.split(' ').nth(1)?, 16).ok())
        .sum();
    println!("lexer, all six languages, code (both sinks of this program): {lexer}");
    let build = program.ancestors().nth(2).unwrap().join("build");
    for folder in fs::read_dir(build).into_iter().flatten().flatten() {
        let out = folder.path().join("out");
        for file in fs::read_dir(out).into_iter().flatten().flatten() {
            let path = file.path();
            let name = path.to_str().unwrap();
            if name.contains("tree-sitter") && name.ends_with(".a") {
                let size = run("size", &["-t", name]);
                let total = size.lines().last().unwrap_or_default();
                println!(
                    "{}: text, data, bss, all: {total}",
                    path.file_name().unwrap().to_str().unwrap()
                );
            }
        }
    }
}

fn main() {
    let page = cases();
    costs();
    sizes();
    println!("===HTML===");
    println!(
        "<!doctype html><meta charset=utf-8><style>
body {{ background: #17181c; color: #c9c9ce; font: 13px sans-serif; margin: 20px }}
div {{ display: grid; grid-template-columns: 1fr 1fr; gap: 16px }}
pre {{ font: 12.5px/20px monospace; margin: 0; padding: 10px; background: #1e1f24; overflow: hidden }}
i {{ font-style: normal }}
.Keyword {{ color: #c59bea }} .Type {{ color: #7fb0f0 }} .Function {{ color: #f0b45c }}
.Comment, .Punctuation {{ color: #85868d }} .String {{ color: #a9c77e }} .Number {{ color: #e0a27a }}
</style><h1>Lexer at the left, tree-sitter at the right</h1>{page}"
    );
}
