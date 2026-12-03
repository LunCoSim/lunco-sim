//! API handlers for diagram-level operations (Connect, Disconnect).

use super::util::{parse_port_ref, resolve_doc};
use bevy::prelude::*;
use lunco_core::{Command, on_command};
use lunco_doc::DocumentId;
use lunco_modelica_ast::pretty::ConnectEquation;
use lunco_modelica_document::ModelicaOp;

/// Add a `connect(a.p, b.q)` equation to a class.
#[Command(default, simulation)]
pub struct ConnectComponents {
    pub doc_id: DocumentId,
    pub class: String,
    pub from: String,
    pub to: String,
    /// Edge-flash duration in ms. `0` = no animation.
    pub animation_ms: u32,
}

#[on_command(ConnectComponents)]
pub fn on_connect_components(trigger: On<ConnectComponents>, mut commands: Commands) {
    let ev = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let Some(doc) = resolve_doc(world, ev.doc_id) else {
            return;
        };
        let Some(from) = parse_port_ref(&ev.from) else {
            bevy::log::warn!(
                "[ConnectComponents] `from` must be `component.port`, got `{}`",
                ev.from
            );
            return;
        };
        let Some(to) = parse_port_ref(&ev.to) else {
            bevy::log::warn!(
                "[ConnectComponents] `to` must be `component.port`, got `{}`",
                ev.to
            );
            return;
        };
        let eq = ConnectEquation {
            from: from.clone(),
            to: to.clone(),
            line: None,
        };
        match lunco_modelica_core::doc_ops::apply_one_op_as(
            world,
            doc,
            ModelicaOp::AddConnection {
                class: ev.class.clone(),
                eq,
            },
            lunco_twin_journal::AuthorTag::for_tool("api"),
        ) {
            Ok(_) => {
                bevy::log::info!(
                    "[ConnectComponents] doc={} {}: {} -> {}",
                    doc.raw(),
                    ev.class,
                    ev.from,
                    ev.to
                );
                let anim_ms = if ev.animation_ms == 0 {
                    lunco_modelica_core::canvas_feedback::DEFAULT_EDGE_FLASH_MS
                } else {
                    ev.animation_ms
                };
                // UI-only feedback: absent (no-op) on a headless server.
                if let Some(mut q) =
                    world.get_resource_mut::<
                        lunco_modelica_core::canvas_feedback::PendingApiConnectionQueue,
                    >()
                {
                    q.push(lunco_modelica_core::canvas_feedback::PendingApiConnection {
                        doc,
                        from_component: from.component,
                        from_port: from.port,
                        to_component: to.component,
                        to_port: to.port,
                        queued_at: web_time::Instant::now(),
                        animation_ms: anim_ms,
                    });
                }
            }
            Err(e) => bevy::log::warn!(
                "[ConnectComponents] doc={} {}: {:?}",
                doc.raw(),
                ev.class,
                e
            ),
        }
    });
}

/// Delete the `connect(from, to)` equation joining two component ports. The
/// inverse of `ConnectComponents`; a connection that isn't there is a logged
/// no-op.
#[Command(default, simulation)]
pub struct DisconnectComponents {
    /// Document to edit; unassigned (`0` over the API) = active.
    pub doc_id: DocumentId,
    /// Class within the document that owns the connection.
    pub class: String,
    /// Source port, `"<component>.<port>"`.
    pub from: String,
    /// Target port, `"<component>.<port>"`.
    pub to: String,
}

#[on_command(DisconnectComponents)]
pub fn on_disconnect_components(trigger: On<DisconnectComponents>, mut commands: Commands) {
    let ev = trigger.event().clone();
    commands.queue(move |world: &mut World| {
        let Some(doc) = resolve_doc(world, ev.doc_id) else {
            return;
        };
        let Some(from) = parse_port_ref(&ev.from) else {
            return;
        };
        let Some(to) = parse_port_ref(&ev.to) else {
            return;
        };
        match lunco_modelica_core::doc_ops::apply_one_op_as(
            world,
            doc,
            ModelicaOp::RemoveConnection {
                class: ev.class.clone(),
                from,
                to,
            },
            lunco_twin_journal::AuthorTag::for_tool("api"),
        ) {
            Ok(_) => {
                bevy::log::info!(
                    "[DisconnectComponents] doc={} {}: {} -> {}",
                    doc.raw(),
                    ev.class,
                    ev.from,
                    ev.to
                );
            }
            Err(e) => bevy::log::warn!(
                "[DisconnectComponents] doc={} {}: {:?}",
                doc.raw(),
                ev.class,
                e
            ),
        }
    });
}
