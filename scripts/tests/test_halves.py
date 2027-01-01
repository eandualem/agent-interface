"""Check where the two features stand that halve the app's tests for macOS.

CI compiles the app's tests there in two jobs, and each runs only its own: one
the tests under desktop::views, one all others. A test module that the wrong
feature leaves out would run in neither, and nothing would say so.
"""

import re
import unittest
from pathlib import Path

SRC = Path(__file__).resolve().parents[2] / "crates/app/src"
VIEWS, SHELL = "skip-views-tests", "skip-shell-tests"
FEATURE = re.compile(r'feature = "(skip-[a-z]+-tests)"')
CFG = re.compile(r"^( *)#\[cfg\([^\]]*\)\]\n", re.M)
# The one way to leave a module out, without its spaces: unless the feature is on,
# and nothing else decides instead of it.
LEAVES_OUT = re.compile(
    r"#\[cfg\((all\((?:[\w\"=]+,)*)?"
    r"not\((?:" + FEATURE.pattern.replace(" ", "") + r"|any\((?:feature=\"skip-[a-z]+-tests\",?){2}\))\)"
    r"(?(1)(?:,[\w\"=]+)*,?\))\)\]"
)
ATTRIBUTE = re.compile(r'#\[(?:[^\[\]"]|"(?:[^"\\]|\\.)*"|\[[^\]]*\])*\]')
BETWEEN = re.compile(r"(?:\s|//.*)*")
FUNCTION = re.compile(r"(?:pub(?:\([^)]*\))? )?(?:async )?fn (\w+)")
MODULE = re.compile(r"(?: *#\[.*\n)* *(?:pub(?:\([^)]*\))? )?mod (\w+)(;| \{\n)")


def is_view(path):
    return path.parts[:2] == ("desktop", "views") or path == Path("desktop/views.rs")


def attributes(text):
    """Each #[cfg] of `text` that names one of the features, and which it names."""
    for found in CFG.finditer(text):
        if named := set(FEATURE.findall(found[0])):
            yield found, named


def wrong_lines(path, text):
    """The lines that could leave a test out of the half that should run it."""
    own = {VIEWS if is_view(path) else SHELL}
    return [
        text.count("\n", 0, found.start()) + 1
        for found, named in attributes(text)
        if named not in (own, {VIEWS, SHELL})
        or not LEAVES_OUT.fullmatch("".join(found[0].split()))
    ]


def tests_that_run(text):
    """The tests in `text` that are not ignored, or only under a condition."""
    names, at = [], 0
    while found := ATTRIBUTE.search(text, at):
        attributes = []
        while found:
            attributes.append(found[0])
            at = BETWEEN.match(text, found.end()).end()
            found = ATTRIBUTE.match(text, at)
        function = FUNCTION.match(text, at)
        if (
            function
            and any(re.match(r"#\[(gpui::)?test\b", it) for it in attributes)
            and not any(it.startswith("#[ignore") for it in attributes)
        ):
            names.append(function[1])
    return names


class HalvesTests(unittest.TestCase):
    def setUp(self):
        self.files = {
            path.relative_to(SRC): path.read_text(encoding="utf-8")
            for path in sorted(SRC.rglob("*.rs"))
        }

    def test_each_half_leaves_out_only_tests_of_the_other(self):
        wrong = [
            f"{path}:{number}"
            for path, text in self.files.items()
            for number in wrong_lines(path, text)
        ]
        self.assertEqual(wrong, [], f"only {VIEWS} under desktop/views, only {SHELL} elsewhere")

    def test_what_is_in_neither_half_is_only_run_by_hand(self):
        for path, text in self.files.items():
            for found, named in attributes(text):
                if len(named) == 1:
                    continue
                module = MODULE.match(text, found.end())
                self.assertTrue(module, f"{path}: both features stand before a module only")
                name = module[1]
                if module[2] == ";":
                    folder = path.parent if path.stem in ("mod", "lib", "main") else path.with_suffix("")
                    inside = [
                        body
                        for other, body in self.files.items()
                        if other == folder / f"{name}.rs" or folder / name in other.parents
                    ]
                else:
                    end = text.index(f"\n{found[1]}}}\n", module.end())
                    inside = [text[module.end() : end]]
                self.assertTrue(inside, f"{path}: mod {name}")
                for body in inside:
                    self.assertEqual(tests_that_run(body), [], f"{path}: mod {name}")

    def test_every_mention_of_a_feature_is_looked_at(self):
        for path, text in self.files.items():
            seen = sum(len(FEATURE.findall(found[0])) for found, _ in attributes(text))
            self.assertEqual(len(re.findall("skip-(?:views|shell)-tests", text)), seen, str(path))

    def test_a_wrong_feature_is_found(self):
        views = f'#[cfg(all(test, not(feature = "{VIEWS}")))]'
        shell = f'#[cfg(all(test, not(feature = "{SHELL}")))]'
        both = f'#[cfg(not(any(\n    feature = "{SHELL}",\n    feature = "{VIEWS}"\n)))]'
        text = "\n".join((views, shell, both, ""))
        self.assertEqual(wrong_lines(Path("desktop/views/team.rs"), text), [2])
        self.assertEqual(wrong_lines(Path("desktop/views.rs"), text), [2])
        self.assertEqual(wrong_lines(Path("desktop/terminal.rs"), text), [1])

    def test_a_condition_that_is_not_the_feature_alone_is_found(self):
        for cfg in (
            f'all(test, feature = "{SHELL}")',
            f'any(test, not(feature = "{SHELL}"))',
            f'not(all(test, not(feature = "{SHELL}")))',
            f'all(test, any(unix, not(feature = "{SHELL}")))',
        ):
            self.assertEqual(wrong_lines(Path("desktop/themes.rs"), f"#[cfg({cfg})]\n"), [1], cfg)
        for cfg in (
            f'not(feature = "{SHELL}")',
            f'all(test, not(feature = "{SHELL}"), debug_assertions)',
            f'all(\n    test,\n    not(feature = "{SHELL}"),\n    target_os = "macos"\n)',
        ):
            self.assertEqual(wrong_lines(Path("desktop/themes.rs"), f"#[cfg({cfg})]\n"), [], cfg)

    def test_a_test_that_would_run_is_found(self):
        text = (
            "#[gpui::test]\n#[ignore = \"by hand [1]\"]\nfn drawn(cx: &mut X) {}\n"
            "    #[test]\n    fn runs() {}\n#[gpui::test]\nasync fn waits(cx: &mut X) {}\n"
            "#[gpui::test]\n#[cfg_attr(\n    not(debug_assertions),\n    ignore = \"why\"\n)]\n"
            "// Why.\npub(super) fn in_debug(cx: &mut X) {}\n#[derive(Debug)]\nstruct Other;\n"
        )
        self.assertEqual(tests_that_run(text), ["runs", "waits", "in_debug"])


if __name__ == "__main__":
    unittest.main()
