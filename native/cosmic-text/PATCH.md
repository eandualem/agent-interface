# cosmic-text 0.19.0, a local copy

This is the crates.io `cosmic-text` 0.19.0 source under MIT OR Apache-2.0, with
both licences retained. `src` is unchanged. The crate's tests, benchmarks,
fonts, samples and scripts are left out, and with them the entries of
`Cargo.toml` that name them and its README.

GPUI lays out all text on Linux with this library. For a character that no font
has, it shapes the word again with every face of the system, each time the
character comes. A page of Chinese, Japanese or Korean on a system without a
font for it stands still because of that. Neither the library nor GPUI has a way
to change that search from outside, so the workspace patches crates.io to this
directory.

Remove this copy when upstream asks a font which characters it has before it
shapes a word with it.
