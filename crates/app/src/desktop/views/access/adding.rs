//! What an add form adds to the chosen agent, and which form that is.
use agent_interface_roster::profiles::access::{Access, Entry, Grant, RepositoryAccess};

/// A thing being added to the chosen agent, with the access chosen for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Adding {
    Repository(RepositoryAccess),
    Folder(Access),
    /// A folder outside the workspace root, which is read-only.
    ExternalFolder,
    /// For the swarms the agent starts from now on, as the rest.
    SwarmRepository(RepositoryAccess),
    SwarmFolder,
    SwarmExternalFolder,
}

/// One add form. Each agent keeps a draft for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Slot {
    Repository,
    Folder,
    SwarmFolder,
    SwarmRepository,
}

impl Adding {
    /// The form it is chosen in.
    pub(super) fn slot(self) -> Slot {
        match self {
            Self::Repository(_) => Slot::Repository,
            Self::Folder(_) | Self::ExternalFolder => Slot::Folder,
            Self::SwarmRepository(_) => Slot::SwarmRepository,
            Self::SwarmFolder | Self::SwarmExternalFolder => Slot::SwarmFolder,
        }
    }

    /// The grant that adds `value`, a repository or a path, with this access.
    pub(super) fn grant(self, value: String) -> Grant {
        let (access, external_read_only) = match self {
            Self::Repository(access) | Self::SwarmRepository(access) => {
                return Grant::Repository {
                    repo: value,
                    access,
                };
            }
            Self::Folder(access) => (access, false),
            Self::SwarmFolder => (Access::Read, false),
            Self::ExternalFolder | Self::SwarmExternalFolder => (Access::Read, true),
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
    pub(super) const ALL: [Self; 4] = [
        Self::Repository,
        Self::Folder,
        Self::SwarmFolder,
        Self::SwarmRepository,
    ];

    /// Whether it adds to what the agent's swarms begin with, not to what the
    /// agent itself has.
    pub(super) fn for_swarms(self) -> bool {
        matches!(self, Self::SwarmFolder | Self::SwarmRepository)
    }

    /// The line that opens it, what its field asks for, and the line's ID.
    pub(super) fn words(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Repository => ("Add a repository", "owner/name", "access-add-repo"),
            Self::Folder => ("Add a folder", "/absolute/path", "access-add-folder"),
            Self::SwarmFolder => ("Add a folder", "/absolute/path", "access-add-swarm-folder"),
            Self::SwarmRepository => ("Add a repository", "owner/name", "access-add-swarm-repo"),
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
            // Core lets no swarm start with writing.
            Self::SwarmFolder => &[
                (Adding::SwarmFolder, "Read"),
                (Adding::SwarmExternalFolder, "External, read-only"),
            ],
            Self::SwarmRepository => &[
                (Adding::SwarmRepository(RepositoryAccess::Read), "Read"),
                (
                    Adding::SwarmRepository(RepositoryAccess::ReadIssues),
                    "Read + issues",
                ),
            ],
        }
    }

    /// The access it opens with.
    pub(super) fn first(self) -> Adding {
        match self {
            // What collaborating on a repository needs.
            Self::Repository => Adding::Repository(RepositoryAccess::ReadIssues),
            Self::Folder => Adding::Folder(Access::Read),
            Self::SwarmFolder => Adding::SwarmFolder,
            Self::SwarmRepository => Adding::SwarmRepository(RepositoryAccess::Read),
        }
    }
}
