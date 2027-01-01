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
MENTION = re.compile("skip-(?:views|shell)-tests")
CFG = re.compile(r"^ *#\[cfg\([^\]]*\)\]\n", re.M)
# The one way to leave a module out, without its spaces: unless the feature is on,
# and nothing else decides instead of it.
LEAVES_OUT = re.compile(
    r"#\[cfg\((all\((?:[\w\"=]+,)*)?"
    r"not\(feature=\"(skip-[a-z]+-tests)\"\)"
    r"(?(1)(?:,[\w\"=]+)*,?\))\)\]"
)


def is_view(path):
    return path.parts[:2] == ("desktop", "views") or path == Path("desktop/views.rs")


def wrong_lines(path, text):
    """The lines that could leave a test out of the half that should run it."""
    own = VIEWS if is_view(path) else SHELL
    right = []
    for found in CFG.finditer(text):
        whole = LEAVES_OUT.fullmatch("".join(found[0].split()))
        if whole and whole[2] == own:
            right.append(range(*found.span()))
    return [
        text.count("\n", 0, found.start()) + 1
        for found in MENTION.finditer(text)
        if not any(found.start() in span for span in right)
    ]


class HalvesTests(unittest.TestCase):
    def test_each_half_leaves_out_only_tests_of_the_other(self):
        wrong = [
            f"{path.relative_to(SRC)}:{number}"
            for path in sorted(SRC.rglob("*.rs"))
            for number in wrong_lines(path.relative_to(SRC), path.read_text(encoding="utf-8"))
        ]
        self.assertEqual(wrong, [], f"not({VIEWS}) in desktop/views, not({SHELL}) elsewhere")

    def test_a_wrong_feature_is_found(self):
        views = f'#[cfg(all(test, not(feature = "{VIEWS}")))]'
        shell = f'#[cfg(all(test, not(feature = "{SHELL}")))]'
        text = f"{views}\n{shell}\n"
        self.assertEqual(wrong_lines(Path("desktop/views/team.rs"), text), [2])
        self.assertEqual(wrong_lines(Path("desktop/views.rs"), text), [2])
        self.assertEqual(wrong_lines(Path("desktop/terminal.rs"), text), [1])

    def test_a_condition_that_is_not_the_feature_alone_is_found(self):
        def wrong(attribute):
            return wrong_lines(Path("desktop/themes.rs"), attribute + "\n")

        for cfg in (
            f'all(test, feature = "{SHELL}")',
            f'any(test, not(feature = "{SHELL}"))',
            f'not(all(test, not(feature = "{SHELL}")))',
            f'all(test, any(unix, not(feature = "{SHELL}")))',
            f'not(any(feature = "{SHELL}", feature = "{VIEWS}"))',
        ):
            self.assertTrue(wrong(f"#[cfg({cfg})]"), cfg)
        self.assertTrue(wrong(f'#[cfg_attr(feature = "{SHELL}", ignore)]'))
        self.assertTrue(wrong(f'if cfg!(feature = "{SHELL}") {{}}'))
        for cfg in (
            f'not(feature = "{SHELL}")',
            f'all(test, not(feature = "{SHELL}"), debug_assertions)',
            f'all(\n    test,\n    not(feature = "{SHELL}"),\n    target_os = "macos"\n)',
        ):
            self.assertEqual(wrong(f"#[cfg({cfg})]"), [], cfg)


if __name__ == "__main__":
    unittest.main()
