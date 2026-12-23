//! The clips' pictures and sound.

/// Samples of sound a second.
pub const RATE: u32 = 48_000;
/// How long the flash and the click at every whole second last.
const FLASH: f64 = 0.05;
const BITS: usize = 16;

/// A colour as video holds it: Y, Cb and Cr in 8 bits, limited range.
pub type Colour = [u8; 3];
/// Pure red by BT.709, which every clip names as its matrix.
pub const RED: Colour = [63, 102, 240];
const WHITE: Colour = [235, 128, 128];
const BLACK: Colour = [16, 128, 128];

/// Draws pictures of one size. In front of a texture that moves sideways, so
/// there is something to decode, stand the frame's number as a row of black
/// and white blocks, a red patch, and a patch that is white at every whole
/// second.
pub struct Picture {
    width: usize,
    height: usize,
    /// Rows of twice the width, so a moved row is one copy.
    texture: Vec<u8>,
}

impl Picture {
    /// Both sizes are even, as the colours cover two by two points.
    pub fn new(width: usize, height: usize) -> Self {
        let mut texture = vec![0; width * 2 * height];
        for (y, row) in texture.chunks_exact_mut(width * 2).enumerate() {
            for x in 0..width {
                let cell = (x / 12 * 7_919 + y / 12 * 104_729) as u32;
                let cell = cell.wrapping_mul(2_654_435_761) >> 25;
                let point = (x * 31 + y * 17) as u32;
                let point = point.wrapping_mul(2_654_435_761) >> 29;
                row[x] = (60 + cell + point) as u8;
                row[x + width] = row[x];
            }
        }
        Self {
            width,
            height,
            texture,
        }
    }

    fn block(&self) -> usize {
        block(self.width)
    }

    /// Draw frame `number`, `at` seconds into the clip, as NV12: a plane of Y
    /// and a plane of Cb and Cr in turn, with rows of the given lengths.
    pub fn draw(
        &self,
        number: u32,
        at: f64,
        (luma, luma_row): (&mut [u8], usize),
        (chroma, chroma_row): (&mut [u8], usize),
    ) {
        let moved = number as usize * 4 % self.width;
        for y in 0..self.height {
            let from = y * self.width * 2 + moved;
            luma[y * luma_row..][..self.width].copy_from_slice(&self.texture[from..][..self.width]);
        }
        for y in 0..self.height / 2 {
            chroma[y * chroma_row..][..self.width].fill(128);
        }
        let mut fill = |x: usize, y: usize, wide: usize, high: usize, colour: Colour| {
            for row in y..y + high {
                luma[row * luma_row + x..][..wide].fill(colour[0]);
            }
            for row in y / 2..(y + high) / 2 {
                let line = &mut chroma[row * chroma_row + x..][..wide];
                for pair in line.as_chunks_mut::<2>().0 {
                    pair.copy_from_slice(&colour[1..]);
                }
            }
        };
        let block = self.block();
        for bit in 0..BITS {
            let set = number >> (BITS - 1 - bit) & 1 == 1;
            let colour = if set { WHITE } else { BLACK };
            fill((2 + bit) * block, block, block, block, colour);
        }
        fill(2 * block, 3 * block, 4 * block, 3 * block, RED);
        let flash = if at.fract() < FLASH { WHITE } else { BLACK };
        fill(8 * block, 3 * block, 4 * block, 3 * block, flash);
    }

    /// The number of a decoded picture, from its plane of Y.
    pub fn number(&self, luma: &[u8], row: usize) -> u32 {
        number(self.width, 1, luma, row)
    }

    /// The red patch of a decoded picture, at its middle.
    pub fn patch(&self, (luma, luma_row): (&[u8], usize), (chroma, row): (&[u8], usize)) -> Colour {
        let block = self.block();
        let (x, y) = (4 * block, (4 * block + block / 2) / 2 * 2);
        let pair = &chroma[y / 2 * row + x..][..2];
        [luma[y * luma_row + x], pair[0], pair[1]]
    }
}

fn block(width: usize) -> usize {
    width / 20 / 2 * 2
}

/// The number of a picture `width` points across, from any of its colours:
/// one byte every `step`, in rows of `row` bytes.
pub(super) fn number(width: usize, step: usize, bytes: &[u8], row: usize) -> u32 {
    let block = block(width);
    (0..BITS).fold(0, |number, bit| {
        let across = (2 + bit) * block + block / 2;
        let point = bytes[(block + block / 2) * row + across * step];
        number << 1 | u32::from(point > 125)
    })
}

/// The red patch of a picture in BGRA, at its middle.
#[cfg(target_os = "linux")]
pub(super) fn patch(width: usize, bytes: &[u8]) -> [u8; 3] {
    let block = block(width);
    let at = ((4 * block + block / 2) * width + 4 * block) * 4;
    [bytes[at], bytes[at + 1], bytes[at + 2]]
}

/// `count` samples of the clip's one channel from sample `first`: a short tone
/// at every whole second, silence between.
pub fn sound(first: u64, count: usize) -> Vec<i16> {
    (first..first + count as u64)
        .map(|sample| {
            let at = (sample % u64::from(RATE)) as f64 / f64::from(RATE);
            if at < FLASH {
                ((at * 1_000.0 * std::f64::consts::TAU).sin() * 8_000.0) as i16
            } else {
                0
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_says_its_number_and_shows_its_red() {
        let (width, height, row) = (640, 360, 704);
        let picture = Picture::new(width, height);
        let (mut luma, mut chroma) = (vec![0; row * height], vec![0; row * height / 2]);
        for number in [0, 1, 599, 43_690, 65_535] {
            picture.draw(number, 0.5, (&mut luma, row), (&mut chroma, row));
            assert_eq!(picture.number(&luma, row), number);
            assert_eq!(picture.patch((&luma, row), (&chroma, row)), RED);
        }
    }
}
