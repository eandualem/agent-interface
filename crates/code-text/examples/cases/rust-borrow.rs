fn tail<'a>(
    line: &'a str,
) -> &'a str {
    let mark = '\'';
    line.trim_start_matches(mark)
}
fn empty() -> char { '\0' }
