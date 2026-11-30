//! Add a person's own skill folder or HTML document to the pane's profile.

use std::{
    io::Read,
    path::Path,
    time::{Duration, SystemTime},
};

use agent_interface_roster::{
    profiles::{AddError, Connection, Error},
    views::{DOCUMENT_HTML_LIMIT, ReportQuery},
};
use gpui::{Context, Div, PathPromptOptions, Stateful, div, prelude::*, px};
use sha2::{Digest, Sha256};

use super::ViewPane;
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// The provider refuses a title longer than this.
const TITLE_LIMIT: usize = 240;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Skill,
    Document,
}

#[derive(Default)]
pub(super) struct State {
    kind: Option<Kind>,
    running: bool,
    outcome: Option<Result<String, String>>,
    documents: Vec<Publication>,
}

/// A recent document publication that Backbone took or did not answer.
/// Adding the same title and HTML again, such as after a lost reply, resends
/// it under the same request ID, so Backbone answers with the first result
/// instead of publishing it twice.
pub(super) struct Publication {
    content: String,
    request_id: String,
    /// Wall-clock time, as Backbone measures an ID's age; a monotonic clock
    /// stops while the computer sleeps.
    at: SystemTime,
}

/// Backbone keeps a request ID's first result for seven days; a day less
/// leaves room for clock differences.
const REUSE: Duration = Duration::from_secs(6 * 24 * 60 * 60);

/// How many recent publications keep their request IDs.
const RECENT: usize = 32;

/// Shown only on a profile connection, whose provider accepts these additions.
pub(super) fn button(
    pane: &ViewPane,
    kind: Kind,
    cx: &mut Context<ViewPane>,
) -> Option<Stateful<Div>> {
    pane.connection.as_ref()?;
    let (id, label) = match kind {
        Kind::Skill => ("add-skill", "Add skill…"),
        Kind::Document => ("add-document", "Add document…"),
    };
    Some(
        ui::segment(id, label, false)
            .on_click(cx.listener(move |pane, _, _, cx| choose(pane, kind, cx))),
    )
}

/// What became of the last addition of this kind.
pub(super) fn note(pane: &ViewPane, kind: Kind) -> Option<Div> {
    if pane.additions.kind != Some(kind) {
        return None;
    }
    let (t, c) = (tokens(), colors());
    let (text, color) = match &pane.additions.outcome {
        None if pane.additions.running => ("Adding…", c.muted),
        None => return None,
        Some(Ok(text)) => (text.as_str(), c.muted),
        Some(Err(text)) => (text.as_str(), c.attention_text),
    };
    Some(
        div()
            .flex_shrink_0()
            .px(px(t.space.s20))
            .pt(px(t.space.s8))
            .text_color(color)
            .child(text.to_owned()),
    )
}

fn choose(pane: &mut ViewPane, kind: Kind, cx: &mut Context<ViewPane>) {
    if pane.additions.running {
        return;
    }
    let selection = cx.prompt_for_paths(PathPromptOptions {
        files: kind == Kind::Document,
        directories: kind == Kind::Skill,
        multiple: false,
        prompt: Some("Add".into()),
    });
    cx.spawn(async move |this, cx| {
        if let Ok(Ok(Some(paths))) = selection.await
            && let Some(path) = paths.into_iter().next()
        {
            let _ = this.update(cx, |pane, cx| add(pane, kind, path, cx));
        }
    })
    .detach();
}

fn add(pane: &mut ViewPane, kind: Kind, path: std::path::PathBuf, cx: &mut Context<ViewPane>) {
    let Some(connection) = pane.connection.clone() else {
        return;
    };
    if pane.additions.running {
        return;
    }
    pane.additions.kind = Some(kind);
    pane.additions.running = true;
    pane.additions.outcome = None;
    let mut documents = std::mem::take(&mut pane.additions.documents);
    let work = cx.background_executor().spawn(async move {
        let outcome = match kind {
            Kind::Skill => add_skill(&connection, &path),
            Kind::Document => add_document(&connection, &path, &mut documents),
        };
        (outcome, documents)
    });
    cx.spawn(async move |this, cx| {
        let (outcome, documents) = work.await;
        let _ = this.update(cx, |pane, cx| {
            pane.additions.running = false;
            pane.additions.outcome = Some(outcome);
            pane.additions.documents = documents;
            // The new document is on the first page of all authors.
            if kind == Kind::Document && matches!(pane.reports.query, ReportQuery::Documents(..)) {
                pane.reports.query = ReportQuery::Documents(None, None);
                pane.reports.agent = None;
                pane.reports.previous.clear();
            }
            pane.refetch(false, cx);
        });
    })
    .detach();
    // Reached after the file dialog, which the window may be hidden behind.
    if pane.visible.get() {
        cx.notify();
    }
}

fn add_skill(connection: &Connection, path: &Path) -> Result<String, String> {
    let added = connection.add_skill(path).map_err(refusal)?;
    let mut text = format!("Added {} for every agent in this profile.", added.name);
    for warning in added.warnings {
        text.push(' ');
        text.push_str(&warning);
    }
    Ok(text)
}

fn add_document(
    connection: &Connection,
    path: &Path,
    recent: &mut Vec<Publication>,
) -> Result<String, String> {
    let title = title(path)?;
    let html = html(path)?;
    let content = format!(
        "{:x}",
        Sha256::new()
            .chain_update(&title)
            .chain_update([0])
            .chain_update(&html)
            .finalize()
    );
    let publication = publication(recent, content, SystemTime::now());
    let result = connection.add_document(&title, &html, &publication.request_id);
    // A refusal, a conflict included, took nothing under this ID, so the
    // next addition is a new request. A server error says nothing either way.
    if matches!(
        result,
        Ok(_)
            | Err(AddError::Connection(
                Error::Unavailable | Error::Invalid | Error::Refused(500..)
            ))
    ) {
        if recent.len() == RECENT {
            recent.remove(0);
        }
        recent.push(publication);
    }
    result.map_err(refusal).map(|_| format!("Added {title}."))
}

/// Take the recent publication of the same content while Backbone still holds
/// its first result; anything else is a new publication.
fn publication(recent: &mut Vec<Publication>, content: String, now: SystemTime) -> Publication {
    recent.retain(|previous| now.duration_since(previous.at).is_ok_and(|age| age < REUSE));
    match recent
        .iter()
        .position(|previous| previous.content == content)
    {
        Some(index) => recent.remove(index),
        None => Publication {
            content,
            request_id: uuid::Uuid::now_v7().simple().to_string(),
            at: now,
        },
    }
}

/// The file's name is the title; there is no form to ask for another.
fn title(path: &Path) -> Result<String, String> {
    let html = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("html") || extension.eq_ignore_ascii_case("htm")
        });
    let stem = path.file_stem().and_then(|stem| stem.to_str());
    match stem {
        Some(stem) if html => Ok(stem.chars().take(TITLE_LIMIT).collect()),
        _ => Err("Choose an HTML file.".to_owned()),
    }
}

fn html(path: &Path) -> Result<String, String> {
    let unreadable = |_| "This file could not be read.".to_owned();
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(unreadable)?
        .take(DOCUMENT_HTML_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(unreadable)?;
    if bytes.len() > DOCUMENT_HTML_LIMIT {
        return Err(format!(
            "This file is over the {} MB document limit.",
            DOCUMENT_HTML_LIMIT / (1024 * 1024)
        ));
    }
    String::from_utf8(bytes).map_err(|_| "This file is not UTF-8 text.".to_owned())
}

fn refusal(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        AddError::Connection(Error::Refused(_)) => "The profile refused this addition.".to_owned(),
        AddError::Connection(_) => "The workspace profile connection is unavailable.".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_needs_an_html_file_within_the_limit() {
        assert_eq!(title(Path::new("/a/Overview.HTML")).unwrap(), "Overview");
        assert!(title(Path::new("/a/notes.txt")).is_err());
        assert!(title(Path::new("/a/no-extension")).is_err());
        let long = format!("/a/{}.html", "x".repeat(TITLE_LIMIT + 5));
        assert_eq!(title(Path::new(&long)).unwrap().len(), TITLE_LIMIT);

        let directory = tempfile::tempdir().unwrap();
        let file = directory.path().join("a.html");
        std::fs::write(&file, "<h1>é</h1>").unwrap();
        assert_eq!(html(&file).unwrap(), "<h1>é</h1>");
        std::fs::write(&file, [0xff]).unwrap();
        assert!(html(&file).unwrap_err().contains("UTF-8"));
        std::fs::write(&file, vec![b'a'; DOCUMENT_HTML_LIMIT + 1]).unwrap();
        assert!(html(&file).unwrap_err().contains("limit"));
    }

    #[test]
    fn adding_the_same_document_again_reuses_its_request_id() {
        let now = SystemTime::now();
        let mut recent = Vec::new();
        let a = publication(&mut recent, "a".into(), now);
        let id = uuid::Uuid::parse_str(&a.request_id).unwrap();
        assert_eq!(
            (id.get_version_num(), id.simple().to_string()),
            (7, a.request_id.clone())
        );
        let first = a.request_id.clone();
        recent.push(a);
        // Another document in between does not displace it.
        let b = publication(&mut recent, "b".into(), now);
        assert_ne!(b.request_id, first);
        recent.push(b);
        assert_eq!(publication(&mut recent, "a".into(), now).request_id, first);
        let a = publication(&mut recent, "a".into(), now);
        let first = a.request_id.clone();
        recent.push(a);
        assert_ne!(
            publication(&mut recent, "a".into(), now + REUSE).request_id,
            first
        );
    }
}
