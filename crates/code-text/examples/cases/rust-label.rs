fn has_space(rows: &[&str]) -> bool {
    'rows: for row in rows {
        if row.is_empty() { continue 'rows; }
        if row.contains(' ') { return true; }
    }
    false
}
