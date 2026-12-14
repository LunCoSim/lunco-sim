//! Theme stylesheets: `:root { --token: value; }` declarations layered in order.

use bevy_egui::egui;
use cssparser::{Delimiter, ParseError, Parser, ParserInput, Token};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// The bundled system stylesheet. It declares every token a [`crate::Theme`]
/// reads; other stylesheets layer over it.
pub const SYSTEM_STYLESHEET: &str = include_str!("../../../assets/theme/system.css");

/// Why a stylesheet set does not make a theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeStylesheetError(pub String);

impl std::fmt::Display for ThemeStylesheetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ThemeStylesheetError {}

fn error(message: impl Into<String>) -> ThemeStylesheetError {
    ThemeStylesheetError(message.into())
}

/// Declared values after the cascade, tracking which of them were read.
pub(crate) struct Tokens {
    values: HashMap<String, String>,
    read: RefCell<HashSet<String>>,
}

impl Tokens {
    /// Cascade `sheets`: a later declaration of a token replaces an earlier one.
    pub(crate) fn cascade(sheets: &[&str]) -> Result<Self, ThemeStylesheetError> {
        let mut values = HashMap::new();
        for (index, sheet) in sheets.iter().enumerate() {
            parse_sheet(sheet, &mut values)
                .map_err(|reason| error(format!("stylesheet {}: {reason}", index + 1)))?;
        }
        Ok(Self {
            values,
            read: RefCell::default(),
        })
    }

    fn raw(&self, name: &str) -> Result<&str, ThemeStylesheetError> {
        self.read.borrow_mut().insert(name.to_owned());
        self.values
            .get(name)
            .map(String::as_str)
            .ok_or_else(|| error(format!("token `--{name}` is not declared")))
    }

    pub(crate) fn keyword(&self, name: &str) -> Result<&str, ThemeStylesheetError> {
        self.raw(name)
    }

    pub(crate) fn number(&self, name: &str) -> Result<f32, ThemeStylesheetError> {
        let value = self.raw(name)?;
        value
            .parse()
            .ok()
            .filter(|number: &f32| number.is_finite())
            .ok_or_else(|| error(format!("token `--{name}`: `{value}` is not a number")))
    }

    /// A `<number>px` length of zero or more.
    pub(crate) fn length(&self, name: &str) -> Result<f32, ThemeStylesheetError> {
        let value = self.raw(name)?;
        value
            .strip_suffix("px")
            .and_then(|number| number.parse().ok())
            .filter(|number: &f32| number.is_finite() && *number >= 0.0)
            .ok_or_else(|| {
                error(format!(
                    "token `--{name}`: `{value}` is not a length such as `8px`"
                ))
            })
    }

    pub(crate) fn color(&self, name: &str) -> Result<egui::Color32, ThemeStylesheetError> {
        self.resolve(name, &mut Vec::new())
    }

    fn resolve(
        &self,
        name: &str,
        stack: &mut Vec<String>,
    ) -> Result<egui::Color32, ThemeStylesheetError> {
        if stack.iter().any(|entry| entry == name) {
            return Err(error(format!("token `--{name}` refers to itself")));
        }
        let value = self.raw(name)?;
        stack.push(name.to_owned());
        let mut input = ParserInput::new(value);
        let mut parser = Parser::new(&mut input);
        let color = self.parse_color(&mut parser, stack).and_then(|color| {
            parser
                .expect_exhausted()
                .map_err(|_| error(format!("token `--{name}`: unexpected text in `{value}`")))?;
            Ok(color)
        });
        stack.pop();
        color
    }

    fn parse_color(
        &self,
        parser: &mut Parser<'_, '_>,
        stack: &mut Vec<String>,
    ) -> Result<egui::Color32, ThemeStylesheetError> {
        let start = parser.state();
        let function = match parser.next() {
            Ok(Token::Function(name)) => name.to_ascii_lowercase(),
            _ => String::new(),
        };
        let message = format!(
            "token `--{}` is not a color (use hex, rgb(), a named color, var() or color-mix())",
            stack.last().map_or("", String::as_str)
        );
        let invalid = || error(message.clone());
        match function.as_str() {
            "var" => {
                let name = parser
                    .parse_nested_block(|input| -> Result<String, ParseError<'_, ()>> {
                        Ok(input.expect_ident()?.to_string())
                    })
                    .map_err(|_| invalid())?;
                let name = name.strip_prefix("--").ok_or_else(invalid)?;
                self.resolve(name, stack)
            }
            "color-mix" => {
                let mut failure = None;
                let parsed = parser.parse_nested_block(
                    |input| -> Result<egui::Color32, ParseError<'_, ()>> {
                        input.expect_ident_matching("in")?;
                        input.expect_ident_matching("srgb")?;
                        input.expect_comma()?;
                        let (first, first_weight) =
                            self.parse_mix_side(input, stack, &mut failure)?;
                        input.expect_comma()?;
                        let (second, second_weight) =
                            self.parse_mix_side(input, stack, &mut failure)?;
                        let weight = match (first_weight, second_weight) {
                            (None, None) => 0.5,
                            (Some(first), None) => 1.0 - first,
                            (None, Some(second)) => second,
                            (Some(first), Some(second)) if (first + second - 1.0).abs() < 1e-4 => {
                                second
                            }
                            _ => return Err(input.new_custom_error(())),
                        };
                        if !(0.0..=1.0).contains(&weight) {
                            return Err(input.new_custom_error(()));
                        }
                        // Premultiplied sRGB interpolation, as CSS `in srgb` does.
                        Ok(first.lerp_to_gamma(second, weight))
                    },
                );
                parsed.map_err(|_| failure.unwrap_or_else(invalid))
            }
            _ => {
                parser.reset(&start);
                match cssparser_color::Color::parse(parser) {
                    Ok(cssparser_color::Color::Rgba(c)) => {
                        Ok(egui::Color32::from_rgba_unmultiplied(
                            c.red,
                            c.green,
                            c.blue,
                            (c.alpha * 255.0).round() as u8,
                        ))
                    }
                    _ => Err(invalid()),
                }
            }
        }
    }

    /// One `<color> <percentage>?` argument of `color-mix()`.
    fn parse_mix_side<'i>(
        &self,
        input: &mut Parser<'i, '_>,
        stack: &mut Vec<String>,
        failure: &mut Option<ThemeStylesheetError>,
    ) -> Result<(egui::Color32, Option<f32>), ParseError<'i, ()>> {
        match self.parse_color(input, stack) {
            Ok(color) => Ok((color, input.try_parse(|i| i.expect_percentage()).ok())),
            Err(reason) => {
                *failure = Some(reason);
                Err(input.new_custom_error(()))
            }
        }
    }

    /// Declared tokens nothing read: misspelled names, or tokens this build
    /// does not have.
    pub(crate) fn unread(&self) -> Vec<String> {
        let read = self.read.borrow();
        let mut unread: Vec<_> = self
            .values
            .keys()
            .filter(|name| !read.contains(*name))
            .cloned()
            .collect();
        unread.sort();
        unread
    }
}

fn parse_sheet(css: &str, values: &mut HashMap<String, String>) -> Result<(), String> {
    let mut input = ParserInput::new(css);
    let mut parser = Parser::new(&mut input);
    while !parser.is_exhausted() {
        let line = parser.current_source_location().line + 1;
        let rule = |_| format!("line {line}: only `:root {{ --token: value; }}` is allowed");
        parser.expect_colon().map_err(rule)?;
        parser
            .expect_ident_matching("root")
            .map_err(|_| format!("line {line}: the only selector is `:root`"))?;
        parser
            .expect_curly_bracket_block()
            .map_err(|_| format!("line {line}: `:root` needs a `{{ }}` block"))?;
        parser
            .parse_nested_block(|block| -> Result<(), ParseError<'_, ()>> {
                while !block.is_exhausted() {
                    let name = block.expect_ident()?.to_string();
                    let Some(name) = name.strip_prefix("--") else {
                        return Err(block.new_custom_error(()));
                    };
                    block.expect_colon()?;
                    let value = block.parse_until_after(
                        Delimiter::Semicolon,
                        |value| -> Result<String, ParseError<'_, ()>> {
                            value.skip_whitespace();
                            let start = value.position();
                            while value.next().is_ok() {}
                            Ok(value.slice_from(start).trim().to_owned())
                        },
                    )?;
                    values.insert(name.to_owned(), value);
                }
                Ok(())
            })
            .map_err(|failure: ParseError<'_, ()>| {
                format!(
                    "line {}: expected `--token: value;`",
                    failure.location.line + 1
                )
            })?;
    }
    Ok(())
}
