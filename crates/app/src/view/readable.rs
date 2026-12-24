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

/// The light of white in whole numbers, and what WCAG adds to both sides of a
/// contrast.
const WHITE: f32 = (1_u32 << 28) as f32;
const REST: f32 = 0.05 * WHITE;
/// The last place in the tables from light back to a byte.
const LAST: usize = 4095;

struct Light {
    /// What each byte of red, green and blue adds to a colour's luminance.
    whole: [[u32; 256]; 3],
    /// The light of a byte, up to 1.
    linear: [f32; 256],
    /// The largest byte with no more light than each place, and the smallest
    /// with no less.
    down: [u8; LAST + 1],
    up: [u8; LAST + 1],
}

static LIGHT: LazyLock<Light> = LazyLock::new(|| {
    let light = |[r, g, b]: [f32; 3]| luminance(Rgba { r, g, b, a: 1.0 });
    let linear: [f32; 256] = array::from_fn(|byte| light([byte as f32 / 255.0; 3]));
    let place = |place: usize| place as f32 / LAST as f32;
    Light {
        whole: array::from_fn(|channel| {
            array::from_fn(|byte| {
                let mut parts = [0.0; 3];
                parts[channel] = byte as f32 / 255.0;
                (light(parts) * WHITE) as u32
            })
        }),
        linear,
        down: array::from_fn(|at| {
            linear
                .partition_point(|light| *light <= place(at))
                .saturating_sub(1) as u8
        }),
        up: array::from_fn(|at| linear.partition_point(|light| *light < place(at)).min(255) as u8),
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
/// contrast; else moved toward black or white, whichever reads better there,
/// until it has, and opaque.
pub fn readable(text: Rgba, ground: Rgba, least: f32, sum: u32) -> Rgba {
    let table = &*LIGHT;
    let light = |[r, g, b]: [u8; 3]| {
        table.whole[0][usize::from(r)]
            + table.whole[1][usize::from(g)]
            + table.whole[2][usize::from(b)]
    };
    let from = seen(text, ground);
    let over = light(from) as f32 + REST;
    let under = light(seen(ground, ground)) as f32 + REST;
    if over.max(under) >= least * over.min(under) {
        return text;
    }
    let lighter = under * under < 1.05 * 0.05 * WHITE * WHITE;
    let to = if !lighter {
        // Contrast is linear in light: what is left of it, by one factor.
        let left = ((under / least - REST) / (over - REST)).max(0.0);
        from.map(|part| {
            let light = table.linear[usize::from(part)] * left;
            table.down[((light * LAST as f32) as usize).min(LAST)]
        })
    } else if sum == trial::DIRECT {
        let way = (least * under - over) / (1.05 * WHITE - over);
        from.map(|part| {
            let light = table.linear[usize::from(part)];
            let exact = (light + (1.0 - light) * way) * LAST as f32;
            let below = exact as usize;
            table.up[(below + usize::from((below as f32) < exact)).min(LAST)]
        })
    } else {
        let needed = (least * under - REST) as u32;
        let short = |to| light(to) <= needed;
        if sum == trial::COARSE {
            lighter_by_steps::<3>(from, short)
        } else {
            lighter_by_steps::<4>(from, short)
        }
    };
    let [r, g, b] = to.map(|part| f32::from(part) / 255.0);
    Rgba { r, g, b, a: 1.0 }
}

/// `from` by the fewest steps toward white that are not `short`: 64 steps in
/// all with three `ROUNDS`, 256 with four. Each round asks at the quarters of
/// what is left: its three questions do not wait for each other.
fn lighter_by_steps<const ROUNDS: i32>(from: [u8; 3], short: impl Fn([u8; 3]) -> bool) -> [u8; 3] {
    let bits = 2 * ROUNDS;
    let moved = |step: i32| {
        from.map(|part| {
            let part = i32::from(part);
            (part + (((255 - part) * step + (1 << (bits - 1))) >> bits)) as u8
        })
    };
    let mut last = 0_i32;
    for round in (0..ROUNDS).rev() {
        let size = 1_i32 << (2 * round);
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

/// For a trial only: which sum the grid takes. READABLE is off,
/// fine, coarse or direct.
pub mod trial {
    use std::sync::LazyLock;
    use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

    pub const OFF: u32 = 0;
    /// By one factor toward black, by 256 steps toward white.
    pub const FINE: u32 = 1;
    /// The same with 64 steps.
    pub const COARSE: u32 = 2;
    /// By one factor both ways.
    pub const DIRECT: u32 = 3;

    static SUM: LazyLock<AtomicU32> = LazyLock::new(|| {
        AtomicU32::new(match std::env::var("READABLE").as_deref() {
            Ok("off") => OFF,
            Ok("coarse") => COARSE,
            Ok("direct") => DIRECT,
            _ => FINE,
        })
    });

    pub fn sum() -> u32 {
        SUM.load(Relaxed)
    }

    #[cfg(test)]
    pub fn set(sum: u32) {
        SUM.store(sum, Relaxed);
    }
}

#[cfg(test)]
mod tests;
