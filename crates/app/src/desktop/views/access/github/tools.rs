//! What Agent Interface Core says of the tools an agent's GitHub access needs
//! and a sandboxed agent on this computer wouldn't find.
use crate::profiles::Client;

#[derive(Default)]
pub(in crate::desktop::views::access) struct Tools {
    /// Core's own program, once it was needed.
    #[allow(dead_code)]
    pub client: Option<Client>,
}

impl Tools {
    /// Whether Core's service restarts from here now.
    #[allow(dead_code)]
    pub fn restarting(&self) -> bool {
        false
    }
}
