//! Renderer GPU memory as a Bevy diagnostic.
//!
//! The render world asks wgpu's allocator how much device memory it has
//! reserved, at most once per [`SAMPLE_INTERVAL`], and extraction hands the
//! reading to the main world's [`DiagnosticsStore`] under
//! [`lunco_core_runtime::GPU_MEMORY_DIAGNOSTIC`]. The engine health snapshot
//! is the single reader. A backend without an allocator report (OpenGL,
//! WebGPU, or a driver workaround) publishes NaN, so the value reads as
//! unavailable rather than zero or stale.

use std::time::Duration;

use bevy::diagnostic::{Diagnostic, DiagnosticMeasurement, DiagnosticsStore, RegisterDiagnostic};
use bevy::platform::time::Instant;
use bevy::prelude::*;
use bevy::render::renderer::RenderDevice;
use bevy::render::{ExtractSchedule, MainWorld, Render, RenderApp, RenderSystems};
use lunco_core_runtime::GPU_MEMORY_DIAGNOSTIC;

/// Allocator reports walk every allocation, so they are sampled sparingly.
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Latest render-world reading awaiting extraction to the main world.
#[derive(Resource, Default)]
struct GpuMemorySample {
    last_sampled: Option<Instant>,
    /// GiB reserved, or NaN when the backend reports nothing.
    pending: Option<f64>,
}

pub(crate) fn install(app: &mut App) {
    if app.get_sub_app(RenderApp).is_none() {
        return;
    }
    app.register_diagnostic(Diagnostic::new(GPU_MEMORY_DIAGNOSTIC).with_suffix("GiB"));
    app.sub_app_mut(RenderApp)
        .init_resource::<GpuMemorySample>()
        .add_systems(ExtractSchedule, publish_gpu_memory)
        .add_systems(Render, sample_gpu_memory.in_set(RenderSystems::Cleanup));
}

fn sample_gpu_memory(device: Res<RenderDevice>, mut sample: ResMut<GpuMemorySample>) {
    let now = Instant::now();
    if sample
        .last_sampled
        .is_some_and(|last| now.duration_since(last) < SAMPLE_INTERVAL)
    {
        return;
    }
    sample.last_sampled = Some(now);
    sample.pending = Some(
        device
            .wgpu_device()
            .generate_allocator_report()
            .map_or(f64::NAN, |report| {
                report.total_reserved_bytes as f64 / BYTES_PER_GIB
            }),
    );
}

fn publish_gpu_memory(mut main: ResMut<MainWorld>, mut sample: ResMut<GpuMemorySample>) {
    let Some(value) = sample.pending.take() else {
        return;
    };
    let Some(mut store) = main.get_resource_mut::<DiagnosticsStore>() else {
        return;
    };
    if let Some(diagnostic) = store.get_mut(&GPU_MEMORY_DIAGNOSTIC) {
        diagnostic.add_measurement(DiagnosticMeasurement {
            time: Instant::now(),
            value,
        });
    }
}
