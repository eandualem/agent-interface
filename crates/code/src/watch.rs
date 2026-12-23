//! What changed on disk in one worktree, said while it is open.

#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the watch itself comes with the next change")
)]
mod rules;
