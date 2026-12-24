use super::*;
use crate::tree::FileTree;

fn found<'a>(typed: &str, texts: &[&'a str]) -> Vec<&'a str> {
    let places = rank(typed, texts.iter().copied());
    places.into_iter().map(|at| texts[at]).collect()
}

#[test]
fn a_name_comes_before_folders_and_a_start_before_the_middle() {
    let best_first = [
        "app/login.rs",
        "app/open_log.rs",
        "app/catalog.rs",
        "logs/app.rs",
        "app/logs/old.rs",
        "app/blogs/old.rs",
    ];
    let mut texts = best_first;
    texts.reverse();
    assert_eq!(found("log", &texts), best_first);
}

#[test]
fn equally_good_ones_stay_in_the_order_given() {
    let texts = ["b/tree.rs", "a/tree.rs", "c/tree.rs"];
    for typed in ["tree", "", "  "] {
        assert_eq!(found(typed, &texts), texts, "{typed:?}");
    }
}

#[test]
fn of_equally_good_ones_the_one_in_fewer_folders_is_first() {
    let paths = [
        "Cargo.toml",
        "crates/app/Cargo.toml",
        "crates/code/Cargo.toml",
    ];
    // The tree puts folders before files, so the top one comes last from it.
    let tree = FileTree::from_paths(paths.map(str::to_owned).to_vec());
    let texts: Vec<_> = tree.files().collect();
    assert_eq!(texts, [paths[1], paths[2], paths[0]]);
    assert_eq!(found("cargo.toml", &texts), paths);
    assert_eq!(found("", &texts), texts);
}

#[test]
fn every_part_has_to_be_there_and_each_counts() {
    let texts = [
        "src/code.rs",
        "code/find/search.rs",
        "src/search.rs",
        "src/code_search.rs",
    ];
    for typed in ["code search", " search  code "] {
        let both = ["src/code_search.rs", "code/find/search.rs"];
        assert_eq!(found(typed, &texts), both, "{typed:?}");
    }
}

#[test]
fn a_whole_name_comes_before_a_longer_one_in_fewer_folders() {
    let texts = ["src/search_bench.rs", "src/app/search.rs"];
    assert_eq!(found("search", &texts), [texts[1], texts[0]]);
}

#[test]
fn what_was_typed_in_full_comes_before_all_others() {
    for (typed, texts) in [
        // One part is the whole name of the other, up to its ending.
        ("app log", ["app.log", "App log"]),
        ("release notes ", ["Release notes 2", "Release notes"]),
    ] {
        assert_eq!(found(typed, &texts), [texts[1], texts[0]], "{typed:?}");
    }
}

#[test]
fn a_folder_can_be_left_out_of_a_path() {
    let texts = ["crates/app/src/watch.rs", "crates/code/src/watch.rs"];
    assert_eq!(found("code/watch", &texts), [texts[1]]);
}

#[test]
fn a_part_can_reach_over_words() {
    let texts = ["src/renew_pane.rs", "src/a_new_pane.rs"];
    assert_eq!(found("new_p", &texts), [texts[1], texts[0]]);
}

#[test]
fn capital_letters_make_no_difference() {
    let texts = ["README.md", "docs/Über.md", "ΚΟΣΜΟΣ"];
    assert_eq!(found("ReadMe", &texts), ["README.md"]);
    assert_eq!(found("üBER", &texts), ["docs/Über.md"]);
    // The last letter of a Greek word has a small form of its own.
    assert_eq!(found("κοσμος", &texts), ["ΚΟΣΜΟΣ"]);
}
