//! Measure what a composed USD scene costs in memory and time.
//!
//! ```text
//! cargo run -p lunco-usd-bevy-stage --example stage_cost -j 4 -- <assets-root> <lunco://scene.usda>
//! ```
//!
//! The scene's layer closure is read once. Then the worker's immutable
//! projection plan and two live canonical stages are built from that same
//! recipe, so the second stage is the extra cost of a window World that keeps
//! its own read-only stage. A counting allocator reports the heap bytes each
//! retains and the peak during its build.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use lunco_usd_bevy_stage::UsdStageProjectionPlan;
use lunco_usd_bevy_stage::canonical::CanonicalStage;
use lunco_usd_compose::recipe::StageClosureLimits;

struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call forwards to `System` with the caller's layout; the
// counters only observe sizes.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let next = unsafe { System.realloc(ptr, layout, new_size) };
        if !next.is_null() {
            if new_size >= layout.size() {
                let live = LIVE.fetch_add(new_size - layout.size(), Ordering::Relaxed)
                    + (new_size - layout.size());
                PEAK.fetch_max(live, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        next
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn mib(bytes: usize) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// Build one value and report the heap it retains and its build peak.
fn measure<T>(label: &str, build: impl FnOnce() -> anyhow::Result<T>) -> anyhow::Result<T> {
    let before = LIVE.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let started = Instant::now();
    let value = build()?;
    let elapsed = started.elapsed();
    let retained = LIVE.load(Ordering::Relaxed).saturating_sub(before);
    let peak = PEAK.load(Ordering::Relaxed).saturating_sub(before);
    println!(
        "{label:<22} retained {:>8.2} MiB  build peak {:>8.2} MiB  {:>8.1} ms",
        mib(retained),
        mib(peak),
        elapsed.as_secs_f64() * 1000.0
    );
    Ok(value)
}

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(assets_root), Some(scene)) = (args.next(), args.next()) else {
        anyhow::bail!("usage: stage_cost <assets-root> <lunco://scene.usda>");
    };
    let assets_root = std::path::PathBuf::from(assets_root);
    let relative = scene
        .strip_prefix("lunco://")
        .ok_or_else(|| anyhow::anyhow!("scene must be a lunco:// address"))?;
    let root_bytes = std::fs::read(assets_root.join(relative))?;

    let recipe = measure("layer closure", || {
        lunco_usd_compose::recipe_from_bytes_with_roots(
            &scene,
            root_bytes,
            Some(&assets_root),
            None,
            StageClosureLimits::default(),
        )
    })?;
    println!(
        "{} layers, {:.2} MiB of layer bytes",
        recipe.bytes.len(),
        mib(recipe.bytes.values().map(|layer| layer.len()).sum())
    );
    let plan = measure("projection plan", || {
        UsdStageProjectionPlan::from_recipe(&recipe)
    })?;
    let first = measure("canonical stage 1", || CanonicalStage::from_recipe(&recipe))?;
    let second = measure("canonical stage 2", || CanonicalStage::from_recipe(&recipe))?;
    drop((plan, first, second));
    Ok(())
}
