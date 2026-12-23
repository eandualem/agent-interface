use super::*;

/// How many rows down the column goes from `rows` when `new` comes in, with three
/// and a half rows in sight. Each letter is a row.
fn down(new: &str, rows: f32) -> f32 {
    let old = "abcdefgh";
    let moved = |at: usize| new.find(&old[at..=at]);
    let height = 3.5 * FILE_ROW_HEIGHT;
    down_after(rows * FILE_ROW_HEIGHT, height, old.len(), moved) / FILE_ROW_HEIGHT
}

#[test]
fn the_rows_in_sight_stay_where_they_are() {
    let table = [
        ("one more above", "aXbcdefgh", 2.0, 3.0),
        ("one more above a row that is cut", "aXbcdefgh", 2.25, 3.25),
        ("one less above", "bcdefgh", 2.25, 1.25),
        ("one more below", "abcdeXfgh", 2.25, 2.25),
        ("fewer below", "abcd", 2.25, 2.25),
        ("the first one gone, d stays", "abdefgh", 2.25, 1.25),
        ("the first one gone, d can only go up", "defgh", 2.25, 0.0),
        ("all in sight gone, g comes there", "abgh", 2.25, 2.0),
        ("all gone from there on", "ab", 2.25, 2.25),
        ("all gone", "", 2.25, 2.25),
        ("one more at the very top", "Xabcdefgh", 0.0, 0.0),
    ];
    for (what, new, before, after) in table {
        assert_eq!(down(new, before), after, "{what}");
    }
}
