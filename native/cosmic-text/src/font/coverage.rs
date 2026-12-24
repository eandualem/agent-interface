// SPDX-License-Identifier: MIT OR Apache-2.0

//! Which faces have a character: not in the release, see PATCH.md.

use alloc::vec::Vec;

use skrifa::raw::{tables::cmap::CmapSubtable, TableProvider as _};
use skrifa::FontRef;

use crate::HashMap;

/// The characters of all faces of a database.
pub(crate) struct Coverage {
    /// For each block of 256 characters the faces that have any of them, with
    /// one bit for each character.
    blocks: HashMap<u32, Vec<(fontdb::ID, [u64; 4])>>,
    /// The faces of which that cannot be said.
    unknown: Vec<fontdb::ID>,
}

impl Coverage {
    pub(crate) fn new(db: &fontdb::Database) -> Self {
        let mut coverage = Self {
            blocks: HashMap::default(),
            unknown: Vec::new(),
        };
        for face in db.faces() {
            let read =
                db.with_face_data(face.id, |data, index| coverage.read(face.id, data, index));
            if read.flatten().is_none() {
                coverage.unknown.push(face.id);
            }
        }
        coverage
    }

    /// Read what a face has by whole ranges. Some of a range may still have no
    /// glyph, so this can say too much, but never too little.
    fn read(&mut self, id: fontdb::ID, data: &[u8], index: u32) -> Option<()> {
        let cmap = FontRef::from_index(data, index).ok()?.cmap().ok()?;
        // HarfRust takes the same table, by the same order.
        let (_, record, table) = cmap.best_subtable()?;
        if record.is_mac_roman() {
            // It then takes every character it does not know for character 0.
            return None;
        }
        match table {
            CmapSubtable::Format0(_) => self.add(id, 0, 0xff),
            CmapSubtable::Format4(table) => {
                for (start, end) in table.start_code().iter().zip(table.end_code()) {
                    self.add(id, start.get().into(), end.get().into());
                }
            }
            CmapSubtable::Format6(table) => {
                let start = u32::from(table.first_code());
                self.add(id, start, start + u32::from(table.entry_count()));
            }
            CmapSubtable::Format10(table) => {
                let start = table.start_char_code();
                self.add(id, start, start.saturating_add(table.num_chars()));
            }
            CmapSubtable::Format12(table) => {
                for group in table.groups() {
                    self.add(id, group.start_char_code(), group.end_char_code());
                }
            }
            CmapSubtable::Format13(table) => {
                for group in table.groups() {
                    self.add(id, group.start_char_code(), group.end_char_code());
                }
            }
            _ => return None,
        }
        Some(())
    }

    /// A face has the characters from `start` to `end`.
    fn add(&mut self, id: fontdb::ID, start: u32, end: u32) {
        let end = end.min(char::MAX.into());
        for block in (start >> 8)..=(end >> 8) {
            let faces = self.blocks.entry(block).or_default();
            // One face is read after another, so this one can only be the last.
            if !matches!(faces.last(), Some((last, _)) if *last == id) {
                faces.push((id, [0; 4]));
            }
            let Some((_, bits)) = faces.last_mut() else {
                continue;
            };
            for (bits, first) in bits.iter_mut().zip(((block << 8)..).step_by(64)) {
                let (from, to) = (start.max(first), end.min(first + 63));
                if from <= to {
                    *bits |= (u64::MAX >> (63 - (to - from))) << (from - first);
                }
            }
        }
    }

    /// The faces that may have any of some characters, sorted.
    pub(crate) fn faces_with(&self, characters: &[char]) -> Vec<fontdb::ID> {
        let mut found = self.unknown.clone();
        for character in characters {
            let character = u32::from(*character);
            for (id, bits) in self.blocks.get(&(character >> 8)).into_iter().flatten() {
                let bits = bits[(character as usize >> 6) & 3];
                if (bits >> (character & 63)) & 1 == 1 {
                    found.push(*id);
                }
            }
        }
        // A quote or a dash is in hundreds of faces.
        found.sort_unstable();
        found.dedup();
        found
    }
}

/// Characters of which a face must have at least one, or it supplies nothing of
/// what is `missing` in a `run`, by the bytes where that starts. `None` where
/// that cannot be said, because shaping may join or replace characters there.
pub(crate) fn wanted(run: &str, missing: impl Iterator<Item = usize>) -> Option<Vec<char>> {
    let is_simple = |c| matches!(c, ' '..='~' | '\u{3000}') || stands_alone(c);
    if !run.chars().all(is_simple) {
        return None;
    }
    let mut wanted = Vec::new();
    for start in missing {
        let character = run.get(start..)?.chars().next()?;
        // A symbol font may have ASCII elsewhere, and any space will do for a
        // wide one.
        if !stands_alone(character) {
            return None;
        }
        wanted.push(character);
        match character {
            // A syllable is also put together from its parts. The last one is
            // in it whether the first two are one character or two.
            '\u{ac00}'..='\u{d7a3}' => {
                let syllable = u32::from(character) - 0xac00;
                let last = match syllable % 28 {
                    0 => 0x1161 + syllable % 588 / 28,
                    tail => 0x11a7 + tail,
                };
                wanted.extend(char::from_u32(last));
            }
            // So are voiced kana, from a plain one and its mark.
            '\u{3041}'..='\u{30ff}' => wanted.extend(['\u{3099}', '\u{309a}']),
            _ => {}
        }
    }
    Some(wanted)
}

/// Whether a character is never joined with another one nor replaced by one,
/// but for the parts of Hangul and kana.
fn stands_alone(character: char) -> bool {
    matches!(
        character,
        // Dashes, quotes and dots without those that do not break or are not seen.
        '\u{2010}' | '\u{2012}'..='\u{2027}'
        // Arrows, those of two characters left out.
        | '\u{2190}'..='\u{2199}'
        // Numbers in circles, boxes, shapes and signs.
        | '\u{2460}'..='\u{24ff}' | '\u{2500}'..='\u{27bf}'
        // Chinese and Japanese signs without the wide space and marks.
        | '\u{3001}'..='\u{3029}' | '\u{3030}'
        // Kana without their marks, Bopomofo and Korean letters.
        | '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{309e}' | '\u{30a1}'..='\u{30ff}'
        | '\u{3105}'..='\u{312f}' | '\u{3131}'..='\u{3163}' | '\u{3200}'..='\u{33ff}'
        // Han without what stands for another one, and Hangul.
        | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{20000}'..='\u{2f7ff}' | '\u{2fa20}'..='\u{3ffff}'
        // Signs of a font's own, wide ASCII and wide signs of money.
        | '\u{e000}'..='\u{f8ff}' | '\u{ff01}'..='\u{ff5e}' | '\u{ffe0}'..='\u{ffe6}'
        // Emoji without the colours of a skin.
        | '\u{1f300}'..='\u{1f3fa}' | '\u{1f400}'..='\u{1faff}'
    )
}
