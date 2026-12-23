//! Whether a colour can be read on another, and the step of it that can.

use gpui::Rgba;

use super::{components::mix, design::byte_exact};

pub fn luminance(colour: Rgba) -> f32 {
    let channel = |c: f32| {
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(colour.r) + 0.7152 * channel(colour.g) + 0.0722 * channel(colour.b)
}

/// The WCAG contrast ratio of two opaque colours.
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// How far apart two colours look, in hundredths of OKLab's unit.
pub fn distance(one: Rgba, other: Rgba) -> f32 {
    let lab = |colour: Rgba| {
        let [r, g, b] = [colour.r, colour.g, colour.b].map(|c| {
            if c <= 0.040_45 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        });
        let l = (0.412_221_5 * r + 0.536_332_5 * g + 0.051_446 * b).cbrt();
        let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_397 * b).cbrt();
        let s = (0.088_302_5 * r + 0.281_718_8 * g + 0.629_978_7 * b).cbrt();
        [
            0.210_454_3 * l + 0.793_617_8 * m - 0.004_072 * s,
            1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
            0.025_904 * l + 0.782_771_8 * m - 0.808_675_8 * s,
        ]
    };
    let (one, other) = (lab(one), lab(other));
    let square = |at: usize| (one[at] - other[at]).powi(2);
    100.0 * (square(0) + square(1) + square(2)).sqrt()
}

/// The first step of `words` toward `end`, a hundredth of the way at a time,
/// that has on every one of `grounds` the contrast named beside it; `end`
/// where none has.
pub fn step_that_reads(words: Rgba, end: Rgba, grounds: &[(Rgba, f32)]) -> Rgba {
    // Checked as the theme gets them: in whole bytes, as `to_hex` writes.
    (0..=100u8)
        .map(|percent| byte_exact(mix(words, end, f32::from(percent) / 100.0)))
        .find(|step| {
            grounds
                .iter()
                .all(|(ground, least)| contrast(*step, *ground) >= *least)
        })
        .unwrap_or(end)
}
