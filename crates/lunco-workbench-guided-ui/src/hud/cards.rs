//! Guidance cards as HTML: floating over the scene or docked in the Guidance panel.
//!
//! A shown card is a run of rows in one list: its title with its buttons, then
//! its objectives, hint, signals and action buttons. The floating cards are the
//! rows of the surface [`STACK`], the docked ones the rows of the panel
//! [`GUIDANCE`]. Both use the row templates `assets/ui/guidance_*.html`, and
//! their buttons run [`ActOnGuidedHudCard`].

use super::*;
use crate::signals::SignalPart;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_ui::{RuntimeUiCapabilities, RuntimeUiChartDefinition, RuntimeUiCharts};

/// The surface of the cards that float over the scene.
const STACK: &str = "guided_hud";
/// Seconds between two publications while the cards keep changing.
const PUBLISH_PERIOD: f64 = 0.1;

impl HudOwner {
    /// The name of the card in rows and in [`ActOnGuidedHudCard`].
    pub(super) fn key(&self) -> String {
        let twin = self.twin.map_or(0, |twin| twin.raw());
        match &self.id {
            HudId::Named(name) => format!("{twin}:named:{name}"),
            HudId::Script(script) => format!("{twin}:script:{script}"),
            HudId::Command => format!("{twin}:command"),
        }
    }
}

/// Do what a button of a guidance card does.
#[Command(default, window)]
pub struct ActOnGuidedHudCard {
    /// The card, as `InspectGuidedHud` names it in `key`.
    pub card: String,
    /// `collapse` (or expand again), `dock`, `float`, `hide` or `press`.
    pub act: String,
    /// The id of the authored action button that `press` presses.
    #[serde(default)]
    #[reflect(default)]
    pub action: String,
}

#[on_command(ActOnGuidedHudCard)]
fn on_act_on_guided_hud_card(
    trigger: On<ActOnGuidedHudCard>,
    huds: Res<GuidedHuds>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let Some((owner, card)) = huds.cards.iter().find(|(owner, _)| owner.key() == cmd.card) else {
        return Err(format!("there is no guidance card `{}`", cmd.card));
    };
    let owner = owner.clone();
    match cmd.act.as_str() {
        "collapse" => commands.trigger(ToggleCardCollapsed(owner)),
        "dock" | "float" => commands.trigger(SetCardDocked {
            owner,
            docked: cmd.act == "dock",
        }),
        "hide" => commands.trigger(SetCardVisibility {
            owner,
            visible: Some(false),
        }),
        "press" => {
            let actions = card.actions.as_ref();
            let Some(action) =
                actions.and_then(|actions| actions.items.iter().find(|item| item.id == cmd.action))
            else {
                return Err(format!(
                    "the card `{}` has no action `{}`",
                    cmd.card, cmd.action
                ));
            };
            if !action.enabled {
                return Err(format!(
                    "the action `{}` is not available yet in this step",
                    cmd.action
                ));
            }
            commands.trigger(GuidedHudActionRequested {
                binding: actions.map(|actions| actions.binding).ok_or("no actions")?,
                action: cmd.action.clone(),
            });
        }
        other => {
            return Err(format!(
                "`{other}` is not `collapse`, `dock`, `float`, `hide` or `press`"
            ));
        }
    }
    Ok(Ack::new(OpId::new()))
}

/// The rows and charts of one list of cards.
#[derive(Default)]
struct CardList {
    rows: Vec<ExposureValue>,
    charts: Vec<RuntimeUiChartDefinition>,
}

/// What every row of one card carries.
struct CardRow<'a> {
    key: &'a str,
    /// CSS width of the card.
    width: &'a str,
    /// CSS sizes of its text and its small text.
    size: &'a str,
    small: &'a str,
}

impl CardList {
    fn push(&mut self, card: &CardRow, part: &str, kind: &str, fields: &[(&str, &str)]) {
        let mut all = vec![
            ("kind", kind),
            ("card", card.key),
            ("width", card.width),
            ("size", card.size),
            ("small", card.small),
        ];
        all.extend_from_slice(fields);
        self.rows
            .push(ExposureValue::row(&format!("{}|{part}", card.key), &all));
    }

    /// Add the rows of `card`. A docked card is as wide as its panel.
    fn add(&mut self, key: &str, card: &HudCard, docked: bool, typography: [f32; 2]) {
        let scale = card.layout.text_scale;
        let width = if docked {
            "100%".to_owned()
        } else {
            format!("{}px", card.layout.width)
        };
        let row = CardRow {
            key,
            width: &width,
            size: &format!("{}px", typography[0] * scale),
            small: &format!("{}px", typography[1] * scale),
        };
        let (collapse, collapse_tip) = if card.collapsed {
            ("+", "Expand instructions")
        } else {
            ("−", "Minimize instructions")
        };
        let (dock, dock_act, dock_tip) = if docked {
            ("Float", "float", "Return to floating instructions")
        } else {
            ("Dock", "dock", "Move into the Guidance panel")
        };
        self.push(
            &row,
            "head",
            "head",
            &[
                ("text", &card_label(card)),
                ("collapse", collapse),
                ("collapse_tip", collapse_tip),
                ("dock", dock),
                ("dock_act", dock_act),
                ("dock_tip", dock_tip),
            ],
        );
        if !card.collapsed {
            self.add_body(&row, card);
        }
        self.push(&row, "foot", "foot", &[]);
    }

    fn add_body(&mut self, row: &CardRow, card: &HudCard) {
        if !card.objectives.is_empty() {
            self.push(row, "objectives", "heading", &[("text", "OBJECTIVES")]);
        }
        for (index, line) in card.objectives.lines().enumerate() {
            // A line tells its state by its first sign.
            let kind = match line.chars().next() {
                Some('✓') => "line_done",
                Some('✗') => "line_failed",
                Some('▸') => "line_now",
                _ => "line",
            };
            self.push(row, &format!("line{index}"), kind, &[("text", line)]);
        }
        if !card.hint.is_empty() {
            self.push(row, "hint", "hint", &[("text", &card.hint)]);
        }
        for (index, shown) in card.signals.rows().enumerate() {
            let part = format!("signal{index}");
            let label = ("text", shown.signal.label.as_str());
            let value = ("value", shown.value.as_str());
            let note = ("note", shown.note.as_str());
            match shown.part {
                SignalPart::Missing => self.push(row, &part, "signal_missing", &[label, note]),
                SignalPart::Chart => {
                    let chart = format!("guidance-chart-{}", self.charts.len());
                    self.push(
                        row,
                        &part,
                        "chart",
                        &[label, value, note, ("chart", &chart)],
                    );
                    self.charts.push(shown.signal.chart(chart));
                }
                SignalPart::Gauge { fill, mark } => self.push(
                    row,
                    &part,
                    "gauge",
                    &[
                        label,
                        value,
                        note,
                        ("fill", &format!("{:.1}%", fill * 100.0)),
                        ("mark", &format!("{:.1}%", mark.unwrap_or(0.0) * 100.0)),
                        ("marked", if mark.is_some() { "flex" } else { "none" }),
                    ],
                ),
            }
        }
        for action in card.actions.iter().flat_map(|actions| &actions.items) {
            let kind = if action.enabled {
                "action"
            } else {
                "action_off"
            };
            self.push(
                row,
                &format!("action:{}", action.id),
                kind,
                &[("text", &action.label), ("action", &action.id)],
            );
        }
    }
}

/// What the last publication was made from.
#[derive(Default)]
struct Published {
    perspective: Option<PerspectiveId>,
    panel_docked: bool,
    at: f64,
    /// The cards changed since.
    stale: bool,
}

/// Write the floating cards to [`STACK`] and the docked ones to [`GUIDANCE`]
/// when the cards, the perspective or the Guidance panel changed.
fn publish_cards(
    huds: Res<GuidedHuds>,
    visibility: Res<GuidedHudVisibility>,
    snapshot: Option<Res<WorkbenchSnapshot>>,
    theme: Option<Res<lunco_theme::Theme>>,
    time: Res<Time<Real>>,
    mut exposures: ResMut<EngineExposures>,
    mut charts: ResMut<RuntimeUiCharts>,
    mut published: Local<Published>,
    mut first: Local<bool>,
) {
    let perspective = snapshot.as_ref().and_then(|s| s.active_perspective());
    let panel_docked = snapshot
        .as_ref()
        .is_some_and(|s| s.is_panel_docked(GUIDANCE_PANEL));
    if huds.is_changed()
        || !*first
        || published.perspective != perspective
        || published.panel_docked != panel_docked
    {
        published.stale = true;
    }
    let now = time.elapsed_secs_f64();
    if !published.stale || (*first && now - published.at < PUBLISH_PERIOD) {
        return;
    }
    *first = true;
    let typography = theme.map_or([14.0, 11.0], |theme| {
        [theme.typography.body, theme.typography.caption]
    });
    let mut floating = CardList::default();
    let mut docked = CardList::default();
    for (owner, card) in &huds.cards {
        if !card.visible(&visibility, perspective.as_ref()) {
            continue;
        }
        let in_panel = card.docked && panel_docked;
        let list = if in_panel { &mut docked } else { &mut floating };
        list.add(&owner.key(), card, in_panel, typography);
    }

    let mut stack = exposures.writer(STACK);
    stack.visible(!floating.rows.is_empty());
    stack.property("rows", ExposureValue::Array(floating.rows));
    RuntimeUiCharts::publish(charts.reborrow(), STACK, floating.charts);
    let mut panel = exposures.writer(GUIDANCE_PANEL.as_str());
    panel.visible(true);
    panel.property("empty", docked.rows.is_empty());
    panel.property("rows", ExposureValue::Array(docked.rows));
    RuntimeUiCharts::publish(charts.reborrow(), GUIDANCE_PANEL.as_str(), docked.charts);
    *published = Published {
        perspective,
        panel_docked,
        at: now,
        stale: false,
    };
}

register_commands!(on_act_on_guided_hud_card);

pub(super) fn install(app: &mut App) {
    RuntimeUiCapabilities::provide(app, "guidance");
    register_all_commands(app);
    use lunco_core::MarkClientLocalExt;
    app.mark_client_local::<ActOnGuidedHudCard>()
        .add_systems(Update, publish_cards.after(sync_signals));
}
