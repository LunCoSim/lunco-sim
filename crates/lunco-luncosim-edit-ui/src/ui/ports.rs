//! The Ports panel, a tree of every port in the scene, and Port Details, where the
//! user sets one.
//!
//! The registry is the only source of port identity and value semantics. This
//! module projects it into a small model that is rebuilt when a port surface
//! changes; entities come from the registered backends, never from a scan of the
//! World. Values are read for the ports in open branches and for the chosen one.

use std::collections::{BTreeMap, HashMap, HashSet};

use bevy::prelude::*;
use lunco_core::AppSceneExt;
use lunco_port_core::ports::{
    PortDirection, PortHandle, PortInfo, PortMetadata, PortRegistry, PortTopologyRevision,
};
use lunco_ui::property_panel::{Rows, publish_property_panel};
use lunco_ui::{
    RuntimeUiFolds, RuntimeUiForms, ToggleRuntimeUiRow, TreeAct, TreePanels, TreeRow, TreeText,
};
use lunco_workbench_core::{PanelCtx, PanelId, WorkbenchSnapshot, commands::FocusPanel};

/// Id of the tree panel.
const PORTS: &str = "port_inspector";
/// Id of the property panel about the chosen port.
const DETAILS: &str = "port_details";
/// Values are sampled this often, in seconds.
const SAMPLE_PERIOD: f32 = 0.1;
/// A search lists at most so many ports.
const MOST_FOUND: usize = 500;

/// A port of an entity.
struct PortRow {
    /// The backend the port belongs to.
    owner: PortHandle,
    info: PortInfo,
    /// Whether a wire starts or ends at the port.
    wired: bool,
    /// The value the user holds the port at.
    held: Option<f64>,
    display_name: String,
}

impl PortRow {
    fn shown_value(&self) -> Option<f64> {
        self.held.or(self.info.value)
    }

    /// The unit, unless the port has none or is a plain number.
    fn unit(&self) -> &str {
        let unit = self.info.metadata.unit.as_ref();
        unit.map(|unit| unit.id())
            .filter(|unit| *unit != "1")
            .unwrap_or_default()
    }

    fn value_text(&self) -> String {
        let value = format_value(self.shown_value());
        match self.unit() {
            "" => value,
            unit => format!("{value} {unit}"),
        }
    }
}

/// An entity with ports.
struct PortEntity {
    entity: Entity,
    /// The authored prim path, else a name.
    label: String,
    /// Stable API identity when the entity has one.
    api_id: Option<u64>,
    /// Tells the paths of one composed stage from those of another.
    scope: String,
    /// Whether the entity comes from a mounted scene.
    scene_source: bool,
    ports: Vec<PortRow>,
}

/// Every port, by entity.
#[derive(Resource, Default)]
struct PortView {
    /// Sorted by label.
    entities: Vec<PortEntity>,
    /// What each backend said names the port surface of its entities.
    surface_keys: HashMap<Entity, u64>,
    /// The generation of port surfaces that `entities` shows.
    revision: Option<u64>,
}

/// Names a port: an entity may have an input and an output of one name.
#[derive(Clone, PartialEq, Debug)]
struct PortId {
    entity: Entity,
    direction: PortDirection,
    name: String,
}

impl PortId {
    fn new(entity: Entity, info: &PortInfo) -> Self {
        Self {
            entity,
            direction: info.direction,
            name: info.name.clone(),
        }
    }

    fn is(&self, info: &PortInfo) -> bool {
        self.direction == info.direction && self.name == info.name
    }

    /// The key of the port's row.
    fn key(&self) -> String {
        let direction = match self.direction {
            PortDirection::In => "in",
            PortDirection::Out => "out",
            PortDirection::InOut => "both",
        };
        format!("port:{}:{direction}:{}", self.entity.to_bits(), self.name)
    }

    fn of_key(key: &str) -> Option<Self> {
        let mut parts = key.strip_prefix("port:")?.splitn(3, ':');
        Some(Self {
            entity: Entity::try_from_bits(parts.next()?.parse().ok()?)?,
            direction: match parts.next()? {
                "in" => PortDirection::In,
                "out" => PortDirection::Out,
                "both" => PortDirection::InOut,
                _ => return None,
            },
            name: parts.next()?.to_owned(),
        })
    }
}

/// The port shown in Port Details.
#[derive(Resource, Default)]
struct ChosenPort(Option<PortId>);

/// The entities by path, as far as they have ports that are listed.
#[derive(Resource, Default)]
struct PortTree {
    /// What the tree was built for: the generation of the view, the search and
    /// whether all sources are listed.
    built_for: Option<(Option<u64>, String, bool)>,
    /// One root for each scope.
    roots: BTreeMap<String, Branch>,
    /// The listed ports of each entity of the view.
    listed: Vec<Vec<usize>>,
    /// How many ports match, listed or not.
    found: usize,
}

impl lunco_core::SceneResource for PortView {}
impl lunco_core::SceneResource for ChosenPort {}
impl lunco_core::SceneResource for PortTree {}

#[derive(Default)]
struct Branch {
    key: String,
    label: String,
    path: String,
    ports: usize,
    /// Entities of the view with exactly this path.
    owners: Vec<usize>,
    children: BTreeMap<String, Branch>,
}

impl Branch {
    fn add(&mut self, scope: &str, path: &str, owner: usize, ports: usize) {
        let mut branch = self;
        let mut prefix = String::new();
        for segment in path.split('/').filter(|segment| !segment.is_empty()) {
            prefix.push('/');
            prefix.push_str(segment);
            branch = branch
                .children
                .entry(segment.to_owned())
                .or_insert_with(|| Branch {
                    key: format!("{scope}{prefix}"),
                    label: display_name(segment),
                    path: prefix.clone(),
                    ..default()
                });
            branch.ports += ports;
        }
        branch.owners.push(owner);
    }
}

fn display_name(segment: &str) -> String {
    lunco_core::entity_display_name(Some(&Name::new(segment.to_owned())), None, None)
}

impl PortTree {
    fn build(view: &PortView, search: &str, all_sources: bool) -> Self {
        let mut tree = Self {
            built_for: Some((view.revision, search.to_owned(), all_sources)),
            ..default()
        };
        for (index, entity) in view.entities.iter().enumerate() {
            let mut listed = Vec::new();
            if all_sources || entity.scene_source {
                let about = about_entity(entity).to_lowercase();
                let ports = entity.ports.iter().enumerate();
                let matching = ports.filter(|(_, row)| {
                    about.contains(search) || about_port(row).to_lowercase().contains(search)
                });
                listed.extend(matching.map(|(port, _)| port));
            }
            tree.found += listed.len();
            if !search.is_empty() {
                let room = MOST_FOUND.saturating_sub(tree.found - listed.len());
                listed.truncate(room);
            }
            if !listed.is_empty() {
                let root = tree.roots.entry(entity.scope.clone()).or_default();
                root.add(&entity.scope, &entity.label, index, listed.len());
            }
            tree.listed.push(listed);
        }
        tree
    }

    /// The rows in open branches, each with its port.
    fn rows(&self, is_open: impl Fn(&str, bool) -> bool) -> Vec<(TreeRow, Option<(usize, usize)>)> {
        let mut rows = Vec::new();
        for root in self.roots.values() {
            for branch in root.children.values() {
                self.push(&mut rows, branch, 0, &is_open);
            }
        }
        rows
    }

    fn push(
        &self,
        rows: &mut Vec<(TreeRow, Option<(usize, usize)>)>,
        branch: &Branch,
        depth: usize,
        is_open: &impl Fn(&str, bool) -> bool,
    ) {
        // The outermost branch is open at first.
        let first = depth == 0;
        let row = TreeRow {
            branch: Some(first),
            note: branch.ports.to_string(),
            hint: branch.path.clone(),
            ..TreeRow::branch(branch.key.as_str(), depth, branch.label.as_str())
        };
        rows.push((row, None));
        if !is_open(&branch.key, first) {
            return;
        }
        for &owner in &branch.owners {
            for &port in &self.listed[owner] {
                rows.push((TreeRow::leaf("", depth + 1, ""), Some((owner, port))));
            }
        }
        for child in branch.children.values() {
            self.push(rows, child, depth + 1, is_open);
        }
    }
}

/// What a search for an entity looks in.
fn about_entity(entity: &PortEntity) -> String {
    let label = &entity.label;
    format!("{label} {}", lunco_core::humanize_identifier(label))
}

/// What a search for a port looks in.
fn about_port(row: &PortRow) -> String {
    let metadata = &row.info.metadata;
    let unit = metadata.unit.as_ref().map_or("", |unit| unit.id());
    [
        &row.info.name,
        row.display_name.as_str(),
        &metadata.source,
        &metadata.authority,
        unit,
    ]
    .join(" ")
}

/// The wires and holds of the World, by entity and port.
struct Decorations {
    wired: HashMap<Entity, HashSet<String>>,
    held: HashMap<Entity, HashMap<String, f64>>,
}

impl Decorations {
    fn read(world: &mut World) -> Self {
        let mut wired: HashMap<Entity, HashSet<String>> = HashMap::new();
        let mut connections = world.query::<&lunco_cosim_core::SimConnection>();
        for connection in connections.iter(world) {
            for (entity, name) in [
                (connection.start_element, &connection.start_connector),
                (connection.end_element, &connection.end_connector),
            ] {
                wired.entry(entity).or_default().insert(name.clone());
            }
        }
        let holds = world.get_resource::<lunco_cosim_core::PortHolds>();
        let mut held: HashMap<Entity, HashMap<String, f64>> = HashMap::new();
        for ((entity, name), value) in holds.map(|holds| holds.snapshot()).unwrap_or_default() {
            held.entry(entity).or_default().insert(name, value);
        }
        Self { wired, held }
    }

    fn apply(&self, entity: Entity, row: &mut PortRow) {
        let name = &row.info.name;
        let wired = self.wired.get(&entity);
        row.wired = wired.is_some_and(|ports| ports.contains(name));
        let held = self.held.get(&entity);
        row.held = held.and_then(|ports| ports.get(name).copied());
    }
}

/// The declared ports of an entity, without samples: reading a value makes the
/// simulation publish that entity's ports, so only shown entities are read, by
/// [`refresh_values`].
fn read_ports(registry: &PortRegistry, world: &World, entity: Entity) -> Vec<PortRow> {
    let mut ports: Vec<_> = registry
        .entity_port_contracts(world, entity)
        .into_iter()
        .map(|(owner, port)| PortRow {
            display_name: lunco_core::humanize_identifier(&port.name),
            owner,
            wired: false,
            held: None,
            info: PortInfo {
                name: port.name,
                direction: port.direction,
                value: None,
                metadata: port.metadata,
            },
        })
        .collect();
    ports.sort_by(|a, b| a.info.name.cmp(&b.info.name));
    // The registry takes the first backend that has a port.
    ports.dedup_by(|b, a| a.info.name == b.info.name && a.info.direction == b.info.direction);
    // Ports that can be set come before those that only report.
    ports.sort_by_key(|row| !row.info.metadata.writable);
    ports
}

/// Find the ports again after an owner said that a port surface changed.
fn refresh_surfaces(world: &mut World, view: &mut PortView) {
    let revision = Some(world.resource::<PortTopologyRevision>().0);
    let Some(registry) = world.get_resource::<PortRegistry>().cloned() else {
        *view = PortView::default();
        return;
    };
    if view.revision == revision {
        return;
    }
    let old_keys = std::mem::take(&mut view.surface_keys);
    let mut old: HashMap<Entity, PortEntity> = std::mem::take(&mut view.entities)
        .into_iter()
        .map(|entity| (entity.entity, entity))
        .collect();
    for (entity, key) in registry.port_entities_with_topology_keys(world) {
        view.surface_keys.insert(entity, key);
        let prim = world.get::<lunco_usd_bevy_scene::UsdPrimPath>(entity);
        let api_id = world
            .get::<lunco_core::GlobalEntityId>(entity)
            .map(|id| id.get());
        let label = prim
            .map(|prim| prim.path.clone())
            .or_else(|| world.get::<Name>(entity).map(|name| name.to_string()))
            .or_else(|| api_id.map(|id| format!("Entity {id}")))
            .unwrap_or_else(|| format!("{entity:?}"));
        let scope = match prim {
            Some(prim) => format!("{:?}", prim.stage_handle.id()),
            None if label.starts_with('/') => "named".to_owned(),
            None => format!("{entity}"),
        };
        let scene_source = prim.is_some_and(|prim| {
            lunco_usd_bevy_scene::is_mounted_scene_stage(world, prim.stage_handle.id())
        }) && !lunco_usd_bevy_scene::is_preview_only_entity(world, entity);
        let kept = old
            .remove(&entity)
            .filter(|_| old_keys.get(&entity) == Some(&key));
        let ports = match kept {
            Some(kept) => kept.ports,
            None => read_ports(&registry, world, entity),
        };
        if !ports.is_empty() {
            view.entities.push(PortEntity {
                entity,
                label,
                api_id,
                scope,
                scene_source,
                ports,
            });
        }
    }
    view.entities.sort_by(|a, b| a.label.cmp(&b.label));
    view.revision = revision;
}

/// Read the values of the ports of `wanted`.
fn refresh_values(
    world: &World,
    view: &mut PortView,
    decorations: &Decorations,
    wanted: &HashSet<Entity>,
) {
    let Some(registry) = world.get_resource::<PortRegistry>() else {
        return;
    };
    for of in &mut view.entities {
        if !wanted.contains(&of.entity) {
            continue;
        }
        for row in &mut of.ports {
            let (name, direction) = (&row.info.name, row.info.direction);
            row.info.value =
                registry.read_port_for_handle(world, row.owner, of.entity, name, direction);
            decorations.apply(of.entity, row);
        }
    }
}

/// Whether one of the panels is on screen and another sample is due.
fn sample_due(workbench: Option<Res<WorkbenchSnapshot>>) -> bool {
    workbench.is_some_and(|workbench| {
        workbench.is_panel_visible(PanelId(PORTS)) || workbench.is_panel_visible(PanelId(DETAILS))
    })
}

fn publish_ports(world: &mut World) {
    let (listed, detailed) = {
        let workbench = world.resource::<WorkbenchSnapshot>();
        (
            workbench.is_panel_visible(PanelId(PORTS)),
            workbench.is_panel_visible(PanelId(DETAILS)),
        )
    };
    let decorations = Decorations::read(world);
    world.resource_scope(|world, mut view: Mut<PortView>| {
        refresh_surfaces(world, &mut view);
        let mut wanted = HashSet::new();
        let chosen = world.resource::<ChosenPort>().0.clone();
        if let Some(port) = &chosen
            && detailed
        {
            wanted.insert(port.entity);
        }
        let rows = if listed {
            open_rows(world, &view)
        } else {
            Vec::new()
        };
        wanted.extend(
            rows.iter()
                .filter_map(|(_, port)| Some(view.entities[port.as_ref()?.0].entity)),
        );
        refresh_values(world, &mut view, &decorations, &wanted);
        if listed {
            let rows = rows
                .into_iter()
                .map(|(row, port)| match port {
                    None => row,
                    Some((owner, port)) => {
                        let owner = &view.entities[owner];
                        port_row(row.depth, owner, &owner.ports[port])
                    }
                })
                .collect();
            show_rows(world, rows, chosen.as_ref());
        }
        if detailed {
            publish_details(world, &view, chosen);
        }
    });
}

/// The tree as far as it is open, with the search and the sources the user chose.
fn open_rows(world: &mut World, view: &PortView) -> Vec<(TreeRow, Option<(usize, usize)>)> {
    let (search, all_sources) = {
        let mut forms = world.resource_mut::<RuntimeUiForms>();
        let forms = forms.bypass_change_detection();
        if forms.application_value(PORTS, "all_sources").is_none() {
            forms.publish_application(PORTS, [("all_sources", "false".to_owned())]);
        }
        let search = forms.application_value(PORTS, "search");
        (
            search.unwrap_or_default().trim().to_lowercase(),
            forms.application_value(PORTS, "all_sources") == Some("true"),
        )
    };
    let wanted = Some((view.revision, search.clone(), all_sources));
    if world.resource::<PortTree>().built_for != wanted {
        *world.resource_mut::<PortTree>() = PortTree::build(view, &search, all_sources);
    }
    let folds = world.resource::<RuntimeUiFolds>();
    let is_open = |key: &str, first| !search.is_empty() || folds.is_open(PORTS, key, first);
    world.resource::<PortTree>().rows(is_open)
}

fn port_row(depth: usize, owner: &PortEntity, row: &PortRow) -> TreeRow {
    TreeRow {
        note: row.value_text(),
        hint: format!(
            "{}\n{} · {}",
            owner.label,
            row.info.name,
            direction_label(&row.info)
        ),
        class: if row.held.is_some() { "held" } else { "" },
        search: format!("{} {}", about_entity(owner), about_port(row)),
        ..TreeRow::leaf(
            PortId::new(owner.entity, &row.info).key(),
            depth,
            row.display_name.as_str(),
        )
    }
}

fn show_rows(world: &mut World, rows: Vec<TreeRow>, chosen: Option<&PortId>) {
    let tree = world.resource::<PortTree>();
    let listed: usize = tree.listed.iter().map(Vec::len).sum();
    let (empty_title, empty_note) = match &tree.built_for {
        Some((_, search, _)) if !search.is_empty() => {
            ("No matching ports", "No port matches the search.")
        }
        Some((_, _, true)) => (
            "No ports",
            "Open a Twin whose components declare inputs or outputs.",
        ),
        _ => (
            "No ports in the scene",
            "All components also lists those of previews and of the application.",
        ),
    };
    let text = TreeText {
        note: if listed < tree.found {
            format!(
                "The first {listed} of {} ports; type more of the name",
                tree.found
            )
        } else {
            format!("{listed} ports")
        },
        empty_title: empty_title.to_owned(),
        empty_note: empty_note.to_owned(),
        ..default()
    };
    let selected = chosen.map(PortId::key);
    let mut trees = world.resource_mut::<TreePanels>();
    trees.show(PORTS, rows, text);
    trees.select(PORTS, selected.into_iter().collect());
}

fn act_on_port(world: &mut World, key: &str, act: TreeAct) {
    let Some(port) = PortId::of_key(key) else {
        if matches!(act, TreeAct::Press | TreeAct::Open) {
            world.trigger(ToggleRuntimeUiRow {
                list: PORTS.to_owned(),
                row: key.to_owned(),
            });
        }
        return;
    };
    world.resource_mut::<ChosenPort>().0 = Some(port);
    if act == TreeAct::Open {
        world.trigger(FocusPanel {
            id: DETAILS.to_owned(),
        });
    }
}

fn publish_details(world: &mut World, view: &PortView, chosen: Option<PortId>) {
    let found = chosen.as_ref().and_then(|port| {
        let owner = view.entities.iter().find(|of| of.entity == port.entity)?;
        let row = owner.ports.iter().find(|row| port.is(&row.info))?;
        Some((owner, row))
    });
    let subject = match &chosen {
        Some(port) => port.key().replace('/', " "),
        None => "nothing".to_owned(),
    };
    publish_property_panel(world, DETAILS, subject, |rows, ctx| match found {
        Some((owner, row)) => describe_port(rows, ctx, owner, row),
        None if chosen.is_some() => rows.note("The port is not in the scene any more."),
        None => rows.note("Choose a port in Ports to see and set it."),
    });
}

fn describe_port(rows: &mut Rows, ctx: &PanelCtx, owner: &PortEntity, row: &PortRow) {
    let info = &row.info;
    let metadata = &info.metadata;
    rows.hint(&info.name)
        .value("port", "Port", &row.display_name);
    let owner_name = owner.label.rsplit('/').next().unwrap_or(&owner.label);
    rows.hint(&owner.label)
        .value("owner", "Of", display_name(owner_name));
    let exact = row.shown_value().map(|value| value.to_string());
    rows.hint(exact.as_deref().unwrap_or("The port gives no value."))
        .value("value", "Value", row.value_text());
    rows.value("direction", "Direction", direction_label(info));
    if row.wired {
        rows.value("wired", "Connection", "Connected");
    }
    if let Some(range) = range_label(metadata) {
        rows.value("range", "Range", range);
    }
    if metadata.writable {
        control_rows(rows, ctx, owner.entity, row);
    }
    if rows.section("details", "Details", false) {
        rows.value("source", "Source", &metadata.source);
        rows.value("authority", "Authority", &metadata.authority);
        rows.value("type", "Type", metadata.value_type.as_str());
        if let Some(frame) = &metadata.frame {
            rows.value("frame", "Reference frame", frame.as_str());
        }
        rows.value(
            "address",
            "Address",
            format!("{} · {}", owner.label, info.name),
        );
        if let Some(id) = owner.api_id {
            rows.value("entity", "Entity", id.to_string());
        }
    }
}

fn control_rows(rows: &mut Rows, ctx: &PanelCtx, target: Entity, row: &PortRow) {
    rows.section("control", "Set the value", true);
    let Some(session) = ctx.resource::<lunco_core_session::LocalSession>() else {
        rows.problem("No local user session is there to set inputs.");
        return;
    };
    let origin = lunco_core::CommandOrigin::LocalUser {
        session_id: session.0,
    };
    let value = row.shown_value().map(|value| value.to_string());
    let (checked, name) = (row.info.metadata.clone(), row.info.name.clone());
    rows.hint("The port keeps the value until it is released.")
        .checked_text(
            "set",
            if row.held.is_some() {
                "Held at"
            } else {
                "Hold at"
            },
            &value.unwrap_or_default(),
            move |typed| parse_value(&checked, typed).map(|_| ()),
            {
                let metadata = row.info.metadata.clone();
                move |ctx, typed| {
                    let Ok(value) = parse_value(&metadata, typed) else {
                        return;
                    };
                    ctx.trigger_command(
                        lunco_cosim_core::commands::SetPorts {
                            target,
                            writes: vec![(name.clone(), value)],
                            seq: 0,
                            tick: 0,
                            producer_id: None,
                        },
                        origin,
                    );
                }
            },
        );
    if row.held.is_some() {
        let name = row.info.name.clone();
        rows.hint(if row.wired {
            "Return the input to its wiring."
        } else {
            "Nothing is wired to the input: it keeps this value until something sets it."
        })
        .action("release", "Release", move |ctx| {
            ctx.trigger_command(
                lunco_cosim_core::commands::ReleasePort {
                    target,
                    name: name.clone(),
                    producer_id: None,
                    seq: 0,
                    tick: 0,
                },
                origin,
            );
        });
    }
}

fn direction_label(info: &PortInfo) -> String {
    let direction = match info.direction {
        PortDirection::In => "Input",
        PortDirection::Out => "Output",
        PortDirection::InOut => "Bidirectional",
    };
    if info.metadata.writable {
        direction.to_owned()
    } else {
        format!("{direction}, read only")
    }
}

/// Shared scalar readout for runtime port and connection inspection.
pub(super) fn format_value(value: Option<f64>) -> String {
    match value {
        Some(value) if value.is_finite() => {
            if value != 0.0 && !(0.0001..1_000_000.0).contains(&value.abs()) {
                format!("{value:.4e}")
            } else {
                format!("{value:.4}")
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_owned()
            }
        }
        Some(_) => "invalid".into(),
        None => "unavailable".into(),
    }
}

fn parse_value(metadata: &PortMetadata, typed: &str) -> Result<f64, String> {
    let value: f64 = typed
        .trim()
        .parse()
        .map_err(|_| "enter a number".to_owned())?;
    metadata.validate(value).map(|()| value)
}

fn range_label(metadata: &PortMetadata) -> Option<String> {
    let text = |value| format_value(Some(value));
    match (metadata.min, metadata.max) {
        (Some(min), Some(max)) => Some(format!("{} … {}", text(min), text(max))),
        (Some(min), None) => Some(format!("from {}", text(min))),
        (None, Some(max)) => Some(format!("up to {}", text(max))),
        (None, None) => None,
    }
}

pub(super) fn install(app: &mut App) {
    app.init_scene_resource::<PortView>()
        .init_scene_resource::<PortTree>()
        .init_scene_resource::<ChosenPort>()
        .init_resource::<PortTopologyRevision>()
        .add_systems(
            Update,
            publish_ports
                .run_if(sample_due)
                .run_if(bevy::time::common_conditions::on_real_timer(
                    std::time::Duration::from_secs_f32(SAMPLE_PERIOD),
                ))
                .before(lunco_ui::TreePanelSet),
        );
    lunco_ui::add_tree_panel(app, PORTS, &[], act_on_port);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, source: &'static str) -> PortRow {
        PortRow {
            owner: PortHandle::default(),
            info: PortInfo {
                name: name.into(),
                direction: PortDirection::In,
                value: Some(0.0),
                metadata: PortMetadata::scalar(
                    PortDirection::In,
                    None,
                    Some(-1.0),
                    Some(1.0),
                    source,
                    "operator",
                    true,
                    None,
                ),
            },
            wired: false,
            held: None,
            display_name: lunco_core::humanize_identifier(name),
        }
    }

    fn view(owners: &[(&str, &str, bool)]) -> PortView {
        let entities = owners
            .iter()
            .map(|(scope, label, scene_source)| PortEntity {
                entity: Entity::PLACEHOLDER,
                label: (*label).to_owned(),
                api_id: None,
                scope: (*scope).to_owned(),
                scene_source: *scene_source,
                ports: vec![port("arm", "motor"), port("throttle", "rover controller")],
            });
        PortView {
            entities: entities.collect(),
            revision: Some(7),
            ..default()
        }
    }

    /// The labels of branches and how many ports are listed below them.
    fn listing(tree: &PortTree, open: bool) -> (Vec<String>, usize) {
        let rows = tree.rows(|_, first| open || first);
        let ports = rows.iter().filter(|(_, port)| port.is_some()).count();
        let branches = rows.into_iter().filter(|(_, port)| port.is_none());
        (branches.map(|(row, _)| row.key).collect(), ports)
    }

    #[test]
    fn numbers_stay_compact_without_changing_the_value() {
        let bound = f32::MAX as f64;
        assert_eq!(format_value(Some(bound)), "3.4028e38");
        assert_eq!(format_value(Some(-bound)), "-3.4028e38");
        assert_eq!(format_value(Some(0.0)), "0");
        assert_eq!(format_value(Some(0.125)), "0.125");
        assert_eq!(format_value(Some(0.00001)), "1.0000e-5");
        assert_eq!(format_value(Some(f64::INFINITY)), "invalid");
        assert_eq!(format_value(None), "unavailable");
        let metadata = port("arm", "motor").info.metadata;
        assert_eq!(range_label(&metadata).as_deref(), Some("-1 … 1"));
    }

    #[test]
    fn a_tree_holds_ports_by_path_and_scope() {
        let view = view(&[
            ("a", "/Plant", true),
            ("a", "/Plant/Pump", true),
            ("a", "/Plant/Pump", true),
            ("b", "/Plant", true),
            ("c", "/Preview", false),
        ]);
        let tree = PortTree::build(&view, "", false);
        assert_eq!(tree.found, 8);
        assert_eq!(
            listing(&tree, true),
            (
                vec!["a/Plant".into(), "a/Plant/Pump".into(), "b/Plant".into()],
                8
            )
        );
        // Only the outermost branches are open at first.
        assert_eq!(listing(&tree, false).1, 4);
        assert_eq!(PortTree::build(&view, "", true).found, 10);
    }

    #[test]
    fn a_search_looks_in_metadata_and_paths() {
        let view = view(&[("a", "/Rover", true), ("a", "/Lander", true)]);
        assert_eq!(PortTree::build(&view, "controller", false).found, 2);
        assert_eq!(PortTree::build(&view, "throttle", false).found, 2);
        assert_eq!(PortTree::build(&view, "lander", false).found, 2);
        assert_eq!(PortTree::build(&view, "moon", false).found, 0);
    }

    #[test]
    fn a_search_lists_a_limited_number_of_ports() {
        let view = view(&vec![("a", "/Rover", true); 300]);
        let tree = PortTree::build(&view, "rover", false);
        assert_eq!((tree.found, listing(&tree, true).1), (600, MOST_FOUND));
    }

    #[test]
    fn typed_values_must_be_finite_and_in_range() {
        let metadata = port("arm", "motor").info.metadata;
        assert_eq!(parse_value(&metadata, " 0.5 "), Ok(0.5));
        for refused in ["2", "NaN", "", "fast"] {
            assert!(parse_value(&metadata, refused).is_err(), "{refused}");
        }
    }

    #[test]
    fn a_key_names_its_port() {
        let entity = World::new().spawn_empty().id();
        let named = PortId::new(entity, &port("a:b", "motor").info);
        assert_eq!(PortId::of_key(&named.key()), Some(named));
        assert_eq!(PortId::of_key("named/Plant"), None);
    }

    #[test]
    fn surfaces_are_read_again_only_after_a_revision() {
        let mut world = World::new();
        world.insert_resource(PortRegistry::default());
        world.init_resource::<PortTopologyRevision>();
        let ports = |name| lunco_port_core::InputPorts::new(&[name]);
        let first = world.spawn((Name::new("first"), ports("throttle"))).id();
        world.spawn(Name::new("not a port owner"));
        let mut view = PortView::default();
        refresh_surfaces(&mut world, &mut view);
        assert_eq!(view.entities.len(), 1);
        assert_eq!(view.entities[0].ports[0].info.name, "throttle");

        let registry = world.resource::<PortRegistry>().clone();
        assert!(
            registry
                .write_port(&mut world, first, "throttle", 0.75)
                .is_ok()
        );
        let decorations = Decorations::read(&mut world);
        refresh_values(&world, &mut view, &decorations, &HashSet::new());
        assert_eq!(
            view.entities[0].ports[0].info.value, None,
            "a port nobody looks at is not read"
        );
        refresh_values(&world, &mut view, &decorations, &HashSet::from([first]));
        assert_eq!(view.entities[0].ports[0].info.value, Some(0.75));

        world.spawn((Name::new("second"), ports("arm")));
        refresh_surfaces(&mut world, &mut view);
        assert_eq!(view.entities.len(), 1);
        world.resource_mut::<PortTopologyRevision>().bump();
        refresh_surfaces(&mut world, &mut view);
        assert_eq!(view.entities.len(), 2);
    }
}
