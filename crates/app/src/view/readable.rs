//! The least contrast a cell's text has with its own ground.
//!
//! A program picks its colours for the ground it believes it is on, and a
//! theme's sixteen are not all made to be read. So the grid asks here, for
//! each run of text in one style, for a colour that reads.

use std::{array, sync::LazyLock};

use gpui::Rgba;

use crate::desktop::reads::luminance;

/// What the contrast of text is at least, as WCAG counts it.
pub const TEXT: f32 = 4.5;
/// The same of text a program asks to be drawn dim: enough to read it, and
/// little enough that it stays weaker than the text around it.
pub const DIM: f32 = 3.0;

/// The light of white in whole numbers, which add up faster, and what WCAG
/// adds to both sides of a contrast.
const WHITE: f32 = (1_u32 << 28) as f32;
const REST: f32 = 0.05 * WHITE;
/// The last place in the table from light back to a byte.
const LAST: usize = 4095;

/// Look-ups in place of the powers between a byte and its light: those are too
/// slow for a screen whose every cell has a new colour.
struct Light {
    /// What each byte of red, green and blue adds to a colour's luminance.
    parts: [[u32; 256]; 3],
    /// The light of each byte, up to 1.
    bytes: [f32; 256],
    /// The largest byte with no more light than each place has.
    down: [u8; LAST + 1],
}

static LIGHT: LazyLock<Light> = LazyLock::new(|| {
    let light = |[r, g, b]: [f32; 3]| luminance(Rgba { r, g, b, a: 1.0 });
    let bytes: [f32; 256] = array::from_fn(|byte| light([byte as f32 / 255.0; 3]));
    Light {
        parts: array::from_fn(|channel| {
            array::from_fn(|byte| {
                let mut parts = [0.0; 3];
                parts[channel] = byte as f32 / 255.0;
                (light(parts) * WHITE) as u32
            })
        }),
        bytes,
        down: array::from_fn(|place| {
            let most = place as f32 / LAST as f32;
            // The first byte has no light at all, so there is always one.
            (bytes.partition_point(|light| *light <= most) - 1) as u8
        }),
    }
});

/// Whether a cell's `text` is a piece of a drawing and nothing to read: lines
/// and blocks, Powerline's signs, and the blocks of old computers. A frame or
/// a picture is made of these, and of the very colours its program chose.
pub fn is_drawing(text: &str) -> bool {
    matches!(
        text.chars().next(),
        Some('\u{2500}'..='\u{259f}' | '\u{e0a0}'..='\u{e0d7}' | '\u{1fb00}'..='\u{1fbff}')
    )
}

/// `text` as it is where what is seen of it on `ground` has the `least`
/// contrast. Else it goes toward black or white, whichever reads better there,
/// just as far as it needs for that contrast, and is opaque.
pub fn readable(text: Rgba, ground: Rgba, least: f32) -> Rgba {
    let table = &*LIGHT;
    let light = |[r, g, b]: [u8; 3]| {
        table.parts[0][usize::from(r)]
            + table.parts[1][usize::from(g)]
            + table.parts[2][usize::from(b)]
    };
    let from = seen(text, ground);
    let over = light(from) as f32 + REST;
    let under = light(seen(ground, ground)) as f32 + REST;
    if over.max(under) >= least * over.min(under) {
        return text;
    }
    // White reads better on a ground with less light than this, and black on
    // one with more.
    let to = if under * under < (WHITE + REST) * REST {
        let needed = (least * under - REST) as u32;
        lighter(from, |to| light(to) <= needed)
    } else {
        // The colour keeps its hue with the same share of each part's light.
        let share = ((under / least - REST) / (over - REST)).max(0.0);
        from.map(|part| {
            let place = table.bytes[usize::from(part)] * share * LAST as f32;
            table.down[(place as usize).min(LAST)]
        })
    };
    let [r, g, b] = to.map(|part| f32::from(part) / 255.0);
    Rgba { r, g, b, a: 1.0 }
}

/// `from` by the fewest of 256 steps toward white that are not too `short`. A
/// share of the light, as toward black, would take the hue out of it.
fn lighter(from: [u8; 3], short: impl Fn([u8; 3]) -> bool) -> [u8; 3] {
    let moved = |step: i32| {
        from.map(|part| {
            let part = i32::from(part);
            (part + (((255 - part) * step + 128) >> 8)) as u8
        })
    };
    // The last step that is too short, by quarters of what is left: the three
    // questions of a round do not wait for each other, as halvings would.
    let mut last = 0_i32;
    for size in [64_i32, 16, 4, 1] {
        let further = (1..=3_i32)
            .filter(|&n| short(moved(last + n * size)))
            .count();
        last += size * further as i32;
    }
    moved(last + 1)
}

/// What is seen of `text` on an opaque `ground`, in the bytes of the screen.
fn seen(text: Rgba, ground: Rgba) -> [u8; 3] {
    [(text.r, ground.r), (text.g, ground.g), (text.b, ground.b)]
        .map(|(text_part, part)| ((part + (text_part - part) * text.a) * 255.0 + 0.5) as u8)
}

/// For a trial only: the constant for plain or `dim` text, as the run sets it.
pub fn trial(dim: bool) -> f32 {
    static LEAST: LazyLock<[f32; 2]> = LazyLock::new(|| {
        let set = std::env::var("READABLE").ok();
        let set = set.as_deref().and_then(|set| set.split_once(','));
        set.map_or([TEXT, DIM], |(text, dim)| {
            [text, dim].map(|least| least.parse::<f32>().expect(least))
        })
    });
    LEAST[usize::from(dim)]
}

#[cfg(test)]
mod tests;
