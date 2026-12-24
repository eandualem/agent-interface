//! The made-up texts that `colour.rs` and `library.rs` both read, and how both
//! take the time.

use std::time::Instant;

pub(crate) const RUST: &str = r##"/// How far the ferry is from `quay`, in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct Ferry<'a> {
    name: &'a str,
    speed: f32,
}

impl<'a> Ferry<'a> {
    pub fn arrives(&self, quay: &Quay, now: u64) -> Option<u64> {
        let left = quay.distance.checked_sub(self.speed as u64 * now)?;
        if left == 0 || self.name.starts_with("north \"wind\"") {
            return None; // Already there.
        }
        /* A slow crossing counts double. */
        Some(now + left.max(MIN_CROSSING) * 2 + 0x1f)
    }
}
"##;

pub(crate) const SCRIPT: &str = r#"import { quay } from "./quay";

/** A crossing on the board. */
export class Crossing extends Row<Ferry> {
  private readonly label = `to ${this.quay.name ?? "nowhere"}`;

  async arrive(now: number): Promise<boolean> {
    const left = this.path.replace(/[^\d]+/g, "").length / 2;
    if (left === 0 || now > 1.5e3) return false; // Too late.
    return await this.board({ label: this.label, left });
  }
}
"#;

pub(crate) const MARKDOWN: &str = "## The `north` quay

A *slow* crossing counts **double**, see [the board](https://quay.example/board).
- [x] Ask the harbour master
```rust
let left = quay.distance / 2; // Metres.
```
| Ferry | snake_case_name |
";

pub(crate) const YAML: &str = "# The board of one quay.
quay: &north
  name: It's the north quay
  open: true
  crossings: [6, 7.5, \"on demand\"]
  notice: |
    Mind the gap: it
    moves with the tide.
  berths:
    - ferry: *north
      since: 2026-01-02
";

/// `unit` over and over, up to `bytes`.
pub(crate) fn repeated(unit: &str, bytes: usize) -> String {
    unit.repeat(bytes.div_ceil(unit.len()))
}

/// The middle time of `rounds`, in microseconds.
pub(crate) fn time(rounds: usize, mut work: impl FnMut()) -> f64 {
    let mut times: Vec<f64> = (0..rounds)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    times[rounds / 2]
}
