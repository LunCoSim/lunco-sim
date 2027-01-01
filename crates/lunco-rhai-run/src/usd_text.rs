//! The parts of USD text that are too slow or too exact for a script: numbers,
//! tuples and meshes. `assets/scripting/lib/usd_write.rhai` builds the prims,
//! materials and layers from them.
//!
//! [`UsdMesh`] is a surface of pieces that are added one after another: open
//! bars, turned surfaces and free faces, with shared points and the faces in the
//! order of the calls. The closed solids with checked profiles are
//! `extrude_profile` and `revolve_profile` of `lunco-scripting-rhai-core`; they
//! share no points between faces and refuse an open profile.

use std::f64::consts::TAU;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use lunco_hooks_rhai::tool_limits::MAX_MESH_ITEMS;
use lunco_scripting_rhai_core::rhai_math::{to_vec2, to_vec3};
use rhai::{Array, Dynamic, Engine, EvalAltResult, INT, ImmutableString};

use crate::fail;

type Fallible<T> = Result<T, Box<EvalAltResult>>;
type Point = [f64; 3];

/// Points closer than this are one point.
const SAME_POINT: f64 = 1e-6;
/// An arc this close to a full turn is closed.
const FULL_TURN: f64 = 1e-9;
/// Side of a lathe when the script names none.
const LATHE_SIDES: INT = 48;

/// The shortest decimal text that gives `value` back, always with a point or an
/// exponent: `1.0`, `0.25`, `3.4e-05`.
fn exact_text(value: f64) -> String {
    let text = format!("{value:?}");
    match text.split_once('e') {
        Some((digits, exponent)) => {
            let (sign, exponent) = match exponent.strip_prefix('-') {
                Some(exponent) => ('-', exponent),
                None => ('+', exponent),
            };
            format!("{digits}e{sign}{exponent:0>2}")
        }
        None => text,
    }
}

/// `value` rounded to five decimals, a hundredth of a millimetre.
fn rounded_text(value: f64) -> String {
    let rounded = format!("{value:.5}");
    exact_text(
        rounded
            .parse()
            .expect("a formatted finite number is a number"),
    )
}

fn tuple_text(values: &[f64]) -> String {
    let values: Vec<String> = values.iter().copied().map(rounded_text).collect();
    format!("({})", values.join(", "))
}

fn finite(value: &Dynamic) -> Fallible<f64> {
    let number = if let Ok(number) = value.as_float() {
        number
    } else if let Ok(number) = value.as_int() {
        number as f64
    } else {
        return Err(fail(format!(
            "expected a number, got {}",
            value.type_name()
        )));
    };
    if number.is_finite() {
        Ok(number)
    } else {
        Err(fail(format!("expected a finite number, got {number}")))
    }
}

/// A `Vec3`, a `Vec2` or an array of numbers.
fn components(value: &Dynamic) -> Fallible<Vec<f64>> {
    if let Some(array) = value.read_lock::<Array>() {
        return array.iter().map(finite).collect();
    }
    to_vec3(value)
        .map(|vector| vector.to_array().to_vec())
        .or_else(|| to_vec2(value).map(|vector| vector.to_array().to_vec()))
        .ok_or_else(|| {
            fail(format!(
                "expected a list of numbers, got {}",
                value.type_name()
            ))
        })
}

fn point(value: &Dynamic, what: &str) -> Fallible<Point> {
    to_vec3(value)
        .map(|vector| vector.to_array())
        .ok_or_else(|| fail(format!("{what} must be three finite numbers")))
}

fn array(value: &Dynamic, what: &str) -> Fallible<Array> {
    value
        .read_lock::<Array>()
        .map(|array| Array::clone(&array))
        .ok_or_else(|| fail(format!("{what} must be a list")))
}

/// Each line of `text` that is not empty moved right by `levels` levels of four
/// spaces, without the empty lines around it.
fn indent(text: &str, levels: INT) -> Fallible<String> {
    let levels = usize::try_from(levels)
        .ok()
        .filter(|levels| *levels <= 64)
        .ok_or_else(|| fail("the levels of an indent are 0 to 64"))?;
    let margin = "    ".repeat(levels);
    let text = text.trim_matches('\n');
    let mut out = String::with_capacity(text.len() + text.len() / 8);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if !line.is_empty() {
            out.push_str(&margin);
            out.push_str(line);
        }
    }
    Ok(out)
}

fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: Point, b: Point) -> Point {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn length(a: Point) -> f64 {
    (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()
}

fn divided(a: Point, by: f64) -> Point {
    a.map(|value| value / by)
}

/// One piece as a call added it: its points and its role.
#[derive(Clone)]
struct Piece {
    first: usize,
    count: usize,
    role: ImmutableString,
}

#[derive(Default)]
struct Surface {
    points: Vec<Point>,
    faces: Vec<Vec<usize>>,
    pieces: Vec<Piece>,
}

impl Surface {
    /// Add points, and faces that count from the first of them.
    fn add(&mut self, points: Vec<Point>, faces: Vec<Vec<usize>>) -> Fallible<()> {
        if self.points.len() + points.len() > MAX_MESH_ITEMS
            || self.faces.len() + faces.len() > MAX_MESH_ITEMS
        {
            return Err(fail(format!(
                "a mesh has at most {MAX_MESH_ITEMS} points and as many faces"
            )));
        }
        for (index, face) in faces.iter().enumerate() {
            if face.len() < 3 {
                return Err(fail(format!("face {index} has fewer than three points")));
            }
            if let Some(missing) = face.iter().find(|corner| **corner >= points.len()) {
                return Err(fail(format!(
                    "face {index} names point {missing}, but the piece has {}",
                    points.len()
                )));
            }
        }
        let first = self.points.len();
        self.pieces.push(Piece {
            first,
            count: points.len(),
            role: ImmutableString::new(),
        });
        self.points.extend(points);
        self.faces.extend(faces.into_iter().map(|mut face| {
            for corner in &mut face {
                *corner += first;
            }
            face
        }));
        Ok(())
    }

    /// A bar from `a` to `b`, `width` along its first side and `depth` along
    /// the other.
    fn beam(&mut self, a: Point, b: Point, width: f64, depth: f64) -> Fallible<()> {
        let way = minus(b, a);
        let long = length(way);
        if long == 0.0 {
            return Err(fail("a beam needs two different ends"));
        }
        let axis = divided(way, long);
        let reference = if axis[1].abs() < 0.9 {
            [0.0, 1.0, 0.0]
        } else {
            [1.0, 0.0, 0.0]
        };
        let u = cross(axis, reference);
        let u = divided(u, length(u));
        let v = cross(axis, u);
        let mut points = Vec::with_capacity(8);
        for end in [a, b] {
            for (along_u, along_v) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                points.push(std::array::from_fn(|i| {
                    end[i] + along_u * u[i] * width / 2.0 + along_v * v[i] * depth / 2.0
                }));
            }
        }
        let faces = [
            [3, 2, 1, 0],
            [4, 5, 6, 7],
            [0, 1, 5, 4],
            [1, 2, 6, 5],
            [2, 3, 7, 6],
            [3, 0, 4, 7],
        ];
        self.add(points, faces.iter().map(|face| face.to_vec()).collect())
    }

    /// Turn `(radius, y)` points about the +Y axis through `at` (x, z), from
    /// the angle `from` to `to` in radians.
    fn lathe(
        &mut self,
        profile: &[[f64; 2]],
        sides: INT,
        from: f64,
        to: f64,
        at: [f64; 2],
    ) -> Fallible<()> {
        if profile.len() < 2 {
            return Err(fail("a lathe needs two or more points"));
        }
        let sides = usize::try_from(sides)
            .ok()
            .filter(|sides| (1..=MAX_MESH_ITEMS / profile.len()).contains(sides))
            .ok_or_else(|| fail(format!("a lathe cannot have {sides} sides")))?;
        let full = (to - from - TAU).abs() < FULL_TURN;
        let ring = if full { sides } else { sides + 1 };
        let mut points = Vec::with_capacity(ring * profile.len());
        for [radius, y] in profile {
            for i in 0..ring {
                let angle = from + (to - from) * i as f64 / sides as f64;
                points.push([
                    at[0] + radius * libm::cos(angle),
                    *y,
                    at[1] + radius * libm::sin(angle),
                ]);
            }
        }
        let mut faces = Vec::with_capacity(sides * (profile.len() - 1));
        for j in 0..profile.len() - 1 {
            for i in 0..sides {
                let next = (i + 1) % ring;
                faces.push(vec![
                    j * ring + i,
                    (j + 1) * ring + i,
                    (j + 1) * ring + next,
                    j * ring + next,
                ]);
            }
        }
        self.add(points, faces)
    }

    /// Count the pieces from number `since` on as a single one.
    fn one(&mut self, since: INT, role: &ImmutableString) -> Fallible<()> {
        let since = usize::try_from(since).map_err(|_| fail("a piece has no negative number"))?;
        if let Some(piece) = self.pieces.get(since) {
            let first = piece.first;
            self.pieces.truncate(since);
            self.pieces.push(Piece {
                first,
                count: self.points.len() - first,
                role: role.clone(),
            });
        }
        Ok(())
    }

    /// One normal for each point: the mean of its faces, weighted by area.
    fn normals(&self) -> Fallible<Vec<Point>> {
        let mut sums = vec![[0.0; 3]; self.points.len()];
        let near = |a: Point, b: Point| length(minus(a, b)) < SAME_POINT;
        for (index, face) in self.faces.iter().enumerate() {
            let corner = |i: usize| self.points[face[i]];
            let fourth = || {
                (face.len() > 3).then(|| corner(3)).ok_or_else(|| {
                    fail(format!(
                        "face {index} of the mesh is a triangle with two equal points"
                    ))
                })
            };
            let (a, mut b, mut c) = (corner(0), corner(1), corner(2));
            if face.len() > 3 && near(a, b) {
                (b, c) = (corner(2), corner(3));
            }
            if near(a, c) || near(b, c) {
                c = fourth()?;
            }
            let normal = cross(minus(b, a), minus(c, a));
            for corner in face {
                for (sum, part) in sums[*corner].iter_mut().zip(normal) {
                    *sum += part;
                }
            }
        }
        Ok(sums
            .into_iter()
            .map(|sum| match length(sum) {
                0.0 => sum,
                long => divided(sum, long),
            })
            .collect())
    }

    /// The attributes of a `Mesh` prim.
    fn usd(&self, smooth: bool) -> Fallible<String> {
        let Some(first) = self.points.first() else {
            return Err(fail("the mesh is empty"));
        };
        let (mut low, mut high) = (*first, *first);
        for point in &self.points {
            for axis in 0..3 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        let mut out = String::with_capacity(self.points.len() * 32);
        write_list(&mut out, "point3f[] points", &self.points, |p| {
            tuple_text(p)
        });
        out.push('\n');
        write_list(&mut out, "int[] faceVertexCounts", &self.faces, |face| {
            face.len().to_string()
        });
        out.push('\n');
        let corners: Vec<usize> = self.faces.iter().flatten().copied().collect();
        write_list(&mut out, "int[] faceVertexIndices", &corners, |corner| {
            corner.to_string()
        });
        out.push('\n');
        write_list(&mut out, "float3[] extent", &[low, high], |p| tuple_text(p));
        out.push_str(
            "\nuniform token subdivisionScheme = \"none\"\nuniform bool doubleSided = true\n",
        );
        if smooth {
            write_list(&mut out, "normal3f[] normals", &self.normals()?, |n| {
                tuple_text(n)
            });
            out.push_str(" (\n    interpolation = \"vertex\"\n)\n");
        }
        Ok(out)
    }
}

/// `name = [a, b, c]`
fn write_list<T>(out: &mut String, name: &str, values: &[T], text: impl Fn(&T) -> String) {
    write!(out, "{name} = [").expect("a String takes every text");
    for (index, value) in values.iter().enumerate() {
        if index > 0 {
            out.push_str(", ");
        }
        out.push_str(&text(value));
    }
    out.push(']');
}

/// A mesh as scripts hold it. A copy is the same mesh, so a function can add to
/// the mesh it was given.
#[derive(Clone, Default)]
pub(crate) struct UsdMesh(Arc<Mutex<Surface>>);

impl UsdMesh {
    fn surface(&self) -> MutexGuard<'_, Surface> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn add(&mut self, points: Array, faces: Array) -> Fallible<()> {
        let points = points
            .iter()
            .map(|value| point(value, "a point of the mesh"))
            .collect::<Fallible<Vec<_>>>()?;
        let faces = faces
            .iter()
            .map(|face| {
                array(face, "a face")?
                    .iter()
                    .map(|corner| {
                        corner
                            .as_int()
                            .ok()
                            .and_then(|corner| usize::try_from(corner).ok())
                            .ok_or_else(|| fail("a face is a list of point numbers from 0"))
                    })
                    .collect::<Fallible<Vec<_>>>()
            })
            .collect::<Fallible<Vec<_>>>()?;
        self.surface().add(points, faces)
    }

    fn beam(&mut self, a: &Dynamic, b: &Dynamic, width: &Dynamic, depth: &Dynamic) -> Fallible<()> {
        let (width, depth) = (finite(width)?, finite(depth)?);
        self.surface().beam(
            point(a, "the start of a beam")?,
            point(b, "the end of a beam")?,
            width,
            if depth == 0.0 { width } else { depth },
        )
    }

    /// An upright box around `center`; `size` is its x, y and z.
    fn cuboid(&mut self, center: &Dynamic, size: &Dynamic) -> Fallible<()> {
        let [x, y, z] = point(center, "the centre of a box")?;
        let size = point(size, "the size of a box")?;
        // As in a beam, a depth of zero is the width.
        let depth = if size[0] == 0.0 { size[2] } else { size[0] };
        self.surface().beam(
            [x, y - size[1] / 2.0, z],
            [x, y + size[1] / 2.0, z],
            size[2],
            depth,
        )
    }

    fn lathe(
        &mut self,
        profile: &[Dynamic],
        sides: INT,
        arc: Option<(&Dynamic, &Dynamic)>,
        at: Option<&Dynamic>,
    ) -> Fallible<()> {
        let pair = |value: &Dynamic, what: &str| {
            to_vec2(value)
                .map(|vector| vector.to_array())
                .ok_or_else(|| fail(format!("{what} must be two finite numbers")))
        };
        let profile = profile
            .iter()
            .map(|value| pair(value, "a point [radius, y] of a lathe"))
            .collect::<Fallible<Vec<_>>>()?;
        let (from, to) = match arc {
            Some((from, to)) => (finite(from)?, finite(to)?),
            None => (0.0, TAU),
        };
        let at = match at {
            Some(at) => pair(at, "the place [x, z] of a lathe")?,
            None => [0.0, 0.0],
        };
        self.surface().lathe(&profile, sides, from, to, at)
    }
}

/// Register the numbers, tuples and meshes of USD text.
pub(crate) fn register(engine: &mut Engine) {
    engine
        .register_fn("usd_num", |value: Dynamic| finite(&value).map(rounded_text))
        .register_fn("usd_exact", |value: Dynamic| {
            // A whole number stays one: `1`, not `1.0`.
            if value.is_int() {
                Ok(value.to_string())
            } else {
                finite(&value).map(exact_text)
            }
        })
        .register_fn("usd_vec", |value: Dynamic| {
            components(&value).map(|values| tuple_text(&values))
        })
        .register_fn("usd_indent", |text: ImmutableString, levels: INT| {
            indent(&text, levels)
        })
        .register_type_with_name::<UsdMesh>("UsdMesh")
        .register_fn("usd_mesh", UsdMesh::default)
        .register_fn("add", UsdMesh::add)
        .register_fn(
            "beam",
            |mesh: &mut UsdMesh, a: Dynamic, b: Dynamic, w: Dynamic| mesh.beam(&a, &b, &w, &w),
        )
        .register_fn(
            "beam",
            |mesh: &mut UsdMesh, a: Dynamic, b: Dynamic, w: Dynamic, d: Dynamic| {
                mesh.beam(&a, &b, &w, &d)
            },
        )
        .register_fn(
            "box",
            |mesh: &mut UsdMesh, center: Dynamic, size: Dynamic| mesh.cuboid(&center, &size),
        )
        .register_fn("lathe", |mesh: &mut UsdMesh, profile: Array| {
            mesh.lathe(&profile, LATHE_SIDES, None, None)
        })
        .register_fn("lathe", |mesh: &mut UsdMesh, profile: Array, sides: INT| {
            mesh.lathe(&profile, sides, None, None)
        })
        .register_fn(
            "lathe",
            |mesh: &mut UsdMesh, profile: Array, sides: INT, at: Dynamic| {
                mesh.lathe(&profile, sides, None, Some(&at))
            },
        )
        .register_fn(
            "lathe",
            |mesh: &mut UsdMesh, profile: Array, sides: INT, from: Dynamic, to: Dynamic| {
                mesh.lathe(&profile, sides, Some((&from, &to)), None)
            },
        )
        .register_fn(
            "lathe",
            |mesh: &mut UsdMesh,
             profile: Array,
             sides: INT,
             from: Dynamic,
             to: Dynamic,
             at: Dynamic| {
                mesh.lathe(&profile, sides, Some((&from, &to)), Some(&at))
            },
        )
        .register_fn("one", |mesh: &mut UsdMesh, since: INT| {
            mesh.surface().one(since, &ImmutableString::new())
        })
        .register_fn(
            "one",
            |mesh: &mut UsdMesh, since: INT, role: ImmutableString| {
                mesh.surface().one(since, &role)
            },
        )
        .register_fn("usd", |mesh: &mut UsdMesh, smooth: bool| {
            mesh.surface().usd(smooth)
        })
        .register_get("points", |mesh: &mut UsdMesh| -> Array {
            let surface = mesh.surface();
            surface
                .points
                .iter()
                .map(|point| numbers(point.iter().copied().map(Dynamic::from_float)))
                .collect()
        })
        .register_get("faces", |mesh: &mut UsdMesh| -> Array {
            let surface = mesh.surface();
            surface
                .faces
                .iter()
                .map(|face| numbers(face.iter().map(|corner| Dynamic::from_int(*corner as INT))))
                .collect()
        })
        .register_get("pieces", |mesh: &mut UsdMesh| -> Array {
            let surface = mesh.surface();
            surface
                .pieces
                .iter()
                .map(|piece| {
                    Dynamic::from_array(vec![
                        Dynamic::from_int(piece.first as INT),
                        Dynamic::from_int(piece.count as INT),
                        piece.role.clone().into(),
                    ])
                })
                .collect()
        });
}

fn numbers(values: impl Iterator<Item = Dynamic>) -> Dynamic {
    Dynamic::from_array(values.collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine() -> Engine {
        let mut engine = lunco_hooks_rhai::new_engine();
        register(&mut engine);
        engine
    }

    fn text(script: &str) -> String {
        engine()
            .eval::<String>(script)
            .unwrap_or_else(|error| panic!("{script}: {error}"))
    }

    #[test]
    fn numbers_are_rounded_to_five_decimals_and_keep_a_point() {
        for (value, rounded, exact) in [
            (1.0, "1.0", "1.0"),
            (0.1 + 0.2, "0.3", "0.30000000000000004"),
            (1.0 / 64.0, "0.01562", "0.015625"),
            (2.6e6, "2600000.0", "2600000.0"),
            (3.4e-5, "3e-05", "3.4e-05"),
            (-0.000001, "-0.0", "-1e-06"),
            (0.00012, "0.00012", "0.00012"),
            (1e16, "1e+16", "1e+16"),
            (1.5e22, "1.5e+22", "1.5e+22"),
        ] {
            assert_eq!(rounded_text(value), rounded);
            assert_eq!(exact_text(value), exact);
        }
        assert_eq!(text("usd_num(3)"), "3.0");
        assert_eq!(text("usd_exact(3)"), "3");
        assert_eq!(text("usd_vec([1, 0.5, -2])"), "(1.0, 0.5, -2.0)");
    }

    #[test]
    fn an_indent_leaves_empty_lines_empty() {
        assert_eq!(indent("\na\n\n  b\n", 1).unwrap(), "    a\n\n      b");
        assert_eq!(indent("a", 2).unwrap(), "        a");
        assert_eq!(indent("", 1).unwrap(), "");
        assert!(indent("a", -1).is_err());
    }

    #[test]
    fn a_box_is_written_as_usd() {
        assert_eq!(
            text("let m = usd_mesh(); m.box([0, 1, 0], [2, 2, 4]); m.usd(false)"),
            "point3f[] points = [(1.0, 0.0, 2.0), (1.0, 0.0, -2.0), (-1.0, 0.0, -2.0), \
             (-1.0, 0.0, 2.0), (1.0, 2.0, 2.0), (1.0, 2.0, -2.0), (-1.0, 2.0, -2.0), \
             (-1.0, 2.0, 2.0)]\n\
             int[] faceVertexCounts = [4, 4, 4, 4, 4, 4]\n\
             int[] faceVertexIndices = [3, 2, 1, 0, 4, 5, 6, 7, 0, 1, 5, 4, 1, 2, 6, 5, \
             2, 3, 7, 6, 3, 0, 4, 7]\n\
             float3[] extent = [(-1.0, 0.0, -2.0), (1.0, 2.0, 2.0)]\n\
             uniform token subdivisionScheme = \"none\"\n\
             uniform bool doubleSided = true\n"
        );
    }

    #[test]
    fn a_copy_of_a_mesh_is_the_same_mesh_and_pieces_join() {
        let script = "
            fn two(mesh) { mesh.beam([0,0,0], [0,1,0], 0.1); mesh.beam([1,0,0], [1,1,0], 0.1); }
            let m = usd_mesh();
            m.lathe([[1, 0], [1, 1]], 4);
            two(m);
            m.one(1, \"frame\");
            m.one(9);
            m.pieces == [[0, 8, \"\"], [8, 16, \"frame\"]]
        ";
        assert!(engine().eval::<bool>(script).unwrap());
    }

    #[test]
    fn a_full_turn_is_closed_and_an_arc_is_open() {
        let engine = engine();
        for (arc, points, faces) in [("4", 8, 4), ("4, 0.0, 1.0", 10, 4), ("4, [3, 4]", 8, 4)] {
            let script = format!(
                "let m = usd_mesh(); m.lathe([[1.0, 0.0], [1.0, 2.0]], {arc}); \
                 m.points.len == {points} && m.faces.len == {faces}"
            );
            assert!(engine.eval::<bool>(&script).unwrap(), "{arc}");
        }
    }

    #[test]
    fn smooth_normals_have_length_one_and_point_out() {
        let mut surface = Surface::default();
        surface
            .lathe(&[[1.0, 0.0], [1.0, 1.0]], 16, 0.0, TAU, [0.0, 0.0])
            .unwrap();
        for (point, normal) in surface.points.iter().zip(surface.normals().unwrap()) {
            assert!((length(normal) - 1.0).abs() < 1e-12);
            assert!((point[0] * normal[0] + point[2] * normal[2]).abs() > 0.99);
        }
    }

    #[test]
    fn malformed_shapes_are_refused() {
        let engine = engine();
        for (call, reason) in [
            ("m.usd(false)", "empty"),
            ("m.beam([0,0,0], [0,0,0], 1)", "different ends"),
            ("m.beam([0,0], [0,0,0], 1)", "start of a beam"),
            ("m.add([[0,0,0]], [[0,1,2]])", "names point 1"),
            ("m.add([[0,0,0],[1,0,0]], [[0,1]])", "fewer than three"),
            ("m.add([[0,0,0]], [[-1,0,0]])", "from 0"),
            ("m.lathe([[1, 0]], 4)", "two or more points"),
            ("m.lathe([[1, 0], [1, 1]], 0)", "0 sides"),
            ("m.lathe([[1, 0], [1, 1]], 9000000)", "sides"),
            ("m.one(-1)", "negative"),
            (
                "m.add([[0,0,0],[0,0,0],[1,0,0]], [[0,2,1]]); m.usd(true)",
                "two equal points",
            ),
            ("usd_num(\"1\")", "expected a number"),
            ("usd_num(1.0 / 0.0)", "finite"),
            ("usd_vec(1)", "list of numbers"),
        ] {
            let error = engine
                .run(&format!("let m = usd_mesh(); {call};"))
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{call}: {error}");
        }
    }
}
