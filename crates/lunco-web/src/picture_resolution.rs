//! How sharp the page draws the 3D scene.
//!
//! A small graphics card cannot draw every pixel of a dense screen at a smooth
//! rate. The page draws the scene on a ladder of resolutions and enlarges it to
//! its place; the interface is always drawn at the resolution of the screen.
//! Slow frames lead to a lower rung, which stays only if the frames become
//! faster: a page that waits for its processor keeps its sharp scene. Smooth
//! frames lead to a higher rung, and one that turns out slow is tried again
//! after ever longer waits.

use bevy::prelude::*;

/// Resolutions of the scene, as shares of the screen's pixels per side.
const SHARES: [f32; 5] = [1.0, 0.85, 0.7, 0.6, 0.5];

/// When the page changes the resolution of the scene.
#[derive(Resource, Clone, Copy, Debug)]
pub struct PictureResolutionLimits {
    /// Mean frame time, in seconds, above which the picture is not smooth.
    pub slow_frame: f32,
    /// Time over which frames are averaged, in seconds.
    pub sample: f32,
    /// Time after a change that is left out of the average, in seconds.
    pub settle: f32,
    /// Share of the earlier frame time that a lower rung must reach to stay.
    pub worthwhile: f32,
    /// Smooth time before a higher rung that never failed, in seconds.
    pub climb: f32,
    /// First wait after a rung that did not help, in seconds.
    pub retry: f32,
    /// Fewest pixels of the scene per CSS pixel, per side.
    pub least_density: f32,
    /// Screens with this many pixels per CSS pixel begin with `dense_share`.
    pub dense_screen: f32,
    /// Share of the pixels per side that a dense screen begins with.
    pub dense_share: f32,
}

impl Default for PictureResolutionLimits {
    fn default() -> Self {
        Self {
            slow_frame: 0.0185,
            sample: 2.0,
            settle: 0.5,
            worthwhile: 0.9,
            climb: 6.0,
            retry: 60.0,
            least_density: 0.7,
            dense_screen: 1.5,
            dense_share: 0.7,
        }
    }
}

/// A frame this long is a pause of the page (a hidden tab), not a slow picture.
const PAUSE: f32 = 0.5;

/// The highest rung that draws at most `share` of the pixels per side.
fn rung(share: f32) -> usize {
    SHARES
        .iter()
        .position(|candidate| *candidate <= share + 1e-3)
        .unwrap_or(SHARES.len() - 1)
}

/// The lowest rung that still draws `least` of the pixels per side.
fn lowest_rung(least: f32) -> usize {
    SHARES
        .iter()
        .rposition(|candidate| *candidate >= least - 1e-3)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Steady,
    /// A lower rung on trial, with the rung before it and its frame time.
    Lowering {
        from: usize,
        before: f32,
    },
    /// A higher rung on trial, with the rung before it.
    Raising {
        from: usize,
    },
}

/// Chooses the rung from the frame times.
#[derive(Debug)]
struct Pilot {
    rung: usize,
    lowest: usize,
    phase: Phase,
    /// Time until frames count again, in seconds.
    settle: f32,
    /// Time until a lower or a higher rung may be tried, in seconds.
    lower_in: f32,
    raise_in: f32,
    /// The next wait after a rung that did not help.
    lower_retry: f32,
    raise_retry: f32,
    time: f32,
    frames: u32,
}

impl Pilot {
    /// `density` is the screen's pixels per CSS pixel. `fragile` stays on the
    /// lowest rung: the graphics already failed once.
    fn new(limits: &PictureResolutionLimits, density: f32, fragile: bool) -> Self {
        let lowest = lowest_rung(limits.least_density / density.max(1.0));
        let first = if density >= limits.dense_screen {
            rung(limits.dense_share).min(lowest)
        } else {
            0
        };
        Self {
            rung: if fragile { lowest } else { first },
            lowest,
            phase: Phase::Steady,
            settle: limits.settle,
            lower_in: 0.0,
            raise_in: if fragile { f32::INFINITY } else { limits.climb },
            lower_retry: limits.retry,
            raise_retry: limits.retry,
            time: 0.0,
            frames: 0,
        }
    }

    fn share(&self) -> f32 {
        SHARES[self.rung]
    }

    fn enter(&mut self, phase: Phase, rung: usize, limits: &PictureResolutionLimits) {
        self.phase = phase;
        self.rung = rung;
        self.settle = limits.settle;
        self.time = 0.0;
        self.frames = 0;
    }

    fn observe(&mut self, frame: f32, limits: &PictureResolutionLimits) {
        if frame > PAUSE {
            self.time = 0.0;
            self.frames = 0;
            return;
        }
        self.lower_in -= frame;
        self.raise_in -= frame;
        self.settle -= frame;
        if self.settle > 0.0 {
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
            Phase::Lowering { from, before } if slow && mean > before * limits.worthwhile => {
                self.lower_in = self.lower_retry;
                self.lower_retry *= 2.0;
                self.enter(Phase::Steady, from, limits);
                return;
            }
            Phase::Lowering { .. } => {
                self.phase = Phase::Steady;
                self.raise_in = self.raise_retry;
            }
            Phase::Raising { from } if slow => {
                self.raise_retry *= 2.0;
                self.raise_in = self.raise_retry;
                self.enter(Phase::Steady, from, limits);
                return;
            }
            Phase::Raising { .. } => {
                self.phase = Phase::Steady;
                self.raise_in = limits.climb;
            }
            Phase::Steady => {}
        }
        if slow && self.rung < self.lowest && self.lower_in <= 0.0 {
            // The time of a frame follows its pixels at most.
            let wanted = self.share() * (limits.slow_frame / mean).sqrt();
            let next = rung(wanted).clamp(self.rung + 1, self.lowest);
            let trial = Phase::Lowering {
                from: self.rung,
                before: mean,
            };
            self.enter(trial, next, limits);
        } else if !slow && self.rung > 0 && self.raise_in <= 0.0 {
            let trial = Phase::Raising { from: self.rung };
            self.enter(trial, self.rung - 1, limits);
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn install(app: &mut App) {
    app.init_resource::<PictureResolutionLimits>()
        .add_systems(Update, follow_frame_rate);
}

/// Scale the pictures of the cameras that draw a 3D scene into the window.
#[cfg(target_arch = "wasm32")]
fn follow_frame_rate(
    time: Res<Time<Real>>,
    limits: Res<PictureResolutionLimits>,
    window: Single<&Window, With<bevy::window::PrimaryWindow>>,
    cameras: Query<
        (
            Entity,
            &bevy::camera::RenderTarget,
            Option<&bevy::camera::CameraPictureScale>,
        ),
        With<Camera3d>,
    >,
    mut pilot: Local<Option<Pilot>>,
    mut commands: Commands,
) {
    if pilot.is_none() {
        // The page sets this when the first scene is on the screen.
        let state = web_sys::window()
            .and_then(|page| js_sys::Reflect::get(&page, &"__lc_graphics".into()).ok())
            .and_then(|state| state.as_string());
        let fragile = match state.as_deref() {
            Some("fresh") => false,
            Some("fragile") => true,
            _ => return,
        };
        *pilot = Some(Pilot::new(
            &limits,
            window.resolution.base_scale_factor(),
            fragile,
        ));
    }
    let Some(pilot) = pilot.as_mut() else { return };
    let before = pilot.share();
    pilot.observe(time.delta_secs(), &limits);
    let share = pilot.share();
    if share != before {
        info!(
            "[page] draws the scene with {:.0}% of the screen's pixels per side",
            share * 100.0
        );
    }
    for (camera, target, scale) in &cameras {
        let in_window = matches!(target, bevy::camera::RenderTarget::Window(_));
        if in_window && scale.map_or(1.0, |scale| scale.0) != share {
            commands
                .entity(camera)
                .insert(bevy::camera::CameraPictureScale(share));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Show `seconds` of frames that take `fixed` plus, for a full picture,
    /// `pixels` seconds. A frame is never shorter than the screen's.
    fn run(pilot: &mut Pilot, seconds: f32, fixed: f32, pixels: f32) {
        let limits = PictureResolutionLimits::default();
        let mut shown = 0.0;
        while shown < seconds {
            let frame = (fixed + pixels * pilot.share().powi(2)).max(0.0167);
            pilot.observe(frame, &limits);
            shown += frame;
        }
    }

    fn pilot(density: f32) -> Pilot {
        Pilot::new(&PictureResolutionLimits::default(), density, false)
    }

    #[test]
    fn a_smooth_page_stays_sharp() {
        let mut pilot = pilot(1.0);
        run(&mut pilot, 30.0, 0.0, 0.010);
        assert_eq!(pilot.share(), 1.0);
    }

    #[test]
    fn a_dense_screen_begins_lower_and_climbs_while_frames_are_smooth() {
        let mut pilot = pilot(2.0);
        assert_eq!(pilot.share(), 0.7);
        run(&mut pilot, 30.0, 0.002, 0.010);
        assert_eq!(pilot.share(), 1.0);
    }

    #[test]
    fn a_slow_card_gets_the_rung_that_is_smooth() {
        let mut pilot = pilot(1.0);
        run(&mut pilot, 10.0, 0.002, 0.022);
        assert_eq!(pilot.share(), 0.85);
        let mut pilot = self::pilot(2.0);
        run(&mut pilot, 10.0, 0.002, 0.040);
        assert_eq!(pilot.share(), 0.6);
    }

    #[test]
    fn a_rung_that_was_slow_is_tried_again_ever_more_rarely() {
        let mut pilot = pilot(1.0);
        run(&mut pilot, 10.0, 0.002, 0.022);
        run(&mut pilot, 65.0, 0.002, 0.022);
        assert_eq!(pilot.share(), 0.85);
        assert_eq!(pilot.raise_retry, 120.0);
    }

    #[test]
    fn a_page_that_waits_for_its_processor_stays_sharp() {
        let mut pilot = pilot(1.0);
        run(&mut pilot, 12.0, 0.048, 0.002);
        assert_eq!(pilot.share(), 1.0);
        assert_eq!(pilot.lower_retry, 120.0);
    }

    #[test]
    fn the_sharp_picture_returns_when_the_card_is_free_again() {
        let mut pilot = pilot(1.0);
        run(&mut pilot, 10.0, 0.002, 0.030);
        assert!(pilot.share() < 1.0);
        run(&mut pilot, 90.0, 0.002, 0.010);
        assert_eq!(pilot.share(), 1.0);
    }

    #[test]
    fn a_hidden_tab_is_not_a_slow_picture() {
        let mut pilot = pilot(1.0);
        for _ in 0..20 {
            pilot.observe(1.0, &PictureResolutionLimits::default());
        }
        assert_eq!(pilot.share(), 1.0);
    }

    #[test]
    fn a_page_whose_graphics_failed_stays_on_the_lowest_rung() {
        let mut pilot = Pilot::new(&PictureResolutionLimits::default(), 1.0, true);
        run(&mut pilot, 600.0, 0.0, 0.010);
        assert_eq!(pilot.share(), 0.7);
    }

    #[test]
    fn the_lowest_rung_keeps_enough_pixels_per_css_pixel() {
        assert_eq!(pilot(1.0).lowest, rung(0.7));
        assert_eq!(pilot(1.25).lowest, rung(0.6));
        assert_eq!(pilot(2.0).lowest, rung(0.5));
        assert_eq!(pilot(3.0).lowest, rung(0.5));
    }
}
