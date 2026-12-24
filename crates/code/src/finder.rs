//! Which of many names or paths a person means by the few letters they typed,
//! the likeliest first.
//!
//! What is typed is parted at every space and `/`. A text is found when it holds
//! every part, wherever and in whatever order, capital or small. So a folder can
//! be left out: `code/watch` finds `code/src/watch.rs`. The name of a file counts
//! before the folders it is in, and a text without a `/` is all name.

#[cfg(test)]
mod tests;

/// Find what is `typed` among `texts`, which are names or whole paths with `/`
/// between their folders, as [`FileTree::files`](crate::tree::FileTree::files)
/// gives them.
///
/// Gives the places in `texts` of those found, counted from 0, the best first.
/// A text typed in full comes before all others. Of equally good ones those come
/// first whose whole name was typed, with or without its ending, then those in
/// fewer folders, and then it is the order given. Nothing typed finds them all,
/// just as they were given. It looks at every text before it gives an answer.
pub fn rank<'a>(typed: &str, texts: impl IntoIterator<Item = &'a str>) -> Vec<usize> {
    let (mut wanted, mut text) = (String::new(), String::new());
    lower(typed, &mut wanted);
    let parts: Vec<&str> = wanted
        .split(|c: char| c.is_whitespace() || c == '/')
        .filter(|part| !part.is_empty())
        .collect();
    if parts.is_empty() {
        return (0..texts.into_iter().count()).collect();
    }
    let mut found: Vec<_> = texts
        .into_iter()
        .enumerate()
        .filter_map(|(at, given)| {
            lower(given, &mut text);
            Some(((text != wanted.trim(), order(&text, &parts)?), at))
        })
        .collect();
    found.sort_by_key(|&(order, _)| order);
    found.into_iter().map(|(_, at)| at).collect()
}

/// Write `text` in small letters over what `into` held. Most texts are ASCII
/// and need no memory of their own this way.
fn lower(text: &str, into: &mut String) {
    if text.is_ascii() {
        into.clear();
        into.push_str(text);
        into.make_ascii_lowercase();
    } else {
        // As a whole: how a letter is written can depend on those beside it.
        *into = text.to_lowercase();
    }
}

/// What puts `path` before others, the least first: the steps of all `parts`
/// together, whether none of them is its whole name, and how many folders it is
/// in. None if it does not hold one of the parts.
fn order(path: &str, parts: &[&str]) -> Option<(usize, bool, usize)> {
    let name = &path[path.rfind('/').map_or(0, |slash| slash + 1)..];
    let (mut steps, mut longer) = (0, true);
    for &part in parts {
        // The quickest question, and for most of a long list the last.
        if !path.contains(part) {
            return None;
        }
        steps += rung(name, part).or_else(|| Some(3 + rung(path, part)?))?;
        longer &= name != part && name.split('.').next() != Some(part);
    }
    Some((steps, longer, path.matches('/').count()))
}

/// How well `text` answers one part: 0 if it starts with it, 1 if one of its
/// words does, 2 if it holds it elsewhere.
fn rung(text: &str, part: &str) -> Option<usize> {
    let mut best = None;
    for (at, _) in text.match_indices(part) {
        if at == 0 {
            return Some(0);
        }
        if text[..at].ends_with(parts_words) {
            return Some(1);
        }
        best = Some(2);
    }
    best
}

/// Whether `c` parts the words of a name.
fn parts_words(c: char) -> bool {
    c.is_whitespace() || matches!(c, ':' | '&' | '-' | '/' | '_' | '.')
}
