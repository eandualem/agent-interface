//! The opening scene. The app's face laughs, looks right, looks left and then
//! winks into the icon, exactly as the website's hero does; it then settles,
//! smaller, at the top of the first-run column, where it stays while the words
//! under it change.
//!
//! Every part is a pure function of time ([`Face::at`], [`Scene::at`]), so the
//! window redraws it each frame and tests can check any moment.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    Bounds, BoxShadow, Corners, Div, Pixels, Point, Rgba, Window, canvas, div, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, size,
};

use crate::desktop::design::{colors, tokens};

/// The scene's clock. It starts on the second frame the scene paints, once
/// the window is on screen, so a slow first frame (GPUI compiles its shaders
/// as the window opens) never eats into the face's laugh.
#[derive(Clone, Default)]
pub(in crate::desktop) struct Clock(Rc<Cell<(bool, Option<Instant>)>>);

impl Clock {
    /// How far the scene has run.
    pub fn ms(&self) -> f32 {
        self.0
            .get()
            .1
            .map_or(0.0, |start| start.elapsed().as_secs_f32() * 1000.0)
    }

    /// Move the scene to `ms`, as a skip does.
    pub fn set(&self, ms: f32) {
        if let Some(start) = Instant::now().checked_sub(Duration::from_secs_f32(ms / 1000.0)) {
            self.0.set((true, Some(start)));
        }
    }

    /// Count a painted frame; the second one starts the clock.
    fn tick(&self) {
        let (painted, start) = self.0.get();
        if start.is_none() {
            self.0.set((true, painted.then(Instant::now)));
        }
    }
}

// ---------------------------------------------------------------- the face

/// The face's own clock: the website's intro lasts five seconds and then rests
/// on the icon. Its keyframes below are given as percentages of it.
const FACE_MS: f32 = 5000.0;
/// The icon's drawing space: a 1024-unit square whose tile spans 100 to 924.
const ICON_ORIGIN: f32 = 100.0;
const ICON_SPAN: f32 = 824.0;
/// The icon's open eye: x, y, width, height and corner radius.
const EYE: [f32; 5] = [597.0, 365.0, 66.0, 150.0, 18.0];
/// The width of the icon's strokes: the closed eye and the mouth.
const STROKE: f32 = 35.0;

/// The left eye's top, middle and bottom points, its stroke width, and how far
/// it has closed: open is a short amber stroke, closed is the icon's white `>`.
const OPEN: [f32; 8] = [394.0, 396.0, 394.0, 440.0, 394.0, 484.0, 62.0, 0.0];
const CLOSED: [f32; 8] = [362.0, 384.0, 426.0, 440.0, 362.0, 496.0, STROKE, 1.0];
/// The mouth's start, control and end points.
const LAUGH: [f32; 6] = [630.0, 672.0, 521.0, 792.0, 412.0, 672.0];
const CHUCKLE: [f32; 6] = [626.0, 682.0, 521.0, 756.0, 416.0, 682.0];
const GRIN: [f32; 6] = [624.0, 682.0, 521.0, 768.0, 418.0, 682.0];
const LIFT: [f32; 6] = [622.0, 706.0, 536.0, 758.0, 420.0, 666.0];
const SMILE: [f32; 6] = [622.0, 700.0, 532.0, 752.0, 420.0, 676.0];

/// The website's keyframes: laugh with both eyes open (0–24 %), settle into a
/// grin, look right (28–44 %) and left (44–60 %), centre, then wink (64–72 %)
/// while the mouth lifts, overshoots and settles on the icon (72–78 %).
const LEFT: [(f32, [f32; 8]); 4] = [(0.0, OPEN), (64.0, OPEN), (72.0, CLOSED), (100.0, CLOSED)];
const LOOK: [(f32, [f32; 1]); 8] = [
    (0.0, [0.0]),
    (28.0, [0.0]),
    (34.0, [32.0]),
    (44.0, [32.0]),
    (52.0, [-32.0]),
    (60.0, [-32.0]),
    (66.0, [0.0]),
    (100.0, [0.0]),
];
const MOUTH: [(f32, [f32; 6]); 10] = [
    (0.0, LAUGH),
    (6.0, CHUCKLE),
    (12.0, LAUGH),
    (18.0, CHUCKLE),
    (24.0, LAUGH),
    (30.0, GRIN),
    (64.0, GRIN),
    (72.0, LIFT),
    (78.0, SMILE),
    (100.0, SMILE),
];
/// The laugh's bob, which moves the eyes and the mouth together.
const BOB: [(f32, [f32; 1]); 10] = [
    (0.0, [0.0]),
    (3.0, [-14.0]),
    (6.0, [0.0]),
    (9.0, [-14.0]),
    (12.0, [0.0]),
    (15.0, [-14.0]),
    (18.0, [0.0]),
    (21.0, [-14.0]),
    (24.0, [0.0]),
    (100.0, [0.0]),
];

/// CSS `cubic-bezier(x1, y1, x2, y2)` at progress `x`, so the face eases the
/// way it does on the website.
fn cubic_bezier((x1, y1): (f32, f32), (x2, y2): (f32, f32), x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let curve = |a: f32, b: f32, t: f32| {
        let u = 1.0 - t;
        3.0 * a * t * u * u + 3.0 * b * t * t * u + t * t * t
    };
    // With both control points inside 0..1 the x curve rises monotonically,
    // so bisection finds its parameter.
    let (mut low, mut high) = (0.0_f32, 1.0_f32);
    for _ in 0..32 {
        let mid = (low + high) / 2.0;
        if curve(x1, x2, mid) < x {
            low = mid;
        } else {
            high = mid;
        }
    }
    curve(y1, y2, (low + high) / 2.0)
}

/// The website face's curve.
fn face_ease(x: f32) -> f32 {
    cubic_bezier((0.45, 0.0), (0.2, 1.0), x)
}

/// CSS `ease-in-out`, which the website uses for the laugh's bob.
fn bob_ease(x: f32) -> f32 {
    cubic_bezier((0.42, 0.0), (0.58, 1.0), x)
}

/// A keyframe track at `percent`, easing each segment on its own as CSS does.
fn track<const N: usize>(
    stops: &[(f32, [f32; N])],
    percent: f32,
    ease: fn(f32) -> f32,
) -> [f32; N] {
    let mut previous = stops[0];
    if percent <= previous.0 {
        return previous.1;
    }
    for &(stop, value) in &stops[1..] {
        if percent <= stop {
            let t = ease((percent - previous.0) / (stop - previous.0));
            return std::array::from_fn(|i| previous.1[i] + (value[i] - previous.1[i]) * t);
        }
        previous = (stop, value);
    }
    previous.1
}

/// The face at one moment, in the icon's 1024-unit space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::desktop) struct Face {
    /// The left eye's top, middle and bottom points.
    left: [(f32, f32); 3],
    left_width: f32,
    /// How far the left eye has closed: 0 open and amber, 1 the white `>`.
    wink: f32,
    /// Both eyes' sideways look.
    look: f32,
    /// The laugh's bob, applied to the eyes and the mouth.
    bob: f32,
    /// The mouth's start, control and end points.
    mouth: [(f32, f32); 3],
}

impl Face {
    /// The face `ms` milliseconds into the website's intro. Before it starts
    /// it laughs with both eyes open; after it ends it is the icon.
    pub fn at(ms: f32) -> Self {
        let percent = (ms / FACE_MS).clamp(0.0, 1.0) * 100.0;
        let left = track(&LEFT, percent, face_ease);
        let mouth = track(&MOUTH, percent, face_ease);
        Self {
            left: [(left[0], left[1]), (left[2], left[3]), (left[4], left[5])],
            left_width: left[6],
            wink: left[7],
            look: track(&LOOK, percent, face_ease)[0],
            bob: track(&BOB, percent, bob_ease)[0],
            mouth: [
                (mouth[0], mouth[1]),
                (mouth[2], mouth[3]),
                (mouth[4], mouth[5]),
            ],
        }
    }

    /// The face at rest: the app icon.
    pub fn icon() -> Self {
        Self::at(FACE_MS)
    }
}

// ---------------------------------------------------------------- the scene

/// How long the tile and the words take to rise into place.
const RISE_MS: f32 = 600.0;
/// The line under the name follows it by this much.
const LINE_AFTER_MS: f32 = 200.0;
/// How long Skip takes to appear.
const CONTROLS_MS: f32 = 400.0;
/// How long the name and tagline take to fade once the face settles.
const OUT_MS: f32 = 250.0;
/// The first screen's title and line fade in this long after the handoff.
const INTO_AFTER_MS: f32 = 200.0;
const INTO_MS: f32 = 300.0;
/// Its body follows, rising a little as it appears.
const FORM_AFTER_MS: f32 = 350.0;
const FORM_MS: f32 = 350.0;
/// How far the tile and the words travel as they rise.
const RISE_PX: f32 = 8.0;
pub(in crate::desktop) const WORDS_PX: f32 = 6.0;

/// What the scene shows at one moment; each part runs from 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::desktop) struct Scene {
    /// The tile rising into place.
    pub tile: f32,
    pub face: Face,
    /// The app's name and tagline rising in, then fading as the face settles.
    pub name: f32,
    pub line: f32,
    /// Skip.
    pub controls: f32,
    /// The face shrinking and rising into the column.
    pub settle: f32,
    /// The first screen's title and line.
    pub into: f32,
    /// The first screen's body.
    pub form: f32,
}

impl Scene {
    /// The scene `ms` milliseconds after it started.
    pub fn at(ms: f32) -> Self {
        let m = &tokens().motion;
        let rise = |from: f32, length: f32| ((ms - from) / length).clamp(0.0, 1.0);
        let out = gpui::ease_out_quint();
        let handoff = m.scene_handoff_ms;
        let leave = 1.0 - rise(handoff, OUT_MS);
        Self {
            tile: out(rise(0.0, RISE_MS)),
            // Skipping lands on the handoff, where the face is already the icon.
            face: if ms >= handoff {
                Face::icon()
            } else {
                Face::at(ms - m.scene_face_ms)
            },
            name: out(rise(m.scene_words_ms, RISE_MS)) * leave,
            line: out(rise(m.scene_words_ms + LINE_AFTER_MS, RISE_MS)) * leave,
            controls: out(rise(m.scene_face_ms, CONTROLS_MS)) * leave,
            settle: gpui::ease_in_out(rise(handoff, m.scene_settle_ms)),
            into: out(rise(handoff + INTO_AFTER_MS, INTO_MS)),
            form: out(rise(handoff + FORM_AFTER_MS, FORM_MS)),
        }
    }

    /// The tile's size and its rise as it comes in.
    pub fn mark_size(&self) -> f32 {
        let t = tokens();
        lerp(t.size.scene_mark, t.size.setup_mark, self.settle)
    }

    /// Where the column's top sits: from the scene's centred face to the
    /// first screen's column top, with the tile's small rise as it comes in.
    pub fn top(&self, scene_top: f32, setup_top: f32) -> f32 {
        lerp(scene_top, setup_top, self.settle) + RISE_PX * (1.0 - self.tile)
    }
}

fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Where the scene is after a skip: the handoff, unless it is already past it.
pub(super) fn skipped(ms: f32) -> f32 {
    ms.max(tokens().motion.scene_handoff_ms)
}

// ---------------------------------------------------------------- drawing

fn mix(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let lerp = |a: f32, b: f32| a + (b - a) * t;
    Rgba {
        r: lerp(from.r, to.r),
        g: lerp(from.g, to.g),
        b: lerp(from.b, to.b),
        a: lerp(from.a, to.a),
    }
}

/// The icon-space rectangle of the open eye, as window bounds inside `tile`.
fn eye_bounds(tile: Bounds<Pixels>, face: &Face) -> Bounds<Pixels> {
    let scale = f32::from(tile.size.width) / ICON_SPAN;
    let [x, y, w, h, _] = EYE;
    Bounds::new(
        tile.origin
            + point(
                px((x + face.look - ICON_ORIGIN) * scale),
                px((y + face.bob - ICON_ORIGIN) * scale),
            ),
        size(px(w * scale), px(h * scale)),
    )
}

/// A round dot, which gives the strokes their round ends and joins.
fn dot(window: &mut Window, center: Point<Pixels>, width: f32, color: Rgba) {
    let radius = px(width / 2.0);
    window.paint_quad(
        fill(
            Bounds::new(center - point(radius, radius), size(px(width), px(width))),
            color,
        )
        .corner_radii(radius),
    );
}

fn segment(window: &mut Window, from: Point<Pixels>, to: Point<Pixels>, width: f32, color: Rgba) {
    stroke(window, |t| from + (to - from) * t, width, color);
}

/// A stroke `width` wide with round ends along `at`, from `at(0.0)` to
/// `at(1.0)`, drawn as round dots close enough to read as one line. A path
/// would cost a full-window multisampled pass each frame, which a software
/// renderer can't keep up with.
fn stroke(window: &mut Window, at: impl Fn(f32) -> Point<Pixels>, width: f32, color: Rgba) {
    // The line's length, from a few chords, sets how many dots it needs.
    let length: f32 = (1..=8)
        .map(|i| {
            let (a, b) = (at((i - 1) as f32 / 8.0), at(i as f32 / 8.0));
            f32::from(a.x - b.x).hypot(f32::from(a.y - b.y))
        })
        .sum();
    let steps = (length / (width / 6.0).max(0.25)).ceil().max(1.0) as usize;
    for i in 0..=steps {
        dot(window, at(i as f32 / steps as f32), width, color);
    }
}

/// Paint the face into its tile.
fn paint_face(tile: Bounds<Pixels>, face: &Face, window: &mut Window) {
    let c = colors();
    let scale = f32::from(tile.size.width) / ICON_SPAN;
    let at = |(x, y): (f32, f32), look: f32| {
        tile.origin
            + point(
                px((x + look - ICON_ORIGIN) * scale),
                px((y + face.bob - ICON_ORIGIN) * scale),
            )
    };
    // The left eye: two segments with round ends and a round join, so the
    // short open stroke can fold into the `>` as it winks.
    let width = face.left_width * scale;
    let color = mix(c.mark_eye, c.mark_glyph, face.wink);
    let [top, middle, bottom] = face.left.map(|p| at(p, face.look));
    segment(window, top, middle, width, color);
    segment(window, middle, bottom, width, color);
    for center in [top, middle, bottom] {
        dot(window, center, width, color);
    }
    let eye = eye_bounds(tile, face);
    let radius = px(EYE[4] * scale);
    window.paint_drop_shadows(eye, Corners::all(radius), &[glow(scale)]);
    window.paint_quad(fill(eye, c.mark_eye).corner_radii(radius));
    // The mouth, a quadratic curve with round ends.
    let width = STROKE * scale;
    let [start, control, end] = face.mouth.map(|p| at(p, 0.0));
    let curve = |t: f32| {
        let u = 1.0 - t;
        start * (u * u) + control * (2.0 * u * t) + end * (t * t)
    };
    stroke(window, curve, width, c.mark_glyph);
}

/// The cursor eye's glow, as the icon draws it.
fn glow(scale: f32) -> BoxShadow {
    BoxShadow {
        color: colors().mark_glow.into(),
        offset: point(px(0.0), px(0.0)),
        blur_radius: px(36.0 * scale),
        spread_radius: px(0.0),
        inset: false,
    }
}

/// The app's face on its tile, `size` across, as the scene shows it: at rest
/// it is the app icon. `shown` fades it in as the tile rises.
pub(in crate::desktop) fn mark(size: f32, face: Face, shown: f32) -> Div {
    let (t, c) = (tokens(), colors());
    // The shadow keeps the scene's proportions as the tile shrinks.
    let depth =
        ((size - t.size.setup_mark) / (t.size.scene_mark - t.size.setup_mark)).clamp(0.0, 1.0);
    div()
        .flex_shrink_0()
        .size(px(size))
        .rounded(px(size * 186.0 / ICON_SPAN))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(c.mark_from, 0.0),
            linear_color_stop(c.mark_to, 1.0),
        ))
        .border(px(t.size.hairline * 1.5))
        .border_color(c.mark_edge)
        .shadow(vec![BoxShadow {
            color: c.shadow.into(),
            offset: point(px(0.0), px(lerp(t.space.s10, t.space.s16, depth))),
            blur_radius: px(lerp(
                t.space.s24 + t.space.s2,
                t.space.s16 * 2.0 + t.space.s6,
                depth,
            )),
            spread_radius: px(0.0),
            inset: false,
        }])
        .opacity(shown)
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, (), window, _| paint_face(bounds, &face, window),
            )
            .size_full(),
        )
}

/// Keeps the scene moving: each frame it paints, it counts the frame on
/// `clock` and asks for the next.
pub(in crate::desktop) fn ticker(clock: Clock) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, _| {
            clock.tick();
            window.request_animation_frame();
        },
    )
    .absolute()
    .size_0()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The icon's geometry, read from the app icon itself.
    fn icon_numbers(svg: &str, after: &str, attribute: &str) -> Vec<f32> {
        let tag = &svg[svg.find(after).expect("icon element")..];
        let start = tag
            .find(&format!("{attribute}=\""))
            .expect("icon attribute")
            + attribute.len()
            + 2;
        let value = &tag[start..start + tag[start..].find('"').unwrap()];
        value
            .split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .filter(|part| !part.is_empty())
            .map(|part| part.parse().unwrap())
            .collect()
    }

    #[test]
    fn the_face_starts_laughing_with_both_eyes_open() {
        let face = Face::at(0.0);
        assert_eq!(face.wink, 0.0);
        assert_eq!(face.left_width, 62.0);
        assert_eq!(face.left, [(394.0, 396.0), (394.0, 440.0), (394.0, 484.0)]);
        assert_eq!(face.mouth, [(630.0, 672.0), (521.0, 792.0), (412.0, 672.0)]);
        // The laugh bobs the features before the eyes ever move.
        assert!(Face::at(150.0).bob < -1.0);
        assert_eq!(Face::at(150.0).look, 0.0);
    }

    #[test]
    fn the_face_looks_right_then_left_and_winks_last() {
        let right = Face::at(0.40 * FACE_MS);
        let left = Face::at(0.56 * FACE_MS);
        assert_eq!((right.look, right.wink), (32.0, 0.0));
        assert_eq!((left.look, left.wink), (-32.0, 0.0));
        // Mid-wink, the eyes are centred and the left eye is folding.
        let winking = Face::at(0.68 * FACE_MS);
        assert_eq!(winking.look, 0.0);
        assert!(winking.wink > 0.0 && winking.wink < 1.0);
        assert!(winking.left[1].0 > 394.0 && winking.left[1].0 < 426.0);
    }

    #[test]
    fn the_face_comes_to_rest_on_the_app_icon() {
        let svg = include_str!("../../../../../packaging/icon/agent-interface.svg");
        let face = Face::icon();
        assert_eq!(face.wink, 1.0);
        assert_eq!((face.look, face.bob), (0.0, 0.0));
        let closed = icon_numbers(svg, "<polyline", "points");
        let left: Vec<f32> = face.left.iter().flat_map(|(x, y)| [*x, *y]).collect();
        assert_eq!(left, closed);
        assert_eq!(
            face.left_width,
            icon_numbers(svg, "<polyline", "stroke-width")[0]
        );
        let smile = icon_numbers(svg, "<path d=", "d");
        let mouth: Vec<f32> = face.mouth.iter().flat_map(|(x, y)| [*x, *y]).collect();
        assert_eq!(mouth, smile);
        // The cursor eye is the icon's only amber-filled rectangle.
        let fill = svg.find("fill=\"#e8a85f\"").expect("the cursor eye");
        let rect = &svg[svg[..fill].rfind("<rect").unwrap()..];
        for (attribute, value) in [
            ("x", EYE[0]),
            ("y", EYE[1]),
            ("width", EYE[2]),
            ("height", EYE[3]),
            ("rx", EYE[4]),
        ] {
            assert_eq!(
                icon_numbers(rect, "<rect", attribute)[0],
                value,
                "{attribute}"
            );
        }
    }

    #[test]
    fn the_face_eases_like_the_website() {
        assert_eq!(face_ease(0.0), 0.0);
        assert_eq!(face_ease(1.0), 1.0);
        // ease-in-out is symmetric; the face's curve leaves slowly and lands softly.
        assert!((bob_ease(0.5) - 0.5).abs() < 1e-4);
        assert!(face_ease(0.2) < 0.2 && face_ease(0.8) > 0.9);
        let mut previous = 0.0;
        for step in 1..=100 {
            let eased = face_ease(step as f32 / 100.0);
            assert!(eased >= previous);
            previous = eased;
        }
    }

    #[test]
    fn the_face_settles_into_the_column_as_the_first_screen_appears() {
        let (m, size) = (&tokens().motion, &tokens().size);
        let start = Scene::at(0.0);
        assert_eq!(
            (start.tile, start.settle, start.into, start.form),
            (0.0, 0.0, 0.0, 0.0)
        );
        assert_eq!(start.mark_size(), size.scene_mark);
        let looking = Scene::at(m.scene_words_ms + RISE_MS + LINE_AFTER_MS);
        assert_eq!(
            (looking.name, looking.line, looking.settle),
            (1.0, 1.0, 0.0)
        );
        let winked = Scene::at(m.scene_handoff_ms - 1.0);
        assert_eq!(winked.face, Face::icon());
        assert_eq!((winked.settle, winked.into), (0.0, 0.0));
        // Settled: the face is the small mark at the column's top, the name
        // and tagline have gone, and the first screen is fully shown.
        let end = Scene::at(m.scene_ms);
        assert_eq!((end.settle, end.into, end.form), (1.0, 1.0, 1.0));
        assert_eq!((end.name, end.line, end.controls), (0.0, 0.0, 0.0));
        assert_eq!(end.mark_size(), size.setup_mark);
        assert_eq!(end.top(231.0, 130.0), 130.0);
        assert!(m.scene_handoff_ms + m.scene_settle_ms <= m.scene_ms);
        assert!(m.scene_handoff_ms + FORM_AFTER_MS + FORM_MS <= m.scene_ms);
    }

    #[test]
    fn the_clock_waits_for_the_window_then_skips_forward() {
        let clock = Clock::default();
        clock.tick();
        // The first frame may not be on screen yet, so the face holds still.
        assert!(clock.0.get().1.is_none());
        assert_eq!(clock.ms(), 0.0);
        clock.tick();
        assert!(clock.0.get().1.is_some());
        let handoff = tokens().motion.scene_handoff_ms;
        clock.set(skipped(clock.ms()));
        assert!(clock.ms() >= handoff);
    }

    #[test]
    fn skipping_jumps_to_the_handoff_and_never_back() {
        let handoff = tokens().motion.scene_handoff_ms;
        assert_eq!(skipped(900.0), handoff);
        assert_eq!(skipped(handoff + 100.0), handoff + 100.0);
        // A skip mid-laugh shows the icon, ready to hand over.
        assert_eq!(Scene::at(skipped(900.0)).face, Face::icon());
    }
}
