//! Images that Modelica icons name with `Bitmap(fileName = …)`.

use bevy::prelude::*;
use lunco_modelica_source_roots::resources::ResourceContextHandle;
use lunco_theme::Theme;
use lunco_ui::egui_images::AssetUiSettings;
use lunco_ui::{
    DiagramOutline, DiagramShape, DiagramStroke, RuntimeUiImageState, RuntimeUiImages,
    RuntimeUiPicture, RuntimeUiPictureText,
};

/// Part of a missing image's height that its name takes.
const NAME_HEIGHT: f32 = 0.3;

/// Whether an address of [`RuntimeUiImages`] belongs to an icon.
pub(crate) fn owns(address: &str) -> bool {
    address.starts_with("icon:")
}

/// Load the images of a picture for `user`. A box with the file's name stands
/// for an image that is not there.
pub(crate) fn load(world: &mut World, user: &str, picture: &mut RuntimeUiPicture) {
    let prefix = format!("icon:{user}:");
    let changed = world.is_resource_changed::<ResourceContextHandle>();
    let color = world.resource::<Theme>().tokens.text_subdued;
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    let color = Color::srgba_u8(r, g, b, a);
    world.resource_scope(|world, mut images: Mut<RuntimeUiImages>| {
        let wanted: Vec<_> = picture.images.iter().map(|i| i.address.clone()).collect();
        images.retain(|address| {
            let own = address.strip_prefix(&prefix);
            own.is_none_or(|uri| !changed && wanted.iter().any(|wanted| wanted == uri))
        });
        let server = world.resource::<AssetServer>();
        let resources = world.resource::<ResourceContextHandle>();
        let max_bytes = world.resource::<AssetUiSettings>().max_resource_bytes;
        let RuntimeUiPicture {
            images: placed,
            shapes,
            texts,
            ..
        } = picture;
        placed.retain_mut(|image| {
            let uri = std::mem::take(&mut image.address);
            image.address = format!("{prefix}{uri}");
            let state = images.request(&image.address, server, max_bytes, |_| {
                resources.resolve(&uri)
            });
            if matches!(state, RuntimeUiImageState::Ready(_)) {
                return true;
            }
            shapes.push(DiagramShape {
                outline: DiagramOutline::Box,
                points: vec![image.center, image.half, image.axis, Vec2::ZERO],
                fill: color.with_alpha(0.15),
                stroke: color,
                width: DiagramStroke::Pixels(1.0),
                dash: None,
                speed: 0.0,
            });
            texts.push(RuntimeUiPictureText {
                text: uri.rsplit('/').next().unwrap_or(&uri).to_owned(),
                color,
                center: image.center,
                justify: Justify::Center,
                axis: image.axis,
                font: image.half.y * 2.0 * NAME_HEIGHT,
                width: Some(image.half.x * 2.0),
            });
            false
        });
    });
}
