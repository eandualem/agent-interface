use super::*;

#[test]
fn cut_bounds_unites_over_and_menu_into_one_rectangle() {
    use gpui::{point, px, size};

    let mut placing = Placing::default();
    assert_eq!(placing.cut_bounds(), None);
    let over = Bounds::new(point(px(10.), px(20.)), size(px(100.), px(80.)));
    let menu = Bounds::new(point(px(200.), px(40.)), size(px(120.), px(160.)));
    placing.over = Some(over);
    assert_eq!(placing.cut_bounds(), Some(over));
    placing.set_menu(Some(menu));
    assert_eq!(placing.cut_bounds(), Some(over.union(&menu)));
    placing.set_menu(None);
    assert_eq!(placing.cut_bounds(), Some(over));
    placing.over = None;
    assert_eq!(placing.cut_bounds(), None);
}

#[test]
fn page_hole_reaches_rounded_edges_and_keeps_inner_menu_fraction() {
    use gpui::{point, px, size};

    let page = Bounds::new(point(px(1.25), px(56.25)), size(px(517.5), px(841.25)));
    let rounded_size = size(px(518.), px(841.));
    assert_eq!(
        page_hole(page, page),
        Some((
            rounded_size,
            Bounds::new(point(px(0.), px(0.)), rounded_size)
        ))
    );

    let menu = Bounds::new(point(px(100.25), px(80.5)), size(px(180.75), px(220.25)));
    assert_eq!(
        page_hole(page, menu),
        Some((
            rounded_size,
            Bounds::new(point(px(99.25), px(24.5)), size(px(180.75), px(220.25))),
        ))
    );
}

#[test]
fn a_page_that_ends_while_it_fills_the_screen_leaves_no_keyboard_behind() {
    let mut placing = Placing::default();
    placing.set_focused_for_test(true);
    placing.lift();
    placing.clear();
    assert!(!placing.is_focused_for_test());
    assert!(!placing.away());
}
