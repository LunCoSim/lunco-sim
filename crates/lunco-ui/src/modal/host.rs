//! Shows the first dialog of the queue in the `dialog` system surface.

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};

use super::{ModalBody, ModalButton, ModalQueue};
use crate::property_panel::publish_property_panel;
use crate::system_layer::SystemLayer;

/// Surface id, exposure namespace and form id.
pub(crate) const DIALOG: &str = "dialog";

pub(super) fn publish_dialog(world: &mut World, mut shown: Local<bool>) {
    let request = world
        .resource::<ModalQueue>()
        .pending
        .first()
        .map(|(id, request)| {
            let mut buttons: Vec<_> = request.buttons.iter().collect();
            buttons.sort_by_key(|button| matches!(button, ModalButton::Destructive(_)));
            let buttons = buttons
                .into_iter()
                .enumerate()
                .map(|(index, button)| {
                    // The keyboard starts on a button that loses nothing.
                    let safe = !matches!(button, ModalButton::Destructive(_));
                    let start = if index == 0 && safe { "true" } else { "false" };
                    ExposureValue::row(
                        button.label(),
                        &[
                            ("label", button.label()),
                            ("kind", button.kind()),
                            ("start", start),
                        ],
                    )
                })
                .collect();
            (
                id.0,
                request.title.clone(),
                request.body.clone(),
                ExposureValue::Array(buttons),
            )
        });
    let mut layer = world.resource_mut::<SystemLayer>();
    if layer.dialog != request.is_some() {
        layer.dialog = request.is_some();
    }
    let menu_open = layer.is_open();
    let Some((id, title, body, buttons)) = request else {
        if std::mem::take(&mut *shown) {
            // Drop the rows, and with them the edits of the closed dialog.
            publish_property_panel(world, DIALOG, "none".to_owned(), |_, _| {});
            world
                .resource_mut::<EngineExposures>()
                .writer(DIALOG)
                .visible(false);
        }
        return;
    };
    *shown = true;
    let text = match &body {
        ModalBody::Text(text) => text.clone(),
        ModalBody::Rows(_) => String::new(),
    };
    publish_property_panel(world, DIALOG, id.to_string(), |rows, ctx| {
        if let ModalBody::Rows(describe) = &body {
            describe(rows, ctx);
        }
    });
    let mut exposures = world.resource_mut::<EngineExposures>();
    let mut surface = exposures.writer(DIALOG);
    surface.property("title", title);
    surface.property("has_text", !text.is_empty());
    surface.property("text", text);
    surface.property("has_rows", matches!(body, ModalBody::Rows(_)));
    surface.property("buttons", buttons);
    // The system menu is the way out of everything, a dialog included.
    surface.visible(!menu_open);
}
