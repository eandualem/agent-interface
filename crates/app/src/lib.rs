//! The terminal path from a tmux control-mode client to a drawn grid, and
//! library reads and saves on a storage worker.
//!
//! The native desktop window manages saved layouts, terminal connections and
//! optional information views. A separate benchmark window measures the terminal path.

#![forbid(unsafe_code)]

pub mod adoption;
mod agent_browser;
pub mod artifacts;
pub mod code_figures;
pub mod desktop;
pub mod diagnostics;
pub mod library;
pub mod panes;
pub mod profiles;
mod restore;
pub mod roster;
mod seed;
pub mod sessions;
mod stream;
pub mod view;

#[cfg(test)]
mod perf_r2_common;
#[cfg(test)]
mod perf_r2_load4;
