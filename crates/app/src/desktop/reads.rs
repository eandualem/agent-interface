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
