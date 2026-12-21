//! Marks that turn while nothing else in their window changes.
//!
//! GPUI redraws a window from its root whatever was notified, so a working
//! agent's arc would render the whole window about 22 times a second. An arc
//! is painted once instead, tagged by [`tag`], and the platform window shows
//! the frame it already has again with the tagged sprites turned. Their
//! place, clipping and layer stay those of the painted frame.

use std::{
    cell::{Cell, RefCell},
    sync::LazyLock,
    time::{Duration, Instant},
};

use gpui::{MonochromeSprite, RequestFrameOptions, Scene, TransformationMatrix, radians};

/// Positions in one turn.
const STEPS: u32 = 24;

/// The shortest time between two frames shown for the marks alone. A frame
/// that must be shown also renders whatever else waits, so asking sooner
/// would lift GPUI's limit of 30 frames a second for an inactive window.
const INTERVAL: Duration = Duration::from_micros(33_333);

/// The transformation that marks a sprite as turning. It moves nothing by
/// itself, and no rotation or scale gives this matrix.
pub(super) fn tag() -> TransformationMatrix {
    TransformationMatrix {
        rotation_scale: [[1.0, f32::MIN_POSITIVE], [0.0, 1.0]],
        translation: [0.0, 0.0],
    }
}

fn is_tagged(sprite: &MonochromeSprite) -> bool {
    sprite.transformation == tag()
}

/// The position every mark has now, the same in every window.
fn step_now() -> u32 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    step_at(START.elapsed(), super::design::tokens().motion.spinner_ms)
}

fn step_at(elapsed: Duration, turn_ms: f32) -> u32 {
    let turns = elapsed.as_secs_f64() * 1000.0 / f64::from(turn_ms);
    (turns.fract() * f64::from(STEPS)) as u32 % STEPS
}

/// One window's turning marks.
#[derive(Default)]
pub(super) struct Turning {
    /// The position last shown and when, while the window's frame has a mark.
    shown: Cell<Option<(u32, Instant)>>,
    /// The frame with its marks turned. Kept for its allocations.
    turned: RefCell<Scene>,
}

impl Turning {
    /// Ask for the frame to be shown again when its marks are to move.
    pub(super) fn request(&self, options: &mut RequestFrameOptions) {
        self.request_at(step_now(), Instant::now(), options)
    }

    fn request_at(&self, step: u32, now: Instant, options: &mut RequestFrameOptions) {
        options.require_presentation |= self
            .shown
            .get()
            .is_some_and(|(shown, at)| shown != step && now.duration_since(at) >= INTERVAL);
    }

    /// Show `scene` through `draw`, its marks at their position now.
    pub(super) fn draw(&self, scene: &Scene, draw: impl FnOnce(&Scene)) {
        self.draw_at(step_now(), scene, draw)
    }

    fn draw_at(&self, step: u32, scene: &Scene, draw: impl FnOnce(&Scene)) {
        if !scene.monochrome_sprites.iter().any(is_tagged) {
            self.shown.set(None);
            return draw(scene);
        }
        self.shown.set(Some((step, Instant::now())));
        let mut turned = self.turned.borrow_mut();
        // Every list a renderer reads, already in drawing order.
        turned.shadows.clone_from(&scene.shadows);
        turned.quads.clone_from(&scene.quads);
        turned.paths.clone_from(&scene.paths);
        turned.underlines.clone_from(&scene.underlines);
        turned
            .monochrome_sprites
            .clone_from(&scene.monochrome_sprites);
        turned.subpixel_sprites.clone_from(&scene.subpixel_sprites);
        turned
            .polychrome_sprites
            .clone_from(&scene.polychrome_sprites);
        turned.surfaces.clone_from(&scene.surfaces);
        let angle = radians(step as f32 / STEPS as f32 * std::f32::consts::TAU);
        for sprite in turned.monochrome_sprites.iter_mut() {
            if is_tagged(sprite) {
                let center = sprite.bounds.center();
                sprite.transformation = TransformationMatrix::unit()
                    .translate(center)
                    .rotate(angle)
                    .translate(center.map(|value| value * -1.0));
            }
        }
        draw(&turned);
        // Video frames must not outlive the scene they came from.
        turned.surfaces.clear();
    }
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, rc::Rc, sync::Arc};

    use gpui::{
        AppContext, AtlasKey, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, Context,
        DevicePixels, HeadlessAppContext, NoopTextSystem, PlatformAtlas, PlatformHeadlessRenderer,
        Render, Size, TileId, Window, point, prelude::*, px, size,
    };

    use super::super::{
        components::{AgentState, agent_symbol},
        icons::Assets,
    };
    use super::*;

    /// A window that shows its frames through [`Turning`], as the app's do.
    #[derive(Clone, Default)]
    struct Screen {
        turning: Rc<Turning>,
        step: Rc<Cell<u32>>,
        shown: Rc<RefCell<Vec<MonochromeSprite>>>,
    }

    impl PlatformHeadlessRenderer for Screen {
        fn render_scene_to_image(
            &mut self,
            scene: &Scene,
            extent: Size<DevicePixels>,
        ) -> gpui::Result<image::RgbaImage> {
            self.render_scene(scene, extent)?;
            Ok(image::RgbaImage::new(1, 1))
        }
        fn render_scene(&mut self, scene: &Scene, _: Size<DevicePixels>) -> gpui::Result<()> {
            self.turning.draw_at(self.step.get(), scene, |scene| {
                self.shown.replace(scene.monochrome_sprites.clone());
            });
            Ok(())
        }
        fn sprite_atlas(&self) -> Arc<dyn PlatformAtlas> {
            Arc::new(Atlas)
        }
    }

    struct Atlas;

    impl PlatformAtlas for Atlas {
        fn get_or_insert_with<'a>(
            &self,
            _: AtlasKey,
            build: &mut dyn FnMut() -> gpui::Result<Option<(Size<DevicePixels>, Cow<'a, [u8]>)>>,
        ) -> gpui::Result<Option<AtlasTile>> {
            Ok(build()?.map(|(size, _)| AtlasTile {
                texture_id: AtlasTextureId {
                    index: 0,
                    kind: AtlasTextureKind::Monochrome,
                },
                tile_id: TileId(0),
                padding: 0,
                bounds: Bounds::new(point(DevicePixels(0), DevicePixels(0)), size),
            }))
        }
        fn remove(&self, _: &AtlasKey) {}
    }

    struct Agent {
        state: AgentState,
        renders: usize,
    }

    impl Render for Agent {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            agent_symbol(self.state)
        }
    }

    #[test]
    fn a_working_agents_arc_turns_in_a_frame_drawn_once() {
        let screen = Screen::default();
        let mut cx =
            HeadlessAppContext::with_platform(Arc::new(NoopTextSystem), Arc::new(Assets), {
                let screen = screen.clone();
                move || Ok(Some(Box::new(screen.clone())))
            });
        let window = cx
            .open_window(size(px(100.0), px(100.0)), |_, cx| {
                cx.new(|_| Agent {
                    state: AgentState::Working,
                    renders: 0,
                })
            })
            .unwrap();
        cx.run_until_parked();
        let renders = |cx: &HeadlessAppContext| {
            cx.read_window(&window, |agent, cx| agent.read(cx).renders)
                .unwrap()
        };
        let drawn = renders(&cx);

        let mut frames = Vec::new();
        for step in [0, STEPS / 4] {
            screen.step.set(step);
            cx.capture_screenshot(window.into()).unwrap();
            frames.push(screen.shown.borrow().clone());
        }
        assert_eq!(renders(&cx), drawn, "the window must not render again");

        // The arc and the glyph inside it: only the arc turns, about its
        // own centre.
        let [arc, glyph] = &frames[1][..] else {
            panic!("an arc and a glyph, not {}", frames[1].len());
        };
        assert_eq!(glyph.transformation, TransformationMatrix::unit());
        assert_ne!(arc.transformation, frames[0][0].transformation);
        let [[a, b], [c, d]] = arc.transformation.rotation_scale;
        for (value, quarter) in [(a, 0.0), (b, -1.0), (c, 1.0), (d, 0.0)] {
            assert!((value - quarter).abs() < 1e-5);
        }
        let (center, moved) = (arc.bounds.center(), arc.transformation.translation);
        assert!((a * center.x.0 + b * center.y.0 + moved[0] - center.x.0).abs() < 1e-3);
        assert!((c * center.x.0 + d * center.y.0 + moved[1] - center.y.0).abs() < 1e-3);

        // A frame is asked for once the arc has moved on, but not so soon
        // that an inactive window would render more often for it.
        let (step, at) = screen.turning.shown.get().unwrap();
        let asks = |step, after| {
            let mut options = RequestFrameOptions::default();
            screen.turning.request_at(step, at + after, &mut options);
            options.require_presentation
        };
        assert!(asks(step + 1, INTERVAL));
        assert!(!asks(step + 1, INTERVAL / 2));
        assert!(!asks(step, INTERVAL));

        // With no agent working, none is.
        window
            .update(&mut cx, |agent, _, cx| {
                agent.state = AgentState::Idle;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        cx.update_window(window.into(), |_, window, cx| window.draw(cx).clear(cx))
            .unwrap();
        cx.capture_screenshot(window.into()).unwrap();
        assert!(!asks(step + 1, INTERVAL));
    }

    #[test]
    fn a_turn_takes_its_time_whatever_frames_are_shown() {
        let at = |ms| step_at(Duration::from_millis(ms), 1100.0);
        assert_eq!(
            [at(0), at(550), at(1099), at(1100), at(1650)],
            [0, 12, 23, 0, 12]
        );
    }
}
