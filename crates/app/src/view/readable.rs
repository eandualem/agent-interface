//! The least contrast a cell's text has with its own ground.

/// What the contrast of text is at least, as WCAG counts it.
pub const TEXT: f32 = 4.5;
/// The same of text a program asks to be drawn dim: enough to read it, and
/// little enough that it stays weaker than the text around it.
pub const DIM: f32 = 3.0;

#[cfg(test)]
mod tests;
