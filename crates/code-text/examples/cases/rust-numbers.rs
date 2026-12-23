const LIMIT: usize = 1_024;
fn squares() -> Vec<usize> {
    (0..LIMIT).map(|i| i * i).collect()
}
