//! How a font is found for a character that the wanted one does not have: our
//! change to `native/cosmic-text`, whose own tests nothing would run. The fonts
//! are made here and hold only what shaping asks for.
#![cfg(target_os = "linux")]

use std::path::PathBuf;

use cosmic_text::{
    Attrs, AttrsList, Family, FontSystem, ShapeLine, Shaping, Weight,
    fontdb::{Database, ID, Source},
};

const GLYPHS: u16 = 4000;

fn words(words: impl IntoIterator<Item = u16>) -> Vec<u8> {
    words.into_iter().flat_map(u16::to_be_bytes).collect()
}

fn longs(longs: impl IntoIterator<Item = u32>) -> Vec<u8> {
    longs.into_iter().flat_map(u32::to_be_bytes).collect()
}

/// A character map with a platform and an encoding.
type Map = (u16, u16, Vec<u8>);

/// Some characters, each with a glyph of its own.
fn unicode(characters: impl IntoIterator<Item = char>) -> Map {
    let mut characters: Vec<u32> = characters.into_iter().map(u32::from).collect();
    characters.sort_unstable();
    characters.dedup();
    let count = u32::try_from(characters.len()).unwrap();
    assert!(count < GLYPHS.into());
    let mut map = words([12, 0]);
    map.extend(longs([16 + 12 * count, 0, count]));
    for (glyph, character) in (1..).zip(characters) {
        map.extend(longs([character, character, glyph]));
    }
    (3, 10, map)
}

/// One range in the older form for 16 bits.
fn range(start: u16, end: u16) -> Map {
    let head = [4, 32, 0, 4, 4, 1, 0];
    let (ends, starts) = ([end, 0xffff, 0], [start, 0xffff]);
    let (deltas, offsets) = ([1_u16.wrapping_sub(start), 1], [0, 0]);
    let map = head.into_iter().chain(ends).chain(starts);
    (3, 1, words(map.chain(deltas).chain(offsets)))
}

/// The map of an old Mac. What it does not know is its character 0, and here
/// that has a glyph too.
fn mac() -> Map {
    let mut map = words([0, 262, 0]);
    map.extend([7; 256]);
    (1, 0, map)
}

fn font(family: &str, maps: &[Map]) -> Vec<u8> {
    let mut cmap = words([0, u16::try_from(maps.len()).unwrap()]);
    let mut start = 4 + 8 * maps.len();
    for (platform, encoding, map) in maps {
        cmap.extend(words([*platform, *encoding]));
        cmap.extend(longs([u32::try_from(start).unwrap()]));
        start += map.len();
    }
    cmap.extend(maps.iter().flat_map(|(_, _, map)| map));

    let mut head = longs([0x1_0000, 0, 0, 0x5f0f_3cf5]);
    head.extend(words([0, 1000]));
    head.resize(54, 0);
    let mut hhea = longs([0x1_0000]);
    hhea.extend(words([800, 200_u16.wrapping_neg()]));
    hhea.resize(34, 0);
    hhea.extend(words([1]));
    let mut hmtx = words([500]);
    hmtx.resize(2 + 2 * usize::from(GLYPHS), 0);
    let mut maxp = longs([0x5000]);
    maxp.extend(words([GLYPHS]));

    let letters = words(family.encode_utf16());
    let length = u16::try_from(letters.len()).unwrap();
    // The family and the name for PostScript, both the same letters.
    let mut name = words([0, 2, 30]);
    for id in [1, 6] {
        name.extend(words([3, 1, 0x409, id, length, 0]));
    }
    name.extend(letters);

    let tables = [
        (b"cmap", cmap),
        (b"head", head),
        (b"hhea", hhea),
        (b"hmtx", hmtx),
        (b"maxp", maxp),
        (b"name", name),
    ];
    let mut file = longs([0x1_0000]);
    file.extend(words([6, 0, 0, 0]));
    let mut data = Vec::new();
    for (tag, table) in tables {
        file.extend(tag);
        let start = 12 + 16 * 6 + data.len();
        file.extend(longs(
            [0, start, table.len()].map(|n| u32::try_from(n).unwrap()),
        ));
        data.extend(table);
        data.resize(data.len().next_multiple_of(4), 0);
    }
    file.extend(data);
    file
}

/// These fonts and no others, and how to name them.
fn system<const N: usize>(fonts: [Vec<u8>; N]) -> (FontSystem, [ID; N]) {
    let mut fontdb = Database::new();
    for font in fonts {
        fontdb.load_font_data(font);
    }
    let ids: Vec<ID> = fontdb.faces().map(|face| face.id).collect();
    let system = FontSystem::new_with_locale_and_db("en-US".into(), fontdb);
    (system, ids.try_into().expect("every font is one face"))
}

/// The font wanted everywhere here.
fn letters() -> Vec<u8> {
    font("Letters", &[unicode((' '..='~').chain(['»']))])
}

/// The faces and glyphs of a text between two marks, which hold it together as
/// one word.
fn between(mark: char, text: &str, system: &mut FontSystem, attrs: &Attrs) -> Vec<(ID, u16)> {
    let line = format!("{mark}{text}{mark}");
    let shaped = ShapeLine::new(system, &line, &AttrsList::new(attrs), Shaping::Advanced, 4);
    let words: Vec<_> = shaped.spans.iter().flat_map(|span| &span.words).collect();
    assert_eq!(words.len(), 1, "{line} is one word");
    let start = mark.len_utf8();
    let inside = start..start + text.len();
    let glyphs = words[0].glyphs.iter();
    glyphs
        .filter(|glyph| inside.contains(&glyph.start))
        .map(|glyph| (glyph.font_id, glyph.glyph_id))
        .collect()
}

/// Some characters of every range in which faces are passed over.
fn some_of_all() -> Vec<char> {
    let ranges = [
        0x2010..=0x2010,
        0x2012..=0x2027,
        0x2190..=0x2199,
        0x2460..=0x24ff,
        0x2500..=0x27bf,
        0x3001..=0x3029,
        0x3030..=0x3030,
        0x3041..=0x3096,
        0x309d..=0x309e,
        0x30a1..=0x30ff,
        0x3105..=0x312f,
        0x3131..=0x3163,
        0x3200..=0x33ff,
        0x3400..=0x4dbf,
        0x4e00..=0x9fff,
        0xac00..=0xd7a3,
        0xe000..=0xf8ff,
        0xff01..=0xff5e,
        0xffe0..=0xffe6,
        0x1f300..=0x1f3fa,
        0x1f400..=0x1faff,
        0x20000..=0x2f7ff,
        0x2fa20..=0x3ffff_u32,
    ];
    let some = ranges.map(|range| {
        let step = (range.end() - range.start()) as usize / 40 + 1;
        range.step_by(step).filter_map(char::from_u32)
    });
    some.into_iter().flatten().collect()
}

/// Compare the way that passes over faces with the one that tries them all. That
/// is still there for a word with a character like », which may be joined. Before
/// each `fresh`th text nobody has read yet which characters the faces have. How
/// many were found and how many were not.
fn compare(system: &mut FontSystem, attrs: &Attrs, fresh: usize) -> (usize, usize) {
    let words = [
        "가",
        "각",
        "が",
        "ぱ",
        "ガ",
        "パ",
        "「海」",
        "（각。）",
        "がー",
        "……",
        "海々",
    ];
    let texts = some_of_all().into_iter().map(String::from);
    let (mut found, mut missing) = (0, 0);
    for (n, text) in texts.chain(words.map(String::from)).enumerate() {
        let every = between('»', &text, system, attrs);
        if n % fresh == 0 {
            system.db_mut();
        }
        for _ in 0..2 {
            assert_eq!(between('"', &text, system, attrs), every, "{text}");
            // From now on they are read, also where a name was enough.
            system.faces_with(&[]);
        }
        if every.iter().any(|(_, glyph)| *glyph == 0) {
            missing += 1;
        } else {
            found += 1;
        }
    }
    assert!(found > 0 && missing > 0, "it takes both");
    (found, missing)
}

#[test]
fn a_character_comes_from_the_same_face_as_if_all_were_tried() {
    let all = some_of_all();
    // Of seven characters in a row, those at one place. Some are nowhere.
    let part = |place| {
        let part = all.iter().enumerate().filter(move |(n, _)| n % 7 == place);
        part.map(|(_, character)| *character)
    };
    let parts = ('\u{1100}'..='\u{11c2}')
        .chain('ぁ'..='わ')
        .chain('ァ'..='ワ');
    let voiced = |c: &char| "がざだばぱガザダバパ".contains(*c);
    let parts = parts.filter(|c| !voiced(c)).chain(['\u{3099}', '\u{309a}']);
    let (mut system, _) = system([
        letters(),
        // Of a name only the first face is tried before all others.
        font("Noto Sans CJK SC", &[unicode(part(0))]),
        font("Noto Sans CJK SC", &[unicode(part(1))]),
        font("Last", &[unicode(part(0).chain(part(2)).chain(part(3)))]),
        font("Noto Sans", &[unicode(part(1).chain(part(2)))]),
        font("Parts", &[unicode(parts)]),
    ]);
    compare(
        &mut system,
        &Attrs::new().family(Family::Name("Letters")),
        1,
    );
}

/// The fonts of the system alone, with each folder in AI_TEST_FONTS, and with
/// all of them, where one can hide another.
fn real_fonts() -> Vec<(String, Database)> {
    let folders = std::env::var_os("AI_TEST_FONTS").map(|folder| {
        let entries = std::fs::read_dir(folder).unwrap();
        let mut folders: Vec<PathBuf> = entries.map(|entry| entry.unwrap().path()).collect();
        folders.retain(|path| path.is_dir());
        folders.sort();
        folders
    });
    let folders = folders.unwrap_or_default();
    let name = |folder: &PathBuf| folder.file_name().unwrap().to_string_lossy().into_owned();
    let mut sets = vec![("the system alone".to_owned(), Vec::new())];
    sets.extend(folders.iter().map(|folder| (name(folder), vec![folder])));
    if folders.len() > 1 {
        sets.push(("all of them".to_owned(), folders.iter().collect()));
    }
    let load = |(name, folders): (String, Vec<&PathBuf>)| {
        let mut fontdb = Database::new();
        fontdb.load_system_fonts();
        for folder in folders {
            fontdb.load_fonts_dir(folder);
        }
        (format!("{name}, {} faces", fontdb.len()), fontdb)
    };
    sets.into_iter().map(load).collect()
}

#[test]
#[ignore = "takes long: tries every font of the system, and of AI_TEST_FONTS, for each character"]
fn a_character_comes_from_the_same_face_with_real_fonts() {
    for (name, fontdb) in real_fonts() {
        let mut system = FontSystem::new_with_locale_and_db("en-US".into(), fontdb);
        // Many families have no face of the one in the middle, so that not even
        // Noto Sans CJK is found by its name.
        for weight in [Weight::NORMAL, Weight::SEMIBOLD, Weight::BOLD] {
            let family = Family::Name("DejaVu Sans Mono");
            let attrs = Attrs::new().family(family).weight(weight);
            let (found, missing) = compare(&mut system, &attrs, 8);
            println!("{name}, {}: {found} found, {missing} missing", weight.0);
        }
    }
}

#[test]
fn a_syllable_and_a_voiced_kana_come_from_a_font_with_their_parts() {
    let attrs = Attrs::new().family(Family::Name("Letters"));
    let parts = unicode(['\u{1100}', '\u{1161}', '\u{11a8}', 'か', '\u{3099}']);
    let (mut system, [_, parts]) = system([letters(), font("Parts", &[parts])]);
    for (text, glyphs) in [("가", 2), ("각", 3), ("が", 2)] {
        let shaped = between('"', text, &mut system, &attrs);
        assert_eq!(shaped.len(), glyphs, "{text}");
        let is_there = |(id, glyph): &(ID, u16)| *id == parts && *glyph != 0;
        assert!(shaped.iter().all(is_there), "{text}: {shaped:?}");
    }
}

#[test]
fn a_face_is_asked_for_what_it_may_have() {
    let (mut system, [letters, han, only_mac, mac_too]) = system([
        letters(),
        font("Han", &[range(0x6d77, 0x6d80)]),
        font("Only Mac", &[mac()]),
        font("Mac too", &[mac(), unicode(['海'])]),
    ]);
    let mut faces = |characters: &[char]| system.faces_with(characters);
    // A Mac map alone has a glyph for everything.
    assert_eq!(faces(&['海']), [han, only_mac, mac_too]);
    assert_eq!(faces(&['\u{6d80}']), [han, only_mac]);
    assert_eq!(faces(&['\u{6d81}']), [only_mac]);
    assert_eq!(faces(&['a']), [letters, only_mac]);
    assert_eq!(faces(&['a', '海']), [letters, han, only_mac, mac_too]);

    let attrs = Attrs::new().family(Family::Name("Letters"));
    assert_eq!(between('"', "각", &mut system, &attrs), [(only_mac, 7)]);
}

/// Up to eight faces are looked for in another way than more of them.
#[test]
fn a_character_that_many_faces_have_comes_from_the_first_of_them() {
    let attrs = Attrs::new().family(Family::Name("Letters"));
    for count in [1, 8, 9, 20] {
        let mut fontdb = Database::new();
        fontdb.load_font_data(letters());
        fontdb.load_font_data(font("Without", &[unicode(['か'])]));
        for _ in 0..count {
            fontdb.load_font_data(font("Han", &[unicode(['か', '海'])]));
        }
        let ids: Vec<ID> = fontdb.faces().map(|face| face.id).collect();
        let mut system = FontSystem::new_with_locale_and_db("en-US".into(), fontdb);
        assert_eq!(system.faces_with(&['海']), ids[2..], "{count} faces");
        for mark in ['»', '"'] {
            let found = between(mark, "海", &mut system, &attrs);
            assert_eq!(found, [(ids[2], 2)], "{count} faces");
        }
    }
}

/// A font from a file is only opened to stay once it is tried.
#[test]
fn a_font_without_the_character_is_not_even_loaded() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("other.ttf");
    std::fs::write(&file, font("Other", &[unicode(['か'])])).unwrap();
    let mut fontdb = Database::new();
    fontdb.load_font_data(letters());
    fontdb.load_font_file(&file).unwrap();
    let ids: Vec<ID> = fontdb.faces().map(|face| face.id).collect();
    let mut system = FontSystem::new_with_locale_and_db("en-US".into(), fontdb);
    let attrs = Attrs::new().family(Family::Name("Letters"));

    for _ in 0..2 {
        assert_eq!(between('"', "海", &mut system, &attrs), [(ids[0], 0)]);
        let source = &system.db().face(ids[1]).unwrap().source;
        assert!(matches!(source, Source::File(_)), "passed over");
    }
    // The way of the release tries it, for nothing.
    assert_eq!(between('»', "海", &mut system, &attrs), [(ids[0], 0)]);
    let source = &system.db().face(ids[1]).unwrap().source;
    assert!(matches!(source, Source::SharedFile(..)), "tried");
}

#[test]
fn a_font_that_is_added_later_is_found() {
    let attrs = Attrs::new().family(Family::Name("Letters"));
    let (mut system, [letters]) = system([letters()]);
    assert_eq!(between('"', "海", &mut system, &attrs), [(letters, 0)]);
    assert!(system.faces_with(&['海']).is_empty());
    for name in ["Han", "Noto Sans CJK SC"] {
        let han = font(name, &[range(0x6d77, 0x6d80)]);
        system.db_mut().load_font_data(han);
    }
    let han = system.faces_with(&['海']);
    assert_eq!(han.len(), 2);
    // The last one has the name that is looked for first, also after a time when
    // no font had it.
    assert_eq!(between('"', "海", &mut system, &attrs), [(han[1], 1)]);
}
