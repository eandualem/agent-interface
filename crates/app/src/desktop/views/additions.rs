//! Add a person's own skill folder or HTML document to the pane's profile.

use std::{
    io::Read,
    path::Path,
    sync::Mutex,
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
}

/// Recent document publications that Core took or did not answer, for the
/// whole app, so they outlast the pane they were added from.
static RECENT_DOCUMENTS: Mutex<Vec<Publication>> = Mutex::new(Vec::new());

/// A recent document publication. Adding the same title and HTML to the same
/// profile again, such as after a lost reply, resends it under the same
/// request ID, so Core answers with the first result instead of
/// publishing it twice.
pub(super) struct Publication {
    content: String,
    request_id: String,
    /// Wall-clock time, as Core measures an ID's age; a monotonic clock
    /// stops while the computer sleeps.
    at: SystemTime,
}

/// Core keeps a request ID's first result for seven days; a day less
/// leaves room for clock differences.
const REUSE: Duration = Duration::from_secs(6 * 24 * 60 * 60);

/// How many recent publications keep their request IDs.
const RECENT: usize = 32;

/// The documents being added now, by content. A publication's request ID is
/// kept only once its reply is in, so a second pane adding the same document
/// meanwhile would publish it under another ID: it is refused instead.
static ADDING: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A document being added; it is no longer once this is dropped.
struct Adding(String);

impl Adding {
    fn start(content: &str) -> Option<Self> {
        let mut adding = ADDING.lock().unwrap_or_else(|e| e.into_inner());
        if adding.iter().any(|other| other == content) {
            return None;
        }
        adding.push(content.to_owned());
        Some(Self(content.to_owned()))
    }
}

impl Drop for Adding {
    fn drop(&mut self) {
        ADDING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|other| other != &self.0);
    }
}

/// Shown only on a profile connection, whose provider accepts these additions.
pub(super) fn button(
    pane: &ViewPane,
    kind: Kind,
    cx: &mut Context<ViewPane>,
) -> Option<Stateful<Div>> {
    pane.connection.as_ref()?;
    let button = match kind {
        Kind::Skill => ui::icon_label_button("add-skill", "plus", "Add skill", ui::Button::Quiet),
        Kind::Document => ui::segment("add-document", "Add document…", false),
    };
    Some(button.on_click(cx.listener(move |pane, _, _, cx| choose(pane, kind, cx))))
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
            .pt(px(t.space.s8))
            .text_color(color)
            .child(text.to_owned()),
    )
}

pub(super) fn choose(pane: &mut ViewPane, kind: Kind, cx: &mut Context<ViewPane>) {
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
    let work = cx.background_executor().spawn(async move {
        match kind {
            Kind::Skill => add_skill(&connection, &path),
            Kind::Document => add_document(&connection, &path),
        }
    });
    cx.spawn(async move |this, cx| {
        let outcome = work.await;
        let _ = this.update(cx, |pane, cx| {
            pane.additions.running = false;
            pane.additions.outcome = Some(outcome);
            // The new document is on the first page of all authors.
            if kind == Kind::Document
                && matches!(pane.reports.query, ReportQuery::Documents(..))
                && pane.additions.outcome.as_ref().is_some_and(Result::is_ok)
            {
                super::document_list::show_added(pane, cx);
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

fn add_document(connection: &Connection, path: &Path) -> Result<String, String> {
    let title = title(path)?;
    let html = html(path)?;
    let identity = connection.identity();
    let content = format!(
        "{:x}",
        Sha256::new()
            .chain_update(&identity.profile_id)
            .chain_update([0])
            .chain_update(&identity.installation_id)
            .chain_update([0])
            .chain_update(&title)
            .chain_update([0])
            .chain_update(&html)
            .finalize()
    );
    let Some(_adding) = Adding::start(&content) else {
        return Err("This document is already being added.".to_owned());
    };
    let recent = || RECENT_DOCUMENTS.lock().unwrap_or_else(|e| e.into_inner());
    let (publication, retried) = publication(&mut recent(), content, SystemTime::now());
    let result = connection.add_document(&title, &html, &publication.request_id);
    if keeps_id(&result, retried) {
        let mut recent = recent();
        if recent.len() == RECENT {
            recent.remove(0);
        }
        recent.push(publication);
    }
    result
        .map_err(|error| match error {
            AddError::Connection(error) if retried => error
                .home_repeated()
                .map_or_else(|| refusal(error.into()), str::to_owned),
            error => refusal(error),
        })
        .map(|_| format!("Added {title}."))
}

/// Whether the next addition of the same content reuses this request ID. A
/// first attempt that was refused took nothing under it. A retry keeps it,
/// since an earlier attempt may have been taken, unless the ID conflicts: then
/// it belongs to another request and only a new one can send this.
fn keeps_id(result: &Result<u64, AddError>, retried: bool) -> bool {
    match result {
        Ok(_) | Err(AddError::Connection(Error::Unavailable | Error::Invalid)) => true,
        Err(AddError::Connection(Error::Refused(409))) => false,
        Err(_) => retried,
    }
}

/// Take the recent publication of the same content while Core still holds
/// its first result, and say so; anything else is a new publication.
fn publication(
    recent: &mut Vec<Publication>,
    content: String,
    now: SystemTime,
) -> (Publication, bool) {
    recent.retain(|previous| now.duration_since(previous.at).is_ok_and(|age| age < REUSE));
    match recent
        .iter()
        .position(|previous| previous.content == content)
    {
        Some(index) => (recent.remove(index), true),
        None => (
            Publication {
                content,
                request_id: uuid::Uuid::now_v7().simple().to_string(),
                at: now,
            },
            false,
        ),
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
        AddError::NeedsPro(feature) => feature.needs_pro().to_owned(),
        AddError::Connection(Error::Refused(_)) => "The profile refused this addition.".to_owned(),
        AddError::Connection(error) => error
            .home_refusal()
            .unwrap_or("The workspace profile connection is unavailable.")
            .to_owned(),
    }
}

#[cfg(test)]
mod tests;
