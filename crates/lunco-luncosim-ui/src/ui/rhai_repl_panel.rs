//! In-app **rhai REPL** panel — submit snippets to the running app and see their
//! stdout, on web *and* native.
//!
//! It runs rhai through the exact same path as `window.lunco_rhai(...)`, the
//! native `luncosim rhai` CLI client, and MCP: a `RunRhai` command over the
//! in-process API bridge ([`lunco_api_transport::ApiBridge`]). No sockets, no CLI — so it
//! works in the browser where the native `lunco-rhai-repl` terminal adapter is
//! unavailable.
//!
//! Gated on the bridge's availability (`transport-http` on native, always on
//! wasm) — see the `transport-http` feature in `Cargo.toml`.
#![cfg(any(target_arch = "wasm32", feature = "transport-http"))]

use std::sync::{Arc, Mutex};

use bevy_egui::egui;
use lunco_api_contracts::{ApiRequestEnvelope, ApiResponseEnvelope};
use lunco_workbench_core::{Panel, PanelCtx, PanelId, PanelSlot};

/// Shared inbox: async bridge tasks push `(code, output)` here; `render` drains
/// it into `history`. `Arc<Mutex<…>>` (not a channel) keeps the panel
/// `Send + Sync` without pulling a channel crate.
type Inbox = Arc<Mutex<Vec<(String, String)>>>;

pub(crate) struct RhaiReplPanel {
    input: String,
    /// Newest last: `(submitted code, response text)`.
    history: Vec<(String, String)>,
    /// Submitted scripts that have not answered yet, oldest first.
    running: Vec<String>,
    inbox: Inbox,
}

impl Default for RhaiReplPanel {
    fn default() -> Self {
        Self {
            input: String::new(),
            history: Vec::new(),
            running: Vec::new(),
            inbox: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl Panel for RhaiReplPanel {
    fn id(&self) -> PanelId {
        PanelId("rhai_repl")
    }
    fn title(&self) -> String {
        "Rhai Console".into()
    }
    fn menu_group(&self) -> lunco_workbench_core::PanelMenuGroup {
        lunco_workbench_core::PanelMenuGroup::Builder
    }

    fn default_slot(&self) -> PanelSlot {
        PanelSlot::Bottom
    }

    fn render(&mut self, ui: &mut egui::Ui, ctx: &mut PanelCtx) {
        // Drain any completed submissions into the visible history.
        if let Ok(mut pending) = self.inbox.lock() {
            for (code, _) in pending.iter() {
                if let Some(at) = self.running.iter().position(|running| running == code) {
                    self.running.remove(at);
                }
            }
            self.history.append(&mut pending);
        }

        ui.horizontal(|ui| {
            ui.heading("Rhai REPL");
            if ui.button("Clear").clicked() {
                self.history.clear();
            }
        });
        ui.label(
            egui::RichText::new("Runs against the live app — same RunRhai path as the API/MCP.")
                .weak(),
        );
        ui.separator();

        egui::ScrollArea::vertical()
            .max_height(200.0)
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.history.is_empty() && self.running.is_empty() {
                    ui.label(egui::RichText::new("No output yet. Try: pause()").weak());
                }
                for (code, out) in &self.history {
                    ui.label(
                        egui::RichText::new(format!("› {code}"))
                            .monospace()
                            .strong(),
                    );
                    ui.label(egui::RichText::new(out).monospace().weak());
                    ui.add_space(4.0);
                }
                for code in &self.running {
                    ui.label(
                        egui::RichText::new(format!("› {code}"))
                            .monospace()
                            .strong(),
                    );
                    ui.label(egui::RichText::new("Running…").weak().italics());
                    ui.add_space(4.0);
                }
            });

        ui.separator();

        // Ctrl/Cmd+Enter or the Run button submits; a bare Enter inserts a newline
        // (multiline editor) so multi-statement snippets are easy.
        let editor = ui.add(
            lunco_workbench_widgets::text_editor::code(&mut self.input)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("restart_scene(); pause()"),
        );
        let key_submit = editor.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
        let btn_submit = lunco_workbench_widgets::icon_text_button(
            ui,
            lunco_workbench_widgets::UiIcon::Play,
            "Run  (Ctrl/Cmd+Enter)",
            "Run the script",
        )
        .clicked();

        if (key_submit || btn_submit) && !self.input.trim().is_empty() {
            let code = std::mem::take(&mut self.input);
            match ctx.resource::<lunco_api_transport::ApiBridge>().cloned() {
                Some(bridge) => {
                    self.running.push(code.clone());
                    spawn_rhai(bridge, code, self.inbox.clone());
                }
                None => {
                    // Bridge not installed (a build without the API transport).
                    self.history
                        .push((code, "(API bridge unavailable in this build)".into()));
                }
            }
            editor.request_focus();
        }
    }
}

/// Submit `code` as a `RunRhai` command through the bridge on a detached task,
/// pushing `(code, output)` into `inbox` when the ECS produces the response.
fn spawn_rhai(bridge: lunco_api_transport::ApiBridge, code: String, inbox: Inbox) {
    let req = ApiRequestEnvelope::execute_command("RunRhai", serde_json::json!({ "code": code }));
    let fut = async move {
        let out = match bridge.execute_envelope(req).await {
            Ok(resp) => format_response(resp),
            Err(error) => error,
        };
        if let Ok(mut v) = inbox.lock() {
            v.push((code, out));
        }
    };
    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_futures::spawn_local(fut);
    #[cfg(not(target_arch = "wasm32"))]
    bevy::tasks::AsyncComputeTaskPool::get().spawn(fut).detach();
}

/// Render a canonical API response envelope as REPL output. A bare string
/// `data` is shown as-is.
fn format_response(resp: ApiResponseEnvelope) -> String {
    if let Some(err) = resp.error {
        return format!("error: {err}");
    }
    match resp.data {
        Some(serde_json::Value::String(s)) => s,
        Some(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| v.to_string()),
        None => "ok".to_string(),
    }
}
