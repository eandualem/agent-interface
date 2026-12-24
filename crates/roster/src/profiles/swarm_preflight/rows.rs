//! The order and the groups a [`SwarmPreflight`] is shown in. It has no words:
//! those belong to the view.

use super::{Answer, CleanBrowser, Folder, LocalServers, Repository, SwarmPreflight, Tool, TurnOn};

/// What is shown together, as it stands the same for one reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row<'a> {
    /// How it stands.
    pub standing: Standing,
    /// What it is about: one or more.
    pub subjects: Vec<Subject<'a>>,
    /// Core's reason, if it gave one.
    pub why: Option<&'a str>,
}

/// How something stands for a member, in the order it is shown in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It keeps members from starting.
    Stops,
    /// A member goes without it.
    Missing {
        /// For a tool: whether it would run with Development Access; none
        /// where that doesn't apply.
        with_development_access: Option<Answer>,
    },
    /// Not known.
    Unknown,
    /// A member has it.
    Has,
}

/// What a row is about. A tool, folder or repository without a name is one
/// that can't be read, and always unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject<'a> {
    /// Whether members can start.
    Start,
    /// Whether Development Access can be had, on or off.
    DevelopmentAccess,
    /// A tool.
    Tool(&'a Tool),
    /// All tools, as Core gave no list.
    Tools,
    /// The clean browser.
    CleanBrowser(&'a CleanBrowser),
    /// A folder.
    Folder(&'a Folder),
    /// All folders, as Core gave no list.
    Folders,
    /// A repository.
    Repository(&'a Repository),
    /// All repositories, as Core gave no list.
    Repositories,
    /// The internet.
    Internet,
    /// The servers on the machine, and which of them.
    LocalServers(LocalServers),
    /// Something to turn on that the app has no switch for.
    TurnOn(&'a TurnOn),
}

/// What the app has a switch of its own for.
const DEVELOPMENT_ACCESS: &str = "development_access";

impl SwarmPreflight {
    /// The answer as rows: what keeps members from starting, what they go
    /// without, what is not known, what they have.
    pub fn rows(&self) -> Vec<Row<'_>> {
        let mut rows = Rows::default();

        let start = &self.confinement;
        let standing = match start.available {
            Answer::Yes => None,
            Answer::No => Some(Standing::Stops),
            Answer::Unknown => Some(Standing::Unknown),
        };
        if let Some(standing) = standing {
            rows.add(standing, start.why.as_deref(), Subject::Start);
        }
        let development = &self.development_access;
        if development.available != Answer::Yes {
            let standing = development.available.into();
            rows.add(
                standing,
                development.why.as_deref(),
                Subject::DevelopmentAccess,
            );
        }

        for tool in self.tools.iter().flatten() {
            let standing = match tool.runs {
                Answer::No if tool.called().is_some() => Standing::Missing {
                    with_development_access: tool.with_development_access,
                },
                runs => named(tool.called(), runs),
            };
            rows.add(standing, tool.why.as_deref(), Subject::Tool(tool));
        }
        if self.tools.is_none() {
            rows.add(Standing::Unknown, None, Subject::Tools);
        }

        let browser = &self.clean_browser;
        let subject = Subject::CleanBrowser(browser);
        rows.add(browser.opens.into(), browser.why.as_deref(), subject);

        for folder in self.folders.iter().flatten() {
            let standing = named(folder.path.as_deref(), folder.given);
            rows.add(standing, folder.why.as_deref(), Subject::Folder(folder));
        }
        if self.folders.is_none() {
            rows.add(Standing::Unknown, None, Subject::Folders);
        }
        for repository in self.repositories.iter().flatten() {
            let standing = named(repository.repo.as_deref(), repository.given);
            rows.add(
                standing,
                repository.why.as_deref(),
                Subject::Repository(repository),
            );
        }
        if self.repositories.is_none() {
            rows.add(Standing::Unknown, None, Subject::Repositories);
        }

        let network = &self.network;
        let local = match network.localhost {
            LocalServers::Machine | LocalServers::Private => Answer::Yes,
            LocalServers::None => Answer::No,
            LocalServers::Unknown => Answer::Unknown,
        };
        for (answer, subject) in [
            (network.internet, Subject::Internet),
            (local, Subject::LocalServers(network.localhost)),
        ] {
            // Its one reason says nothing of the one that works.
            let why = network.why.as_deref().filter(|_| answer != Answer::Yes);
            rows.add(answer.into(), why, subject);
        }

        for turn_on in self.turn_on.iter().flatten() {
            if turn_on.what.as_deref() != Some(DEVELOPMENT_ACCESS) {
                rows.add(Answer::No.into(), None, Subject::TurnOn(turn_on));
            }
        }
        rows.sorted()
    }
}

impl From<Answer> for Standing {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Yes => Self::Has,
            Answer::No => Self::Missing {
                with_development_access: None,
            },
            Answer::Unknown => Self::Unknown,
        }
    }
}

/// How an entry stands: of one without a name, nothing is known.
fn named(name: Option<&str>, answer: Answer) -> Standing {
    match name {
        Some(_) => answer.into(),
        None => Standing::Unknown,
    }
}

#[derive(Default)]
struct Rows<'a>(Vec<Row<'a>>);

impl<'a> Rows<'a> {
    /// Add `subject` to the row it shares, or in one of its own.
    fn add(&mut self, standing: Standing, why: Option<&'a str>, subject: Subject<'a>) {
        let shared = self.0.iter_mut().find(|row| {
            row.standing == standing
                && row.why == why
                && matches!(
                    (standing, row.subjects[0], subject),
                    // Whatever is not known: a machine that is away is one row.
                    (Standing::Unknown, ..)
                        | (_, Subject::Tool(_), Subject::Tool(_))
                        | (Standing::Has, Subject::Internet, Subject::LocalServers(_))
                )
        });
        match shared {
            Some(row) => row.subjects.push(subject),
            None => self.0.push(Row {
                standing,
                subjects: vec![subject],
                why,
            }),
        }
    }

    /// The rows by standing, each in the order it was added in.
    fn sorted(mut self) -> Vec<Row<'a>> {
        self.0.sort_by_key(|row| match row.standing {
            Standing::Stops => 0,
            Standing::Missing { .. } => 1,
            Standing::Unknown => 2,
            Standing::Has => 3,
        });
        self.0
    }
}
