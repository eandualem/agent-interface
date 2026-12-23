#[cfg_attr(
    feature = "wire",
    derive(Clone, Debug)
)]
pub struct Packet {
    length: usize,
}
fn measure(p: Packet) -> usize { p.length }
