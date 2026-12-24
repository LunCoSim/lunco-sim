//! `<image tag:ui_image="address">`: an image that a panel's owner loads.
//!
//! The owner turns an address of its own scheme into an [`AssetReadTarget`] and
//! asks [`RuntimeUiImages`] for it, off the main thread and within a byte budget.
//! The element shows the image once it is ready.

use super::*;
use bevy::tasks::{IoTaskPool, Task, block_on, poll_once};
use lunco_assets_core::registered_read::AssetReadTarget;
use std::collections::{BTreeMap, HashMap};

const TAG: &str = "ui_image";

/// The address of the image an element made by code shows, instead of a tag.
#[derive(Component)]
pub(super) struct ImageAddress(pub(super) String);

type NewAddress = Or<(Changed<Tags>, Changed<ImageAddress>)>;
type Addressed = (
    Entity,
    Option<&'static Tags>,
    Option<&'static ImageAddress>,
    &'static mut ImageNode,
);

enum Load {
    Reading(Task<Result<Image, String>>),
    Ready(Handle<Image>, UVec2),
    Failed(String),
}

/// How far an image has got.
#[derive(Debug, PartialEq)]
pub enum RuntimeUiImageState<'a> {
    Loading,
    /// On screen, with its own size in pixels.
    Ready(UVec2),
    Failed(&'a str),
}

/// Shared UI resource budget, persisted through the application settings owner.
#[derive(bevy::prelude::Resource, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AssetUiSettings {
    pub max_resource_bytes: usize,
    pub max_text_preview_bytes: usize,
}
impl Default for AssetUiSettings {
    fn default() -> Self {
        Self {
            max_resource_bytes: 64 * 1024 * 1024,
            max_text_preview_bytes: 64 * 1024,
        }
    }
}
impl lunco_settings::SettingsSection for AssetUiSettings {
    const KEY: &'static str = "asset_ui";
    fn validate_section(&self) -> Result<(), String> {
        if self.max_resource_bytes == 0 || self.max_text_preview_bytes == 0 {
            return Err("UI asset byte budget must be positive".into());
        }
        Ok(())
    }
}

/// Finds what a resource address of one scheme stands for. It reads nothing.
pub type ResourceResolver = fn(&World, &str) -> Result<AssetReadTarget, String>;

/// What the address of a resource means, by scheme. A language registers its own
/// scheme, so whoever shows a resource needs to know no language.
#[derive(Resource, Default)]
pub struct ResourceAddresses(BTreeMap<String, ResourceResolver>);

impl ResourceAddresses {
    pub fn register(&mut self, scheme: &str, resolver: ResourceResolver) {
        self.0.insert(scheme.to_ascii_lowercase(), resolver);
    }

    /// Where the bytes of `uri` are.
    pub fn resolve(world: &World, uri: &str) -> Result<AssetReadTarget, String> {
        let scheme = lunco_assets_path::uri_scheme(uri)
            .ok_or_else(|| format!("`{uri}` is not an address"))?
            .to_ascii_lowercase();
        let resolver = world
            .get_resource::<Self>()
            .and_then(|addresses| addresses.0.get(&scheme))
            .ok_or_else(|| format!("nothing here reads `{scheme}:` addresses"))?;
        resolver(world, uri)
    }
}

/// The images that owners of application panels asked for, by address.
#[derive(Resource, Default)]
pub struct RuntimeUiImages(HashMap<String, Load>);

impl RuntimeUiImages {
    /// The state of the image, which starts to load when it is new.
    pub fn request(
        &mut self,
        address: &str,
        server: &AssetServer,
        max_bytes: usize,
        resolve: impl FnOnce(&str) -> Result<AssetReadTarget, String>,
    ) -> RuntimeUiImageState<'_> {
        let load = self.0.entry(address.to_owned()).or_insert_with(|| {
            let target = match resolve(address) {
                Ok(target) => target,
                Err(error) => return Load::Failed(error),
            };
            let server = server.clone();
            Load::Reading(IoTaskPool::get().spawn(async move {
                let bytes = target.read(&server, max_bytes).await?;
                let image = image::load_from_memory(&bytes).map_err(|error| error.to_string())?;
                Ok(Image::from_dynamic(
                    image,
                    true,
                    bevy::asset::RenderAssetUsages::RENDER_WORLD,
                ))
            }))
        });
        match load {
            Load::Reading(_) => RuntimeUiImageState::Loading,
            Load::Ready(_, size) => RuntimeUiImageState::Ready(*size),
            Load::Failed(error) => RuntimeUiImageState::Failed(error),
        }
    }

    /// Forget the images whose address is not kept.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.0.retain(|address, _| keep(address));
    }
}

pub(super) fn install(app: &mut App) {
    app.init_resource::<RuntimeUiImages>()
        .add_systems(Update, (finish_loads, show_images).chain());
}

fn finish_loads(mut loads: ResMut<RuntimeUiImages>, mut images: ResMut<Assets<Image>>) {
    if !loads
        .0
        .values()
        .any(|load| matches!(load, Load::Reading(_)))
    {
        return;
    }
    for load in loads.0.values_mut() {
        if let Load::Reading(task) = load
            && let Some(result) = block_on(poll_once(task))
        {
            *load = match result {
                Ok(image) => {
                    let size = image.size();
                    Load::Ready(images.add(image), size)
                }
                Err(error) => Load::Failed(error),
            };
        }
    }
}

fn show_images(
    loads: Res<RuntimeUiImages>,
    renamed: Query<(), NewAddress>,
    mut nodes: Query<Addressed, Or<(With<Tags>, With<ImageAddress>)>>,
) {
    if !loads.is_changed() && renamed.is_empty() {
        return;
    }
    for (entity, tags, address, mut node) in &mut nodes {
        if !loads.is_changed() && !renamed.contains(entity) {
            continue;
        }
        let tag = || tags?.tags().get(TAG);
        if let Some(address) = address.map(|address| &address.0).or_else(tag)
            && let Some(Load::Ready(image, _)) = loads.0.get(address)
            && node.image != *image
        {
            node.image = image.clone();
        }
    }
}
