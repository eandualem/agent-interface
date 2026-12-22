//! The Headings menu over an opened document: its headings, read from the
//! page as it is made, each going to its place in the page. The page is
//! told only which heading, by its number, in a script of the reader's own,
//! and tells nothing back.

use std::cell::{Cell, RefCell};

use gpui::{Context, SharedString, div, prelude::*, px};
use html5ever::{
    tendril::StrTendril,
    tokenizer::{
        BufferQueue, TagKind, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
        states::RawKind,
    },
};

use super::ViewPane;
use crate::desktop::{
    components as ui,
    design::{colors, tokens},
};

/// A heading of a page.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Heading {
    /// Its place among every `h1` to `h6` of the page, in the order the
    /// page has them, as a script in the page counts them.
    index: usize,
    level: u8,
    text: String,
}

/// The most of a heading's words kept; the menu cuts it shorter.
const WORDS: usize = 200;

/// How much of a page is read between checks that it is still wanted.
const STEP: usize = 64 * 1024;

/// The headings of `html` with words in them, in its order, or `None` when
/// `live` says it is no longer wanted.
pub(super) fn headings(html: &str, live: &dyn Fn() -> bool) -> Option<Vec<Heading>> {
    let tokenizer = Tokenizer::new(
        Sink {
            scan: RefCell::default(),
            foreign: Cell::new(0),
        },
        TokenizerOpts {
            discard_bom: false,
            ..TokenizerOpts::default()
        },
    );
    let queue = BufferQueue::default();
    let mut start = 0;
    while start < html.len() {
        if !live() {
            return None;
        }
        let mut end = (start + STEP).min(html.len());
        while !html.is_char_boundary(end) {
            end -= 1;
        }
        queue.push_back(StrTendril::from_slice(&html[start..end]));
        let _ = tokenizer.feed(&queue);
        start = end;
    }
    tokenizer.end();
    let mut scan = tokenizer.sink.scan.into_inner();
    scan.close();
    let mut headings = scan.headings;
    // A first heading alone at the page's highest level is its title, not
    // one of its parts.
    let top = headings.iter().map(|heading| heading.level).min();
    if let Some(first) = headings.first()
        && Some(first.level) == top
        && headings
            .iter()
            .filter(|heading| heading.level == first.level)
            .count()
            == 1
    {
        headings.remove(0);
    }
    Some(headings)
}

/// Whether a page has headings enough to list: more than one, besides its
/// title.
pub(super) fn listed(headings: &[Heading]) -> bool {
    headings.len() > 1
}

#[derive(Default)]
struct Scan {
    headings: Vec<Heading>,
    /// How many headings were opened, with words or without.
    count: usize,
    /// The heading being read: its level and words so far.
    open: Option<(u8, String)>,
    /// In the text of a `script`, `style` and the like, which is no heading's.
    raw: bool,
    /// Depth of `template`s, whose content is not in the page: none of its
    /// text or headings counts.
    template: u32,
}

impl Scan {
    /// End the heading being read: one with no words is counted, not listed.
    fn close(&mut self) {
        let Some((level, words)) = self.open.take() else {
            return;
        };
        let index = self.count;
        self.count += 1;
        let text: String = words
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(WORDS)
            .collect();
        if !text.is_empty() {
            self.headings.push(Heading { index, level, text });
        }
    }
}

struct Sink {
    scan: RefCell<Scan>,
    /// Depth of `svg` and `math`, where no element's text is raw.
    foreign: Cell<u32>,
}

impl TokenSink for Sink {
    type Handle = ();

    fn process_token(&self, token: Token, _line: u64) -> TokenSinkResult<()> {
        let mut scan = self.scan.borrow_mut();
        let foreign = self.foreign.get();
        match token {
            Token::TagToken(tag) => {
                // In raw text only its own end tag comes as a tag.
                if scan.raw {
                    scan.raw = tag.kind != TagKind::EndTag;
                    return TokenSinkResult::Continue;
                }
                let name = &*tag.name;
                let level = match name {
                    "h1" => Some(1),
                    "h2" => Some(2),
                    "h3" => Some(3),
                    "h4" => Some(4),
                    "h5" => Some(5),
                    "h6" => Some(6),
                    _ => None,
                };
                match tag.kind {
                    TagKind::StartTag if matches!(name, "svg" | "math") => {
                        if !tag.self_closing {
                            self.foreign.set(foreign + 1);
                        }
                    }
                    TagKind::StartTag if name == "template" => scan.template += 1,
                    TagKind::StartTag => {
                        let raw = match name {
                            _ if foreign > 0 => None,
                            "script" => Some(TokenSinkResult::RawData(RawKind::ScriptData)),
                            "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                                Some(TokenSinkResult::RawData(RawKind::Rawtext))
                            }
                            "textarea" | "title" => Some(TokenSinkResult::RawData(RawKind::Rcdata)),
                            "plaintext" => Some(TokenSinkResult::Plaintext),
                            _ => None,
                        };
                        if let Some(raw) = raw {
                            scan.raw = true;
                            return raw;
                        }
                        // A line break in a heading parts its words.
                        if name == "br"
                            && scan.template == 0
                            && let Some((_, words)) = &mut scan.open
                        {
                            words.push(' ');
                        }
                        // A heading opened in another ends it, as in the page.
                        if let Some(level) = level.filter(|_| scan.template == 0) {
                            scan.close();
                            scan.open = Some((level, String::new()));
                        }
                    }
                    TagKind::EndTag if matches!(name, "svg" | "math") => {
                        self.foreign.set(foreign.saturating_sub(1));
                    }
                    TagKind::EndTag if name == "template" => {
                        scan.template = scan.template.saturating_sub(1);
                    }
                    TagKind::EndTag if level.is_some() && scan.template == 0 => scan.close(),
                    TagKind::EndTag => {}
                }
            }
            Token::CharacterTokens(text) if !scan.raw && scan.template == 0 => {
                if let Some((_, words)) = &mut scan.open
                    && words.len() < WORDS * 4
                {
                    words.push_str(&text);
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.foreign.get() > 0
    }
}

/// The bar's Headings button, with its menu under it while it is open; none
/// for a page with one heading or none.
pub(super) fn control(pane: &ViewPane, cx: &mut Context<ViewPane>) -> Option<gpui::Div> {
    use super::super::reader_bar;
    let headings = pane.documents.headings();
    if !listed(headings) {
        return None;
    }
    let button = reader_bar::headings_button("document-outline")
        .on_click(cx.listener(|pane, _, _, cx| toggle(pane, cx)));
    let menu = pane.documents.outline.then(|| {
        let (t, c) = (tokens(), colors());
        let top = headings
            .iter()
            .map(|heading| heading.level)
            .min()
            .unwrap_or(1);
        let mut list = reader_bar::bar_menu(
            "document-outline-menu",
            t.size.outline_menu,
            &pane.documents.room,
        )
        .on_mouse_down_out(cx.listener(|pane, _, _, cx| {
            close(pane, cx);
            pane.documents.outline_dismissed = Some(((), std::time::Instant::now()));
        }));
        for heading in headings {
            let depth = f32::from(heading.level - top);
            let index = heading.index;
            list = list.child(
                ui::text(
                    div()
                        .id(SharedString::from(format!("document-heading-{index}")))
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(t.size.row))
                        .pl(px(t.space.s10 + depth * t.size.outline_step))
                        .pr(px(t.space.s10))
                        .rounded(px(t.radius.menu_item))
                        .cursor_pointer()
                        .hover(|el| el.bg(ui::wash(true)))
                        .text_color(c.text_2),
                    &t.text.row,
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(heading.text.clone()),
                )
                .on_click(cx.listener(move |pane, _, _, cx| {
                    cx.stop_propagation();
                    close(pane, cx);
                    pane.documents.surface.borrow().show_heading(index);
                })),
            );
        }
        gpui::deferred(list).with_priority(1)
    });
    Some(
        div()
            .relative()
            .flex_shrink_0()
            .child(button)
            .children(menu),
    )
}

/// Open the menu, or close it.
fn toggle(pane: &mut ViewPane, cx: &mut Context<ViewPane>) {
    // A press on the button of the menu it just closed only closes it.
    let dismissed = ui::just_dismissed(&mut pane.documents.outline_dismissed, ());
    if pane.documents.outline || dismissed {
        close(pane, cx);
        return;
    }
    pane.documents.outline = true;
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
}

/// Close the menu, showing the page under it again. Whether it was open.
pub(super) fn close(pane: &mut ViewPane, cx: &mut Context<ViewPane>) -> bool {
    if !std::mem::take(&mut pane.documents.outline) {
        return false;
    }
    let _ = pane.occlude_web(pane.web_occluded.get(), cx);
    cx.notify();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(html: &str) -> Vec<(usize, u8, String)> {
        headings(html, &|| true)
            .unwrap()
            .into_iter()
            .map(|heading| (heading.index, heading.level, heading.text))
            .collect()
    }

    #[test]
    fn headings_keep_their_level_words_and_place_in_the_page() {
        // The first heading, alone at the highest level, is the title.
        let html = "<h1>Plan</h1><p>x</p>\
            <h2 id=a>  Why <em>now</em>\n  &amp; how </h2>\
            <h3><img alt=chart></h3>\
            <h3>Costs<h4>Deployment<br>Checklist</h4>";
        assert_eq!(
            read(html),
            vec![
                (1, 2, "Why now & how".into()),
                // An empty heading is counted, so the next keeps its place.
                (3, 3, "Costs".into()),
                (4, 4, "Deployment Checklist".into()),
            ]
        );
    }

    #[test]
    fn headings_in_scripts_styles_and_templates_are_not_the_pages() {
        let html = "<script>document.write('<h1>No</h1>')</script>\
            <style>h2::before{content:'<h2>'}</style>\
            <template><h2>Later</h2></template>\
            <h2>Kept<script>'</h2>'</script></h2>\
            <h2><template><h3>Draft</h3></template>Real</h2>\
            <h2>A<template>Draft</template>B</h2>";
        assert_eq!(
            read(html),
            vec![
                (0, 2, "Kept".into()),
                (1, 2, "Real".into()),
                (2, 2, "AB".into()),
            ]
        );
    }

    #[test]
    fn only_a_page_of_more_than_one_heading_is_listed() {
        let one = headings("<h1>Only</h1><h2></h2>", &|| true).unwrap();
        assert!(!listed(&one));
        // A title and one part below it lists nothing.
        let titled = headings("<h1>Title</h1><h2>Part</h2>", &|| true).unwrap();
        assert!(!listed(&titled));
        let two = headings("<h1>One</h1><h1>Two</h1>", &|| true).unwrap();
        assert!(listed(&two));
    }
}
