//! The `[requires]` check: the component versions a Twin needs against the
//! versions this build provides.
//!
//! `[requires]` maps a component to the lowest SemVer version the Twin needs:
//! `engine` for the LunCoSim build, `modelica.<Library>` for a bundled
//! Modelica library. The engine owners publish what they provide. A component
//! is satisfied by an equal or newer version with the same major version. An
//! older version is reported as older; a newer one with another major version
//! is reported as a possible interface change.

use std::collections::BTreeMap;

/// Why a `[requires]` entry is not satisfied.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TwinRequirementProblem {
    /// The required version is not a SemVer version.
    Invalid {
        component: String,
        value: String,
        error: String,
    },
    /// Nothing in this build provides the component.
    Unknown { component: String },
    /// The provided version is older than the required one.
    Older {
        component: String,
        required: String,
        actual: String,
    },
    /// The provided version is newer, with another major version: its
    /// interface may have changed.
    OtherMajor {
        component: String,
        required: String,
        actual: String,
    },
}

impl TwinRequirementProblem {
    /// The `[requires]` key the problem is about.
    pub fn component(&self) -> &str {
        match self {
            Self::Invalid { component, .. }
            | Self::Unknown { component }
            | Self::Older { component, .. }
            | Self::OtherMajor { component, .. } => component,
        }
    }

    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid { .. } => "twin-requirement-invalid",
            Self::Unknown { .. } => "twin-requirement-unknown",
            Self::Older { .. } | Self::OtherMajor { .. } => "twin-requirement-unmet",
        }
    }

    /// A message naming the component and both versions.
    pub fn message(&self) -> String {
        match self {
            Self::Invalid {
                component,
                value,
                error,
            } => format!(
                "twin.toml [requires]: `{component}` = \"{value}\" is not a version ({error})."
            ),
            Self::Unknown { component } => format!(
                "twin.toml [requires]: this build provides no `{component}`, so the requirement cannot be checked."
            ),
            Self::Older {
                component,
                required,
                actual,
            } => format!(
                "twin.toml [requires]: the Twin needs {component} {required} or newer; this build has {actual}."
            ),
            Self::OtherMajor {
                component,
                required,
                actual,
            } => format!(
                "twin.toml [requires]: the Twin was made for {component} {required}; this build has {actual}, a different major version whose interface may differ."
            ),
        }
    }
}

/// Check `requires` against the `provided` component versions. Every provided
/// version must be a valid SemVer version; owners validate before publishing.
pub fn check_twin_requirements(
    requires: &BTreeMap<String, String>,
    provided: &BTreeMap<String, semver::Version>,
) -> Vec<TwinRequirementProblem> {
    let mut problems = Vec::new();
    for (component, value) in requires {
        let required = match semver::Version::parse(value.trim()) {
            Ok(version) => version,
            Err(error) => {
                problems.push(TwinRequirementProblem::Invalid {
                    component: component.clone(),
                    value: value.clone(),
                    error: error.to_string(),
                });
                continue;
            }
        };
        let Some(actual) = provided.get(component) else {
            problems.push(TwinRequirementProblem::Unknown {
                component: component.clone(),
            });
            continue;
        };
        if *actual < required {
            problems.push(TwinRequirementProblem::Older {
                component: component.clone(),
                required: required.to_string(),
                actual: actual.to_string(),
            });
        } else if actual.major != required.major {
            problems.push(TwinRequirementProblem::OtherMajor {
                component: component.clone(),
                required: required.to_string(),
                actual: actual.to_string(),
            });
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TwinManifest;

    fn provided() -> BTreeMap<String, semver::Version> {
        BTreeMap::from([
            (
                "engine".to_owned(),
                semver::Version::parse("0.6.0-dev.4").unwrap(),
            ),
            (
                "modelica.LunCo".to_owned(),
                semver::Version::parse("1.2.0").unwrap(),
            ),
        ])
    }

    fn requires(text: &str) -> BTreeMap<String, String> {
        let manifest: TwinManifest = toml::from_str(&format!(
            "name = \"t\"\nversion = \"0.1.0\"\n\n[requires]\n{text}"
        ))
        .expect("manifest parses");
        manifest.requires
    }

    #[test]
    fn requires_table_parses_and_omission_is_empty() {
        let manifest: TwinManifest =
            toml::from_str("name = \"t\"\nversion = \"0.1.0\"\n").expect("manifest parses");
        assert!(manifest.requires.is_empty());
        assert_eq!(
            requires("engine = \"0.6.0\"\n\"modelica.LunCo\" = \"1.0.0\"\n"),
            BTreeMap::from([
                ("engine".to_owned(), "0.6.0".to_owned()),
                ("modelica.LunCo".to_owned(), "1.0.0".to_owned()),
            ])
        );
    }

    #[test]
    fn older_and_newer_versions() {
        assert!(
            check_twin_requirements(
                &requires("engine = \"0.6.0-dev\"\n\"modelica.LunCo\" = \"1.1.0\"\n"),
                &provided()
            )
            .is_empty()
        );
        let problems = check_twin_requirements(
            &requires("engine = \"0.7.0\"\n\"modelica.LunCo\" = \"1.3.0\"\n"),
            &provided(),
        );
        assert_eq!(problems.len(), 2);
        assert!(
            problems[0]
                .message()
                .contains("engine 0.7.0 or newer; this build has 0.6.0-dev.4")
        );
        assert!(
            problems[1]
                .message()
                .contains("modelica.LunCo 1.3.0 or newer; this build has 1.2.0")
        );
    }

    #[test]
    fn other_major_unknown_and_invalid() {
        let problems = check_twin_requirements(
            &requires(
                "\"modelica.LunCo\" = \"0.9.0\"\n\"modelica.Other\" = \"1.0.0\"\nengine = \"soon\"\n",
            ),
            &provided(),
        );
        assert_eq!(
            problems,
            [
                TwinRequirementProblem::Invalid {
                    component: "engine".into(),
                    value: "soon".into(),
                    error: semver::Version::parse("soon").unwrap_err().to_string(),
                },
                TwinRequirementProblem::OtherMajor {
                    component: "modelica.LunCo".into(),
                    required: "0.9.0".into(),
                    actual: "1.2.0".into(),
                },
                TwinRequirementProblem::Unknown {
                    component: "modelica.Other".into(),
                },
            ]
        );
        // An older major version is reported as older, not as another major.
        assert!(matches!(
            check_twin_requirements(&requires("\"modelica.LunCo\" = \"2.0.0\"\n"), &provided())
                .as_slice(),
            [TwinRequirementProblem::Older { .. }]
        ));
    }
}
