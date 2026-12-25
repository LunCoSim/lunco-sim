//! When a publisher of exposures runs.
//!
//! A publisher that reads live values runs at the exposure rate:
//! `publish.run_if(publication_due())`. A publisher whose values all come from
//! resources runs only when one of them changed:
//! `publish.run_if(republish_when!(NAMESPACE; Catalog, Selection))`. It then
//! costs nothing while idle, and still publishes when the namespace is empty:
//! at the start, and after a scene change retired what it had published.
//!
//! Give a panel's publisher the workbench snapshot as an input when it also has
//! a visibility condition, so that it publishes when the panel is shown: every
//! condition of a system is evaluated each frame, and a change that arrives
//! while the panel is hidden is otherwise spent.
//!
//! A publisher whose result also depends on time runs at the exposure rate. One
//! that makes a form follow the application is such a publisher: a field the
//! user has just changed is held for a while and released later.

use bevy::prelude::*;

use crate::{EXPOSURE_UPDATE_HZ, EngineExposures};

/// A run condition that is true once per exposure period, in real time.
pub fn publication_due() -> impl FnMut(Res<Time<Real>>) -> bool + Clone {
    bevy::time::common_conditions::on_real_timer(std::time::Duration::from_secs_f32(
        1.0 / EXPOSURE_UPDATE_HZ,
    ))
}

/// A run condition that is true while nothing is published under `namespace`.
pub fn unpublished(
    namespace: &'static str,
) -> impl Fn(Option<Res<EngineExposures>>) -> bool + Clone {
    move |exposures| exposures.is_some_and(|exposures| !exposures.surfaces.contains_key(namespace))
}

/// A run condition for the publisher of a namespace: true when one of the
/// named resources changed, and while the namespace has nothing published.
///
/// ```ignore
/// app.add_systems(Update, publish_tools.run_if(republish_when!(TOOLS; ToolState, ToolRegistry)));
/// ```
#[macro_export]
macro_rules! republish_when {
    ($namespace:expr; $($input:ty),+ $(,)?) => {{
        use ::bevy::ecs::schedule::SystemCondition as _;
        // Eager, so that every input's change is seen in the frame it happens.
        $crate::unpublished($namespace)
            $(.or_eager(::bevy::ecs::schedule::common_conditions::resource_exists_and_changed::<$input>))+
    }};
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Resource, Default)]
    struct Input(u32);
    #[derive(Resource, Default)]
    struct Runs(u32);

    #[test]
    fn a_publisher_runs_on_a_change_and_while_its_namespace_is_empty() {
        let mut app = App::new();
        app.init_resource::<EngineExposures>()
            .init_resource::<Input>()
            .init_resource::<Runs>()
            .add_systems(
                Update,
                (|mut runs: ResMut<Runs>, mut exposures: ResMut<EngineExposures>| {
                    runs.0 += 1;
                    exposures.writer("probe").property("value", "set");
                })
                .run_if(republish_when!("probe"; Input)),
            );
        app.update();
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<Runs>().0,
            1,
            "idle frames do not publish"
        );
        app.world_mut().resource_mut::<Input>().0 = 1;
        app.update();
        app.update();
        assert_eq!(
            app.world().resource::<Runs>().0,
            2,
            "a changed input publishes once"
        );
        app.world_mut()
            .resource_mut::<EngineExposures>()
            .remove_surface("probe");
        app.update();
        assert_eq!(
            app.world().resource::<Runs>().0,
            3,
            "an emptied namespace is filled again"
        );
    }
}
