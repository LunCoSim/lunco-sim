//! USD-authored **billboards** — a screen-facing text label a prim declares for
//! itself, with the content written in the scene rather than compiled in.
//!
//! A waypoint or any other scene prim can carry its own label without a
//! route-specific renderer. The prim says what it wants to show:
//!
//! ```usda
//! def Xform "W3" (
//!     prepend references = @lunco://markers/route_point.usda@</RoutePoint>
//! )
//! {
//!     double3 xformOp:translate = (121.0, -1950.9, 87.0)
//!     uniform token[] xformOpOrder = ["xformOp:translate"]
//!     custom bool   lunco:billboard = true
//!     custom string lunco:billboard:text = "{index}\n{lat:.5}, {lon:.5}\n{height:.1} m"
//!     custom float  lunco:billboard:offsetY = 4.0
//!     custom float  lunco:billboard:fadeEnd = 900.0
//! }
//! ```
//!
//! ## Occlusion
//!
//! The renderer paints labels over the 3D view, so by default a label shows
//! through walls. `bool lunco:billboard:occlude = true` opts a label into
//! occlusion: it is not painted while a drawn collider lies between the camera
//! and its anchor. A collider counts as drawn when its own entity, or the
//! authored prim it was cooked from, is visible; hidden walls, invisible
//! collision proxies, sensors and the camera's own body therefore never hide a
//! label. A label whose prim or an ancestor is selected is always painted, and
//! a scenario can lift or restore the rule for one label at runtime with the
//! `billboard.occlude` view property ([`BillboardViewOcclusion`]).
//!
//! ## The placeholders
//!
//! | token | value |
//! |---|---|
//! | `{name}` | the prim's leaf name (`W3`) |
//! | `{index}` | an explicit [`BillboardIndex`] when supplied, otherwise trailing digits of the leaf name (`W3` → `3`) |
//! | `{label}` | `ui:displayName` if authored, else the leaf name |
//! | `{lat}` `{lon}` | geodetic degrees, resolved live through the site anchor |
//! | `{height}` | metres, body datum |
//!
//! Each accepts an optional `:.N` precision for the numeric ones
//! (`{lat:.5}`). An unknown token is left verbatim — a typo shows up as
//! `{latt}` on screen rather than silently rendering an empty label, which is
//! the difference between a bug you see and one you don't.
//!
//! Coordinates are resolved from the entity's **big_space** position, never
//! `Transform.translation`: a grid-direct prim's transform is grid-absolute only
//! while it stays in cell 0, so a moving rover's label would otherwise freeze
//! its coordinates at the cell boundary and quietly under-report by kilometres.

use bevy::prelude::*;
use lunco_core::ReflectReadOnly;

/// A prim that asked to carry a screen-facing text label.
///
/// Data only — the renderer lives with the other viewport overlays, because
/// drawing needs the camera and an egui painter, and this crate must stay
/// usable headless.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, ReadOnly)]
pub struct UsdBillboard {
    /// Template with `{...}` placeholders; see the module docs.
    pub template: String,
    /// Metres along active-scene up from the prim's render origin. Independent
    /// of object attitude; the viewport maps the scene axis into render space.
    pub offset_y: f32,
    /// Distance (m) past which the label is not drawn. Labels are cheap but not
    /// free, and a hundred of them at 5 km is unreadable clutter, not context.
    pub fade_end: f32,
    /// `lunco:billboard:occlude`: drawn scene geometry between the camera and
    /// the anchor hides the label. Off unless authored, so existing scenes keep
    /// their labels.
    pub occlude: bool,
}

/// Runtime occlusion rule supplied by a live presentation producer, for
/// example a scenario that keeps the label of its selected object readable.
/// It replaces the authored `lunco:billboard:occlude` until cleared, and
/// retires with the scenario that published it.
#[derive(Component, Reflect, Clone, Debug, PartialEq, Eq)]
#[reflect(Component, ReadOnly)]
pub struct BillboardViewOcclusion {
    /// Whether scene geometry hides the label while this value holds.
    pub occlude: bool,
    /// Scenario that owns this value, when it was published by a scenario.
    #[reflect(ignore)]
    pub script: Option<lunco_core::GlobalEntityId>,
}

/// Whether scene geometry may hide this label now: the runtime value when a
/// producer supplied one, otherwise the authored attribute.
pub fn billboard_occludes(
    authored: &UsdBillboard,
    live: Option<&BillboardViewOcclusion>,
) -> bool {
    live.map_or(authored.occlude, |live| live.occlude)
}

/// Runtime template supplied by a live presentation producer.
#[derive(Component, Reflect, Clone, Debug, PartialEq, Eq)]
#[reflect(Component, ReadOnly)]
pub struct BillboardViewText {
    /// Template resolved with the same live facts as the authored template.
    pub template: String,
    /// Scenario that owns this value, when it was published by a scenario.
    #[reflect(ignore)]
    pub script: Option<lunco_core::GlobalEntityId>,
}

/// Select the template shared by runtime inspection and the viewport.
pub fn billboard_view_template<'a>(
    authored: &'a UsdBillboard,
    live: Option<&'a BillboardViewText>,
) -> &'a str {
    live.map_or(authored.template.as_str(), |live| live.template.as_str())
}

/// Optional authoritative index for a generic billboard.
///
/// Runtime-created markers do not have an authored prim name whose trailing
/// digits can carry their route index. Keeping that fact as a generic billboard
/// input avoids overwriting [`Name`] or teaching the renderer about a route.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct BillboardIndex(pub usize);

impl Default for UsdBillboard {
    fn default() -> Self {
        Self {
            template: "{label}".into(),
            offset_y: 3.0,
            fade_end: 1200.0,
            occlude: false,
        }
    }
}

/// Geodetic values a billboard can interpolate.
///
/// This is deliberately a scene-owned value type rather than a dependency on
/// the celestial projection. A renderer or another scene fact provider can
/// supply these values without importing the astronomy implementation.
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct BillboardGeo {
    /// Latitude in degrees.
    pub lat_deg: f64,
    /// Longitude in degrees.
    pub lon_deg: f64,
    /// Height above the body datum in metres.
    pub height_m: f64,
}

/// Values a billboard can interpolate. Assembled per frame by the renderer.
#[derive(Default, Clone, Copy)]
pub struct BillboardFacts<'a> {
    pub name: &'a str,
    pub label: Option<&'a str>,
    pub index: Option<usize>,
    /// `None` when the scene is not site-anchored — geo tokens then render as
    /// `—` rather than a fabricated zero.
    pub geo: Option<BillboardGeo>,
}

/// Expand `{...}` placeholders in `template`.
///
/// Unknown tokens survive verbatim so an authoring typo is visible on screen.
pub fn render_billboard(template: &str, facts: &BillboardFacts<'_>) -> String {
    let mut out = String::with_capacity(template.len() + 32);
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            // Unterminated brace: emit the remainder as-is.
            out.push_str(&rest[open..]);
            return out;
        };
        let token = &after[..close];
        match expand_token(token, facts) {
            Some(v) => out.push_str(&v),
            None => {
                out.push('{');
                out.push_str(token);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    // `\n` authored in a USD string arrives as a literal backslash-n; treat it
    // as the line break the author plainly meant.
    out.replace("\\n", "\n")
}

/// One placeholder → its text, or `None` if the token is not recognised.
fn expand_token(token: &str, facts: &BillboardFacts<'_>) -> Option<String> {
    let (name, precision) = match token.split_once(":.") {
        Some((n, p)) => (n, p.parse::<usize>().ok()),
        None => (token, None),
    };
    let num = |v: f64, default_prec: usize| format!("{v:.*}", precision.unwrap_or(default_prec));

    match name {
        "name" => Some(facts.name.to_string()),
        "label" => Some(facts.label.unwrap_or(facts.name).to_string()),
        "index" => Some(
            facts
                .index
                .map_or_else(|| index_of(facts.name), |index| index.to_string()),
        ),
        "lat" => Some(facts.geo.map_or_else(|| "—".into(), |g| num(g.lat_deg, 5))),
        "lon" => Some(facts.geo.map_or_else(|| "—".into(), |g| num(g.lon_deg, 5))),
        "height" => Some(facts.geo.map_or_else(|| "—".into(), |g| num(g.height_m, 1))),
        _ => None,
    }
}

/// Trailing digits of a prim name — `W3` → `3`, `Marker_12` → `12`. Falls
/// back to the whole name when it does not end in digits, so `{index}` on a
/// prim called `Base` reads `Base` rather than empty.
fn index_of(name: &str) -> String {
    let digits: String = name
        .chars()
        .rev()
        .take_while(char::is_ascii_digit)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if digits.is_empty() {
        name.to_string()
    } else {
        digits
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> BillboardFacts<'static> {
        BillboardFacts {
            name: "W3",
            label: None,
            index: None,
            geo: Some(BillboardGeo {
                lat_deg: 26.03713,
                lon_deg: 3.65841,
                height_m: -1950.88,
            }),
        }
    }

    /// The shape the twin's route waypoints actually author: number, then
    /// coordinates, then height.
    #[test]
    fn renders_number_geolocation_and_height() {
        let s = render_billboard("{index}\\n{lat:.4}, {lon:.4}\\n{height:.1} m", &facts());
        assert_eq!(s, "3\n26.0371, 3.6584\n-1950.9 m");
    }

    /// Precision is per-token and optional; the defaults suit lunar sites (5
    /// decimal degrees ≈ 0.3 m, height to 0.1 m).
    #[test]
    fn precision_defaults_and_overrides() {
        assert_eq!(render_billboard("{lat}", &facts()), "26.03713");
        assert_eq!(render_billboard("{lat:.1}", &facts()), "26.0");
    }

    /// An un-anchored scene must not invent coordinates.
    #[test]
    fn missing_site_anchor_renders_a_dash_not_a_zero() {
        let f = BillboardFacts {
            name: "W3",
            index: None,
            label: None,
            geo: None,
        };
        assert_eq!(render_billboard("{lat} {lon} {height}", &f), "— — —");
    }

    /// The runtime value replaces the authored rule in both directions, and
    /// clearing it (no component) returns to the authored attribute.
    #[test]
    fn runtime_occlusion_overrides_the_authored_rule() {
        let occluding = UsdBillboard {
            occlude: true,
            ..UsdBillboard::default()
        };
        let open = UsdBillboard::default();
        assert!(!open.occlude, "occlusion is opt-in");
        let lift = BillboardViewOcclusion {
            occlude: false,
            script: None,
        };
        let force = BillboardViewOcclusion {
            occlude: true,
            script: None,
        };
        assert!(billboard_occludes(&occluding, None));
        assert!(!billboard_occludes(&occluding, Some(&lift)));
        assert!(!billboard_occludes(&open, None));
        assert!(billboard_occludes(&open, Some(&force)));
    }

    /// A typo stays visible instead of vanishing — the whole reason unknown
    /// tokens are not silently dropped.
    #[test]
    fn unknown_token_survives_verbatim() {
        assert_eq!(render_billboard("{latt}", &facts()), "{latt}");
        assert_eq!(render_billboard("a {unclosed", &facts()), "a {unclosed");
    }

    #[test]
    fn label_falls_back_to_the_prim_name() {
        assert_eq!(render_billboard("{label}", &facts()), "W3");
        let named = BillboardFacts {
            label: Some("Point of Interest"),
            ..facts()
        };
        assert_eq!(render_billboard("{label}", &named), "Point of Interest");
    }

    #[test]
    fn index_reads_trailing_digits_or_the_whole_name() {
        assert_eq!(index_of("W3"), "3");
        assert_eq!(index_of("Marker_12"), "12");
        assert_eq!(index_of("Base"), "Base");
    }

    #[test]
    fn explicit_index_does_not_depend_on_prim_name() {
        let facts = BillboardFacts {
            name: "Marker",
            label: None,
            index: Some(7),
            geo: None,
        };
        assert_eq!(render_billboard("{index}", &facts), "7");
    }
}
