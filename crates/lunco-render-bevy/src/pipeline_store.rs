//! Keeps the pipelines the graphics driver has compiled between starts.
//!
//! Drivers keep such a store themselves, but one for all applications, and a full
//! one takes nothing new: NVIDIA's stops at 1 GiB. Every start then compiles each
//! pipeline again, for tens of seconds in a large scene. This store belongs to
//! LunCoSim and lies in its cache folder, one entry per graphics card. Only Vulkan
//! has one. `wgpu` starts an empty store when the driver has changed.

use bevy::prelude::*;
use bevy::render::render_resource::PipelineCache;
use bevy::render::renderer::{RenderAdapterInfo, RenderDevice};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::tasks::IoTaskPool;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NAMESPACE: &str = "render/pipelines";
const BLOB: &str = "compiled";

/// How long no new pipeline may come before the store is saved.
const SETTLED: Duration = Duration::from_secs(2);

/// A driver never drops a pipeline from its store, so the ones of changed shaders
/// add up. A larger store is not read, and the next save replaces it.
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Resource)]
struct PipelineStore {
    driver_cache: wgpu::PipelineCache,
    directory: PathBuf,
    pending: Pending,
}

/// Decides when a save is due.
#[derive(Default)]
struct Pending {
    saved: usize,
    seen: usize,
    since: Option<Instant>,
}

impl Pending {
    /// Whether to save the `created` pipelines now. `compiling` says that some of
    /// them are not ready.
    fn due(&mut self, created: usize, compiling: bool, now: Instant) -> bool {
        if created == self.saved {
            return false;
        }
        if compiling || created != self.seen || self.since.is_none() {
            self.seen = created;
            self.since = Some(now);
            return false;
        }
        let due = self.since.is_some_and(|since| now - since >= SETTLED);
        if due {
            self.saved = created;
            self.since = None;
        }
        due
    }
}

pub(super) fn build(app: &mut App) {
    let Some(render) = app.get_sub_app_mut(RenderApp) else {
        return;
    };
    render.add_systems(RenderStartup, open).add_systems(
        Render,
        save.in_set(RenderSystems::Cleanup)
            .run_if(resource_exists::<PipelineStore>),
    );
}

fn open(
    mut commands: Commands,
    device: Res<RenderDevice>,
    adapter: Res<RenderAdapterInfo>,
    mut pipelines: ResMut<PipelineCache>,
) {
    if !device.features().contains(wgpu::Features::PIPELINE_CACHE) {
        return;
    }
    let Some(key) = wgpu::util::pipeline_cache_key(&adapter) else {
        return;
    };
    let directory = lunco_assets_core::cache_dir().join(NAMESPACE).join(key);
    let data = lunco_precompute::load_blob(&directory, BLOB).filter(|data| data.len() <= MAX_BYTES);
    // SAFETY: the data came from `PipelineCache::get_data`: only `write`
    // makes this entry of the user's own cache folder, and its checksum was verified.
    let driver_cache = unsafe {
        device
            .wgpu_device()
            .create_pipeline_cache(&wgpu::PipelineCacheDescriptor {
                label: Some("lunco_pipeline_store"),
                data: data.as_deref(),
                fallback: true,
            })
    };
    pipelines.set_driver_cache(Some(driver_cache.clone()));
    commands.insert_resource(PipelineStore {
        driver_cache,
        directory,
        pending: Pending::default(),
    });
}

fn save(pipelines: Res<PipelineCache>, mut store: ResMut<PipelineStore>) {
    let created = pipelines.pipelines().count();
    let compiling = pipelines.waiting_pipelines().next().is_some();
    if !store.pending.due(created, compiling, Instant::now()) {
        return;
    }
    let driver_cache = store.driver_cache.clone();
    let directory = store.directory.clone();
    IoTaskPool::get()
        .spawn(async move { write(&driver_cache, &directory) })
        .detach();
}

/// Saves what was compiled since the last save, on the calling thread. For a
/// render World that closes: a short run must not compile the same again.
pub fn save_compiled_pipelines(render: &World) {
    let Some((store, pipelines)) = render
        .get_resource::<PipelineStore>()
        .zip(render.get_resource::<PipelineCache>())
    else {
        return;
    };
    if store.pending.saved != pipelines.pipelines().count() {
        write(&store.driver_cache, &store.directory);
    }
}

fn write(driver_cache: &wgpu::PipelineCache, directory: &Path) {
    let Some(data) = driver_cache.get_data() else {
        return;
    };
    if lunco_precompute::load_blob(directory, BLOB).as_ref() == Some(&data) {
        return;
    }
    if let Err(error) = lunco_precompute::store_blob(directory, BLOB, &data) {
        warn!("[render] compiled pipelines were not saved: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_save_waits_until_no_pipeline_has_come_for_a_while() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut pending = Pending::default();
        assert!(!pending.due(0, false, at(0)), "nothing to save");
        assert!(!pending.due(4, true, at(1)));
        assert!(!pending.due(4, true, at(9)), "still compiling");
        assert!(!pending.due(5, false, at(10)), "a new one has just come");
        assert!(!pending.due(5, false, at(11)));
        assert!(pending.due(5, false, at(12)));
        assert!(!pending.due(5, false, at(60)), "already saved");
        assert!(!pending.due(6, false, at(61)));
        assert!(pending.due(6, false, at(63)));
    }
}
