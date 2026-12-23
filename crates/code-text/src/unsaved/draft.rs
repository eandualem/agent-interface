//! What the person has in a form that can be stored, for when the app does not
//! come to save it.

use super::{Disk, lock};
use crate::text::{Selection, Text};

/// What a stored draft starts with, before the number of its form.
const NAME: &str = "code-text draft ";

/// The number of the form that is written here. Another form gets a higher one.
const FORM: u32 = 1;

/// What the person has, the text of the disk that it was made from, and what is
/// selected. Without that second text nobody could tell later whether another
/// program has written the file since.
#[derive(Clone, Debug)]
pub struct Draft {
    pub(super) text: Text,
    pub(super) shown: Text,
    pub(super) selection: Selection,
}

/// Why a stored draft cannot be used. It is to be kept all the same, as it can
/// be the only copy of what somebody typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DraftError {
    /// Its form is not known here yet.
    #[error("this draft was stored by a newer version of the app")]
    Newer,
    /// It is cut short, or it is something else.
    #[error("this draft is broken")]
    Broken,
}

impl Disk {
    /// What is to be stored now. `None` if nothing is unsaved: what was stored
    /// before is then to be deleted. It copies no text.
    ///
    /// While a save runs it is made from the text of before, as nobody knows
    /// yet whether the new one is in the file. So ask again once that has ended.
    pub fn draft(&self, text: &Text, selection: Selection) -> Option<Draft> {
        let state = lock(&self.state);
        let (shown, is_open) = (state.shown.clone(), state.is_open());
        drop(state);
        (is_open || !shown.reads_like(text)).then(|| Draft {
            text: text.clone(),
            shown: shown.text,
            selection,
        })
    }
}

impl Draft {
    /// The form that is stored: a line with its name and number, one with the
    /// two ends of the selection and the lengths of the two texts, and then
    /// these. This copies both, so it belongs in the background.
    pub fn to_bytes(&self) -> Vec<u8> {
        let Selection { anchor, head } = self.selection;
        let (text, shown) = (self.text.end(), self.shown.end());
        let mut bytes = format!("{NAME}{FORM}\n{anchor} {head} {text} {shown}\n").into_bytes();
        for chunk in self.text.chunks().chain(self.shown.chunks()) {
            bytes.extend_from_slice(chunk.as_bytes());
        }
        bytes
    }

    /// Take a draft as it was stored.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DraftError> {
        let mut parts = bytes.splitn(3, |byte| *byte == b'\n');
        let mut next = || str::from_utf8(parts.next()?).ok();
        // Before a look at the rest, which can be anything if this is higher.
        let form = next().and_then(|form| form.strip_prefix(NAME)?.parse::<u32>().ok());
        match form {
            Some(FORM) => {}
            Some(form) if form > FORM => return Err(DraftError::Newer),
            _ => return Err(DraftError::Broken),
        }
        let rest = next().zip(next());
        let draft = rest.and_then(|(numbers, texts)| Self::read(numbers, texts));
        draft.ok_or(DraftError::Broken)
    }

    fn read(numbers: &str, texts: &str) -> Option<Self> {
        let numbers = numbers.split(' ').map(|number| number.parse().ok());
        let numbers = numbers.collect::<Option<Vec<usize>>>()?;
        let [anchor, head, text, shown] = numbers[..] else {
            return None;
        };
        let (text, rest) = texts.split_at_checked(text)?;
        if rest.len() != shown {
            return None;
        }
        let text = Text::new(text);
        let within = |byte: usize| text.whole(byte.min(text.end()));
        let selection = Selection {
            anchor: within(anchor),
            head: within(head),
        };
        Some(Self {
            selection: selection.within(&text),
            shown: Text::new(rest),
            text,
        })
    }
}
