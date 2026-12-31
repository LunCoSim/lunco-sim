//! Texel work that needs no renderer: mip chains and block compression.
//!
//! Asset preparation writes a compressed texture once as a standard KTX2 file
//! ([`encode_bc7_ktx2`]); the image loader hands its blocks to the GPU as they are,
//! or unpacks them ([`decode_bc7_chain`]) for a device that cannot read them.

mod bc7;
mod mips;

pub use bc7::{Bc7Error, Bc7Quality, decode_bc7_chain, encode_bc7_ktx2, ktx2_dimensions};
pub use mips::{Rgba8MipMode, rgba8_mip_chain, rgba16_mip_chain};
