//! Reading captured images: how much of a region shows a colour, and whether
//! a region changed between frames.

/// A borrowed image of 32-bit pixels in blue, green, red, alpha byte order,
/// as ScreenCaptureKit delivers them.
#[derive(Clone, Copy, Debug)]
pub struct Bgra<'a> {
    /// The width, in pixels.
    pub width: usize,
    /// The height, in pixels.
    pub height: usize,
    /// The bytes from the start of one row to the start of the next, which
    /// can be more than four times the width.
    pub bytes_per_row: usize,
    /// The rows, top first.
    pub pixels: &'a [u8],
}

/// A rectangle of pixels, from the top left of an image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    /// The leftmost column.
    pub x: usize,
    /// The top row.
    pub y: usize,
    /// The width, in pixels.
    pub width: usize,
    /// The height, in pixels.
    pub height: usize,
}

/// A colour as captured, without alpha.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    /// Red.
    pub r: u8,
    /// Green.
    pub g: u8,
    /// Blue.
    pub b: u8,
}

impl Color {
    /// Returns whether every channel is within `tolerance` of `other`'s.
    ///
    /// Captured colours pass through colour-space conversion, so a colour
    /// that was drawn exactly rarely comes back exactly.
    pub fn near(self, other: Color, tolerance: u8) -> bool {
        self.r.abs_diff(other.r) <= tolerance
            && self.g.abs_diff(other.g) <= tolerance
            && self.b.abs_diff(other.b) <= tolerance
    }
}

impl Bgra<'_> {
    /// Returns the part of `rect` that lies inside the image.
    pub fn clip(&self, rect: Rect) -> Rect {
        let x = rect.x.min(self.width);
        let y = rect.y.min(self.height);
        Rect {
            x,
            y,
            width: rect.width.min(self.width - x),
            height: rect.height.min(self.height - y),
        }
    }

    /// Returns the bytes of row `y` within `rect`, four per pixel. `rect`
    /// must already be clipped.
    fn row(&self, rect: Rect, y: usize) -> &[u8] {
        let start = y * self.bytes_per_row + rect.x * 4;
        &self.pixels[start..start + rect.width * 4]
    }
}

/// Returns the fraction of the pixels of `rect` for which `predicate` holds,
/// from 0 to 1. The part of `rect` outside the image is ignored; an empty
/// region gives 0.
pub fn fraction_matching(image: &Bgra<'_>, rect: Rect, predicate: impl Fn(Color) -> bool) -> f64 {
    let rect = image.clip(rect);
    let total = rect.width * rect.height;
    if total == 0 {
        return 0.0;
    }
    let mut matching = 0usize;
    for y in rect.y..rect.y + rect.height {
        for pixel in image.row(rect, y).as_chunks::<4>().0 {
            let color = Color {
                r: pixel[2],
                g: pixel[1],
                b: pixel[0],
            };
            if predicate(color) {
                matching += 1;
            }
        }
    }
    matching as f64 / total as f64
}

/// Returns a hash of the pixels of `rect`, to tell whether the region changed
/// between two frames. Every pixel counts, so a change of a single glyph
/// changes the hash. The part of `rect` outside the image is ignored.
pub fn region_digest(image: &Bgra<'_>, rect: Rect) -> u64 {
    // A multiply-rotate hash over eight bytes at a time: fast enough for a
    // full window on every frame, and a change shows up in the result with
    // near certainty. It is not meant to resist deliberate collisions.
    const K: u64 = 0x517c_c1b7_2722_0a95;
    let rect = image.clip(rect);
    let mix = |hash: u64, word: u64| (hash.rotate_left(5) ^ word).wrapping_mul(K);
    let mut hash = mix(mix(0, rect.width as u64), rect.height as u64);
    for y in rect.y..rect.y + rect.height {
        let (words, rest) = image.row(rect, y).as_chunks::<8>();
        for word in words {
            hash = mix(hash, u64::from_le_bytes(*word));
        }
        let mut tail = [0u8; 8];
        tail[..rest.len()].copy_from_slice(rest);
        hash = mix(hash, u64::from_le_bytes(tail));
    }
    hash
}
