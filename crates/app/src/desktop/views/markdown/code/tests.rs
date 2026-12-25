use super::{
    super::{Block, CACHE_BYTES, authored},
    *,
};

type Colours = Vec<(Range<usize>, Class)>;

/// The colours of each block of code in `text`, also in lists and quotes.
fn colours(text: &str) -> Vec<Colours> {
    fn add(blocks: &[Block], out: &mut Vec<Colours>) {
        for block in blocks {
            match block {
                Block::Code(code) => out.push(code.spans.clone()),
                Block::Quote(blocks) => add(blocks, out),
                Block::List { items, .. } => items.iter().for_each(|item| add(item, out)),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    add(&authored(text), &mut out);
    out
}

#[test]
fn a_block_has_the_colours_of_the_language_its_fence_names() {
    let code = "/* é\nb */ fn";
    let coloured = vec![(0..11, Class::Comment), (11..13, Class::Keyword)];
    let text = format!("```rust,ignore\n{code}\n```");
    assert_eq!(colours(&text), [coloured]);
    for plain in [
        format!("```what\n{code}\n```"),
        format!("```\n{code}\n```"),
        "    fn a() {}".to_owned(),
    ] {
        assert_eq!(colours(&plain), [Colours::new()], "{plain}");
    }
}

#[test]
fn a_colour_reaches_over_blanks_to_the_next_one_but_over_nothing_else() {
    let coloured = vec![
        (0..3, Class::Keyword),
        (3..9, Class::Number),
        (12..13, Class::Number),
    ];
    assert_eq!(colours("```rust\nif 1 2\n\t3 a 4 \n```"), [coloured]);
}

#[test]
fn a_block_that_does_not_fit_in_what_is_left_stays_plain() {
    let line = "fn a() {}\n";
    let most = line.repeat(COLOURED / line.len());
    // The feed at the end is no part of the block.
    let left = COLOURED - (most.len() - 1);
    assert!((2..9).contains(&left), "{left}");
    let text =
        format!("```rust\n{most}```\n> ```rust\n> fn b() {{}}\n> ```\n\n- ```rust\n  fn\n  ```\n");
    let found = colours(&text);
    assert_eq!(found.len(), 3);
    assert!(!found[0].is_empty());
    assert_eq!(found[1], Colours::new());
    assert_eq!(found[2], [(0..2, Class::Keyword)]);
}

#[test]
fn a_text_that_is_parsed_for_every_frame_has_no_colours() {
    let text = "a".repeat(CACHE_BYTES / 4) + "\n```rust\nfn\n```";
    assert_eq!(colours(&text), [Colours::new()]);
}
