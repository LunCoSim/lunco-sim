//! Resolve the shared render-quality catalog from authored application policy.
//!
//! Mesh generation and scene projection consume these settings in graphical
//! and headless hosts. GPU recovery is a separate presentation concern.

use bevy::prelude::*;
use lunco_settings::{AppSettingsExt, Settings};

use crate::{RenderingQuality, RenderingQualityProfiles, RenderingQualitySettings};

/// Update set for the Rhai-backed profile catalog and selected settings.
#[derive(SystemSet, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RenderQualityPolicySet;

/// Install the typed bridge between authored quality profiles and shared
/// runtime settings. The authored policy owns profile values; this plugin
/// validates the complete catalog before publishing it to consumers.
pub struct RenderQualityPolicyPlugin;

impl Plugin for RenderQualityPolicyPlugin {
    fn build(&self, app: &mut App) {
        app.register_settings_section::<RenderingQualitySettings>()
            .init_resource::<lunco_hooks::HookRegistry>()
            .init_resource::<RenderingQualityProfiles>()
            .add_systems(Startup, initialize_authored_render_quality_profiles)
            .add_systems(
                Update,
                refresh_authored_render_quality_profiles
                    .in_set(RenderQualityPolicySet)
                    .in_set(lunco_core::RuntimeCycleSet::Presentation)
                    .run_if(render_quality_profiles_stale),
            );
    }
}

fn render_policy_context(
    time: &Time<Real>,
    phase: lunco_core::RuntimePhase,
) -> lunco_core::RuntimeExecutionContext {
    lunco_core::RuntimeExecutionContext {
        target_twin_id: None,
        route: Some(lunco_core::RuntimeRoute::application(
            lunco_core::RuntimeCycle::Presentation,
        )),
        phase,
        clock: lunco_core::RuntimeClock::Presentation,
        time_seconds: Some(time.elapsed_secs_f64()),
        delta_seconds: Some(time.delta_secs_f64()),
        sequence: None,
        producer: None,
    }
}

fn initialize_authored_render_quality_profiles(
    time: Res<Time<Real>>,
    profiles: ResMut<RenderingQualityProfiles>,
    settings: ResMut<RenderingQualitySettings>,
    document: ResMut<Settings>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    load_authored_render_quality_profiles(
        &hooks,
        profiles,
        settings,
        document,
        render_policy_context(&time, lunco_core::RuntimePhase::Initialization),
    );
}

fn refresh_authored_render_quality_profiles(
    time: Res<Time<Real>>,
    profiles: ResMut<RenderingQualityProfiles>,
    settings: ResMut<RenderingQualitySettings>,
    document: ResMut<Settings>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    load_authored_render_quality_profiles(
        &hooks,
        profiles,
        settings,
        document,
        render_policy_context(&time, lunco_core::RuntimePhase::Preparation),
    );
}

/// Load and validate every profile from the typed Rhai policy before consumers
/// project quality-dependent scene visuals. Fresh settings use the authored
/// default; persisted user edits stay authoritative.
fn load_authored_render_quality_profiles(
    hooks: &lunco_hooks::HookRegistry,
    mut profiles: ResMut<RenderingQualityProfiles>,
    mut settings: ResMut<RenderingQualitySettings>,
    mut document: ResMut<Settings>,
    context: lunco_core::RuntimeExecutionContext,
) {
    let previous_preset = settings.preset(&profiles);
    let default_quality = match hooks.invoke_with_context(
        crate::RENDER_DEFAULT_QUALITY_PROFILE_HOOK,
        &[],
        context,
    ) {
        Some(Ok(lunco_hooks::HookValue::Str(id))) => match RenderingQuality::parse_id(&id) {
            Some(quality) => quality,
            None => {
                let reason = format!(
                    "authored default rendering-quality policy returned unknown profile id '{id}'"
                );
                profiles.mark_unavailable(&reason, hooks.generation());
                warn!("[render] {reason}");
                return;
            }
        },
        Some(Err(error)) => {
            let reason = format!("authored default rendering-quality policy failed: {error}");
            profiles.mark_unavailable(&reason, hooks.generation());
            warn!("[render] {reason}");
            return;
        }
        None => {
            let reason = "authored default rendering-quality policy is unavailable".to_string();
            profiles.mark_unavailable(&reason, hooks.generation());
            warn!("[render] {reason}");
            return;
        }
        Some(Ok(value)) => {
            let reason = format!(
                "authored default rendering-quality policy returned {}, expected string",
                value.type_name()
            );
            profiles.mark_unavailable(&reason, hooks.generation());
            warn!("[render] {reason}");
            return;
        }
    };

    let mut loaded = Vec::with_capacity(RenderingQuality::all().len());
    for quality in RenderingQuality::all() {
        let value = match hooks.invoke_with_context(
            crate::RENDER_QUALITY_PROFILE_HOOK,
            &[lunco_hooks::HookValue::str(quality.id())],
            context,
        ) {
            Some(Ok(value)) => value,
            Some(Err(error)) => {
                let reason = format!(
                    "authored rendering-quality policy '{}' failed: {error}",
                    quality.id()
                );
                profiles.mark_unavailable(&reason, hooks.generation());
                warn!("[render] {reason}");
                return;
            }
            None => {
                let reason = format!(
                    "authored rendering-quality policy '{}' is unavailable",
                    quality.id()
                );
                profiles.mark_unavailable(&reason, hooks.generation());
                warn!("[render] {reason}");
                return;
            }
        };
        let profile = match crate::RenderQualityProfile::from_policy_value(&value) {
            Ok(profile) => profile,
            Err(error) => {
                let reason = format!(
                    "authored rendering-quality profile '{}' is invalid: {error}",
                    quality.id()
                );
                profiles.mark_unavailable(&reason, hooks.generation());
                warn!("[render] {reason}");
                return;
            }
        };
        let mut validation = RenderingQualitySettings::default();
        validation.apply_profile(profile);
        if let Err(error) = validation.validate() {
            let reason = format!(
                "authored rendering-quality profile '{}' violates the render contract: {error}",
                quality.id()
            );
            profiles.mark_unavailable(&reason, hooks.generation());
            warn!("[render] {reason}");
            return;
        }
        loaded.push((quality, profile));
    }

    let generation = hooks.generation();
    if let Err(error) = profiles.install(loaded, default_quality, generation) {
        profiles.mark_unavailable(&error, generation);
        warn!("[render] {error}");
        return;
    }
    let selected = select_profile(*settings, &profiles, previous_preset, &mut document);
    settings.set_if_neq(selected);
}

/// The settings a newly loaded catalog leads to. A requested profile, and its
/// reloaded values, apply to this session and stay out of the user's saved
/// Graphics settings.
fn select_profile(
    current: RenderingQualitySettings,
    profiles: &RenderingQualityProfiles,
    previous_preset: Option<RenderingQuality>,
    document: &mut Settings,
) -> RenderingQualitySettings {
    let mut selected = current;
    let for_session = current.has_requested_profile() || document.is_held_for_session(&current);
    if !current.is_profile_initialized() || current.has_requested_profile() {
        if let Err(error) = selected.initialize_profile(profiles) {
            warn!("[render] could not initialize selected quality profile: {error}");
            return current;
        }
    } else if let Some(profile) = previous_preset.and_then(|quality| profiles.get(quality)) {
        selected.apply_profile(profile);
    }
    if for_session && let Err(error) = document.hold_for_session(&selected) {
        warn!(
            "[render] could not keep the requested quality profile out of the saved settings: {error}"
        );
    }
    selected
}

fn render_quality_profiles_stale(
    profiles: Res<RenderingQualityProfiles>,
    hooks: Res<lunco_hooks::HookRegistry>,
) -> bool {
    profiles.is_stale(&hooks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_contexts_use_the_application_presentation_clock() {
        let mut time = Time::<Real>::default();
        time.advance_by(std::time::Duration::from_millis(250));

        for phase in [
            lunco_core::RuntimePhase::Initialization,
            lunco_core::RuntimePhase::Preparation,
        ] {
            let context = render_policy_context(&time, phase);
            assert_eq!(
                context.route,
                Some(lunco_core::RuntimeRoute::application(
                    lunco_core::RuntimeCycle::Presentation,
                ))
            );
            assert_eq!(context.phase, phase);
            assert_eq!(context.clock, lunco_core::RuntimeClock::Presentation);
            assert_eq!(context.time_seconds, Some(0.25));
            assert_eq!(context.delta_seconds, Some(0.25));
            assert_eq!(context.sequence, None);
            assert_eq!(context.producer, None);
            assert!(context.validate().is_ok());
        }
    }

    fn catalog(low_shadow_map_size: u32) -> RenderingQualityProfiles {
        let base = crate::quality::tests::valid_profile();
        let sized = |directional_shadow_map_size| crate::RenderQualityProfile {
            directional_shadow_map_size,
            ..base
        };
        let mut profiles = RenderingQualityProfiles::default();
        profiles
            .install(
                vec![
                    (RenderingQuality::Low, sized(low_shadow_map_size)),
                    (RenderingQuality::Balanced, sized(2048)),
                    (RenderingQuality::High, sized(4096)),
                ],
                RenderingQuality::High,
                0,
            )
            .unwrap();
        profiles
    }

    #[test]
    fn a_requested_profile_and_its_reload_stay_out_of_the_saved_settings() {
        const KEY: &str = <RenderingQualitySettings as lunco_settings::SettingsSection>::KEY;
        let mut app = App::new();
        app.register_settings_section::<RenderingQualitySettings>();
        let saved = |app: &App| app.world().resource::<Settings>().raw(KEY);
        let load = |app: &mut App, profiles: &RenderingQualityProfiles, previous| {
            let current = *app.world().resource::<RenderingQualitySettings>();
            let selected = select_profile(
                current,
                profiles,
                previous,
                &mut app.world_mut().resource_mut::<Settings>(),
            );
            app.insert_resource(selected);
            app.update();
            selected.directional_shadow_map_size
        };

        // The authored default is saved as before.
        assert_eq!(load(&mut app, &catalog(512), None), 4096);
        let high = saved(&app).expect("the default profile is saved");

        app.world_mut()
            .resource_mut::<RenderingQualitySettings>()
            .request_profile(RenderingQuality::Low);
        assert_eq!(load(&mut app, &catalog(512), None), 512);
        assert_eq!(saved(&app), Some(high.clone()));

        assert_eq!(
            load(&mut app, &catalog(1024), Some(RenderingQuality::Low)),
            1024
        );
        assert_eq!(saved(&app), Some(high));

        // A choice made in the Graphics panel is saved.
        app.world_mut()
            .resource_mut::<RenderingQualitySettings>()
            .directional_shadow_map_size = 2048;
        app.update();
        assert_eq!(saved(&app).unwrap()["directional_shadow_map_size"], 2048);
    }
}
