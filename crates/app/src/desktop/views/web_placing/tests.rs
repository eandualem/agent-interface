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
fn a_tip_is_cut_out_of_the_page_it_reaches_and_of_no_other() {
    use gpui::{point, px, size};

    let hole = |x, y, w, h| {
        let hole = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
        Some((size(px(600.), px(800.)), hole))
    };
    let page = Bounds::new(point(px(700.), px(60.)), size(px(600.), px(800.)));
    let menu = Bounds::new(point(px(1200.), px(60.)), size(px(80.), px(100.)));
    // From a pane's header at the left, over the page's top left corner.
    let reaching = Bounds::new(point(px(660.), px(40.)), size(px(240.), px(70.)));
    let beside = Bounds::new(point(px(100.), px(400.)), size(px(240.), px(70.)));
    assert_eq!(hole_with_tip(page, None, None), None);
    assert_eq!(
        hole_with_tip(page, None, Some(reaching)),
        hole(0., 0., 200., 50.)
    );
    assert_eq!(hole_with_tip(page, None, Some(beside)), None);
    assert_eq!(
        hole_with_tip(page, Some(menu), Some(beside)),
        hole(500., 0., 80., 100.)
    );
    assert_eq!(
        hole_with_tip(page, Some(menu), Some(reaching)),
        hole(0., 0., 580., 100.)
    );
    // Every page is told of a quick view, also of one over another pane.
    assert_eq!(
        hole_with_tip(page, Some(beside), Some(reaching)),
        hole(0., 0., 200., 50.)
    );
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
    #[cfg(target_os = "linux")]
    placing.set_focused_for_test(true);
    placing.lift();
    placing.clear();
    #[cfg(target_os = "linux")]
    assert!(!placing.is_focused_for_test());
    assert!(!placing.away());
}
