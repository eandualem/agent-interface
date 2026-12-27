# zbus 5.19.0

This is the MIT-licensed crates.io `zbus` 5.19.0 source, with its licence
retained. The crate's tests, benchmarks, examples and changelog are left out, and
with them the entries of `Cargo.toml` that name them and what only they use.

GPUI's Linux backend speaks D-Bus through zbus 5, for the desktop's portals,
notifications, keyring, accessibility and the news that the system goes to sleep.
The release ends a connection at a message whose header has a field that it does
not know, so another program of the same bus can cut the app off from it:
[RUSTSEC-2026-0724](https://rustsec.org/advisories/RUSTSEC-2026-0724). That is
fixed in zbus 6.9.0 alone, by
[zbus#2251](https://github.com/z-galaxy/zbus/pull/2251), and `accesskit_unix` and
`atspi` still ask for zbus 5.

The one change: what a header holds beyond the specification is ignored, as the
specification asks.

- `src/message/known_fields.rs` (new) goes through the header fields of a
  received message and leaves out those it does not know. As in 6.9.0, their
  values are passed over by type and length and never read: reading one fails if
  it names a file that did not come with the message.
- `Message::from_raw_parts` reads only the fields that are left, one by one, with
  the code that read them all before, now `Fields::set`.
- `PrimaryHeader` drops unknown flags, which the advisory names too for versions
  before 6.0.

A field of code 0, a type that does not exist, a value longer than the header or
one in more than 64 containers still ends the connection.

The tests are in `crates/app/tests/dbus_unknown_header.rs`, as the workspace does
not run those of this directory.

Remove this copy when GPUI's Linux backend and `accesskit_unix` use zbus 6.9.0 or
later.
