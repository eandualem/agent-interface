//! Terminal file input. The live terminal identifies the destination. The
//! background worker never chooses another pane or follows a new connection.

use super::{Input, NOT_PASTED, PaneId, TerminalView, backend::Backend, clipboard, unsent_in};
use agent_interface_roster::profiles::{
    AddError, Connection, Error,
    files::{Bytes, LIMIT, NotDropped},
};
use gpui::{App, ClipboardEntry, ClipboardItem, Context, ExternalPaths};
use std::{
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Duration,
};

pub(super) type Destination = Box<dyn Fn(&App) -> Route>;

pub(crate) enum Route {
    Local,
    Unavailable,
    Upload {
        connection: Arc<Connection>,
        agent: String,
        registration: String,
        mode: Option<agent_interface_roster::profiles::access::Mode>,
        machine: Option<String>,
    },
}

impl Route {
    fn same_upload(&self, other: &Self) -> bool {
        matches!((self, other), (
            Self::Upload {connection: a, agent, registration, machine, mode},
            Self::Upload {connection: b, agent: name, registration: id, machine: host, mode: current}
        ) if a.connection_key() == b.connection_key() && agent == name && registration == id && machine == host && mode == current)
    }
}

enum Source {
    Path(PathBuf),
    Image(gpui::Image),
}

const LARGE: &str = "The file exceeds 32 MiB.";

impl Source {
    fn name(&self) -> String {
        match self {
            Self::Path(path) => path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("Unnamed file")
                .to_owned(),
            Self::Image(image) => format!("Clipboard.{}", image.format.extension()),
        }
    }

    fn read(self) -> Result<Vec<u8>, String> {
        let bytes = match self {
            Self::Image(image) => image.bytes,
            Self::Path(path) => {
                if path.file_name().and_then(|s| s.to_str()).is_none() {
                    return Err("The file name is not valid UTF-8.".into());
                }
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
                    .open(path)
                    .map_err(|e| e.to_string())?;
                let meta = file.metadata().map_err(|e| e.to_string())?;
                if !meta.is_file() {
                    return Err("Choose a regular file.".into());
                }
                if meta.len() > LIMIT as u64 {
                    return Err(LARGE.into());
                }
                let mut bytes = Vec::with_capacity(meta.len() as usize);
                file.take(LIMIT as u64 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                bytes
            }
        };
        if bytes.len() > LIMIT {
            return Err(LARGE.into());
        }
        Ok(bytes)
    }
}

fn media_type(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("txt") => "text/plain",
        Some("md") => "text/markdown",
        Some("csv") => "text/csv",
        Some("wav") => "audio/wav",
        Some(ext) => image::ImageFormat::from_extension(ext)
            .map_or("application/octet-stream", |format| format.to_mime_type()),
        _ => "application/octet-stream",
    }
}

fn refusal(error: AddError) -> String {
    match error {
        AddError::Refused(reason) => reason,
        AddError::Connection(Error::Refused(status)) => {
            format!("Agent Interface Core refused the file (HTTP {status}).")
        }
        AddError::Connection(Error::Invalid) => {
            "Agent Interface Core returned an invalid file path or size.".into()
        }
        AddError::Connection(error) => error
            .home_refusal()
            .unwrap_or("Agent Interface Core could not confirm the transfer.")
            .into(),
        AddError::NeedsPro(_) => "Agent Interface Core could not confirm the transfer.".into(),
    }
}

/// What a file sent twice came to. A home that moves took nothing of the second
/// send, which says nothing of the first: that one's answer stands.
fn after_retry(
    first: Result<String, NotDropped>,
    second: Result<String, NotDropped>,
) -> Result<String, NotDropped> {
    match &second {
        Err(NotDropped {
            reason: AddError::Connection(error),
            ..
        }) if error.home_refusal().is_some() => first,
        _ => second,
    }
}

/// Whether the session the files were dropped on is still there.
fn live(backend: &Weak<dyn Backend>) -> bool {
    backend.upgrade().is_some_and(|backend| !backend.closed())
}

impl TerminalView {
    pub(crate) fn route_files(&mut self, route: impl Fn(&App) -> Route + 'static) {
        self.file_route = Some(Box::new(route));
    }

    pub(super) fn destination(&self, cx: &App) -> Route {
        self.file_route
            .as_ref()
            .map_or(Route::Local, |route| route(cx))
    }

    pub(super) fn paste_clipboard(
        &mut self,
        pane: PaneId,
        item: ClipboardItem,
        cx: &mut Context<Self>,
    ) {
        if self.file_route.is_some()
            && self.panes().read_only()
            && item.entries().iter().any(|e| {
                matches!(
                    e,
                    ClipboardEntry::ExternalPaths(_) | ClipboardEntry::Image(_)
                )
            })
        {
            self.input_rejection = Some("Watch-only terminal. Files cannot be pasted.".into());
            cx.notify();
            return;
        }
        if let Some(paths) = clipboard::copied_paths(&item) {
            self.receive_paths(pane, paths, cx);
            return;
        }
        if let Some(text) = item.text() {
            self.send_input(pane, Input::Paste(text), cx);
        } else if let Some(image) = item.entries.into_iter().find_map(|entry| match entry {
            ClipboardEntry::Image(image) => Some(image),
            _ => None,
        }) {
            let route = self.destination(cx);
            if !matches!(route, Route::Local) {
                self.transfer(pane, route, vec![Source::Image(image)], cx);
            }
        }
    }

    pub(super) fn receive_paths(
        &mut self,
        pane: PaneId,
        paths: &ExternalPaths,
        cx: &mut Context<Self>,
    ) -> bool {
        if paths.0.is_empty() || self.panes().read_only() {
            return false;
        }
        match self.destination(cx) {
            Route::Local => clipboard::paths(paths)
                .is_some_and(|text| self.send_input(pane, Input::Paste(text), cx)),
            route => self.transfer(
                pane,
                route,
                paths.0.iter().cloned().map(Source::Path).collect(),
                cx,
            ),
        }
    }

    fn transfer(
        &mut self,
        pane: PaneId,
        route: Route,
        files: Vec<Source>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.panes().read_only() || self.ended() {
            return false;
        }
        let Route::Upload {
            ref connection,
            ref agent,
            ..
        } = route
        else {
            self.input_rejection = Some(
                "File not sent. Check the agent’s profile and machine, then try again.".into(),
            );
            cx.notify();
            return false;
        };
        if self.transferring {
            self.input_rejection =
                Some("A file transfer is already in progress. Try again when it finishes.".into());
            cx.notify();
            return false;
        }
        self.transferring = true;
        // Typed input that was lost is said until the click, whatever the files do.
        self.say_undelivered(unsent_in(self.input_rejection.as_deref()), None);
        let (connection, agent) = (connection.clone(), agent.clone());
        let backend = Arc::downgrade(self.panes.as_ref().unwrap());
        cx.spawn(async move |this, cx| {
            let mut paths = ExternalPaths(Default::default());
            let mut errors = Vec::new();
            // Each goes by the agent's name, which can change hands meanwhile.
            let same = |cx: &mut gpui::AsyncApp| {
                live(&backend)
                    && this
                        .update(cx, |view, cx| route.same_upload(&view.destination(cx)))
                        .unwrap_or(false)
            };
            for file in files {
                if !same(cx) {
                    break;
                }
                let name = file.name();
                let mime = match &file {
                    Source::Image(image) => image.format.mime_type(),
                    Source::Path(_) => media_type(&name),
                };
                let read = cx.background_executor().spawn(async move { file.read() });
                let bytes = match read.await {
                    Ok(bytes) => Bytes::from(bytes),
                    Err(reason) => {
                        errors.push(format!("{name}: {reason}"));
                        continue;
                    }
                };
                // To read it can take long.
                if !same(cx) {
                    break;
                }
                let id = uuid::Uuid::now_v7().simple().to_string();
                let executor = cx.background_executor().clone();
                let send = || {
                    let (connection, agent) = (connection.clone(), agent.clone());
                    let (name, bytes, id) = (name.clone(), bytes.clone(), id.clone());
                    let backend = backend.clone();
                    executor.spawn(async move {
                        // It may start some time after it was asked for.
                        if !live(&backend) {
                            return Err(Error::Unavailable.into());
                        }
                        connection.drop_file(&agent, &name, bytes, mime, &id)
                    })
                };
                let mut answer = send().await;
                if answer.as_ref().is_err_and(|failed| failed.again) {
                    let pause = async { std::thread::sleep(Duration::from_millis(250)) };
                    executor.spawn(pause).await;
                    // Core can have been busy with it for long.
                    if same(cx) {
                        answer = after_retry(answer, send().await);
                    }
                }
                match answer {
                    Ok(path) => paths.0.push(path.into()),
                    Err(failed) => errors.push(format!("{name}: {}", refusal(failed.reason))),
                }
            }
            let _ = this.update(cx, |view, cx| {
                view.transferring = false;
                // What the view itself said of typed input stays, as of a key
                // refused meanwhile. What the session answered is not kept: that
                // is said beside this only until its next answer.
                let mut typed = unsent_in(view.input_rejection.as_deref());
                view.take_update();
                if view.ended()
                    || !view.grid.borrow().screens.contains_key(&pane)
                    || !route.same_upload(&view.destination(cx))
                {
                    errors.push(NOT_PASTED.into());
                } else if let Some(text) = clipboard::paths(&paths)
                    && !view.send_input(pane, Input::Paste(text), cx)
                {
                    // Refused as a key is, or there was no room for it.
                    match unsent_in(view.input_rejection.as_deref()) {
                        Some(refused) => typed = Some(refused),
                        None => errors.extend(view.input_rejection.take()),
                    }
                }
                let files = (!errors.is_empty()).then(|| errors.join(" · "));
                view.say_undelivered(typed, files.as_deref());
                cx.notify();
            });
        })
        .detach();
        cx.notify();
        true
    }
}

#[cfg(test)]
mod tests;
