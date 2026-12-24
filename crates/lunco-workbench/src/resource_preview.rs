//! The resource window: the text or picture that an address stands for. Links in
//! documents open it. [`ResourceAddresses`] says where the bytes of an address
//! are, and they are read off the main thread.

use bevy::clipboard::Clipboard;
use bevy::prelude::*;
use bevy::tasks::{IoTaskPool, Task, block_on, poll_once};
use bevy_egui::{EguiContexts, egui};
use lunco_command_contracts::{Ack, OpId};
use lunco_exposure_core::EngineExposures;
use lunco_ui::{
    AssetUiSettings, CodeOptions, ResourceAddresses, RuntimeUiCodeText, RuntimeUiCodeTexts,
    RuntimeUiImageState, RuntimeUiImages,
};
use lunco_workbench_core::commands::{
    CloseAssetResource, CopyAssetAddress, OpenAssetResource, OpenWebUrl,
};
use lunco_workbench_core::uri::{UriClicked, UriResolution};

/// Surface id, exposure namespace and name of the shown text.
const RESOURCE: &str = "resource";

/// Prefix of the window's addresses in [`RuntimeUiImages`].
const IMAGE: &str = "resource:";

#[derive(Resource, Default)]
struct ResourcePreview {
    uri: Option<String>,
    content: Content,
}

#[derive(Default)]
enum Content {
    #[default]
    Wanted,
    Reading(Task<Result<Read, String>>),
    /// Not text, so the picture's own loader reads it. Its size in bytes.
    Picture(usize),
    /// The picture is shown.
    Drawn,
    /// The text is shown. The note says what is left out.
    Text(String),
    Failed(String),
}

enum Read {
    /// The first part of a text, and the size of all of it.
    Text(String, usize),
    Other(usize),
}

fn shown_text(text: &str) -> RuntimeUiCodeText {
    let options = CodeOptions {
        read_only: true,
        ..default()
    };
    RuntimeUiCodeText::new(text, options)
}

/// The text that `bytes` hold, up to `limit` bytes of it.
fn read_text(bytes: &[u8], limit: usize) -> Read {
    let start = &bytes[..bytes.len().min(limit)];
    let text = match std::str::from_utf8(start) {
        Ok(text) => Some(text),
        // The limit may fall inside a character.
        Err(error) if error.error_len().is_none() => {
            std::str::from_utf8(&start[..error.valid_up_to()]).ok()
        }
        Err(_) => None,
    };
    match text {
        Some(text) => Read::Text(text.to_owned(), bytes.len()),
        None => Read::Other(bytes.len()),
    }
}

#[lunco_core::on_command(OpenAssetResource)]
fn open_resource(trigger: On<OpenAssetResource>, mut preview: ResMut<ResourcePreview>) {
    *preview = ResourcePreview {
        uri: Some(trigger.event().uri.clone()),
        content: Content::Wanted,
    };
}

#[lunco_core::on_command(CloseAssetResource)]
fn close_resource(_: On<CloseAssetResource>, mut preview: ResMut<ResourcePreview>) {
    *preview = ResourcePreview::default();
}

#[lunco_core::on_command(CopyAssetAddress)]
fn copy_address(
    _: On<CopyAssetAddress>,
    preview: Res<ResourcePreview>,
    mut clipboard: ResMut<Clipboard>,
) -> Result<Ack, String> {
    let uri = preview.uri.clone().ok_or("no resource is open")?;
    clipboard
        .set_text(uri)
        .map_err(|error| format!("the address was not copied: {error:?}"))?;
    Ok(Ack::new(OpId::new()))
}

#[lunco_core::on_command(OpenWebUrl)]
fn open_web_url(trigger: On<OpenWebUrl>, mut contexts: EguiContexts) -> Result<Ack, String> {
    let value = &trigger.event().url;
    let url = url::Url::parse(value).map_err(|e| format!("Invalid web link: {e}"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(
            "Web links require an absolute HTTP(S) address without embedded credentials".into(),
        );
    }
    contexts
        .ctx_mut()
        .map_err(|e| e.to_string())?
        .open_url(egui::OpenUrl::new_tab(url.as_str()));
    Ok(Ack::new(OpId::new()))
}
lunco_core::register_commands!(open_resource, close_resource, copy_address, open_web_url);

fn on_link(trigger: On<UriClicked>, mut preview: ResMut<ResourcePreview>, mut commands: Commands) {
    match &trigger.event().resolution {
        UriResolution::OpenResource { uri } => {
            commands.trigger(OpenAssetResource { uri: uri.clone() });
        }
        UriResolution::Rejected { message } => {
            *preview = ResourcePreview {
                uri: Some(trigger.event().uri.clone()),
                content: Content::Failed(message.clone()),
            };
        }
        _ => {}
    }
}

fn retire_preview(_trigger: On<lunco_workspace::TwinClosed>, mut preview: ResMut<ResourcePreview>) {
    *preview = ResourcePreview::default();
}

/// Take the open resource one step on: find it, read it, show it.
fn advance(world: &mut World) {
    let preview = world.resource::<ResourcePreview>();
    let Some(uri) = &preview.uri else {
        return;
    };
    let next = match &preview.content {
        Content::Wanted => {
            let settings = world.resource::<AssetUiSettings>();
            let (max_bytes, max_text) =
                (settings.max_resource_bytes, settings.max_text_preview_bytes);
            match ResourceAddresses::resolve(world, uri) {
                Ok(target) => {
                    let server = world.resource::<AssetServer>().clone();
                    Content::Reading(IoTaskPool::get().spawn(async move {
                        let bytes = target.read(&server, max_bytes).await?;
                        Ok(read_text(&bytes, max_text))
                    }))
                }
                Err(error) => Content::Failed(error),
            }
        }
        Content::Reading(_) => {
            let mut preview = world.resource_mut::<ResourcePreview>();
            let Content::Reading(task) = &mut preview.bypass_change_detection().content else {
                return;
            };
            match block_on(poll_once(task)) {
                None => return,
                Some(Err(error)) => Content::Failed(format!("Could not read it: {error}")),
                Some(Ok(Read::Other(size))) => Content::Picture(size),
                Some(Ok(Read::Text(text, size))) => {
                    let shown = text.len();
                    world
                        .resource_mut::<RuntimeUiCodeTexts>()
                        .open(RESOURCE, shown_text(&text));
                    Content::Text(if shown < size {
                        format!("The first {shown} of {size} bytes")
                    } else {
                        String::new()
                    })
                }
            }
        }
        Content::Picture(size) => {
            let (size, uri) = (*size, uri.clone());
            world.resource_scope(|world, mut images: Mut<RuntimeUiImages>| {
                let max_bytes = world.resource::<AssetUiSettings>().max_resource_bytes;
                let server = world.resource::<AssetServer>();
                let state = images.bypass_change_detection().request(
                    &format!("{IMAGE}{uri}"),
                    server,
                    max_bytes,
                    |_| ResourceAddresses::resolve(world, &uri),
                );
                match state {
                    RuntimeUiImageState::Loading => Content::Picture(size),
                    RuntimeUiImageState::Ready(_) => Content::Drawn,
                    RuntimeUiImageState::Failed(error) => {
                        Content::Failed(format!("{size} bytes that cannot be shown: {error}"))
                    }
                }
            })
        }
        Content::Drawn | Content::Text(_) | Content::Failed(_) => return,
    };
    let mut preview = world.resource_mut::<ResourcePreview>();
    // A picture that still loads is no news.
    if matches!(
        (&preview.content, &next),
        (Content::Picture(_), Content::Picture(_))
    ) {
        return;
    }
    preview.content = next;
}

fn publish(
    preview: Res<ResourcePreview>,
    roots: Option<Res<lunco_assets_core::TwinRoots>>,
    mut images: ResMut<RuntimeUiImages>,
    mut texts: ResMut<RuntimeUiCodeTexts>,
    mut exposures: ResMut<EngineExposures>,
) {
    let text = matches!(preview.content, Content::Text(_));
    if !text {
        texts.open(RESOURCE, shown_text(""));
    }
    if !matches!(preview.content, Content::Picture(_) | Content::Drawn) {
        images.retain(|address| !address.starts_with(IMAGE));
    }
    exposures.retain_across_scenes(RESOURCE);
    let mut surface = exposures.writer(RESOURCE);
    surface.visible(preview.uri.is_some());
    let Some(uri) = &preview.uri else {
        return;
    };
    let roots = roots.as_deref();
    let note = match &preview.content {
        Content::Wanted | Content::Reading(_) | Content::Picture(_) => "Loading…".to_owned(),
        Content::Drawn => String::new(),
        Content::Text(note) => note.clone(),
        Content::Failed(error) => lunco_assets_core::asset_path::display_source_text(error, roots),
    };
    surface.property(
        "path",
        lunco_assets_core::asset_path::display_source_path(uri, roots),
    );
    surface.property("uri", uri.clone());
    surface.property("has_note", !note.is_empty());
    surface.property("note", note);
    surface.property("has_text", text);
    surface.property("has_picture", matches!(preview.content, Content::Drawn));
    surface.property("picture", format!("{IMAGE}{uri}"));
}

pub(super) fn install(app: &mut App) {
    {
        use lunco_settings::AppSettingsExt;
        app.register_settings_section::<AssetUiSettings>();
    }
    let mut addresses = app.world_mut().get_resource_or_init::<ResourceAddresses>();
    for scheme in [
        lunco_assets_core::LUNCO_SCHEME,
        lunco_assets_core::TWIN_SCHEME,
        lunco_assets_runtime::library::LIBRARY_SCHEME,
    ] {
        addresses.register(scheme, |_, uri| {
            lunco_assets_core::asset_path::load_asset_path(uri, None, None, None)
                .map(lunco_assets_core::registered_read::AssetReadTarget::Registered)
                .map_err(|error| error.to_string())
        });
    }
    addresses.register("file", |_, uri| {
        let path = lunco_storage::file_uri_to_path(uri)
            .map_err(|error| error.to_string())?
            .ok_or("not a file address")?;
        Ok(lunco_assets_core::registered_read::AssetReadTarget::File(
            path,
        ))
    });
    app.init_resource::<ResourcePreview>()
        .init_resource::<RuntimeUiImages>()
        .init_resource::<RuntimeUiCodeTexts>()
        .init_resource::<EngineExposures>()
        .init_resource::<Clipboard>()
        .add_observer(on_link)
        .add_observer(retire_preview)
        .add_systems(
            Update,
            (advance, publish.run_if(resource_changed::<ResourcePreview>))
                .chain()
                .before(lunco_core::RuntimeCycleSet::Ui),
        );
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_cut_between_characters() {
        let cut = |bytes: &[u8], limit| match read_text(bytes, limit) {
            Read::Text(text, size) => Some((text, size)),
            Read::Other(_) => None,
        };
        assert_eq!(cut("aé".as_bytes(), 9), Some(("aé".to_owned(), 3)));
        assert_eq!(cut("aé".as_bytes(), 2), Some(("a".to_owned(), 3)));
        assert_eq!(cut(&[0x89, b'P', b'N', b'G'], 9), None);
    }
}
