//! A README in Chinese, Japanese and Korean on a system without a font for it:
//!
//! ```sh
//! cargo test --release -p agent-interface-app --lib -- --exact \
//!     desktop::views::code::surface::bench::missing::frames --ignored --nocapture
//! ```
//!
//! A frame of it is to take at most 1.5 times as long as with a font, and
//! `crate::cjk` says where those come from.
#![cfg(target_os = "linux")]

use super::*;
use crate::cjk::{self, Fonts, ms, readme};

/// The README is 78 rows long, and all of it is in the first frame.
const SIZE: (f32, f32) = (900.0, 1700.0);

/// A text in a window of its own, and how long that took to be there.
fn opened(fonts: &Arc<Fonts>, text: &str) -> (f64, Bench) {
    let open = compared(Text::new(text), Text::new(text), Mode::Whole);
    let mut cx = HeadlessAppContext::with_platform(fonts.clone(), Arc::new(()), || Ok(None));
    let start = Instant::now();
    let window = cx
        .open_window(size(px(SIZE.0), px(SIZE.1)), |_, cx| {
            cx.new(|cx| Surface::new(open, cx))
        })
        .unwrap();
    let time = ms(start);
    let bench = Bench { cx, window };
    assert!(bench.counts().1 > 0, "nothing was drawn");
    bench.cx.run_until_parked();
    (time, bench)
}

#[test]
#[ignore = "a --release timing benchmark with fonts from files"]
fn frames() {
    let sets = cjk::sets(true);
    // The first to ask for the theme reads it.
    tokens();
    for fonts in &sets {
        fonts.row("Code, opened", |n| opened(fonts, &readme(n)).0);
    }
    for fonts in &sets {
        // Two for each page: it is not much longer than one.
        let text: String = (0..2 * cjk::SAMPLES).map(readme).collect();
        let (_, mut bench) = opened(fonts, &text);
        fonts.row("Code, page down", |n| {
            let page = 1.1 * f64::from(SIZE.1);
            bench.sample(n, |bench| bench.wheel(0.0, page)).0
        });
    }
}
