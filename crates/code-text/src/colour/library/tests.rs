//! That the scopes of each syntax come out in our classes.

use std::ops::Range;

use super::*;
use crate::colour::Kind;

struct Drawn(Vec<u8>);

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
        self.0[range].fill(letter);
    }

    fn name(&mut self, _: Range<usize>, _: Kind, _: usize) {}
}

/// `pairs` alternates lines of code with their colours.
#[track_caller]
fn assert_drawn(language: Language, pairs: &str) {
    let lines: Vec<&str> = pairs.lines().skip(1).collect();
    let mut state = State::start(language);
    let mut drawn = String::from("\n");
    for code in lines.iter().step_by(2) {
        let mut out = Drawn(vec![b' '; code.len()]);
        state.line(&format!("{code}\n"), &mut out);
        let marks = String::from_utf8(out.0).unwrap();
        drawn += &format!("{code}\n{}\n", marks.trim_end());
    }
    assert!(drawn == pairs, "drawn:{drawn}\nwanted:{pairs}");
}

#[test]
fn rust_attributes_lifetimes_and_strings() {
    assert_drawn(
        Language::Rust,
        r##"
#[derive(Clone)]
................
pub fn open<'a>(path: &'a Path) -> Option<u8> {
kkk kk ffff.tt..    . .tt     . .. tttttt.kk. .
    let c = r"b"; // LIMIT
    kkk   . ssss. ccccccccc
    LIMIT + 1.5
    nnnnn . nnn
"##,
    );
}

#[test]
fn jsx_holds_code() {
    assert_drawn(
        Language::Script,
        r##"
const a = <b class="c">{d}</b>; // e
kkkkk   . .t      .sss.. ...t.. cccc
"##,
    );
}

#[test]
fn a_template_holds_code() {
    assert_drawn(
        Language::TypeScript,
        r##"
import { a } from "b";
kkkkkk .   . kkkk sss.
const c = `to ${this.d ?? "e"}`;
kkkkk   . ssss..kkkk.  .. sss.s.
"##,
    );
}

#[test]
fn an_f_string_holds_code() {
    assert_drawn(
        Language::Python,
        r##"
@app.route("/")
f   .fffff.sss.
async def load(self, a=None):  # b
kkkkk kkk ffff.    .  .kkkk..  cccc
    return f"{a} b" + LIMIT
    kkkkkk ss. .sss . nnnnn
"##,
    );
}

#[test]
fn a_string_holds_a_command_and_here_documents_end() {
    assert_drawn(
        Language::Shell,
        r##"
dir="$(cd "$1" && pwd)"
   .s..ff stts .. fff.s
cat <<END
fff ssssss
  to $dir
ssssstttts
END
sss
if true; then
kk ffff. kkkk
"##,
    );
}

#[test]
fn keys_of_json_stand_apart() {
    assert_drawn(
        Language::Json,
        r##"
{ "a\n": "b\n", "c": [-1.5, true] } // d
. kkkkk. sssss. kkk. .nnnn. kkkk. . ccccc
"##,
    );
}

#[test]
fn keys_and_tables_of_toml() {
    assert_drawn(
        Language::Toml,
        r##"
[a.b] # c
.t.t. ccc
d = "e"
k . sss
f = [1, true]
k . .n. kkkk.
"##,
    );
}

#[test]
fn markdown_marks_and_a_fence() {
    assert_drawn(
        Language::Markdown,
        r##"
# A `b`
.hhhlllh
A *b **c*** [d](https://e.f)
  .ii..e... .a..sssssssssss.
- g
n
```rust
...tttt
let h = 1;
kkk   . n.
```
...
"##,
    );
}

#[test]
fn keys_and_values_of_yaml() {
    assert_drawn(
        Language::Yaml,
        r##"
a: &b It's # c
k. tt ssss cccc
d: |
k. .
  e
ssss
f: [1.5, true, "g"]
k. .nnn. kkkk. sss.
"##,
    );
}
