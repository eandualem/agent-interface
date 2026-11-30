"""The settings a test adds so the app opens past its terms screen.

The version comes from the app's source, so a new terms version needs no
change here.
"""
from pathlib import Path
import re

_SOURCE = Path(__file__).resolve().parents[1] / "crates/app/src/desktop/terms.rs"


def accepted_terms():
    """A `[terms]` table accepting the terms in force, for settings.toml."""
    version = re.search(r'pub const VERSION: &str = "([^"]+)";', _SOURCE.read_text()).group(1)
    return f'\n[terms]\nversion = "{version}"\naccepted_at = "2026-01-01T00:00:00Z"\n'
