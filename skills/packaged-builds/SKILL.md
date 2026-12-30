---
name: packaged-builds
description: Build, sign, inspect, install or acceptance-test a packaged LunCoSim desktop release - Windows MSI, macOS .pkg, Linux AppImage - or its automatic (Velopack) update. Use for "make an installer", "test the released build", "the update does not install", "sign the Windows build", "wrong app icon or a console window in the package", or "where does the installed app keep its files". Not for source builds and scene tests (use repo-map and test-via-api) and not for server or web deployment (use networking-deployment).
---

# Packaged desktop builds and updates

Owners: [`scripts/build_native.sh`](../../scripts/build_native.sh) packages,
[`.github/workflows/dev.yml`](../../.github/workflows/dev.yml) builds, signs and publishes,
`crates/lunco-updater` updates. User-facing facts are in the
[application guide](../../docs/apps/luncosim/README.md).

A GitHub build takes hours and is started by hand. Never dispatch one unless the user asks for it.

## Which file to test

Use exactly one dated installer from the right release page (below the table):

| System | Installer | Where it installs |
|---|---|---|
| Windows | `LunCoSim-Windows-x86_64.msi` | the folder chosen in the installer; `current\` inside it is the live payload |
| macOS, Apple Silicon | `LunCoSim-macOS-Apple-Silicon.pkg` | `LunCoSim.app` where Installer selects, normally `/Applications` or `~/Applications` |
| macOS, Intel | `LunCoSim-macOS-Intel.pkg` | same |
| Linux | `LunCoSim-Linux-x86_64.AppImage` | no system install; it runs from where you put it |

- Source archives, Actions artifacts, raw archives and debug binaries are not evidence for a packaged
  release.
- Nightly installers, unsigned, are in the nightly releases of
  [`lunco-sim-updates`](https://github.com/LunCoSim/lunco-sim-updates/releases). Signed Dev and stable
  installers are in the [`lunco-sim` releases](https://github.com/LunCoSim/lunco-sim/releases).
- The `.nupkg` and `releases.*.json` files in `lunco-sim-updates` are for the updater. Never install from them.

## Files outside the application

| | Linux | macOS | Windows |
|---|---|---|---|
| Asset cache, shared by all builds | `~/.cache/lunco/` | `~/Library/Caches/lunco/` | `%LOCALAPPDATA%\lunco\` |
| Configuration: settings, recent files | `~/.config/lunco/` | `~/Library/Application Support/lunco/` | `%APPDATA%\lunco\` |

`LUNCOSIM_CACHE` and `LUNCOSIM_CONFIG` override them. An install, update or removal of the application must not
touch either. For a clean test, point both at empty folders instead of deleting the user's.

## Size of the engine

- The release profile in the root `Cargo.toml` compiles for speed. Packages that run rarely or never per frame have
  `opt-level = "s"` there. Never add physics, rendering, ECS or solver packages to that list.
- Before you add a dependency, look at what its features bring in:
  `cargo tree -p lunco-luncosim -e features -i <package>`. `cargo tree -d` lists libraries present in two versions.
- To see what a library costs, build with `--config profile.release.strip=false` and sum its symbols
  (`nm -S --size-sort -C`). The linker already drops unused code, so a long dependency list alone says little.

## Accept a package

1. Install the package and start it the way a user does: the shortcut, `LunCoSim.app` or the AppImage.
2. Check the icon of the window, the shortcut and the menu entry.
3. Load a scene, check API readiness, and do one user workflow that the change affects.
4. Start with an empty asset cache. `ListDatasets` must report `engine/fonts/dejavu_sans` as installed, and
   toolbar glyphs must show in the window. The package carries the font and its sibling
   `.DejaVuSans.ttf.integrity`.
5. Do not lower render quality or switch off shadows to make a package pass.

### Updates

- Test the updater from the installed application or its shortcut, or from the same AppImage. A source build
  and an ordinary archive correctly report `NotInstalled`.
- Keep the AppImage writable and start it again from the same path: the update replaces that file.

### Linux menu entry

At launch the AppImage registers a menu entry and an icon for the user under `$XDG_DATA_HOME` (normally
`~/.local/share`), so that Wayland can match the window to its icon. The entry follows the AppImage when it
moves. An unrelated `luncosim.desktop` is never replaced. After deleting the AppImage, remove
`applications/luncosim.desktop` and `icons/hicolor/256x256/apps/io.github.luncosim.AppImage.png` there.

### Windows icon and console

With `LUNCOSIM_BIN` set to the production Windows executable, run on Windows:

```sh
python scripts/api/test_windows_icon.py --port <free-port>
python scripts/api/test_windows_console.py --port <free-port>
```

The application opens no console by default. **Settings → Debug → Show console on next start** persists until it is
switched off; `--console` does it for one launch. These scripts test an executable. Also check the installed
shortcut and the Settings page in the package.

## Build a package

Install the [source-build dependencies](../../docs/apps/README.md#build-from-source) first, LLVM/libclang
included. Only the build machine needs them. Then use `scripts/build_native.sh`; its header lists the options.

- **Two Windows versions.** The application has a SemVer `--version`; the MSI needs an ordered three-part
  `--msi-version` (or `LUNCO_MSI_VERSION`). `scripts/msi_version.py` maps them: `0.6.0-dev.1` becomes `1.6.1`
  and stable `0.6.0` becomes `1.6.999`. It also allocates the next `dev.N` and refuses a version that does not
  increase.
- **Version order.** SemVer puts `dev` before `nightly`, so an installed `0.6.0-nightly.*` does not update to
  `0.6.0-dev.*`; its user installs the MSI once.
- **Windows Velopack.** Windows packaging uses the LunCoSim Velopack fork at the revision pinned in `dev.yml`:
  native helpers in release mode, copied to the fork's `target/debug`, then `Velopack.Vpk` for `net8.0` in
  Debug, with `build/Debug/net8.0` on `PATH`. Copy the exact commands from the workflow. Linux and macOS use
  the pinned published CLI.
- **Built-in checks.** The Windows build fails when the executable or the Velopack launcher lacks the icon
  frames, or when a manifest file or integrity marker is missing or changed in the `.nupkg` or the MSI. This
  does not replace the clean-cache run in a window.

## Sign and publish

Published builds run from `main`. The `signing_mode` input of `dev.yml`:

| Mode | Signing | Result |
|---|---|---|
| `release` (default) | production policy | next version is allocated; can publish |
| `test-release` | Windows test certificate | with `make_release=true` and an explicit development version: a prerelease with its update feed, never the latest release |
| `test` | Windows test certificate | Actions artifacts only |
| `off` | none | unsigned samples; cannot publish |

- SignPath signs the executable, the executable inside the MSI, and the MSI. The update package is then packed
  again from the signed executable. A request waits up to two hours for approval.
- Trust the Windows test certificate only on an isolated test machine. The test policy leaves Linux and macOS
  packages unsigned.
- Repository secrets: `SIGNPATH_API_TOKEN`, `LUNCOSIM_UPDATES_TOKEN`. Variables: `SIGNPATH_ORGANIZATION_ID`,
  `SIGNPATH_PROJECT_SLUG`, `SIGNPATH_ARTIFACT_CONFIGURATION_SLUG`, `SIGNPATH_TEST_POLICY_SLUG`,
  `SIGNPATH_RELEASE_POLICY_SLUG`.

## Report

Name the installer file and version, the system, what you installed and clicked, the API readiness result, and
what you did not test.
