//! Measuring only, not to land: what it would cost to give every text in the
//! terminal a least contrast with its ground. Only the arithmetic, without the
//! grid; the contrast is WCAG's, as `reads::contrast` in the app has it.

use std::{collections::HashMap, hint::black_box, time::Instant};

type Colour = [f32; 3];
/// What a memo finds a colour by: the text, its ground and the attributes.
type Key = (u32, u32, u8);

const LEAST: f32 = 4.5;
/// Dark's own ground.
const GROUND: u32 = 0x18_191d;
const CALLS: usize = 1 << 17;

fn colour(hex: u32) -> Colour {
    [16, 8, 0].map(|shift| ((hex >> shift) & 0xff) as f32 / 255.0)
}

fn luminance(colour: Colour) -> f32 {
    let channel = |c: f32| {
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(colour[0]) + 0.7152 * channel(colour[1]) + 0.0722 * channel(colour[2])
}

/// The contrast of two luminances.
fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// `text` as it is where it has the `least` contrast on `ground`, else moved
/// toward black or white, whichever reads better there, as far as it needs.
fn rule(text: Colour, ground: Colour, least: f32) -> Colour {
    let under = luminance(ground);
    if contrast(luminance(text), under) >= least {
        return text;
    }
    let end: f32 = if contrast(0.0, under) > contrast(1.0, under) {
        0.0
    } else {
        1.0
    };
    let moved = |by: f32| -> Colour { text.map(|part| part + (end - part) * by) };
    let (mut short, mut enough) = (0.0_f32, 1.0_f32);
    for _ in 0..12 {
        let middle = (short + enough) / 2.0;
        if contrast(luminance(moved(middle)), under) >= least {
            enough = middle;
        } else {
            short = middle;
        }
    }
    moved(enough)
}

/// `count` texts, all different, that do read on the ground or do not.
fn texts(read: bool, count: usize) -> Vec<u32> {
    let under = luminance(colour(GROUND));
    // An odd factor gives each of the 24-bit colours once, well mixed.
    let mixed = (0..1_u32 << 24).map(|n| n.wrapping_mul(0x9e_3779) & 0xff_ffff);
    let texts = mixed.filter(|hex| (contrast(luminance(colour(*hex)), under) >= LEAST) == read);
    let texts: Vec<_> = texts.take(count).collect();
    assert_eq!(texts.len(), count);
    texts
}

/// Nanoseconds for one of the `calls` that `run` makes: the median of ten runs
/// after two to warm up.
fn median(calls: usize, mut run: impl FnMut()) -> f64 {
    let mut took = [0.0; 12].map(|_: f64| {
        let begin = Instant::now();
        run();
        begin.elapsed().as_nanos() as f64 / calls as f64
    });
    let took = &mut took[2..];
    took.sort_by(f64::total_cmp);
    (took[4] + took[5]) / 2.0
}

/// The rule for each of `texts`, over and over until there were `calls`.
fn drawn(texts: &[u32], calls: usize) -> f64 {
    let (texts, ground): (Vec<_>, _) = (
        texts.iter().map(|hex| colour(*hex)).collect(),
        colour(GROUND),
    );
    median(calls, || {
        for text in texts.iter().cycle().take(calls) {
            black_box(rule(black_box(*text), black_box(ground), LEAST));
        }
    })
}

fn main() {
    assert!(!cfg!(debug_assertions), "measure a release build");
    let (reads, short) = (texts(true, 19_200), texts(false, 19_200));
    for hex in &short {
        let moved = luminance(rule(colour(*hex), colour(GROUND), LEAST));
        assert!(
            contrast(moved, luminance(colour(GROUND))) >= LEAST,
            "{hex:06x}"
        );
    }

    let keys: Vec<Key> = short[..64].iter().map(|text| (*text, GROUND, 0)).collect();
    let value = |key: &Key| rule(colour(key.0), colour(key.1), LEAST);
    let memo: HashMap<Key, Colour> = keys.iter().map(|key| (*key, value(key))).collect();
    let loop_alone = median(CALLS, || {
        for key in keys.iter().cycle().take(CALLS) {
            black_box(black_box(*key));
        }
    });
    let in_map = median(CALLS, || {
        for key in keys.iter().cycle().take(CALLS) {
            black_box(memo.get(&black_box(*key)).copied());
        }
    });
    let last = Some((keys[0], value(&keys[0])));
    let in_last = median(CALLS, || {
        for _ in 0..CALLS {
            let key = black_box(keys[0]);
            let found = black_box(&last).filter(|(held, _)| *held == key);
            black_box(found.map_or_else(|| value(&key), |(_, colour)| colour));
        }
    });
    println!("case\tns for each call");
    println!("the loop alone, in each of these\t{loop_alone:.2}");
    println!(
        "1 it reads already, no memo\t{:.1}",
        drawn(&reads[..64], CALLS)
    );
    println!(
        "2 it has to be moved, no memo\t{:.1}",
        drawn(&short[..64], CALLS)
    );
    println!("3 found in a HashMap of 64\t{in_map:.2}");
    println!("4 found as the last one\t{in_last:.2}");

    println!(
        "\na whole screen of 240x80, the rule alone\tµs if all read\tµs if all have to be moved"
    );
    for (what, runs) in [
        ("5 runs a row, 400", 400),
        ("a colour in every cell, 19200", 19_200),
    ] {
        let [all_read, all_moved] =
            [&reads, &short].map(|texts| drawn(&texts[..runs], runs) * runs as f64 / 1000.0);
        println!("{what}\t{all_read:.1}\t{all_moved:.1}");
    }
}
