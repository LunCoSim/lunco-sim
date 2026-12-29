//! Platform-neutral URI and relative-path algebra for LunCoSim assets.
//!
//! This crate owns the canonical spelling and traversal rules shared by USD
//! composition, document authoring, Twin resolution, and script imports. It
//! has no filesystem, Bevy, storage, or application dependency, so headless
//! document packages can use the same rules without inheriting an asset source.

use std::path::{Component, Path, PathBuf};

/// Engine-library namespace. Its URI remainder is relative to one shared root.
pub const LUNCO_SCHEME: &str = "lunco";
/// Twin namespace; the first URI component identifies the owning mount.
pub const TWIN_SCHEME: &str = "twin";
/// Joins an owning Twin and the name it gives one of its dependencies in an
/// owner-qualified authority: `twin://<owner>+<name>/<path>`.
pub const TWIN_DEPENDENCY_SEPARATOR: char = '+';
/// Installed-source namespace; the first component identifies the source store.
pub const LIBRARY_SCHEME: &str = "library";

/// Why a filename cannot be used unchanged on the supported platforms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortableFileNameError {
    Empty,
    InvalidCharacter(char),
    TrailingDotOrSpace,
    ReservedDeviceName,
}

impl std::fmt::Display for PortableFileNameError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => formatter.write_str("filename is empty"),
            Self::InvalidCharacter(character) => write!(
                formatter,
                "filename contains forbidden character {character:?}"
            ),
            Self::TrailingDotOrSpace => formatter.write_str("filename ends with a dot or space"),
            Self::ReservedDeviceName => {
                formatter.write_str("filename names a reserved Windows device")
            }
        }
    }
}

impl std::error::Error for PortableFileNameError {}

/// Validate one portable filesystem filename without rewriting it.
///
/// Callers creating or renaming portable Twin entries use this invariant;
/// existing native source paths and asset URI spellings retain their own
/// contracts. Unicode names are accepted. Separators, control characters,
/// Windows reserved characters/device basenames (including extensions), and
/// final dots/spaces are rejected on every host. This does not impose a path
/// length limit or choose a replacement name.
pub fn validate_portable_file_name(name: &str) -> Result<(), PortableFileNameError> {
    if name.is_empty() {
        return Err(PortableFileNameError::Empty);
    }
    if let Some(character) = name.chars().find(|character| {
        character.is_control()
            || matches!(
                *character,
                '/' | '\\' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
            )
    }) {
        return Err(PortableFileNameError::InvalidCharacter(character));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(PortableFileNameError::TrailingDotOrSpace);
    }
    let stem = name
        .split('.')
        .next()
        .expect("split always yields one component")
        .trim_end_matches(' ');
    let reserved = matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.get(..3)
            .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
            && matches!(
                stem.get(3..),
                Some("1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
            )
    });
    if reserved {
        return Err(PortableFileNameError::ReservedDeviceName);
    }
    Ok(())
}

/// Whether a reference contains an explicit asset scheme.
pub fn has_scheme(reference: impl AsRef<str>) -> bool {
    split_scheme(reference.as_ref()).is_some()
}

/// Collapse `.` and `..` segments without touching the filesystem.
///
/// A leading `..` with nothing to pop is PRESERVED. `std::fs::canonicalize` cannot
/// be used here (the path need not exist, and may live behind a non-filesystem
/// asset source), and dropping an unmatched `..` would silently resolve a relative
/// anchor to the wrong directory rather than failing.
pub fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else {
                    out.push("..");
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// A logical path's string form with `\` normalized to `/`.
///
/// Logical asset identities and URI-relative paths use forward slashes on every
/// peer. Native absolute filesystem paths must retain their platform spelling:
/// converting a Windows verbatim prefix to `//?/` changes its parsing. Strip
/// the native root before using this function to form a portable identity.
pub fn slashed(p: impl AsRef<Path>) -> String {
    p.as_ref().to_string_lossy().replace('\\', "/")
}

/// Turn a URI-relative path into a native relative path, or reject it.
///
/// Asset identities use `/` on every platform. Normalize separator-neutral
/// authored input before creating a native [`Path`], so the same asset identity
/// names the same file on Windows, macOS, and Linux. URI paths never name a
/// volume or an absolute path; refusing those forms here also prevents a
/// source-relative asset from escaping its registered root.
pub fn relative_path(reference: &str) -> Option<PathBuf> {
    let reference = slashed(reference);
    if reference.is_empty()
        || reference.starts_with('/')
        || reference
            .as_bytes()
            .get(1)
            .is_some_and(|colon| *colon == b':')
    {
        return None;
    }

    let mut path = PathBuf::new();
    for segment in reference.split('/') {
        match segment {
            "" | "." => {}
            ".." => return None,
            // `:` is a volume separator on Windows. Refusing it in a logical
            // URI component keeps the identity portable to every supported OS.
            segment if segment.contains(':') || segment.contains('\0') => return None,
            segment => path.push(segment),
        }
    }
    (!path.as_os_str().is_empty()).then_some(path)
}

/// Whether `rel` is safe to join to an owned root directory.
///
/// Asset references that cross a root are scheme-qualified. A root-relative
/// path therefore has to be strictly relative and must not contain a segment
/// whose meaning changes when it is joined on another platform. Keep this
/// check at the asset boundary so Twin readers, downloads, and scenario
/// sources cannot disagree about traversal.
pub fn is_safe_relative_path(rel: &str) -> bool {
    if rel.contains('\\') || relative_path(rel).is_none() {
        return false;
    }
    // Inspect the spelling directly: Path::components can hide the `..` that
    // this boundary must reject, and URI identities use `/` on every platform.
    if rel
        .split('/')
        .any(|segment| segment.is_empty() || segment == "." || segment == "..")
    {
        return false;
    }
    true
}

/// Whether a declared output can be materialized unchanged on every host.
///
/// This write/transfer admission rule composes traversal safety with portable
/// filename validation. Native read paths retain their filesystem contract.
pub fn is_portable_relative_path(rel: &str) -> bool {
    is_safe_relative_path(rel)
        && rel
            .split('/')
            .all(|name| validate_portable_file_name(name).is_ok())
}

/// Portable file declarations with unambiguous directory and file identities.
///
/// Unicode uppercase keys deliberately reject case aliases on every peer.
/// This applies to transferable declarations, never to native filesystem reads.
#[derive(Default)]
pub struct PortablePathSet {
    components: std::collections::BTreeMap<String, String>,
    files: std::collections::BTreeSet<String>,
}

impl PortablePathSet {
    /// Admit a file or explain its nonportable name, alias, or file/directory conflict.
    pub fn insert(&mut self, path: &str) -> Result<(), String> {
        if !is_portable_relative_path(path) {
            return Err(format!(
                "path `{path}` must use portable relative filenames"
            ));
        }
        let mut prefix = String::new();
        let mut pending = Vec::new();
        let count = path.split('/').count();
        for (index, component) in path.split('/').enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(component);
            let key = prefix.to_uppercase();
            if let Some(existing) = self.components.get(&key) {
                if existing != &prefix {
                    return Err(format!(
                        "path `{path}` has case alias `{prefix}` for `{existing}`"
                    ));
                }
                if self.files.contains(&key) || index + 1 == count {
                    return Err(format!(
                        "path `{path}` duplicates a file or overlaps a directory at `{prefix}`"
                    ));
                }
            }
            pending.push((key, prefix.clone()));
        }
        let file = pending
            .last()
            .expect("portable path has a component")
            .0
            .clone();
        self.components.extend(pending);
        self.files.insert(file);
        Ok(())
    }
}

/// Whether a path contains only ordinary relative components.
///
/// This is the `Path` counterpart to [`is_safe_relative_path`]. It is used at
/// async reader boundaries, after a URI has already become a platform path,
/// where the platform's own component parser is the authority for roots,
/// prefixes, and parent traversal.
pub fn is_safe_relative_components(path: &Path) -> bool {
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
}

/// Resolve `asset_path`, as named inside the document at `anchor`, to a stable
/// asset-source-relative identifier.
///
/// Forms:
///   * `twin://<name>/…` authored in a Twin → the dependency `<name>` of that
///     Twin, spelled `twin://<owner>+<name>/…`. The name belongs to the file's
///     owner, so two Twins may use one name for different Twins; the mount
///     registry decides what it stands for.
///   * any other `scheme://…` → passthrough; the Bevy `AssetServer` source handles it.
///   * `/…` (absolute-from-assets-root) → strip the leading slash.
///   * relative → resolved against the anchor document's directory, KEEPING the
///     anchor's scheme.
///
/// The scheme is split off before any `Path` work and reattached after, because
/// `Path` normalization turns `scheme://a/b` into `scheme:/a/b` — which names a
/// different (nonexistent) source. That is the subtle failure this function
/// exists to prevent.
///
/// The anchor is required. A caller without an anchoring document uses
/// [`canonicalize_root`] explicitly, giving a relative reference its documented
/// assets-root meaning rather than an implicit filesystem location.
///
/// MUST stay identical between any pre-fetch pass and the resolver that consumes
/// its results — a pre-fetch keyed on one spelling and a lookup keyed on another
/// is a guaranteed cache miss (R-canon).
pub fn canonicalize(asset_path: &str, anchor: &str) -> String {
    let asset_path = slashed(asset_path);
    if let Some(relative) = twin_root_relative(&asset_path) {
        // `twin:/rel` names a path from the root of the Twin that owns the
        // referencing file. It binds to that same mount; any other anchor
        // leaves it unresolved for the loader to reject.
        return match split_scheme(anchor) {
            Some((scheme, rest)) if scheme.eq_ignore_ascii_case(TWIN_SCHEME) => {
                let authority = slashed(rest);
                let authority = authority.split('/').next().unwrap_or_default();
                let resolved = slashed(normalize(Path::new(relative)));
                uri(TWIN_SCHEME, &format!("{authority}/{resolved}"))
            }
            _ => asset_path,
        };
    }
    if let Some(qualified) = dependency_reference(&asset_path, anchor) {
        return qualified;
    }
    if is_anchored(&asset_path) {
        return canonicalize_root(&asset_path);
    }
    let (scheme, anchor_path) = match split_scheme(anchor) {
        Some((s, rest)) => (Some(s), rest),
        None => (None, anchor),
    };
    let anchor_path = slashed(anchor_path);
    let (authority, anchor_path) = match scheme {
        Some(scheme)
            if scheme.eq_ignore_ascii_case(TWIN_SCHEME)
                || scheme.eq_ignore_ascii_case(LIBRARY_SCHEME) =>
        {
            let (authority, path) = anchor_path.split_once('/').unwrap_or((&anchor_path, ""));
            (Some(authority), path.trim_start_matches('/'))
        }
        _ => (None, anchor_path.as_str()),
    };
    let base = Path::new(anchor_path)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let resolved = slashed(normalize(&base.join(&asset_path)));
    let resolved = match authority {
        Some(authority) => format!("{authority}/{resolved}"),
        None => resolved,
    };
    match scheme {
        Some(s) => uri(s, &resolved),
        None => resolved,
    }
}

/// Whether a `twin://` authority already identifies one Twin: a mount lease, a
/// `uuid-…` identity, or an owner-qualified dependency. Any other authority is
/// a name, which has a meaning only inside the Twin that authored it.
pub fn is_twin_identity(authority: &str) -> bool {
    let hex = authority.strip_prefix("uuid-").unwrap_or(authority);
    authority.contains(TWIN_DEPENDENCY_SEPARATOR)
        || (hex.len() == 32 && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Whether `name` can name a dependency in `twin.toml`: ASCII letters, digits,
/// `-` and `_`, starting with a letter or digit, and not a Twin identity.
pub fn is_twin_dependency_name(name: &str) -> bool {
    name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        && !is_twin_identity(name)
}

/// The owner-qualified form of a `twin://<name>/…` reference authored at
/// `anchor`, `None` when the reference names no other Twin or no Twin owns it.
fn dependency_reference(reference: &str, anchor: &str) -> Option<String> {
    let twin_parts = |address: &str| {
        let (scheme, rest) = split_scheme(address)?;
        if !scheme.eq_ignore_ascii_case(TWIN_SCHEME) {
            return None;
        }
        let rest = slashed(rest);
        let (authority, path) = rest.split_once('/').unwrap_or((&rest, ""));
        Some((authority.to_owned(), path.to_owned()))
    };
    let (name, path) = twin_parts(reference)?;
    let (owner, _) = twin_parts(anchor)?;
    if name.is_empty() || owner.is_empty() || name == owner || is_twin_identity(&name) {
        return None;
    }
    Some(uri(
        TWIN_SCHEME,
        &format!("{owner}{TWIN_DEPENDENCY_SEPARATOR}{name}/{path}"),
    ))
}

/// The strictly layer-relative reference (`./…` or `../…`) by which the file
/// `from` names the file `to`. Both are `/`-separated paths below one root, and
/// [`canonicalize`] of the result at `from` is `to`.
pub fn relative_reference(from: &str, to: &str) -> String {
    let folders: Vec<&str> = from.split('/').collect();
    let folders = &folders[..folders.len() - 1];
    let target: Vec<&str> = to.split('/').collect();
    let shared = folders
        .iter()
        .zip(&target[..target.len() - 1])
        .take_while(|(left, right)| left == right)
        .count();
    let up = "../".repeat(folders.len() - shared);
    let down = target[shared..].join("/");
    if up.is_empty() {
        format!("./{down}")
    } else {
        format!("{up}{down}")
    }
}

/// Canonicalize a reference that NAMES a root — no document anchors it: the scene
/// layer a stage is opened from. Native filesystem entrypoints must first
/// encode their absolute paths as standard file URIs at the storage boundary.
///
/// Relative references here are assets-root-relative. Native filesystem roots
/// have a different owner and must arrive URI-encoded from `lunco-storage`.
pub fn canonicalize_root(reference: &str) -> String {
    let reference = slashed(reference);
    // A Twin-root path needs the Twin that owns its referencing file.
    if twin_root_relative(&reference).is_some() {
        return reference;
    }
    if let Some((scheme, rest)) = split_scheme(&reference) {
        return uri(scheme, rest);
    }
    let rel = reference.strip_prefix('/').unwrap_or(&reference);
    slashed(normalize(Path::new(rel)))
}

/// Split `scheme://rest` into its two halves, or `None` for a bare reference.
///
/// The ONE place `://` is spelled when taking a reference APART, as [`uri`] is
/// the one place it is spelled when putting one together. Every scheme used to
/// also carry a hand-written `"<name>://"` prefix constant beside its name — two
/// literals per scheme that had to agree, checked by nobody.
pub fn split_scheme(reference: &str) -> Option<(&str, &str)> {
    reference.split_once("://")
}

/// Build `scheme://rel`. The inverse of [`split_scheme`].
pub fn uri(scheme: &str, rel: &str) -> String {
    format!("{}://{rel}", scheme.to_ascii_lowercase())
}

/// The Twin-root form `twin:/rel` (or `twin:///rel`, the same URI with an empty
/// authority): `rel` from the root of the Twin that owns the referencing file.
/// Authored files use it, or a relative path, to address their own Twin; they
/// never name a Twin or its internal mount authority. Returns `rel`.
pub fn twin_root_relative(reference: &str) -> Option<&str> {
    let (scheme, rest) = reference.split_once(':')?;
    if !scheme.eq_ignore_ascii_case(TWIN_SCHEME) {
        return None;
    }
    let relative = match rest.strip_prefix("///") {
        Some(relative) => relative,
        None if !rest.starts_with("//") => rest.strip_prefix('/')?,
        None => return None,
    };
    (!relative.is_empty()).then_some(relative)
}

/// Whether a reference is joined onto its referencing layer's location: no
/// scheme, no assets-root `/`, and not the Twin-root form. Of the others, only
/// the Twin-root form and a dependency name depend on the anchor, and only on
/// the Twin it belongs to.
pub fn is_layer_relative(reference: &str) -> bool {
    !is_anchored(reference) && twin_root_relative(reference).is_none()
}

/// Whether a reference has its own source: it is addressed (`scheme://…`) or
/// rooted at the assets root (`/…`). [`canonicalize`] never joins these onto
/// the anchor's folder; the anchor only tells it which Twin's dependency a
/// `twin://<name>/…` address means.
pub fn is_anchored(reference: &str) -> bool {
    has_scheme(reference) || reference.starts_with('/')
}

/// Whether an authored asset path uses OpenUSD's search-path form: relative,
/// with no scheme and no leading `./` or `../`. `ArDefaultResolver` resolves
/// such a path beside its authoring layer first and then through its search
/// locations; a `./` or `../` spelling is strictly layer-relative.
pub fn is_search_path(reference: &str) -> bool {
    let reference = slashed(reference);
    !reference.is_empty()
        && is_layer_relative(&reference)
        && reference != "."
        && reference != ".."
        && !reference.starts_with("./")
        && !reference.starts_with("../")
}

#[cfg(test)]
mod twin_root_tests {
    use super::*;

    #[test]
    fn twin_root_paths_bind_to_the_referencing_files_mount() {
        let anchor = "twin://a5184eea/scenes/sub/scene.usda";
        for reference in [
            "twin:/vehicles/griffin_1.usda",
            "twin:///vehicles/griffin_1.usda",
        ] {
            assert_eq!(
                canonicalize(reference, anchor),
                "twin://a5184eea/vehicles/griffin_1.usda"
            );
        }
        assert_eq!(
            canonicalize("twin:/tools/../tools/x.rhai", anchor),
            "twin://a5184eea/tools/x.rhai"
        );
    }

    #[test]
    fn twin_root_paths_are_not_search_paths_or_named_twins() {
        assert_eq!(
            twin_root_relative("twin:/tools/x.rhai"),
            Some("tools/x.rhai")
        );
        assert_eq!(
            twin_root_relative("twin:///tools/x.rhai"),
            Some("tools/x.rhai")
        );
        assert_eq!(twin_root_relative("twin://mission/tools/x.rhai"), None);
        assert_eq!(twin_root_relative("twin:/"), None);
        assert!(!is_search_path("twin:/tools/x.rhai"));
        assert!(!is_anchored("twin:/tools/x.rhai"));
    }

    #[test]
    fn dependency_names_belong_to_the_twin_that_authored_them() {
        let uuid = "uuid-3b7c1d0e52a84f6c9e1ab4d28f60c735";
        assert_eq!(
            canonicalize("twin://griffin/lander.usda", "twin://site/scenes/main.usda"),
            "twin://site+griffin/lander.usda"
        );
        // Inside the dependency its own paths and names stay under its address.
        let inside = "twin://site+griffin/lander.usda";
        assert_eq!(
            canonicalize("./leg.usda", inside),
            "twin://site+griffin/leg.usda"
        );
        assert_eq!(
            canonicalize("twin:/leg.usda", inside),
            "twin://site+griffin/leg.usda"
        );
        assert_eq!(
            canonicalize("twin://engine/x.usda", inside),
            "twin://site+griffin+engine/x.usda"
        );
        // Identities, the owner's own name and references outside a Twin stand.
        for (reference, anchor) in [
            (format!("twin://{uuid}/x.usda"), "twin://site/a.usda"),
            ("twin://site/x.usda".to_owned(), "twin://site/a.usda"),
            ("twin://griffin/x.usda".to_owned(), "lunco://a.usda"),
        ] {
            assert_eq!(canonicalize(&reference, anchor), reference);
        }
        assert!(is_twin_dependency_name("griffin-1"));
        for name in ["", "-a", "a+b", "a/b", "a b", "é", uuid] {
            assert!(!is_twin_dependency_name(name), "{name}");
        }
    }

    #[test]
    fn twin_root_paths_without_a_twin_anchor_stay_unresolved() {
        assert_eq!(
            canonicalize("twin:/x.usda", "lunco://scenes/a.usda"),
            "twin:/x.usda"
        );
        assert_eq!(canonicalize_root("twin:/x.usda"), "twin:/x.usda");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_materialization_rejects_aliases_and_accepts_literal_names() {
        for path in [
            "terrain/NUL.tif",
            "terrain/file?.bin",
            "terrain/file.",
            "terrain/file ",
            "dir/file:stream",
            "../escape",
            "C:/escape",
        ] {
            assert!(!is_portable_relative_path(path), "{path}");
        }
        let mut paths = PortablePathSet::default();
        paths.insert("Тест # %/one.usda").unwrap();
        paths.insert("Тест # %/two.usda").unwrap();
        assert!(paths.insert("тест # %/three.usda").is_err());
        assert!(paths.insert("Тест # %/ONE.usda").is_err());
        assert!(paths.insert("Тест # %/one.usda/child").is_err());
        assert!(paths.insert("Тест # %").is_err());
        assert!(paths.insert("Тест # %/one.usda").is_err());
        paths.insert("unrelated/valid.bin").unwrap();
    }

    #[test]
    fn portable_file_names_reject_reserved_devices_and_nonportable_components() {
        for name in [
            "CON",
            "con.mo",
            "NUL.tar.gz",
            "PRN.txt",
            "AUX",
            "COM1.mo",
            "com9",
            "LPT1",
            "lpt9.sysml",
            "COM¹.mo",
            "COM²",
            "COM³",
            "LPT¹",
            "LPT².mo",
            "LPT³",
            "CONIN$",
            "CONOUT$.txt",
            "CON .mo",
        ] {
            assert_eq!(
                validate_portable_file_name(name),
                Err(PortableFileNameError::ReservedDeviceName),
                "{name}"
            );
        }
        for name in [
            "",
            ".",
            "..",
            "file.",
            "file ",
            "parent/file",
            "parent\\file",
            "drive:name",
            "name*",
            "name?",
            "name<",
            "name>",
            "name|",
            "name\"",
            "name\0",
            "name\n",
        ] {
            assert!(validate_portable_file_name(name).is_err(), "{name:?}");
        }
    }

    #[test]
    fn portable_file_names_preserve_unicode_and_literal_filesystem_characters() {
        for name in [
            "Café 中文 🛰.mo",
            "literal#%.usda",
            " spaces inside .txt",
            ".hidden",
            "CON_model.mo",
            "COM10.mo",
            "LPT0.txt",
            "console.mo",
            "data.with.dots",
        ] {
            assert_eq!(validate_portable_file_name(name), Ok(()), "{name}");
        }
    }

    #[test]
    fn scheme_qualified_passes_through() {
        assert_eq!(canonicalize_root("lunco://a/b.usda"), "lunco://a/b.usda");
        assert_eq!(
            canonicalize_root(r"twin://fixture\sim\scenes\traverse.usda"),
            "twin://fixture/sim/scenes/traverse.usda"
        );
        assert_eq!(
            canonicalize("twin://ep1/lib.rhai", "lunco://scenes/x.usda"),
            "twin://ep1/lib.rhai"
        );
    }

    #[test]
    fn relative_keeps_the_anchors_scheme() {
        assert_eq!(
            canonicalize("../../other/secret.bin", "twin://owner/scenes/main.usda"),
            "twin://owner/../other/secret.bin"
        );
        assert_eq!(
            canonicalize("../../other/secret.bin", "library://source/scenes/main.mo"),
            "library://source/../other/secret.bin"
        );
        assert_eq!(
            canonicalize(
                "../../components/wheel.usda",
                "lunco://vessels/rovers/skid.usda"
            ),
            "lunco://components/wheel.usda"
        );
        assert_eq!(
            canonicalize(
                r"..\\components\\wheel.usda",
                r"twin://vessels\\rovers\\skid.usda"
            ),
            "twin://vessels/components/wheel.usda"
        );
        assert_eq!(
            canonicalize("lib.rhai", "twin://ep1/main.rhai"),
            "twin://ep1/lib.rhai"
        );
        assert_eq!(
            canonicalize(r"sub\child.usda", "twin://ep1/scenes/main.usda"),
            "twin://ep1/scenes/sub/child.usda"
        );
        assert_eq!(
            canonicalize_root(r"scenes\sub\..\child.usda"),
            "scenes/child.usda"
        );
        assert_eq!(canonicalize_root("/scenes/child.usda"), "scenes/child.usda");
    }

    #[test]
    fn a_relative_reference_leads_back_to_its_target() {
        for (from, to, expected) in [
            ("main.usda", "parts/arm.usda", "./parts/arm.usda"),
            ("scenes/main.usda", "scenes/sky.png", "./sky.png"),
            ("scenes/a/main.usda", "scenes/b/sky.png", "../b/sky.png"),
            ("scenes/main.usda", "lunco/sun.usda", "../lunco/sun.usda"),
            ("scenes/main.usda", "scenes", "../scenes"),
        ] {
            assert_eq!(relative_reference(from, to), expected);
            assert_eq!(canonicalize(expected, from), to);
        }
    }

    #[test]
    fn unmatched_parent_dir_is_preserved() {
        assert_eq!(
            normalize(Path::new("../../a/b")),
            PathBuf::from("../../a/b")
        );
        assert_eq!(normalize(Path::new("a/./b/../c")), PathBuf::from("a/c"));
    }

    #[test]
    fn uri_relative_paths_are_separator_neutral_and_cannot_escape_a_root() {
        assert_eq!(
            relative_path(r"sim\\scenes\\traverse.usda"),
            Some(PathBuf::from("sim").join("scenes").join("traverse.usda"))
        );
        for invalid in [
            "../scene.usda",
            "/scene.usda",
            r"C:\\scene.usda",
            "a/../../b",
        ] {
            assert_eq!(relative_path(invalid), None, "{invalid} must be rejected");
        }
    }

    #[test]
    fn anchored_matches_canonicalize_branches() {
        for reference in ["lunco://a.usda", "twin://e/a.usda", "/a.usda"] {
            assert!(is_anchored(reference));
            assert_eq!(
                canonicalize(reference, "lunco://other/x.usda"),
                canonicalize_root(reference)
            );
        }
        assert!(!is_anchored("a.usda"));
    }

    #[test]
    fn search_paths_follow_openusd_spelling_rules() {
        for path in ["terrain/site", "texture.png", r"terrain\site"] {
            assert!(is_search_path(path), "{path}");
        }
        for path in [
            "",
            ".",
            "..",
            "./terrain/site",
            "../terrain/site",
            "/terrain/site",
            "twin://fixture/terrain/site",
            "file:///tmp/site",
        ] {
            assert!(!is_search_path(path), "{path}");
        }
    }

    #[test]
    fn root_relative_paths_reject_traversal_and_absolute_spellings() {
        for path in [
            "training/basic/scenario.rhai",
            "terrain/apollo15/.cache/dtm.tif",
        ] {
            assert!(is_safe_relative_path(path));
        }
        for path in [
            "",
            ".",
            "..",
            "../outside.rhai",
            "training/../../outside.rhai",
            "/etc/passwd",
            "C:/Users/user/secret.rhai",
            r"training\\..\\outside.rhai",
            "training//scenario.rhai",
            "training/file:stream.rhai",
            "training/nul\0.rhai",
        ] {
            assert!(!is_safe_relative_path(path));
        }
    }
}

/// Decode one standard URI component exactly once. Internal asset addresses
/// preserve literal percent signs and must not pass through this boundary.
pub fn decode_uri_component(encoded: &str) -> Result<String, String> {
    let bytes = encoded.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if *byte == b'%'
            && !(bytes.get(index + 1).is_some_and(u8::is_ascii_hexdigit)
                && bytes.get(index + 2).is_some_and(u8::is_ascii_hexdigit))
        {
            return Err("malformed URI percent escape".into());
        }
    }
    let decoded = percent_encoding::percent_decode_str(encoded)
        .decode_utf8()
        .map_err(|error| format!("URI component is not UTF-8: {error}"))?
        .into_owned();
    if decoded.contains('\0') {
        return Err("URI component contains NUL".into());
    }
    Ok(decoded)
}

#[cfg(test)]
mod uri_contract_tests {
    use super::*;
    #[test]
    fn asset_resolution_contract() {
        assert_eq!(
            canonicalize_root("LUNCO://literal # %.bin"),
            "lunco://literal # %.bin"
        );
        assert_eq!(
            canonicalize("../module.rhai", "TwIn://Owner/scripts/main.rhai"),
            "twin://Owner/module.rhai"
        );
        assert_eq!(
            decode_uri_component("literal%20%23%20%25.bin").unwrap(),
            "literal # %.bin"
        );
        for invalid in ["%GG", "%", "%0", "%FF", "%00"] {
            assert!(decode_uri_component(invalid).is_err(), "{invalid}");
        }
    }
}

/// Recognize the standard URI scheme grammar, including `file:/path`.
/// Callers interpreting raw native paths must first use their native boundary.
pub fn uri_scheme(value: &str) -> Option<&str> {
    let (scheme, _) = value.split_once(':')?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '+' | '.' | '-')
        }))
    .then_some(scheme)
}
