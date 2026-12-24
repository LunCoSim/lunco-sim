//! The documentation of the shown class, inside its model tab.
//!
//! Modelica annotations hold HTML. It is reduced to Markdown and then to blocks,
//! one row each of the surface `modelica_documentation`, a [`tab_page`](super::tab_page).

use std::hash::{DefaultHasher, Hash, Hasher};

use bevy::prelude::*;
use lunco_exposure_core::{EngineExposures, ExposureValue};
use lunco_modelica_source_roots::resources::ResourceContextHandle;
use lunco_ui::egui_images::AssetUiSettings;
use lunco_ui::{RuntimeUiImageState, RuntimeUiImages, escape_rich_text};
use lunco_workbench_core::PanelCtx;
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

use super::{icon_images, tab_page};

/// Surface id, exposure namespace and the name of the rectangle it follows.
pub(crate) const DOCUMENTATION: &str = "modelica_documentation";

/// A row shows at most this many cells; the last one holds the others.
const MAX_CELLS: usize = 6;

/// Long code is split, so a row stays within what one text may hold.
const CODE_LINES: usize = 24;

/// One row of the page. Texts are `ui_rich_text` markup.
#[derive(Clone, Debug, PartialEq)]
enum Block {
    Text {
        kind: &'static str,
        text: String,
        depth: usize,
    },
    Image {
        address: String,
        text: String,
    },
    Table {
        header: bool,
        cells: Vec<String>,
    },
}

/// The blocks made from the annotation of the shown class.
#[derive(Resource, Default)]
struct DocumentationPage {
    source: u64,
    blocks: Vec<Block>,
}

pub(crate) fn install(app: &mut App) {
    app.init_resource::<DocumentationPage>().add_systems(
        Update,
        publish_documentation.run_if(super::log_publication_due()),
    );
}

fn publish_documentation(world: &mut World) {
    let Some(tab_page::TabPage {
        doc: Some(doc),
        class: drilled,
        ..
    }) = tab_page::shown(world, DOCUMENTATION)
    else {
        return;
    };

    let class = {
        let ctx = PanelCtx::new(world);
        crate::ui::context::resolve_metadata_for_doc(&ctx, doc, drilled.as_deref())
    };
    let (name, description, (info, revisions)) = class.map_or_else(Default::default, |class| {
        (class.qualified, class.description, class.documentation)
    });
    let mut hasher = DefaultHasher::new();
    (&name, &description, &info, &revisions).hash(&mut hasher);
    let source = hasher.finish();

    let resources_changed = world.is_resource_changed::<ResourceContextHandle>();
    world.resource_scope(|world, mut page: Mut<DocumentationPage>| {
        if page.source != source {
            page.source = source;
            page.blocks = page_blocks(
                &name,
                &description,
                info.as_deref().unwrap_or_default(),
                revisions.as_deref().unwrap_or_default(),
            );
        }
        let rows = world.resource_scope(|world, mut images: Mut<RuntimeUiImages>| {
            let used = |address: &str| {
                page.blocks.iter().any(
                    |block| matches!(block, Block::Image { address: used, .. } if used == address),
                )
            };
            images.retain(|address| {
                icon_images::owns(address) || (!resources_changed && used(address))
            });
            let server = world.resource::<AssetServer>();
            let resources = world.resource::<ResourceContextHandle>();
            let max_bytes = world.resource::<AssetUiSettings>().max_resource_bytes;
            page.blocks
                .iter()
                .enumerate()
                .map(|(index, block)| {
                    row(index, block, |address| {
                        match images
                            .request(address, server, max_bytes, |uri| resources.resolve(uri))
                        {
                            RuntimeUiImageState::Loading => Err("Loading image…".to_owned()),
                            RuntimeUiImageState::Ready(size) => Ok(size.x),
                            RuntimeUiImageState::Failed(error) => {
                                Err(format!("Image {address} cannot be shown: {error}"))
                            }
                        }
                    })
                })
                .collect()
        });
        let mut exposures = world.resource_mut::<EngineExposures>();
        exposures.retain_across_scenes(DOCUMENTATION);
        let mut surface = exposures.writer(DOCUMENTATION);
        surface.property("rows", ExposureValue::Array(rows));
        surface.visible(true);
    });
}

/// `width` gives the width of an image, or the text to show while it is not ready.
fn row(
    index: usize,
    block: &Block,
    mut width: impl FnMut(&str) -> Result<u32, String>,
) -> ExposureValue {
    let mut fields: Vec<(String, ExposureValue)> =
        vec![("key".to_owned(), index.to_string().into())];
    let mut set = |name: &str, value: String| fields.push((name.to_owned(), value.into()));
    match block {
        Block::Text { kind, text, depth } => {
            set("kind", (*kind).to_owned());
            set("text", text.clone());
            set("indent", format!("{}px", depth * 20));
        }
        Block::Image { address, text } => match width(address) {
            Err(reason) => {
                set("kind", "note".to_owned());
                set("text", escape_rich_text(&reason));
                set("indent", "0px".to_owned());
            }
            Ok(width) => {
                set("kind", "image".to_owned());
                set("width", format!("{width}px"));
                set("address", address.clone());
                set("text", text.clone());
            }
        },
        Block::Table { header, cells } => {
            set(
                "kind",
                if *header { "table_head" } else { "table" }.to_owned(),
            );
            let last = MAX_CELLS - 1;
            for cell in 0..MAX_CELLS {
                let text = if cell == last && cells.len() > last {
                    cells[last..].join("  ")
                } else {
                    cells.get(cell).cloned().unwrap_or_default()
                };
                let display = if cell < cells.len() { "flex" } else { "none" };
                set(&format!("cell_{cell}"), text);
                set(&format!("display_{cell}"), display.to_owned());
            }
        }
    }
    ExposureValue::Map(fields)
}

fn page_blocks(name: &str, description: &str, info: &str, revisions: &str) -> Vec<Block> {
    let text = |kind, text: &str| Block::Text {
        kind,
        text: escape_rich_text(text),
        depth: 0,
    };
    let mut blocks = Vec::new();
    if !name.is_empty() {
        blocks.push(text("title", name));
    }
    if !description.is_empty() {
        blocks.push(text("note", description));
    }
    let documentation = html_blocks(info);
    if documentation.is_empty() {
        blocks.push(text("note", "(no documentation)"));
    }
    blocks.extend(documentation);
    let revisions = html_blocks(revisions);
    if !revisions.is_empty() {
        blocks.push(text("rule", ""));
        blocks.push(text("heading", "Revisions"));
        blocks.extend(revisions);
    }
    blocks
}

/// The blocks of an HTML fragment. A fragment that is not HTML is shown as it is.
fn html_blocks(html: &str) -> Vec<Block> {
    let converter = htmd::HtmlToMarkdown::builder()
        .add_handler(vec!["pre"], preformatted)
        .build();
    let markdown = converter.convert(html).unwrap_or_else(|_| html.to_owned());
    let mut page = Page::default();
    for event in Parser::new_ext(&markdown, Options::ENABLE_TABLES) {
        page.event(event);
    }
    page.end_text();
    page.blocks
}

/// Modelica pages write code as `<pre>` without a `<code>` inside, so the element
/// itself makes the code block.
fn preformatted(
    handlers: &dyn htmd::element_handler::Handlers,
    element: htmd::Element,
) -> Option<htmd::element_handler::HandlerResult> {
    let content = handlers.walk_children(element.node).content;
    let code = content.trim_matches('\n');
    if code.starts_with("```") {
        return Some(format!("\n\n{code}\n\n").into());
    }
    let longest = code
        .split(|letter| letter != '`')
        .map(str::len)
        .max()
        .unwrap_or_default();
    let fence = "`".repeat(longest.max(2) + 1);
    Some(format!("\n\n{fence}\n{code}\n{fence}\n\n").into())
}

/// Collects the texts of the parsed page into blocks.
#[derive(Default)]
struct Page {
    blocks: Vec<Block>,
    /// Markup of the block that is being read.
    text: String,
    heading: Option<&'static str>,
    /// Open lists, each with the number of its next item.
    lists: Vec<Option<u64>>,
    /// The mark of an item whose first text has not come yet.
    mark: Option<String>,
    quotes: usize,
    code: Option<String>,
    row: Option<Vec<String>>,
    links: Vec<bool>,
    /// Address and alternative text of the image that is being read.
    image: Option<(String, String)>,
}

impl Page {
    fn event(&mut self, event: Event) {
        if let Some((_, alternative)) = &mut self.image {
            match event {
                Event::Text(text) | Event::Code(text) => *alternative += &text,
                Event::End(TagEnd::Image) => self.end_image(),
                _ => {}
            }
            return;
        }
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => match &mut self.code {
                Some(code) => *code += &text,
                None => self.text += &escape_rich_text(&text),
            },
            Event::Code(text) => {
                self.text += &format!("<code>{}</code>", escape_rich_text(&text));
            }
            Event::Html(text) | Event::InlineHtml(text) => self.text += &escape_rich_text(&text),
            Event::SoftBreak => self.text.push(' '),
            Event::HardBreak => self.text.push('\n'),
            Event::Rule => self.push("rule", String::new()),
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Strong => self.text += "<b>",
            Tag::Emphasis => self.text += "<i>",
            Tag::Link { dest_url, .. } => {
                // The images of a linked picture end the text, so the link does too.
                self.links.push(true);
                self.text += &format!("<a href=\"{}\">", escape_rich_text(&dest_url));
            }
            Tag::Image { dest_url, .. } => {
                self.image = Some((dest_url.to_string(), String::new()));
            }
            Tag::Heading { level, .. } => {
                self.end_text();
                self.heading = Some(match level {
                    HeadingLevel::H1 | HeadingLevel::H2 => "heading",
                    _ => "subheading",
                });
            }
            Tag::List(first) => {
                self.end_text();
                self.lists.push(first);
            }
            Tag::Item => {
                self.end_text();
                self.mark = Some(match self.lists.last_mut() {
                    Some(Some(number)) => {
                        *number += 1;
                        format!("{}. ", *number - 1)
                    }
                    _ => "• ".to_owned(),
                });
            }
            Tag::BlockQuote(_) => {
                self.end_text();
                self.quotes += 1;
            }
            Tag::CodeBlock(CodeBlockKind::Fenced(_) | CodeBlockKind::Indented) => {
                self.end_text();
                self.code = Some(String::new());
            }
            Tag::Paragraph => self.end_text(),
            Tag::TableHead | Tag::TableRow => {
                self.end_text();
                self.row = Some(Vec::new());
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Strong => self.text += "</b>",
            TagEnd::Emphasis => self.text += "</i>",
            TagEnd::Link => {
                if self.links.pop() == Some(true) {
                    self.text += "</a>";
                }
            }
            TagEnd::Paragraph | TagEnd::Item => self.end_text(),
            TagEnd::Heading(_) => {
                self.end_text();
                self.heading = None;
            }
            TagEnd::List(_) => {
                self.end_text();
                self.lists.pop();
            }
            TagEnd::BlockQuote(_) => {
                self.end_text();
                self.quotes -= 1;
            }
            TagEnd::CodeBlock => {
                let code = self.code.take().unwrap_or_default();
                let lines: Vec<&str> = code.lines().collect();
                for lines in lines.chunks(CODE_LINES) {
                    self.push("code", escape_rich_text(&lines.join("\n")));
                }
            }
            TagEnd::TableCell => {
                let cell = std::mem::take(&mut self.text);
                if let Some(row) = &mut self.row {
                    row.push(cell);
                }
            }
            TagEnd::TableHead | TagEnd::TableRow => {
                let cells = self.row.take().unwrap_or_default();
                if cells.iter().any(|cell| !cell.trim().is_empty()) {
                    self.blocks.push(Block::Table {
                        header: matches!(tag, TagEnd::TableHead),
                        cells,
                    });
                }
            }
            _ => {}
        }
    }

    fn end_text(&mut self) {
        let text = std::mem::take(&mut self.text);
        if text.trim().is_empty() {
            return;
        }
        let kind = self.heading.unwrap_or(if self.quotes > 0 {
            "quote"
        } else {
            "paragraph"
        });
        let mark = self.mark.take().unwrap_or_default();
        self.push(kind, mark + text.trim());
    }

    fn push(&mut self, kind: &'static str, text: String) {
        self.blocks.push(Block::Text {
            kind,
            text,
            depth: self.lists.len() + self.quotes,
        });
    }

    fn end_image(&mut self) {
        let Some((address, alternative)) = self.image.take() else {
            return;
        };
        // A row cannot hold an image among its text; name the image there.
        if self.row.is_some() {
            self.text += &escape_rich_text(&alternative);
            return;
        }
        let linked = self
            .text
            .rfind("<a href=")
            .filter(|start| self.links.last() == Some(&true) && self.text[*start..].ends_with('>'))
            .filter(|start| self.text[*start..].matches('>').count() == 1);
        if let Some(start) = linked {
            self.text.truncate(start);
            if let Some(open) = self.links.last_mut() {
                *open = false;
            }
        }
        self.end_text();
        self.blocks.push(Block::Image {
            address,
            text: escape_rich_text(&alternative),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(html: &str) -> Vec<(&'static str, String, usize)> {
        html_blocks(html)
            .into_iter()
            .map(|block| match block {
                Block::Text { kind, text, depth } => (kind, text, depth),
                Block::Image { address, .. } => ("image", address, 0),
                Block::Table { cells, header } => (
                    if header { "table_head" } else { "table" },
                    cells.join("|"),
                    0,
                ),
            })
            .collect()
    }

    #[test]
    fn html_becomes_blocks_with_markup() {
        let page = texts(
            "<html><h3>Heat</h3><p>Uses <b>Fourier</b>, see \
             <a href=\"modelica://Toy.Heat.Rod\">Rod</a>.</p>\
             <ul><li>one</li><li>two<ol><li>deep</li></ol></li></ul>\
             <pre>x &lt; 1;\n  y = x*x*x;</pre></html>",
        );
        assert_eq!(page[0], ("subheading", "Heat".to_owned(), 0));
        assert_eq!(
            page[1].1,
            "Uses <b>Fourier</b>, see <a href=\"modelica://Toy.Heat.Rod\">Rod</a>."
        );
        assert_eq!(page[2], ("paragraph", "• one".to_owned(), 1));
        assert_eq!(page[4], ("paragraph", "1. deep".to_owned(), 2));
        assert_eq!(page[5], ("code", "x &lt; 1;\n  y = x*x*x;".to_owned(), 0));
    }

    #[test]
    fn images_and_tables_are_blocks_of_their_own() {
        let page = texts(
            "<p>Before <img src=\"modelica://Toy/a.png\" alt=\"A\"> after</p>\
             <table><tr><th>a</th><th>b</th></tr><tr><td>1</td><td>2</td></tr></table>",
        );
        let kinds: Vec<_> = page.iter().map(|(kind, ..)| *kind).collect();
        assert_eq!(
            kinds,
            ["paragraph", "image", "paragraph", "table_head", "table"]
        );
        assert_eq!(page[1].1, "modelica://Toy/a.png");
        assert_eq!(page[4].1, "1|2");
    }

    #[test]
    fn a_class_without_documentation_says_so() {
        let page = page_blocks("Toy.Rod", "A rod", "", "  ");
        assert_eq!(page.len(), 3);
        assert!(matches!(&page[2], Block::Text { text, .. } if text == "(no documentation)"));
    }
}
