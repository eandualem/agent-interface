struct Count(u32);
impl Count {
    pub const fn zero() -> Self { Self(0) }
    pub fn add(&mut self, n: u32) { self.0 += n; }
}
