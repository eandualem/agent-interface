//! What stands between a trial's script and the window it is shown in, so the
//! window needs to know nothing of players.

use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    pin::Pin,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use raw_window_handle::RawWindowHandle;

/// What a source of pictures answers at a display turn.
pub struct Turned<P> {
    /// A picture other than the one drawn last.
    pub picture: Option<P>,
    /// Whether to ask again at the next turn; without it not before a wake.
    pub again: bool,
}

type Source<P> = Box<dyn FnMut(f64) -> Turned<P>>;
type Sleep = Box<dyn Fn(Duration) -> Pin<Box<dyn Future<Output = ()>>>>;

/// One window's pictures, and when it asked for them and painted them. All
/// times are in seconds of the clock it was made with.
pub struct Stage<P> {
    /// The clock.
    pub clock: fn() -> f64,
    /// Makes the window take a turn soon. It may be called on any thread.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// The window, once it is open.
    pub window: Cell<Option<RawWindowHandle>>,
    /// The picture that stands in the window.
    pub picture: RefCell<Option<P>>,
    /// The pictures that stood there before, for the window to let go of.
    pub old: RefCell<Vec<P>>,
    /// Every display turn at which it was asked for a picture.
    pub turns: RefCell<Vec<f64>>,
    /// Every time the window was painted.
    pub painted: RefCell<Vec<f64>>,
    sleep: Sleep,
    source: RefCell<Option<Source<P>>>,
    menu: Cell<bool>,
    changed: Cell<bool>,
    pace: RefCell<Pace>,
}

impl<P> Stage<P> {
    /// An empty stage; `sleep` waits on the window's thread.
    pub fn new(clock: fn() -> f64, wake: Arc<dyn Fn() + Send + Sync>, sleep: Sleep) -> Rc<Self> {
        Rc::new(Self {
            clock,
            wake,
            window: Cell::default(),
            picture: RefCell::default(),
            old: RefCell::default(),
            turns: RefCell::default(),
            painted: RefCell::default(),
            sleep,
            source: RefCell::default(),
            menu: Cell::default(),
            changed: Cell::default(),
            pace: RefCell::default(),
        })
    }

    /// Wait while the window goes on.
    pub async fn sleep(&self, seconds: f64) {
        (self.sleep)(Duration::from_secs_f64(seconds)).await;
    }

    /// Ask `source` from now on, with the time the turn will be seen at.
    pub fn follow(&self, source: impl FnMut(f64) -> Turned<P> + 'static) {
        *self.source.borrow_mut() = Some(Box::new(source));
        (self.wake)();
    }

    /// Open or close the menu over the pictures.
    pub fn set_menu(&self, open: bool) {
        self.menu.set(open);
        self.changed.set(true);
        (self.wake)();
    }

    /// Whether the menu is open.
    pub fn menu(&self) -> bool {
        self.menu.get()
    }

    /// The time between two display turns, as measured.
    pub fn period(&self) -> Option<f64> {
        self.pace.borrow().period()
    }

    /// Take a turn: a display turn, or one after a wake. Answers whether to
    /// draw, and whether to come back at the next display turn.
    pub fn turn(&self, display: bool) -> (bool, bool) {
        let now = (self.clock)();
        let mut pace = self.pace.borrow_mut();
        let target = if display {
            self.turns.borrow_mut().push(now);
            pace.turn(now)
        } else {
            now + pace.period().unwrap_or(0.0)
        };
        drop(pace);
        let mut draw = self.changed.take();
        let mut again = false;
        if let Some(source) = self.source.borrow_mut().as_mut() {
            let turned = source(target);
            again = turned.again;
            if let Some(picture) = turned.picture {
                let old = self.picture.borrow_mut().replace(picture);
                self.old.borrow_mut().extend(old);
                draw = true;
            }
        }
        (draw, again)
    }
}

/// Turns the moments the window is asked at, which come a little early or
/// late, into the even times the display shows its pictures at.
#[derive(Default)]
struct Pace {
    last: Option<f64>,
    target: f64,
    steps: VecDeque<f64>,
}

impl Pace {
    fn period(&self) -> Option<f64> {
        let mut steps: Vec<f64> = self.steps.iter().copied().collect();
        steps.sort_by(f64::total_cmp);
        steps.get(steps.len() / 2).copied()
    }

    fn turn(&mut self, now: f64) -> f64 {
        let step = self.last.replace(now).map(|last| now - last);
        // After a rest the old pace says nothing.
        let step = step.filter(|step| *step < 0.1);
        if let Some(step) = step {
            self.steps.push_back(step);
            if self.steps.len() > 31 {
                self.steps.pop_front();
            }
        }
        let period = self.period().unwrap_or(0.0);
        let due = now + period;
        self.target = if step.is_none() || period <= 0.0 {
            due
        } else {
            let turns = ((due - self.target) / period).round().max(1.0);
            let even = self.target + turns * period;
            even + (due - even) * 0.1
        };
        self.target
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uneven_turns_get_even_targets() {
        let period = 1.0 / 120.0;
        let mut pace = Pace::default();
        let targets: Vec<f64> = (0..240)
            // Up to 1.5 ms late, and one turn missed.
            .filter(|turn| *turn != 200)
            .map(|turn| pace.turn(f64::from(turn) * period + f64::from(turn * 7 % 4) * 0.0005))
            .collect();
        for pair in targets[100..].windows(2) {
            let turns = (pair[1] - pair[0]) / period;
            assert!((turns - turns.round()).abs() < 0.05, "{turns} turns");
        }
    }
}
