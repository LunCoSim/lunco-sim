//! The Data & libraries page of the Settings panel: every downloadable asset the
//! manifests of the engine and the Twin declare, and how downloads behave.

use std::collections::BTreeMap;

use lunco_assets_datasets::{DatasetRegistry, DatasetScope, SceneDatasetRequirements};
use lunco_settings::{AssetProcessingSettings, CacheSettings, DownloadSettings};
use lunco_telemetry_core::TelemetryValue;
use lunco_ui::property_panel::{Limits, Rows, change};
use lunco_workbench_core::PanelCtx;

use super::dataset_provisioning::{DatasetProvisioningState, ProvisioningRow};

const MIB: f64 = 1_048_576.0;

pub(super) fn install(app: &mut bevy::prelude::App) {
    lunco_ui::settings_panel::register_settings_page(
        app,
        "data",
        "Data & libraries",
        |rows, ctx| {
            asset_rows(rows, ctx);
            transfer_rows(rows, ctx);
            texture_rows(rows, ctx);
            cache_rows(rows, ctx);
        },
    );
}

/// Run an action of the `runtime_ui` policy, which owns what each one does.
fn act(ctx: &mut PanelCtx, action: &str, id: &str, scope: &str, url: &str) {
    let text = |value: &str| TelemetryValue::String(value.to_owned());
    let parameters = [("id", id), ("scope", scope), ("url", url)];
    let parameters = parameters.map(|(name, value)| (name.to_owned(), text(value)));
    ctx.trigger(lunco_scripting_rhai_runtime::commands::RunRhaiToolHook {
        tool: "runtime_ui".to_owned(),
        hook: "on_action".to_owned(),
        binding: None,
        owner_twin_id: None,
        args: TelemetryValue::Map(BTreeMap::from([
            ("action".to_owned(), text(action)),
            (
                "parameters".to_owned(),
                TelemetryValue::Map(BTreeMap::from(parameters)),
            ),
        ])),
    });
}

/// A press of a button that belongs to `row`.
fn press(
    row: &ProvisioningRow,
    action: &str,
    url: &str,
) -> impl Fn(&mut PanelCtx) + Send + Sync + 'static {
    let [action, id, scope, url] = [action, &row.id, &row.scope, url].map(str::to_owned);
    move |ctx| act(ctx, &action, &id, &scope, &url)
}

fn asset_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(registry) = ctx.resource::<DatasetRegistry>() else {
        rows.note("Dataset registry is not installed.");
        return;
    };
    if !registry.is_scope_scanned(&DatasetScope::Engine) {
        rows.note("Loading asset catalog…");
        return;
    }
    if registry.entries().is_empty() {
        rows.note("No downloadable assets are declared.");
        return;
    }
    let Some(state) = ctx.resource::<DatasetProvisioningState>() else {
        rows.problem("Asset presentation is unavailable.");
        return;
    };
    let assets = || {
        let known = state.settings_groups.iter();
        known.filter_map(|group| group.rows.as_ref().ok()).flatten()
    };
    rows.value(
        "summary",
        "Assets",
        format!(
            "{} ready · {} in progress · {} in all",
            assets().filter(|row| row.ready).count(),
            assets().filter(|row| row.action == "cancel").count(),
            assets().count()
        ),
    );
    if ctx
        .resource::<SceneDatasetRequirements>()
        .is_some_and(|needed| needed.scene.is_some())
    {
        rows.hint("Use rebuilt assets in the current scene.")
            .action("reload_scene", "Reload scene", |ctx| {
                act(ctx, "reload_asset_scene", "", "", "")
            });
    }
    let filter = rows
        .search(ctx, "filter", "Find an asset")
        .trim()
        .to_lowercase();
    if !filter.is_empty() {
        rows.clear_search("filter", "Show all");
    }
    let mut shown = false;
    for group in &state.settings_groups {
        let known = match &group.rows {
            Ok(known) => known,
            Err(error) => {
                shown = true;
                rows.problem(error);
                continue;
            }
        };
        let matching: Vec<_> = known
            .iter()
            .filter(|row| {
                let text = format!("{} {} {}", group.owner, row.label, row.source_files);
                text.to_lowercase().contains(&filter)
            })
            .collect();
        if matching.is_empty() {
            continue;
        }
        shown = true;
        let ready = matching.iter().filter(|row| row.ready).count();
        let open = group.owner == "fonts"
            || group.scope.starts_with("twin:")
            || !filter.is_empty()
            || state.settings_groups.len() == 1;
        if rows.section(
            &format!("{}:{}", group.scope, group.owner),
            &format!("{} · {ready}/{} ready", group.owner, matching.len()),
            open,
        ) {
            for row in matching {
                asset_row(rows, row);
            }
        }
    }
    if !shown {
        rows.note("No assets match this search.");
    }
}

fn asset_row(rows: &mut Rows, row: &ProvisioningRow) {
    if row.can_act && row.action != "dismiss" {
        let act = press(row, &row.action, "");
        rows.task(&row.id, &row.label, &row.status, &row.action_label, act);
    } else {
        rows.value(&row.id, &row.label, &row.status);
    }
    if !row.detail.is_empty() {
        rows.problem(&row.detail);
    }
    if !rows.section(
        &format!("{}:{}", row.scope, row.id),
        &format!("{} — {}", row.label, row.details_label),
        false,
    ) {
        return;
    }
    for (name, label, value) in [
        ("download", "Download", &row.download_status),
        ("preparation", "Preparation", &row.preparation_status),
        ("storage", "Storage", &row.storage),
        ("files", "Source files", &row.source_files),
    ] {
        if !value.is_empty() {
            rows.value(name, label, value);
        }
    }
    let open = press(row, "open_web_url", &row.source_url);
    rows.task("source", "Source", &row.source_url, "Open", open);
    if !row.rebuild_action.is_empty() {
        rows.hint("Rerun every declared processing stage, even when cached output is current.")
            .action(
                "rebuild",
                &row.rebuild_label,
                press(row, &row.rebuild_action, ""),
            );
    }
}

fn transfer_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(settings) = ctx.resource::<DownloadSettings>() else {
        return;
    };
    if !rows.section("transfer", "Transfer settings", false) {
        return;
    }
    macro_rules! limit {
        ($field:ident, $label:literal, $range:ident, $unit:literal) => {
            rows.number(
                stringify!($field),
                $label,
                settings.$field,
                Limits::range(
                    *DownloadSettings::$range.start() as f64,
                    *DownloadSettings::$range.end() as f64,
                )
                .unit($unit),
                change(|settings: &mut DownloadSettings, value| {
                    settings.$field = value;
                    settings.retry_max_delay_secs = settings
                        .retry_max_delay_secs
                        .max(settings.retry_initial_delay_secs);
                }),
            )
        };
    }
    limit!(
        max_parallel_downloads,
        "Max parallel downloads",
        MAX_PARALLEL_DOWNLOADS_RANGE,
        ""
    );
    limit!(
        max_attempts,
        "Max attempts per download",
        MAX_ATTEMPTS_RANGE,
        ""
    );
    limit!(
        retry_initial_delay_secs,
        "Initial retry delay",
        RETRY_INITIAL_DELAY_SECS_RANGE,
        "s"
    );
    limit!(
        retry_backoff_multiplier,
        "Retry backoff multiplier",
        RETRY_BACKOFF_MULTIPLIER_RANGE,
        ""
    );
    limit!(
        retry_max_delay_secs,
        "Maximum retry delay",
        RETRY_MAX_DELAY_SECS_RANGE,
        "s"
    );
    rows.note("These shared limits apply to asset, source-library, scenario, and app-update requests. Attempts include the first request; delays grow exponentially up to the configured cap.");
}

fn texture_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(settings) = ctx.resource::<AssetProcessingSettings>() else {
        return;
    };
    if !rows.section("textures", "Texture preparation", false) {
        return;
    }
    rows.number(
        "texture_decode_max_bytes",
        "Decoder memory limit",
        settings.texture_decode_max_bytes as f64 / MIB,
        Limits::free(64.0)
            .within(Some(1.0), Some(8_796_093_022_207.0))
            .unit("MiB"),
        change(|settings: &mut AssetProcessingSettings, mib: f64| {
            settings.texture_decode_max_bytes = (mib * MIB).round() as u64;
        }),
    );
    rows.note("Default: 1024 MiB per decoder. Applies to new preparation jobs; resampling uses additional memory.");
    rows.note("Twin override: assets.texture_decode_max_bytes in Twin settings (bytes). An asset's max_decode_bytes takes precedence.");
}

fn cache_rows(rows: &mut Rows, ctx: &PanelCtx) {
    let Some(settings) = ctx.resource::<CacheSettings>() else {
        return;
    };
    if !rows.section("cache", "Disk cache", false) {
        return;
    }
    const MIB_PER_GIB: f64 = 1024.0;
    let range = CacheSettings::COMPUTED_TERRAIN_MAX_MIB_RANGE;
    rows.number(
        "computed_terrain_max_mib",
        "Computed terrain limit",
        settings.computed_terrain_max_mib as f64 / MIB_PER_GIB,
        Limits::range(
            *range.start() as f64 / MIB_PER_GIB,
            *range.end() as f64 / MIB_PER_GIB,
        )
        .unit("GiB"),
        change(|settings: &mut CacheSettings, gib: f64| {
            settings.computed_terrain_max_mib = (gib * MIB_PER_GIB).round() as u64;
        }),
    );
    rows.note("Above the limit, the terrain that was not used for the longest time is removed. It is computed again when a scene needs it. Downloaded assets are not affected.");
}
