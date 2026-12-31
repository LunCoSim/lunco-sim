//! Owned shader-raster preparation inside the native asynchronous asset pipeline.
//! Native image requests and codecs retain their native loader/settings contract.

use crate::TextureLayer;
use bevy::asset::{AssetApp, AssetLoader, AssetPath, LoadContext, io::Reader};
use bevy::image::{
    CompressedImageFormatSupport, CompressedImageFormats, ImageLoader, ImageLoaderError,
    ImageLoaderSettings, ImageSampler, ImageSamplerDescriptor,
};
use bevy::prelude::*;
use lunco_texture::{Rgba8MipMode, decode_bc7_chain, rgba8_mip_chain, rgba16_mip_chain};
use std::marker::PhantomData;
use wgpu_types::{TextureDimension, TextureFormat};

/// Typed filtering role. Distinct root types give each role an independent
/// native source identity even when the same file supplies several roles.
pub trait ImageMipRole: Send + Sync + TypePath + 'static {
    /// Texel filtering contract.
    const MODE: Rgba8MipMode;
    /// Native labeled image identity within its source.
    const LABEL: &'static str;
}
/// Linear-light color filtering of encoded sRGB texels.
#[derive(TypePath, Debug, Clone, PartialEq, Eq)]
pub struct ColorMip;
/// Scalar filtering of linear texels.
#[derive(TypePath, Debug, Clone, PartialEq, Eq)]
pub struct LinearMip;
/// Vector filtering and renormalization of tangent-space normals.
#[derive(TypePath, Debug, Clone, PartialEq, Eq)]
pub struct NormalMip;
impl ImageMipRole for ColorMip {
    const MODE: Rgba8MipMode = Rgba8MipMode::SrgbColor;
    const LABEL: &'static str = "mips/srgb";
}
impl ImageMipRole for LinearMip {
    const MODE: Rgba8MipMode = Rgba8MipMode::Linear;
    const LABEL: &'static str = "mips/linear";
}
impl ImageMipRole for NormalMip {
    const MODE: Rgba8MipMode = Rgba8MipMode::Normal;
    const LABEL: &'static str = "mips/normal";
}

/// Prepared source with its fully materialized native image dependency.
/// Keeping this handle on appearance intent retains native reload provenance.
#[derive(Asset, TypePath)]
pub struct PreparedShaderImage<M: ImageMipRole> {
    /// GPU-compatible child published together with the prepared source.
    #[dependency]
    pub image: Handle<Image>,
    role: PhantomData<M>,
}

/// A texture is either an owner-supplied native image or a typed raster request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShaderTexture {
    /// Native image supplied by an importer, generator or dedicated binding.
    Image(Handle<Image>),
    /// Encoded color source prepared on the asset worker.
    Color(Handle<PreparedShaderImage<ColorMip>>),
    /// Linear scalar source prepared on the asset worker.
    Linear(Handle<PreparedShaderImage<LinearMip>>),
    /// Normal-vector source prepared on the asset worker.
    Normal(Handle<PreparedShaderImage<NormalMip>>),
}
impl From<Handle<Image>> for ShaderTexture {
    fn from(image: Handle<Image>) -> Self {
        Self::Image(image)
    }
}

/// A raster request must address a physical source, independent of labels
/// assigned by a container importer. Imported images use that owner's handle.
#[derive(Debug, thiserror::Error)]
pub enum RasterSourceError {
    /// Native labeled loading selects the container's loader, not a raster root.
    #[error("raster source `{0}` has a container label; bind its importer-owned image handle")]
    ContainerLabel(AssetPath<'static>),
}

impl ShaderTexture {
    /// Stable native asset identity of this request or supplied image.
    pub fn id(&self) -> bevy::asset::UntypedAssetId {
        match self {
            Self::Image(h) => h.id().untyped(),
            Self::Color(h) => h.id().untyped(),
            Self::Linear(h) => h.id().untyped(),
            Self::Normal(h) => h.id().untyped(),
        }
    }
    /// Native image reference, when supplied by its owner.
    pub fn image(&self) -> Option<&Handle<Image>> {
        if let Self::Image(image) = self {
            Some(image)
        } else {
            None
        }
    }
    /// Request a physical raster source with explicit role and sampler quality.
    /// Native labeled container images bind through their importer-owned handle.
    pub fn load_raster(
        server: &AssetServer,
        path: AssetPath<'static>,
        layer: TextureLayer,
        anisotropy: u16,
    ) -> Result<Self, RasterSourceError> {
        if path.label().is_some() {
            return Err(RasterSourceError::ContainerLabel(path));
        }
        let mode = match layer {
            TextureLayer::Albedo
            | TextureLayer::Mineral
            | TextureLayer::ContinuationAlbedo
            | TextureLayer::RegionalAlbedo
            | TextureLayer::DetailAlbedo => Some(Rgba8MipMode::SrgbColor),
            TextureLayer::Surface
            | TextureLayer::ContinuationSurface
            | TextureLayer::DetailSurface
            | TextureLayer::Displacement => Some(Rgba8MipMode::Linear),
            TextureLayer::Normal | TextureLayer::DetailNormal | TextureLayer::TerrainRelief => {
                Some(Rgba8MipMode::Normal)
            }
            TextureLayer::Height
            | TextureLayer::ShadowCache
            | TextureLayer::CraterPage
            | TextureLayer::SurfaceAnnotations => None,
        };
        let load =
            server
                .load_builder()
                .with_settings(move |settings: &mut ImageLoaderSettings| {
                    settings.is_srgb = mode == Some(Rgba8MipMode::SrgbColor);
                    if mode.is_some() {
                        let mut sampler = ImageSamplerDescriptor::linear();
                        sampler.set_anisotropic_filter(anisotropy);
                        if matches!(
                            layer,
                            TextureLayer::DetailAlbedo
                                | TextureLayer::DetailNormal
                                | TextureLayer::DetailSurface
                        ) {
                            sampler.address_mode_u = bevy::image::ImageAddressMode::Repeat;
                            sampler.address_mode_v = bevy::image::ImageAddressMode::Repeat;
                        }
                        settings.sampler = ImageSampler::Descriptor(sampler);
                    }
                });
        Ok(match mode {
            Some(Rgba8MipMode::SrgbColor) => Self::Color(load.load(path)),
            Some(Rgba8MipMode::Linear) => Self::Linear(load.load(path)),
            Some(Rgba8MipMode::Normal) => Self::Normal(load.load(path)),
            None => Self::Image(load.load(path)),
        })
    }
}

/// Install after the host's native image/render plugins. Only typed prepared
/// roots select these loaders; no file extension or native Image loader is replaced.
pub struct LuncoImagePlugin;
impl Plugin for LuncoImagePlugin {
    fn build(&self, app: &mut App) {
        app.init_asset::<PreparedShaderImage<ColorMip>>()
            .init_asset::<PreparedShaderImage<LinearMip>>()
            .init_asset::<PreparedShaderImage<NormalMip>>();
    }
    fn finish(&self, app: &mut App) {
        // The renderer publishes the formats of its device; a World that draws
        // nothing (a headless host, the simulation beside a window) has none.
        let formats = app
            .world()
            .get_resource::<CompressedImageFormatSupport>()
            .map(|support| support.0);
        app.register_asset_loader(PreparedImageLoader::<ColorMip>::new(formats))
            .register_asset_loader(PreparedImageLoader::<LinearMip>::new(formats))
            .register_asset_loader(PreparedImageLoader::<NormalMip>::new(formats));
    }
}
#[derive(TypePath)]
struct PreparedImageLoader<M: ImageMipRole> {
    decoder: ImageLoader,
    /// Whether this World draws. Without a renderer an image keeps its checked
    /// descriptor and sampler, but no pixels.
    drawn: bool,
    /// Whether the device reads BC blocks. For one that does not, such as most
    /// phones, a BC7 image is unpacked.
    reads_bc: bool,
    role: PhantomData<M>,
}
impl<M: ImageMipRole> PreparedImageLoader<M> {
    fn new(formats: Option<CompressedImageFormats>) -> Self {
        let supported = formats.unwrap_or(CompressedImageFormats::NONE);
        Self {
            decoder: ImageLoader::new(supported | CompressedImageFormats::BC),
            drawn: formats.is_some(),
            reads_bc: supported.contains(CompressedImageFormats::BC),
            role: PhantomData,
        }
    }
}
#[derive(Debug, thiserror::Error)]
enum ImagePreparationError {
    #[error(transparent)]
    Decode(#[from] ImageLoaderError),
    #[error("invalid RGBA base pixels for role-aware mip preparation")]
    InvalidBase,
    #[error("the device reads no {0:?} texture, and only BC7 is unpacked for it")]
    Unsupported(TextureFormat),
    #[error("unpacking BC7: {0}")]
    Unpack(#[from] lunco_texture::Bc7Error),
}
impl<M: ImageMipRole> AssetLoader for PreparedImageLoader<M> {
    type Asset = PreparedShaderImage<M>;
    type Settings = ImageLoaderSettings;
    type Error = ImagePreparationError;
    async fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &ImageLoaderSettings,
        context: &mut LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let image = self.decoder.load(reader, settings, context).await?;
        let (drawn, reads_bc) = (self.drawn, self.reads_bc);
        // Await owned CPU work without occupying an I/O worker or borrowing ECS.
        let image = bevy::tasks::AsyncComputeTaskPool::get()
            .spawn(async move {
                let _span =
                    bevy::log::info_span!("lunco_shader_raster_prepare", mode = ?M::MODE).entered();
                let mut image = image;
                if drawn && !reads_bc {
                    unpack_bc(&mut image)?;
                }
                if drawn {
                    prepare_image(&mut image, M::MODE)?;
                } else {
                    check_base(&image, M::MODE)?;
                    image.data = None;
                }
                Ok::<_, ImagePreparationError>(image)
            })
            .await?;
        // Shader consumers read handles/descriptors, never resident texels.
        // Native GpuImage extraction moves data and retains source metadata.
        let mut image = image;
        image.asset_usage = bevy::asset::RenderAssetUsages::RENDER_WORLD;
        let image = context.add_labeled_asset(M::LABEL.to_string(), image);
        Ok(PreparedShaderImage {
            image,
            role: PhantomData,
        })
    }
}
/// Replaces the BC7 blocks of `image` with RGBA8 texels of the same mip levels.
fn unpack_bc(image: &mut Image) -> Result<(), ImagePreparationError> {
    let descriptor = &mut image.texture_descriptor;
    descriptor.format = match descriptor.format {
        TextureFormat::Bc7RgbaUnorm => TextureFormat::Rgba8Unorm,
        TextureFormat::Bc7RgbaUnormSrgb => TextureFormat::Rgba8UnormSrgb,
        other if CompressedImageFormats::BC.supports(other) && other.is_compressed() => {
            return Err(ImagePreparationError::Unsupported(other));
        }
        _ => return Ok(()),
    };
    if descriptor.dimension != TextureDimension::D2 || descriptor.size.depth_or_array_layers != 1 {
        return Err(ImagePreparationError::Unsupported(descriptor.format));
    }
    let blocks = image
        .data
        .take()
        .ok_or(ImagePreparationError::InvalidBase)?;
    image.data = Some(decode_bc7_chain(
        &blocks,
        descriptor.size.width as usize,
        descriptor.size.height as usize,
        descriptor.mip_level_count,
    )?);
    Ok(())
}
/// Whether `image` is a base level that needs a mip chain for `mode`. Native
/// compressed chains, arrays and other formats retain their layout.
fn check_base(image: &Image, mode: Rgba8MipMode) -> Result<bool, ImagePreparationError> {
    let descriptor = &image.texture_descriptor;
    if descriptor.mip_level_count > 1
        || descriptor.dimension != TextureDimension::D2
        || descriptor.size.depth_or_array_layers != 1
        || !matches!(
            descriptor.format,
            TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb | TextureFormat::Rgba16Unorm
        )
    {
        return Ok(false);
    }
    let format = descriptor.format;
    let expected = match mode {
        Rgba8MipMode::SrgbColor => TextureFormat::Rgba8UnormSrgb,
        Rgba8MipMode::Linear | Rgba8MipMode::Normal => TextureFormat::Rgba8Unorm,
    };
    if format != TextureFormat::Rgba16Unorm && format != expected {
        return Err(ImagePreparationError::InvalidBase);
    }
    Ok(true)
}

fn prepare_image(image: &mut Image, mode: Rgba8MipMode) -> Result<(), ImagePreparationError> {
    if !check_base(image, mode)? {
        return Ok(());
    }
    let descriptor = &image.texture_descriptor;
    let format = descriptor.format;
    let width = descriptor.size.width as usize;
    let height = descriptor.size.height as usize;
    let base = image
        .data
        .take()
        .ok_or(ImagePreparationError::InvalidBase)?;
    let chain = if format == TextureFormat::Rgba16Unorm {
        // Native 16-bit decoded images have a linear UNORM format, including
        // color sources: preserve that encoding and full channel precision.
        let mode = if mode == Rgba8MipMode::SrgbColor {
            Rgba8MipMode::Linear
        } else {
            mode
        };
        rgba16_mip_chain(base, width, height, mode)
    } else {
        rgba8_mip_chain(base, width, height, mode)
    };
    let (data, levels) = chain.ok_or(ImagePreparationError::InvalidBase)?;
    image.data = Some(data);
    image.texture_descriptor.mip_level_count = levels;
    Ok(())
}

/// Read-only prepared-source stores shared by rendering consumers.
#[derive(bevy::ecs::system::SystemParam)]
pub struct ShaderImageAssets<'w> {
    colors: Res<'w, Assets<PreparedShaderImage<ColorMip>>>,
    linear: Res<'w, Assets<PreparedShaderImage<LinearMip>>>,
    normals: Res<'w, Assets<PreparedShaderImage<NormalMip>>>,
}
impl ShaderImageAssets<'_> {
    /// Resolve a native image only after its complete source is published.
    pub fn get<'a>(&'a self, source: &'a ShaderTexture) -> Option<&'a Handle<Image>> {
        match source {
            ShaderTexture::Image(h) => Some(h),
            ShaderTexture::Color(h) => self.colors.get(h).map(|a| &a.image),
            ShaderTexture::Linear(h) => self.linear.get(h).map(|a| &a.image),
            ShaderTexture::Normal(h) => self.normals.get(h).map(|a| &a.image),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::asset::{
        AssetPlugin,
        io::{
            AssetSourceBuilder, AssetSourceId,
            memory::{Dir, MemoryAssetReader},
        },
    };
    use bevy::image::ImageFilterMode;
    use std::{
        path::Path,
        time::{Duration, Instant},
    };
    // Inline PNG codec fixtures, independent of repository and Twin assets.
    const DARK: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6,
        0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 80, 80, 80, 248, 15,
        194, 12, 48, 6, 0, 44, 52, 5, 125, 72, 187, 215, 130, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
        96, 130,
    ];
    const LIGHT: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6,
        0, 0, 0, 114, 182, 13, 36, 0, 0, 0, 17, 73, 68, 65, 84, 120, 156, 99, 120, 240, 224, 193,
        127, 16, 102, 128, 49, 0, 129, 180, 14, 125, 139, 2, 216, 129, 0, 0, 0, 0, 73, 69, 78, 68,
        174, 66, 96, 130,
    ];
    // Native 16-bit RGB PNG: opposed slopes with sub-8-bit channel detail.
    const NORMAL16: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 16,
        2, 0, 0, 0, 173, 68, 70, 48, 0, 0, 0, 22, 73, 68, 65, 84, 120, 156, 99, 48, 176, 108, 96,
        248, 94, 127, 254, 24, 136, 100, 64, 230, 0, 0, 145, 14, 11, 213, 121, 191, 104, 68, 0, 0,
        0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    fn update_until(app: &mut App, mut ready: impl FnMut(&World) -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            app.update();
            if ready(app.world()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("image asset did not reach its expected terminal state");
    }
    #[test]
    fn image_load_and_reload_publish_complete_chains_without_replacing_native_loading() {
        let dir = Dir::default();
        dir.insert_asset(Path::new("raster.png"), DARK);
        dir.insert_asset(Path::new("normal16.png"), NORMAL16);
        dir.insert_asset(Path::new("invalid.png"), b"invalid PNG".as_slice());
        let source = dir.clone();
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: source.clone(),
                })
            }),
        );
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
        ));
        app.register_asset_loader(ImageLoader::new(CompressedImageFormats::NONE));
        // The formats a renderer publishes make this World one that draws.
        app.insert_resource(CompressedImageFormatSupport(CompressedImageFormats::NONE));
        app.add_plugins(LuncoImagePlugin);
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let native = server
            .load_builder()
            .with_settings(|s: &mut ImageLoaderSettings| s.is_srgb = false)
            .load::<Image>("raster.png");
        let color =
            ShaderTexture::load_raster(&server, "raster.png".into(), TextureLayer::Albedo, 8)
                .unwrap();
        let scalar =
            ShaderTexture::load_raster(&server, "raster.png".into(), TextureLayer::Surface, 8)
                .unwrap();
        let normal =
            ShaderTexture::load_raster(&server, "raster.png".into(), TextureLayer::Normal, 8)
                .unwrap();
        let normal16 =
            ShaderTexture::load_raster(&server, "normal16.png".into(), TextureLayer::Normal, 8)
                .unwrap();
        assert_ne!(color.id(), scalar.id());
        assert_ne!(normal.id(), scalar.id());
        let invalid =
            ShaderTexture::load_raster(&server, "invalid.png".into(), TextureLayer::Albedo, 8)
                .unwrap();
        let inspect = |world: &World, value: u8| -> bool {
            let mut all = true;
            let images = world.resource::<Assets<Image>>();
            for (source, mode) in [
                (&color, Rgba8MipMode::SrgbColor),
                (&scalar, Rgba8MipMode::Linear),
                (&normal, Rgba8MipMode::Normal),
            ] {
                let child = match source {
                    ShaderTexture::Color(h) => world
                        .resource::<Assets<PreparedShaderImage<ColorMip>>>()
                        .get(h)
                        .map(|a| &a.image),
                    ShaderTexture::Linear(h) => world
                        .resource::<Assets<PreparedShaderImage<LinearMip>>>()
                        .get(h)
                        .map(|a| &a.image),
                    ShaderTexture::Normal(h) => world
                        .resource::<Assets<PreparedShaderImage<NormalMip>>>()
                        .get(h)
                        .map(|a| &a.image),
                    _ => unreachable!(),
                };
                if let Some(child) = child {
                    let image = images
                        .get(child)
                        .expect("child published before source readiness");
                    assert_eq!(
                        image.asset_usage,
                        bevy::asset::RenderAssetUsages::RENDER_WORLD
                    );
                    assert_eq!(image.texture_descriptor.mip_level_count, 2);
                    let pixels = image.data.as_ref().expect("pixels");
                    let source_value = pixels[0];
                    let expected = rgba8_mip_chain(
                        [source_value, source_value, source_value, 255].repeat(4),
                        2,
                        2,
                        mode,
                    )
                    .unwrap()
                    .0;
                    assert_eq!(pixels, &expected);
                    let ImageSampler::Descriptor(sampler) = &image.sampler else {
                        panic!("missing sampler")
                    };
                    assert_eq!(sampler.mipmap_filter, ImageFilterMode::Linear);
                    assert_eq!(sampler.anisotropy_clamp, 8);
                    all &= source_value == value;
                } else {
                    all = false;
                }
            }
            all
        };
        update_until(&mut app, |world| {
            let loaded16 = match &normal16 {
                ShaderTexture::Normal(h) => world
                    .resource::<Assets<PreparedShaderImage<NormalMip>>>()
                    .get(h),
                _ => unreachable!(),
            };
            let ready16 = loaded16.is_some_and(|prepared| {
                let images = world.resource::<Assets<Image>>();
                let image = images.get(&prepared.image).expect("published child");
                assert_eq!(image.texture_descriptor.format, TextureFormat::Rgba16Unorm);
                assert_eq!(image.texture_descriptor.mip_level_count, 2);
                let pixels = image.data.as_ref().unwrap();
                assert_eq!(pixels.len(), 40);
                let first: Vec<_> = pixels[..8]
                    .chunks_exact(2)
                    .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                    .collect();
                assert_eq!(first, [12345, 32768, 63359, 65535]);
                let last: Vec<_> = pixels[32..]
                    .chunks_exact(2)
                    .map(|c| u16::from_ne_bytes([c[0], c[1]]))
                    .collect();
                assert!((last[0] as i32 - 32768).abs() <= 1);
                assert!((last[1] as i32 - 32768).abs() <= 1);
                assert_eq!(last[2], 65535);
                assert_eq!(last[3], 65535);
                let ImageSampler::Descriptor(sampler) = &image.sampler else {
                    panic!("sampler");
                };
                assert_eq!(sampler.mipmap_filter, ImageFilterMode::Linear);
                assert_eq!(sampler.anisotropy_clamp, 8);
                true
            });
            inspect(world, 32)
                && ready16
                && images_native_ready(world, &native)
                && server
                    .get_load_state(invalid.id())
                    .is_some_and(|s| s.is_failed())
        });
        let native_image = app
            .world()
            .resource::<Assets<Image>>()
            .get(&native)
            .unwrap();
        assert_eq!(
            native_image.texture_descriptor.format,
            TextureFormat::Rgba8Unorm
        );
        assert_eq!(native_image.texture_descriptor.mip_level_count, 1);
        assert!(matches!(native_image.sampler, ImageSampler::Default));
        dir.insert_asset(Path::new("raster.png"), LIGHT);
        server.reload("raster.png");
        update_until(&mut app, |world| inspect(world, 224));
    }
    fn images_native_ready(world: &World, handle: &Handle<Image>) -> bool {
        world.resource::<Assets<Image>>().get(handle).is_some()
    }

    #[test]
    fn a_world_without_a_renderer_keeps_checked_images_without_pixels() {
        let dir = Dir::default();
        dir.insert_asset(Path::new("raster.png"), DARK);
        dir.insert_asset(Path::new("invalid.png"), b"invalid PNG".as_slice());
        let source = dir.clone();
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: source.clone(),
                })
            }),
        );
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
            LuncoImagePlugin,
        ));
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let load = |path: &'static str| {
            ShaderTexture::load_raster(&server, path.into(), TextureLayer::Albedo, 8).unwrap()
        };
        let (color, invalid) = (load("raster.png"), load("invalid.png"));
        update_until(&mut app, |world| {
            let ShaderTexture::Color(source) = &color else {
                unreachable!()
            };
            let Some(prepared) = world
                .resource::<Assets<PreparedShaderImage<ColorMip>>>()
                .get(source)
            else {
                return false;
            };
            let image = world
                .resource::<Assets<Image>>()
                .get(&prepared.image)
                .expect("child published before source readiness");
            assert!(image.data.is_none());
            assert_eq!(image.texture_descriptor.size.width, 2);
            assert!(matches!(image.sampler, ImageSampler::Descriptor(_)));
            server
                .get_load_state(invalid.id())
                .is_some_and(|state| state.is_failed())
        });
    }

    #[test]
    fn compressed_images_keep_their_blocks_or_are_unpacked_for_the_device() {
        let texels = [40, 80, 120, 255].repeat(8 * 4);
        let file = lunco_texture::encode_bc7_ktx2(
            texels,
            8,
            4,
            Rgba8MipMode::SrgbColor,
            lunco_texture::Bc7Quality::Fast,
            || Ok::<_, std::convert::Infallible>(()),
        )
        .unwrap();
        for (formats, format, length) in [
            (
                CompressedImageFormats::BC,
                TextureFormat::Bc7RgbaUnormSrgb,
                (2 + 1 + 1 + 1) * 16,
            ),
            (
                CompressedImageFormats::NONE,
                TextureFormat::Rgba8UnormSrgb,
                (32 + 8 + 2 + 1) * 4,
            ),
        ] {
            let dir = Dir::default();
            dir.insert_asset(Path::new("map.ktx2"), file.clone());
            let mut app = App::new();
            app.register_asset_source(
                AssetSourceId::Default,
                AssetSourceBuilder::new(move || Box::new(MemoryAssetReader { root: dir.clone() })),
            );
            app.add_plugins((
                MinimalPlugins,
                AssetPlugin::default(),
                bevy::image::ImagePlugin::default(),
            ))
            .insert_resource(CompressedImageFormatSupport(formats))
            .add_plugins(LuncoImagePlugin);
            app.finish();
            app.cleanup();
            let server = app.world().resource::<AssetServer>().clone();
            let texture =
                ShaderTexture::load_raster(&server, "map.ktx2".into(), TextureLayer::Albedo, 8)
                    .unwrap();
            let ShaderTexture::Color(source) = &texture else {
                unreachable!()
            };
            update_until(&mut app, |world| {
                let state = server.get_load_state(source.id());
                assert!(!state.is_some_and(|state| state.is_failed()), "{formats:?}");
                let Some(prepared) = world
                    .resource::<Assets<PreparedShaderImage<ColorMip>>>()
                    .get(source)
                else {
                    return false;
                };
                let images = world.resource::<Assets<Image>>();
                let image = images.get(&prepared.image).expect("published child");
                assert_eq!(image.texture_descriptor.format, format);
                assert_eq!(image.texture_descriptor.mip_level_count, 4);
                assert_eq!(image.data.as_ref().unwrap().len(), length);
                true
            });
        }
    }

    #[derive(Asset, TypePath)]
    struct ImageContainer;

    #[derive(TypePath)]
    struct ImageContainerLoader;

    impl AssetLoader for ImageContainerLoader {
        type Asset = ImageContainer;
        type Settings = ();
        type Error = std::io::Error;

        async fn load(
            &self,
            reader: &mut dyn Reader,
            _: &(),
            context: &mut LoadContext<'_>,
        ) -> Result<ImageContainer, Self::Error> {
            let mut source = Vec::new();
            reader.read_to_end(&mut source).await?;
            let value = *source.first().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "empty image container")
            })?;
            let mut image = Image::default();
            image.texture_descriptor.size.width = 2;
            image.texture_descriptor.size.height = 2;
            image.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
            let (data, levels) = rgba8_mip_chain(
                [value, value, value, 255].repeat(4),
                2,
                2,
                Rgba8MipMode::SrgbColor,
            )
            .unwrap();
            image.data = Some(data);
            image.texture_descriptor.mip_level_count = levels;
            context.add_labeled_asset("texture".to_string(), image);
            Ok(ImageContainer)
        }

        fn extensions(&self) -> &[&str] {
            &["image-container"]
        }
    }

    #[test]
    fn image_native_container_labels_reload_and_raster_requests_reject_labels() {
        let dir = Dir::default();
        dir.insert_asset(Path::new("source.image-container"), &[32][..]);
        let source = dir.clone();
        let mut app = App::new();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || {
                Box::new(MemoryAssetReader {
                    root: source.clone(),
                })
            }),
        );
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::image::ImagePlugin::default(),
        ));
        app.init_asset::<ImageContainer>()
            .register_asset_loader(ImageContainerLoader)
            .add_plugins(LuncoImagePlugin);
        app.finish();
        app.cleanup();
        let server = app.world().resource::<AssetServer>().clone();
        let path: AssetPath = "source.image-container#texture".into();
        let error =
            ShaderTexture::load_raster(&server, path.clone(), TextureLayer::Albedo, 8).unwrap_err();
        assert!(
            matches!(error, RasterSourceError::ContainerLabel(ref rejected) if rejected == &path)
        );
        assert!(
            server
                .get_handle::<PreparedShaderImage<ColorMip>>(path.clone())
                .is_none()
        );
        let image = server.load::<Image>(path);
        let look = crate::ShaderLook::new("native-shader.wesl")
            .with_texture(TextureLayer::Albedo, image.clone());
        assert_eq!(look.textures[&TextureLayer::Albedo].image(), Some(&image));
        let ready = |world: &World, expected| {
            let state = server.get_load_state(image.id());
            assert!(
                !state.as_ref().is_some_and(|state| state.is_failed()),
                "native container image {expected} failed: {state:?}"
            );
            world
                .resource::<Assets<Image>>()
                .get(&image)
                .is_some_and(|image| {
                    assert_eq!(image.texture_descriptor.mip_level_count, 2);
                    image.data.as_ref().is_some_and(|data| data[0] == expected)
                })
        };
        update_until(&mut app, |world| ready(world, 32));
        dir.insert_asset(Path::new("source.image-container"), &[224][..]);
        server.reload("source.image-container#texture");
        update_until(&mut app, |world| ready(world, 224));
    }

    #[test]
    fn image_preparation_rejects_invalid_pixels_and_preserves_native_chains() {
        let mut image = Image::default();
        image.texture_descriptor.format = TextureFormat::Rgba8UnormSrgb;
        image.data = None;
        assert!(prepare_image(&mut image, Rgba8MipMode::SrgbColor).is_err());
        image.data = Some(vec![0]);
        assert!(prepare_image(&mut image, Rgba8MipMode::SrgbColor).is_err());
        image.data = Some(vec![0; 4]);
        assert!(prepare_image(&mut image, Rgba8MipMode::Normal).is_err());
        image.texture_descriptor.mip_level_count = 2;
        let expected = image.clone();
        prepare_image(&mut image, Rgba8MipMode::SrgbColor).unwrap();
        assert_eq!(image, expected);
    }
}
