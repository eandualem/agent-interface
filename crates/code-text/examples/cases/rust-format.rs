fn label(width: usize, item: &str) -> String {
    format!("{{item}}: {item:>width$} \"ok\"")
}
