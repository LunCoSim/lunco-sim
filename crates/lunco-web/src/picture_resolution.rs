//! How sharp the page draws.
//!
//! A screen with two device pixels per CSS pixel asks for four times the work
//! of a plain one, which a small graphics card cannot do at a smooth rate. The
//! page starts at the resolution of the screen. When its frames are slow it
//! draws with fewer pixels, and keeps that only if the frames become faster:
//! a page that waits for its processor stays sharp. Later it tries the sharp
//! picture again, each time after a longer wait.
//!
//! The page (`lunco-boot.js`) gives the canvas fewer CSS pixels and enlarges it
//! to its place. Here the window's scale factor follows, so the interface keeps
//! its size.

use bevy::prelude::*;

/// When the page changes its resolution.
#[derive(Resource, Clone, Copy, Debug)]
pub struct PictureResolutionLimits {
    /// Mean frame time, in seconds, above which the picture is not smooth.
    pub slow_frame: f32,
    /// Time over which frames are averaged, in seconds.
    pub sample: f32,
    /// Time after a change that is left out of the average, in seconds.
    pub settle: f32,
    /// Share of the earlier frame time that fewer pixels must reach to stay.
    pub worthwhile: f32,
    /// First wait before the other resolution is tried again, in seconds.
    pub retry: f32,
    /// Fewest pixels per CSS pixel, as a share of the screen's.
    pub least_share: f32,
}

impl Default for PictureResolutionLimits {
    fn default() -> Self {
        Self {
            slow_frame: 0.022,
            sample: 3.0,
            settle: 1.0,
            worthwhile: 0.85,
            retry: 60.0,
            least_share: 0.5,
        }
    }
}

/// A frame this long is a pause of the page (a hidden tab), not a slow picture.
const PAUSE: f32 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Sharp,
    /// Fewer pixels on trial, with the frame time of the sharp picture.
    TryingCoarse(f32),
    Coarse,
    TryingSharp,
}

/// Decides between the sharp and the coarse picture from the frame times.
#[derive(Debug)]
struct Pilot {
    phase: Phase,
    /// Time in the phase, in seconds.
    elapsed: f32,
    /// Time to stay in the phase before its frames count.
    rest: f32,
    /// The next wait before another trial.
    retry: f32,
    time: f32,
    frames: u32,
}

impl Pilot {
    /// `fragile` keeps the coarse picture: the graphics already failed once.
    fn new(limits: &PictureResolutionLimits, fragile: bool) -> Self {
        Self {
            phase: if fragile { Phase::Coarse } else { Phase::Sharp },
            elapsed: 0.0,
            rest: if fragile {
                f32::INFINITY
            } else {
                limits.settle
            },
            retry: limits.retry,
            time: 0.0,
            frames: 0,
        }
    }

    fn enter(&mut self, phase: Phase, rest: f32) {
        self.phase = phase;
        self.elapsed = 0.0;
        self.rest = rest;
        self.time = 0.0;
        self.frames = 0;
    }

    fn next_retry(&mut self) -> f32 {
        let wait = self.retry;
        self.retry *= 2.0;
        wait
    }

    fn is_coarse(&self) -> bool {
        matches!(self.phase, Phase::TryingCoarse(_) | Phase::Coarse)
    }

    fn observe(&mut self, frame: f32, limits: &PictureResolutionLimits) {
        if frame > PAUSE {
            self.time = 0.0;
            self.frames = 0;
            return;
        }
        self.elapsed += frame;
        if self.elapsed < self.rest {
            return;
        }
        self.time += frame;
        self.frames += 1;
        if self.time < limits.sample {
            return;
        }
        let mean = self.time / self.frames as f32;
        self.time = 0.0;
        self.frames = 0;
        let slow = mean > limits.slow_frame;
        match self.phase {
            Phase::Sharp if slow => self.enter(Phase::TryingCoarse(mean), limits.settle),
            Phase::TryingCoarse(before) => {
                let wait = self.next_retry();
                let phase = if mean <= before * limits.worthwhile {
                    Phase::Coarse
                } else {
                    Phase::Sharp
                };
                self.enter(phase, wait);
            }
            Phase::Coarse if !slow => self.enter(Phase::TryingSharp, limits.settle),
            Phase::TryingSharp if slow => {
                let wait = self.next_retry();
                self.enter(Phase::Coarse, wait);
            }
            Phase::TryingSharp => self.enter(Phase::Sharp, 0.0),
            Phase::Sharp | Phase::Coarse => {}
        }
    }
}

/// Share of the screen's pixels per side that the coarse picture draws.
fn coarse_share(density: f32, limits: &PictureResolutionLimits) -> f32 {
    (1.0 / density.max(1.0)).max(limits.least_share)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn install(app: &mut App) {
    app.init_resource::<PictureResolutionLimits>()
        .add_systems(Update, follow_frame_rate);
}

/// Ask the page for the share its canvas has to draw, and scale the interface
/// once the canvas has that size.
#[cfg(target_arch = "wasm32")]
fn follow_frame_rate(
    time: Res<Time<Real>>,
    limits: Res<PictureResolutionLimits>,
    mut resized: MessageReader<bevy::window::WindowResized>,
    mut window: Single<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut pilot: Local<Option<Pilot>>,
    mut asked: Local<Option<f32>>,
    mut drawn: Local<Option<f32>>,
) {
    let Some(page) = web_sys::window() else {
        return;
    };
    if pilot.is_none() {
        // The page sets this when the first scene is on the screen.
        match js_sys::Reflect::get(&page, &"__lc_graphics".into())
            .ok()
            .and_then(|state| state.as_string())
            .as_deref()
        {
            Some("fresh") => *pilot = Some(Pilot::new(&limits, false)),
            Some("fragile") => *pilot = Some(Pilot::new(&limits, true)),
            _ => return,
        }
    }
    let Some(pilot) = pilot.as_mut() else { return };
    let density = window.resolution.base_scale_factor();
    let coarse = coarse_share(density, &limits);
    // A plain screen has no pixels to spare.
    if coarse < 0.95 {
        pilot.observe(time.delta_secs(), &limits);
    }
    let share = if pilot.is_coarse() { coarse } else { 1.0 };
    let arrived = resized.read().count() > 0;
    if asked.unwrap_or(1.0) != share {
        use wasm_bindgen::JsCast;
        let Some(resize) = js_sys::Reflect::get(&page, &"__lc_draw_share".into())
            .ok()
            .and_then(|hook| hook.dyn_into::<js_sys::Function>().ok())
        else {
            return;
        };
        if let Err(error) = resize.call1(&page, &share.into()) {
            warn!("[page] the canvas keeps its resolution: {error:?}");
            return;
        }
        info!(
            "[page] draws {:.0}% of the screen's pixels per side",
            share * 100.0
        );
        *asked = Some(share);
    } else if arrived {
        *drawn = *asked;
    }
    let scale = drawn
        .filter(|share| *share < 1.0)
        .map(|share| share * density);
    if window.resolution.scale_factor_override() != scale {
        window.resolution.set_scale_factor_override(scale);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Show `seconds` of frames whose time depends on the resolution.
    fn run(pilot: &mut Pilot, seconds: f32, sharp: f32, coarse: f32) {
        let limits = PictureResolutionLimits::default();
        let mut shown = 0.0;
        while shown < seconds {
            let frame = if pilot.is_coarse() { coarse } else { sharp };
            pilot.observe(frame, &limits);
            shown += frame;
        }
    }

    fn pilot() -> Pilot {
        Pilot::new(&PictureResolutionLimits::default(), false)
    }

    #[test]
    fn a_smooth_page_stays_sharp() {
        let mut pilot = pilot();
        run(&mut pilot, 30.0, 0.0167, 0.0167);
        assert_eq!(pilot.phase, Phase::Sharp);
    }

    #[test]
    fn a_slow_card_gets_fewer_pixels_and_retries_ever_more_rarely() {
        let mut pilot = pilot();
        run(&mut pilot, 10.0, 0.06, 0.018);
        assert_eq!(pilot.phase, Phase::Coarse);
        assert_eq!(pilot.rest, 60.0);
        run(&mut pilot, 75.0, 0.06, 0.018);
        assert_eq!(pilot.phase, Phase::Coarse);
        assert_eq!(pilot.rest, 120.0);
    }

    #[test]
    fn a_page_that_waits_for_its_processor_stays_sharp() {
        let mut pilot = pilot();
        run(&mut pilot, 12.0, 0.05, 0.048);
        assert_eq!(pilot.phase, Phase::Sharp);
        assert_eq!(pilot.rest, 60.0);
    }

    #[test]
    fn the_sharp_picture_returns_when_the_card_is_free_again() {
        let mut pilot = pilot();
        run(&mut pilot, 10.0, 0.06, 0.018);
        run(&mut pilot, 75.0, 0.0167, 0.0167);
        assert_eq!(pilot.phase, Phase::Sharp);
    }

    #[test]
    fn a_hidden_tab_is_not_a_slow_picture() {
        let mut pilot = pilot();
        for _ in 0..20 {
            pilot.observe(1.0, &PictureResolutionLimits::default());
        }
        assert_eq!(pilot.phase, Phase::Sharp);
    }

    #[test]
    fn a_page_whose_graphics_failed_stays_coarse() {
        let mut pilot = Pilot::new(&PictureResolutionLimits::default(), true);
        run(&mut pilot, 600.0, 0.0167, 0.0167);
        assert!(pilot.is_coarse());
    }

    #[test]
    fn the_coarse_picture_has_a_pixel_per_css_pixel_and_at_least_half_the_screens() {
        let limits = PictureResolutionLimits::default();
        assert_eq!(coarse_share(1.0, &limits), 1.0);
        assert_eq!(coarse_share(2.0, &limits), 0.5);
        assert_eq!(coarse_share(1.25, &limits), 0.8);
        assert_eq!(coarse_share(3.0, &limits), 0.5);
    }
}
