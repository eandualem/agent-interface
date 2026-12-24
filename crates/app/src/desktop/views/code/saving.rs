//! What somebody typed in the code view and has not saved yet.

use agent_interface_code_text::{text::Text, unsaved::Disk};

mod store;

/// What the view of a file knows of the disk. Nobody can type yet, so this only
/// says whether a text from there may be shown.
pub(super) struct Saving {
    pub(super) disk: Disk,
}

impl Saving {
    /// For a file that opens with this text, as it was read.
    pub(super) fn new(text: Text) -> Self {
        Self {
            disk: Disk::new(text.into()),
        }
    }
}
