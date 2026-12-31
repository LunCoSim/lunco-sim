//! BC7 blocks in a KTX2 container.

use crate::{Rgba8MipMode, rgba8_mip_chain};
use block_compression::{
    BC7Settings, CompressionVariant, decode::decompress_blocks_as_rgba8, encode::compress_rgba8,
};
use ktx2::{Format, Header, Index, LevelIndex, dfd};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Texels on a side of a block.
const BLOCK: usize = 4;
/// Bytes of a BC7 block, for 16 texels.
const BLOCK_BYTES: usize = 16;

/// How long the encoder searches for the best blocks. The size of the result and the
/// cost of drawing it are the same for all.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Bc7Quality {
    /// A few seconds for an 8192 × 4096 map.
    #[default]
    Fast,
    /// About twice as long as [`Self::Fast`].
    Basic,
    /// About seven times as long as [`Self::Fast`].
    Slow,
}

impl Bc7Quality {
    /// The quality that a recipe names.
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "fast" => Some(Self::Fast),
            "basic" => Some(Self::Basic),
            "slow" => Some(Self::Slow),
            _ => None,
        }
    }

    fn settings(self, opaque: bool) -> BC7Settings {
        match (self, opaque) {
            (Self::Fast, true) => BC7Settings::opaque_fast(),
            (Self::Basic, true) => BC7Settings::opaque_basic(),
            (Self::Slow, true) => BC7Settings::opaque_slow(),
            (Self::Fast, false) => BC7Settings::alpha_fast(),
            (Self::Basic, false) => BC7Settings::alpha_basic(),
            (Self::Slow, false) => BC7Settings::alpha_slow(),
        }
    }
}

/// Why a texture could not be compressed or unpacked.
#[derive(Debug, thiserror::Error)]
pub enum Bc7Error<E = std::convert::Infallible> {
    /// GPUs take a block-compressed texture only in whole blocks.
    #[error("a block-compressed texture needs a width and height divisible by 4, not {0} x {1}")]
    Size(usize, usize),
    /// The texels or blocks do not fill the stated size.
    #[error("texture data does not match its size and mip levels")]
    Length,
    /// The container could not be read or described.
    #[error("KTX2: {0}")]
    Container(String),
    /// The caller stopped the work.
    #[error(transparent)]
    Stopped(E),
}

/// Compresses RGBA8 texels with a complete mip chain into a KTX2 file.
///
/// `mode` selects the filter of the mip chain, and whether the texels are sRGB. `check`
/// is asked between parts of the work and ends it early with its error.
pub fn encode_bc7_ktx2<E: Send>(
    base: Vec<u8>,
    width: usize,
    height: usize,
    mode: Rgba8MipMode,
    quality: Bc7Quality,
    check: impl Fn() -> Result<(), E> + Sync,
) -> Result<Vec<u8>, Bc7Error<E>> {
    if width == 0 || height == 0 || !width.is_multiple_of(BLOCK) || !height.is_multiple_of(BLOCK) {
        return Err(Bc7Error::Size(width, height));
    }
    let (Ok(pixel_width), Ok(pixel_height)) = (u32::try_from(width), u32::try_from(height)) else {
        return Err(Bc7Error::Size(width, height));
    };
    let opaque = base.chunks_exact(4).all(|texel| texel[3] == 255);
    let (texels, level_count) =
        rgba8_mip_chain(base, width, height, mode).ok_or(Bc7Error::Length)?;
    let variant = CompressionVariant::BC7(quality.settings(opaque));

    let mut levels = Vec::with_capacity(level_count as usize);
    let mut rest = texels.as_slice();
    for (level_width, level_height) in level_sizes(width, height, level_count) {
        let (level, next) = rest.split_at(level_width * level_height * 4);
        rest = next;
        levels.push(encode_level(
            level,
            level_width,
            level_height,
            variant,
            &check,
        )?);
    }
    let format = match mode {
        Rgba8MipMode::SrgbColor => Format::BC7_SRGB_BLOCK,
        Rgba8MipMode::Linear | Rgba8MipMode::Normal => Format::BC7_UNORM_BLOCK,
    };
    write_ktx2(format, pixel_width, pixel_height, &levels).map_err(Bc7Error::Container)
}

/// Unpacks a chain of BC7 levels, largest first, to RGBA8 texels in the same order.
pub fn decode_bc7_chain(
    blocks: &[u8],
    width: usize,
    height: usize,
    level_count: u32,
) -> Result<Vec<u8>, Bc7Error> {
    let mut texels = Vec::new();
    let mut rest = blocks;
    let mut row = Vec::new();
    for (level_width, level_height) in level_sizes(width, height, level_count) {
        let (columns, rows) = (level_width.div_ceil(BLOCK), level_height.div_ceil(BLOCK));
        let (level, next) = rest
            .split_at_checked(columns * rows * BLOCK_BYTES)
            .ok_or(Bc7Error::Length)?;
        rest = next;
        let stride = columns * BLOCK * 4;
        row.resize(stride * BLOCK, 0);
        for (index, blocks) in level.chunks_exact(columns * BLOCK_BYTES).enumerate() {
            decompress_blocks_as_rgba8(
                CompressionVariant::BC7(BC7Settings::opaque_fast()),
                (columns * BLOCK) as u32,
                BLOCK as u32,
                blocks,
                &mut row,
            );
            let lines = BLOCK.min(level_height - index * BLOCK);
            for line in row.chunks_exact(stride).take(lines) {
                texels.extend_from_slice(&line[..level_width * 4]);
            }
        }
    }
    if rest.is_empty() {
        Ok(texels)
    } else {
        Err(Bc7Error::Length)
    }
}

/// The width and height that a KTX2 file states.
pub fn ktx2_dimensions(file: &[u8]) -> Result<[u32; 2], Bc7Error> {
    let header = ktx2::Reader::new(file)
        .map_err(|error| Bc7Error::Container(format!("{error:?}")))?
        .header();
    Ok([header.pixel_width, header.pixel_height])
}

fn level_sizes(width: usize, height: usize, count: u32) -> impl Iterator<Item = (usize, usize)> {
    (0..count).map(move |level| ((width >> level).max(1), (height >> level).max(1)))
}

/// Compresses one level. Its last blocks repeat the texels of the edge.
///
/// On a desktop half of the processors take rows of blocks in turn: a map is prepared
/// while the application draws.
fn encode_level<E: Send>(
    texels: &[u8],
    width: usize,
    height: usize,
    variant: CompressionVariant,
    check: &(impl Fn() -> Result<(), E> + Sync),
) -> Result<Vec<u8>, Bc7Error<E>> {
    let (columns, rows) = (width.div_ceil(BLOCK), height.div_ceil(BLOCK));
    let mut blocks = vec![0; columns * rows * BLOCK_BYTES];
    let next_row = Mutex::new(blocks.chunks_exact_mut(columns * BLOCK_BYTES).enumerate());
    let stopped = Mutex::new(None);
    let stop = AtomicBool::new(false);
    let work = || {
        let stride = columns * BLOCK * 4;
        let mut padded = vec![0; stride * BLOCK];
        while !stop.load(Ordering::Relaxed) {
            let next = next_row.lock().expect("a worker does not panic").next();
            let Some((row, output)) = next else {
                return;
            };
            if let Err(error) = check() {
                *stopped.lock().expect("a worker does not panic") = Some(error);
                stop.store(true, Ordering::Relaxed);
                return;
            }
            for (line, target) in padded.chunks_exact_mut(stride).enumerate() {
                let y = (row * BLOCK + line).min(height - 1);
                let source = &texels[y * width * 4..(y + 1) * width * 4];
                let (inside, outside) = target.split_at_mut(width * 4);
                inside.copy_from_slice(source);
                for texel in outside.chunks_exact_mut(4) {
                    texel.copy_from_slice(&source[(width - 1) * 4..]);
                }
            }
            compress_rgba8(
                variant,
                &padded,
                output,
                (columns * BLOCK) as u32,
                BLOCK as u32,
                stride as u32,
            );
        }
    };
    // A page may not wait for another thread, so there the caller does all rows.
    #[cfg(target_family = "wasm")]
    work();
    #[cfg(not(target_family = "wasm"))]
    {
        let workers = std::thread::available_parallelism()
            .map_or(1, |count| count.get().div_ceil(2))
            .min(rows);
        std::thread::scope(|scope| {
            for _ in 1..workers {
                scope.spawn(work);
            }
            work();
        });
    }
    match stopped.into_inner().expect("a worker does not panic") {
        Some(error) => Err(Bc7Error::Stopped(error)),
        None => Ok(blocks),
    }
}

/// Lays out a KTX2 file: header, index of the levels, description of the format, the
/// name of the writer, and the levels from the smallest to the largest.
fn write_ktx2(
    format: Format,
    width: u32,
    height: u32,
    levels: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    let (basic, type_size) =
        dfd::Basic::from_format(format).map_err(|error| format!("{error:?}"))?;
    let block = dfd::Block::Basic(basic).to_vec();
    let mut description = (4 + block.len() as u32).to_le_bytes().to_vec();
    description.extend(block);

    let writer = b"KTXwriter\0LunCoSim\0";
    let mut metadata = (writer.len() as u32).to_le_bytes().to_vec();
    metadata.extend(writer);
    metadata.resize(metadata.len().next_multiple_of(4), 0);

    let description_at = Header::LENGTH + levels.len() * LevelIndex::LENGTH;
    let metadata_at = description_at + description.len();
    let mut end = metadata_at + metadata.len();
    let mut index = vec![[0; LevelIndex::LENGTH]; levels.len()];
    for (entry, level) in index.iter_mut().zip(levels).rev() {
        let at = end.next_multiple_of(BLOCK_BYTES);
        *entry = LevelIndex {
            byte_offset: at as u64,
            byte_length: level.len() as u64,
            uncompressed_byte_length: level.len() as u64,
        }
        .as_bytes();
        end = at + level.len();
    }

    let mut file = Vec::with_capacity(end);
    file.extend(
        Header {
            format: Some(format),
            type_size,
            pixel_width: width,
            pixel_height: height,
            pixel_depth: 0,
            layer_count: 0,
            face_count: 1,
            level_count: levels.len() as u32,
            supercompression_scheme: None,
            index: Index {
                dfd_byte_offset: description_at as u32,
                dfd_byte_length: description.len() as u32,
                kvd_byte_offset: metadata_at as u32,
                kvd_byte_length: metadata.len() as u32,
                sgd_byte_offset: 0,
                sgd_byte_length: 0,
            },
        }
        .as_bytes(),
    );
    file.extend(index.as_flattened());
    file.extend(description);
    file.extend(metadata);
    for level in levels.iter().rev() {
        file.resize(file.len().next_multiple_of(BLOCK_BYTES), 0);
        file.extend(level);
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::convert::Infallible;

    /// A slope that differs along both axes, with one colour ramp: BC7 holds it closely.
    fn gradient(width: usize, height: usize, alpha: bool) -> Vec<u8> {
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .flat_map(|(x, y)| {
                let value = (255 * (x + 3 * y) / (width + 3 * height)) as u8;
                [
                    value,
                    value / 2,
                    255 - value,
                    if alpha { value } else { 255 },
                ]
            })
            .collect()
    }

    fn encode(texels: Vec<u8>, width: usize, height: usize, mode: Rgba8MipMode) -> Vec<u8> {
        let go = || Ok::<_, Infallible>(());
        encode_bc7_ktx2(texels, width, height, mode, Bc7Quality::Fast, go).unwrap()
    }

    #[test]
    fn a_compressed_file_reads_back_as_the_same_chain_of_pictures() {
        // 20 x 12 has levels of 10 x 6, 5 x 3 and less, which do not fill their blocks.
        for alpha in [false, true] {
            let texels = gradient(20, 12, alpha);
            let mode = Rgba8MipMode::SrgbColor;
            let (expected, count) = rgba8_mip_chain(texels.clone(), 20, 12, mode).unwrap();
            let file = encode(texels, 20, 12, mode);
            assert_eq!(ktx2_dimensions(&file).unwrap(), [20, 12]);
            let reader = ktx2::Reader::new(&file).unwrap();
            assert_eq!(reader.header().format, Some(Format::BC7_SRGB_BLOCK));
            assert_eq!(reader.header().level_count, count);
            assert_eq!(reader.writer(), Some("LunCoSim\0"));
            let levels: Vec<_> = reader.levels().map(|level| level.data).collect();
            for level in reader.levels() {
                let at = level.data.as_ptr() as usize - file.as_ptr() as usize;
                assert_eq!(at % BLOCK_BYTES, 0);
            }
            let decoded = decode_bc7_chain(&levels.concat(), 20, 12, count).unwrap();
            assert_eq!(decoded.len(), expected.len());
            let worst = decoded
                .iter()
                .zip(&expected)
                .map(|(a, b)| a.abs_diff(*b))
                .max();
            assert!(worst <= Some(12), "{worst:?}");
        }
    }

    #[test]
    fn data_textures_are_marked_linear() {
        let file = encode(gradient(8, 8, false), 8, 8, Rgba8MipMode::Normal);
        let header = ktx2::Reader::new(&file).unwrap().header();
        assert_eq!(header.format, Some(Format::BC7_UNORM_BLOCK));
    }

    #[test]
    fn invalid_input_and_a_stop_are_reported() {
        let mode = Rgba8MipMode::Linear;
        let go = || Ok::<_, &str>(());
        let encode = |texels, width, check: &(dyn Fn() -> Result<(), &'static str> + Sync)| {
            encode_bc7_ktx2(texels, width, 8, mode, Bc7Quality::Fast, check)
        };
        let result = encode(vec![0; 6 * 8 * 4], 6, &go);
        assert!(matches!(result, Err(Bc7Error::Size(6, 8))));
        assert!(matches!(encode(vec![0; 3], 8, &go), Err(Bc7Error::Length)));
        let stopped = encode(vec![0; 8 * 8 * 4], 8, &|| Err("cancelled"));
        assert!(matches!(stopped, Err(Bc7Error::Stopped("cancelled"))));
        assert!(matches!(
            decode_bc7_chain(&[0; 15], 4, 4, 1),
            Err(Bc7Error::Length)
        ));
        assert!(ktx2_dimensions(b"not a texture").is_err());
    }
}
