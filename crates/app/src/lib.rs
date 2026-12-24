//! The terminal path from a tmux control-mode client to a drawn grid, and
//! library reads and saves on a storage worker.
//!
//! The native desktop window manages saved layouts, terminal connections and
//! optional information views. A separate benchmark window measures the terminal path.

#![forbid(unsafe_code)]

mod adoption;
mod agent_browser;
#[cfg(test)]
mod cjk;
mod code_figures;
pub mod desktop;
mod diagnostics;
pub mod library;
pub mod panes;
mod profiles;
mod restore;
mod roster;
mod seed;
mod sessions;
mod stream;
pub mod view;
