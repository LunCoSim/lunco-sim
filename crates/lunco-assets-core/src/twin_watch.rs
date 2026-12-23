//! Live file watching for mounted `twin://` roots.
//!
//! Bevy builds a source watcher once, when `AssetPlugin` starts, but Twin
//! roots are mounted and retired at runtime. [`TwinWatchHub`] therefore holds
//! the source's event sender and owns one platform [`FileWatcher`] per live
//! mount authority. Each mount watcher reports paths relative to its own root;
//! a relay thread prefixes them with the mount authority so the events name the
//! same `twin://<authority>/<rel>` address the reader serves. Retiring a mount
//! drops its watcher, which closes the relay.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bevy::asset::io::file::FileWatcher;
use bevy::asset::io::{AssetSourceEvent, AssetWatcher};
use bevy::log::warn;
use std::sync::{Arc, Mutex};

/// Debounce window shared with the `lunco://` authored-tree watcher.
const TWIN_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

/// Event senders of the `twin://` sources that share this registry, one per
/// watching `App`, plus the watchers of live mounts.
#[derive(Default)]
pub(crate) struct TwinWatchHub {
    listeners: Arc<Mutex<Vec<async_channel::Sender<AssetSourceEvent>>>>,
    mounts: HashMap<String, FileWatcher>,
}

impl TwinWatchHub {
    /// Add one source's sender and watch every mounted root not yet watched.
    pub(crate) fn install<'a>(
        &mut self,
        sender: async_channel::Sender<AssetSourceEvent>,
        mounts: impl IntoIterator<Item = (&'a String, &'a Path)>,
    ) {
        lock(&self.listeners).push(sender);
        for (authority, root) in mounts {
            if !self.mounts.contains_key(authority) {
                self.watch(authority, root);
            }
        }
    }

    /// Remove one source's sender; the mount watchers stop with the last one.
    pub(crate) fn uninstall(&mut self, sender: &async_channel::Sender<AssetSourceEvent>) {
        let mut listeners = lock(&self.listeners);
        listeners.retain(|listener| !listener.same_channel(sender));
        if listeners.is_empty() {
            self.mounts.clear();
        }
    }

    /// Start watching a newly admitted mount. Without an installed sender
    /// (watching disabled, for example offscreen) this does nothing. A watcher
    /// that cannot start leaves the mount readable and reports why its edits
    /// will not reload.
    pub(crate) fn watch(&mut self, authority: &str, root: &Path) {
        if lock(&self.listeners).is_empty() {
            return;
        }
        let listeners = self.listeners.clone();
        let (sender, receiver) = async_channel::unbounded();
        let watcher = match FileWatcher::new(root.to_path_buf(), sender, TWIN_WATCH_DEBOUNCE) {
            Ok(watcher) => watcher,
            Err(error) => {
                warn!(
                    "Twin root `{}` is not watched; edits need a reload: {error}",
                    root.display()
                );
                return;
            }
        };
        let prefix = PathBuf::from(authority);
        let spawned = std::thread::Builder::new()
            .name(format!("twin-watch-{authority}"))
            .spawn(move || {
                while let Ok(event) = receiver.recv_blocking() {
                    let event = prefixed(&prefix, event);
                    for listener in lock(&listeners).iter() {
                        // A closed channel is a source being dropped, which
                        // uninstalls itself.
                        let _ = listener.send_blocking(copy_event(&event));
                    }
                }
            });
        if let Err(error) = spawned {
            warn!(
                "Twin root `{}` is not watched; edits need a reload: {error}",
                root.display()
            );
            return;
        }
        self.mounts.insert(authority.to_owned(), watcher);
    }

    /// Stop watching a retired mount.
    pub(crate) fn unwatch(&mut self, authority: &str) {
        self.mounts.remove(authority);
    }

    #[cfg(test)]
    pub(crate) fn watched(&self, authority: &str) -> bool {
        self.mounts.contains_key(authority)
    }
}

/// Keeps the hub installed for the lifetime of Bevy's `twin://` source.
pub(crate) struct TwinSourceWatcher {
    pub(crate) roots: crate::twin_source::TwinRoots,
    pub(crate) sender: async_channel::Sender<AssetSourceEvent>,
}

impl AssetWatcher for TwinSourceWatcher {}

impl Drop for TwinSourceWatcher {
    fn drop(&mut self) {
        self.roots.uninstall_watch(&self.sender);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `AssetSourceEvent` is not `Clone`.
fn copy_event(event: &AssetSourceEvent) -> AssetSourceEvent {
    use AssetSourceEvent::*;
    match event {
        AddedAsset(path) => AddedAsset(path.clone()),
        ModifiedAsset(path) => ModifiedAsset(path.clone()),
        RemovedAsset(path) => RemovedAsset(path.clone()),
        RenamedAsset { old, new } => RenamedAsset {
            old: old.clone(),
            new: new.clone(),
        },
        AddedMeta(path) => AddedMeta(path.clone()),
        ModifiedMeta(path) => ModifiedMeta(path.clone()),
        RemovedMeta(path) => RemovedMeta(path.clone()),
        RenamedMeta { old, new } => RenamedMeta {
            old: old.clone(),
            new: new.clone(),
        },
        AddedFolder(path) => AddedFolder(path.clone()),
        RemovedFolder(path) => RemovedFolder(path.clone()),
        RenamedFolder { old, new } => RenamedFolder {
            old: old.clone(),
            new: new.clone(),
        },
        RemovedUnknown { path, is_meta } => RemovedUnknown {
            path: path.clone(),
            is_meta: *is_meta,
        },
    }
}

/// Rewrite a mount-relative event to its `<authority>/<rel>` source path.
fn prefixed(prefix: &Path, event: AssetSourceEvent) -> AssetSourceEvent {
    let join = |path: PathBuf| prefix.join(path);
    match event {
        AssetSourceEvent::AddedAsset(path) => AssetSourceEvent::AddedAsset(join(path)),
        AssetSourceEvent::ModifiedAsset(path) => AssetSourceEvent::ModifiedAsset(join(path)),
        AssetSourceEvent::RemovedAsset(path) => AssetSourceEvent::RemovedAsset(join(path)),
        AssetSourceEvent::RenamedAsset { old, new } => AssetSourceEvent::RenamedAsset {
            old: join(old),
            new: join(new),
        },
        AssetSourceEvent::AddedMeta(path) => AssetSourceEvent::AddedMeta(join(path)),
        AssetSourceEvent::ModifiedMeta(path) => AssetSourceEvent::ModifiedMeta(join(path)),
        AssetSourceEvent::RemovedMeta(path) => AssetSourceEvent::RemovedMeta(join(path)),
        AssetSourceEvent::RenamedMeta { old, new } => AssetSourceEvent::RenamedMeta {
            old: join(old),
            new: join(new),
        },
        AssetSourceEvent::AddedFolder(path) => AssetSourceEvent::AddedFolder(join(path)),
        AssetSourceEvent::RemovedFolder(path) => AssetSourceEvent::RemovedFolder(join(path)),
        AssetSourceEvent::RenamedFolder { old, new } => AssetSourceEvent::RenamedFolder {
            old: join(old),
            new: join(new),
        },
        AssetSourceEvent::RemovedUnknown { path, is_meta } => AssetSourceEvent::RemovedUnknown {
            path: join(path),
            is_meta,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(bevy::asset::Asset, bevy::reflect::TypePath)]
    struct Probe(#[allow(dead_code)] Vec<u8>);

    #[derive(Default, bevy::reflect::TypePath)]
    struct ProbeLoader;

    impl bevy::asset::AssetLoader for ProbeLoader {
        type Asset = Probe;
        type Settings = ();
        type Error = std::io::Error;
        async fn load(
            &self,
            reader: &mut dyn bevy::asset::io::Reader,
            _settings: &(),
            _context: &mut bevy::asset::LoadContext<'_>,
        ) -> Result<Probe, std::io::Error> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(Probe(bytes))
        }
        fn extensions(&self) -> &[&str] {
            &["probe"]
        }
    }

    /// Through a real asset server with watching on: saving a file in a
    /// mounted Twin root modifies its `twin://` asset, and unmounting the
    /// Twin retires the watcher.
    #[test]
    fn asset_server_reloads_a_mounted_twin_file_until_unmount() {
        use bevy::asset::{AssetApp, AssetEvent, AssetPlugin, AssetServer};
        use bevy::prelude::*;

        let assets = tempfile::tempdir().unwrap();
        let twin = tempfile::tempdir().unwrap();
        std::fs::write(twin.path().join("policy.probe"), "1").unwrap();
        let roots = crate::twin_source::TwinRoots::default();
        let authority = roots.register_authority("probe", twin.path()).unwrap();

        let mut app = App::new();
        app.add_plugins(MinimalPlugins);
        app.register_asset_source(
            crate::TWIN_SCHEME,
            crate::twin_source::twin_asset_source(&roots),
        );
        app.add_plugins(AssetPlugin {
            file_path: assets.path().to_string_lossy().into_owned(),
            watch_for_changes_override: Some(true),
            meta_check: bevy::asset::AssetMetaCheck::Never,
            ..default()
        });
        app.init_asset::<Probe>().register_asset_loader(ProbeLoader);
        assert!(roots.watching(&authority), "a mounted root is watched");

        let handle: Handle<Probe> = app
            .world()
            .resource::<AssetServer>()
            .load(format!("twin://{authority}/policy.probe"));
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !app.world().resource::<AssetServer>().is_loaded(&handle) {
            assert!(std::time::Instant::now() < deadline, "initial load");
            app.update();
            std::thread::sleep(Duration::from_millis(10));
        }
        app.world_mut()
            .resource_mut::<Messages<AssetEvent<Probe>>>()
            .clear();

        std::fs::write(twin.path().join("policy.probe"), "2").unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut modified = false;
        while !modified {
            assert!(std::time::Instant::now() < deadline, "edit must reload");
            app.update();
            let mut events = app
                .world_mut()
                .resource_mut::<Messages<AssetEvent<Probe>>>();
            modified = events
                .drain()
                .any(|event| event == AssetEvent::Modified { id: handle.id() });
            std::thread::sleep(Duration::from_millis(10));
        }

        roots.unregister_authority(&authority).unwrap();
        assert!(
            !roots.watching(&authority),
            "an unmounted root is not watched"
        );
    }
}
