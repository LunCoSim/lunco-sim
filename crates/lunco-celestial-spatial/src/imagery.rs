//! Body imagery, delivered by the **asset system** rather than by this crate.
//!
//! A celestial body's radius, GM and rotation are physics and live in code.
//! What it LOOKS like is data, and data that is far too big for git: the Blue
//! Marble mosaic and the LROC colour map are hundreds of megabytes of source
//! that get resized into 4K textures. So they are DECLARED in this crate's
//! manifest (`assets/manifests/celestial.toml`). The desktop application
//! prepares the default maps in the background when missing.
//!
//! There is deliberately no path to a texture anywhere in this crate, and no
//! compiled-in copy of the manifest either. The declaration is DATA read from
//! the shipped asset library at startup; the entry names the body it belongs to
//! (`[earth.body] naif_id = 399`), and this module walks the registry looking
//! for that sub-table. Adding imagery for Mars is a `.toml` edit — no rebuild,
//! no code change; removing a dataset removes the imagery. The engine never
//! learns a filename.
//!
//! Three ways the bytes arrive, one code path for all of them:
//!
//! - downloaded now — the registry flips to `Installed` and the next frame binds
//! - cached from an earlier run — installed at startup, bound on the first frame
//! - shipped inside a package (`assets/textures/earth.ktx2`) — likewise
//!   installed, because the registry probes the authored/package root as well
//!   as the global cache
//!
//! Without an installed or authored raster, a body renders its authored base
//! colour (ocean blue, regolith grey). That is the complete fallback appearance;
//! the dataset raster is applied as the albedo when it is available.

use bevy::image::{ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor};
use bevy::prelude::*;
use lunco_materials::{ColorMip, PreparedShaderImage, ShaderTexture};
use lunco_materials::{ParamValue, TextureLayer};
use serde::Deserialize;

use crate::globe_lod::{GlobeLod, GlobeTiles};
use lunco_celestial::CelestialBody;

/// The `[<key>.body]` sub-table of a manifest entry: which body these pixels
/// are of. Domain metadata rides with the declaration that produced the bytes —
/// `lunco-assets` carries it verbatim and never interprets it.
#[derive(Deserialize)]
struct BodyImageryDecl {
    /// NAIF id of the body (399 Earth, 301 Moon).
    naif_id: i32,
}

/// Globes already dressed — so the scan is a no-op after the first frame that
/// finds each one, and a re-bind never churns the tile set. The source is
/// retained with the entity: an authored map can be removed or replaced during
/// a live scene rebuild, and the dataset must then be allowed to take over.
///
/// Keyed on the GLOBE ENTITY, not on the NAIF id. Keying on the id made this a
/// scene-lifetime fact stored in a world-lifetime resource: teardown despawns
/// every globe (`teardown_celestial_scene`) but could not despawn a
/// number in a `Vec`, so the next scene's Earth was skipped as "already bound"
/// and rendered ocean blue forever — visible only when a session loaded a second
/// celestial scene, which is why the sandbox always looked right. An entity is
/// the thing that actually dies, so the memo now dies with it and no teardown
/// has to remember this resource exists.
#[derive(Resource, Default)]
pub(crate) struct BoundBodyImagery(
    bevy::platform::collections::HashMap<Entity, BoundBodyImagerySource>,
);

#[derive(Debug, Clone)]
enum BoundBodyImagerySource {
    Authored,
    Dataset {
        image: Handle<PreparedShaderImage<ColorMip>>,
        rank: DatasetRank,
    },
}

/// Which dataset dresses a body when several declare it. A Twin's own map
/// outranks the engine's, and replaces it once it is ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum DatasetRank {
    Engine,
    Twin,
}

impl DatasetRank {
    fn of(entry: &lunco_assets_datasets::DatasetEntry) -> Self {
        match entry.scope {
            lunco_assets_datasets::DatasetScope::Engine => Self::Engine,
            lunco_assets_datasets::DatasetScope::Twin { .. } => Self::Twin,
        }
    }

    /// Whether a dataset of this rank may dress a globe that wears `bound`.
    fn replaces(self, bound: Option<&BoundBodyImagerySource>) -> bool {
        match bound {
            None => true,
            Some(BoundBodyImagerySource::Authored) => false,
            Some(BoundBodyImagerySource::Dataset { rank, .. }) => self > *rank,
        }
    }
}

impl BoundBodyImagery {
    /// Dataset raster that remains the globe's albedo when its authored
    /// non-texture look is refreshed.
    pub(crate) fn dataset_image(
        &self,
        globe: Entity,
    ) -> Option<Handle<PreparedShaderImage<ColorMip>>> {
        match self.0.get(&globe) {
            Some(BoundBodyImagerySource::Dataset { image, .. }) => Some(image.clone()),
            Some(BoundBodyImagerySource::Authored) | None => None,
        }
    }
}

/// Imagery requests that are still being decoded by Bevy's asset pipeline.
///
/// Do not build globe materials against the temporary fallback image. Waiting
/// for a ready raster avoids a throwaway tile/material pass and guarantees a
/// cold cache cannot leave a body looking permanently untextured.
#[derive(Resource, Default)]
pub(crate) struct PendingBodyImagery {
    inflight: Vec<(DatasetRank, PendingBodyImage)>,
    /// Authored maps are retained until the asset server publishes readiness.
    authored: Vec<PendingBodyImage>,
    ready: bevy::platform::collections::HashSet<AssetId<PreparedShaderImage<ColorMip>>>,
    /// Authored maps whose asset load failed, and how many times. A scene-authored
    /// choice remains authoritative even when its bytes are unavailable, so the
    /// dataset default is not allowed to replace it after the bounded retry.
    authored_attempts: bevy::platform::collections::HashMap<String, u8>,
    /// Datasets whose load has failed, and how many times. A dataset that has
    /// reached [`MAX_IMAGERY_ATTEMPTS`] is never re-issued — the give-up path
    /// this map exists for.
    ///
    /// Keyed by globally unique dataset id, not by globe entity: the bytes are what failed,
    /// and they fail the same way for whichever globe asks next. A scene
    /// reload therefore does NOT reset a give-up (it is a property of the
    /// file), and the give-up stands for the rest of the session. The entry is
    /// dropped only when the dataset stops being installed — uninstalling and
    /// re-downloading it is the way back, which is the same place the user
    /// fixes the underlying problem.
    attempts: bevy::platform::collections::HashMap<String, u8>,
}

/// How many times one dataset's raster may be handed to the asset server before
/// this module stops asking.
///
/// A COUNT, not a wall-clock deadline, because unlike a scene load there is no
/// long-running operation to wait out: `load_state` is already terminal when it
/// reads `Failed`, so each retry resolves within a frame or two and three of
/// them cost microseconds. Not one, so a globe that is replaced mid-decode (a
/// scene swap) still gets another go; not unbounded, because the pre-fix
/// behaviour — re-issue plus a `warn!` every frame, forever — is exactly what
/// this bounds.
const MAX_IMAGERY_ATTEMPTS: u8 = 3;

/// Load an equirectangular body map with longitude wrapping at the sampler.
/// The globe shader derives longitude per fragment from body-fixed direction;
/// repeat addressing makes the anti-meridian's two coordinate representations
/// sample the same texels.
fn load_body_image(
    asset_server: &AssetServer,
    path: bevy::asset::AssetPath<'static>,
    anisotropy: u16,
) -> Handle<PreparedShaderImage<ColorMip>> {
    asset_server
        .load_builder()
        .with_settings(move |settings: &mut ImageLoaderSettings| {
            let mut sampler = ImageSamplerDescriptor::linear();
            sampler.set_anisotropic_filter(anisotropy);
            sampler.address_mode_u = bevy::image::ImageAddressMode::Repeat;
            sampler.address_mode_v = bevy::image::ImageAddressMode::ClampToEdge;
            settings.sampler = ImageSampler::Descriptor(sampler);
        })
        .load::<PreparedShaderImage<ColorMip>>(path)
}

/// Telemetry event published when a body's imagery is given up on.
///
/// Published at [`lunco_telemetry_core::Severity::Error`] so the workbench status bar's
/// error-telemetry observer surfaces it. Silent give-up is indistinguishable
/// from "this body simply has no
/// imagery declared", which is a legitimate state — the user has to be told
/// which it is. The payload is a human-readable string naming the dataset and
/// the body.
pub(crate) const BODY_IMAGERY_FAILED: &str = "BODY_IMAGERY_FAILED";

struct PendingBodyImage {
    naif_id: i32,
    dataset_key: String,
    image: Handle<PreparedShaderImage<ColorMip>>,
}

/// Bind an albedo map onto a globe's look and NEUTRALISE the body colour.
///
/// `surface_color` is the body's untextured appearance (ocean blue, regolith
/// grey), and `blueprint.wesl` MULTIPLIES it by the albedo sample. That is what
/// makes an unbound albedo — Bevy's white fallback — render as the body colour
/// exactly. Bind real imagery without touching it and the same multiply becomes
/// a tint: Blue Marble came out through `[0.13, 0.32, 0.66]`, so the oceans went
/// near-black-blue and every continent lost its warmth ("Earth is too blue").
///
/// The colour and the map are two answers to ONE question, so binding a map has
/// to retire the colour. White is the identity of the multiply, which is the
/// whole reason the untextured path works — the texture then reproduces its own
/// pixels. Both binding paths (authored map, dataset default) go through here so
/// they cannot disagree.
pub(crate) fn bind_albedo(
    look: &lunco_materials::ShaderLook,
    image: Handle<PreparedShaderImage<ColorMip>>,
) -> lunco_materials::ShaderLook {
    look.clone()
        .with("surface_color", ParamValue::Vec3([1.0, 1.0, 1.0]))
        .with_texture(TextureLayer::Albedo, ShaderTexture::Color(image))
}

/// Adopt a body map AUTHORED on the body prim
/// (`asset lunco:body:albedoMap = @…@`) onto that body's globe.
///
/// Beats the dataset default and is not beaten by it: the globe is recorded
/// in [`BoundBodyImagery`], so a dataset installed later leaves an
/// author's choice alone. Scene content outranks an engine-wide default —
/// the same rule `adopt_authored_body_look` follows for full Materials, which
/// in turn outranks this, since a Material says strictly more.
pub(crate) fn adopt_authored_body_albedo(
    q_decl: Query<(&crate::CelestialBodyDecl, &crate::AuthoredBodyAlbedo)>,
    asset_server: Res<AssetServer>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    images: Res<Assets<PreparedShaderImage<ColorMip>>>,
    mut image_events: MessageReader<AssetEvent<PreparedShaderImage<ColorMip>>>,
    mut bound: ResMut<BoundBodyImagery>,
    mut pending: ResMut<PendingBodyImagery>,
    mut q_globes: Query<(Entity, &CelestialBody, &mut GlobeLod, &mut GlobeTiles)>,
    mut commands: Commands,
) {
    let profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(error) => {
            error!("[celestial] image quality rejected: {error}");
            return;
        }
    };
    // A live USD edit may replace or remove the authored asset while an old
    // request is still decoding. Keep only requests represented by the current
    // declaration, so an obsolete handle can never win the precedence rule.
    let authored_assets: bevy::platform::collections::HashMap<i32, String> = q_decl
        .iter()
        .map(|(decl, albedo)| (decl.naif, albedo.asset.clone()))
        .collect();
    pending.authored.retain(|request| {
        authored_assets
            .get(&request.naif_id)
            .is_some_and(|asset| asset == &request.dataset_key)
    });
    pending
        .authored_attempts
        .retain(|asset, _| authored_assets.values().any(|current| current == asset));

    // If the authored declaration was removed, release its ownership mark.
    // The dataset system runs first in the chain, so it will see the released
    // globe on the next frame and may bind the installed default.
    bound.0.retain(|globe, source| {
        if !matches!(source, BoundBodyImagerySource::Authored) {
            return true;
        }
        q_globes.iter().any(|(entity, body, _, _)| {
            entity == *globe && authored_assets.contains_key(&body.ephemeris_id)
        })
    });

    for event in image_events.read() {
        match event {
            AssetEvent::Added { id }
            | AssetEvent::Modified { id }
            | AssetEvent::LoadedWithDependencies { id } => {
                pending.ready.insert(*id);
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                pending.ready.remove(id);
            }
        }
    }
    for (decl, albedo) in &q_decl {
        if !q_globes
            .iter()
            .any(|(_, body, _, _)| body.ephemeris_id == decl.naif)
        {
            continue; // globe not built yet; reconcile again on the next frame
        }
        if pending
            .authored_attempts
            .get(&albedo.asset)
            .is_some_and(|n| *n >= MAX_IMAGERY_ATTEMPTS)
        {
            continue;
        }
        if !pending
            .authored
            .iter()
            .any(|r| r.naif_id == decl.naif && r.dataset_key == albedo.asset)
        {
            let path = match lunco_assets_core::asset_path::load_asset_path(
                &albedo.asset,
                None,
                None,
                None,
            ) {
                Ok(path) => path,
                Err(error) => {
                    error!("[celestial] authored imagery rejected: {error}");
                    continue;
                }
            };
            let image = load_body_image(
                &asset_server,
                path,
                profile.terrain_derived_texture_anisotropy,
            );
            // If the globe appeared after the asset event, capture the already
            // resident asset once; steady state is driven by AssetEvent<Image].
            if images.get(image.id()).is_some() {
                pending.ready.insert(image.id());
            }
            pending.authored.push(PendingBodyImage {
                naif_id: decl.naif,
                dataset_key: albedo.asset.clone(),
                image,
            });
        }
    }
    for request in std::mem::take(&mut pending.authored) {
        if asset_server.load_state(&request.image).is_failed() {
            let attempts = pending
                .authored_attempts
                .entry(request.dataset_key.clone())
                .or_insert(0);
            *attempts += 1;
            if *attempts < MAX_IMAGERY_ATTEMPTS {
                warn!(
                    "[celestial] authored imagery '{}' for body {} failed to load \
                     (attempt {attempts}/{MAX_IMAGERY_ATTEMPTS}) — retrying",
                    request.dataset_key, request.naif_id
                );
                continue;
            }
            error!(
                "[celestial] authored imagery '{}' for body {} failed to load \
                 {MAX_IMAGERY_ATTEMPTS} times — keeping the body's untextured colour",
                request.dataset_key, request.naif_id
            );
            commands.trigger(lunco_telemetry_core::TelemetryEvent {
                name: BODY_IMAGERY_FAILED.into(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Error,
                data: lunco_telemetry_core::TelemetryValue::String(format!(
                    "authored imagery '{}' for body {} failed to load after \
                     {MAX_IMAGERY_ATTEMPTS} attempts — body renders untextured",
                    request.dataset_key, request.naif_id
                )),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
            continue;
        }
        if !pending.ready.contains(&request.image.id()) {
            pending.authored.push(request);
            continue;
        }
        let Some((globe, _, mut lod, tiles)) = q_globes
            .iter_mut()
            .find(|(_, body, _, _)| body.ephemeris_id == request.naif_id)
        else {
            pending.authored.push(request);
            continue;
        };
        lod.look = bind_albedo(&lod.look, request.image.clone());
        apply_look_to_tiles(&tiles, &lod, &mut commands);
        bound.0.insert(globe, BoundBodyImagerySource::Authored);
        info!(
            "[celestial] body {} took the ready imagery authored on its prim ({})",
            request.naif_id, request.dataset_key
        );
    }
}

/// Put a new globe look on every existing tile immediately.
///
/// A globe tile owns a cloned [`ShaderLook`]. Changing `GlobeLod::look` alone
/// therefore changes only future tiles. Updating the component in place lets
/// the render binder replace its material as soon as the image is ready, with
/// no deferred despawn/respawn window and no dependence on LOD activity.
pub(crate) fn apply_look_to_tiles(tiles: &GlobeTiles, lod: &GlobeLod, commands: &mut Commands) {
    let look = lod.render_look(tiles.last_solve_handoff.as_ref());
    for entity in tiles.resident.values() {
        commands.entity(*entity).try_insert(look.clone());
    }
    for (entity, _, _) in &tiles.retiring {
        commands.entity(*entity).try_insert(look.clone());
    }
}

/// The NAIF id a dataset declares imagery for, or `None` when it declares none.
///
/// Split out from the system so the *decision* is testable without an ECS
/// world: everything downstream is a query and a look assignment.
fn declared_body(entry: &lunco_assets_datasets::DatasetEntry) -> Option<i32> {
    match entry.spec.domain::<BodyImageryDecl>("body") {
        Some(Ok(d)) => Some(d.naif_id),
        // A typo'd `[*.body]` table must be loud: it reads as "this dataset
        // simply has no imagery", which is indistinguishable from a texture
        // that silently never appears.
        Some(Err(e)) => {
            warn!(
                "[celestial] dataset '{}' has a malformed [body] table: {e}",
                entry.key
            );
            None
        }
        None => None,
    }
}

/// Bind every installed dataset that names a body to that body's globe.
///
/// Runs before the LOD update so a look and the tiles carrying it land in the
/// same frame, exactly as [`adopt_authored_body_look`](crate::big_space_setup::adopt_authored_body_look)
/// does — and loses to it deliberately: a scene that AUTHORS a material on the
/// body prim has said what it wants, and a downloaded default must not overrule
/// content.
pub(crate) fn bind_dataset_body_imagery(
    registry: Option<Res<lunco_assets_datasets::DatasetRegistry>>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    asset_server: Res<AssetServer>,
    quality: Res<lunco_render::RenderingQualitySettings>,
    authored: Query<&crate::CelestialBodyDecl, With<crate::AuthoredBodyAlbedo>>,
    mut bound: ResMut<BoundBodyImagery>,
    mut pending: ResMut<PendingBodyImagery>,
    mut q_globes: Query<(Entity, &CelestialBody, &mut GlobeLod, &mut GlobeTiles)>,
    mut commands: Commands,
) {
    let profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(error) => {
            error!("[celestial] image quality rejected: {error}");
            return;
        }
    };
    let Some(registry) = registry else { return };
    // Forget globes that no longer exist, so a long session that loads many
    // scenes does not accumulate dead ids. Before the empty check: the
    // torn-down world is exactly when there is most to forget.
    bound.0.retain(|globe, _| q_globes.contains(*globe));
    // A dataset that is no longer installed cannot fail again until it is
    // re-installed, and a re-install is a new set of bytes — so it earns a
    // fresh budget. Done here (not on the `is_installed` continue below) so it
    // also runs on the frame a dataset is uninstalled.
    if !pending.attempts.is_empty() {
        pending.attempts.retain(|id, _| {
            registry
                .entries()
                .iter()
                .any(|e| &e.id == id && e.available())
        });
    }
    if q_globes.is_empty() {
        return;
    }
    for entry in registry.entries() {
        if !entry.available() {
            continue;
        }
        let Some(naif_id) = declared_body(entry) else {
            continue;
        };
        // An authored map is an explicit scene fact. It blocks the optional
        // dataset default before loading begins, so dataset readiness order
        // cannot make the default win. If the authored asset later fails, the
        // body keeps its base colour rather than silently changing authority.
        if authored.iter().any(|decl| decl.naif == naif_id) {
            continue;
        }
        // Given up on: do not hand it to the asset server again. Without this
        // the failure arm below dropped the request without recording anything,
        // so the next frame re-issued the same doomed load forever.
        if pending
            .attempts
            .get(&entry.id)
            .is_some_and(|n| *n >= MAX_IMAGERY_ATTEMPTS)
        {
            continue;
        }
        let rank = DatasetRank::of(entry);
        if pending
            .inflight
            .iter()
            .any(|(other, r)| r.naif_id == naif_id && *other >= rank)
        {
            continue;
        }
        let Some((globe, _, _lod, _tiles)) = q_globes
            .iter_mut()
            .find(|(_, body, _, _)| body.ephemeris_id == naif_id)
        else {
            continue; // body not in this scene — nothing to dress
        };
        if !rank.replaces(bound.0.get(&globe)) {
            continue;
        }

        // The URI, not the path: `lunco://` searches packaged assets and the
        // shared pool, so this one string resolves whether the file shipped
        // with the build or was downloaded a moment ago. A Twin's file is read
        // through its live mount.
        let uri = match entry.mounted_artifact_uri(roots.as_deref()) {
            Ok(uri) => uri,
            Err(error) => {
                error!("[celestial] dataset imagery has no address: {error}");
                continue;
            }
        };
        let path = match lunco_assets_core::asset_path::load_asset_path(&uri, None, None, None) {
            Ok(path) => path,
            Err(error) => {
                error!("[celestial] dataset imagery rejected: {error}");
                continue;
            }
        };
        pending.inflight.push((
            rank,
            PendingBodyImage {
                naif_id,
                dataset_key: entry.id.clone(),
                image: load_body_image(
                    &asset_server,
                    path,
                    profile.terrain_derived_texture_anisotropy,
                ),
            },
        ));
    }

    let mut still_loading = Vec::new();
    for (rank, request) in std::mem::take(&mut pending.inflight) {
        if asset_server.load_state(&request.image).is_failed() {
            let attempts = pending
                .attempts
                .entry(request.dataset_key.clone())
                .or_insert(0);
            *attempts += 1;
            if *attempts < MAX_IMAGERY_ATTEMPTS {
                // Budget left: drop the handle and let the issuing loop above
                // ask again next frame.
                warn!(
                    "[celestial] imagery dataset '{}' for body {} failed to load \
                     (attempt {attempts}/{MAX_IMAGERY_ATTEMPTS}) — retrying",
                    request.dataset_key, request.naif_id
                );
                continue;
            }
            // Give up, once, loudly, and where the user can see it. The body
            // keeps its untextured appearance, which is a complete look — but
            // it is now an EXPLAINED one.
            error!(
                "[celestial] imagery dataset '{}' for body {} failed to load \
                 {MAX_IMAGERY_ATTEMPTS} times — giving up; the body will render \
                 its untextured colour. Check that the processed texture exists \
                 in the asset cache and is a decodable image.",
                request.dataset_key, request.naif_id
            );
            commands.trigger(lunco_telemetry_core::TelemetryEvent {
                name: BODY_IMAGERY_FAILED.into(),
                source: 0,
                severity: lunco_telemetry_core::Severity::Error,
                data: lunco_telemetry_core::TelemetryValue::String(format!(
                    "imagery dataset '{}' for body {} failed to load after \
                     {MAX_IMAGERY_ATTEMPTS} attempts — body renders untextured",
                    request.dataset_key, request.naif_id
                )),
                timestamp: 0.0,
                sim_secs: 0.0,
                sim_tick: 0,
            });
            continue;
        }
        if !asset_server.load_state(&request.image).is_loaded() {
            still_loading.push((rank, request));
            continue;
        }
        let Some((globe, _, mut lod, tiles)) = q_globes
            .iter_mut()
            .find(|(_, body, _, _)| body.ephemeris_id == request.naif_id)
        else {
            continue;
        };
        // The globe may have been replaced while the raster decoded, and the new
        // one may already carry an authored map or a dataset of higher rank.
        if !rank.replaces(bound.0.get(&globe)) {
            continue;
        }

        let naif_id = request.naif_id;
        lod.look = bind_albedo(&lod.look, request.image.clone());
        apply_look_to_tiles(&tiles, &lod, &mut commands);
        bound.0.insert(
            globe,
            BoundBodyImagerySource::Dataset {
                image: request.image.clone(),
                rank,
            },
        );
        info!(
            "[celestial] body {naif_id} took its ready imagery from dataset '{}'",
            request.dataset_key
        );
    }
    pending.inflight = still_loading;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_assets_datasets::DatasetRegistry;

    /// A dataset with no `[*.body]` table is simply not body imagery.
    #[test]
    fn a_dataset_without_a_body_table_declares_no_imagery() {
        let mut r = DatasetRegistry::default();
        r.register(
            toml::from_str(
                r#"
[some_vectors]
name = "Vectors"
url = "https://example.invalid/data.csv"
dest = "data/v.csv"
"#,
            )
            .unwrap(),
            "other",
        );
        assert_eq!(declared_body(&r.entries()[0]), None);
    }

    /// A Twin's map replaces the engine's whichever arrives first, never the
    /// other way round, and neither replaces a map authored in the scene.
    #[test]
    fn a_twin_dataset_outranks_the_engine_and_not_the_scene() {
        let map = |key: &str| {
            toml::from_str(&format!(
                "[{key}]\nname = \"{key}\"\nurl = \"https://example.invalid/{key}.jpg\"\n\
                 dest = \"textures/{key}.jpg\"\n[{key}.body]\nnaif_id = 399\n"
            ))
            .unwrap()
        };
        let mut r = DatasetRegistry::default();
        r.register(map("stock"), "celestial");
        r.register_scoped(
            map("sharp"),
            "twin",
            lunco_assets_datasets::DatasetScope::Twin {
                source_identity: "twin".into(),
                authority: None,
                display_name: "twin".into(),
                root: std::env::temp_dir(),
            },
        );
        let ranks: Vec<_> = r.entries().iter().map(DatasetRank::of).collect();
        assert_eq!(ranks, [DatasetRank::Engine, DatasetRank::Twin]);

        let wearing = |rank| BoundBodyImagerySource::Dataset {
            image: Handle::default(),
            rank,
        };
        let (stock, sharp) = (wearing(DatasetRank::Engine), wearing(DatasetRank::Twin));
        assert!(DatasetRank::Engine.replaces(None));
        assert!(DatasetRank::Twin.replaces(Some(&stock)));
        assert!(!DatasetRank::Engine.replaces(Some(&sharp)));
        assert!(!DatasetRank::Twin.replaces(Some(&sharp)));
        assert!(!DatasetRank::Twin.replaces(Some(&BoundBodyImagerySource::Authored)));
    }
}
