# lunco-settings

Centralised user settings.

One file on disk in the OS config directory (`lunco/settings.json`), one resource in the ECS, and a
typed-section API that domain crates use to register their own slice. The crate
handles load-on-startup, persist-on-change, and atomic disk writes — call sites
just read & mutate their `Res<MySection>` like any other resource.

`read_optional_section` and `write_optional_field` reuse typed section decoding
and storage for an explicitly scoped settings document. The scope owner picks
its path, runs I/O off-thread, serializes writes, and owns lifetime and error
handling. Missing sections inherit; malformed documents are reported. Field
writes preserve other sections and fields.

## Why one file

Per-feature files (`recents.json`, `perf_hud.json`, …) make it impossible to
back up, sync, or hand-edit a user's preferences in one place. VS Code / Blender
/ JetBrains all funnel everything through one settings document; we follow the
same shape. (`recents.json` stays separate by design — it's high-churn list
state, not user prefs.)

## Key types

- `SettingsPlugin` — load-on-startup + persist-on-change wiring.
- `SettingsSection` — trait a domain settings struct implements (`const KEY` and
  optional persisted-value migration).
- `AppSettingsExt::register_settings_section::<S>()` — register a section.
- `AssetProcessingSettings` — bounded texture decoding policy, default 1 GiB.
  The native Data & libraries settings editor persists this value; dataset workers
  resolve a Twin override before beginning a job.
- `Settings` — one World's handle to the process's settings document
  (`raw(key)`). The World that loads it writes the file; `shared()` is the
  handle for another World, whose changes go into the same document.
- `AppSettingsExt::follow_settings_section::<S>()` — leave storing a section to
  the World that edits it, in a World that only receives a copy.
- `Settings::hold_for_session(&section)` — keep a command-line choice out of the
  saved document in every World, until the user changes the section.
- `ProfileSettings` — built-in profile section.
- `DownloadSettingsPlugin` / `ensure_download_settings` / `DownloadSettings` — the shared network policy
  used by asset provisioning, browser fetches, scenario HTTP, source libraries, and desktop
  updates. `max_attempts` includes the first request; retry delays are
  exponential and capped.
- `settings_path()` / `load_section_from_disk::<S>()` — helpers.

The download section is stored in the same `settings.json` as every other
preference. Its defaults are 3 parallel downloads, 5 total attempts, a 1
second initial delay, a multiplier of 2, and a 60 second delay cap. The
configuration directory is resolved here (`LUNCOSIM_CONFIG`, then the OS
configuration directory); `lunco-assets-core` owns only the separate regenerable
cache directory.

## Registering a section

```rust
#[derive(Resource, Serialize, Deserialize, Default, Clone, PartialEq, Debug)]
struct PerfHudSettings { enabled: bool }

impl SettingsSection for PerfHudSettings {
    const KEY: &'static str = "perf_hud";
}

app.add_plugins(lunco_settings::SettingsPlugin);
app.register_settings_section::<PerfHudSettings>();
// then mutate ResMut<PerfHudSettings> from any system; it persists next frame.
```

Persisted sections may implement `SettingsSection::migrate_persisted` for a
versioned, one-time migration. The hook runs only for an existing stored value;
fresh installations use the section's `Default` unchanged.
