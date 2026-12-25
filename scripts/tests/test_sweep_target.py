"""Check which artifacts the sweep keeps."""

import importlib.util
import os
import tempfile
import unittest
from pathlib import Path

SPEC = importlib.util.spec_from_file_location(
    "sweep_target", Path(__file__).resolve().parents[1] / "sweep_target.py"
)
sweep = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(sweep)


A, B, C, D = (letter * 16 for letter in "abcd")


class SweepTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.debug = Path(root.name) / "target" / "debug"

    def write(self, name, content=b""):
        path = self.debug / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(content)
        return path

    def test_keeps_only_units_the_latest_build_reported(self):
        # The hash in a library's name need not be its folder's.
        library = self.write(f"build/foo/{A}/out/libfoo-{D}.rlib")
        script = self.write(f"build/bar/{B}/out/made.rs")
        self.write(f"build/foo/{C}/out/libfoo-{C}.rlib")
        self.write(f"build/gone/{C}/fingerprint/lib-gone")
        program = self.write("examples/window")
        # What a Cargo before 1.100 leaves.
        self.write(f"deps/libfoo-{A}.rlib")
        self.write(f".fingerprint/foo-{A}/lib-foo")
        self.write(f"build/bar-{B}/out/made.rs")
        self.write(f"examples/window-{A}")
        hashes = sweep.unit_hashes(
            {"reason": "compiler-artifact", "filenames": [str(library)], "executable": None}
        ) | sweep.unit_hashes({"reason": "build-script-executed", "out_dir": str(script.parent)})
        sweep.sweep(self.debug, hashes)
        self.assertEqual(
            {path for path in self.debug.rglob("*") if path.is_file()}, {library, script, program}
        )
        self.assertEqual({path.name for path in self.debug.iterdir()}, {"build", "examples"})
        self.assertEqual({path.name for path in (self.debug / "build").iterdir()}, {"foo", "bar"})

    def test_leaves_what_no_cargo_made(self):
        kept = {self.write("build/foo/notes.txt"), self.write("build/foo/local/file")}
        sweep.sweep(self.debug, set())
        self.assertEqual({path for path in self.debug.rglob("*") if path.is_file()}, kept)

    def test_finds_the_unit_of_a_program_copied_out_of_its_folder(self):
        for folder in ("", "examples/"):
            program = self.write(f"{folder}agent-interface", b"current")
            self.write(f"build/app/{A}/out/agent_interface", b"current")
            self.write(f"build/app/{B}/out/agent_interface", b"earlier")
            message = {"reason": "compiler-artifact", "filenames": [str(program)]}
            self.assertEqual(sweep.copied_hashes(message), {A})

    def test_sees_another_build_write_into_a_folder_that_was_there(self):
        output = self.write(f"build/foo/{A}/out/libfoo-{A}.rlib")
        for path in (output, *output.relative_to(self.debug).parents):
            os.utime(self.debug / path, (1000, 1000))
        self.assertFalse(sweep.written_since(self.debug, 1500))
        os.utime(output, (2000, 2000))
        self.assertTrue(sweep.written_since(self.debug, 1500))

    def test_keeps_only_the_object_files_a_units_output_names(self):
        def left(unit, output, content, *objects):
            out = self.write(f"build/{unit}/{A}/out/{output}", content).parent
            for name in objects:
                self.write(f"build/{unit}/{A}/out/{name}")
            return [path.name for path in sweep.unnamed_objects(out)]

        # A library's object files carry its hash, a program's do not.
        library = f"foo-{A}.unit"
        self.assertEqual(
            left("foo", f"libfoo-{A}.rlib", f"{library}.latest.rcgu.o/".encode(),
                 f"{library}.latest.rcgu.o", f"{library}.earlier.rcgu.o"),
            [f"{library}.earlier.rcgu.o"],
        )
        self.assertEqual(
            left("app", "app", b"/out/app.unit.latest.rcgu.o\0",
                 "app.unit.latest.rcgu.o", "app.unit.earlier.rcgu.o"),
            ["app.unit.earlier.rcgu.o"],
        )
        # These outputs name no object file, so their units keep them all.
        self.assertEqual(left("bar", "bar", b"linked", "bar.unit.earlier.rcgu.o"), [])
        self.assertEqual(left("baz", "baz", b"", "baz.unit.earlier.rcgu.o"), [])
        # An output that cannot be read keeps its unit's object files too.
        # Root reads any file, so the case is left out there.
        if os.geteuid():
            self.write(f"build/qux/{A}/out/qux", b"qux.unit.latest.rcgu.o").chmod(0)
            out = self.write(f"build/qux/{A}/out/qux.unit.latest.rcgu.o").parent
            self.write(f"build/qux/{A}/out/qux.unit.earlier.rcgu.o")
            self.assertEqual(sweep.unnamed_objects(out), [])


if __name__ == "__main__":
    unittest.main()
