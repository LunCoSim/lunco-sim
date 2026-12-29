//! Sky clock control (doc 19 §11b) — the luncosim's celestial-time panel.
//!
//! CelestialTime is a scaled child of WorldTime. The selected rate advances all
//! celestial state and model inputs from one epoch; pausing WorldTime freezes it.
//!
//! Only drawn when the scene actually declared celestial bodies (§11e) — no sky, no
//! sky clock.
//!
//! The clock is always at hand in the **Time** menu ([`sky_clock_menu`]) and on the
//! Time page of the Settings panel ([`sky_clock_rows`]), where a date can be typed.
//! The floating pill ([`draw_celestial_time`]) is off by default and opted into via
//! [`OverlaySettings`](super::overlays::OverlaySettings).

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use lunco_celestial::CelestialBody;
use lunco_time::{CelestialTime, Clocks, SceneTimeState, SetCelestialClock, TimeDomain};
use lunco_ui::property_panel::Rows;
use lunco_ui::settings_panel::OpenSettings;
use lunco_workbench_core::{MenuCtx, MenuRows, PanelCtx};

fn sky_clock_state(clocks: Clocks, domain: Option<TimeDomain>) -> Option<f64> {
    let domain = domain?;
    (domain.parent == Some(clocks.sim)).then_some(domain.scale)
}

/// Why there is no sky clock to show, for the menu and the Settings page.
struct NoSkyClock(&'static str);

/// The epoch and rate of the sky clock. A scene without celestial bodies has none.
fn sky_clock<'a>(
    bodies: bool,
    scene: Option<&SceneTimeState>,
    clocks: Option<&Clocks>,
    celestial: Option<&CelestialTime>,
    domain: impl FnOnce(Entity) -> Option<&'a TimeDomain>,
) -> Result<(f64, f64), NoSkyClock> {
    if !bodies {
        return Err(NoSkyClock("No sky in this scene"));
    }
    if !scene.is_some_and(|scene| scene.is_ready() && scene.transition_id.is_some()) {
        return Err(NoSkyClock("Scene clock loading…"));
    }
    clocks
        .zip(celestial)
        .and_then(|(clocks, celestial)| {
            let scale = sky_clock_state(*clocks, domain(clocks.celestial).copied())?;
            Some((celestial.epoch_jd, scale))
        })
        .ok_or(NoSkyClock("Celestial clock unavailable"))
}

fn utc_label(epoch_jd: f64) -> String {
    lunco_time::tdb_jd_to_utc_string(epoch_jd)
        .unwrap_or_else(|error| format!("UTC unavailable: {error}"))
}

/// The rates offered for the sky, with their labels.
fn sky_rates() -> impl Iterator<Item = (f64, String)> {
    let rates = [
        1.0_f64,
        100.0,
        1_000.0,
        10_000.0,
        lunco_time::MAX_CELESTIAL_TIME_RATE,
    ];
    rates.into_iter().map(|rate| {
        let label = if rate >= 1000.0 {
            format!("{}k×", rate / 1000.0)
        } else {
            format!("{rate}×")
        };
        (rate, label)
    })
}

const RATE_HINT: &str = "Scale the shared celestial epoch relative to WorldTime. The default is 1×.\nModelica reads the latest sample at its ordinary fixed-step cadence; changing this rate does not add physics or Modelica steps.";

fn seek_to_now() -> Result<SetCelestialClock, lunco_notifications_core::ShowNotification> {
    lunco_time::utc_now_tdb_jd()
        .map(|now| SetCelestialClock {
            epoch_jd: Some(now),
            ..default()
        })
        .map_err(|error| lunco_notifications_core::ShowNotification {
            text: error.to_string(),
            kind: "warn".into(),
            secs: 0.0,
        })
}

/// The controls of the floating pill.
/// Returns the requested clock command or a conversion error. The caller owns
/// command dispatch and warning notification in its UI context.
fn sky_clock_ui(
    ui: &mut egui::Ui,
    utc: &Result<String, impl std::fmt::Display>,
    epoch_jd: f64,
    scale: f64,
    scene: lunco_core::SceneTransitionId,
) -> Result<Option<SetCelestialClock>, String> {
    let mut request = Ok(None);

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Sky")
                .weak()
                .text_style(lunco_theme::TypographyRole::Label.text_style()),
        );
        let label = match utc {
            Ok(utc) => utc.clone(),
            Err(error) => format!("UTC unavailable: {error}"),
        };
        ui.label(
            egui::RichText::new(label)
                .text_style(lunco_theme::TypographyRole::DenseCode.text_style()),
        )
        .on_hover_text(format!("JD {epoch_jd:.4} (TDB)"));
    });

    // ── Seek to a date ────────────────────────────────────────────────────
    //
    // A replacement scene seeds a new draft from its installed clock.
    let buf_id = egui::Id::unique("sky_clock_seek_buf");
    let mut buf = ui
        .data(|d| d.get_temp::<(lunco_core::SceneTransitionId, String)>(buf_id))
        .filter(|(owner, _)| *owner == scene)
        .map(|(_, text)| text)
        .unwrap_or_else(|| match utc {
            Ok(utc) => utc.clone(),
            // The error is displayed above; an empty edit draft lets the user
            // enter a valid epoch without supplying a fabricated clock value.
            Err(_) => String::new(),
        });

    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Go to")
                .weak()
                .text_style(lunco_theme::TypographyRole::Label.text_style()),
        );
        let parsed = lunco_time::utc_string_to_tdb_jd(&buf);
        let field = lunco_workbench_widgets::text_editor::singleline(&mut buf)
            .desired_width(172.0)
            .font(egui::TextStyle::Monospace)
            // Invalid text is marked, never silently ignored: a seek that does
            // nothing and says nothing reads as a broken clock.
            .text_color_opt(
                parsed
                    .is_err()
                    .then_some(egui::Color32::from_rgb(220, 120, 120)),
            );
        let resp = ui.add(field).on_hover_text(
            "Complete UTC datetime: YYYY-MM-DDTHH:MM:SS.sssZ. Leap seconds are checked. All celestial consumers read this same epoch.",
        );
        let entered = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let go = ui
            .add_enabled(parsed.is_ok(), egui::Button::new("Set"))
            .on_disabled_hover_text("Not a date this understands — see the field's tooltip.")
            .clicked();
        if go || entered {
            request = parsed.map(|jd| Some(SetCelestialClock {
                epoch_jd: Some(jd), ..default()
            })).map_err(|error| error.to_string());
        }
        if ui
            .button("Now")
            .on_hover_text("Seek the shared celestial clock to the current UTC date.")
            .clicked()
        {
            request = lunco_time::utc_now_tdb_jd().and_then(|now| {
                let display = lunco_time::tdb_jd_to_utc_string(now)?;
                buf = display;
                Ok(Some(SetCelestialClock {epoch_jd: Some(now), ..default()}))
            }).map_err(|error| error.to_string());
        }
    });
    ui.data_mut(|d| d.insert_temp(buf_id, (scene, buf)));

    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new("Rate")
                .weak()
                .text_style(lunco_theme::TypographyRole::Label.text_style()),
        );
        // The celestial epoch scales from WorldTime. Physics retains its fixed
        // timestep; models consume the shared celestial sample at that cadence.
        for (m, label) in sky_rates() {
            if ui
                .selectable_label((scale - m).abs() < f64::EPSILON, label)
                .on_hover_text(RATE_HINT)
                .clicked()
            {
                request = Ok(Some(SetCelestialClock {
                    scale: Some(m),
                    ..default()
                }));
            }
        }
    });

    request
}

/// The sky clock's rows in the Time menu.
pub(crate) fn sky_clock_menu(menu: &mut MenuRows, ctx: &MenuCtx) {
    let clock = sky_clock(
        ctx.has_component::<CelestialBody>(),
        ctx.resource(),
        ctx.resource(),
        ctx.resource(),
        |clock| ctx.get(clock),
    );
    let (epoch_jd, scale) = match clock {
        Ok(clock) => clock,
        Err(NoSkyClock(why)) => {
            menu.note(why);
            return;
        }
    };
    menu.note(format!("Sky: {}", utc_label(epoch_jd)));
    menu.menu("sky_rate", "Sky rate", |menu| {
        for (rate, label) in sky_rates() {
            menu.item(&format!("x{rate}"), label, move |ctx| {
                ctx.trigger(SetCelestialClock {
                    scale: Some(rate),
                    ..default()
                });
            })
            .radio((scale - rate).abs() < f64::EPSILON);
        }
    })
    .hint(RATE_HINT);
    menu.item("sky_now", "Set the sky to now", |ctx| match seek_to_now() {
        Ok(seek) => ctx.trigger(seek),
        Err(problem) => ctx.trigger(problem),
    })
    .hint("Seek the shared celestial clock to the current UTC date");
    menu.item("sky_date", "Set the sky to a date…", |ctx| {
        ctx.trigger(OpenSettings {
            page: "time".to_owned(),
        });
    });
}

/// The Time page of the Settings panel.
pub(crate) fn sky_clock_rows(rows: &mut Rows, ctx: &mut PanelCtx) {
    let clock = sky_clock(
        ctx.has_component::<CelestialBody>(),
        ctx.resource(),
        ctx.resource(),
        ctx.resource(),
        |clock| ctx.get(clock),
    );
    let (epoch_jd, scale) = match clock {
        Ok(clock) => clock,
        Err(NoSkyClock(why)) => {
            rows.note(why);
            return;
        }
    };
    rows.hint("Complete UTC datetime: YYYY-MM-DDTHH:MM:SS.sssZ. Leap seconds are checked. All celestial consumers read this same epoch.")
        .checked_text(
            "date",
            "Sky (UTC)",
            &utc_label(epoch_jd),
            |text| {
                lunco_time::utc_string_to_tdb_jd(text)
                    .map(|_| ())
                    .map_err(|error| error.to_string())
            },
            |ctx, text| {
                if let Ok(epoch) = lunco_time::utc_string_to_tdb_jd(text) {
                    ctx.trigger(SetCelestialClock {
                        epoch_jd: Some(epoch),
                        ..default()
                    });
                }
            },
        );
    rows.action("now", "Set the sky to now", |ctx| match seek_to_now() {
        Ok(seek) => ctx.trigger(seek),
        Err(problem) => ctx.trigger(problem),
    });
    rows.hint(RATE_HINT)
        .pick("rate", "Sky rate", &scale, sky_rates(), |ctx, rate| {
            ctx.trigger(SetCelestialClock {
                scale: Some(rate),
                ..default()
            });
        });
}

/// Paint the sky-clock pill (top-left, under the view switcher) and dispatch
/// [`SetCelestialClock`]. Runs in `EguiPrimaryContextPass`; early-outs when the scene has no
/// celestial bodies.
pub(crate) fn draw_celestial_time(
    mut egui_ctx: EguiContexts,
    q_bodies: Query<(), With<CelestialBody>>,
    clocks: Option<Res<Clocks>>,
    q_domains: Query<&TimeDomain>,
    celestial: Option<Res<CelestialTime>>,
    scene_time: Res<SceneTimeState>,
    mut commands: Commands,
) {
    if q_bodies.is_empty() {
        return;
    }
    let Some(scene) = scene_time.transition_id.filter(|_| scene_time.is_ready()) else {
        return;
    };
    let (Some(clocks), Some(celestial)) = (clocks, celestial) else {
        return;
    };
    let utc = lunco_time::tdb_jd_to_utc_string(celestial.epoch_jd);
    let Ok(ctx) = egui_ctx.ctx_mut() else { return };

    let state = sky_clock_state(*clocks, q_domains.get(clocks.celestial).ok().copied());
    let Some(scale) = state else {
        bevy::log::warn_once!("[ui] celestial clock is unavailable; hiding its overlay");
        return;
    };

    lunco_theme::HudTier::General
        .area(ctx, egui::Id::unique("celestial_time"))
        .anchor(egui::Align2::LEFT_TOP, egui::vec2(12.0, 40.0))
        .interactable(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style())
                .inner_margin(egui::Margin::symmetric(10, 6))
                .show(ui, |ui| {
                    match sky_clock_ui(ui, &utc, celestial.epoch_jd, scale, scene) {
                        Ok(Some(req)) => commands.trigger(req),
                        Ok(None) => {}
                        Err(text) => commands.trigger(lunco_notifications_core::ShowNotification {
                            text,
                            kind: "warn".into(),
                            secs: 0.0,
                        }),
                    }
                });
        });
}
