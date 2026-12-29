//! The question a clicked connect link asks. A link comes from outside, so it
//! joins nothing until the user of this computer says so.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, EguiPrimaryContextPass, egui};
use lunco_core_session::{
    NetStatus,
    commands::{DismissConnectLink, JoinServer},
};

pub(crate) fn install(app: &mut App) {
    app.add_systems(
        EguiPrimaryContextPass,
        ask_to_join
            .in_set(lunco_workbench_core::ApplicationOverlayRenderSet)
            .run_if(|status: Option<Res<NetStatus>>| {
                status.is_some_and(|status| status.link_request.is_some())
            }),
    );
}

/// Show [`NetStatus::link_request`] with a button for each answer. The networking
/// owner clears the request when the answer reaches it.
fn ask_to_join(mut contexts: EguiContexts, status: Res<NetStatus>, mut commands: Commands) {
    let (Some(request), Ok(ctx)) = (&status.link_request, contexts.ctx_mut()) else {
        return;
    };
    let modal = egui::Modal::new(egui::Id::unique("lunco_connect_link")).show(ctx, |ui| {
        ui.heading("Join this server?");
        ui.label("A link asks to connect this computer to:");
        ui.strong(&request.address);
        ui.label("Its scene replaces the open one.");
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button("Join").clicked() {
                commands.trigger(JoinServer {
                    address: request.address.clone(),
                    digest: request.digest.clone(),
                });
            }
            ui.button("Cancel").clicked()
        })
        .inner
    });
    if modal.inner || modal.should_close() {
        commands.trigger(DismissConnectLink {});
    }
}
