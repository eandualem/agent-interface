# GPUI macOS integration

This directory contains the build inputs from the Apache-2.0-licensed
[`gpui-pre-macos` 0.3.9 package](https://crates.io/crates/gpui-pre-macos/0.3.9).
Its package archive SHA-256 is `c7c988b7e49775cc8542dbe48d5a10e073d8e898a023ef3ff3d24f33363e9863`.
The upstream source revision is `93d745668805029476e6d7fbb19652116fed51de`.
The original licence is retained in `LICENSE-APACHE`.

The local changes in `src/window.rs` and `src/pasteboard.rs` are:

- Forward the native window's accessibility focus query to the content-view
  AccessKit adapter. Fall back to the window itself when there is no focused
  child or installed adapter, without re-entering the superclass focus search.
- Initialize the adapter with the window's current key status, because the
  window can become key before the adapter is installed.
- Prime accessibility at window creation so GPUI builds its text tree before
  the first external focus query. This enables accessibility rendering from
  startup instead of waiting for an assistive client.

- Read current file-URL pasteboard entries as well as legacy filename lists.
- Accept image drags, including floating screenshot thumbnails, by staging a
  PNG in a private temporary directory. Detected input formats are limited to
  PNG, TIFF and JPEG before decoder construction. Cancelled drags remove the staged image;
  accepted drops retain it for the receiving terminal program. `Cargo.toml` adds
  the existing MIT OR Apache-2.0 `tempfile` dependency, pinned to 3.27.0.

- Leave plain Cmd+C and Cmd+A to an embedded web page that is the window's
  first responder: the GPUI view declines that key equivalent, so the Edit
  menu's native `copy:` and `selectAll:` reach the page whatever GPUI element
  has GPUI focus. A click in the page never moves GPUI focus by itself.

- Tell the repeats of a held key as repeats also where the input methods hand
  the key back, as they do Escape and the arrows. Upstream tells each one as a
  new press. `crates/app/tests/macos_held_keys.rs` checks it in a real window.

The workspace patches this existing dependency locally; it keeps the rest of
the GPUI package family at 0.3.9. Remove this override when a pinned upstream
version supplies equivalent native focus, image staging, web-page edit
keys and repeats of held keys. Keep these sources separate from application
code so an upstream update can be compared directly.
