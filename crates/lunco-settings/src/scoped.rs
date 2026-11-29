//! Inheritance for settings that a project or Twin may override.
//!
//! A scoped setting has one system value in the user settings document and
//! optional overrides in the project's `.lunco/settings.json` and the Twin's
//! manifest `[settings]`. Precedence is Twin, then project, then system; a
//! missing override inherits, and an explicit value (including `false` or a
//! lower number) always wins over the scopes below it. A process flag may
//! override every persisted scope.

use bevy::prelude::*;

/// The scope that supplied an effective setting value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Reflect)]
pub enum SettingScope {
    /// The user's settings document, shared by every project.
    #[default]
    System,
    /// The project-local `.lunco/settings.json`.
    Project,
    /// The Twin manifest `[settings]`.
    Twin,
    /// A command-line override for this process. It is never persisted.
    Cli,
}

impl SettingScope {
    /// Stable scope label for presentation, policies and the API.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Project => "project",
            Self::Twin => "twin",
            Self::Cli => "cli",
        }
    }
}

/// An effective setting value and the scope that supplied it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Reflect)]
pub struct Scoped<T> {
    /// The effective value.
    pub value: T,
    /// The scope that supplied `value`.
    pub source: SettingScope,
}

impl<T> Scoped<T> {
    /// An explicit value in `scope` replaces this one; `None` inherits it.
    pub fn overridden_by(self, scope: SettingScope, value: Option<T>) -> Self {
        match value {
            Some(value) => Self {
                value,
                source: scope,
            },
            None => self,
        }
    }
}

/// Resolve the persisted scopes: Twin, then project, then system.
pub fn resolve<T>(system: T, project: Option<T>, twin: Option<T>) -> Scoped<T> {
    Scoped {
        value: system,
        source: SettingScope::System,
    }
    .overridden_by(SettingScope::Project, project)
    .overridden_by(SettingScope::Twin, twin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn higher_scopes_win_and_missing_values_inherit() {
        assert_eq!(
            resolve(true, None, None),
            Scoped {
                value: true,
                source: SettingScope::System
            }
        );
        assert_eq!(
            resolve(true, Some(false), None),
            Scoped {
                value: false,
                source: SettingScope::Project
            }
        );
        assert_eq!(
            resolve(100, Some(50), Some(200)),
            Scoped {
                value: 200,
                source: SettingScope::Twin
            }
        );
        assert_eq!(
            resolve(100, None, Some(7))
                .overridden_by(SettingScope::Cli, Some(1))
                .source,
            SettingScope::Cli
        );
        assert_eq!(
            resolve(100, Some(50), None)
                .overridden_by(SettingScope::Cli, None)
                .source,
            SettingScope::Project
        );
    }
}
