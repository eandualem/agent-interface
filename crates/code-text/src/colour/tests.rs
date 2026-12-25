use super::*;

/// Every span and name of a text, the spans as a line of letters under each
/// line.
#[derive(Default)]
struct Drawn {
    line: Vec<u8>,
    names: Vec<(Range<usize>, Kind, usize)>,
}

impl Sink for Drawn {
    fn span(&mut self, range: Range<usize>, class: Class) {
        let letter = match class {
            Class::Keyword => b'k',
            Class::Type => b't',
            Class::Function => b'f',
            Class::Comment => b'c',
            Class::Punctuation => b'.',
            Class::String => b's',
            Class::Number => b'n',
            Class::Heading => b'h',
            Class::Strong => b'b',
            Class::Emphasis => b'i',
            Class::StrongEmphasis => b'e',
            Class::Literal => b'l',
            Class::Link => b'a',
        };
        assert!(range.start < range.end, "an empty span");
        assert!(
            self.line[range.clone()].iter().all(|mark| *mark == b' '),
            "two spans on one byte"
        );
        self.line[range].fill(letter);
    }

    fn name(&mut self, range: Range<usize>, kind: Kind, indent: usize) {
        self.names.push((range, kind, indent));
    }
}

fn draw(language: Language, text: &str) -> (String, Vec<(String, Kind, usize)>) {
    let mut state = State::default();
    let (mut drawn, mut names) = (String::new(), Vec::new());
    let mut below = text;
    while !below.is_empty() {
        let (line, rest) = below.split_once('\n').unwrap_or((below, ""));
        below = rest;
        // Someone who types it makes every beginning of the line first.
        for (end, _) in line.char_indices() {
            let mut out = Drawn {
                line: vec![b' '; end],
                ..Drawn::default()
            };
            language.line(state, &line.as_bytes()[..end], below.as_bytes(), &mut out);
            assert!(out.names.iter().all(|(name, ..)| name.end <= end));
        }
        let mut out = Drawn {
            line: vec![b' '; line.len()],
            ..Drawn::default()
        };
        state = language.line(state, line.as_bytes(), below.as_bytes(), &mut out);
        drawn += String::from_utf8(out.line).unwrap().trim_end();
        drawn += "\n";
        for (range, kind, indent) in out.names {
            names.push((line[range].to_owned(), kind, indent));
        }
    }
    (drawn, names)
}

/// `pairs` alternates lines of code with their colours. A `|` ends each, so
/// that blanks at the end can be seen.
#[track_caller]
fn assert_drawn(language: Language, pairs: &str) {
    let lines: Vec<&str> = pairs
        .lines()
        .skip(1)
        .map(|line| line.trim_end().strip_suffix('|').expect("a bar"))
        .collect();
    let code: Vec<&str> = lines.iter().step_by(2).copied().collect();
    let (drawn, _) = draw(language, &code.join("\n"));
    let shown: String = code
        .iter()
        .zip(drawn.lines())
        .map(|(code, marks)| format!("{}\n{marks}\n", code.trim_end()))
        .collect();
    let wanted: String = lines
        .iter()
        .map(|line| format!("{}\n", line.trim_end()))
        .collect();
    assert!(shown == wanted, "drawn:\n{shown}\nwanted:\n{wanted}");
}

#[test]
fn rust_words_strings_and_comments() {
    assert_drawn(
        Language::Rust,
        r####"
pub fn open<'a>(path: &'a Path) -> Option<u8> {|
kkk kk ffff.tt..    . .tt tttt. .. tttttt.tt. .|
    let c = '\''; let d = 'é'; b'x' /* a /* b */ c */ LIMIT|
    kkk   . ssss. kkk   . ssss. ssss ccccccccccccccccc nnnnn|
#[derive(Clone, Copy)]|
......................|
    r#type.match_it(0..10, 1.5e-3, 0xFFu8) != vec![1]|
          .ffffffff.n..nn. nnnnnn. nnnnnn. .. ffff.n.|
    let s = r#"one "quote" here|
    kkk   . sssssssssssssssssss|
 // not a comment "# ; // one|
ssssssssssssssssssss . cccccc|
    "two \" lines|
    sssssssssssss|
 /* text */" /* open|
ssssssssssss ccccccc|
 still */ self.x|
ccccccccc kkkk. |
"####,
    );
}

#[test]
fn rust_names_what_is_defined() {
    let (_, names) = draw(
        Language::Rust,
        "pub(crate) const LIMIT: usize = 1;\n\
         impl<T: Fn() -> u8> Read for Page<T> where T: Copy {\n\
         \x20   pub const fn open(f: fn(u8)) -> impl Read {}\n\
         }\n\
         macro_rules! twice { () => {} }\n\
         const _: () = ();\n\
         static mut COUNT: u8 = 0; // fn not_this()\n",
    );
    let names: Vec<_> = names.iter().map(|(n, k, i)| (n.as_str(), *k, *i)).collect();
    assert_eq!(
        names,
        [
            ("LIMIT", Kind::Value, 0),
            ("Read for Page<T>", Kind::Implementation, 0),
            ("open", Kind::Function, 4),
            ("twice", Kind::Function, 0),
            ("COUNT", Kind::Value, 0),
        ]
    );
}

#[test]
fn script_templates_hold_code_and_a_slash_can_start_an_expression() {
    assert_drawn(
        Language::Script,
        r#"
const a = `one ${b({ c: `two ${d}` })} three|
kkkkk   . sssss..f..  . sssss.. .s ...ssssss|
 four` / 2 + x.replace(/[/"]+/g, "") / 3;|
ssssss . n .  .fffffff.ssssssss. ss. . n.|
type Row = { type: string }; type = x as Row|
kkkk ttt . .     . tttttt ..      .   kk ttt|
<p className="wide">Don't stop</p>|
.           .ssssss.          .. .|
@Component() class A extends B { get size() {} }|
ffffffffff.. kkkkk t kkkkkkk t . kkk ffff.. .. .|
"#,
    );
}

#[test]
fn script_names_functions_methods_and_what_stands_at_the_left() {
    let (_, names) = draw(
        Language::Script,
        "export const add = (a, b) => a + b;\n\
         const LIMIT = 3;\n\
         export default class Page {\n\
         \x20 async load(id = f(1)) {\n\
         \x20   const inner = 1;\n\
         \x20   items.forEach((x) => {\n\
         \x20   each(() => {\n\
         \x20   if (id) {\n\
         function* walk() {}\n\
         interface Row {}\n",
    );
    let names: Vec<_> = names.iter().map(|(n, k, _)| (n.as_str(), *k)).collect();
    assert_eq!(
        names,
        [
            ("add", Kind::Function),
            ("LIMIT", Kind::Value),
            ("Page", Kind::Type),
            ("load", Kind::Function),
            ("walk", Kind::Function),
            ("Row", Kind::Type),
        ]
    );
}

#[test]
fn python_strings_decorators_and_soft_keywords() {
    assert_drawn(
        Language::Python,
        r#"
@app.route("/")|
ffffffffff.sss.|
async def load(self, match=None):  # note|
kkkkk kkk ffff.kkkk.      .kkkk..  cccccc|
    r"""one " two|
    sssssssssssss|
 # text \""" three""" + rb'\''|
sssssssssssssssssssss . ssssss|
    match = re.match(x)|
          .   .fffff. .|
    match x:|
    kkkkk  .|
"#,
    );
}

#[test]
fn shell_quotes_nest_in_substitutions_and_here_documents_end_at_their_word() {
    assert_drawn(
        Language::Shell,
        r#"
dir="$(cd "$(dirname "$0")" && pwd)" # here|
   .s..   s..        stts.s ..    .s cccccc|
if [ "$#" -gt 1 ]; then echo ${a#b} a#b --if; fi|
kk . stts     n .. kkkk      tttttt  .      . kk|
run() { cat <<-'END' | sort|
fff.. .     ...sssss .     |
	fi "not code|
sssssssssssss|
	END|
ssss|
}; x=$((1 << y))|
..  ....n ..  ..|
"#,
    );
}

#[test]
fn keys_of_json_and_toml_stand_apart_from_their_strings() {
    assert_drawn(
        Language::Json,
        r#"
{ "name" : "a: b", "n": [-1.5, true] } // so|
. kkkkkk . ssssss. kkk. .nnnn. kkkk. . ccccc|
"#,
    );
    assert_drawn(
        Language::Toml,
        r#"
[a.b] # heading|
ttttt ccccccccc|
x.y = { version = "=1", on = true }|
kkk . . kkkkkkk . ssss. kk . kkkk .|
at = 2020-01-02T03:04:05Z|
kk . nnnnnnnnnnnnnnnnnnnn|
  ["a", "b"]|
  .sss. sss.|
"#,
    );
    let (_, names) = draw(Language::Toml, "[[bin]]\n[package]\n[\"a\", \"b\"]\n");
    let names: Vec<_> = names.iter().map(|(name, ..)| name.as_str()).collect();
    assert_eq!(names, ["bin", "package"]);
}

/// Each `words` of `line`, counted from 1, is all of one class: a letter of
/// [`Drawn`], or a blank for none.
#[track_caller]
fn assert_seen(language: Language, text: &str, seen: &[(usize, &str, char)]) {
    let (drawn, _) = draw(language, text);
    for (line, words, class) in seen {
        let code = text.lines().nth(line - 1).expect("a line");
        let from = code.find(words).expect("the words");
        let marks = drawn.lines().nth(line - 1).unwrap_or_default();
        let marks = format!("{marks:0$}", code.len());
        let same = words
            .bytes()
            .zip(marks[from..].chars())
            .all(|(byte, mark)| byte == b' ' || mark == *class);
        assert!(same, "{words:?} in line {line} is not {class:?}:\n{drawn}");
    }
}

fn names(language: Language, text: &str) -> Vec<(String, Kind)> {
    let (_, names) = draw(language, text);
    names
        .into_iter()
        .map(|(name, kind, _)| (name, kind))
        .collect()
}

#[track_caller]
fn assert_names(language: Language, text: &str, wanted: &[(&str, Kind)]) {
    let names = names(language, text);
    let names: Vec<_> = names
        .iter()
        .map(|(name, kind)| (name.as_str(), *kind))
        .collect();
    assert_eq!(names, wanted);
}

#[test]
fn a_string_in_an_attribute_ends_there() {
    assert_seen(
        Language::Rust,
        "#[doc = \"see [x]\"]\nfn a() {}\n#[doc = r#\"] \"\"#]\n#[case(']', '\"')]\nfn b() {}\n",
        &[
            (1, "\"see [x]\"", 's'),
            (2, "fn", 'k'),
            (3, "r#\"] \"\"#", 's'),
            (5, "fn", 'k'),
        ],
    );
}

#[test]
fn a_rust_constant_is_an_item_and_no_parameter() {
    assert_names(
        Language::Rust,
        "pub(crate) const A: u8 = 1;\nfn f<const N: usize>(p: *const u8) -> [u8; N] {}\n\
         struct S<\n    const M: usize,\n>;\nimpl<const K: usize> S<K> {}\n",
        &[
            ("A", Kind::Value),
            ("f", Kind::Function),
            ("S", Kind::Type),
            ("S<K>", Kind::Implementation),
        ],
    );
}

#[test]
fn types_of_the_language_are_types() {
    assert_seen(Language::Rust, "fn a(b: usize) {}", &[(1, "usize", 't')]);
    assert_seen(
        Language::Python,
        "def a(b: str, int=2): pass",
        &[(1, "str", 't'), (1, "int", ' ')],
    );
    assert_seen(
        Language::TypeScript,
        "type Id = string;\nlet a: Map<string, number> = b(string);\nif (number > 1) {}\n",
        &[
            (1, "string", 't'),
            (2, "string", 't'),
            (2, "number", 't'),
            (3, "number", ' '),
        ],
    );
}

#[test]
fn the_text_of_an_element_is_no_code() {
    let text = "const a = (\n  <p>\n    Don't use a ` for https://a.b/*\n    <b>{f(`${1}`)}</b>\n    \
                {/* {no */}\n    {rows.map((row) => (\n      <Row<Id> key={row.id} // it's\n        \
                title=\"a > b\"\n      />\n    ))}\n    for you\n  </p>\n);\nif (a < b) return;\n";
    assert_seen(
        Language::Script,
        text,
        &[
            (3, "Don't use a ` for https://a.b/*", ' '),
            (4, "f", 'f'),
            (4, "1", 'n'),
            (5, "/* {no */", 'c'),
            (6, "map", 'f'),
            (7, "Row", 't'),
            (7, "Id", 't'),
            (7, "// it's", 'c'),
            (8, "\"a > b\"", 's'),
            (11, "for you", ' '),
            (14, "if", 'k'),
            (14, "return", 'k'),
        ],
    );
}

#[test]
fn a_tag_left_open_ends_at_the_next_statement() {
    for tag in ["<p class={b", "<img alt=\"b />", "<p>\n<b id='c>"] {
        let text = format!("const a = {tag}\n\nexport const c = 1;\nd('x');\n");
        let line = text.lines().count();
        assert_seen(
            Language::Script,
            &text,
            &[
                (line - 1, "const", 'k'),
                (line - 1, "1", 'n'),
                (line, "'x'", 's'),
            ],
        );
    }
}

#[test]
fn the_parameters_of_a_type_start_no_element() {
    for line in [
        "const a = <T,>(b: T) => 'c';",
        "const a = <T extends B>(b: T) => 'c';",
        "  <T>(b: T): 'c';",
        "if (a <b || c> d) 'c';",
    ] {
        assert_seen(Language::Script, line, &[(1, "'c'", 's')]);
    }
    let text = "const a = <B>c;\nlet d = 'e';\n";
    assert_seen(
        Language::TypeScript,
        text,
        &[(2, "let", 'k'), (2, "'e'", 's')],
    );
}

#[test]
fn a_name_is_a_function_when_its_arguments_end_below() {
    assert_names(
        Language::Script,
        "const a = (\n  b,\n) => {\n};\nconst c: (d: E) => F =\n  async (d) => 1;\n\
         const g = h.map((i) => i);\nclass J {\n  k(\n    l: M,\n  ): N {\n    o(\n      p,\n    );\n  }\n\
         \x20 *q<R>(s) {}\n  delete(t) {}\n  #u() {}\n}\nfor (const v of w) {}\n",
        &[
            ("a", Kind::Function),
            ("c", Kind::Function),
            ("g", Kind::Value),
            ("J", Kind::Type),
            ("k", Kind::Function),
            ("q", Kind::Function),
            ("delete", Kind::Function),
            ("#u", Kind::Function),
        ],
    );
}

#[test]
fn an_imported_type_is_not_defined_here() {
    let text =
        "import type A from 'a';\nimport {\n  type B,\n  type C as D,\n} from 'b';\ntype E = B;\n";
    assert_names(Language::TypeScript, text, &[("E", Kind::Type)]);
}

#[test]
fn an_f_string_shows_its_code_and_ends_with_its_line() {
    assert_seen(
        Language::Python,
        "a = f\"{{b}} {c(d[1:2]):>{e}} f\"\ng = f'{h(\nreturn 1\ni = f\"\"\"j\n{len(k)} l\"\"\"\nreturn 2\n",
        &[
            (1, "{{b}} ", 's'),
            (1, "c", 'f'),
            (1, "1", 'n'),
            (1, ">", 's'),
            (1, "e", ' '),
            (1, " f\"", 's'),
            (3, "return", 'k'),
            (5, "len", 'f'),
            (5, " l\"\"\"", 's'),
            (6, "return", 'k'),
        ],
    );
}

#[test]
fn python_names_its_constants() {
    let text = "MAX = 1\nMIN: int = 2\nrows = []\nMAX == 3\ndef f():\n    TOP = 4\n";
    let wanted = [
        ("MAX", Kind::Value),
        ("MIN", Kind::Value),
        ("f", Kind::Function),
    ];
    assert_names(Language::Python, text, &wanted);
}

#[test]
fn a_backslash_carries_a_string_over_either_line_ending() {
    let text = "a = 'b\\\r\nc'\r\nreturn 1\r\n";
    assert_seen(
        Language::Python,
        text,
        &[(2, "c'", 's'), (3, "return", 'k')],
    );
    assert_seen(
        Language::Script,
        text,
        &[(2, "c'", 's'), (3, "return", 'k')],
    );
}

#[test]
fn here_documents_follow_each_other_and_a_shift_starts_none() {
    assert_seen(
        Language::Shell,
        "a 3<<'EOF' 4<<EOF\n$b\nEOF\n# $c ${d:-${e}}\nEOF\nreturn 1\nf=$((g +\n1<<3)); (( h = i<<j ))\nreturn 2\n",
        &[
            (2, "$b", 's'),
            (4, "# ", 's'),
            (4, "$c", 't'),
            (4, "${d:-${e}}", 't'),
            (5, "EOF", 's'),
            (6, "return", 'k'),
            (9, "return", 'k'),
        ],
    );
}

#[test]
fn a_toml_list_holds_lists_and_a_heading_ends_one_left_open() {
    let text = "a = [\n    [1],\n    [2]\n]\n[b]\nc = [\n[d]\n";
    assert_names(
        Language::Toml,
        text,
        &[("b", Kind::Section), ("d", Kind::Section)],
    );
}

#[test]
fn a_heading_of_toml_needs_all_its_brackets() {
    assert_names(
        Language::Toml,
        "[[bin]\n[bin\n[[bin]]\n",
        &[("bin", Kind::Section)],
    );
}

#[test]
fn a_json_key_may_have_its_colon_below() {
    let text = "{\n  \"a\"\n    : \"b\"\n}\n";
    assert_seen(
        Language::Json,
        text,
        &[(2, "\"a\"", 'k'), (3, "\"b\"", 's')],
    );
}

#[test]
fn a_fence_is_coloured_in_the_language_it_names() {
    // Four blanks more than the margin, and it closes nothing.
    assert_drawn(
        Language::Markdown,
        r#"
A const, "and" (more)|
|
  ~~~js title=x|
  ...tt|
    ~~~ 'a'|
    ... sss|
const b = 1|
kkkkk   . n|
  ~~~|
  ...|
const, "after"|
|
"#,
    );
    let named = [
        ("rs", 'k'),
        ("Rust,ignore", 'k'),
        ("{.rust .numbers}", 'k'),
        ("rust{1,3}", 'k'),
        ("rust:src/a.rs", 'k'),
        ("typescript", 'k'),
        ("", ' '),
        ("what", ' '),
    ];
    for (info, class) in named {
        let text = format!("``` {info}\nconst A: B = \"c\";\n");
        assert_seen(Language::Markdown, &text, &[(2, "const", class)]);
    }
    assert_seen(
        Language::Markdown,
        "```python3\ndef\n```\n```sh\nif\n",
        &[(2, "def", 'k'), (5, "if", 'k')],
    );
    let text = "```rust\nfn a() {}\n```\n";
    assert_names(Language::Markdown, text, &[]);
}

#[test]
fn only_its_own_sign_as_often_and_alone_closes_a_fence() {
    let text = "~~~~js\n~~~\n````\n~~~~ js\nlet\n~~~~~\nlet\n```js let``` or\nlet\n";
    assert_seen(
        Language::Markdown,
        text,
        &[
            (5, "let", 'k'),
            (6, "~~~~~", '.'),
            (7, "let", ' '),
            (8, "```js let```", 'l'),
            (9, "let", ' '),
        ],
    );
}

#[test]
fn a_fence_in_a_list_or_quote_ends_with_it() {
    assert_seen(
        Language::Markdown,
        "- ~~~js\n  let a\n\n  let b\n- let c\n\n  1. ~~~sh\n     cat <<END\n     if\n     END\n     if\n  let d\n",
        &[
            (1, "-", 'n'),
            (1, "~~~", '.'),
            (2, "let", 'k'),
            (4, "let", 'k'),
            (5, "let c", ' '),
            (7, "1.", 'n'),
            (9, "if", 's'),
            (11, "if", 'k'),
            (12, "let d", ' '),
        ],
    );
    assert_seen(
        Language::Markdown,
        "> > ~~~sh\n> > cat <<END\n> > if\n> > END\n>> if\n> if\n> ~~~sh\n> if\n\nif\n",
        &[
            (3, ">", '.'),
            (3, "if", 's'),
            (4, "END", 's'),
            (5, "if", 'k'),
            (6, "if", ' '),
            (8, "if", 'k'),
            (10, "if", ' '),
        ],
    );
    // A list item goes on after a quote in it, and its fence stands as far in.
    assert_seen(
        Language::Markdown,
        "1. a\n\n    > b\n\n    ```sh\n    if # c\n    ```\n2. d\n",
        &[
            (3, ">", '.'),
            (6, "if", 'k'),
            (6, "# c", 'c'),
            (7, "```", '.'),
            (8, "2.", 'n'),
            (8, "d", ' '),
        ],
    );
    assert_seen(
        Language::Markdown,
        "- a\n  - b\n\n    > c\n    ~~~sh\n    if\n  - if\n",
        &[(6, "if", 'k'), (7, "-", 'n'), (7, "if", ' ')],
    );
    // Its text can stand less far in than the fence.
    assert_seen(
        Language::Markdown,
        "1. a\n\n   > b\n\n    ~~~js\n   let a\n   ~~~\n   ## let b\n",
        &[(6, "let", 'k'), (7, "~~~", '.'), (8, "let b", 'h')],
    );
    assert_seen(
        Language::Markdown,
        "> - a\n>\n>   > b\n>\n>    ~~~js\n>   let a\n>   ~~~\n>   let b\n",
        &[(6, "let", 'k'), (7, "~~~", '.'), (8, "let b", ' ')],
    );
    // Outside a list, what stands as far in after a quote is code.
    assert_seen(
        Language::Markdown,
        "- a\n\n> b\n\n    # c\n\n  D\n===\n",
        &[(5, "# c", ' '), (7, "D", 'h')],
    );
    // The margin of a list in a quote outlasts a fence in it.
    assert_seen(
        Language::Markdown,
        "> 10. a\n>     ~~~js\n>     let\n>     ~~~\n>     ~~~js\n>     let\n",
        &[(3, "let", 'k'), (6, "let", 'k')],
    );
}

#[test]
fn markdown_can_hold_markdown_with_a_fence() {
    assert_seen(
        Language::Markdown,
        "> ~~~~md\n> - ```js\n>   let a = `\n>   ```\n>   let\n> ~~~~\nlet\n",
        &[
            (3, "let", 'k'),
            (3, "`", 's'),
            (4, "```", '.'),
            (5, "let", ' '),
            (6, "~~~~", '.'),
            (7, "let", ' '),
        ],
    );
}

#[test]
fn a_heading_has_a_level_and_a_name_without_its_marks() {
    let text = "# One two ##\n##Three\n> - ### C#\n#######  x\n#\n## ##\n~~~sh\n# a\n~~~\n";
    assert_seen(
        Language::Markdown,
        text,
        &[
            (1, "#", '.'),
            (1, "One two", 'h'),
            (2, "##Three", ' '),
            (3, "###", '.'),
            (3, "C#", 'h'),
            (4, "#######", ' '),
            (5, "#", '.'),
            (8, "# a", 'c'),
        ],
    );
    let (_, names) = draw(Language::Markdown, text);
    let names: Vec<_> = names.iter().map(|(n, k, i)| (n.as_str(), *k, *i)).collect();
    assert_eq!(
        names,
        [("One two", Kind::Heading, 1), ("C#", Kind::Heading, 3)]
    );
}

#[test]
fn what_stands_out_in_a_line_ends_in_it() {
    assert_drawn(
        Language::Markdown,
        r#"
A **bold *both*** and _it_ `code *x*`|
  ..bbbbb.eeee...     .ii. llllllllll|
"#,
    );
    assert_seen(
        Language::Markdown,
        "Dereference *ptr\nand see *other* here.\na ` alone\nsee *ptr and *next* here\n\
         *yes* \\*not\\* snake_case_name 2 * 3 * 4\n~~gone~~ `` a ` b ``\n***a** b* **c\nd**\n",
        &[
            (1, "*ptr", ' '),
            (2, "other", 'i'),
            (3, "` alone", ' '),
            (4, "*ptr and", ' '),
            (4, "next", 'i'),
            (5, "yes", 'i'),
            (5, "not", ' '),
            (5, "snake_case_name 2 * 3 * 4", ' '),
            (6, "gone", 'c'),
            (6, "`` a ` b ``", 'l'),
            (7, "a", 'e'),
            (7, "b", 'i'),
            (7, "**c", ' '),
            (8, "d**", ' '),
        ],
    );
}

#[test]
fn a_link_shows_its_text_and_where_it_goes() {
    assert_seen(
        Language::Markdown,
        "See [the *docs*](https://a.b/c_(d) \"Title\").\n[![Build](b.svg)](https://a.b) x\n\
         [text][ref] and [x] or [y](no address here\n\
         <https://a.b> <me@a.b> <br> https://a.b/c_d_e. End\n[ref]: <a b> 'c'\n[^1]: A *note*.\n",
        &[
            (1, "See", ' '),
            (1, "the", 'a'),
            (1, "docs", 'a'),
            (1, "](", '.'),
            (1, "https://a.b/c_(d) \"Title\"", 's'),
            (2, "Build", 'a'),
            (2, "b.svg", 's'),
            (2, "https://a.b", 's'),
            (2, "x", ' '),
            (3, "text", 'a'),
            (3, "ref", 's'),
            (3, "and [x] or [y](no address here", ' '),
            (4, "<https://a.b> <me@a.b>", 's'),
            (4, "<br>", ' '),
            (4, "https://a.b/c_d_e", 's'),
            (4, ". End", ' '),
            (5, "ref", 'a'),
            (5, "<a b> 'c'", 's'),
            (6, "[^1]:", '.'),
            (6, "note", 'i'),
        ],
    );
}

#[test]
fn a_line_is_told_by_the_marks_it_starts_with() {
    let text = "- [x] done\n- - -\n* [a](b)\n\n| a | `b` |\n|---|:-:|\na | b\nTitle\n===\n\
                below\n***\n";
    assert_seen(
        Language::Markdown,
        text,
        &[
            (1, "- [x]", 'n'),
            (1, "done", ' '),
            (2, "- - -", '.'),
            (3, "*", 'n'),
            (3, "a", 'a'),
            (5, "|", '.'),
            (5, "a", ' '),
            (5, "`b`", 'l'),
            (6, "|---|:-:|", '.'),
            (7, "a | b", ' '),
            (8, "Title", 'h'),
            (9, "===", '.'),
            (10, "below", ' '),
            (11, "***", '.'),
        ],
    );
    assert_names(Language::Markdown, text, &[("Title", Kind::Heading)]);
}

#[test]
fn only_a_comment_that_starts_a_line_goes_on_below() {
    assert_seen(
        Language::Markdown,
        "<!-- a\n# b -->  *c*\n# D <!-- e --> f\ng <!-- h\ni\n",
        &[
            (1, "<!-- a", 'c'),
            (2, "# b -->", 'c'),
            (2, "c", 'i'),
            (3, "D", 'h'),
            (3, "<!-- e -->", 'c'),
            (3, "f", 'h'),
            (4, "g <!-- h", ' '),
            (5, "i", ' '),
        ],
    );
}

#[test]
fn yaml_keys_values_and_blocks_of_text() {
    assert_drawn(
        Language::Yaml,
        r#"
# note|
cccccc|
on: [push, "a: b", 3]|
kk. .ssss. ssssss. n.|
jobs:|
kkkk.|
  - &a name: It's <fine>|
  . tt kkkk. sssssssssss|
    run: | # why|
    kkk. . ccccc|
      if x|
ssssssssss|
|
|
      fi: 'y|
ssssssssssss|
    "v w": !t true|
    kkkkk. tt kkkk|
    c: foo | bar|
    k. sssssssss|
"#,
    );
}

#[test]
fn what_is_left_open_in_yaml_ends_where_a_line_stands_too_far_left() {
    assert_seen(
        Language::Yaml,
        "a: 'b\nc: 1\nd:\n  - \"e\n    f\n  - g: [h,\ni: j, 'k\nl: \"m\n\n  n\" # o\n",
        &[
            (2, "c", 'k'),
            (2, "1", 'n'),
            (5, "f", 's'),
            (6, "g", 'k'),
            (7, "j, 'k", 's'),
            (8, "l", 'k'),
            (10, "n\"", 's'),
            (10, "# o", 'c'),
        ],
    );
    // Its columns are those of the fence.
    assert_seen(
        Language::Markdown,
        "> ~~~yaml\n> a: |\n>   b\n> c: 1\n",
        &[(3, "b", 's'), (4, "c", 'k')],
    );
}

#[test]
fn only_the_first_line_of_markdown_starts_yaml() {
    let text = "---\ntitle: It's *fine*\n---\n*a*\n\n---\nb: c\n";
    assert_seen(
        Language::Markdown,
        text,
        &[
            (1, "---", '.'),
            (2, "title", 'k'),
            (2, "It's *fine*", 's'),
            (3, "---", '.'),
            (4, "a", 'i'),
            (6, "---", '.'),
            (7, "b: c", ' '),
        ],
    );
    assert_names(Language::Markdown, text, &[]);
    assert_seen(
        Language::Markdown,
        "~~~md\n---\na: b\n---\n~~~\n---\nc: d\n",
        &[(3, "a", 'k'), (7, "c: d", ' ')],
    );
    // Here it is a rule.
    assert_seen(
        Language::Markdown,
        "---\n\nA *b*.\nc: d\n",
        &[(3, "b", 'i'), (4, "c: d", ' ')],
    );
    assert_seen(Language::Markdown, "...\n*a*\n", &[(2, "a", 'i')]);
    let text = "---\n\n# Changelog\n\n## v2\n- Fixed\n";
    let headings = [("Changelog", Kind::Heading), ("v2", Kind::Heading)];
    assert_names(Language::Markdown, text, &headings);
    // Comments can stand before the first key, and are none.
    assert_seen(
        Language::Markdown,
        "---\n# a: b\nc: d\n\ne: 1\n---\n*f*\n",
        &[
            (2, "# a: b", 'c'),
            (3, "c", 'k'),
            (5, "e", 'k'),
            (6, "---", '.'),
            (7, "f", 'i'),
        ],
    );
    assert_seen(
        Language::Markdown,
        "---\n# a: b\n\n# c\n",
        &[(2, "# a: b", 'c'), (4, "c", 'h')],
    );
}

/// The view colours a long line in pieces, as they come into sight.
#[test]
fn a_line_in_pieces_is_coloured_as_the_whole() {
    let quoted = "> ~~~~md\n> 1. ~~~js\n>    a = `\n";
    let cases = [
        (
            Language::Script,
            "",
            r#"const a=`x${b({c:`y${d}`})}z`/2,r=/[/"]+/g;f('it\'s',"é\\",1.5e-3)/*c*/;g()// end"#,
        ),
        (
            Language::Rust,
            "",
            r###"  impl<T> A for B<T> { fn f<'a>() { r##"a"#b"## 'é' b'\'' /* a /* b */ c */ "x\"y" } }"###,
        ),
        (
            Language::Shell,
            "",
            r#"a="$(cat <<END | tr "a" 'b')" b#c ${d} "e" # f"#,
        ),
        (
            Language::Script,
            "",
            r#"a=<p b="c'">d'e `f{g.map(h=><I j={`k${l}`}/>)}</p>;m("n")"#,
        ),
        (Language::Json, "", r#"{"a":"b\"c","d":[1,true,null]}"#),
        (Language::Markdown, "", "> > - ~~~{.js} title"),
        (Language::Markdown, quoted, ">    b ${c}`; let d = /[/]/"),
        (Language::Markdown, quoted, ">    ~~~"),
        (Language::Markdown, quoted, "> 2. ~~~sh"),
        (Language::Markdown, quoted, "2. ~~~sh"),
        (Language::Markdown, "", "> ## A  b ##"),
        (
            Language::Markdown,
            "",
            r#"# a **b *c* `d`** [e *f*](g "h")~~i~~"#,
        ),
        (
            Language::Markdown,
            "",
            r"| \| ***a** b* ![c](d) [![e](f)](g) |",
        ),
        (
            Language::Markdown,
            "",
            "- [ ] http://a.b/_c_. <d@e> _f_g_ <!--h-->",
        ),
        (Language::Markdown, "<!--\n", "a --> *b* `c` <!-- d"),
        (Language::Markdown, "---\n", "a: 'b' # c"),
        (Language::Yaml, "a: |\n", "  b: 'c"),
        (Language::Yaml, "", "- &a b: [c d, 1, 'e''f', *g] # h"),
        (
            Language::Python,
            "",
            r#"@a.b def f(x): return f'''a'b{c("d"):>{e}}''' + "c\"d" # e"#,
        ),
    ];
    for (language, above, text) in cases {
        draw(language, text);
        let start = above.lines().fold(State::default(), |state, line| {
            language.line(state, line.as_bytes(), b"", &mut guests::Unseen)
        });
        let mut whole = Drawn {
            line: vec![b' '; text.len()],
            ..Drawn::default()
        };
        let end = language.line(start, text.as_bytes(), b"", &mut whole);
        for length in 1..text.len() {
            let mut place = Place::start(start);
            let mut pieces = Drawn {
                line: vec![b' '; text.len()],
                ..Drawn::default()
            };
            let mut at = 0;
            while at < text.len() {
                let mut piece = Drawn {
                    line: vec![b' '; text.len() - at],
                    ..Drawn::default()
                };
                let read =
                    language.piece(&mut place, &text.as_bytes()[at..], b"", length, &mut piece);
                assert!(read > 0, "no way forward");
                pieces.line[at..].copy_from_slice(&piece.line);
                let names = piece.names.into_iter();
                pieces
                    .names
                    .extend(names.map(|(name, k, i)| (name.start + at..name.end + at, k, i)));
                at += read;
            }
            let (pieces_line, whole_line) = (&pieces.line, &whole.line);
            // Where a key is cut, only its last piece is known to be one.
            let same = pieces_line
                .iter()
                .zip(whole_line)
                .all(|(a, b)| a == b || (language == Language::Json && (*a, *b) == (b's', b'k')));
            assert!(
                same,
                "{length} at a time:\n{text}\n{}\n{}",
                String::from_utf8_lossy(pieces_line),
                String::from_utf8_lossy(whole_line)
            );
            assert_eq!(pieces.names, whole.names);
            assert_eq!(place.state(), end);
        }
    }
}

#[test]
fn a_file_is_known_by_its_name_or_its_first_line() {
    let of = |name: &str, first: &str| Language::of(Path::new(name), first.as_bytes());
    assert_eq!(of("a/b.RS", ""), Some(Language::Rust));
    assert_eq!(of("yarn.lock", ""), None);
    assert_eq!(of("uv.lock", ""), Some(Language::Toml));
    assert_eq!(of(".zshrc", ""), Some(Language::Shell));
    assert_eq!(
        of("run", "#!/usr/bin/env -S python3 -B"),
        Some(Language::Python)
    );
    assert_eq!(of("run", "#!/bin/sh"), Some(Language::Shell));
    assert_eq!(of("README.md", ""), Some(Language::Markdown));
    assert_eq!(of("LICENSE", "MIT"), None);
}

#[test]
fn a_fence_names_its_language() {
    let named = |info: &str| Language::named(info.as_bytes());
    assert_eq!(named("rust"), Some(Language::Rust));
    assert_eq!(named("rust,ignore"), Some(Language::Rust));
    assert_eq!(named("{.python}"), Some(Language::Python));
    assert_eq!(named("js title=a"), Some(Language::Script));
    assert_eq!(named("what"), None);
    assert_eq!(named(""), None);
}
