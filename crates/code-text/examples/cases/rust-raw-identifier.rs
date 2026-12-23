pub mod record {
    pub struct Entry { pub r#type: u8 }
    pub fn kind(e: Entry) -> u8 { e.r#type }
}
