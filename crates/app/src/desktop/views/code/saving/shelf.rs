//! "Not saved": a list of all that is unsaved, and of the texts that are kept for 30
//! days, in the place of the repositories. So no text is on the disk that nothing leads
//! to: of a file that was deleted, of a worktree that is gone, or one that was given up.
//!
//! What is unsaved is known by `holders`. What is kept is looked for in the background
//! each time something was kept or deleted, and nothing is read to draw a row.

use std::{io, path::Path};

use agent_interface_code_text::{text::Text, unsaved::Unsaved};
use chrono::{DateTime, Local};
use futures::channel::oneshot;
use gpui::{
    AnyElement, App, ClipboardItem, Context, SharedString, Stateful, Task, Window, div, prelude::*,
    px, relative,
};

use super::{
    holders::{self, Holder},
    left, now,
    store::{Kept, Store, Unreadable, Whose, Why},
};
use crate::desktop::{
    components::{self as ui, Scrolls},
    design::{colors, tokens},
    views::{
        code::{
            Code, LoadingState, Repositories,
            file::{File, Target},
            folder_fallback,
        },
        listing, selection,
    },
};

/// What the choice is called.
pub(in super::super) const NAME: &str = "Not saved";

/// By how much sooner what is said of a text gives way in a slim row than the name of its
/// file, by which one looks for it, and the worktree than that.
const SOONER: f32 = 1000.0;

/// What one pane shows of it.
#[derive(Default)]
pub(in super::super) struct NotSaved {
    is_chosen: bool,
    /// The row that goes if the person says so once more.
    asked: Option<Row>,
    /// What could not be done with a row, and why.
    failed: Option<(Row, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Unsaved(Target),
    Kept(Kept),
}

impl Row {
    fn target(&self) -> &Target {
        match self {
            Self::Unsaved(target) => target,
            Self::Kept(kept) => &kept.target,
        }
    }

    /// No other row has it.
    fn id(&self) -> SharedString {
        let Target { worktree, path } = self.target();
        match self {
            Self::Unsaved(_) => format!("code-unsaved-{}\0{path}", worktree.display()).into(),
            Self::Kept(kept) => format!("code-kept-{}", kept.file.display()).into(),
        }
    }

    fn file_name(&self) -> String {
        folder_fallback(Path::new(&self.target().path))
    }
}

/// What is unsaved by its place, and then what is kept, the newest first.
fn rows(cx: &App) -> Vec<Row> {
    let mut unsaved = holders::unsaved(cx);
    unsaved.sort_by(|one, other| (&one.worktree, &one.path).cmp(&(&other.worktree, &other.path)));
    let kept = holders::kept(cx).iter().cloned();
    let unsaved = unsaved.into_iter().map(Row::Unsaved);
    unsaved.chain(kept.map(Row::Kept)).collect()
}

fn is_empty(cx: &App) -> bool {
    holders::kept(cx).is_empty() && holders::unsaved(cx).is_empty()
}

/// The last day on which a text is kept.
pub(super) fn last_day(kept: &Kept) -> Option<String> {
    let until = DateTime::from_timestamp_millis(i64::try_from(kept.until()).ok()?)?;
    Some(until.with_timezone(&Local).format("%-d %B").to_string())
}

/// Look for the texts that are kept, in the background, and have each pane draw them.
pub(super) fn look(cx: &mut App) {
    let Ok(store) = holders::store(cx) else {
        return;
    };
    let number = holders::look_begins(cx);
    let kept = cx
        .background_executor()
        .spawn(async move { store.kept(None) });
    cx.spawn(async move |cx| match kept.await {
        Ok((kept, _)) => cx.update(|cx| holders::look_ended(number, kept, cx)),
        Err(error) => {
            tracing::warn!(event = "code_kept_not_listed", error_kind = ?error.kind(), "The kept texts were not looked for");
        }
    })
    .detach();
}

/// Keep a text of the person that is to go. It is in the list also if whoever asked
/// for this has gone by then.
pub(super) fn keep(
    target: Target,
    text: Text,
    cx: &mut App,
) -> io::Result<oneshot::Receiver<io::Result<Kept>>> {
    let store = holders::store(cx)?;
    let keeping = cx
        .background_executor()
        .spawn(async move { store.keep(&target, Whose::Mine, now(), whole(&text).as_bytes()) });
    let (tell, told) = oneshot::channel();
    cx.spawn(async move |cx| {
        let kept = keeping.await;
        cx.update(look);
        // Nobody has to wait for it.
        let _ = tell.send(kept);
    })
    .detach();
    Ok(told)
}

/// Delete a text that was kept. It goes after 30 days in any case.
pub(super) fn forget(kept: Kept, cx: &mut App) -> Task<io::Result<()>> {
    let store = match holders::store(cx) {
        Ok(store) => store,
        Err(error) => return Task::ready(Err(error)),
    };
    let forgotten = cx
        .background_executor()
        .spawn(async move { store.forget(&kept) });
    cx.spawn(async move |cx| {
        let result = forgotten.await;
        if let Err(error) = &result {
            tracing::warn!(event = "code_kept_not_deleted", error_kind = ?error.kind(), "A kept text was not deleted");
        }
        cx.update(look);
        result
    })
}

/// Delete what is unsaved in this file, whoever has it.
pub(super) fn delete_unsaved(target: &Target, cx: &mut App) -> Task<io::Result<()>> {
    let store = match holders::store(cx) {
        Ok(store) => store,
        Err(error) => return Task::ready(Err(error)),
    };
    // A view that has it is over with this, and stores it no more. Nor is it stored
    // from here.
    drop(left::end_view(target, cx));
    // From here on nobody reads the draft before it is gone.
    let told = store.delete(target.clone());
    holders::pass_to(target, Some(Holder::Stored), cx);
    let changes = holders::changes(target, cx);
    let target = target.clone();
    cx.spawn(async move |cx| {
        let ended = io::Error::other("the store has ended");
        let result = told.await.map_or(Err(ended), |outcome| outcome.result);
        cx.update(|cx| {
            let is_same = changes == holders::changes(&target, cx);
            match &result {
                // Else somebody has begun to type in the file meanwhile.
                Ok(()) if is_same => holders::free(&target, cx),
                Ok(()) => {}
                Err(error) => {
                    tracing::warn!(event = "code_draft_not_deleted", error_kind = ?error.kind(), "Unsaved code was not deleted");
                    // A pane that asked meanwhile can have found nothing.
                    if is_same {
                        holders::pass_to(&target, Some(Holder::Stored), cx);
                    }
                }
            }
        });
        result
    })
}

fn whole(text: &Text) -> String {
    text.slice(0..text.end()).into_owned()
}

/// Why a stored text cannot be given.
fn why_not(unreadable: &Unreadable) -> String {
    match &unreadable.why {
        Why::Newer => "a newer version of the app has written it".to_owned(),
        Why::Broken | Why::Other => "its file is broken".to_owned(),
        Why::Failed(error) => error.to_string(),
    }
}

/// What the store has for a row, or why it cannot be given. `None` for bytes that are no
/// text.
fn stored_text(store: &Store, row: &Row) -> Result<Option<String>, String> {
    match row {
        Row::Unsaved(target) => {
            let draft = store.read(target).map_err(|error| why_not(&error))?;
            let draft = draft.map(Unsaved::from);
            let draft = draft.ok_or_else(|| "it is no longer there".to_owned())?;
            Ok(Some(whole(draft.text())))
        }
        Row::Kept(kept) => {
            let bytes = store.text(kept).map_err(|error| why_not(&error))?;
            Ok(kept.text_of(&bytes).map(str::to_owned))
        }
    }
}

/// The repository of a worktree that can be opened.
fn common_of<'a>(repos: &'a Repositories, top: &Path) -> Option<&'a Path> {
    let mut commons = (0..repos.entries().len()).filter_map(|entry| repos.repo_common(entry));
    commons.find(|common| repos.has_worktree(common, top))
}

impl Code {
    /// Whether these rows stand in the place of the repositories.
    pub(in super::super) fn shows_not_saved(&self, cx: &App) -> bool {
        self.not_saved.is_chosen && !is_empty(cx)
    }

    /// Once the last row has gone there is no such choice, and the repositories are
    /// back, also if another row comes later. So is the question about a row.
    pub(in super::super) fn look_at_not_saved(&mut self, cx: &App) {
        if self.not_saved.is_chosen && is_empty(cx) {
            self.not_saved = NotSaved::default();
        }
        self.not_saved.asked.take_if(|row| !rows(cx).contains(row));
    }

    /// Whether a question stands over the list.
    pub(in crate::desktop::views) fn is_asking(&self) -> bool {
        self.not_saved.asked.is_some()
    }

    /// Put the question away that stands over the list. Returns `false` if there is
    /// none.
    pub(in super::super) fn close_question(&mut self) -> bool {
        self.not_saved.asked.take().is_some()
    }

    /// The choice in the left column, if there is anything to be shown.
    pub(in super::super) fn not_saved_choice(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if is_empty(cx) {
            return None;
        }
        let is_chosen = self.not_saved.is_chosen;
        let choice = listing::choice("code-not-saved", Some("file-text"), NAME, is_chosen)
            .debug_selector(|| "code-not-saved".into())
            .on_click(cx.listener(|code, _, _, cx| {
                // All repositories are what is left when the last row goes.
                code.pick(listing::Pick::Shelf(listing::Shelf::All), cx);
                code.not_saved.is_chosen = true;
            }));
        Some(choice.into_any_element())
    }

    /// The rows, on the page that else has the repositories.
    pub(in super::super) fn not_saved_page(
        &self,
        mut page: Scrolls,
        cx: &Context<Self>,
    ) -> Scrolls {
        let is_unsaved = |row: &Row| matches!(row, Row::Unsaved(_));
        let (unsaved, kept): (Vec<_>, Vec<_>) = rows(cx).into_iter().partition(is_unsaved);
        for (head, rows) in [("Unsaved changes", unsaved), ("Kept for 30 days", kept)] {
            if rows.is_empty() {
                continue;
            }
            let rows = rows.iter().enumerate();
            let rows = rows.map(|(n, row)| self.not_saved_row(row, n == 0, cx));
            page = page
                .child(listing::head(head))
                .child(listing::rows(rows.collect()));
        }
        page
    }

    fn not_saved_row(&self, row: &Row, is_first: bool, cx: &Context<Self>) -> AnyElement {
        let (t, c) = (tokens(), colors());
        let Target { worktree, path } = row.target();
        let words = |words: &str| selection::row_text(self, words, cx);
        let cut = || div().min_w_0().overflow_hidden().text_ellipsis();
        let failed = self.not_saved.failed.as_ref();
        let failed = failed.filter(|(of, _)| of == row);
        // Where it is, or what could not be done with it.
        let place = match failed {
            // As wide as its words: only what is left over would often be nothing.
            Some((_, why)) => cut()
                .flex_grow(1.)
                .flex_shrink(SOONER)
                .text_color(c.attention_text)
                .child(words(why)),
            None => {
                let folder = Path::new(path).parent().unwrap_or(Path::new(""));
                let folder = folder.to_string_lossy();
                cut().flex_1().text_color(c.muted).child(words(&folder))
            }
        };
        let since = match row {
            // Why something failed has the room of this.
            Row::Kept(kept) if failed.is_none() => {
                let whose = match kept.whose {
                    Whose::Mine => "Your text",
                    Whose::Theirs => "Another program's text",
                    Whose::StartOfTheirs => "The start of another program's text",
                };
                let until = last_day(kept).map(|day| format!(", kept until {day}"));
                Some(format!("{whose}{}", until.unwrap_or_default()))
            }
            _ => None,
        };
        // Bytes that are no text cannot be copied, so the row says where they are.
        let bytes = match row {
            Row::Kept(kept) if !kept.is_text => Some(kept.file.to_string_lossy().into_owned()),
            _ => None,
        };
        let tip = worktree.join(path).to_string_lossy().into_owned();
        let tip = SharedString::from(match &bytes {
            Some(file) => format!("{tip}\n{file}"),
            None => tip,
        });
        let line = listing::row(row.id(), false, is_first)
            .tooltip(move |_, cx| {
                let tip = ui::Tip::new(tip.clone()).max_width(tokens().size.list_tip);
                cx.new(|_| tip).into()
            })
            .child(
                cut()
                    .max_w(relative(0.5))
                    .text_color(c.text)
                    .child(words(&row.file_name())),
            )
            .child(place)
            .children(since.map(|since| {
                let since = words(&since);
                cut().flex_shrink(SOONER).text_color(c.muted).child(since)
            }))
            .child(
                cut()
                    .flex_shrink(SOONER * SOONER)
                    .max_w(px(t.size.list_who))
                    .text_color(c.text_2)
                    .child(words(&folder_fallback(worktree))),
            );

        let repos = self.repos.read(cx);
        let is_open_to_code = common_of(repos, worktree).is_some();
        let is_looking = matches!(
            repos.loading_state(),
            LoadingState::Empty | LoadingState::Reading
        );
        if matches!(row, Row::Unsaved(_)) && is_open_to_code {
            let target = row.target().clone();
            return line
                .debug_selector(|| "code-not-saved-row".into())
                .on_click(cx.listener(move |code, event, window, cx| {
                    if !code.text_selection.borrow().dragged(event) {
                        code.open_not_saved(&target, window, cx);
                    }
                }))
                .into_any_element();
        }
        let line = line.cursor_default();
        if matches!(row, Row::Unsaved(_)) && is_looking {
            // Nobody knows yet whether it can be opened.
            return line.into_any_element();
        }
        let copy = match &bytes {
            Some(file) => cut()
                .flex_shrink(SOONER)
                .max_w(relative(0.4))
                .text_color(c.muted)
                .child(words(file))
                .into_any_element(),
            None => self
                .not_saved_button("code-not-saved-copy", "Copy text", row, cx, Self::copy)
                .into_any_element(),
        };
        let delete = self.not_saved_button("code-not-saved-delete", "Delete", row, cx, Self::ask);
        line.child(copy).child(delete).into_any_element()
    }

    fn not_saved_button(
        &self,
        name: &'static str,
        label: &'static str,
        row: &Row,
        cx: &Context<Self>,
        act: fn(&mut Self, Row, &mut Context<Self>),
    ) -> Stateful<gpui::Div> {
        let row = row.clone();
        ui::link(div().id(name))
            .debug_selector(move || name.into())
            .child(label)
            .on_click(cx.listener(move |code, _, _, cx| {
                cx.stop_propagation();
                act(code, row.clone(), cx);
            }))
    }

    /// The question before something is deleted.
    pub(in super::super) fn not_saved_question(&self, cx: &Context<Self>) -> Option<Scrolls> {
        let row = self.not_saved.asked.as_ref()?;
        let cancel = ui::button("code-not-saved-cancel", "Cancel", ui::Button::Secondary);
        let cancel = cancel.on_click(cx.listener(|code, _, _, cx| {
            code.close_question();
            cx.notify();
        }));
        let confirm = ui::button("code-not-saved-confirm", "Delete", ui::Button::Danger)
            .debug_selector(|| "code-not-saved-confirm".into())
            .on_click(cx.listener(|code, _, _, cx| {
                if let Some(row) = code.not_saved.asked.take() {
                    code.delete(row, cx);
                }
            }));
        Some(listing::question(
            format!("Delete this text of “{}”?", row.file_name()),
            "It is not saved anywhere else, and nothing brings it back.",
            cancel,
            confirm,
        ))
    }

    /// Open a file that is unsaved, also one that is in no list of the files column,
    /// where somebody has typed last.
    fn open_not_saved(&mut self, target: &Target, window: &mut Window, cx: &mut Context<Self>) {
        let common = common_of(self.repos.read(cx), &target.worktree);
        let Some(common) = common.map(Path::to_path_buf) else {
            return;
        };
        self.open_worktree(common, target.worktree.clone(), cx);
        self.select_file(target.path.clone(), cx);
        // And not at the line where this pane has read before.
        self.file.update(cx, File::go_to_cursor);
        self.focus_file(window, cx);
    }

    /// Ask before this text goes.
    fn ask(&mut self, row: Row, cx: &mut Context<Self>) {
        (self.not_saved.asked, self.not_saved.failed) = (Some(row), None);
        cx.notify();
    }

    fn copy(&mut self, row: Row, cx: &mut Context<Self>) {
        self.not_saved.failed = None;
        cx.notify();
        if let Row::Unsaved(target) = &row
            && let Some(text) = left::text(target, cx)
        {
            return cx.write_to_clipboard(ClipboardItem::new_string(whole(&text)));
        }
        let store = match holders::store(cx) {
            Ok(store) => store,
            Err(error) => return self.could_not(row, "read", &error.to_string(), cx),
        };
        let of = row.clone();
        let read = cx.background_executor();
        let read = read.spawn(async move { stored_text(&store, &of) });
        cx.spawn(async move |code, cx| {
            let read = read.await;
            let _ = code.update(cx, |code, cx| match (read, &row) {
                (Ok(Some(text)), _) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
                (Ok(None), Row::Kept(kept)) => holders::is_no_text(kept, cx),
                (Ok(None), Row::Unsaved(_)) => {}
                (Err(why), _) => code.could_not(row.clone(), "read", &why, cx),
            });
        })
        .detach();
    }

    fn delete(&mut self, row: Row, cx: &mut Context<Self>) {
        cx.notify();
        let deleted = match &row {
            Row::Unsaved(target) => delete_unsaved(target, cx),
            Row::Kept(kept) => forget(kept.clone(), cx),
        };
        cx.spawn(async move |code, cx| {
            if let Err(error) = deleted.await {
                let _ = code.update(cx, |code, cx| {
                    code.could_not(row, "deleted", &error.to_string(), cx);
                });
            }
        })
        .detach();
    }

    fn could_not(&mut self, row: Row, be: &str, why: &str, cx: &mut Context<Self>) {
        self.not_saved.failed = Some((row, format!("It could not be {be}: {why}.")));
        cx.notify();
    }
}

// `debug_bounds` is recorded only with debug assertions.
#[cfg(all(test, debug_assertions))]
mod tests;
