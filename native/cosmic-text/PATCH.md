# cosmic-text 0.19.0 with a quicker search for a font

This is the crates.io `cosmic-text` 0.19.0 source under MIT OR Apache-2.0, with
both licences retained. The crate's tests, benchmarks, fonts, samples and
scripts are left out, and with them the entries of `Cargo.toml` that name them
and its README.

GPUI lays out all text on Linux with this library. For a character that no font
has, the release shapes the word again with every face of the system, each time
the character comes. A page of Chinese, Japanese or Korean on a system without a
font for it stands still because of that. Neither the library nor GPUI has a way
to change that search from outside, so the workspace patches crates.io to this
directory.

The one change: a face is passed over if it has none of the characters that are
missing.

- `src/font/coverage.rs` (new) reads which face has which characters, once, when
  all faces are to be tried for the first time. `FontSystem::db_mut` drops it.
- `FontFallbackIter` passes over faces before it loads them. The order of all
  others stays, and so does the glyph that is found. The names that belong to a
  script come first, as in the release, and nothing is looked up before they have
  failed: with a font of such a name a character costs what it did. Only a name
  that no face has is skipped, which `FontSystem` remembers until `db_mut`.
- `shape_run` does this only for a word of characters that shaping never joins
  or replaces, but for Hangul and voiced kana: for those the faces that have
  their parts are tried too. Any other word, such as one with a combining mark,
  a joiner or text from right to left, is searched as in the release.

A font that turns its own box for a missing character into another glyph would
be passed over too. None is known that does.

The tests are in `crates/app/tests/missing_glyphs.rs`, as the workspace does not
run those of this directory.

Remove this copy when upstream asks a font which characters it has before it
shapes a word with it.
