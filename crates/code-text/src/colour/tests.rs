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
    for line in text.lines() {
        let mut out = Drawn {
            line: vec![b' '; line.len()],
            ..Drawn::default()
        };
        state = language.line(state, line.as_bytes(), &mut out);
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
kkk kk ffff.tt.. ..   .tt tttt. .. tttttt.  . .|
    let c = '\''; let d = 'é'; b'x' /* a /* b */ c */ LIMIT|
    kkk   . ssss. kkk   . ssss. ssss ccccccccccccccccc nnnnn|
#[derive(Clone, Copy)]|
......................|
    r#type.match_it(0..10, 1.5e-3, 0xFFu8) != vec![1]|
          .ffffffff.n..nn. nnnnnn. nnnnnn. .. ffff.n.|
    let s = r#"one "quote" here|
    kkk   . sssssssssssssssssss|
 // not a comment "# ; // one|
sssssssssssssssssss . cccccc|
    "two \" lines|
    sssssssssssss|
 /* text */" /* open|
sssssssssss ccccccc|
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
kkkk ttt . .     .       ..       .   kk ttt|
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
   .s..   s..        ssss.s ..    .s cccccc|
if [ "$#" -gt 1 ]; then echo ${a#b} a#b --if; fi|
kk . ssss     n .. kkkk      tttttt  .      . kk|
run() { cat <<-'END' | sort|
fff.. .     ........ .     |
	fi "not code|
ssssssssssssss|
	END|
ssss|
}; x=$((1 << y))|
..  ....n .. ...|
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

/// The view colours a long line in pieces, as they come into sight.
#[test]
fn a_line_in_pieces_is_coloured_as_the_whole() {
    let cases = [
        (
            Language::Script,
            r#"const a=`x${b({c:`y${d}`})}z`/2,r=/[/"]+/g;f('it\'s',"é\\",1.5e-3)/*c*/;g()// end"#,
        ),
        (
            Language::Rust,
            r###"  impl<T> A for B<T> { fn f<'a>() { r##"a"#b"## 'é' b'\'' /* a /* b */ c */ "x\"y" } }"###,
        ),
        (
            Language::Shell,
            r#"a="$(cat <<END | tr "a" 'b')" b#c ${d} "e" # f"#,
        ),
        (Language::Json, r#"{"a":"b\"c","d":[1,true,null]}"#),
        (
            Language::Python,
            r#"@a.b def f(x): return f'''a'b''' + "c\"d" # e"#,
        ),
    ];
    for (language, text) in cases {
        let mut whole = Drawn {
            line: vec![b' '; text.len()],
            ..Drawn::default()
        };
        let end = language.line(State::default(), text.as_bytes(), &mut whole);
        for length in 1..text.len() {
            let mut place = Place::start(State::default());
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
                let read = language.piece(&mut place, &text.as_bytes()[at..], length, &mut piece);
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
    assert_eq!(of("LICENSE", "MIT"), None);
}
