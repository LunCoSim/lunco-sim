//! How a component shows the icon of its class.

/// The words that stand for `%name`, `%class` and `%<parameter>` in the texts
/// of an icon.
#[derive(Debug, Clone, Copy, Default)]
pub struct TextSubstitution<'a> {
    /// Instance name (e.g. `"R1"`).
    pub name: Option<&'a str>,
    /// Class name (e.g. `"Resistor"`).
    pub class_name: Option<&'a str>,
    /// Parameter names and their values as they are shown.
    pub parameters: Option<&'a [(String, String)]>,
}

impl TextSubstitution<'_> {
    /// Put the words in. `%%` is a percent sign, and a name nothing stands for
    /// leaves nothing behind.
    pub fn apply(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix('%') {
                out.push('%');
                rest = after;
                continue;
            }
            let end = rest.find(|c: char| !c.is_alphanumeric() && c != '_');
            let (name, after) = rest.split_at(end.unwrap_or(rest.len()));
            rest = after;
            let word = match name {
                "" => Some("%"),
                "name" => self.name,
                "class" => self.class_name,
                _ => self.parameters.and_then(|parameters| {
                    let known = parameters.iter().find(|(known, _)| known == name)?;
                    Some(known.1.as_str())
                }),
            };
            out.push_str(word.unwrap_or_default());
        }
        out.push_str(rest);
        out
    }
}

/// How a component's placement turns its icon around the middle: mirrored
/// first, then rotated (MLS Annex D).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct IconOrientation {
    /// Counterclockwise.
    pub rotation_deg: f32,
    pub mirror_x: bool,
    pub mirror_y: bool,
}

/// How a component shows the icon of its class.
#[derive(Clone, Copy)]
pub struct IconInstance<'a> {
    pub orientation: IconOrientation,
    /// The part of the icon that fills the component. `None` for its
    /// coordinate system.
    pub extent: Option<lunco_modelica_ast::annotations::Extent>,
    /// `None` leaves the texts and images out.
    pub words: Option<TextSubstitution<'a>>,
    /// Values of the running model, for `DynamicSelect`.
    pub value: Option<&'a dyn Fn(&str) -> Option<f64>>,
    pub opacity: f32,
}

impl Default for IconInstance<'_> {
    fn default() -> Self {
        Self {
            orientation: IconOrientation::default(),
            extent: None,
            words: None,
            value: None,
            opacity: 1.0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_stand_for_the_names_in_a_text() {
        let parameters = [("R".to_owned(), "10".to_owned())];
        let words = TextSubstitution {
            name: Some("R1"),
            class_name: Some("Resistor"),
            parameters: Some(&parameters),
        };
        for (text, shown) in [
            ("%name", "R1"),
            ("%class: %R Ohm", "Resistor: 10 Ohm"),
            ("[%unknown]", "[]"),
            ("50 %, 10%%", "50 %, 10%"),
            ("plain", "plain"),
        ] {
            assert_eq!(words.apply(text), shown, "{text}");
        }
    }
}
