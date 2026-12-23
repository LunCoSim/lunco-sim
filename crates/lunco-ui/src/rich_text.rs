//! `tag:ui_rich_text="markup"`: a text with emphasis, code and links.
//!
//! The markup is HTML limited to `<b>`, `<i>`, `<code>` and `<a href="…">`, with
//! the escapes [`escape_rich_text`] writes. Each part is a span the stylesheet
//! reaches by the classes `rich-strong`, `rich-emphasis`, `rich-code` and
//! `rich-link`. Pressing a link raises [`UriClicked`] with the resolution of the
//! scheme's owner, or opens a web address in the browser.

use super::*;
use bevy::picking::events::PointerClick;
use bevy::picking::pointer::PointerButton;
use bevy::text::Underline;
use lunco_workbench_core::commands::OpenWebUrl;
use lunco_workbench_core::uri::{UriClicked, UriRegistry, UriResolution};

const TAG: &str = "ui_rich_text";

/// The markup an element's spans were made from.
#[derive(Component)]
struct RichText(String);

#[derive(Component)]
struct RichTextLink(String);

#[derive(Clone, Debug, Default, PartialEq)]
struct Part {
    text: String,
    strong: bool,
    emphasis: bool,
    code: bool,
    link: Option<String>,
}

pub(super) fn install(app: &mut App) {
    app.add_observer(open_link).add_systems(
        Update,
        build_spans
            .after(sync_runtime_ui_html_classes)
            .before(bevy_hui::HuiSystems::Style),
    );
}

/// Make plain text safe to place between markup or in an `href`.
pub fn escape_rich_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
}

/// A tag that is not supported stays in the text, so a mistake is visible.
fn parse(markup: &str) -> Vec<Part> {
    let mut parts: Vec<Part> = Vec::new();
    let mut style = Part::default();
    let mut push = |text: &str, style: &Part| {
        if text.is_empty() {
            return;
        }
        let text = unescape(text);
        match parts.last_mut() {
            Some(last)
                if (last.strong, last.emphasis, last.code, &last.link)
                    == (style.strong, style.emphasis, style.code, &style.link) =>
            {
                last.text += &text;
            }
            _ => parts.push(Part {
                text,
                ..style.clone()
            }),
        }
    };
    let mut rest = markup;
    while let Some(start) = rest.find('<') {
        let Some(length) = rest[start..].find('>') else {
            break;
        };
        push(&rest[..start], &style);
        let tag = &rest[start..=start + length];
        match tag {
            "<b>" => style.strong = true,
            "</b>" => style.strong = false,
            "<i>" => style.emphasis = true,
            "</i>" => style.emphasis = false,
            "<code>" => style.code = true,
            "</code>" => style.code = false,
            "</a>" => style.link = None,
            _ => match tag
                .strip_prefix("<a href=\"")
                .and_then(|tag| tag.strip_suffix("\">"))
            {
                Some(target) => style.link = Some(unescape(target)),
                None => push(tag, &style),
            },
        }
        rest = &rest[start + length + 1..];
    }
    push(rest, &style);
    parts
}

fn build_spans(
    mut commands: Commands,
    texts: Query<(Entity, &Tags, Option<&RichText>), (With<Text>, Changed<Tags>)>,
) {
    for (entity, tags, shown) in &texts {
        let Some(markup) = tags.tags().get(TAG) else {
            continue;
        };
        if shown.is_some_and(|shown| shown.0 == *markup) {
            continue;
        }
        commands
            .entity(entity)
            .insert(RichText(markup.clone()))
            .despawn_related::<Children>()
            .with_children(|spans| {
                for part in parse(markup) {
                    let classes: Vec<&str> = [
                        (part.strong, "rich-strong"),
                        (part.emphasis, "rich-emphasis"),
                        (part.code, "rich-code"),
                        (part.link.is_some(), "rich-link"),
                    ]
                    .into_iter()
                    .filter_map(|(on, class)| on.then_some(class))
                    .collect();
                    let mut span =
                        spans.spawn((TextSpan(part.text), ClassList::new(&classes.join(" "))));
                    if let Some(target) = part.link {
                        span.insert((
                            RichTextLink(target),
                            Underline,
                            Pickable {
                                should_block_lower: false,
                                is_hoverable: true,
                            },
                        ));
                    }
                }
            });
    }
}

fn open_link(
    mut click: On<PointerClick>,
    links: Query<&RichTextLink>,
    registry: Option<Res<UriRegistry>>,
    mut commands: Commands,
) {
    let Ok(RichTextLink(target)) = links.get(click.entity) else {
        return;
    };
    if click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    let resolution = registry.map_or(UriResolution::NotHandled, |registry| {
        registry.dispatch(target)
    });
    if resolution == UriResolution::NotHandled {
        commands.trigger(OpenWebUrl {
            url: target.clone(),
        });
    } else {
        commands.trigger(UriClicked {
            uri: target.clone(),
            resolution,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_becomes_styled_parts() {
        let parts = parse("a &lt; <b>bold <i>both</i></b> <a href=\"x:?a=1&amp;b=2\">link</a>");
        let texts: Vec<_> = parts.iter().map(|part| part.text.as_str()).collect();
        assert_eq!(texts, ["a < ", "bold ", "both", " ", "link"]);
        assert!(parts[1].strong && !parts[1].emphasis);
        assert!(parts[2].strong && parts[2].emphasis);
        assert_eq!(parts[4].link.as_deref(), Some("x:?a=1&b=2"));
    }

    #[test]
    fn escaped_text_and_unknown_tags_stay_text() {
        let plain = "if a < b && \"c\" > 0 then <b>";
        assert_eq!(parse(&escape_rich_text(plain))[0].text, plain);
        assert_eq!(parse("a <u>b").first().unwrap().text, "a <u>b");
        assert_eq!(parse("a < b").first().unwrap().text, "a < b");
        assert_eq!(parse("&amp;lt;")[0].text, "&lt;");
    }
}
