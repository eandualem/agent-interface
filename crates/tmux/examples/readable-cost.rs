//! Measuring only, not to land: what it costs to give every text in the
//! terminal a least contrast with its ground, by the first sum and by cheaper
//! ones. Only the arithmetic, without the grid. The contrast is WCAG's, as
//! `reads::contrast` in the app has it.

use std::{array, hint::black_box, sync::LazyLock, time::Instant};

/// As gpui has it, and as the grid hands a colour over.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Rgba {
    r: f32,
    g: f32,
    b: f32,
    a: f32,
}

type Rule = fn(Rgba, Rgba, f32) -> Rgba;

const LEAST: f32 = 4.5;
/// Dark's own ground, and Light's.
const DARK: u32 = 0x18_191d;
const LIGHT: u32 = 0xf8_f7f4;
/// A screen of 240x80.
const CELLS: usize = 19_200;

fn rgb([r, g, b]: [u8; 3]) -> Rgba {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
}

fn colour(hex: u32) -> Rgba {
    rgb([16, 8, 0].map(|shift| (hex >> shift) as u8))
}

fn linear(c: f32) -> f32 {
    if c <= 0.039_28 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn luminance(colour: Rgba) -> f32 {
    0.2126 * linear(colour.r) + 0.7152 * linear(colour.g) + 0.0722 * linear(colour.b)
}

/// The contrast of two luminances.
fn contrast(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The first sum: the powers each time, twelve halvings of the way.
fn powers(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    let under = luminance(ground);
    if contrast(luminance(text), under) >= least {
        return text;
    }
    let end: f32 = if contrast(0.0, under) > contrast(1.0, under) {
        0.0
    } else {
        1.0
    };
    let moved = |by: f32| {
        let part = |part: f32| part + (end - part) * by;
        Rgba {
            r: part(text.r),
            g: part(text.g),
            b: part(text.b),
            a: 1.0,
        }
    };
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

const SHARES: [f32; 3] = [0.2126, 0.7152, 0.0722];

/// What each byte of red, green and blue adds to a colour's luminance.
static PARTS: LazyLock<[[f32; 256]; 3]> = LazyLock::new(|| {
    SHARES.map(|share| array::from_fn(|byte| share * linear(byte as f32 / 255.0)))
});

/// The same in whole numbers, of which `ONE` is white.
static WHOLE: LazyLock<[[u32; 256]; 3]> =
    LazyLock::new(|| PARTS.map(|parts| parts.map(|part| (part * ONE) as u32)));
const ONE: f32 = (1 << 28) as f32;

fn bytes(colour: Rgba) -> [u8; 3] {
    [colour.r, colour.g, colour.b].map(|part| (part * 255.0 + 0.5) as u8)
}

/// `text` the `step`th of 256 steps on its way to `end`, in whole bytes.
fn moved(text: [u8; 3], end: i32, step: i32) -> [u8; 3] {
    text.map(|part| {
        let part = i32::from(part);
        (part + (((end - part) * step + 128) >> 8)) as u8
    })
}

/// The first of the 256 steps that is not `short`, by eight halvings.
fn by_halves(short: impl Fn(i32) -> bool) -> i32 {
    let mut most = 0_i32;
    for size in [128_i32, 64, 32, 16, 8, 4, 2, 1] {
        most += size * i32::from(short(most + size));
    }
    most + 1
}

/// The same by four rounds of three questions that do not wait for each other.
fn by_quarters(short: impl Fn(i32) -> bool) -> i32 {
    let mut most = 0_i32;
    for size in [64_i32, 16, 4, 1] {
        let further = (1..=3_i32).filter(|&n| short(most + n * size)).count();
        most += size * further as i32;
    }
    most + 1
}

fn table<const QUARTERS: bool>(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    let parts = &*PARTS;
    let light = |[r, g, b]: [u8; 3]| {
        parts[0][usize::from(r)] + parts[1][usize::from(g)] + parts[2][usize::from(b)] + 0.05
    };
    let (from, under) = (bytes(text), light(bytes(ground)));
    let seen = light(from);
    if seen.max(under) >= least * seen.min(under) {
        return text;
    }
    // White reads better than black on a ground darker than this.
    let lighter = under * under < 1.05 * 0.05;
    let (end, need) = if lighter {
        (255, least * under)
    } else {
        (0, under / least)
    };
    let short = |step| {
        let light = light(moved(from, end, step));
        if lighter { light < need } else { light > need }
    };
    let first = if QUARTERS {
        by_quarters(short)
    } else {
        by_halves(short)
    };
    rgb(moved(from, end, first))
}

/// Quarters over the table of whole numbers.
fn whole_quarters(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    const REST: f32 = 0.05 * ONE;
    let parts = &*WHOLE;
    let light = |[r, g, b]: [u8; 3]| {
        parts[0][usize::from(r)] + parts[1][usize::from(g)] + parts[2][usize::from(b)]
    };
    let (from, under) = (bytes(text), light(bytes(ground)) as f32 + REST);
    let seen = light(from) as f32 + REST;
    if seen.max(under) >= least * seen.min(under) {
        return text;
    }
    let lighter = under * under < 1.05 * 0.05 * ONE * ONE;
    let (end, need) = if lighter {
        (255, (least * under - REST) as u32)
    } else {
        (0, (under / least - REST) as u32)
    };
    let first = by_quarters(|step| {
        let light = light(moved(from, end, step));
        if lighter { light <= need } else { light > need }
    });
    rgb(moved(from, end, first))
}

/// Every step in turn, to hold the others against.
fn one_by_one(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    let under = luminance(ground);
    let end = if contrast(0.0, under) > contrast(1.0, under) {
        0
    } else {
        255
    };
    (0..=256)
        .map(|step| rgb(moved(bytes(text), end, step)))
        .find(|step| contrast(luminance(*step), under) >= least)
        .unwrap_or(rgb([end as u8; 3]))
}

/// All 24-bit colours, each once, well mixed: an odd factor does that.
fn mixed(from: u32) -> impl Iterator<Item = Rgba> {
    (from..1_u32 << 24).map(|n| colour(n.wrapping_mul(0x9e_3779) & 0xff_ffff))
}

/// A screen of cells, all different, whose text reads on its ground or does
/// not. Without a `ground` each cell has one of its own.
fn cells(read: bool, ground: Option<u32>) -> Vec<(Rgba, Rgba)> {
    let grounds = mixed(7_000_000).map(|own| ground.map_or(own, colour));
    let cells: Vec<_> = mixed(1)
        .zip(grounds)
        .filter(|(text, ground)| (contrast(luminance(*text), luminance(*ground)) >= LEAST) == read)
        .take(CELLS)
        .collect();
    assert_eq!(cells.len(), CELLS);
    cells
}

/// Nanoseconds for a cell: the median of twenty screens after four to warm up.
/// With `wait` a cell's sum begins only when the one before it has ended.
fn drawn(rule: Rule, cells: &[(Rgba, Rgba)], wait: bool) -> f64 {
    let rule = black_box(rule);
    let mut took = [0.0; 24].map(|_: f64| {
        let mut before = 0.0_f32;
        let begin = Instant::now();
        for (text, ground) in cells {
            let mut text = black_box(*text);
            if wait {
                text.r += before * 0.0;
            }
            before = black_box(rule(text, black_box(*ground), LEAST)).r;
        }
        begin.elapsed().as_nanos() as f64 / cells.len() as f64
    });
    let took = &mut took[4..];
    took.sort_by(f64::total_cmp);
    (took[9] + took[10]) / 2.0
}

fn main() {
    assert!(!cfg!(debug_assertions), "measure a release build");
    let machine = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let model = machine.lines().find(|line| line.starts_with("model name"));
    println!("{}", model.unwrap_or("no model name"));

    let screens = [
        ("all read, on Dark's ground", cells(true, Some(DARK))),
        (
            "all moved lighter, on Dark's ground",
            cells(false, Some(DARK)),
        ),
        (
            "all moved darker, on Light's ground",
            cells(false, Some(LIGHT)),
        ),
        ("all moved, each on a ground of its own", cells(false, None)),
    ];
    let rules: [(&str, Rule); 4] = [
        ("the first sum, powers", powers),
        ("table, 8 halvings", table::<false>),
        ("table, 4 rounds of 3", table::<true>),
        ("whole numbers, 4 rounds of 3", whole_quarters),
    ];

    // The cheaper sums give the very step that asking for every one gives.
    for (name, rule) in &rules[1..] {
        for (what, cells) in &screens {
            let others = cells
                .iter()
                .filter(|(text, ground)| {
                    rule(*text, *ground, LEAST) != one_by_one(*text, *ground, LEAST)
                })
                .count();
            println!("{name}, {what}: {others} of {CELLS} differ from step by step");
        }
    }

    println!(
        "\nrule | screen | ns a cell | ns a cell, one after the other | ms for {CELLS} cells, one after the other"
    );
    for (name, rule) in rules {
        for (what, cells) in &screens {
            let (free, waiting) = (drawn(rule, cells, false), drawn(rule, cells, true));
            let screen = waiting * CELLS as f64 / 1e6;
            println!("{name} | {what} | {free:.1} | {waiting:.1} | {screen:.3}");
        }
    }
}
