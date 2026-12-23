//! The form a draft is stored in.

use super::*;

fn draft(text: &str, shown: &str, anchor: usize, head: usize) -> Draft {
    Draft {
        text: Text::new(text),
        shown: Text::new(shown),
        selection: Selection { anchor, head },
    }
}

fn read(bytes: &[u8]) -> Result<(String, String, Selection), DraftError> {
    let draft = Draft::from_bytes(bytes)?;
    Ok((all(&draft.text), all(&draft.shown), draft.selection))
}

#[test]
fn a_draft_comes_back_as_it_was_stored() {
    for (text, shown, anchor, head) in [
        ("a\nb", "a\n", 3, 1),
        ("ab", "ab", 0, 2),
        ("", "", 0, 0),
        ("", "1 2\n3 4\n", 0, 0),
        ("\u{feff}caf\u{e9}\r\n\n", "", 8, 3),
    ] {
        let bytes = draft(text, shown, anchor, head).to_bytes();
        let same = (
            text.to_owned(),
            shown.to_owned(),
            Selection { anchor, head },
        );
        assert_eq!(read(&bytes), Ok(same));
    }
}

#[test]
fn a_draft_that_was_cut_short_or_has_something_after_it_is_broken() {
    for (text, shown) in [("a\nb", "caf\u{e9}\n"), ("caf\u{e9}", ""), ("", "")] {
        let mut bytes = draft(text, shown, 0, 0).to_bytes();
        for end in 0..bytes.len() {
            assert_eq!(read(&bytes[..end]), Err(DraftError::Broken), "{end}");
        }
        bytes.push(b'\n');
        assert_eq!(read(&bytes), Err(DraftError::Broken));
    }
    assert_eq!(
        read(b"code-text draft 1\n0 0 1 1\n\xffa"),
        Err(DraftError::Broken)
    );
}

#[test]
fn a_newer_form_is_told_from_something_else() {
    // Whatever comes after the number.
    for newer in ["code-text draft 2\n", "code-text draft 10\n0 0 1 1\nab"] {
        let bytes = [newer.as_bytes(), b"\xff"].concat();
        assert_eq!(read(&bytes), Err(DraftError::Newer));
    }
    for other in ["code-text draft 0\n0 0 1 1\nab", "2\n0 0 1 1\nab"] {
        assert_eq!(read(other.as_bytes()), Err(DraftError::Broken));
    }
}

#[test]
fn a_selection_that_is_not_in_the_text_is_brought_into_it() {
    // In the letter, between the two bytes of the line ending, and past the end.
    for (stored, anchor, head) in [("1 3", 0, 2), ("4 99", 4, 4)] {
        let bytes = format!("code-text draft 1\n{stored} 4 0\n\u{e9}\r\n");
        let (_, _, selection) = read(bytes.as_bytes()).unwrap();
        assert_eq!(selection, Selection { anchor, head });
    }
}
