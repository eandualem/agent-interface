//! What an add form adds to the chosen agent, and which form that is.
use agent_interface_roster::profiles::access::{Access, Entry, Grant, RepositoryAccess};

/// A thing being added to the chosen agent, with the access chosen for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Adding {
    Repository(RepositoryAccess),
    Folder(Access),
    /// A folder outside the workspace root, which is read-only.
    ExternalFolder,
}

/// One add form. Each agent keeps a draft for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Slot {
    Repository,
    Folder,
}

impl Adding {
    /// The form it is chosen in.
    pub(super) fn slot(self) -> Slot {
        match self {
            Self::Repository(_) => Slot::Repository,
            Self::Folder(_) | Self::ExternalFolder => Slot::Folder,
        }
    }

    /// The grant that adds `value`, a repository or a path, with this access.
    pub(super) fn grant(self, value: String) -> Grant {
        let (access, external_read_only) = match self {
            Self::Repository(access) => {
                return Grant::Repository {
                    repo: value,
                    access,
                };
            }
            Self::Folder(access) => (access, false),
            Self::ExternalFolder => (Access::Read, true),
        };
        Grant::Folder {
            entry: Entry::Folder,
            machine: None,
            machine_name: None,
            path: value,
            access,
            external_read_only,
        }
    }
}

impl Slot {
    /// Every form, in the order a kept draft is looked for.
    pub(super) const ALL: [Self; 2] = [Self::Repository, Self::Folder];

    /// The line that opens it, what its field asks for, and the line's ID.
    pub(super) fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Repository => ("Add a repository", "owner/name", "access-add-repo"),
            Self::Folder => ("Add a folder", "/absolute/path", "access-add-folder"),
        }
    }

    /// The access it offers.
    pub(super) fn choices(self) -> &'static [(Adding, &'static str)] {
        match self {
            Self::Repository => &[
                (Adding::Repository(RepositoryAccess::Read), "Read"),
                (
                    Adding::Repository(RepositoryAccess::ReadIssues),
                    "Read + issues",
                ),
                (Adding::Repository(RepositoryAccess::Write), "Write"),
            ],
            Self::Folder => &[
                (Adding::Folder(Access::Read), "Read"),
                (Adding::Folder(Access::Write), "Write"),
                (Adding::ExternalFolder, "External, read-only"),
            ],
        }
    }

    /// The access it opens with.
    pub(super) fn first(self) -> Adding {
        match self {
            // What collaborating on a repository needs.
            Self::Repository => Adding::Repository(RepositoryAccess::ReadIssues),
            Self::Folder => Adding::Folder(Access::Read),
        }
    }
}
