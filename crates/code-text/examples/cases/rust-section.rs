#[doc = "Read a section up to the closing ] character."]
pub fn section_end(text: &str) -> Option<usize> {
    text.find(']')
}
pub fn complete(text: &str) -> bool {
    section_end(text).is_some()
}
