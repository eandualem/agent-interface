"""Check that a fetch whose connection hangs is begun again."""

import contextlib
import importlib.util
import io
import os
import subprocess
import tempfile
import time
import unittest
from pathlib import Path
from unittest import mock

SPEC = importlib.util.spec_from_file_location(
    "prepare_native", Path(__file__).resolve().parents[1] / "prepare-native.py"
)
prepare = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(prepare)

# Git's connection: the first one only waits, the next one reaches the repository.
CONNECTION = """[ -e "$HUNG" ] || { echo $$ > "$HUNG"; exec sleep 600; }
shift
eval "$*"
"""


class FetchTests(unittest.TestCase):
    def test_a_connection_that_hangs_is_stopped_and_begun_again(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        root = Path(root.name)
        (root / "connection.sh").write_text(CONNECTION)
        env = dict(
            os.environ,
            HUNG=str(root / "hung"),
            GIT_SSH_COMMAND=f"sh {root}/connection.sh",
            GIT_SSH_VARIANT="simple",
            GIT_CONFIG_GLOBAL=os.devnull,
        )
        origin = root / "origin"

        def git(folder, *args):
            return subprocess.run(
                ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args],
                cwd=folder, env=env, check=True, capture_output=True, text=True,
            ).stdout.strip()

        origin.mkdir()
        git(origin, "init", "--quiet")
        git(origin, "commit", "--quiet", "--allow-empty", "-m", "source")
        commit = git(origin, "rev-parse", "HEAD")

        with (
            mock.patch.object(prepare, "FETCH_LIMITS", (2, 30)),
            contextlib.redirect_stderr(io.StringIO()),
        ):
            source = prepare.fetch(root, env, f"ssh://host{origin}", commit)

        self.assertEqual(git(source, "rev-parse", "FETCH_HEAD"), commit)
        hung = int((root / "hung").read_text())
        for _ in range(50):
            try:
                os.kill(hung, 0)
            except ProcessLookupError:
                return
            time.sleep(0.1)
        self.fail("the connection that hung is still open")


if __name__ == "__main__":
    unittest.main()
