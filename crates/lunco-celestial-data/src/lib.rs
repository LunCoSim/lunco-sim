//! Dependency-free celestial data shared by simulation and offline asset tools.

/// IAU/WGCCRE mean radius of the Moon, in metres.
pub const MOON_MEAN_RADIUS_M: f64 = 1_737_400.0;

/// IUGG mean radius of the Earth, in metres. The simulator models Earth as a
/// sphere of this radius; geodetic WGS84 coordinates are its latitude and
/// longitude.
pub const EARTH_MEAN_RADIUS_M: f64 = 6_371_000.0;

/// WGS84 semi-major axis, in metres. Source rasters georeferenced on WGS84
/// use this ellipsoid to place their samples.
pub const WGS84_SEMI_MAJOR_M: f64 = 6_378_137.0;

/// WGS84 inverse flattening.
pub const WGS84_INVERSE_FLATTENING: f64 = 298.257_223_563;
