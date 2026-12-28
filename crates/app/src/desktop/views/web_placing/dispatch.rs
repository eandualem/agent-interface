//! A retained page in a hidden window stays mapped. Pace the shared GTK loop
//! by the pages that can use it, independently of native focus and parking.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use futures::channel::oneshot;
use gpui::WindowId;

use super::Parked;

struct Page {
    window: WindowId,
    visible: bool,
    parked: Parked,
    playing: bool,
}

thread_local! {
    static PAGES: RefCell<Vec<Page>> = const { RefCell::new(Vec::new()) };
    static RESUME: Cell<Option<oneshot::Sender<()>>> = const { Cell::new(None) };
}

pub(in crate::desktop::views) fn register(window: WindowId, visible: bool, parked: Parked) {
    PAGES.with_borrow_mut(|pages| {
        pages.push(Page {
            window,
            visible,
            parked,
            playing: false,
        })
    });
    resume();
}

pub(in crate::desktop::views) fn forget(parked: &Parked) {
    PAGES.with_borrow_mut(|pages| pages.retain(|page| !Rc::ptr_eq(&page.parked, parked)));
}

pub(in crate::desktop) fn window_shown(window: WindowId, visible: bool) {
    PAGES.with_borrow_mut(|pages| {
        for page in pages.iter_mut().filter(|page| page.window == window) {
            page.visible = visible;
        }
    });
    if visible {
        resume();
    }
}

/// Only the player's own channel reports playback. An error or close drops
/// the native page and its entry together.
pub(in crate::desktop::views) fn playback(parked: &Parked, active: bool) {
    PAGES.with_borrow_mut(|pages| {
        if let Some(page) = pages
            .iter_mut()
            .find(|page| Rc::ptr_eq(&page.parked, parked))
        {
            page.playing = active;
        }
    });
    if active {
        resume();
    }
}

fn fast() -> bool {
    PAGES.with_borrow(|pages| {
        pages
            .iter()
            .any(|page| (page.visible || page.playing) && !page.parked.get())
    })
}

/// Interrupt a slow wait as soon as a page needs foreground dispatch.
pub(super) fn resume() {
    if fast()
        && let Some(send) = RESUME.take()
    {
        let _ = send.send(());
    }
}

pub(in crate::desktop::views) fn idle_wait() -> Option<oneshot::Receiver<()>> {
    if fast() {
        return None;
    }
    let (send, receive) = oneshot::channel();
    RESUME.set(Some(send));
    Some(receive)
}
