//! The widths of words that add up.
//!
//! Whoever reads far to the right in a line does not see the pieces near its
//! start, but how wide those are says where the others stand. Text in Chinese,
//! Japanese or Korean has few different words, if a word is what may not be
//! broken: most are a single character. So each is measured once, and a piece of
//! nothing but such words need not be shaped.

#[cfg(target_os = "linux")]
use std::mem;
use std::{collections::HashMap, hash::Hash};

use agent_interface_code_text::columns::TAB;
use gpui::{Font, FontId, Pixels, WindowTextSystem, rgba};

use super::lines::{run, width};

/// The most that are kept of each kind. A long text has some thousand different
/// characters, and with the signs beside them ten times as many words.
const MOST: usize = 50_000;

/// Whether the text system shapes each word by itself. macOS shapes a line as a
/// whole. There a character can come from the font of one before it, and be
/// narrower than alone: a sign or a Chinese character behind a Korean syllable.
/// So characters add up there only if they come from the same font alone, as
/// then no other font is in the piece that one of them could be taken from.
/// Kana do not even then: they stand closer together, also without kerning, by 49
/// of 5,625 pixels in the test below, though not where the system is in Korean.
const BY_WORDS: bool = cfg!(target_os = "linux");

/// What a word is like alone.
#[derive(Clone, Copy)]
struct Alone {
    width: f64,
    /// The font it comes from. Only asked for where that counts: see `BY_WORDS`.
    font: Option<FontId>,
}

/// Those of one font.
pub(super) struct Widths {
    font: Font,
    size: Pixels,
    advance: f64,
    /// The words of one character. They are in all lines, so they stay when there
    /// are too many of the others.
    characters: HashMap<char, Alone>,
    words: HashMap<Box<str>, Alone>,
    /// How many were measured.
    #[cfg(test)]
    pub(super) measured: usize,
}

impl Widths {
    pub(super) fn new(font: Font, size: Pixels, advance: Pixels) -> Self {
        Self {
            font,
            size,
            advance: width(advance),
            characters: HashMap::new(),
            words: HashMap::new(),
            #[cfg(test)]
            measured: 0,
        }
    }

    /// How wide a piece of a line is that starts at `x` in it and has only
    /// characters that can add up. None if they do not, so only shaping can tell.
    pub(super) fn of(&mut self, piece: &str, x: f64, system: &WindowTextSystem) -> Option<f64> {
        if piece.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
            return Some(piece.len() as f64 * self.advance);
        }
        let tab = TAB as f64 * self.advance;
        let (mut end, mut font) = (x, None);
        for part in piece.split_inclusive('\t') {
            let text = part.trim_end_matches('\t');
            let mut sum = 0.0;
            for word in words(text) {
                let alone = self.word(word, system);
                if !BY_WORDS && !word.is_ascii() {
                    let own = alone.font?;
                    if *font.get_or_insert(own) != own {
                        return None;
                    }
                }
                sum += alone.width;
            }
            end += sum;
            if text.len() < part.len() {
                // To the next stop, as in a piece that is shaped.
                end = ((end / tab + 0.01).floor() + 1.0) * tab;
            }
        }
        Some(end - x)
    }

    fn word(&mut self, word: &str, system: &WindowTextSystem) -> Alone {
        let mut characters = word.chars();
        let single = characters.next().filter(|_| characters.next().is_none());
        let known = match single {
            Some(character) => self.characters.get(&character),
            None => self.words.get(word),
        };
        if let Some(alone) = known {
            return *alone;
        }
        #[cfg(test)]
        {
            self.measured += 1;
        }
        // The colour says nothing of the width.
        let run = run(word.len(), &self.font, rgba(0));
        let shaped = system.shape_line(word.to_owned().into(), self.size, &[run], None);
        let first = shaped.runs.first().filter(|_| !BY_WORDS);
        let alone = Alone {
            width: width(shaped.width),
            font: first.map(|run| run.font_id),
        };
        match single {
            Some(character) => keep(&mut self.characters, character, alone),
            None => keep(&mut self.words, word.into(), alone),
        }
        alone
    }
}

fn keep<K: Eq + Hash>(words: &mut HashMap<K, Alone>, key: K, alone: Alone) {
    if words.len() == MOST {
        words.clear();
    }
    words.insert(key, alone);
}

/// A line as the text system cuts it to shape each word by itself. The letters
/// of a word say in which fonts its signs are looked for, so a sign can be wider
/// alone than behind a letter. The system may or may not cut between two signs
/// of ASCII. Here they stay together, as any longer stretch is right too.
#[cfg(target_os = "linux")]
fn words(text: &str) -> impl Iterator<Item = &str> {
    let is_sign = |c: char| c.is_ascii_punctuation();
    let ends = unicode_linebreak::linebreaks(text).map(|(end, _)| end);
    let ends = ends.filter(move |end| {
        let (before, after) = text.split_at(*end);
        !(before.ends_with(is_sign) && after.starts_with(is_sign))
    });
    let mut start = 0;
    ends.map(move |end| &text[mem::replace(&mut start, end)..end])
}

/// Each character, as the text system shapes a line as a whole here. They add up
/// only if they come from the same font: see `BY_WORDS`.
#[cfg(not(target_os = "linux"))]
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split_inclusive(|_: char| true)
}

/// Whether a piece has only characters that can add up.
pub(super) fn all_add_up(piece: &str) -> bool {
    piece.chars().all(|c| c == '\t' || adds_up(c))
}

/// Not so with characters that join, that stand on another one or that go from
/// right to left.
fn adds_up(character: char) -> bool {
    matches!(
        character,
        ' '..='~'
            // Punctuation, but for the marks in the middle of it, which join.
            | '\u{3000}'..='\u{3029}' | '\u{3036}'..='\u{303f}'
            // Chinese characters.
            | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}' | '\u{20000}'..='\u{323af}'
            // Korean syllables.
            | '\u{ac00}'..='\u{d7a3}'
            // Full-width letters and signs.
            | '\u{ff01}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}'
    ) || BY_WORDS && is_kana(character)
}

/// But for the marks between the two kinds, which join.
fn is_kana(character: char) -> bool {
    matches!(character, '\u{3041}'..='\u{3096}' | '\u{309d}'..='\u{30ff}' | '\u{31f0}'..='\u{31ff}')
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{FontFeatures, PlatformTextSystem, ShapedLine, TextSystem};

    use super::{
        super::lines::{advance, code_font},
        *,
    };
    #[cfg(target_os = "linux")]
    use crate::cjk;
    use crate::{desktop::design::tokens, view::MONOSPACE_FAMILIES};

    #[cfg(target_os = "linux")]
    fn systems() -> Vec<Arc<dyn PlatformTextSystem>> {
        let sets = [cjk::sets(false), cjk::with_narrow_signs()];
        let sets = sets.into_iter().flatten();
        sets.map(|fonts| fonts as Arc<dyn PlatformTextSystem>)
            .collect()
    }

    #[cfg(target_os = "linux")]
    fn monospaced() -> Arc<dyn PlatformTextSystem> {
        cjk::monospaced()
    }

    #[cfg(target_os = "macos")]
    fn systems() -> Vec<Arc<dyn PlatformTextSystem>> {
        vec![monospaced()]
    }

    #[cfg(target_os = "macos")]
    fn monospaced() -> Arc<dyn PlatformTextSystem> {
        Arc::new(gpui_apple::AppleTextSystem::new())
    }

    fn shaped(words: &str, font: &Font, system: &WindowTextSystem) -> ShapedLine {
        let run = run(words.len(), font, rgba(0));
        let size = tokens().text.code.size();
        system.shape_line(words.to_owned().into(), size, &[run], None)
    }

    /// The same font where it may move characters closer together.
    fn kerned(font: &Font) -> Font {
        let features = font.features.0.iter().filter(|(tag, _)| tag != "kern");
        Font {
            features: FontFeatures(Arc::new(features.cloned().collect())),
            ..font.clone()
        }
    }

    /// Some of each kind stand here on both sides of all others.
    #[test]
    #[cfg_attr(
        target_os = "linux",
        ignore = "needs fonts, and AI_TEST_FONTS for more"
    )]
    fn a_line_is_as_wide_as_its_words_together() {
        let is_one_of_many = |c: char| matches!(c, '\u{3400}'..='\u{faff}' | '\u{20000}'..);
        let characters: Vec<char> = (' '..char::MAX)
            .filter(|c| adds_up(*c) && (!is_one_of_many(*c) || u32::from(*c) % 499 == 0))
            .collect();
        // On a Mac in English both of 〚匭 are equally wide alone, but come from two
        // fonts. Together they are narrower.
        let mut texts = ["海。+あ｝", "〇っ", "海\"あ｝", "〚匭"]
            .map(str::to_owned)
            .to_vec();
        for beside in "、。，「」）！漢한a0あてょソッー".chars() {
            let some = characters.chunks(20);
            let beside = |some: &[char]| some.iter().flat_map(|c| [beside, *c]).collect::<String>();
            texts.extend(some.map(beside));
        }
        // Each three of these, as the font for one can depend on all its word, or
        // on those before it. The Korean font of macOS lacks 这 and 々. Each three
        // are a text by themselves: there one from another font is enough to leave
        // all of a text to shaping.
        let kinds = "漢あア한글这々〇っー。｝「(\"+ a0".chars();
        let kinds: Vec<char> = kinds.filter(|c| adds_up(*c)).collect();
        for a in &kinds {
            for b in &kinds {
                texts.extend(kinds.iter().map(|c| String::from_iter([a, b, c])));
            }
        }
        texts.retain(|words| all_add_up(words));
        let style = &tokens().text.code;
        let mut wrong = Vec::new();
        for fonts in systems() {
            let system = WindowTextSystem::new(Arc::new(TextSystem::new(fonts)));
            let font = code_font(&system, tokens());
            let mut widths =
                Widths::new(font.clone(), style.size(), advance(&system, &font, style));

            // Why they are not to add up on macOS: each of these beside each.
            let kana = "あいきてとっょアフソッャー、。";
            let pairs = kana.chars().flat_map(|a| kana.chars().map(move |b| [a, b]));
            let pairs: String = pairs.flatten().collect();
            let each = pairs.split_inclusive(|_: char| true);
            let sum: f64 = each.map(|kana| widths.word(kana, &system).width).sum();
            let [now, before] = [font.clone(), kerned(&font)]
                .map(|font| sum - width(shaped(&pairs, &font, &system).width));
            println!("kana: {now:.2} of {sum:.0} pixels closer together, {before:.2} with kern");

            let (mut most, mut left, mut compared) = ((0.0_f64, ""), 0, 0);
            for words in &texts {
                let Some(sum) = widths.of(words, 0.0, &system) else {
                    left += 1;
                    continue;
                };
                compared += usize::from(!words.is_ascii());
                let more = sum - width(shaped(words, &font, &system).width);
                if more.abs() > most.0.abs() {
                    most = (more, words.as_str());
                }
            }
            println!("at most {:.3} pixels more, for {:?}", most.0, most.1);
            // On macOS it depends on the languages of the system.
            println!("{left} of {} left to shaping", texts.len());
            assert!(!BY_WORDS || left == 0);
            assert!(compared > 0, "only ASCII was compared");
            if most.0.abs() >= 0.01 {
                wrong.push(most);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// `code_font` moves no character that is in the font of the code itself.
    #[test]
    #[cfg_attr(
        target_os = "linux",
        ignore = "needs fonts, and AI_TEST_FONTS for more"
    )]
    fn letters_digits_and_signs_stand_where_they_do_with_kern() {
        let fonts = monospaced();
        let system = WindowTextSystem::new(Arc::new(TextSystem::new(fonts.clone())));
        let installed = fonts.all_font_names();
        let wanted = [&*tokens().font.mono].into_iter().chain(MONOSPACE_FAMILIES);
        let mut tried = Vec::new();
        for family in wanted {
            if tried.contains(&family) || !installed.iter().any(|name| name == family) {
                continue;
            }
            tried.push(family);
            let font = Font {
                family: family.to_owned().into(),
                ..code_font(&system, tokens())
            };
            let id = system.resolve_font(&font);
            let characters: Vec<char> = ('!'..='~')
                .chain('À'..='ÿ')
                .filter(|c| fonts.glyph_for_char(id, *c).is_some())
                .collect();
            for beside in &characters {
                let words: String = characters.iter().flat_map(|c| [*beside, *c]).collect();
                let [now, before] = [font.clone(), kerned(&font)].map(|font| {
                    let line = shaped(&words, &font, &system);
                    let glyphs = line.runs.iter().flat_map(|run| &run.glyphs);
                    let places = glyphs.map(|glyph| (glyph.id, glyph.position));
                    places.collect::<Vec<_>>()
                });
                assert_eq!(now, before, "{family}: {words}");
            }
        }
        println!("tried: {}", tried.join(", "));
        assert!(!tried.is_empty(), "none of the fonts is there");
    }
}
