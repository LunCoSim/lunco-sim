//! Projects `LunCoOrbitPathAPI` and `LunCoFrameAxesAPI` into the render-free
//! annotation components.

use bevy::prelude::*;
use lunco_render::{FrameAxesLook, OrbitPathLook};
use openusd::sdf::Path as SdfPath;

use crate::ComposedReader;

const ORBIT_PATH_API: &str = "LunCoOrbitPathAPI";
const ORBIT_PATH_COLOR: &str = "lunco:orbitPath:color";
const FRAME_AXES_API: &str = "LunCoFrameAxesAPI";
const FRAME_AXES_LENGTH: &str = "lunco:frameAxes:lengthM";

/// The schema default of [`ORBIT_PATH_COLOR`].
const DEFAULT_PATH_COLOR: [f64; 3] = [0.2, 0.7, 1.0];
/// The schema default of [`FRAME_AXES_LENGTH`].
const DEFAULT_AXES_LENGTH_M: f64 = 1.0;

fn read_orbit_path(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<Option<OrbitPathLook>, ()> {
    if !reader.has_api_schema(path, ORBIT_PATH_API) {
        return Ok(None);
    }
    let color = if reader.has_authored_attribute(path, ORBIT_PATH_COLOR) {
        reader.vec3_f64(path, ORBIT_PATH_COLOR).ok_or(())?
    } else {
        DEFAULT_PATH_COLOR
    };
    if color.iter().any(|c| !c.is_finite() || *c < 0.0) {
        return Err(());
    }
    let [red, green, blue] = color.map(|c| c as f32);
    Ok(Some(OrbitPathLook {
        color: LinearRgba::rgb(red, green, blue),
    }))
}

fn read_frame_axes(
    reader: &ComposedReader<'_>,
    path: &SdfPath,
) -> Result<Option<FrameAxesLook>, ()> {
    if !reader.has_api_schema(path, FRAME_AXES_API) {
        return Ok(None);
    }
    let length =
        crate::read_real_strict(reader, path, FRAME_AXES_LENGTH)?.unwrap_or(DEFAULT_AXES_LENGTH_M);
    if !length.is_finite() || length <= 0.0 {
        return Err(());
    }
    Ok(Some(FrameAxesLook {
        length_m: length as f32,
    }))
}

/// Give `entity` the annotations its prim asks for and retire the ones it no
/// longer does.
pub(crate) fn project(
    reader: &ComposedReader<'_>,
    entity: Entity,
    prim_path: &str,
    path: &SdfPath,
    commands: &mut Commands,
) {
    let path_look = read_orbit_path(reader, path).unwrap_or_else(|()| {
        warn!("[usd-celestial] {prim_path} has a malformed {ORBIT_PATH_COLOR}; no path is drawn");
        None
    });
    let axes_look = read_frame_axes(reader, path).unwrap_or_else(|()| {
        warn!("[usd-celestial] {prim_path} needs {FRAME_AXES_LENGTH} > 0; no axes are drawn");
        None
    });
    let mut entity = commands.entity(entity);
    match path_look {
        Some(look) => entity.try_insert(look),
        None => entity.try_remove::<OrbitPathLook>(),
    };
    match axes_look {
        Some(look) => entity.try_insert(look),
        None => entity.try_remove::<FrameAxesLook>(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::view;

    #[test]
    fn annotations_are_opt_in_and_refuse_malformed_values() {
        let (stage, path) = view(
            r#"#usda 1.0
def Xform "World"
{
    def Xform "Body" (
        prepend apiSchemas = ["LunCoOrbitPathAPI", "LunCoFrameAxesAPI"]
    )
    {
        color3f lunco:orbitPath:color = (1, 0.5, 0)
        double lunco:frameAxes:lengthM = 0.4
    }
    def Xform "Plain"
    {
        double lunco:frameAxes:lengthM = 0.4
    }
    def Xform "Bad" (
        prepend apiSchemas = ["LunCoFrameAxesAPI"]
    )
    {
        double lunco:frameAxes:lengthM = 0
    }
}
"#,
        );
        let reader = &stage.view();
        let look = read_orbit_path(reader, &path).unwrap().unwrap();
        assert_eq!(look.color, LinearRgba::rgb(1.0, 0.5, 0.0));
        let axes = read_frame_axes(reader, &path).unwrap().unwrap();
        assert_eq!(axes.length_m, 0.4);
        let plain = SdfPath::new("/World/Plain").unwrap();
        assert_eq!(read_frame_axes(reader, &plain), Ok(None));
        assert_eq!(read_orbit_path(reader, &plain), Ok(None));
        let bad = SdfPath::new("/World/Bad").unwrap();
        assert_eq!(read_frame_axes(reader, &bad), Err(()));
    }
}
