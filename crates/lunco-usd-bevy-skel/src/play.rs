//! What a figure plays, and the command that chooses it.
//!
//! The pose is a function of [`SkelPlayback`] and the presentation time alone.
//! The simulation and the window each compute it from a copy of that component,
//! so both show the same pose whatever their frame rates are.

use bevy::prelude::*;
use lunco_command_contracts::Ack;
use lunco_core::{Command, on_command};
use lunco_usd_bevy_scene::UsdSkelRoot;
use lunco_usd_bevy_stage::canonical::CanonicalStages;
use lunco_usd_bevy_stage::{StageView, UsdRead};
use openusd::sdf::Path as SdfPath;

use crate::Rigs;

/// One animation and how its time follows the time of the simulation.
#[derive(Debug, Clone, PartialEq)]
pub struct SkelClip {
    /// The `SkelAnimation` prim, or `None` for the one the scene binds.
    pub animation: Option<String>,
    /// The simulation time, in seconds, at which the clip is at `head`.
    pub since: f64,
    /// Seconds from the first key of the animation.
    pub head: f64,
    /// Seconds of animation in one second of simulation.
    pub rate: f64,
    /// Start again after the last key, instead of staying there.
    pub looping: bool,
}

impl SkelClip {
    fn head_at(&self, seconds: f64) -> f64 {
        self.head + (seconds - self.since) * self.rate
    }

    /// The time code at `seconds` of simulation, for keys from `first` to `last`.
    pub(crate) fn time_code(&self, seconds: f64, per_second: f64, first: f64, last: f64) -> f64 {
        let codes = self.head_at(seconds) * per_second;
        let length = last - first;
        if length <= 0.0 {
            first
        } else if self.looping {
            first + codes.rem_euclid(length)
        } else {
            first + codes.clamp(0.0, length)
        }
    }

    /// The clip that the `LunCoSkelPlaybackAPI` of a `SkelRoot` asks for.
    pub(crate) fn authored(view: &StageView<'_>, root: &SdfPath) -> Result<Option<Self>, String> {
        if !view.has_api_schema(root, "LunCoSkelPlaybackAPI") {
            return Ok(None);
        }
        let number = |name: &str, fallback: f64| {
            if !view.has_authored_attribute(root, name) {
                return Ok(fallback);
            }
            view.scalar::<f64>(root, name)
                .filter(|value| value.is_finite())
                .ok_or_else(|| format!("{root}: `{name}` is not a finite number"))
        };
        let looping = if view.has_authored_attribute(root, "lunco:skel:loop") {
            view.scalar::<bool>(root, "lunco:skel:loop")
                .ok_or_else(|| format!("{root}: `lunco:skel:loop` is not a bool"))?
        } else {
            true
        };
        Ok(Some(Self {
            animation: None,
            since: 0.0,
            head: number("lunco:skel:offset", 0.0)?,
            rate: number("lunco:skel:rate", 1.0)?,
            looping,
        }))
    }
}

/// What [`PlaySkelAnimation`] chose for a `SkelRoot`. Without this component the
/// figure plays what its scene says.
#[derive(Component, Debug, Clone, PartialEq)]
pub struct SkelPlayback {
    /// What plays from `clip.since` on.
    pub clip: SkelClip,
    /// What plays until then, and fades out. `None` is what the scene says.
    pub before: Option<SkelClip>,
    /// Seconds of the change from `before` to `clip`.
    pub blend_secs: f64,
}

impl SkelPlayback {
    /// The share of `clip` in the pose, from 0 to 1.
    pub(crate) fn share(&self, seconds: f64) -> f64 {
        let elapsed = seconds - self.clip.since;
        if elapsed < 0.0 {
            0.0
        } else if elapsed >= self.blend_secs {
            1.0
        } else {
            let part = elapsed / self.blend_secs;
            part * part * (3.0 - 2.0 * part)
        }
    }
}

/// Choose the animation of a figure and how it plays, without an edit of the
/// scene. What is left out stays as it is, so `{target, rate: 0}` holds the pose
/// and `{target, rate: 0, at_secs: 1.5}` shows one moment. With `start_secs` the
/// pose depends on the simulation time alone and not on when the command arrives,
/// so movements that follow one another join, and every computer shows the same.
#[Command(simulation)]
pub struct PlaySkelAnimation {
    /// The `SkelRoot`.
    #[authz_target]
    pub target: Entity,
    /// Path of a `SkelAnimation` in the same scene. It starts at its first key.
    pub animation: Option<String>,
    /// Start again after the last key. A new animation does not, unless asked.
    pub looping: Option<bool>,
    /// Seconds of animation in one second of simulation; 0 holds the pose.
    pub rate: Option<f64>,
    /// Go to this many seconds after the first key.
    pub at_secs: Option<f64>,
    /// Simulation time, in seconds, at which the change starts. It may be past or
    /// still to come: until then the figure goes on as before. Left out, it is now.
    pub start_secs: Option<f64>,
    /// Seconds of the change from the pose before. Without it the change is instant.
    pub blend_secs: Option<f64>,
}

#[on_command(PlaySkelAnimation)]
pub(crate) fn on_play_skel_animation(
    trigger: On<PlaySkelAnimation>,
    time: Res<lunco_time::SimulationPresentationTime>,
    canonical: NonSend<CanonicalStages>,
    mut rigs: NonSendMut<Rigs>,
    figures: Query<Option<&SkelPlayback>, With<UsdSkelRoot>>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let request = trigger.event();
    let result = (|| {
        let playing = figures
            .get(request.target)
            .map_err(|_| "the target is not a SkelRoot".to_owned())?;
        let live = rigs
            .0
            .get_mut(&request.target)
            .ok_or("the figure is not ready, or its skeleton was rejected")?;
        for (name, value) in [
            ("rate", request.rate),
            ("at_secs", request.at_secs),
            ("start_secs", request.start_secs),
            ("blend_secs", request.blend_secs),
        ] {
            if value.is_some_and(|value| !value.is_finite()) {
                return Err(format!("{name} is not a finite number"));
            }
        }
        let blend_secs = request.blend_secs.unwrap_or(0.0);
        if blend_secs < 0.0 {
            return Err("blend_secs is negative".to_owned());
        }
        if let Some(animation) = &request.animation {
            let stage = canonical
                .get(live.stage)
                .ok_or("the scene of the figure is not loaded")?;
            let path = SdfPath::new(animation)
                .map_err(|_| format!("{animation} is not the path of a prim"))?;
            live.rig.load_clip(&stage.view(), &path)?;
        }
        let now = time.sim_secs;
        let before = match playing {
            // A change that has not started yet is replaced.
            Some(playing) if playing.clip.since > now => playing.before.clone(),
            Some(playing) => Some(playing.clip.clone()),
            None => live.authored.clone(),
        };
        let since = request.start_secs.unwrap_or(now);
        let clip = match (&request.animation, &before) {
            (Some(animation), _) => SkelClip {
                animation: Some(animation.clone()),
                since,
                head: request.at_secs.unwrap_or(0.0),
                rate: request.rate.unwrap_or(1.0),
                looping: request.looping.unwrap_or(false),
            },
            (None, Some(before)) => SkelClip {
                animation: before.animation.clone(),
                since,
                head: request.at_secs.unwrap_or_else(|| before.head_at(since)),
                rate: request.rate.unwrap_or(before.rate),
                looping: request.looping.unwrap_or(before.looping),
            },
            // The bound animation follows the time of the scene until now.
            (None, None) => SkelClip {
                animation: None,
                since,
                head: request.at_secs.unwrap_or_else(|| {
                    since - live.rig.first_key().unwrap_or(0.0) / live.time_codes_per_second
                }),
                rate: request.rate.unwrap_or(1.0),
                looping: request.looping.unwrap_or(false),
            },
        };
        Ok(SkelPlayback {
            clip,
            before,
            blend_secs,
        })
    })();
    match result {
        Ok(playback) => {
            commands.entity(request.target).try_insert(playback);
            Ok(Ack::default())
        }
        Err(problem) => {
            warn!("[usd-skel] rejected PlaySkelAnimation: {problem}");
            Err(problem)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(head: f64, rate: f64, looping: bool) -> SkelClip {
        SkelClip {
            animation: None,
            since: 10.0,
            head,
            rate,
            looping,
        }
    }

    /// Keys from time code 4 to 8 at 2 codes per second are 2 s long.
    #[test]
    fn a_clip_repeats_or_stays_at_its_ends() {
        let code = |clip: SkelClip, seconds| clip.time_code(seconds, 2.0, 4.0, 8.0);
        assert_eq!(code(clip(0.0, 1.0, true), 10.5), 5.0);
        assert_eq!(code(clip(0.0, 1.0, true), 12.5), 5.0);
        assert_eq!(code(clip(0.5, 1.0, true), 9.0), 7.0);
        assert_eq!(code(clip(0.0, 1.0, false), 12.5), 8.0);
        assert_eq!(code(clip(0.0, 1.0, false), 9.0), 4.0);
        assert_eq!(code(clip(1.5, 0.0, false), 99.0), 7.0);
        assert_eq!(code(clip(0.0, -1.0, true), 10.5), 7.0);
        assert_eq!(clip(1.0, 1.0, true).time_code(50.0, 2.0, 4.0, 4.0), 4.0);
    }

    #[test]
    fn a_change_starts_at_its_moment_and_ends_after_its_blend() {
        let mut playback = SkelPlayback {
            clip: clip(0.0, 1.0, true),
            before: None,
            blend_secs: 2.0,
        };
        let shares = [9.0, 10.0, 11.0, 12.0].map(|seconds| playback.share(seconds));
        assert_eq!(shares, [0.0, 0.0, 0.5, 1.0]);
        playback.blend_secs = 0.0;
        assert_eq!(
            [9.9, 10.0].map(|seconds| playback.share(seconds)),
            [0.0, 1.0]
        );
    }
}
