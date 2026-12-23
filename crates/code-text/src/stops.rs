//! Where a cursor can stand in one shaped piece of a line.
//!
//! Shaped text answers in glyphs, and one character can be several glyphs or
//! come from another font than its neighbours. So the places are taken from
//! the text, one before each whole character and one at the end, and only
//! where each stands comes from the shaping. A click, the cursor, a selection
//! and a wash behind words all read the same list and so agree.

use unicode_segmentation::UnicodeSegmentation;

/// The places of one piece, in the order of its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Stops(Vec<Stop>);

#[derive(Clone, Copy, Debug, PartialEq)]
struct Stop {
    byte: usize,
    x: f32,
}

impl Stops {
    /// The places of `text`, shaped `width` wide. `x` tells where the shaped
    /// text has a byte that starts a character.
    pub fn of(text: &str, width: f32, x: impl Fn(usize) -> f32) -> Self {
        let mut stops: Vec<Stop> = text
            .grapheme_indices(true)
            .map(|(byte, _)| Stop { byte, x: x(byte) })
            .collect();
        stops.push(Stop {
            byte: text.len(),
            x: width,
        });
        Self(stops)
    }

    /// The byte of the place nearest to `x`. Of two that are equally near,
    /// the later one: past a mark that takes no room.
    pub fn byte_at(&self, x: f32) -> usize {
        // Not a binary search: text that runs from the right is not in order.
        let mut nearest = self.0[0];
        for stop in &self.0 {
            if (stop.x - x).abs() <= (nearest.x - x).abs() {
                nearest = *stop;
            }
        }
        nearest.byte
    }

    /// Where a byte stands. One inside a character stands at its start.
    pub fn x_of(&self, byte: usize) -> f32 {
        let after = self.0.partition_point(|stop| stop.byte <= byte);
        self.0[after.max(1) - 1].x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shaped with each character as wide as told, whatever a grid would say.
    fn shaped(parts: &[(&str, f32)]) -> (String, Stops, Vec<(usize, f32)>) {
        let (mut text, mut x, mut places) = (String::new(), 0.0, Vec::new());
        for (part, width) in parts {
            places.push((text.len(), x));
            text.push_str(part);
            x += width;
        }
        places.push((text.len(), x));
        let stops = Stops::of(&text, x, |byte| {
            let place = places.iter().find(|place| place.0 == byte);
            place.expect("only whole characters are asked for").1
        });
        (text, stops, places)
    }

    #[test]
    fn a_click_and_the_cursor_agree_on_every_character() {
        for parts in [
            &[("A", 7.5), ("界", 12.5), ("B", 7.5)][..],
            &[("A", 7.5), ("👩‍💻", 16.0), ("B", 7.5)],
            &[("A", 7.5), ("👩‍💻", 16.0)],
            &[("A", 7.5), ("\u{2209}\u{20d2}", 9.0), ("B", 7.5)],
            &[("A", 7.5), ("कि", 11.0), ("B", 7.5)],
            &[("A", 7.5), ("\t", 22.5), ("界", 12.5)],
        ] {
            let (text, stops, places) = shaped(parts);
            for (byte, x) in &places {
                assert_eq!(stops.x_of(*byte), *x, "{text:?}");
                assert_eq!(stops.byte_at(*x), *byte, "{text:?}");
            }
            for pair in places.windows(2) {
                let ((start, left), (end, right)) = (pair[0], pair[1]);
                let width = right - left;
                assert_eq!(stops.byte_at(left + width * 0.4), start, "{text:?}");
                assert_eq!(stops.byte_at(left + width * 0.6), end, "{text:?}");
                for inside in start..end {
                    assert_eq!(stops.x_of(inside), left, "{text:?}");
                }
            }
            assert_eq!(stops.byte_at(-5.0), 0);
            assert_eq!(stops.byte_at(1e6), text.len());
        }
    }

    #[test]
    fn nothing_and_a_mark_without_width() {
        let empty = Stops::of("", 0.0, |_| 0.0);
        assert_eq!((empty.byte_at(3.0), empty.x_of(0)), (0, 0.0));
        let (_, stops, _) = shaped(&[("\u{feff}", 0.0), ("a", 7.5)]);
        assert_eq!(stops.byte_at(0.0), 3);
    }

    #[test]
    fn text_from_the_right_gives_whole_characters_too() {
        // Two letters, the first at the right.
        let stops = Stops::of("אב", 0.0, |byte| if byte == 0 { 14.0 } else { 7.0 });
        assert_eq!(stops.byte_at(13.0), 0);
        assert_eq!(stops.byte_at(8.0), 2);
        assert_eq!(stops.byte_at(0.0), 4);
    }
}
