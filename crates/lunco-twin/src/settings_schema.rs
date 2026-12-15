//! The keys engine owners read from a Twin's `[settings]`, and the check that
//! reports a misspelled key or a value of the wrong type.
//!
//! `[settings]` is shared: engine owners read their own keys, Twin scripts and
//! runtime UI manifests name their own. An owner declares each key it reads
//! with [`declare_twin_setting!`]; keys named by authored data, such as a
//! runtime UI manifest's surface settings, are supplied to
//! [`check_twin_settings`] by the owner that reads that data. A known key with
//! a value of another type is reported.
//!
//! A namespace (the text before a key's first `.`) belongs to the engine when
//! an owner declares a key in it and no Twin data names a key in it; there,
//! any undeclared key is unknown and reported. A namespace Twin data also uses
//! (`ui`, for runtime UI surface switches) is shared, and so is any namespace
//! no owner declares: Twin scripts read keys there by names no check can
//! enumerate, so an undeclared key in one is not reported.

use crate::TwinSettingValue;
use std::collections::BTreeMap;

/// The value type a setting key takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TwinSettingKind {
    /// `true` or `false`.
    Bool,
    /// A TOML integer.
    Integer,
    /// A TOML float. An integer is not promoted.
    Number,
    /// A TOML string.
    Text,
}

impl TwinSettingKind {
    /// The kind's name in diagnostics.
    pub fn name(self) -> &'static str {
        match self {
            Self::Bool => "a boolean",
            Self::Integer => "an integer",
            Self::Number => "a float",
            Self::Text => "text",
        }
    }

    /// The kind of an authored value.
    pub fn of(value: &TwinSettingValue) -> Self {
        match value {
            TwinSettingValue::Bool(_) => Self::Bool,
            TwinSettingValue::Integer(_) => Self::Integer,
            TwinSettingValue::Number(_) => Self::Number,
            TwinSettingValue::Text(_) => Self::Text,
        }
    }
}

/// One engine-owned `[settings]` key.
#[derive(Debug)]
pub struct TwinSettingDeclaration {
    /// The full key, `namespace.name`.
    pub key: &'static str,
    /// The value type the owner reads.
    pub kind: TwinSettingKind,
    /// The crate or component that reads the key.
    pub owner: &'static str,
    /// What the key does.
    pub description: &'static str,
}

#[doc(hidden)]
pub use inventory as __inventory;

inventory::collect!(TwinSettingDeclaration);

/// Declare a `[settings]` key read by an engine owner.
///
/// ```ignore
/// lunco_twin::declare_twin_setting! {
///     key: "ui.status_bar",
///     kind: Bool,
///     owner: "lunco-workbench",
///     description: "Show the workbench status bar.",
/// }
/// ```
#[macro_export]
macro_rules! declare_twin_setting {
    (key: $key:expr, kind: $kind:ident, owner: $owner:expr, description: $description:expr $(,)?) => {
        $crate::__inventory::submit! {
            $crate::TwinSettingDeclaration {
                key: $key,
                kind: $crate::TwinSettingKind::$kind,
                owner: $owner,
                description: $description,
            }
        }
    };
}

/// Every declared engine key, ordered by key.
pub fn declared_twin_settings() -> Vec<&'static TwinSettingDeclaration> {
    let mut declarations = inventory::iter::<TwinSettingDeclaration>
        .into_iter()
        .collect::<Vec<_>>();
    declarations.sort_by_key(|declaration| declaration.key);
    declarations
}

/// The declaration of one engine key, if an owner declared it.
pub fn declared_twin_setting(key: &str) -> Option<&'static TwinSettingDeclaration> {
    inventory::iter::<TwinSettingDeclaration>
        .into_iter()
        .find(|declaration| declaration.key == key)
}

/// A `[settings]` entry the engine cannot use as written.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TwinSettingProblem {
    /// An undeclared key in a namespace the engine owns.
    Unknown {
        key: String,
        namespace: String,
        /// A declared key within two edits, when there is one.
        suggestion: Option<String>,
    },
    /// A declared key whose value has another type.
    WrongType {
        key: String,
        expected: TwinSettingKind,
        found: TwinSettingKind,
    },
}

impl TwinSettingProblem {
    /// The key the problem is about.
    pub fn key(&self) -> &str {
        match self {
            Self::Unknown { key, .. } | Self::WrongType { key, .. } => key,
        }
    }

    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unknown { .. } => "twin-setting-unknown",
            Self::WrongType { .. } => "twin-setting-wrong-type",
        }
    }

    /// A message naming the key and what is wrong.
    pub fn message(&self) -> String {
        match self {
            Self::Unknown {
                key,
                namespace,
                suggestion,
            } => {
                let hint = suggestion
                    .as_ref()
                    .map(|known| format!(" Did you mean `{known}`?"))
                    .unwrap_or_default();
                format!(
                    "twin.toml [settings]: unknown key `{key}`; the engine owns the `{namespace}` namespace and reads no such key, so it has no effect.{hint}"
                )
            }
            Self::WrongType {
                key,
                expected,
                found,
            } => format!(
                "twin.toml [settings]: `{key}` must be {}, found {}; the value is not applied.",
                expected.name(),
                found.name()
            ),
        }
    }
}

/// Check `settings` against the declared engine keys plus `extra`, the keys
/// owners read from authored data. With `extra_complete` false (an owner could
/// not read its data, or no owner reads Twin data), unknown keys are not
/// reported, because the shared namespaces are not known.
pub fn check_twin_settings(
    settings: &BTreeMap<String, TwinSettingValue>,
    extra: &[(String, TwinSettingKind)],
    extra_complete: bool,
) -> Vec<TwinSettingProblem> {
    let declared = declared_twin_settings();
    let mut known = BTreeMap::<&str, TwinSettingKind>::new();
    for declaration in &declared {
        known.insert(declaration.key, declaration.kind);
    }
    for (key, kind) in extra {
        known.entry(key.as_str()).or_insert(*kind);
    }
    let shared = extra
        .iter()
        .map(|(key, _)| namespace(key))
        .collect::<std::collections::BTreeSet<_>>();
    let mut problems = Vec::new();
    for (key, value) in settings {
        let found = TwinSettingKind::of(value);
        match known.get(key.as_str()) {
            Some(expected) if *expected != found => problems.push(TwinSettingProblem::WrongType {
                key: key.clone(),
                expected: *expected,
                found,
            }),
            Some(_) => {}
            None if extra_complete
                && !shared.contains(namespace(key))
                && declared.iter().any(|d| namespace(d.key) == namespace(key)) =>
            {
                let suggestion = declared
                    .iter()
                    .filter(|d| namespace(d.key) == namespace(key))
                    .map(|d| (edit_distance(d.key, key), d.key))
                    .filter(|(distance, _)| *distance <= 2)
                    .min()
                    .map(|(_, known)| known.to_owned());
                problems.push(TwinSettingProblem::Unknown {
                    key: key.clone(),
                    namespace: namespace(key).to_owned(),
                    suggestion,
                });
            }
            None => {}
        }
    }
    problems
}

fn namespace(key: &str) -> &str {
    key.split('.').next().unwrap_or(key)
}

fn edit_distance(a: &str, b: &str) -> usize {
    let b = b.chars().collect::<Vec<_>>();
    let mut row = (0..=b.len()).collect::<Vec<_>>();
    for (i, ca) in a.chars().enumerate() {
        let mut previous = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let current = row[j + 1];
            row[j + 1] = (previous + usize::from(ca != *cb))
                .min(row[j] + 1)
                .min(current + 1);
            previous = current;
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    declare_twin_setting! {
        key: "testns.flag",
        kind: Bool,
        owner: "lunco-twin tests",
        description: "A test key.",
    }

    fn settings(entries: &[(&str, TwinSettingValue)]) -> BTreeMap<String, TwinSettingValue> {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.clone()))
            .collect()
    }

    #[test]
    fn undeclared_keys_in_an_engine_namespace_are_unknown() {
        let problems = check_twin_settings(
            &settings(&[
                ("testns.flga", TwinSettingValue::Bool(true)),
                ("testns.other", TwinSettingValue::Bool(true)),
            ]),
            &[],
            true,
        );
        assert_eq!(
            problems,
            [
                TwinSettingProblem::Unknown {
                    key: "testns.flga".into(),
                    namespace: "testns".into(),
                    suggestion: Some("testns.flag".into()),
                },
                TwinSettingProblem::Unknown {
                    key: "testns.other".into(),
                    namespace: "testns".into(),
                    suggestion: None,
                },
            ]
        );
        assert!(
            problems[0]
                .message()
                .contains("Did you mean `testns.flag`?")
        );
    }

    #[test]
    fn wrong_type_names_the_expected_type() {
        let problems = check_twin_settings(
            &settings(&[("testns.flag", TwinSettingValue::Text("yes".into()))]),
            &[],
            true,
        );
        assert_eq!(problems.len(), 1);
        assert!(
            problems[0]
                .message()
                .contains("must be a boolean, found text")
        );
    }

    #[test]
    fn keys_in_twin_and_shared_namespaces_are_not_unknown() {
        let authored = settings(&[
            ("soil.irrigation", TwinSettingValue::Bool(true)),
            ("testns.panel_open", TwinSettingValue::Bool(true)),
            ("testns.flg", TwinSettingValue::Bool(true)),
        ]);
        // Data naming one `testns` key shares the whole namespace.
        assert!(
            check_twin_settings(
                &authored,
                &[("testns.panel".into(), TwinSettingKind::Bool)],
                true
            )
            .is_empty()
        );
        assert!(check_twin_settings(&authored, &[], false).is_empty());
    }
}
