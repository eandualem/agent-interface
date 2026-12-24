//! Measuring only, not to land: runs `probe.py` beside this file on a
//! throwaway machine. It prints what terminal programs ask for and send.

fn main() {
    let probe = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/colour-probe/probe.py"
    );
    let status = std::process::Command::new("python3")
        .args(["-B", probe])
        .status()
        .expect("python3 runs");
    assert!(status.success(), "{status}");
}
