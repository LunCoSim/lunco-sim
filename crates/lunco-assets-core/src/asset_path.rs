//! Bevy asset-source adapters over the platform-neutral asset path algebra.

use bevy::asset::{AssetPath, io::AssetSourceId};
use std::path::Path;

pub(crate) use lunco_assets_path::{
    has_scheme, is_safe_relative_components, is_safe_relative_path, relative_path, slashed,
    split_scheme, uri,
};
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use lunco_assets_path::{is_layer_relative, normalize};

/// Rebuild the canonical `scheme://path` spelling represented by a Bevy asset
/// path. The default Bevy source is the engine `lunco://` library.
pub fn anchor_of(path: &AssetPath) -> String {
    let p = slashed(path.path());
    match path.source() {
        AssetSourceId::Name(name) => format!("{name}://{p}"),
        AssetSourceId::Default => p,
    }
}

/// Canonical source URI for scene commands, persisted identity and API facts.
/// UI labels should use [`display_source_path`] or [`display_source_text`]. A
/// Twin's asset-cache authority belongs to its load lease, never to this URI.
pub fn source_uri(
    path: &AssetPath<'_>,
    roots: Option<&crate::TwinRoots>,
) -> Result<String, crate::TwinRootsError> {
    if path.source() == &AssetSourceId::Name(crate::TWIN_SCHEME.into()) {
        Ok(uri(
            crate::TWIN_SCHEME,
            &crate::stable_source_path(path, roots)?,
        ))
    } else {
        Ok(anchor_of(path))
    }
}

/// Convert an internal asset address, source-root URI, or existing public URI
/// into the canonical URI used by scene commands, persisted identity and API
/// facts.
pub fn source_uri_for_address(
    reference: &str,
    roots: Option<&crate::TwinRoots>,
) -> Result<String, crate::TwinRootsError> {
    if crate::parse_lunco_uri(reference).is_some_and(str::is_empty) {
        return Ok(crate::engine_asset_uri(""));
    }
    if let Some(identity) = crate::parse_twin_root_uri(reference).or_else(|| {
        crate::parse_twin_uri(reference)
            .and_then(|(identity, relative)| relative.is_empty().then_some(identity))
    }) {
        let logical_identity = stable_twin_identity(identity, roots)?;
        return Ok(crate::twin_uri(logical_identity, ""));
    }

    let path = load_asset_path(reference, None, None, None)?;
    if path.source() != &AssetSourceId::Name(crate::TWIN_SCHEME.into()) {
        return Ok(anchor_of(&path));
    }
    let canonical = anchor_of(&path);
    let Some((identity, relative)) = crate::parse_twin_uri(&canonical) else {
        return Err(crate::TwinRootsError::SourceNotMounted);
    };
    let logical_identity = stable_twin_identity(identity, roots)?;
    Ok(uri(
        crate::TWIN_SCHEME,
        &format!("{logical_identity}/{relative}"),
    ))
}

fn stable_twin_identity(
    identity: &str,
    roots: Option<&crate::TwinRoots>,
) -> Result<String, crate::TwinRootsError> {
    let roots = roots.ok_or(crate::TwinRootsError::RegistryUnavailable)?;
    match roots.logical_identity_for_authority(identity) {
        Ok(logical_identity) => Ok(logical_identity),
        // An identity, or the name of an opened Twin.
        Err(crate::TwinRootsError::UnknownAuthority(_)) => {
            match roots.mounted_authority_for_logical(identity)? {
                Some(authority) => roots.logical_identity_for_authority(&authority),
                None => Err(crate::TwinRootsError::SourceNotMounted),
            }
        }
        Err(error) => Err(error),
    }
}

/// Present a source address with Twin names and paths suitable for UI labels.
/// Runtime commands and persisted scene identities continue to use the address.
pub fn display_source_path(reference: &str, roots: Option<&crate::TwinRoots>) -> String {
    if let Some((identity, relative)) = crate::parse_twin_uri(reference) {
        let relative = readable_relative_path(relative);
        let display_name = roots
            .and_then(|roots| roots.display_name_for_source(identity).ok())
            .unwrap_or_else(|| "Twin source".to_owned());
        return format_source_path(&display_name, &relative);
    }
    if let Some(relative) = crate::parse_lunco_uri(reference) {
        return format_source_path("LunCoSim Library", &readable_relative_path(relative));
    }
    if let Ok(Some(path)) = lunco_storage::file_uri_to_path(reference) {
        return display_native_path(&path, roots);
    }
    let path = Path::new(reference);
    if path.is_absolute() {
        return display_native_path(path, roots);
    }
    display_source_text(reference, roots)
}

/// Present source references inside a UI message without exposing Twin UUIDs
/// or temporary mount authorities.
pub fn display_source_text(text: &str, roots: Option<&crate::TwinRoots>) -> String {
    let mapped = roots
        .and_then(|roots| roots.display_source_text(text).ok())
        .unwrap_or_else(|| text.to_owned());
    humanize_twin_references(&humanize_lunco_references(&mapped))
}

fn display_native_path(path: &Path, roots: Option<&crate::TwinRoots>) -> String {
    roots
        .and_then(|roots| roots.display_path_for_native_path(path).ok().flatten())
        .unwrap_or_else(|| path.display().to_string())
}

fn format_source_path(source: &str, relative: &str) -> String {
    if relative.is_empty() {
        source.to_owned()
    } else {
        format!("{source} / {relative}")
    }
}

fn readable_relative_path(path: &str) -> String {
    percent_encoding::percent_decode_str(path)
        .decode_utf8_lossy()
        .replace('\\', "/")
}

fn humanize_twin_references(text: &str) -> String {
    humanize_source_scheme(text, "twin://", "Twin source", true)
}

fn humanize_lunco_references(text: &str) -> String {
    humanize_source_scheme(text, "lunco://", "LunCoSim Library", false)
}

fn humanize_source_scheme(text: &str, scheme: &str, label: &str, twin: bool) -> String {
    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    while let Some(offset) = text[cursor..].find(scheme) {
        let start = cursor + offset;
        let value_start = start + scheme.len();
        let value = &text[value_start..];
        let boundary = value
            .char_indices()
            .find(|(_, character)| {
                character.is_whitespace()
                    || matches!(character, '`' | '\'' | '"' | ')' | ']' | '}' | ',' | ';')
            })
            .map(|(index, _)| value_start + index)
            .unwrap_or(text.len());
        let path = &text[value_start..boundary];
        if path.is_empty() {
            output.push_str(&text[cursor..boundary]);
            cursor = boundary;
            if cursor == text.len() {
                break;
            }
            continue;
        }

        output.push_str(&text[cursor..start]);
        if twin {
            let relative = path.split_once('/').map_or("", |(_, relative)| relative);
            output.push_str(label);
            if !relative.is_empty() {
                output.push_str(" / ");
                output.push_str(relative);
            }
        } else {
            output.push_str(label);
            output.push_str(" / ");
            output.push_str(path);
        }
        cursor = boundary;
    }
    output.push_str(&text[cursor..]);
    output
}

/// Admit a user-facing source URI into the current asset-cache lease. Stable
/// logical identities resolve here; internal mount authorities are rejected.
/// Asynchronous asset reads retain their exact origin.
pub fn load_source_uri(
    reference: &str,
    roots: Option<&crate::TwinRoots>,
) -> Result<AssetPath<'static>, crate::TwinRootsError> {
    let path = load_asset_path(reference, None, None, None)?;
    let canonical = anchor_of(&path);
    let Some((identity, relative)) = crate::parse_twin_uri(&canonical) else {
        return Ok(path);
    };
    let roots = roots.ok_or(crate::TwinRootsError::RegistryUnavailable)?;
    if let Some(authority) = roots.mounted_authority_for_logical(identity)? {
        return load_asset_path(&crate::twin_uri(authority, relative), None, None, None);
    }
    Err(crate::TwinRootsError::SourceNotMounted)
}

/// Resolve a document-relative asset through the document's registered Bevy
/// source while preserving that source's authority.
pub fn source_relative_uri(path: &AssetPath, relative: &str) -> Option<String> {
    let relative = relative_path(relative)?;
    let relative = slashed(relative);
    match path.source() {
        AssetSourceId::Default => Some(crate::engine_asset_uri(&relative)),
        AssetSourceId::Name(name) if name.to_string() == crate::LUNCO_SCHEME => {
            Some(crate::engine_asset_uri(&relative))
        }
        AssetSourceId::Name(name) => {
            let path = slashed(path.path());
            let root = path.split('/').next().filter(|root| !root.is_empty())?;
            Some(uri(name, &format!("{root}/{relative}")))
        }
    }
}

/// One asset value that needs worker-side preparation.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AssetReference {
    /// A native `file:` identifier mapped into its originating Twin mount.
    Native(String),
    /// An OpenUSD search path: the layer-anchored Twin identifier and the
    /// authored spelling used when that path has a manifest route or the
    /// layer-anchored location does not exist.
    Search {
        identifier: String,
        authored: String,
    },
}

impl From<String> for AssetReference {
    fn from(reference: String) -> Self {
        Self::Native(reference)
    }
}

impl AssetReference {
    /// Classify a composed asset value. Only native identifiers and Twin-scoped
    /// search paths need worker preparation.
    pub fn for_asset_value(identifier: &str, authored: &str) -> Option<Self> {
        if split_scheme(identifier).is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("file")) {
            return Some(Self::Native(identifier.to_owned()));
        }
        (lunco_assets_path::is_search_path(authored) && crate::parse_twin_uri(identifier).is_some())
            .then(|| Self::Search {
                identifier: identifier.to_owned(),
                authored: slashed(authored),
            })
    }
}

type Prepared = Result<AssetPath<'static>, crate::TwinRootsError>;

/// Native addresses and search-path resolutions prepared on an I/O worker for
/// one originating asset source. Entries retain failures so invalid authored
/// references fail at their consumer.
#[derive(Clone, Debug, Default)]
pub struct PreparedAssetPaths {
    origin: Option<AssetPath<'static>>,
    entries: std::collections::HashMap<String, Prepared>,
    searches: std::collections::HashMap<(String, String), Prepared>,
}

impl PreparedAssetPaths {
    /// Empty preparation bound to the current source, with no filesystem access.
    pub fn for_origin(origin: Option<AssetPath<'static>>) -> Self {
        Self {
            origin,
            entries: Default::default(),
            searches: Default::default(),
        }
    }

    /// Canonicalize native references and resolve search paths. Call only from
    /// the asset/preparation worker; the runtime resolves this immutable table
    /// without filesystem access.
    pub fn prepare_on_worker(
        references: impl IntoIterator<Item = impl Into<AssetReference>>,
        origin: Option<AssetPath<'static>>,
        roots: Option<&crate::TwinRoots>,
    ) -> Self {
        let mut prepared = Self::for_origin(origin);
        for reference in references {
            match reference.into() {
                AssetReference::Native(reference) => {
                    let result = prepare_native_path(&reference, prepared.origin.as_ref(), roots);
                    prepared.entries.insert(reference, result);
                }
                AssetReference::Search {
                    identifier,
                    authored,
                } => {
                    let result = prepare_search_path(
                        &identifier,
                        &authored,
                        prepared.origin.as_ref(),
                        roots,
                    );
                    prepared.searches.insert((identifier, authored), result);
                }
            }
        }
        prepared
    }

    /// Resolve the search paths of a Twin that is read without being mounted,
    /// by the rule of [`Self::prepare_on_worker`]. A native address needs a
    /// mount to load from, so this table has none.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_in_scope(
        references: impl IntoIterator<Item = AssetReference>,
        scope: &crate::TwinReadScope,
    ) -> Self {
        let mut prepared = Self::default();
        for reference in references {
            if let AssetReference::Search {
                identifier,
                authored,
            } = reference
            {
                let result = search_path(&identifier, &authored, |address, relative| {
                    let twin = scope
                        .resolve(address)
                        .ok_or(crate::TwinRootsError::SourceNotMounted)?;
                    Ok((
                        twin.has_asset_route(relative),
                        twin.resolve_existing(relative)?,
                    ))
                });
                prepared.searches.insert((identifier, authored), result);
            }
        }
        prepared
    }

    /// The prepared resolution of an OpenUSD search path, if this table holds it.
    pub fn search_resolution(&self, identifier: &str, authored: &str) -> Option<&Prepared> {
        self.searches
            .get(&(identifier.to_owned(), slashed(authored)))
    }

    /// Recheck mount admission before an asynchronous result is published.
    pub fn validate_owner(
        &self,
        roots: Option<&crate::TwinRoots>,
    ) -> Result<(), crate::TwinRootsError> {
        if !self.entries.is_empty()
            || (!self.searches.is_empty()
                && self.origin.as_ref().is_some_and(|origin| {
                    origin.source() == &AssetSourceId::Name(crate::TWIN_SCHEME.into())
                }))
        {
            native_origin_root("native preparation", self.origin.as_ref(), roots)?;
        }
        for path in self.searches.values().flatten() {
            let path = slashed(path.path());
            let (authority, _) = crate::split_twin_rel(&path)
                .ok_or_else(|| invalid_asset(format!("search resolution `{path}` has no Twin")))?;
            roots
                .ok_or(crate::TwinRootsError::RegistryUnavailable)?
                .root_for(authority)?
                .ok_or_else(|| crate::TwinRootsError::UnknownAuthority(authority.to_owned()))?;
        }
        Ok(())
    }

    /// Whether this table belongs to the same exact Twin mount as the consumer.
    pub fn is_for_origin(&self, origin: Option<&AssetPath<'_>>) -> bool {
        same_native_mount(self.origin.as_ref(), origin)
    }

    /// Whether this exact authored input has a terminal preparation result.
    pub fn contains(&self, reference: &AssetReference) -> bool {
        match reference {
            AssetReference::Native(reference) => self.entries.contains_key(reference),
            AssetReference::Search {
                identifier,
                authored,
            } => self
                .searches
                .contains_key(&(identifier.clone(), authored.clone())),
        }
    }

    /// Extend a table only with preparation for the same exact Twin mount.
    pub fn merge(&mut self, prepared: Self) -> Result<(), crate::TwinRootsError> {
        if !same_native_mount(self.origin.as_ref(), prepared.origin.as_ref()) {
            return Err(invalid_asset(
                "native asset preparation changed its originating source",
            ));
        }
        self.entries.extend(prepared.entries);
        self.searches.extend(prepared.searches);
        Ok(())
    }
}

fn same_native_mount(left: Option<&AssetPath<'_>>, right: Option<&AssetPath<'_>>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) if left.source() == right.source() => {
            let left = slashed(left.path());
            let right = slashed(right.path());
            crate::split_twin_rel(&left).map(|(authority, _)| authority)
                == crate::split_twin_rel(&right).map(|(authority, _)| authority)
        }
        (None, None) => true,
        _ => false,
    }
}

fn invalid_asset(detail: impl Into<String>) -> crate::TwinRootsError {
    crate::TwinRootsError::AssetResolution(std::io::ErrorKind::InvalidInput, detail.into())
}

fn native_origin_root(
    reference: &str,
    origin: Option<&AssetPath<'_>>,
    roots: Option<&crate::TwinRoots>,
) -> Result<(String, std::path::PathBuf), crate::TwinRootsError> {
    use crate::TwinRootsError;
    let origin = origin.ok_or_else(|| {
        invalid_asset(format!(
            "native asset `{reference}` has no originating asset source"
        ))
    })?;
    if origin.source() != &AssetSourceId::Name(crate::TWIN_SCHEME.into()) {
        return Err(invalid_asset(format!(
            "native asset `{reference}` requires an originating Twin mount"
        )));
    }
    let source_path = slashed(origin.path());
    let (authority, _) = crate::split_twin_rel(&source_path)
        .ok_or_else(|| TwinRootsError::InvalidAuthority(source_path.clone()))?;
    let root = roots
        .ok_or(TwinRootsError::RegistryUnavailable)?
        .root_for(authority)?
        .ok_or_else(|| TwinRootsError::UnknownAuthority(authority.to_string()))?;
    Ok((authority.to_owned(), root))
}

fn prepare_native_path(
    reference: &str,
    origin: Option<&AssetPath<'_>>,
    roots: Option<&crate::TwinRoots>,
) -> Result<AssetPath<'static>, crate::TwinRootsError> {
    let native = lunco_storage::file_uri_to_path(reference)
        .map_err(|error| invalid_asset(error.to_string()))?
        .ok_or_else(|| invalid_asset(format!("asset `{reference}` is not a native file URI")))?;
    let (authority, root) = native_origin_root(reference, origin, roots)?;
    // Canonical paths preserve platform filesystem semantics, including Windows
    // case-sensitive directories, junctions, UNC shares and verbatim prefixes.
    let canonical = |path: &std::path::Path| {
        lunco_storage::canonicalize_file_path(path).map_err(|error| {
            let kind = match &error {
                lunco_storage::StorageError::Io(error) => error.kind(),
                _ => std::io::ErrorKind::InvalidInput,
            };
            crate::TwinRootsError::AssetResolution(kind, format!("{}: {error}", path.display()))
        })
    };
    let root = canonical(&root)?;
    let native = canonical(&native)?;
    let relative = native.strip_prefix(&root).map_err(|_| {
        invalid_asset(format!(
            "native asset `{reference}` is outside originating Twin `{authority}`"
        ))
    })?;
    if relative.as_os_str().is_empty() || !is_safe_relative_components(relative) {
        return Err(invalid_asset(format!(
            "unsafe native Twin asset `{reference}`"
        )));
    }
    // A retired authority can never publish a prepared address for a later Twin.
    native_origin_root(reference, origin, roots)?;
    Ok(
        AssetPath::from_path_buf(std::path::Path::new(&authority).join(relative))
            .with_source(crate::TWIN_SCHEME),
    )
}

/// Resolve an OpenUSD search path inside its Twin. A manifest route for the
/// authored spelling selects its owner before checking any layer-relative copy;
/// otherwise the layer-anchored authored location wins when it exists, followed
/// by the authored spelling. Unlisted addresses select only the authored Twin
/// tree. A path found in neither place keeps its Twin-relative identity, so its
/// consumer reports the miss or offers the declared dataset that delivers it.
fn prepare_search_path(
    identifier: &str,
    authored: &str,
    origin: Option<&AssetPath<'_>>,
    roots: Option<&crate::TwinRoots>,
) -> Prepared {
    let address = load_asset_path(identifier, origin, roots, None)?;
    let roots = roots.ok_or(crate::TwinRootsError::RegistryUnavailable)?;
    search_path(&anchor_of(&address), authored, |authority, relative| {
        Ok((
            roots.has_asset_route(authority, relative)?,
            roots.resolve_existing(authority, relative)?,
        ))
    })
}

/// The Twin file that a search path names: the one its manifest route selects,
/// else the one beside the authoring layer, else the one below the Twin root.
/// `lookup` says of a file of a Twin whether it has a route and whether it exists.
fn search_path(
    identifier: &str,
    authored: &str,
    lookup: impl Fn(&str, &std::path::Path) -> Result<(bool, bool), crate::TwinRootsError>,
) -> Prepared {
    let (authority, anchored) = crate::parse_twin_uri(identifier).ok_or_else(|| {
        invalid_asset(format!("search path `{identifier}` is not a Twin address"))
    })?;
    let candidate = |relative: &str| {
        relative_path(relative)
            .ok_or_else(|| invalid_asset(format!("unsafe search candidate `{relative}`")))
    };
    let anchored = candidate(anchored)?;
    let authored = candidate(authored)?;
    let relative = if lookup(authority, &authored)?.0 {
        authored
    } else if lookup(authority, &anchored)?.1 {
        anchored
    } else {
        authored
    };
    Ok(
        AssetPath::from_path_buf(std::path::Path::new(authority).join(relative))
            .with_source(crate::TWIN_SCHEME),
    )
}

/// Resolve a load reference without filesystem access. Native file URIs require
/// a worker-prepared result for the exact origin and its still-live Twin mount.
/// Authored logical Twin dependencies bind to live mounts only through a live
/// Twin origin. Origin-free transport requests keep their exact authority.
/// Labels must be attached separately to the returned typed path.
pub fn load_asset_path(
    reference: &str,
    origin: Option<&AssetPath<'_>>,
    roots: Option<&crate::TwinRoots>,
    prepared: Option<&PreparedAssetPaths>,
) -> Result<AssetPath<'static>, crate::TwinRootsError> {
    if lunco_storage::file_uri_to_path(reference)
        .map_err(|error| invalid_asset(error.to_string()))?
        .is_some()
    {
        native_origin_root(reference, origin, roots)?;
        let prepared = prepared
            .filter(|prepared| same_native_mount(prepared.origin.as_ref(), origin))
            .ok_or_else(|| {
                invalid_asset(format!(
                    "native asset `{reference}` has no preparation for its current source"
                ))
            })?;
        return prepared.entries.get(reference).cloned().ok_or_else(|| {
            invalid_asset(format!(
                "native asset `{reference}` was not prepared for this source revision"
            ))
        })?;
    }
    if lunco_storage::windows_file_reference_uri(reference)
        .map_err(|error| invalid_asset(error.to_string()))?
        .is_some()
    {
        return Err(invalid_asset(format!(
            "native asset `{reference}` must enter loading as a standard file URI"
        )));
    }
    let mut canonical = match origin {
        Some(origin) => lunco_assets_path::canonicalize(reference, &anchor_of(origin)),
        None => lunco_assets_path::canonicalize_root(reference),
    };
    // Authored logical references bind within an admitted live source. A late
    // request from an old source must fail before it can follow a new mount.
    // Requests without an origin retain their exact transport authority.
    if let (Some(origin), Some(roots)) = (origin, roots)
        && let Some((authority, _)) = crate::parse_twin_uri(&anchor_of(origin))
    {
        if roots.root_for(authority)?.is_none() {
            return Err(crate::TwinRootsError::UnknownAuthority(
                authority.to_owned(),
            ));
        }
        if let Some((logical, relative)) = crate::parse_twin_uri(&canonical)
            && let Some(authority) = roots.mounted_authority_for_logical(logical)?
        {
            canonical = crate::twin_uri(authority, relative);
        }
    }
    if lunco_assets_path::twin_root_relative(&canonical).is_some() {
        return Err(invalid_asset(format!(
            "`{canonical}` addresses the root of the Twin that owns the referencing file; \
             it is not authored in a Twin-owned file"
        )));
    }
    let (source, path) = match split_scheme(&canonical) {
        Some((source, path)) => (AssetSourceId::Name(source.to_owned().into()), path),
        None => (AssetSourceId::Default, canonical.as_str()),
    };
    if relative_path(path).is_none() {
        return Err(invalid_asset(format!(
            "asset `{canonical}` has an empty, absolute or escaping source-relative path"
        )));
    }
    Ok(AssetPath::from_path_buf(std::path::PathBuf::from(path)).with_source(source))
}

// Filesystem components become URL path components only at HTTP transport.
// A literal percent must be encoded too: `part%20one` and `part one` differ.
const HTTP_PATH_COMPONENTS: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

/// Encode a literal filesystem route for HTTP, preserving path separators.
/// This accepts paths, not already encoded URLs.
pub(crate) fn http_asset_path(path: &str) -> String {
    percent_encoding::utf8_percent_encode(&slashed(path), HTTP_PATH_COMPONENTS).to_string()
}

/// Convert an asset reference to the same-origin URL path used by the web
/// asset source. Explicit HTTP URLs keep their URL semantics; logical path
/// components are encoded once, including literal percent and delimiters.
pub fn web_url(reference: &str) -> String {
    if split_scheme(reference).is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    }) {
        return reference.to_string();
    }
    let raw = slashed(reference);
    if raw.starts_with('/') {
        return http_asset_path(&raw);
    }
    let rel = crate::engine_asset_rel(&raw);
    if has_scheme(rel) {
        return rel.to_string();
    }
    let root = crate::ASSETS_DIR_NAME;
    if rel.starts_with(&format!("{root}/")) {
        http_asset_path(rel)
    } else {
        http_asset_path(&format!("{root}/{rel}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_uri_for_address_canonicalizes_asset_roots_without_a_file_path() {
        assert_eq!(
            source_uri_for_address("lunco://", None).unwrap(),
            "lunco://"
        );

        let folder = tempfile::tempdir().unwrap();
        let roots = crate::TwinRoots::default();
        let authority = roots.register_authority("fixture", folder.path()).unwrap();
        let internal_root = crate::twin_uri(&authority, "");
        assert_eq!(
            source_uri_for_address(&internal_root, Some(&roots)).unwrap(),
            "twin://fixture/"
        );
        assert_eq!(
            source_uri_for_address("twin://fixture", Some(&roots)).unwrap(),
            "twin://fixture/"
        );
        assert_eq!(
            source_uri_for_address("twin://fixture/", Some(&roots)).unwrap(),
            "twin://fixture/"
        );
        assert_eq!(
            source_uri_for_address(&internal_root, None),
            Err(crate::TwinRootsError::RegistryUnavailable)
        );
    }

    #[test]
    fn source_uris_remain_reusable_across_remounts_without_reviving_expired_leases() {
        let folder = tempfile::tempdir().unwrap();
        let roots = crate::TwinRoots::default();
        let first = roots.register_authority("fixture", folder.path()).unwrap();
        roots.unregister_authority(&first).unwrap();
        let current = roots.register_authority("fixture", folder.path()).unwrap();
        let origin =
            load_asset_path(&crate::twin_uri(&current, "main.node"), None, None, None).unwrap();
        let public_uri = source_uri(&origin, Some(&roots)).unwrap();
        assert_eq!(public_uri, "twin://fixture/main.node");
        assert_eq!(
            source_uri_for_address(&anchor_of(&origin), Some(&roots)).unwrap(),
            public_uri,
            "converting a load address for display must publish its stable identity"
        );
        assert_eq!(
            load_source_uri(&public_uri, Some(&roots)).unwrap(),
            origin,
            "a displayed source URI must resolve to the admitted mount"
        );
        assert_eq!(
            load_source_uri(&crate::twin_uri(&current, "main.node"), Some(&roots)),
            Err(crate::TwinRootsError::SourceNotMounted),
            "public scene commands must reject even a live internal mount lease"
        );
        assert!(
            load_source_uri(&crate::twin_uri(&first, "main.node"), Some(&roots),).is_err(),
            "an expired load lease must not rebind through user admission"
        );
        for _ in 0..3 {
            let previous = load_source_uri(&public_uri, Some(&roots)).unwrap();
            let authority = crate::parse_twin_uri(&anchor_of(&previous))
                .unwrap()
                .0
                .to_owned();
            roots.unregister_authority(&authority).unwrap();
            assert!(load_source_uri(&public_uri, Some(&roots)).is_err());
            let fresh = roots.register_authority("fixture", folder.path()).unwrap();
            let current = load_source_uri(&public_uri, Some(&roots)).unwrap();
            assert_eq!(anchor_of(&current), crate::twin_uri(fresh, "main.node"));
            assert_eq!(source_uri(&current, Some(&roots)).unwrap(), public_uri);
            assert!(load_source_uri(&anchor_of(&previous), Some(&roots)).is_err());
        }
    }

    #[test]
    fn authored_dependencies_bind_to_reopened_mount_without_reviving_retired_origins() {
        let folder = tempfile::tempdir().unwrap();
        let roots = crate::TwinRoots::default();
        let first = roots.register_authority("fixture", folder.path()).unwrap();
        let old_origin =
            load_asset_path(&crate::twin_uri(&first, "main.node"), None, None, None).unwrap();
        roots.unregister_authority(&first).unwrap();
        let second = roots.register_authority("fixture", folder.path()).unwrap();
        assert_ne!(first, second);
        let origin =
            load_asset_path(&crate::twin_uri(&second, "main.node"), None, None, None).unwrap();
        let bound = load_asset_path(
            "twin://fixture/part.node",
            Some(&origin),
            Some(&roots),
            None,
        )
        .unwrap();
        assert_eq!(anchor_of(&bound), crate::twin_uri(&second, "part.node"));
        assert!(
            load_asset_path(
                "twin://fixture/part.node",
                Some(&old_origin),
                Some(&roots),
                None
            )
            .is_err()
        );
        // A transport request without an admitted origin keeps its exact authority.
        let direct = load_asset_path("twin://fixture/part.node", None, Some(&roots), None).unwrap();
        assert_eq!(anchor_of(&direct), "twin://fixture/part.node");
        assert!(roots.root_for(&first).unwrap().is_none());
        let search = AssetReference::Search {
            identifier: "twin://fixture/scenes/parts".into(),
            authored: "parts".into(),
        };
        let prepared =
            PreparedAssetPaths::prepare_on_worker([search.clone()], Some(origin), Some(&roots));
        assert_eq!(
            anchor_of(
                prepared
                    .search_resolution("twin://fixture/scenes/parts", "parts")
                    .unwrap()
                    .as_ref()
                    .unwrap()
            ),
            crate::twin_uri(&second, "parts")
        );
        let retired =
            PreparedAssetPaths::prepare_on_worker([search], Some(old_origin), Some(&roots));
        assert!(
            retired
                .search_resolution("twin://fixture/scenes/parts", "parts")
                .unwrap()
                .is_err()
        );
        lunco_storage::write_file_sync(&folder.path().join("part.node"), b"part").unwrap();
        assert_eq!(
            roots
                .snapshot()
                .unwrap()
                .resolve_authored_file("fixture", std::path::Path::new("part.node"))
                .unwrap(),
            Some(lunco_storage::canonicalize_file_path(&folder.path().join("part.node")).unwrap())
        );
        assert!(prepared.validate_owner(Some(&roots)).is_ok());
        roots.unregister_authority(&second).unwrap();
        assert!(prepared.validate_owner(Some(&roots)).is_err());
    }

    #[test]
    fn logical_load_addresses_preserve_filename_characters_without_labels() {
        for (reference, source, path) in [
            (
                "twin://fixture/scenes/scene # % 月.usda",
                Some(crate::TWIN_SCHEME),
                "fixture/scenes/scene # % 月.usda",
            ),
            (
                "lunco://scenes/scene # % 月.usda",
                Some(crate::LUNCO_SCHEME),
                "scenes/scene # % 月.usda",
            ),
            (
                "schemas/schema # % 月.usda",
                None,
                "schemas/schema # % 月.usda",
            ),
        ] {
            let address =
                load_asset_path(reference, None, None, None).expect("logical load address");
            assert_eq!(address.path(), std::path::Path::new(path));
            assert_eq!(
                address.source(),
                &source
                    .map(|source| AssetSourceId::Name(source.into()))
                    .unwrap_or_default()
            );
            assert_eq!(address.label(), None);
        }
        let origin = load_asset_path("twin://fixture/scenes/main.usda", None, None, None).unwrap();
        let relative = load_asset_path("child # % 月.usda", Some(&origin), None, None).unwrap();
        assert_eq!(
            relative.path(),
            std::path::Path::new("fixture/scenes/child # % 月.usda")
        );
        assert_eq!(relative.source(), origin.source());
        assert_eq!(relative.label(), None);
        assert_eq!(relative.with_label("Scene0").label(), Some("Scene0"));
    }

    fn prepared_load_asset_path(
        reference: &str,
        origin: Option<&AssetPath<'_>>,
        roots: Option<&crate::TwinRoots>,
    ) -> Result<AssetPath<'static>, crate::TwinRootsError> {
        let prepared = PreparedAssetPaths::prepare_on_worker(
            [reference.to_owned()],
            origin.map(|origin| origin.clone().into_owned()),
            roots,
        );
        load_asset_path(reference, origin, roots, Some(&prepared))
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn search_paths_prefer_manifest_route_then_layer_then_twin_root() {
        let folder = tempfile::tempdir().expect("Twin folder");
        let root = folder.path();
        let cached_site = crate::twin_cache_dir(root).join("terrain/site");
        lunco_storage::ensure_directory_sync(&cached_site).expect("cached dataset");
        lunco_storage::ensure_directory_sync(&root.join("sim/scenes/terrain/site"))
            .expect("incidental layer-local dataset copy");
        lunco_storage::write_file_sync(&root.join("textures/a.png"), b"root").expect("root file");
        lunco_storage::write_file_sync(&root.join("sim/scenes/textures/a.png"), b"layer")
            .expect("layer file");
        let roots = crate::TwinRoots::default();
        let authority = roots.register_authority("fixture", root).expect("mount");
        roots
            .replace_asset_routes(
                &authority,
                vec![
                    crate::TwinAssetRoute::new(
                        "terrain/site",
                        crate::TwinAssetStorage::TwinCache,
                        "terrain/site",
                    )
                    .expect("manifest-owned cache route"),
                ],
            )
            .expect("install asset manifest routes");
        let search = |authored: &str| {
            let identifier = format!("twin://{authority}/sim/scenes/{authored}");
            let reference =
                AssetReference::for_asset_value(&identifier, authored).expect("Twin search path");
            (identifier, reference)
        };
        let (site_id, site) = search("terrain/site");
        let (layer_id, layer) = search("textures/a.png");
        let (missing_id, missing) = search("terrain/absent");
        let anchored = format!("twin://{authority}/sim/scenes/terrain/site");
        assert_eq!(
            AssetReference::for_asset_value(&anchored, "./terrain/site"),
            None
        );
        let prepared = PreparedAssetPaths::prepare_on_worker(
            [site.clone(), layer.clone(), missing.clone()],
            None,
            Some(&roots),
        );
        assert!(prepared.contains(&site) && prepared.contains(&layer));
        let resolved = |identifier: &str, authored: &str| {
            prepared
                .search_resolution(identifier, authored)
                .expect("prepared search")
                .clone()
                .map(|path| anchor_of(&path))
        };
        assert_eq!(
            resolved(&site_id, "terrain/site").unwrap(),
            format!("twin://{authority}/terrain/site"),
            "a manifest-routed dataset ignores an incidental layer-local copy"
        );
        assert_eq!(
            resolved(&layer_id, "textures/a.png").unwrap(),
            format!("twin://{authority}/sim/scenes/textures/a.png"),
            "the layer-anchored location wins when it exists"
        );
        assert_eq!(
            resolved(&missing_id, "terrain/absent").unwrap(),
            format!("twin://{authority}/terrain/absent"),
            "a missing search path keeps its Twin-root identity for its consumer"
        );
        prepared.validate_owner(Some(&roots)).expect("live mount");
        roots
            .unregister_authority(&authority)
            .expect("retire mount");
        assert!(prepared.validate_owner(Some(&roots)).is_err());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn native_preparation_canonicalizes_aliases_and_rejects_retired_mounts() {
        let folder = tempfile::tempdir().expect("mount folder");
        let root = folder.path().join("MiXeDRoot");
        lunco_storage::ensure_directory_sync(&root).expect("root folder");
        let file = root.join("payload # % 月.txt");
        lunco_storage::write_file_sync(&file, b"native payload").expect("payload");
        let outside = folder.path().join("foreign.txt");
        lunco_storage::write_file_sync(&outside, b"outside").expect("foreign payload");
        let roots = crate::TwinRoots::default();
        let authority = roots.register_authority("fixture", &root).expect("mount");
        let origin = AssetPath::from_path_buf(std::path::Path::new(&authority).join("scene.usda"))
            .with_source(crate::TWIN_SCHEME);
        #[cfg(windows)]
        let alias = folder
            .path()
            .join("mIxEdRoOt")
            .join(file.file_name().expect("filename"));
        #[cfg(unix)]
        let alias = {
            let alias_root = folder.path().join("alias");
            lunco_storage::create_directory_symlink_sync(&root, &alias_root).expect("root alias");
            alias_root.join(file.file_name().expect("filename"))
        };
        #[cfg(not(any(windows, unix)))]
        let alias = file.clone();
        let reference = lunco_storage::file_path_to_uri(&alias).expect("native alias URI");
        let foreign = lunco_storage::file_path_to_uri(&outside).expect("outside URI");
        let missing =
            lunco_storage::file_path_to_uri(&root.join("missing.txt")).expect("missing URI");
        let prepared = PreparedAssetPaths::prepare_on_worker(
            [reference.clone(), foreign.clone(), missing.clone()],
            Some(origin.clone()),
            Some(&roots),
        );
        let admitted = load_asset_path(&reference, Some(&origin), Some(&roots), Some(&prepared))
            .expect("canonical alias must remain in the exact mount");
        assert_eq!(
            admitted.path(),
            std::path::Path::new(&authority).join(file.file_name().expect("filename"))
        );
        assert_eq!(admitted.label(), None);
        assert!(load_asset_path(&foreign, Some(&origin), Some(&roots), Some(&prepared)).is_err());
        assert!(load_asset_path(&missing, Some(&origin), Some(&roots), Some(&prepared)).is_err());
        assert!(load_asset_path(&reference, Some(&origin), Some(&roots), None).is_err());
        roots
            .unregister_authority(&authority)
            .expect("retire mount");
        let replacement = roots
            .register_authority("fixture", &root)
            .expect("reopen mount");
        assert_ne!(replacement, authority);
        assert_eq!(
            load_asset_path(&reference, Some(&origin), Some(&roots), Some(&prepared)),
            Err(crate::TwinRootsError::UnknownAuthority(authority))
        );
        let next_origin =
            AssetPath::from_path_buf(std::path::Path::new(&replacement).join("scene.usda"))
                .with_source(crate::TWIN_SCHEME);
        assert!(
            load_asset_path(
                &reference,
                Some(&next_origin),
                Some(&roots),
                Some(&prepared)
            )
            .is_err()
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn native_load_paths_keep_filesystem_characters_and_separate_labels() {
        let folder = tempfile::tempdir().expect("mount folder");
        let roots = crate::TwinRoots::default();
        let authority = roots
            .register_authority("fixture", folder.path())
            .expect("mount");
        let root = roots
            .root_for(&authority)
            .expect("registry")
            .expect("live root");
        let origin = AssetPath::from_path_buf(std::path::Path::new(&authority).join("scene.usda"))
            .with_source(crate::TWIN_SCHEME);
        let relative = std::path::Path::new("textures").join("# 100% 月.png");
        lunco_storage::ensure_directory_sync(&root.join("textures")).expect("texture folder");
        lunco_storage::write_file_sync(&root.join(&relative), b"texture payload")
            .expect("native fixture");
        lunco_storage::ensure_directory_sync(&root.join("buffers")).expect("buffer folder");
        lunco_storage::write_file_sync(&root.join("buffers/mesh.bin"), b"mesh payload")
            .expect("sibling fixture");
        let uri = lunco_storage::file_path_to_uri(&root.join(&relative)).expect("native URI");
        let decoded = lunco_storage::file_uri_to_path(&uri).unwrap().unwrap();
        assert_eq!(
            lunco_storage::canonicalize_file_path(&decoded).unwrap(),
            root.join(&relative),
        );
        assert_eq!(
            crate::read_asset_bytes(&uri, None).unwrap(),
            b"texture payload"
        );
        let path = prepared_load_asset_path(&uri, Some(&origin), Some(&roots))
            .expect("admitted native asset");
        assert_eq!(path.source(), origin.source());
        assert_eq!(
            path.path(),
            std::path::Path::new(&authority).join(&relative)
        );
        assert_eq!(path.label(), None);
        let resolved = roots.resolve_file(&authority, &relative).unwrap().unwrap();
        assert_eq!(resolved, root.join(&relative));
        assert_eq!(
            crate::read_asset_file_string(&resolved).unwrap(),
            "texture payload"
        );
        let labeled = path.clone().with_label("Mesh0/Primitive0");
        assert_eq!(labeled.path(), path.path());
        assert_eq!(labeled.label(), Some("Mesh0/Primitive0"));
        let sibling =
            lunco_storage::file_path_to_uri(&root.join("buffers/mesh.bin")).expect("sibling URI");
        let sibling = prepared_load_asset_path(&sibling, Some(&origin), Some(&roots))
            .expect("admitted sibling");
        assert_eq!(
            sibling.path(),
            std::path::Path::new(&authority).join("buffers/mesh.bin")
        );
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn native_load_paths_reject_missing_retired_and_foreign_ownership() {
        let folder = tempfile::tempdir().expect("mount folder");
        let outside = tempfile::tempdir().expect("other folder");
        let roots = crate::TwinRoots::default();
        let authority = roots
            .register_authority("fixture", folder.path())
            .expect("mount");
        let origin = AssetPath::from_path_buf(std::path::Path::new(&authority).join("scene.usda"))
            .with_source(crate::TWIN_SCHEME);
        let root = roots
            .root_for(&authority)
            .expect("registry")
            .expect("live root");
        let uri = lunco_storage::file_path_to_uri(&root.join("mesh.glb")).expect("native URI");
        let foreign =
            lunco_storage::file_path_to_uri(&outside.path().join("mesh.glb")).expect("foreign URI");
        assert!(prepared_load_asset_path(&uri, None, Some(&roots)).is_err());
        assert!(
            prepared_load_asset_path(
                &uri,
                Some(&AssetPath::parse("lunco://scene.usda")),
                Some(&roots)
            )
            .is_err()
        );
        assert_eq!(
            prepared_load_asset_path(&uri, Some(&origin), None),
            Err(crate::TwinRootsError::RegistryUnavailable)
        );
        assert!(prepared_load_asset_path(&foreign, Some(&origin), Some(&roots)).is_err());
        let unknown = AssetPath::parse("twin://unknown/scene.usda");
        assert_eq!(
            prepared_load_asset_path(&uri, Some(&unknown), Some(&roots)),
            Err(crate::TwinRootsError::UnknownAuthority("unknown".into()))
        );
        roots.unregister_authority(&authority).expect("unmount");
        roots
            .register_authority("fixture", folder.path())
            .expect("reopen");
        assert_eq!(
            prepared_load_asset_path(&uri, Some(&origin), Some(&roots)),
            Err(crate::TwinRootsError::UnknownAuthority(authority))
        );
    }

    #[test]
    fn source_load_paths_preserve_literal_filename_characters() {
        let origin =
            AssetPath::from_path_buf(std::path::PathBuf::from("fixture/# 100% 月/main.usda"))
                .with_source(crate::TWIN_SCHEME);
        let path = prepared_load_asset_path("textures/# %.png", Some(&origin), None)
            .expect("relative source path");
        assert_eq!(path.source(), origin.source());
        assert_eq!(
            path.path(),
            std::path::Path::new("fixture/# 100% 月/textures/# %.png")
        );
        assert_eq!(path.label(), None);
    }

    #[test]
    fn library_load_paths_do_not_require_a_twin_registry() {
        let origin = AssetPath::parse("lunco://scenes/main.usda");
        let path = prepared_load_asset_path("textures/albedo.png", Some(&origin), None)
            .expect("library asset");
        assert_eq!(path, AssetPath::parse("lunco://scenes/textures/albedo.png"));
    }

    #[test]
    #[cfg(windows)]
    fn windows_native_load_paths_normalize_verbatim_mount_roots() {
        let folder = tempfile::tempdir().expect("mount folder");
        let roots = crate::TwinRoots::default();
        let authority = roots
            .register_authority("fixture", folder.path())
            .expect("mount");
        let root = roots.root_for(&authority).expect("registry").expect("root");
        assert!(root.to_string_lossy().starts_with(r"\\?\"));
        lunco_storage::ensure_directory_sync(&root.join("textures")).expect("texture folder");
        lunco_storage::write_file_sync(&root.join("textures/# %.png"), b"texture payload")
            .expect("native fixture");
        let uri =
            lunco_storage::file_path_to_uri(&root.join("textures/# %.png")).expect("Windows URI");
        let origin = AssetPath::from_path_buf(std::path::Path::new(&authority).join("scene.usda"))
            .with_source(crate::TWIN_SCHEME);
        let path = prepared_load_asset_path(&uri, Some(&origin), Some(&roots))
            .expect("verbatim mount admission");
        assert_eq!(
            path.path(),
            std::path::Path::new(&authority).join("textures/# %.png")
        );
    }

    #[test]
    fn source_relative_uri_preserves_asset_authority() {
        let path = AssetPath::parse("twin://moonbase/scenes/main.usda").into_owned();
        assert_eq!(
            source_relative_uri(&path, "textures/albedo.png").as_deref(),
            Some("twin://moonbase/textures/albedo.png")
        );

        let library = AssetPath::parse("scenes/main.usda").into_owned();
        assert_eq!(
            source_relative_uri(&library, "textures/albedo.png").as_deref(),
            Some("lunco://textures/albedo.png")
        );
    }

    #[test]
    fn source_relative_uri_normalizes_windows_source_paths() {
        let path = AssetPath::parse(r"twin://moonbase\scenes\main.usda").into_owned();
        assert_eq!(
            source_relative_uri(&path, r"textures\albedo.png").as_deref(),
            Some("twin://moonbase/textures/albedo.png")
        );
    }

    #[test]
    fn anchor_of_normalizes_platform_separators() {
        let path = AssetPath::parse(r"twin://moonbase\scenes\main.usda").into_owned();
        assert_eq!(anchor_of(&path), "twin://moonbase/scenes/main.usda");
    }

    #[test]
    fn web_transport_encodes_literal_filename_components_once() {
        assert_eq!(web_url("dem/site.tif"), "assets/dem/site.tif");
        assert_eq!(web_url("assets/dem/site.tif"), "assets/dem/site.tif");
        assert_eq!(web_url("lunco://dem/site.tif"), "assets/dem/site.tif");
        assert_eq!(web_url("https://h/x.tif"), "https://h/x.tif");
        assert_eq!(web_url("/abs/x.tif"), "/abs/x.tif");
        assert_eq!(web_url("twin://ep1/x.tif"), "twin://ep1/x.tif");
        assert_eq!(web_url("dem\\site.tif"), "assets/dem/site.tif");
        let relative = "dem/part # %20 ? 月.tif";
        let encoded = "assets/dem/part%20%23%20%2520%20%3F%20%E6%9C%88.tif";
        for reference in [
            relative.to_string(),
            format!("assets/{relative}"),
            format!("lunco://{relative}"),
        ] {
            assert_eq!(web_url(&reference), encoded);
        }
        // This is the same mapper supplied to the Bevy browser reader, after
        // the engine asset root has been joined to the logical path.
        assert_eq!(http_asset_path(&format!("assets/{relative}")), encoded);
        assert_eq!(web_url("/part # %.tif"), "/part%20%23%20%25.tif");
        assert_ne!(web_url("part%20one.tif"), web_url("part one.tif"));
        assert_eq!(
            web_url("https://h/part%20%23.tif?x=%25#view"),
            "https://h/part%20%23.tif?x=%25#view"
        );
        assert_eq!(
            web_url("HTTP://h/part%20.tif?q=a#b"),
            "HTTP://h/part%20.tif?q=a#b"
        );
        assert_eq!(
            web_url("twin://ep1/part # %.tif"),
            "twin://ep1/part # %.tif"
        );
    }
}
