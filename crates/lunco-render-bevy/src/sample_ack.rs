//! The samples of one path-traced image, counted in the render World.
//!
//! A frame is a sample only if it was traced with every pipeline and every
//! surface of the scene. An image that had a frame without them begins again
//! when they are there: the path tracer averages all frames since its last
//! start. What does not come is reported with its name, and ends the take.

use bevy::prelude::*;
use bevy::solari::pathtracer::PathtracerStatus;
use bevy::solari::scene::UnresolvedInstance;

/// Frames in which nothing more of the scene arrives, after which the rest does
/// not come. The files are loaded by then: only the way to the graphics card is
/// left, which takes a few frames.
const MAX_FRAMES_WITHOUT_PROGRESS: u32 = 300;

/// How often one image may begin again because its camera moved.
const MAX_RESTARTS: u32 = 300;

/// What a traced frame lacked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Missing {
    /// A pipeline compiles. It ends in a pipeline or in an error.
    Pipelines,
    /// `count` surfaces. `entity` is the first of them, in the main World.
    Surfaces {
        count: usize,
        entity: Option<Entity>,
        reason: UnresolvedInstance,
    },
    /// The acceleration structure of the whole scene.
    Scene,
}

/// What the render World lacks, and for how many frames nothing of it arrived.
#[derive(Default)]
pub(crate) struct Waiting(Option<(Missing, u32)>);

impl Waiting {
    /// Take account of a frame. Returns the problem when the rest does not come.
    pub(crate) fn note(&mut self, missing: Option<Missing>) -> Option<ImageProblem> {
        let Some(missing) = missing else {
            self.0 = None;
            return None;
        };
        let amount = |missing: &Missing| match missing {
            Missing::Surfaces { count, .. } => *count,
            Missing::Pipelines | Missing::Scene => 0,
        };
        let frames = match &self.0 {
            Some((before, frames))
                if std::mem::discriminant(before) == std::mem::discriminant(&missing)
                    && amount(before) == amount(&missing) =>
            {
                frames.saturating_add(1)
            }
            _ => 1,
        };
        self.0 = Some((missing, frames));
        (missing != Missing::Pipelines && frames >= MAX_FRAMES_WITHOUT_PROGRESS)
            .then_some(ImageProblem::Missing(missing))
    }
}

impl Missing {
    /// What the renderer waits for. `name` names an entity.
    pub(crate) fn describe(&self, name: impl Fn(Entity) -> String) -> String {
        match self {
            Self::Pipelines => "The path tracer compiles its shaders".to_owned(),
            Self::Surfaces { count, entity, .. } => format!(
                "The path tracer waits for {} to reach the graphics card ({count} missing)",
                entity.map_or_else(|| "a surface".to_owned(), name)
            ),
            Self::Scene => "The path tracer sets up the ray tracing scene".to_owned(),
        }
    }
}

/// Why an image cannot be finished. The entities are those of the main World.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ImageProblem {
    /// This stayed missing.
    Missing(Missing),
    /// The camera moved while the step was held, and the image began again too often.
    CameraMoves(Entity),
    /// The function of this surface gave values that are not allowed, on `paths`.
    WrongSurface {
        entity: Option<Entity>,
        paths: u32,
    },
    Other(String),
}

impl ImageProblem {
    /// The error for the take. `name` names an entity.
    pub(crate) fn describe(&self, name: impl Fn(Entity) -> String) -> String {
        match self {
            Self::Missing(Missing::Surfaces {
                count,
                entity,
                reason,
            }) => {
                let subject = entity.map_or_else(|| "A surface".to_owned(), name);
                let reason = match reason {
                    UnresolvedInstance::Mesh => "its mesh does not reach the graphics card".to_owned(),
                    UnresolvedInstance::Material => {
                        "its material, or a texture of it, does not reach the graphics card".to_owned()
                    }
                    UnresolvedInstance::TooManyMeshBuffers { limit } => format!(
                        "the meshes of the scene fill more than {limit} buffers, so hide a part of the scene for the take"
                    ),
                    UnresolvedInstance::TooManyTextures { limit } => format!(
                        "the materials of the scene use more than {limit} textures, so hide a part of the scene for the take"
                    ),
                };
                let others = match count - 1 {
                    0 => String::new(),
                    others => format!(" ({others} more surfaces are missing)"),
                };
                format!("{subject} cannot be path traced: {reason}{others}")
            }
            Self::Missing(Missing::Scene | Missing::Pipelines) => {
                "The graphics card could not set up the ray tracing scene, which happens when its memory is full: hide a part of the scene for the take".to_owned()
            }
            Self::CameraMoves(camera) => format!(
                "{} moves while the step is held, and the picture began again {MAX_RESTARTS} times: stop what moves it for the take",
                name(*camera)
            ),
            Self::WrongSurface { entity, paths } => format!(
                "{} has a surface shader that returned a value that is not a number or not allowed, on {paths} paths: base_color, roughness, metallic, reflectance and emission are zero or more, and the normal has a length",
                entity.map_or_else(|| "A surface".to_owned(), name)
            ),
            Self::Other(problem) => problem.clone(),
        }
    }
}

/// Acknowledgements cross the same extraction boundary as the rendered ticket.
#[derive(Resource, Default)]
pub(crate) struct SampleAck {
    pub(crate) revision: Option<u64>,
    pub(crate) samples: u32,
    pub(crate) required: u32,
    pub(crate) submitted: Option<(u64, u32, u32)>,
    /// The path tracer's counts of a submitted image that has all its samples.
    pub(crate) status: Option<PathtracerStatus>,
    /// Times the view moved under this ticket and its image began again.
    pub(crate) restarts: u32,
    pub(crate) problem: Option<ImageProblem>,
    /// This frame's image is shown or read: a window's, or a ticket's last.
    pub(crate) presents: bool,
    /// The view of the ticket was drawn since the last extraction.
    pub(crate) drawn: bool,
    /// The scene is complete, but frames without all of it are in the image: it
    /// needs a new ticket.
    pub(crate) begins_again: bool,
    /// A frame under this ticket lacked something.
    incomplete: bool,
    /// The path tracer has started the image of this ticket.
    started: bool,
    waiting: Waiting,
}

impl SampleAck {
    /// Start over for another ticket, or for none.
    pub(crate) fn begin(&mut self, revision: Option<u64>) {
        *self = Self {
            revision,
            required: self.required,
            presents: self.presents,
            ..default()
        };
    }

    /// Take account of a frame that the view of the ticket was drawn in. `reset`
    /// says that the path tracer started its image in this frame. Returns
    /// whether the image now has all its samples.
    pub(crate) fn note_frame(
        &mut self,
        missing: Option<Missing>,
        reset: bool,
        camera: Entity,
    ) -> bool {
        self.drawn = true;
        if let Some(problem) = self.waiting.note(missing) {
            self.problem = Some(problem);
        }
        if missing.is_some() {
            self.incomplete = true;
            return false;
        }
        if self.incomplete {
            self.begins_again = true;
            return false;
        }
        // The path tracer also starts again when its camera's world transform
        // is written (Solari's extraction). The first start of a ticket is by
        // request; any later one is a view that moved under a held step.
        if reset {
            if self.samples > 0 {
                self.restarts += 1;
                if self.restarts >= MAX_RESTARTS {
                    self.problem = Some(ImageProblem::CameraMoves(camera));
                }
            }
            self.samples = 0;
            self.started = true;
        }
        let (true, Some(revision)) = (self.started, self.revision) else {
            return false;
        };
        self.samples = self.samples.saturating_add(1);
        self.submitted = Some((revision, self.samples, self.required));
        self.samples >= self.required
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entity(index: u32) -> Entity {
        Entity::from_raw_u32(index).expect("a valid index")
    }

    fn lacks(count: usize) -> Option<Missing> {
        Some(Missing::Surfaces {
            count,
            entity: Some(entity(7)),
            reason: UnresolvedInstance::Material,
        })
    }

    fn ticket(required: u32) -> SampleAck {
        let mut ack = SampleAck {
            required,
            ..default()
        };
        ack.begin(Some(1));
        ack
    }

    const CAMERA: Entity = Entity::PLACEHOLDER;

    #[test]
    fn samples_count_from_the_start_of_the_image() {
        let mut ack = ticket(2);
        assert!(!ack.note_frame(None, false, CAMERA));
        assert_eq!(ack.submitted, None, "the image before is still shown");
        assert!(!ack.note_frame(None, true, CAMERA));
        assert!(ack.note_frame(None, false, CAMERA));
        assert_eq!(ack.submitted, Some((1, 2, 2)));
    }

    #[test]
    fn an_image_that_lacked_a_surface_begins_again() {
        let mut ack = ticket(1);
        assert!(!ack.note_frame(lacks(1), true, CAMERA));
        assert!(!ack.begins_again, "the surface is still missing");
        assert!(!ack.note_frame(None, false, CAMERA));
        assert!(ack.begins_again);
        assert_eq!(ack.submitted, None);
        ack.begin(Some(2));
        assert!(ack.note_frame(None, true, CAMERA));
        assert_eq!(ack.submitted, Some((2, 1, 1)));
    }

    #[test]
    fn a_surface_that_never_comes_ends_the_take_with_its_name() {
        let mut ack = ticket(1);
        for _ in 1..MAX_FRAMES_WITHOUT_PROGRESS {
            ack.note_frame(lacks(3), false, CAMERA);
        }
        assert_eq!(ack.problem, None);
        ack.note_frame(lacks(2), false, CAMERA);
        assert_eq!(ack.problem, None, "one of them arrived");
        for _ in 1..MAX_FRAMES_WITHOUT_PROGRESS {
            ack.note_frame(lacks(2), false, CAMERA);
        }
        let problem = ack.problem.expect("nothing more arrives");
        let text = problem.describe(|named| {
            assert_eq!(named, entity(7));
            "`/World/Wall`".into()
        });
        assert!(
            text.starts_with("`/World/Wall` ")
                && text.contains("texture")
                && text.contains("1 more"),
            "{text}"
        );
    }

    #[test]
    fn a_pipeline_may_take_its_time_and_the_scene_may_not() {
        for (missing, ends) in [(Missing::Pipelines, false), (Missing::Scene, true)] {
            let mut ack = ticket(1);
            for _ in 0..MAX_FRAMES_WITHOUT_PROGRESS {
                ack.note_frame(Some(missing), false, CAMERA);
            }
            assert_eq!(ack.problem.is_some(), ends, "{missing:?}");
        }
    }

    #[test]
    fn a_wait_names_what_it_waits_for() {
        let mut waiting = Waiting::default();
        let missing = lacks(2).expect("two surfaces");
        assert_eq!(waiting.note(Some(missing)), None);
        let text = missing.describe(|named| {
            assert_eq!(named, entity(7));
            "`/World/Wall`".into()
        });
        assert!(
            text.contains("`/World/Wall`") && text.contains("2 missing"),
            "{text}"
        );
    }

    #[test]
    fn a_wrong_value_names_the_surface() {
        let text = ImageProblem::WrongSurface {
            entity: Some(entity(7)),
            paths: 12,
        }
        .describe(|named| {
            assert_eq!(named, entity(7));
            "`/World/Tank`".into()
        });
        assert!(
            text.starts_with("`/World/Tank` ") && text.contains("12 paths"),
            "{text}"
        );
    }

    #[test]
    fn a_camera_that_never_rests_ends_the_take() {
        let mut ack = ticket(8);
        for _ in 0..MAX_RESTARTS {
            ack.note_frame(None, true, entity(3));
        }
        assert_eq!(ack.problem, None);
        ack.note_frame(None, true, entity(3));
        assert_eq!(ack.problem, Some(ImageProblem::CameraMoves(entity(3))));
    }
}
