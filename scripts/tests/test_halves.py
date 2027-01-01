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
ATTRIBUTE = re.compile(r"^( *)#\[cfg\([^\]]*\)\]\n", re.M)
MODULE = re.compile(r"(?: *#\[.*\n)* *(?:pub(?:\([^)]*\))? )?mod (\w+)(;| \{\n)")


def is_view(path):
    return path.parts[:2] == ("desktop", "views") or path == Path("desktop/views.rs")


def attributes(text):
    """Each #[cfg] of `text` that names one of the features, and which it names."""
    for found in ATTRIBUTE.finditer(text):
        if named := set(FEATURE.findall(found[0])):
            yield found, named


def wrong_lines(path, text):
    """The lines that leave a test out of the half that should run it."""
    own = {VIEWS if is_view(path) else SHELL}
    return [
        text.count("\n", 0, found.start()) + 1
        for found, named in attributes(text)
        if named not in (own, {VIEWS, SHELL})
    ]


def tests_that_run(text):
    """The tests in `text` that are not ignored."""
    return re.findall(
        r"#\[(?:gpui::)?test\b.*\]\n(?!(?: *#\[.*\n)* *#\[ignore)(?: *#\[.*\n)* *(?:async )?fn (\w+)",
        text,
    )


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

    def test_a_test_that_would_run_is_found(self):
        text = (
            "#[gpui::test]\n#[ignore = \"by hand\"]\nfn drawn(cx: &mut X) {}\n"
            "    #[test]\n    fn runs() {}\n#[gpui::test]\nasync fn waits(cx: &mut X) {}\n"
        )
        self.assertEqual(tests_that_run(text), ["runs", "waits"])


if __name__ == "__main__":
    unittest.main()
