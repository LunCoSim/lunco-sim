//! Pure SysML v2 source analysis for LunCoSim.
//!
//! The crate owns the boundary between authored `.sysml`/`.kerml` text and
//! the upstream parser/semantic model. It deliberately has no Bevy, storage,
//! renderer, or document-system dependency. Callers receive serializable
//! projections rather than owning the upstream model directly, so UI, tests,
//! and Rhai can share one stable read-side contract.

pub mod lint_facts;
mod unit_resolution;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};
use sysml_model::{ElementId, ElementKind, Role, Value};
use sysml_semantics::Workspace;
use sysml_syntax::{SyntaxKind, SyntaxNode, TextRange};

#[cfg(not(target_arch = "wasm32"))]
mod library_threads;

thread_local! {
    // `sysml_semantics::Workspace` owns rowan syntax nodes and is deliberately
    // !Send/!Sync, so the resolved library belongs to the thread that analyses.
    // `library_threads` bounds how many threads hold one.
    static STANDARD_LIBRARY: std::cell::RefCell<Option<Workspace>> = const { std::cell::RefCell::new(None) };
}

// Validation queries are often repeated by a single Rhai test (one lookup per
// SysML attribute). Keep the most recently resolved source set alive so those
// reads share one parser/resolver snapshot. The caller's revision remains part
// of the identity, but is not sufficient on its own: document generations and
// independently indexed Twins can legitimately reuse the same number. The
// content fingerprint closes that stale-snapshot hole without making callers
// serialize or retain a second source registry.
static LAST_ANALYSIS: OnceLock<Mutex<Option<(AnalysisCacheKey, Arc<SysmlAnalysis>)>>> =
    OnceLock::new();
static STANDARD_LIBRARY_FINGERPRINT: OnceLock<u64> = OnceLock::new();

const ANALYSIS_CACHE_FORMAT: u64 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AnalysisCacheKey {
    source_revision: u64,
    includes_stdlib: bool,
    source_fingerprint: u64,
}

/// A source file admitted to a semantic workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlFile {
    /// Caller-provided logical name. It is not read from the filesystem.
    pub name: String,
    /// UTF-8 source text.
    pub text: String,
}

/// Namespace for one source in an analyzed SysML content closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SysmlSourceNamespace {
    /// Source embedded in the pinned SysML standard-library dependency.
    StandardLibrary,
    /// Source admitted by the caller's project or document source set.
    Project,
}

/// Strong content identity for one exact SysML source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysmlSourceContent {
    /// Whether the source belongs to the embedded library or project input.
    pub namespace: SysmlSourceNamespace,
    /// Exact logical source name used by the analysis workspace.
    pub source_name: String,
    /// CIDv1 raw/SHA-256 address of the source's UTF-8 bytes.
    pub cid: lunco_hash::content::Cid,
}

/// Stable, content-addressed identity for the full source set represented by
/// a `SysmlAnalysis`, including the embedded standard library when enabled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SysmlContentClosure {
    /// All project and standard-library sources, sorted by namespace and name.
    pub sources: Vec<SysmlSourceContent>,
}

/// Why a SysML analysis cannot provide an unambiguous content closure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SysmlContentClosureError {
    /// Parser, resolution, or standard-library collision diagnostics remain.
    AnalysisHasDiagnostics,
    /// A represented source has no logical identity.
    EmptySourceName {
        /// Namespace containing the source.
        namespace: SysmlSourceNamespace,
    },
    /// Two represented sources have the same identity within one namespace.
    DuplicateSourceName {
        /// Namespace containing the duplicate sources.
        namespace: SysmlSourceNamespace,
        /// Shared logical name of the duplicate sources.
        source_name: String,
    },
}

impl std::fmt::Display for SysmlContentClosureError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AnalysisHasDiagnostics => formatter.write_str(
                "SysML analysis has parser, resolution, or standard-library collision diagnostics",
            ),
            Self::EmptySourceName { namespace } => {
                write!(
                    formatter,
                    "SysML {namespace:?} source has an empty logical name"
                )
            }
            Self::DuplicateSourceName {
                namespace,
                source_name,
            } => write!(
                formatter,
                "SysML {namespace:?} sources duplicate logical name `{source_name}`"
            ),
        }
    }
}

impl std::error::Error for SysmlContentClosureError {}

/// A compact, typed source location that can travel with a value or record.
///
/// Keeping provenance as a value object means Rhai and report consumers can
/// inspect the source without parsing a comment string or reconstructing a
/// location from a display-only diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlSourceRef {
    /// Logical source file containing the declaration.
    pub file: String,
    /// Inclusive-start byte offset.
    pub start: u32,
    /// Exclusive-end byte offset.
    pub end: u32,
    /// Source generation that produced the projection.
    pub revision: u64,
}

/// Identity of one semantic element inside one exact SysML source snapshot.
///
/// The upstream element index is only meaningful within its workspace. The
/// source revision and content fingerprint prevent a handle from one Twin or
/// document generation being mistaken for a coincidentally equal index in
/// another analysis.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct SysmlElementHandle {
    /// Caller-owned source generation.
    pub source_revision: u64,
    /// Content identity of the complete source set (including stdlib mode).
    pub source_fingerprint: u64,
    /// Upstream semantic model element index.
    pub element_id: u32,
}

/// Identity of a resolved SysML feature, including datum and parameter
/// features. Construction is restricted to semantic elements whose upstream
/// metamodel kind specializes `Feature`.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct SysmlFeatureHandle {
    /// Snapshot-scoped element identity of this feature.
    pub element: SysmlElementHandle,
}

/// Ordered feature identities for one resolved SysML navigation path.
/// Every segment belongs to the same immutable source snapshot.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub struct SysmlFeaturePath {
    features: Vec<SysmlFeatureHandle>,
}

impl<'de> Deserialize<'de> for SysmlFeaturePath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct FeaturePathData {
            features: Vec<SysmlFeatureHandle>,
        }

        let data = FeaturePathData::deserialize(deserializer)?;
        Self::new(data.features).ok_or_else(|| {
            serde::de::Error::custom(
                "SysML feature paths must be non-empty and stay within one source snapshot",
            )
        })
    }
}

impl SysmlFeaturePath {
    /// Construct a non-empty path whose segments all belong to one snapshot.
    pub fn new(features: Vec<SysmlFeatureHandle>) -> Option<Self> {
        let first = features.first()?.element;
        features
            .iter()
            .all(|feature| {
                feature.element.source_revision == first.source_revision
                    && feature.element.source_fingerprint == first.source_fingerprint
            })
            .then_some(Self { features })
    }

    /// Construct a path for one feature.
    pub fn single(feature: SysmlFeatureHandle) -> Self {
        Self {
            features: vec![feature],
        }
    }

    /// Append one feature from the same source snapshot.
    pub fn followed_by(&self, feature: SysmlFeatureHandle) -> Option<Self> {
        let first = self.features.first()?.element;
        if feature.element.source_revision != first.source_revision
            || feature.element.source_fingerprint != first.source_fingerprint
        {
            return None;
        }
        let mut features = self.features.clone();
        features.push(feature);
        Some(Self { features })
    }

    /// Ordered semantic feature segments.
    pub fn features(&self) -> &[SysmlFeatureHandle] {
        &self.features
    }

    /// The final feature selected by this path.
    pub fn target(&self) -> SysmlFeatureHandle {
        *self
            .features
            .last()
            .expect("SysmlFeaturePath construction rejects empty paths")
    }

    /// Whether every segment belongs to the requested immutable snapshot.
    pub fn belongs_to(&self, revision: u64, fingerprint: u64) -> bool {
        self.features.iter().all(|feature| {
            feature.element.source_revision == revision
                && feature.element.source_fingerprint == fingerprint
        })
    }
}

/// Executable standard-library operations recognized by the current
/// source-backed expression projection. The upstream function target remains
/// the authoritative semantic identity; this enum selects generic runtime
/// behavior without persisting a qualified-name string as a discriminator.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlStandardFunction {
    Abs,
    Min,
    Max,
    Sqrt,
    Floor,
    Round,
    Sum,
    Product,
    IsZero,
    IsUnit,
    Sin,
    Cos,
    Tan,
    Cot,
    ArcSin,
    ArcCos,
    ArcTan,
    Deg,
    Rad,
    Size,
    IsEmpty,
    NotEmpty,
    AllTrue,
    AnyTrue,
    ToStringBoolean,
    ToStringInteger,
    ToStringReal,
    ToStringString,
}

impl SysmlStandardFunction {
    pub const SUPPORTED: &'static [Self] = &[
        Self::Abs,
        Self::Min,
        Self::Max,
        Self::Sqrt,
        Self::Floor,
        Self::Round,
        Self::Sum,
        Self::Product,
        Self::IsZero,
        Self::IsUnit,
        Self::Sin,
        Self::Cos,
        Self::Tan,
        Self::Cot,
        Self::ArcSin,
        Self::ArcCos,
        Self::ArcTan,
        Self::Deg,
        Self::Rad,
        Self::Size,
        Self::IsEmpty,
        Self::NotEmpty,
        Self::AllTrue,
        Self::AnyTrue,
        Self::ToStringBoolean,
        Self::ToStringInteger,
        Self::ToStringReal,
        Self::ToStringString,
    ];

    pub fn standard_name(self) -> &'static str {
        match self {
            Self::Abs => "abs",
            Self::Min => "min",
            Self::Max => "max",
            Self::Sqrt => "sqrt",
            Self::Floor => "floor",
            Self::Round => "round",
            Self::Sum => "sum",
            Self::Product => "product",
            Self::IsZero => "isZero",
            Self::IsUnit => "isUnit",
            Self::Sin => "sin",
            Self::Cos => "cos",
            Self::Tan => "tan",
            Self::Cot => "cot",
            Self::ArcSin => "arcsin",
            Self::ArcCos => "arccos",
            Self::ArcTan => "arctan",
            Self::Deg => "deg",
            Self::Rad => "rad",
            Self::Size => "size",
            Self::IsEmpty => "isEmpty",
            Self::NotEmpty => "notEmpty",
            Self::AllTrue => "allTrue",
            Self::AnyTrue => "anyTrue",
            Self::ToStringBoolean
            | Self::ToStringInteger
            | Self::ToStringReal
            | Self::ToStringString => "ToString",
        }
    }

    pub fn qualified_name(self) -> Option<&'static str> {
        match self {
            Self::ToStringBoolean => Some("BooleanFunctions::ToString"),
            Self::ToStringInteger => Some("IntegerFunctions::ToString"),
            Self::ToStringReal => Some("RealFunctions::ToString"),
            Self::ToStringString => Some("StringFunctions::ToString"),
            _ => None,
        }
    }

    pub fn arity(self) -> usize {
        match self {
            Self::Min | Self::Max => 2,
            _ => 1,
        }
    }

    fn from_qualified_name(name: &str) -> Option<Self> {
        match name {
            "RealFunctions::abs" | "IntegerFunctions::abs" | "NumericalFunctions::abs" => {
                Some(Self::Abs)
            }
            "RealFunctions::min" | "IntegerFunctions::min" | "NumericalFunctions::min" => {
                Some(Self::Min)
            }
            "RealFunctions::max" | "IntegerFunctions::max" | "NumericalFunctions::max" => {
                Some(Self::Max)
            }
            "RealFunctions::sqrt" => Some(Self::Sqrt),
            "RealFunctions::floor" => Some(Self::Floor),
            "RealFunctions::round" => Some(Self::Round),
            "RealFunctions::sum" | "IntegerFunctions::sum" | "NumericalFunctions::sum" => {
                Some(Self::Sum)
            }
            "RealFunctions::product"
            | "IntegerFunctions::product"
            | "NumericalFunctions::product" => Some(Self::Product),
            "NumericalFunctions::isZero" => Some(Self::IsZero),
            "NumericalFunctions::isUnit" => Some(Self::IsUnit),
            "TrigFunctions::sin" => Some(Self::Sin),
            "TrigFunctions::cos" => Some(Self::Cos),
            "TrigFunctions::tan" => Some(Self::Tan),
            "TrigFunctions::cot" => Some(Self::Cot),
            "TrigFunctions::arcsin" => Some(Self::ArcSin),
            "TrigFunctions::arccos" => Some(Self::ArcCos),
            "TrigFunctions::arctan" => Some(Self::ArcTan),
            "TrigFunctions::deg" => Some(Self::Deg),
            "TrigFunctions::rad" => Some(Self::Rad),
            "SequenceFunctions::size" => Some(Self::Size),
            "SequenceFunctions::isEmpty" => Some(Self::IsEmpty),
            "SequenceFunctions::notEmpty" => Some(Self::NotEmpty),
            "ControlFunctions::allTrue" => Some(Self::AllTrue),
            "ControlFunctions::anyTrue" => Some(Self::AnyTrue),
            "BooleanFunctions::ToString" => Some(Self::ToStringBoolean),
            "IntegerFunctions::ToString" => Some(Self::ToStringInteger),
            "RealFunctions::ToString" => Some(Self::ToStringReal),
            "StringFunctions::ToString" => Some(Self::ToStringString),
            _ => None,
        }
    }
}

/// Standard-library constants that the expression bridge can evaluate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlStandardConstant {
    Pi,
}

impl SysmlStandardConstant {
    pub const SUPPORTED: &'static [Self] = &[Self::Pi];

    pub fn standard_name(self) -> &'static str {
        match self {
            Self::Pi => "pi",
        }
    }

    fn from_qualified_name(name: &str) -> Option<Self> {
        match name {
            "TrigFunctions::pi" => Some(Self::Pi),
            _ => None,
        }
    }
}

/// Snapshot-scoped identity of a resolved function target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlFunctionReference {
    pub element: SysmlElementHandle,
    pub standard_function: Option<SysmlStandardFunction>,
}

/// One invocation argument with its independently resolved formal parameter.
/// Keeping the binding beside its expression prevents parallel arrays from
/// drifting out of alignment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlInvocationArgument {
    pub parameter: Option<SysmlElementHandle>,
    pub value: SysmlExpression,
}

/// The category of a semantic diagnostic.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlDiagnosticKind {
    /// Parser could not read part of the source.
    Syntax,
    /// A written name did not resolve in scope.
    Name,
    /// A project root collides with a standard-library root package.
    Collision,
}

/// A normalized diagnostic with byte offsets into its source file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlDiagnostic {
    /// Logical source file containing the issue.
    pub file: String,
    /// Diagnostic category.
    pub kind: SysmlDiagnosticKind,
    /// Inclusive-start, exclusive-end byte range.
    pub start: u32,
    /// Inclusive-start, exclusive-end byte range.
    pub end: u32,
    /// Human-readable parser/resolver message.
    pub message: String,
}

/// A source-backed SysML element suitable for navigation and reports.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlElement {
    /// Snapshot-scoped semantic identity.
    #[serde(default)]
    pub handle: SysmlElementHandle,
    /// Snapshot-scoped immediate owner when the upstream model provides one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_handle: Option<SysmlElementHandle>,
    /// Feature identity when this metamodel element specializes `Feature`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature_handle: Option<SysmlFeatureHandle>,
    /// Stable index within the upstream semantic model snapshot.
    pub id: u32,
    /// Logical source file containing the declaration.
    pub file: String,
    /// Root-qualified name (`Package::Part`).
    pub qualified_name: String,
    /// Declared SysML short name, when the element has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
    /// Upstream metamodel kind (`PartDefinition`, `Requirement`, …).
    pub kind: String,
    /// Full declaration byte-range start.
    pub start: u32,
    /// Full declaration byte-range end.
    pub end: u32,
}

/// A successfully resolved source reference.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlReference {
    /// Logical source file containing the reference.
    pub file: String,
    /// Whole written-name byte-range start.
    pub start: u32,
    /// Whole written-name byte-range end.
    pub end: u32,
    /// Final name segment as written.
    pub name: String,
    /// Snapshot-scoped element that owns the reference expression.
    pub from: SysmlElementHandle,
    /// Immediate source element that owns the reference feature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_owner: Option<SysmlElementHandle>,
    /// Resolved snapshot-scoped target.
    pub target: SysmlElementHandle,
    /// Typed target when the reference resolves to a SysML feature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_feature: Option<SysmlFeatureHandle>,
}

/// One standard KerML/SysML relationship projected without losing its typed
/// reference properties.  The metamodel has many relationship subtypes
/// (specialization, typing, connection, flow, satisfy, verify, metadata, and
/// so on); keeping the standard kind plus named reference properties lets
/// Rust, Rhai, and Modelica adapters consume the same graph without inventing
/// a parallel string grammar for each domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlRelationship {
    /// Source-backed relationship element.
    pub element: SysmlElement,
    /// Standard metamodel reference properties and their resolved targets.
    pub properties: Vec<SysmlRelationshipProperty>,
}

/// A named relationship property such as `specific`, `general`, `source`,
/// `target`, `typedFeature`, or `verifiedRequirement`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlRelationshipProperty {
    /// Property name from the KerML/SysML metamodel.
    pub name: String,
    /// Resolved target elements, in authored/model order.
    pub targets: Vec<SysmlElementHandle>,
    /// Resolved feature endpoints, in authored/model order.
    pub feature_targets: Vec<SysmlFeatureHandle>,
}

/// A typed operator in the supported source-backed expression projection.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlExpressionOperator {
    Positive,
    Negative,
    Not,
    Add,
    Subtract,
    Multiply,
    Divide,
    Power,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    Implies,
    Equivalent,
}

impl SysmlExpressionOperator {
    /// Render only this typed operator in Modelica source. Relational
    /// equality is emitted as a Modelica equation by the Rhai lowering policy,
    /// not as an expression operator.
    pub fn modelica_symbol(self) -> Option<&'static str> {
        Some(match self {
            Self::Positive => "+",
            Self::Negative => "-",
            Self::Not => "not",
            Self::Add => "+",
            Self::Subtract => "-",
            Self::Multiply => "*",
            Self::Divide => "/",
            Self::Power => "^",
            Self::Equal => "==",
            Self::NotEqual => "<>",
            Self::Less => "<",
            Self::LessEqual => "<=",
            Self::Greater => ">",
            Self::GreaterEqual => ">=",
            Self::And => "and",
            Self::Or => "or",
            Self::Implies | Self::Equivalent => return None,
        })
    }
}

/// Typed shape of one parsed SysML/KerML expression node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlExpressionKind {
    FeatureReference,
    FeatureChain,
    StandardConstant,
    Invocation,
    Index,
    Collection,
    IntegerLiteral,
    RealLiteral,
    BooleanLiteral,
    StringLiteral,
    NullLiteral,
    Unary,
    Binary,
    Conditional,
    Group,
    Unsupported,
}

/// Parsed expression syntax that this bounded bridge recognizes but does not
/// yet lower to an executable typed node. This preserves a typed reason and
/// source span instead of leaking opaque authored expression text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlUnsupportedExpression {
    UnresolvedReference,
    NonFeatureReference,
    NonFunctionCall,
    Operator,
    Call,
    Collection,
    Index,
    Metadata,
    Arrow,
    OtherSyntax,
    InvalidLiteral,
}

/// A valid expression payload. Each variant owns its data and child topology,
/// so a literal cannot also carry a function/operator payload and fixed-arity
/// expressions cannot have an invalid operand count.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlExpressionData {
    FeatureReference(SysmlFeatureHandle),
    FeatureChain {
        prefix: Box<SysmlExpression>,
        target: SysmlFeatureHandle,
    },
    StandardConstant {
        feature: SysmlFeatureHandle,
        constant: SysmlStandardConstant,
    },
    Invocation {
        function: SysmlFunctionReference,
        arguments: Vec<SysmlInvocationArgument>,
    },
    Index {
        collection: Box<SysmlExpression>,
        index: Box<SysmlExpression>,
    },
    Collection(Vec<SysmlExpression>),
    IntegerLiteral(i64),
    RealLiteral(SysmlNumber),
    BooleanLiteral(bool),
    StringLiteral(String),
    NullLiteral,
    Unary {
        operator: SysmlExpressionOperator,
        operand: Box<SysmlExpression>,
    },
    Binary {
        operator: SysmlExpressionOperator,
        left: Box<SysmlExpression>,
        right: Box<SysmlExpression>,
    },
    Conditional {
        condition: Box<SysmlExpression>,
        when_true: Box<SysmlExpression>,
        when_false: Box<SysmlExpression>,
    },
    Group(Box<SysmlExpression>),
    Unsupported(SysmlUnsupportedExpression),
}

/// One typed, source-spanned expression node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlExpression {
    pub source: SysmlSourceRef,
    pub data: SysmlExpressionData,
}

impl SysmlExpression {
    pub fn kind(&self) -> SysmlExpressionKind {
        match &self.data {
            SysmlExpressionData::FeatureReference(_) => SysmlExpressionKind::FeatureReference,
            SysmlExpressionData::FeatureChain { .. } => SysmlExpressionKind::FeatureChain,
            SysmlExpressionData::StandardConstant { .. } => SysmlExpressionKind::StandardConstant,
            SysmlExpressionData::Invocation { .. } => SysmlExpressionKind::Invocation,
            SysmlExpressionData::Index { .. } => SysmlExpressionKind::Index,
            SysmlExpressionData::Collection(_) => SysmlExpressionKind::Collection,
            SysmlExpressionData::IntegerLiteral(_) => SysmlExpressionKind::IntegerLiteral,
            SysmlExpressionData::RealLiteral(_) => SysmlExpressionKind::RealLiteral,
            SysmlExpressionData::BooleanLiteral(_) => SysmlExpressionKind::BooleanLiteral,
            SysmlExpressionData::StringLiteral(_) => SysmlExpressionKind::StringLiteral,
            SysmlExpressionData::NullLiteral => SysmlExpressionKind::NullLiteral,
            SysmlExpressionData::Unary { .. } => SysmlExpressionKind::Unary,
            SysmlExpressionData::Binary { .. } => SysmlExpressionKind::Binary,
            SysmlExpressionData::Conditional { .. } => SysmlExpressionKind::Conditional,
            SysmlExpressionData::Group(_) => SysmlExpressionKind::Group,
            SysmlExpressionData::Unsupported(_) => SysmlExpressionKind::Unsupported,
        }
    }

    pub fn feature(&self) -> Option<SysmlFeatureHandle> {
        match &self.data {
            SysmlExpressionData::FeatureReference(feature)
            | SysmlExpressionData::StandardConstant { feature, .. } => Some(*feature),
            SysmlExpressionData::FeatureChain { target, .. } => Some(*target),
            _ => None,
        }
    }

    pub fn function(&self) -> Option<&SysmlFunctionReference> {
        match &self.data {
            SysmlExpressionData::Invocation { function, .. } => Some(function),
            _ => None,
        }
    }

    pub fn standard_constant(&self) -> Option<SysmlStandardConstant> {
        match &self.data {
            SysmlExpressionData::StandardConstant { constant, .. } => Some(*constant),
            _ => None,
        }
    }

    pub fn argument_parameters(&self) -> Vec<Option<SysmlElementHandle>> {
        match &self.data {
            SysmlExpressionData::Invocation { arguments, .. } => arguments
                .iter()
                .map(|argument| argument.parameter)
                .collect(),
            _ => Vec::new(),
        }
    }

    pub fn operator(&self) -> Option<SysmlExpressionOperator> {
        match &self.data {
            SysmlExpressionData::Unary { operator, .. }
            | SysmlExpressionData::Binary { operator, .. } => Some(*operator),
            _ => None,
        }
    }

    pub fn integer_value(&self) -> Option<i64> {
        match &self.data {
            SysmlExpressionData::IntegerLiteral(value) => Some(*value),
            _ => None,
        }
    }

    pub fn real_value(&self) -> Option<SysmlNumber> {
        match &self.data {
            SysmlExpressionData::RealLiteral(value) => Some(*value),
            _ => None,
        }
    }

    pub fn boolean_value(&self) -> Option<bool> {
        match &self.data {
            SysmlExpressionData::BooleanLiteral(value) => Some(*value),
            _ => None,
        }
    }

    pub fn string_value(&self) -> Option<&str> {
        match &self.data {
            SysmlExpressionData::StringLiteral(value) => Some(value),
            _ => None,
        }
    }

    pub fn unsupported(&self) -> Option<SysmlUnsupportedExpression> {
        match &self.data {
            SysmlExpressionData::Unsupported(reason) => Some(*reason),
            _ => None,
        }
    }

    pub fn children(&self) -> Vec<&SysmlExpression> {
        match &self.data {
            SysmlExpressionData::FeatureChain { prefix, .. } => vec![prefix],
            SysmlExpressionData::Invocation { arguments, .. } => {
                arguments.iter().map(|argument| &argument.value).collect()
            }
            SysmlExpressionData::Collection(arguments) => arguments.iter().collect(),
            SysmlExpressionData::Index { collection, index } => vec![collection, index],
            SysmlExpressionData::Unary { operand, .. } | SysmlExpressionData::Group(operand) => {
                vec![operand]
            }
            SysmlExpressionData::Binary { left, right, .. } => vec![left, right],
            SysmlExpressionData::Conditional {
                condition,
                when_true,
                when_false,
            } => vec![condition, when_true, when_false],
            _ => Vec::new(),
        }
    }
}

/// A value bound to a formal parameter of a constraint usage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlConstraintBinding {
    /// Formal parameter selected by the resolved KerML redefinition.
    pub formal_parameter: SysmlFeatureHandle,
    /// Authored actual argument expression.
    pub value: SysmlExpression,
    /// Source span of the value expression.
    pub source: SysmlSourceRef,
}

/// A source-backed constraint/assertion with typed expression statements.
/// Unsupported grammar remains explicit at a source location.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlConstraint {
    /// Source-backed constraint element.
    pub element: SysmlElement,
    /// Semantic declaration/usage kind from the upstream metamodel.
    #[serde(default)]
    pub kind: SysmlConstraintKind,
    /// Resolved predicate type for a constraint usage, when uniquely typed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<SysmlElementHandle>,
    /// Typed feature members declared by this constraint definition or usage.
    ///
    /// Constraint parameters are KerML features too; keeping them separate
    /// from ordinary attribute projections preserves their ownership and
    /// direction (`in`, `out`, `inout`) without making consumers reparse the
    /// declaration text.
    #[serde(default)]
    pub parameters: Vec<SysmlFeature>,
    /// Explicit usage-site values bound to formal parameters by standard
    /// feature redefinition relationships.
    #[serde(default)]
    pub bindings: Vec<SysmlConstraintBinding>,
    /// Parsed, resolved body expressions in authored order.
    #[serde(default)]
    pub expressions: Vec<SysmlExpression>,
}

/// Standard semantic kind of a projected constraint-like element.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlConstraintKind {
    #[default]
    Other,
    ConstraintDefinition,
    ConstraintUsage,
    AssertConstraintUsage,
    Invariant,
}

/// A finite numeric literal projected from SysML source.
///
/// The wrapper keeps the semantic snapshot comparable (`Eq`) while exposing
/// the native `f64` to language adapters.  Construction rejects non-finite
/// values, so requirement consumers never receive NaN or infinity.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SysmlNumber(f64);

impl SysmlNumber {
    /// Construct a numeric projection only for finite values.
    pub fn new(value: f64) -> Option<Self> {
        value.is_finite().then_some(Self(value))
    }

    /// Return the native floating-point value for a language adapter.
    pub fn as_f64(self) -> f64 {
        self.0
    }
}

impl PartialEq for SysmlNumber {
    fn eq(&self, other: &Self) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for SysmlNumber {}

/// The semantic category of a SysML/KerML type.
///
/// This is deliberately independent of the syntax spelling. User-defined
/// value types and standard-library geometry types can map to the same runtime
/// category without turning the source model into string conventions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlTypeCategory {
    Primitive,
    Quantity,
    Enumeration,
    Structured,
    Collection,
    Part,
    Item,
    Port,
    Reference,
    Unknown,
}

/// Identity of a resolved SysML type in one immutable source snapshot.
///
/// `element` is authoritative for comparisons and joins. The qualified name
/// is display/source-navigation metadata; consumers must not use it as the
/// semantic identity of the type.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SysmlTypeRef {
    pub element: SysmlElementHandle,
    #[serde(default)]
    pub qualified_name: String,
}

impl PartialEq for SysmlTypeRef {
    fn eq(&self, other: &Self) -> bool {
        self.element == other.element
    }
}

impl Eq for SysmlTypeRef {}

impl Hash for SysmlTypeRef {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.element.hash(state);
    }
}

#[derive(Clone, Debug)]
struct ResolvedSysmlType {
    type_ref: SysmlTypeRef,
    category: SysmlTypeCategory,
    primitive: Option<SysmlPrimitiveType>,
    quantity_kind: Option<SysmlTypeRef>,
}

/// Kernel scalar types that have a direct Rust/Modelica representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlPrimitiveType {
    Boolean,
    Integer,
    Rational,
    Real,
    Complex,
    String,
}

/// Direction of a constraint/action feature member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlFeatureDirection {
    In,
    Out,
    InOut,
    None,
}

/// The collection cardinality and collection semantics of a feature.
///
/// SysML multiplicity is more expressive than a Rust `Vec<T>`: it constrains
/// cardinality and also carries ordering/uniqueness semantics.  Keeping it
/// explicit prevents `Real[3]` from being mistaken for a geometric Vec3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlMultiplicity {
    pub lower: usize,
    pub upper: Option<usize>,
    pub ordered: bool,
    pub unique: bool,
}

impl SysmlMultiplicity {
    pub const fn one() -> Self {
        Self {
            lower: 1,
            upper: Some(1),
            ordered: false,
            unique: true,
        }
    }

    pub const fn fixed(size: usize) -> Self {
        Self {
            lower: size,
            upper: Some(size),
            ordered: true,
            unique: false,
        }
    }

    pub fn is_collection(self) -> bool {
        self.upper != Some(1) || self.lower != 1
    }
}

/// Modelica's type vocabulary for the subset that can cross the existing
/// experiment/solver parameter boundary without inventing a second value
/// encoding.  Structured values remain typed in the SysML/Rhai side and are
/// lowered to Modelica records or arrays by the owning adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlModelicaType {
    Real,
    Integer,
    Boolean,
    String,
    Enumeration,
    RealArray,
    IntegerArray,
    BooleanArray,
    StringArray,
    Structured,
    Unsupported,
}

/// The declared SysML value type for an attribute.
///
/// `type_name` remains available on `SysmlAttribute` as lossless authored
/// text, but consumers that need to make decisions must use this structured
/// projection. Fixed collection dimensions are represented natively instead
/// of being inferred by splitting a string initializer.  The semantic fields
/// below are intentionally small and stable: they are the common contract for
/// SysML, Rhai, Modelica adapters, and requirement verification.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlType {
    /// Scalar SysML type name, for example `Real` or `String`.
    pub base: String,
    /// Fixed collection dimensions in declaration order, for example
    /// `Real[2][3]` becomes `[2, 3]`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dimensions: Vec<usize>,
    /// Resolved semantic category.
    #[serde(default = "default_type_category")]
    pub category: SysmlTypeCategory,
    /// Semantic category of one value before applying collection cardinality.
    #[serde(default = "default_type_category")]
    pub value_category: SysmlTypeCategory,
    /// Type element selected by semantic name resolution, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_type: Option<SysmlTypeRef>,
    /// Kernel primitive, when the type is one of the scalar data types.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub primitive: Option<SysmlPrimitiveType>,
    /// Feature cardinality and collection semantics.
    #[serde(default = "SysmlMultiplicity::one")]
    pub multiplicity: SysmlMultiplicity,
    /// Most-specific standard scalar/vector/tensor quantity-value type in the
    /// resolved inheritance chain, when the declared type has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_kind: Option<SysmlTypeRef>,
}

impl SysmlType {
    /// Parse the fixed-cardinality type syntax used by Twin requirements.
    pub fn parse(source: &str) -> Option<Self> {
        Self::parse_with_catalog(source, &BTreeMap::new())
    }

    /// Parse a type while using the resolved project element kinds to classify
    /// user-defined parts, items, ports, and enumerations.
    pub fn parse_with_catalog(
        source: &str,
        known_types: &BTreeMap<String, SysmlTypeCategory>,
    ) -> Option<Self> {
        let mut rest = source.trim();
        let base_end = rest.find('[').unwrap_or(rest.len());
        let base = rest[..base_end].trim();
        if base.is_empty() {
            return None;
        }
        rest = &rest[base_end..];
        let mut dimensions = Vec::new();
        let mut multiplicity = SysmlMultiplicity::one();
        while !rest.is_empty() {
            let close = rest.strip_prefix('[')?.find(']')? + 1;
            let bound = rest[1..close].trim();
            if let Ok(size) = bound.parse::<usize>() {
                dimensions.push(size);
                multiplicity = SysmlMultiplicity::fixed(size);
            } else {
                multiplicity = parse_multiplicity(bound)?;
            }
            rest = &rest[close + 1..];
        }

        let short_base = base.rsplit("::").next().unwrap_or(base);
        let primitive = primitive_type(short_base);
        let value_category = known_types
            .get(base)
            .or_else(|| known_types.get(short_base))
            .copied()
            .unwrap_or_else(|| inferred_category(short_base, primitive));
        let category = if !dimensions.is_empty() || multiplicity.is_collection() {
            SysmlTypeCategory::Collection
        } else {
            value_category
        };
        Some(Self {
            base: base.to_owned(),
            dimensions,
            category,
            value_category,
            resolved_type: None,
            primitive,
            multiplicity,
            quantity_kind: None,
        })
    }

    fn apply_resolved_type(&mut self, resolved: &ResolvedSysmlType) {
        self.resolved_type = Some(resolved.type_ref.clone());
        self.value_category = resolved.category;
        self.primitive = resolved.primitive;
        self.category = if !self.dimensions.is_empty() || self.multiplicity.is_collection() {
            SysmlTypeCategory::Collection
        } else {
            resolved.category
        };
        self.quantity_kind = resolved.quantity_kind.clone();
    }

    pub fn modelica_type(&self) -> SysmlModelicaType {
        if !self.dimensions.is_empty() || self.multiplicity.is_collection() {
            return match self.primitive {
                Some(SysmlPrimitiveType::Real)
                    if self.value_category == SysmlTypeCategory::Primitive
                        || self.value_category == SysmlTypeCategory::Collection =>
                {
                    SysmlModelicaType::RealArray
                }
                Some(SysmlPrimitiveType::Integer) => SysmlModelicaType::IntegerArray,
                Some(SysmlPrimitiveType::Boolean) => SysmlModelicaType::BooleanArray,
                Some(SysmlPrimitiveType::String) => SysmlModelicaType::StringArray,
                None if self.value_category == SysmlTypeCategory::Quantity => {
                    SysmlModelicaType::RealArray
                }
                _ => SysmlModelicaType::Unsupported,
            };
        }
        match self.value_category {
            SysmlTypeCategory::Quantity => SysmlModelicaType::Real,
            SysmlTypeCategory::Enumeration => SysmlModelicaType::Enumeration,
            SysmlTypeCategory::Structured => SysmlModelicaType::Structured,
            _ => match self.primitive {
                Some(SysmlPrimitiveType::Real) => SysmlModelicaType::Real,
                Some(SysmlPrimitiveType::Integer) => SysmlModelicaType::Integer,
                Some(SysmlPrimitiveType::Boolean) => SysmlModelicaType::Boolean,
                Some(SysmlPrimitiveType::String) => SysmlModelicaType::String,
                _ => SysmlModelicaType::Unsupported,
            },
        }
    }
}

fn is_structured_type_name(name: &str) -> bool {
    matches!(
        name.rsplit("::").next().unwrap_or(name),
        "Vec2"
            | "Vec3"
            | "VectorValue"
            | "NumericalVectorValue"
            | "CartesianVectorValue"
            | "ThreeVectorValue"
            | "CartesianTwoVectorValue"
            | "CartesianThreeVectorValue"
            | "Direction"
            | "Quaternion"
            | "Quat"
            | "Transform"
            | "Dimensions"
            | "Bounds"
    )
}

fn default_type_category() -> SysmlTypeCategory {
    SysmlTypeCategory::Unknown
}

fn primitive_type(name: &str) -> Option<SysmlPrimitiveType> {
    Some(match name {
        "Boolean" => SysmlPrimitiveType::Boolean,
        "Integer" | "Natural" => SysmlPrimitiveType::Integer,
        "Rational" => SysmlPrimitiveType::Rational,
        "Real" => SysmlPrimitiveType::Real,
        "Complex" => SysmlPrimitiveType::Complex,
        "String" => SysmlPrimitiveType::String,
        _ => return None,
    })
}

fn inferred_category(name: &str, primitive: Option<SysmlPrimitiveType>) -> SysmlTypeCategory {
    if primitive.is_some() {
        return SysmlTypeCategory::Primitive;
    }
    if is_structured_type_name(name) {
        return SysmlTypeCategory::Structured;
    }
    SysmlTypeCategory::Unknown
}

fn parse_multiplicity(source: &str) -> Option<SysmlMultiplicity> {
    let (lower, upper) = source.split_once("..")?;
    let lower = lower.trim().parse().ok()?;
    let upper = match upper.trim() {
        "*" => None,
        value => Some(value.parse().ok()?),
    };
    Some(SysmlMultiplicity {
        lower,
        upper,
        ordered: false,
        unique: true,
    })
}

/// Literal categories are typed for adapters; `SysmlLiteral::kind` remains as
/// a compatibility spelling for existing reports and scripts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlLiteralKind {
    Integer,
    Real,
    Boolean,
    String,
    Quantity,
    Collection,
    Expression,
}

impl SysmlLiteralKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Integer => "integer",
            Self::Real => "real",
            Self::Boolean => "boolean",
            Self::String => "string",
            Self::Quantity => "quantity",
            Self::Collection => "vector",
            Self::Expression => "expression",
        }
    }
}

/// A source quantity literal with its authored unit spelling.
///
/// `unit_symbol` is lexical source data, not a resolved engineering unit or
/// dimensional identity. Consumers must resolve it before numeric use.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlQuantityValue {
    pub value: SysmlNumber,
    /// Authored unit suffix, when the source literal contains one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_symbol: Option<String>,
    /// Resolved SysML measurement-unit feature, when the source snapshot
    /// resolves the authored suffix to a typed measurement reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_reference: Option<SysmlMeasurementReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_kind: Option<SysmlTypeRef>,
}

/// A resolved SysML measurement unit selected by a quantity literal.
///
/// `feature` is the semantic identity of the unit usage. The qualified name
/// and declared type support navigation and downstream unit-definition
/// projection; neither is used as identity.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SysmlMeasurementReference {
    pub feature: SysmlFeatureHandle,
    pub qualified_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub short_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_type: Option<SysmlTypeRef>,
    /// Resolved linear unit definition projected from the standard SysML
    /// measurement-unit semantics. Measurement scales that need an affine or
    /// nonlinear mapping do not populate this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_definition: Option<SysmlUnitDefinition>,
}

/// SI conversion semantics resolved from a SysML `MeasurementUnit`.
///
/// The source feature handle remains the unit's identity; this record carries
/// only the generic dimension and affine conversion needed by engineering
/// values. `offset_to_si` is zero for SysML `MeasurementUnit` definitions,
/// whose standard conversion contract is linear.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlUnitDefinition {
    /// SI base exponents in length, mass, time, current, temperature, amount,
    /// and luminous-intensity order.
    pub dimension: [i8; 7],
    /// Multiplicative conversion from the authored unit to coherent SI.
    pub scale_to_si: SysmlNumber,
    /// Additive conversion to coherent SI.
    pub offset_to_si: SysmlNumber,
    /// Whether the SysML unit-conversion scale is declared exact.
    #[serde(default)]
    pub scale_is_exact: bool,
}

impl PartialEq for SysmlMeasurementReference {
    fn eq(&self, other: &Self) -> bool {
        self.feature == other.feature
    }
}

impl Eq for SysmlMeasurementReference {}

impl Hash for SysmlMeasurementReference {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.feature.hash(state);
    }
}

/// A typed enumeration literal.  The literal name is intentionally not
/// represented as an unqualified free-form attribute string in the semantic
/// projection; the declaring type travels with it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlEnumValue {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_ref: Option<SysmlTypeRef>,
    pub literal: String,
}

/// A literal value written on a SysML attribute.
///
/// The semantic model keeps the authored expression text.  This projection
/// preserves that text and classifies simple literals. Resolved, finite unitless
/// numeric constants also carry a native projection through the shared semantic
/// unit-factor evaluator. Other expressions remain opaque; no domain program
/// executes here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlLiteral {
    /// Authored expression, without the trailing semicolon.
    pub literal: String,
    /// `integer`, `real`, `boolean`, `string`, `vector`, or `expression`.
    pub kind: String,
    /// Structured literal classification for typed adapters.
    #[serde(default = "default_literal_kind")]
    pub literal_kind: SysmlLiteralKind,
    /// Canonical numeric text for a literal or resolved numeric constant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<String>,
    /// Validated native numeric projection for literals or numeric constants.
    /// The authored text above remains the lossless source-of-truth value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number_value: Option<SysmlNumber>,
    /// Exact integer projection when the literal is an Integer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integer_value: Option<i64>,
    /// Boolean projection when the literal is a Boolean.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boolean_value: Option<bool>,
    /// Unquoted string projection when the literal is a String.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub string_value: Option<String>,
    /// Authored unit suffix, for example `m`; this is source spelling only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_symbol: Option<String>,
    /// Resolved semantic unit reference for a unit-bearing quantity literal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement_reference: Option<SysmlMeasurementReference>,
    /// Nested values when the initializer is a literal vector/tuple.
    ///
    /// This is deliberately a recursive lossless projection rather than a
    /// `Vec<f64>`: SysML collections may contain strings, booleans, nested
    /// vectors, or expressions, and the authored literal remains the source
    /// of truth for values that we do not evaluate at this boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<SysmlLiteral>>,
}

/// A typed SysML value suitable for crossing into Rhai or a Modelica adapter.
///
/// Nonconstant expressions remain opaque until an owning execution language evaluates
/// them. The AST owns source fidelity, type shape, and bounded numeric constants;
/// Rhai/Modelica own domain-specific execution semantics.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlValue {
    Integer(i64),
    Real(SysmlNumber),
    Boolean(bool),
    String(String),
    Quantity(SysmlQuantityValue),
    Enumeration(SysmlEnumValue),
    Collection(Vec<SysmlValue>),
    Expression(String),
}

impl SysmlLiteral {
    /// Lower literals and resolved numeric constants to the typed value algebra.
    pub fn typed_value(&self) -> Option<SysmlValue> {
        if let Some(elements) = &self.elements {
            return Some(SysmlValue::Collection(
                elements
                    .iter()
                    .map(Self::typed_value)
                    .collect::<Option<Vec<_>>>()?,
            ));
        }
        if let (Some(value), Some(unit_symbol)) = (self.number_value, self.unit_symbol.as_ref()) {
            return Some(SysmlValue::Quantity(SysmlQuantityValue {
                value,
                unit_symbol: Some(unit_symbol.clone()),
                measurement_reference: self.measurement_reference.clone(),
                quantity_kind: None,
            }));
        }
        if let Some(value) = self.integer_value {
            return Some(SysmlValue::Integer(value));
        }
        if let Some(value) = self.number_value {
            return Some(SysmlValue::Real(value));
        }
        if let Some(value) = self.boolean_value {
            return Some(SysmlValue::Boolean(value));
        }
        if let Some(value) = &self.string_value {
            return Some(SysmlValue::String(value.clone()));
        }
        Some(SysmlValue::Expression(self.literal.clone()))
    }
}

fn default_literal_kind() -> SysmlLiteralKind {
    SysmlLiteralKind::Expression
}

/// An authored SysML attribute with its source span and owning element.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlAttribute {
    /// Snapshot-scoped identity of this datum/parameter feature.
    #[serde(default)]
    pub handle: SysmlFeatureHandle,
    /// Snapshot-scoped owning element when the owner is in the source set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_handle: Option<SysmlElementHandle>,
    /// Qualified owner (`Package::Part`).
    pub owner: String,
    /// Attribute name.
    pub name: String,
    /// Qualified attribute name (`Package::Part::mass`).
    pub qualified_name: String,
    /// Declared type text, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Parsed declared type, including fixed collection cardinality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_type: Option<SysmlType>,
    /// Authored literal, if the attribute has an initializer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<SysmlLiteral>,
    /// Logical source file.
    pub file: String,
    /// Declaration byte-range start.
    pub start: u32,
    /// Declaration byte-range end.
    pub end: u32,
}

/// A typed KerML feature member that is not an ordinary attribute projection,
/// for example a constraint parameter (`in p : Real`) or an action parameter.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlFeature {
    /// Snapshot-scoped feature identity.
    pub handle: SysmlFeatureHandle,
    /// Snapshot-scoped owning element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_handle: Option<SysmlElementHandle>,
    /// Qualified owner (`Package::Constraint`).
    pub owner: String,
    /// Feature direction in the authored membership.
    pub direction: SysmlFeatureDirection,
    /// Feature name.
    pub name: String,
    /// Qualified feature name.
    pub qualified_name: String,
    /// Declared type spelling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Resolved declared type and multiplicity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_type: Option<SysmlType>,
    /// Logical source file.
    pub file: String,
    /// Declaration byte-range start.
    pub start: u32,
    /// Declaration byte-range end.
    pub end: u32,
}

impl SysmlAttribute {
    /// Return the attribute's typed source identity for the requested source
    /// generation.
    pub fn source_ref(&self, revision: u64) -> SysmlSourceRef {
        SysmlSourceRef {
            file: self.file.clone(),
            start: self.start,
            end: self.end,
            revision,
        }
    }
}

/// A source-backed structured record assembled from attributes owned by one
/// SysML element.  It is the native bridge shape for component specifications
/// such as a lander body, rail, tank, or solar-array mount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlRecord {
    /// Qualified owner/type name.
    pub type_name: String,
    /// Attributes in authored source order.
    pub fields: Vec<SysmlAttribute>,
    /// Span covering the record's authored fields.
    pub source: SysmlSourceRef,
}

/// A subject declared on a requirement or verification case.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlSubject {
    /// Local subject name.
    pub name: String,
    /// Declared subject type, if present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
}

/// A required or assumed constraint formally owned by a requirement.
///
/// `usage` is the constraint feature in the requirement context. When that
/// feature is typed by a reusable constraint definition, `definition` names
/// that definition. Keeping both identities preserves SysML membership while
/// allowing consumers to compile the reusable definition with provider data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlRequirementConstraint {
    /// Standard SysML requirement-constraint membership role.
    pub kind: SysmlRequirementConstraintKind,
    /// Contextual constraint usage owned by the requirement membership.
    pub usage: SysmlElement,
    /// Reusable definition typed by the usage, if one is declared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub definition: Option<SysmlElement>,
}

/// The standard membership role of a constraint owned by a requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SysmlRequirementConstraintKind {
    #[serde(rename = "require")]
    Require,
    #[serde(rename = "assume")]
    Assume,
}

impl SysmlRequirementConstraintKind {
    /// Stable authored-role label for language adapters and reports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Require => "require",
            Self::Assume => "assume",
        }
    }
}

/// A structured requirement declaration or usage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlRequirementRecord {
    /// Source-backed requirement element.
    pub element: SysmlElement,
    /// Documentation blocks owned by the requirement.
    pub documentation: Vec<String>,
    /// Declared subjects.
    pub subjects: Vec<SysmlSubject>,
    /// Attributes declared inside this requirement.
    pub attributes: Vec<SysmlAttribute>,
    /// Required and assumed constraint memberships, including inherited
    /// memberships from a requirement definition used by this requirement.
    #[serde(default)]
    pub constraints: Vec<SysmlRequirementConstraint>,
    /// Qualified or written requirements named by `verify` memberships.
    pub verifies: Vec<String>,
    /// Written satisfaction targets, when present.
    pub satisfies: Vec<String>,
    /// Written realization targets, when present.
    pub realizations: Vec<String>,
}

/// A structured verification case declaration or usage.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlVerificationRecord {
    /// Source-backed verification element.
    pub element: SysmlElement,
    /// Documentation blocks owned by the verification case.
    pub documentation: Vec<String>,
    /// Declared subjects.
    pub subjects: Vec<SysmlSubject>,
    /// Requirements named by `verify` memberships.
    pub verifies: Vec<String>,
    /// Resolved requirement-usage targets of the `verify` memberships.
    ///
    /// These handles belong to the same immutable source snapshot as
    /// `element`; consumers should use them for coverage decisions and keep
    /// `verifies` for authored-name display and diagnostics.
    #[serde(default)]
    pub verified_requirements: Vec<SysmlElementHandle>,
    /// Written realization targets, when present.
    pub realizations: Vec<String>,
}

/// The immutable, serializable projection of one resolved SysML workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SysmlAnalysis {
    files: Vec<SysmlFile>,
    diagnostics: Vec<SysmlDiagnostic>,
    elements: Vec<SysmlElement>,
    references: Vec<SysmlReference>,
    relationships: Vec<SysmlRelationship>,
    constraints: Vec<SysmlConstraint>,
    attributes: Vec<SysmlAttribute>,
    records: Vec<SysmlRecord>,
    requirements: Vec<SysmlRequirementRecord>,
    verifications: Vec<SysmlVerificationRecord>,
    source_revision: u64,
    source_fingerprint: u64,
    includes_stdlib: bool,
}

impl SysmlAnalysis {
    /// Build an analysis with the embedded OMG standard library.
    pub fn from_files<I, N, T>(files: I) -> Self
    where
        I: IntoIterator<Item = (N, T)>,
        N: Into<String>,
        T: Into<String>,
    {
        Self::build(files, true, 0)
    }

    /// Build an analysis without loading the embedded standard library.
    ///
    /// This is useful for small parser-only fixtures; production Twin
    /// documents should use [`Self::from_files`] so standard SysML names
    /// resolve consistently.
    pub fn from_files_without_stdlib<I, N, T>(files: I) -> Self
    where
        I: IntoIterator<Item = (N, T)>,
        N: Into<String>,
        T: Into<String>,
    {
        Self::build(files, false, 0)
    }

    /// Build an analysis and stamp it with the caller's source generation.
    pub fn build<I, N, T>(files: I, includes_stdlib: bool, source_revision: u64) -> Self
    where
        I: IntoIterator<Item = (N, T)>,
        N: Into<String>,
        T: Into<String>,
    {
        let files: Vec<SysmlFile> = files
            .into_iter()
            .map(|(name, text)| SysmlFile {
                name: name.into(),
                text: text.into(),
            })
            .collect();
        // A browser worker is one thread and analyses on it.
        #[cfg(not(target_arch = "wasm32"))]
        if includes_stdlib {
            return library_threads::run(move || Self::resolve(files, true, source_revision));
        }
        Self::resolve(files, includes_stdlib, source_revision)
    }

    fn resolve(files: Vec<SysmlFile>, includes_stdlib: bool, source_revision: u64) -> Self {
        let source_fingerprint = source_fingerprint_sysml(&files, includes_stdlib);
        // The official library is immutable data. Parse and resolve it once,
        // then clone the upstream semantic workspace for each source-set
        // snapshot. This keeps keystroke edits proportional to project size
        // instead of reparsing ~94 library files on every generation.
        let mut workspace = if includes_stdlib {
            standard_library_workspace()
        } else {
            Workspace::new()
        };
        let mut project_indices = Vec::with_capacity(files.len());
        for file in &files {
            project_indices.push(workspace.add_file(file.name.clone(), &file.text));
        }
        if !project_indices.is_empty() {
            workspace.resolve_reached(&project_indices);
        }

        let findings = workspace.findings(&project_indices);
        let mut diagnostics = Vec::new();
        diagnostics.extend(findings.syntax.into_iter().map(|finding| {
            diagnostic_from_finding(
                &workspace,
                finding.file,
                finding.range,
                finding.what,
                SysmlDiagnosticKind::Syntax,
            )
        }));
        diagnostics.extend(findings.names.into_iter().map(|finding| {
            diagnostic_from_finding(
                &workspace,
                finding.file,
                finding.range,
                format!("unresolved name `{}`", finding.what),
                SysmlDiagnosticKind::Name,
            )
        }));
        diagnostics.extend(findings.collisions.into_iter().map(|finding| {
            diagnostic_from_finding(
                &workspace,
                finding.file,
                finding.range,
                finding.what,
                SysmlDiagnosticKind::Collision,
            )
        }));

        let mut elements = Vec::new();
        for &file_idx in &project_indices {
            let file_name = workspace.file_name(file_idx).to_string();
            for &id in workspace.file_elements(file_idx) {
                let Some((range, _name_range)) = workspace.element_ranges(id) else {
                    continue;
                };
                let kind = workspace.model().kind(id);
                let handle = SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: id.index() as u32,
                };
                let owner_handle = workspace.model().owner(id).map(|owner| SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: owner.index() as u32,
                });
                elements.push(SysmlElement {
                    handle,
                    owner_handle,
                    feature_handle: kind
                        .is_a(ElementKind::Feature)
                        .then_some(SysmlFeatureHandle { element: handle }),
                    id: id.index() as u32,
                    file: file_name.clone(),
                    qualified_name: workspace.qualified_name_of(id),
                    short_name: workspace.model().declared_short_name(id).map(str::to_owned),
                    kind: workspace.model().kind(id).name().to_string(),
                    start: u32::from(range.start()),
                    end: u32::from(range.end()),
                });
            }
        }

        let mut references = Vec::new();
        for reference in workspace.references() {
            if !project_indices.contains(&reference.file) {
                continue;
            }
            let source_text = workspace
                .file_parse(reference.file)
                .syntax()
                .text()
                .to_string();
            references.push(SysmlReference {
                file: workspace.file_name(reference.file).to_string(),
                start: u32::from(reference.range.start()),
                end: u32::from(reference.range.end()),
                name: source_text
                    .get(
                        usize::from(reference.name_range.start())
                            ..usize::from(reference.name_range.end()),
                    )
                    .unwrap_or_default()
                    .to_string(),
                from: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: reference.from.index() as u32,
                },
                from_owner: workspace.model().owner(reference.from).map(|owner| {
                    SysmlElementHandle {
                        source_revision,
                        source_fingerprint,
                        element_id: owner.index() as u32,
                    }
                }),
                target: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: reference.target.index() as u32,
                },
                target_feature: workspace
                    .model()
                    .kind(reference.target)
                    .is_a(ElementKind::Feature)
                    .then_some(SysmlFeatureHandle {
                        element: SysmlElementHandle {
                            source_revision,
                            source_fingerprint,
                            element_id: reference.target.index() as u32,
                        },
                    }),
            });
        }

        let type_catalog = type_catalog(&elements);
        let relationships = project_relationships(
            &workspace,
            &elements,
            &project_indices,
            source_revision,
            source_fingerprint,
        );
        let constraints = project_constraints(
            &mut workspace,
            &files,
            &elements,
            &project_indices,
            &type_catalog,
            source_revision,
            source_fingerprint,
        );
        let attributes = project_attributes(
            &mut workspace,
            &files,
            &elements,
            &type_catalog,
            source_revision,
            source_fingerprint,
        );
        let records = project_records(&attributes, source_revision);
        let requirements =
            project_requirements(&workspace, &project_indices, &files, &elements, &attributes);
        let verifications = project_verifications(
            &workspace,
            &project_indices,
            &files,
            &elements,
            source_revision,
            source_fingerprint,
        );

        Self {
            files,
            diagnostics,
            elements,
            references,
            relationships,
            constraints,
            attributes,
            records,
            requirements,
            verifications,
            source_revision,
            source_fingerprint,
            includes_stdlib,
        }
    }

    /// Build or reuse the most recently requested immutable analysis snapshot.
    ///
    /// This is a deliberately bounded one-entry cache for read-heavy API
    /// consumers such as Rhai. It avoids reparsing a Twin's full source set
    /// when a test asks for several attributes in one tick, while preserving
    /// the normal explicit [`Self::build`] path for documents and workers.
    pub fn build_cached<I, N, T>(files: I, includes_stdlib: bool, source_revision: u64) -> Arc<Self>
    where
        I: IntoIterator<Item = (N, T)>,
        N: Into<String>,
        T: Into<String>,
    {
        let files: Vec<(String, String)> = files
            .into_iter()
            .map(|(name, text)| (name.into(), text.into()))
            .collect();
        let key = AnalysisCacheKey {
            source_revision,
            includes_stdlib,
            source_fingerprint: source_fingerprint(&files, includes_stdlib),
        };
        if source_revision != 0 {
            let cache = LAST_ANALYSIS.get_or_init(|| Mutex::new(None));
            if let Some((cached_key, analysis)) = cache
                .lock()
                .expect("SysML analysis cache mutex poisoned")
                .as_ref()
            {
                if *cached_key == key {
                    return Arc::clone(analysis);
                }
            }
        }
        let analysis = Arc::new(Self::build(files, includes_stdlib, source_revision));
        if source_revision != 0 {
            let cache = LAST_ANALYSIS.get_or_init(|| Mutex::new(None));
            *cache.lock().expect("SysML analysis cache mutex poisoned") =
                Some((key, Arc::clone(&analysis)));
        }
        analysis
    }

    /// Files represented by this snapshot.
    pub fn files(&self) -> &[SysmlFile] {
        &self.files
    }

    /// Freeze the exact project and embedded-library sources represented by
    /// this resolved analysis as stable per-file content identities.
    ///
    /// The source set is sorted by namespace and logical name. Existing
    /// diagnostics, empty names, and duplicate names fail closed because they
    /// cannot identify one valid, complete analysis closure.
    pub fn content_closure(&self) -> Result<SysmlContentClosure, SysmlContentClosureError> {
        let mut sources = Vec::with_capacity(
            self.files.len()
                + if self.includes_stdlib {
                    sysml_stdlib::FILES.len()
                } else {
                    0
                },
        );

        if self.includes_stdlib {
            sources.extend(
                sysml_stdlib::FILES
                    .iter()
                    .map(|(name, text)| SysmlSourceContent {
                        namespace: SysmlSourceNamespace::StandardLibrary,
                        source_name: (*name).to_owned(),
                        cid: lunco_hash::content::cid(text.as_bytes()),
                    }),
            );
        }
        sources.extend(self.files.iter().map(|file| SysmlSourceContent {
            namespace: SysmlSourceNamespace::Project,
            source_name: file.name.clone(),
            cid: lunco_hash::content::cid(file.text.as_bytes()),
        }));
        sources.sort_unstable_by(|left, right| {
            (left.namespace, left.source_name.as_str())
                .cmp(&(right.namespace, right.source_name.as_str()))
        });

        for source in &sources {
            if source.source_name.is_empty() {
                return Err(SysmlContentClosureError::EmptySourceName {
                    namespace: source.namespace,
                });
            }
        }
        for pair in sources.windows(2) {
            if pair[0].namespace == pair[1].namespace && pair[0].source_name == pair[1].source_name
            {
                return Err(SysmlContentClosureError::DuplicateSourceName {
                    namespace: pair[0].namespace,
                    source_name: pair[0].source_name.clone(),
                });
            }
        }
        if !self.diagnostics.is_empty() {
            return Err(SysmlContentClosureError::AnalysisHasDiagnostics);
        }

        Ok(SysmlContentClosure { sources })
    }

    /// Normalized semantic diagnostics for project files.
    pub fn diagnostics(&self) -> &[SysmlDiagnostic] {
        &self.diagnostics
    }

    /// Source-backed elements in project files.
    pub fn elements(&self) -> &[SysmlElement] {
        &self.elements
    }

    /// Successfully resolved source references in project files.
    pub fn references(&self) -> &[SysmlReference] {
        &self.references
    }

    /// Standard KerML/SysML relationships in the project source set.
    pub fn relationships(&self) -> &[SysmlRelationship] {
        &self.relationships
    }

    /// Constraints and assertions in the project source set.
    pub fn constraints(&self) -> &[SysmlConstraint] {
        &self.constraints
    }

    /// Source-backed attributes with typed literal classification.
    pub fn attributes(&self) -> &[SysmlAttribute] {
        &self.attributes
    }

    /// Structured attribute records grouped by their SysML owner.
    pub fn records(&self) -> &[SysmlRecord] {
        &self.records
    }

    /// Structured requirement definitions and usages.
    pub fn requirements(&self) -> &[SysmlRequirementRecord] {
        &self.requirements
    }

    /// Structured verification-case definitions and usages.
    pub fn verifications(&self) -> &[SysmlVerificationRecord] {
        &self.verifications
    }

    /// Source generation used to produce this snapshot.
    pub fn source_revision(&self) -> u64 {
        self.source_revision
    }

    /// Content identity shared by every handle created from this source set.
    pub fn source_fingerprint(&self) -> u64 {
        self.source_fingerprint
    }

    /// Whether the embedded SysML standard library was included.
    pub fn includes_stdlib(&self) -> bool {
        self.includes_stdlib
    }

    /// Whether any parser, name, or collision diagnostic is present.
    pub fn has_errors(&self) -> bool {
        !self.diagnostics.is_empty()
    }
}

fn standard_library_workspace() -> Workspace {
    STANDARD_LIBRARY.with(|cache| {
        let mut cached = cache.borrow_mut();
        if let Some(library) = cached.as_ref() {
            return library.clone();
        }
        let mut workspace = Workspace::new();
        for (name, text) in sysml_stdlib::FILES {
            workspace.add_file(*name, text);
        }
        workspace.resolve_all();
        // A copy has no room to grow, so the thread keeps the copy and this
        // analysis uses the original.
        *cached = Some(workspace.clone());
        workspace
    })
}

fn source_fingerprint(files: &[(String, String)], includes_stdlib: bool) -> u64 {
    source_fingerprint_entries(
        files
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str())),
        files.len(),
        includes_stdlib,
    )
}

fn source_fingerprint_sysml(files: &[SysmlFile], includes_stdlib: bool) -> u64 {
    source_fingerprint_entries(
        files
            .iter()
            .map(|file| (file.name.as_str(), file.text.as_str())),
        files.len(),
        includes_stdlib,
    )
}

fn source_fingerprint_entries<'a>(
    files: impl Iterator<Item = (&'a str, &'a str)>,
    file_count: usize,
    includes_stdlib: bool,
) -> u64 {
    let mut hash = lunco_hash::Fnv1a::new();
    hash.write_u64(ANALYSIS_CACHE_FORMAT)
        .write_u64(u64::from(includes_stdlib));
    if includes_stdlib {
        hash.write_u64(*STANDARD_LIBRARY_FINGERPRINT.get_or_init(|| {
            // Include the actual embedded sources rather than only the crate
            // version so a regenerated library invalidates a cached projection.
            let mut library_hash = lunco_hash::Fnv1a::new();
            library_hash.write_u64(sysml_stdlib::FILES.len() as u64);
            for (name, text) in sysml_stdlib::FILES {
                library_hash
                    .write_u64(name.len() as u64)
                    .write_bytes(name.as_bytes())
                    .write_u64(text.len() as u64)
                    .write_bytes(text.as_bytes());
            }
            library_hash.finish()
        }));
    }
    hash.write_u64(file_count as u64);
    for (name, text) in files {
        hash.write_u64(name.len() as u64)
            .write_bytes(name.as_bytes())
            .write_u64(text.len() as u64)
            .write_bytes(text.as_bytes());
    }
    hash.finish()
}

fn type_catalog(elements: &[SysmlElement]) -> BTreeMap<String, SysmlTypeCategory> {
    let mut catalog = BTreeMap::new();
    for element in elements {
        let category = match element.kind.as_str() {
            "EnumerationDefinition" | "EnumerationUsage" => SysmlTypeCategory::Enumeration,
            "PartDefinition" | "PartUsage" => SysmlTypeCategory::Part,
            "ItemDefinition" | "ItemUsage" => SysmlTypeCategory::Item,
            "PortDefinition" | "PortUsage" => SysmlTypeCategory::Port,
            "AttributeDefinition" => SysmlTypeCategory::Structured,
            _ => continue,
        };
        catalog.insert(element.qualified_name.clone(), category);
        if let Some(short) = element.qualified_name.rsplit("::").next() {
            catalog.entry(short.to_owned()).or_insert(category);
        }
    }
    catalog
}

fn project_relationships(
    workspace: &Workspace,
    elements: &[SysmlElement],
    project_files: &[usize],
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlRelationship> {
    let model = workspace.model();
    let mut relationships = Vec::new();
    for &file in project_files {
        for &id in workspace.file_elements(file) {
            let kind = model.kind(id);
            if !kind.is_a(ElementKind::Relationship)
                && !kind.is_a(ElementKind::SatisfyRequirementUsage)
            {
                continue;
            }
            let Some(element) = elements
                .iter()
                .find(|element| element.id == id.index() as u32)
            else {
                continue;
            };
            let mut properties = model
                .props(id)
                .filter_map(|(name, value)| {
                    let targets = match value {
                        Value::Ref(target) => vec![*target],
                        Value::RefList(targets) => targets.clone(),
                        _ => return None,
                    };
                    (!targets.is_empty()).then_some(SysmlRelationshipProperty {
                        name: name.to_owned(),
                        feature_targets: targets
                            .iter()
                            .filter(|target| model.kind(**target).is_a(ElementKind::Feature))
                            .map(|target| SysmlFeatureHandle {
                                element: SysmlElementHandle {
                                    source_revision,
                                    source_fingerprint,
                                    element_id: target.index() as u32,
                                },
                            })
                            .collect(),
                        targets: targets
                            .iter()
                            .map(|target| SysmlElementHandle {
                                source_revision,
                                source_fingerprint,
                                element_id: target.index() as u32,
                            })
                            .collect(),
                    })
                })
                .collect::<Vec<_>>();
            properties.sort_by(|left, right| left.name.cmp(&right.name));
            relationships.push(SysmlRelationship {
                element: element.clone(),
                properties,
            });
        }
    }
    relationships
}

fn project_constraints(
    workspace: &mut Workspace,
    files: &[SysmlFile],
    elements: &[SysmlElement],
    project_files: &[usize],
    type_catalog: &BTreeMap<String, SysmlTypeCategory>,
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlConstraint> {
    let mut constraints = Vec::new();
    for &file in project_files {
        let file_elements = workspace.file_elements(file).to_vec();
        let mut constraint_spans = HashMap::<(u32, u32), Vec<u32>>::new();
        for &id in &file_elements {
            if !is_projected_constraint_kind(workspace.model().kind(id)) {
                continue;
            }
            let Some((range, _)) = workspace.element_ranges(id) else {
                continue;
            };
            constraint_spans
                .entry((u32::from(range.start()), u32::from(range.end())))
                .or_default()
                .push(id.index() as u32);
        }
        for id in file_elements {
            let kind = workspace.model().kind(id);
            if !is_projected_constraint_kind(kind) {
                continue;
            }
            let Some(element) = elements
                .iter()
                .find(|element| element.id == id.index() as u32)
            else {
                continue;
            };
            let parameters = project_constraint_parameters(
                workspace,
                files,
                elements,
                type_catalog,
                element,
                source_revision,
                source_fingerprint,
            );
            let definition =
                constraint_definition_target(workspace, id).map(|definition| SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: definition.index() as u32,
                });
            let bindings = if kind.is_a(ElementKind::ConstraintUsage) {
                project_constraint_bindings(
                    workspace,
                    file,
                    id,
                    source_revision,
                    source_fingerprint,
                )
            } else {
                Vec::new()
            };
            let expressions = workspace
                .file_parse(file)
                .syntax()
                .descendants()
                .filter(|node| node.kind() == SyntaxKind::EXPR_STMT)
                .filter(|statement| {
                    nearest_constraint_owner(statement, &constraint_spans) == Some(element.id)
                })
                .filter_map(|statement| statement.children().next())
                .map(|node| {
                    lower_expression(
                        &node,
                        workspace,
                        file,
                        workspace.file_name(file),
                        source_revision,
                        source_fingerprint,
                        0,
                    )
                })
                .collect();
            constraints.push(SysmlConstraint {
                element: element.clone(),
                kind: match kind {
                    ElementKind::ConstraintDefinition => SysmlConstraintKind::ConstraintDefinition,
                    ElementKind::ConstraintUsage => SysmlConstraintKind::ConstraintUsage,
                    ElementKind::AssertConstraintUsage => {
                        SysmlConstraintKind::AssertConstraintUsage
                    }
                    ElementKind::Invariant => SysmlConstraintKind::Invariant,
                    _ => SysmlConstraintKind::Other,
                },
                definition,
                parameters,
                bindings,
                expressions,
            });
        }
    }
    constraints
}

fn project_constraint_bindings(
    workspace: &Workspace,
    file: usize,
    usage: ElementId,
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlConstraintBinding> {
    let model = workspace.model();
    let Some(definition) = constraint_definition_target(workspace, usage) else {
        return Vec::new();
    };
    let formal_parameters = model
        .owned(definition)
        .iter()
        .copied()
        .filter(|&feature| model.kind(feature).is_a(ElementKind::Feature))
        .collect::<HashSet<_>>();
    let syntax = workspace.file_parse(file).syntax();
    let mut bindings = Vec::new();

    for member in model
        .owned(usage)
        .iter()
        .copied()
        .filter(|&member| model.kind(member).is_a(ElementKind::Feature))
    {
        let mut targets = model
            .owned_redefinition(member)
            .iter()
            .filter_map(|&redefinition| model.redefined_feature(redefinition))
            .filter(|target| formal_parameters.contains(target))
            .collect::<Vec<_>>();
        if targets.is_empty() {
            // A same-named directed member of a typed constraint usage is the
            // language's implicit parameter redefinition. The semantic model
            // currently omits that implicit edge, so project the standard
            // shorthand explicitly from the resolved definition and usage.
            let member_name = model.effective_name(member);
            let member_direction = model.direction(member);
            let implicit_targets = formal_parameters
                .iter()
                .copied()
                .filter(|&formal| {
                    model.effective_name(formal) == member_name
                        && model.direction(formal) == member_direction
                })
                .collect::<Vec<_>>();
            if implicit_targets.len() == 1 {
                targets = implicit_targets;
            }
        }
        if targets.is_empty() {
            continue;
        }
        let Some((member_range, _)) = workspace.element_ranges(member) else {
            continue;
        };
        let member_node = syntax.descendants().find(|node| {
            node.text_range().start() == member_range.start()
                && node.text_range().end() == member_range.end()
        });
        let Some(value_clause) = member_node.and_then(|node| {
            node.children()
                .find(|child| child.kind() == SyntaxKind::VALUE)
        }) else {
            continue;
        };
        let Some(value_node) = value_clause
            .children()
            .find(|child| child.kind() != SyntaxKind::BODY)
        else {
            continue;
        };
        let value = lower_expression(
            &value_node,
            workspace,
            file,
            workspace.file_name(file),
            source_revision,
            source_fingerprint,
            0,
        );
        for target in targets {
            let formal_parameter = SysmlFeatureHandle {
                element: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: target.index() as u32,
                },
            };
            bindings.push(SysmlConstraintBinding {
                formal_parameter,
                source: value.source.clone(),
                value: value.clone(),
            });
        }
    }
    bindings
}

fn function_input_parameters(workspace: &Workspace, function: ElementId) -> Vec<ElementId> {
    let model = workspace.model();
    model
        .owned(function)
        .iter()
        .copied()
        .filter(|&feature| model.kind(feature).is_a(ElementKind::Feature))
        .filter(|&feature| matches!(model.direction(feature), Some("in" | "inout")))
        .collect()
}

fn is_projected_constraint_kind(kind: ElementKind) -> bool {
    matches!(
        kind,
        ElementKind::ConstraintDefinition
            | ElementKind::ConstraintUsage
            | ElementKind::AssertConstraintUsage
            | ElementKind::Invariant
    )
}

fn nearest_constraint_owner(
    statement: &SyntaxNode,
    constraint_spans: &HashMap<(u32, u32), Vec<u32>>,
) -> Option<u32> {
    for ancestor in statement.ancestors() {
        let range = ancestor.text_range();
        if let Some(owners) =
            constraint_spans.get(&(u32::from(range.start()), u32::from(range.end())))
        {
            return (owners.len() == 1).then_some(owners[0]);
        }
    }
    None
}

/// Resolve the predicate definition named by a constraint usage from the
/// semantic workspace's source-resolved references. Constraint usages in a
/// requirement membership can carry this relation as a direct reference even
/// when the upstream model does not materialize an `owned_typing` edge.
fn constraint_definition_target(workspace: &Workspace, usage: ElementId) -> Option<ElementId> {
    let model = workspace.model();
    if !model.kind(usage).is_a(ElementKind::ConstraintUsage) {
        return None;
    }

    let mut definitions = workspace
        .references()
        .iter()
        .filter(|reference| reference.from == usage)
        .map(|reference| reference.target)
        .filter(|&target| model.kind(target).is_a(ElementKind::Predicate));
    let definition = definitions.next()?;
    definitions
        .all(|candidate| candidate == definition)
        .then_some(definition)
}

fn project_constraint_parameters(
    workspace: &mut Workspace,
    files: &[SysmlFile],
    elements: &[SysmlElement],
    type_catalog: &BTreeMap<String, SysmlTypeCategory>,
    constraint: &SysmlElement,
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlFeature> {
    let quantity_roots = [
        semantic_type_id(workspace, "Quantities::ScalarQuantityValue"),
        semantic_type_id(workspace, "Quantities::VectorQuantityValue"),
        semantic_type_id(workspace, "Quantities::TensorQuantityValue"),
    ];
    let mut type_cache = HashMap::new();
    let semantic_ids = (0..workspace.file_count())
        .flat_map(|file| workspace.file_elements(file).iter().copied())
        .map(|id| (id.index() as u32, id))
        .collect::<HashMap<_, _>>();
    elements
        .iter()
        .filter(|element| element.owner_handle == Some(constraint.handle))
        .filter_map(|element| {
            let semantic_id = *semantic_ids.get(&element.id)?;
            let (name, direction) = {
                let model = workspace.model();
                if !model.kind(semantic_id).is_a(ElementKind::Feature) {
                    return None;
                }
                let name = model.effective_name(semantic_id)?.to_owned();
                let direction = match model.direction(semantic_id) {
                    Some("in") => SysmlFeatureDirection::In,
                    Some("out") => SysmlFeatureDirection::Out,
                    Some("inout") => SysmlFeatureDirection::InOut,
                    _ => SysmlFeatureDirection::None,
                };
                (name, direction)
            };
            let file = files.iter().find(|file| file.name == element.file)?;
            let declaration = file
                .text
                .get(element.start as usize..element.end as usize)?;
            let (type_name, type_span) = declaration.find(':').and_then(|colon| {
                let tail_start = colon + 1;
                let tail = &declaration[tail_start..];
                let type_end = tail.find(['=', ';', '{']).unwrap_or(tail.len());
                let type_source = &tail[..type_end];
                let type_name = type_source.trim();
                if type_name.is_empty() {
                    return None;
                }
                let absolute_start = element.start as usize + declaration.find(type_name)?;
                let absolute_end = absolute_start + type_name.len();
                Some((
                    type_name.to_owned(),
                    (
                        u32::try_from(absolute_start).ok()?,
                        u32::try_from(absolute_end).ok()?,
                    ),
                ))
            })?;
            let resolved = attribute_type_reference(workspace, element, type_span.0, type_span.1)
                .map(|target| {
                    resolved_type_semantics(
                        workspace,
                        target,
                        &quantity_roots,
                        &mut type_cache,
                        source_revision,
                        source_fingerprint,
                    )
                });
            let mut declared_type = SysmlType::parse_with_catalog(&type_name, type_catalog)?;
            if let Some(resolved) = &resolved {
                declared_type.apply_resolved_type(resolved);
            }
            let owner = constraint.qualified_name.clone();
            Some(SysmlFeature {
                handle: SysmlFeatureHandle {
                    element: element.handle,
                },
                owner_handle: Some(constraint.handle),
                owner,
                direction,
                name,
                qualified_name: element.qualified_name.clone(),
                type_name: Some(type_name),
                declared_type: Some(declared_type),
                file: element.file.clone(),
                start: element.start,
                end: element.end,
            })
        })
        .collect()
}

fn lower_expression(
    node: &SyntaxNode,
    workspace: &Workspace,
    file_index: usize,
    file_name: &str,
    source_revision: u64,
    source_fingerprint: u64,
    depth: usize,
) -> SysmlExpression {
    let range = node.text_range();
    let source = SysmlSourceRef {
        file: file_name.to_owned(),
        start: u32::from(range.start()),
        end: u32::from(range.end()),
        revision: source_revision,
    };
    let make = |data| SysmlExpression {
        source: source.clone(),
        data,
    };
    let unsupported = |reason| make(SysmlExpressionData::Unsupported(reason));
    if depth >= 128 {
        return unsupported(SysmlUnsupportedExpression::OtherSyntax);
    }
    let lower_children = || {
        node.children()
            .map(|child| {
                lower_expression(
                    &child,
                    workspace,
                    file_index,
                    file_name,
                    source_revision,
                    source_fingerprint,
                    depth + 1,
                )
            })
            .collect::<Vec<_>>()
    };
    match node.kind() {
        SyntaxKind::EXPR_STMT => node
            .children()
            .next()
            .map(|child| {
                lower_expression(
                    &child,
                    workspace,
                    file_index,
                    file_name,
                    source_revision,
                    source_fingerprint,
                    depth + 1,
                )
            })
            .unwrap_or_else(|| unsupported(SysmlUnsupportedExpression::OtherSyntax)),
        SyntaxKind::NAME_REF => {
            let range_start = u32::from(range.start());
            let range_end = u32::from(range.end());
            let reference = workspace.references().iter().find(|reference| {
                reference.file == file_index
                    && u32::from(reference.range.start()) == range_start
                    && u32::from(reference.range.end()) == range_end
            });
            let Some(reference) = reference else {
                return unsupported(SysmlUnsupportedExpression::UnresolvedReference);
            };
            if !workspace
                .model()
                .kind(reference.target)
                .is_a(ElementKind::Feature)
            {
                return unsupported(SysmlUnsupportedExpression::NonFeatureReference);
            }
            let element = SysmlElementHandle {
                source_revision,
                source_fingerprint,
                element_id: reference.target.index() as u32,
            };
            let standard_constant = SysmlStandardConstant::from_qualified_name(
                &workspace.qualified_name_of(reference.target),
            );
            let feature = SysmlFeatureHandle { element };
            match standard_constant {
                Some(constant) => make(SysmlExpressionData::StandardConstant { feature, constant }),
                None => make(SysmlExpressionData::FeatureReference(feature)),
            }
        }
        SyntaxKind::PATH_EXPR => {
            let optional_access = node
                .children_with_tokens()
                .filter_map(|element| element.into_token())
                .any(|token| token.kind() == SyntaxKind::DOT_QUESTION);
            if optional_access {
                return unsupported(SysmlUnsupportedExpression::OtherSyntax);
            }
            let Some(prefix_node) = node.children().next() else {
                return unsupported(SysmlUnsupportedExpression::OtherSyntax);
            };
            let prefix = lower_expression(
                &prefix_node,
                workspace,
                file_index,
                file_name,
                source_revision,
                source_fingerprint,
                depth + 1,
            );
            let range_end = u32::from(range.end());
            let Some(reference) = workspace
                .references()
                .iter()
                .filter(|reference| {
                    reference.file == file_index
                        && u32::from(reference.name_range.end()) == range_end
                })
                .max_by_key(|reference| u32::from(reference.name_range.start()))
            else {
                return unsupported(SysmlUnsupportedExpression::UnresolvedReference);
            };
            if !workspace
                .model()
                .kind(reference.target)
                .is_a(ElementKind::Feature)
            {
                return unsupported(SysmlUnsupportedExpression::NonFeatureReference);
            }
            let target = SysmlFeatureHandle {
                element: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: reference.target.index() as u32,
                },
            };
            if let Some(constant) = SysmlStandardConstant::from_qualified_name(
                &workspace.qualified_name_of(reference.target),
            ) {
                return make(SysmlExpressionData::StandardConstant {
                    feature: target,
                    constant,
                });
            }
            make(SysmlExpressionData::FeatureChain {
                prefix: Box::new(prefix),
                target,
            })
        }
        SyntaxKind::LITERAL => {
            let Some(token) = node.first_token() else {
                return unsupported(SysmlUnsupportedExpression::InvalidLiteral);
            };
            match token.kind() {
                SyntaxKind::DECIMAL => {
                    let parsed = parse_literal(token.text().as_ref());
                    if let Some(value) = parsed.integer_value {
                        make(SysmlExpressionData::IntegerLiteral(value))
                    } else if let Some(value) = parsed.number_value {
                        make(SysmlExpressionData::RealLiteral(value))
                    } else {
                        unsupported(SysmlUnsupportedExpression::InvalidLiteral)
                    }
                }
                SyntaxKind::REAL => {
                    let parsed = parse_literal(token.text().as_ref());
                    match parsed.number_value {
                        Some(value) => make(SysmlExpressionData::RealLiteral(value)),
                        None => unsupported(SysmlUnsupportedExpression::InvalidLiteral),
                    }
                }
                SyntaxKind::TRUE_KW | SyntaxKind::FALSE_KW => make(
                    SysmlExpressionData::BooleanLiteral(token.kind() == SyntaxKind::TRUE_KW),
                ),
                SyntaxKind::STRING => {
                    let parsed = parse_literal(token.text().as_ref());
                    match parsed.string_value {
                        Some(value) => make(SysmlExpressionData::StringLiteral(value)),
                        None => unsupported(SysmlUnsupportedExpression::InvalidLiteral),
                    }
                }
                SyntaxKind::NULL_KW => make(SysmlExpressionData::NullLiteral),
                _ => unsupported(SysmlUnsupportedExpression::InvalidLiteral),
            }
        }
        SyntaxKind::PAREN_EXPR => {
            let mut children = lower_children();
            match children.len() {
                0 => unsupported(SysmlUnsupportedExpression::Collection),
                1 => match children.pop() {
                    Some(child) => make(SysmlExpressionData::Group(Box::new(child))),
                    None => unsupported(SysmlUnsupportedExpression::Collection),
                },
                _ => make(SysmlExpressionData::Collection(children)),
            }
        }
        SyntaxKind::UNARY_EXPR => {
            let operator = node
                .children_with_tokens()
                .filter_map(|item| item.into_token())
                .find(|token| !token.kind().is_trivia())
                .and_then(|token| unary_expression_operator(token.kind()));
            let mut children = lower_children();
            match (operator, children.pop(), children.is_empty()) {
                (Some(operator), Some(operand), true) => make(SysmlExpressionData::Unary {
                    operator,
                    operand: Box::new(operand),
                }),
                _ => unsupported(SysmlUnsupportedExpression::Operator),
            }
        }
        SyntaxKind::BINARY_EXPR => {
            let operator = node
                .children_with_tokens()
                .filter_map(|item| item.into_token())
                .find(|token| !token.kind().is_trivia())
                .and_then(|token| binary_expression_operator(token.kind()));
            let mut children = lower_children();
            let right = children.pop();
            let left = children.pop();
            match (operator, left, right, children.is_empty()) {
                (Some(operator), Some(left), Some(right), true) => {
                    make(SysmlExpressionData::Binary {
                        operator,
                        left: Box::new(left),
                        right: Box::new(right),
                    })
                }
                _ => unsupported(SysmlUnsupportedExpression::Operator),
            }
        }
        SyntaxKind::COND_EXPR => {
            let mut children = lower_children();
            let when_false = children.pop();
            let when_true = children.pop();
            let condition = children.pop();
            match (condition, when_true, when_false, children.is_empty()) {
                (Some(condition), Some(when_true), Some(when_false), true) => {
                    make(SysmlExpressionData::Conditional {
                        condition: Box::new(condition),
                        when_true: Box::new(when_true),
                        when_false: Box::new(when_false),
                    })
                }
                _ => unsupported(SysmlUnsupportedExpression::OtherSyntax),
            }
        }
        SyntaxKind::CALL_EXPR => {
            let mut call_children = node.children();
            let Some(callee) = call_children.next() else {
                return unsupported(SysmlUnsupportedExpression::Call);
            };
            let callee_start = u32::from(callee.text_range().start());
            let callee_end = u32::from(callee.text_range().end());
            let resolved = workspace
                .references()
                .iter()
                .find(|reference| {
                    reference.file == file_index
                        && u32::from(reference.range.start()) == callee_start
                        && u32::from(reference.range.end()) == callee_end
                })
                .or_else(|| {
                    workspace
                        .references()
                        .iter()
                        .filter(|reference| {
                            reference.file == file_index
                                && u32::from(reference.range.start()) >= callee_start
                                && u32::from(reference.range.end()) <= callee_end
                                && u32::from(reference.range.end()) == callee_end
                        })
                        .max_by_key(|reference| u32::from(reference.range.start()))
                });
            let Some(function_reference) = resolved else {
                return unsupported(SysmlUnsupportedExpression::UnresolvedReference);
            };
            if !workspace
                .model()
                .kind(function_reference.target)
                .is_a(ElementKind::Function)
            {
                return unsupported(SysmlUnsupportedExpression::NonFunctionCall);
            }

            let function_qualified_name = workspace.qualified_name_of(function_reference.target);
            let function = SysmlFunctionReference {
                element: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: function_reference.target.index() as u32,
                },
                standard_function: SysmlStandardFunction::from_qualified_name(
                    &function_qualified_name,
                ),
            };
            let input_parameters = function_input_parameters(workspace, function_reference.target);
            let argument_list = call_children.find(|child| child.kind() == SyntaxKind::ARG_LIST);
            let mut arguments = Vec::new();
            if let Some(argument_list) = argument_list {
                let named_argument_count = argument_list
                    .children_with_tokens()
                    .filter_map(|item| item.into_token())
                    .filter(|token| token.kind() == SyntaxKind::EQ)
                    .count();
                if named_argument_count > 0 {
                    let listed = argument_list.children().collect::<Vec<_>>();
                    if listed.len() != named_argument_count * 2 {
                        return unsupported(SysmlUnsupportedExpression::Call);
                    }
                    for pair in listed.chunks_exact(2) {
                        let named = &pair[0];
                        let value = &pair[1];
                        let named_name = named.text().to_string();
                        let parameter =
                            input_parameters.iter().enumerate().find(|(_, parameter)| {
                                workspace
                                    .model()
                                    .declared_short_name(**parameter)
                                    .is_some_and(|candidate| candidate == named_name.trim())
                            });
                        arguments.push((
                            parameter.map(|(index, _)| index),
                            parameter.map(|(_, parameter)| SysmlElementHandle {
                                source_revision,
                                source_fingerprint,
                                element_id: parameter.index() as u32,
                            }),
                            value.clone(),
                        ));
                    }
                    arguments.sort_by_key(|(index, _, _)| *index);
                } else {
                    arguments.extend(argument_list.children().enumerate().map(|(index, value)| {
                        (
                            Some(index),
                            input_parameters
                                .get(index)
                                .map(|parameter| SysmlElementHandle {
                                    source_revision,
                                    source_fingerprint,
                                    element_id: parameter.index() as u32,
                                }),
                            value,
                        )
                    }));
                }
            }

            let mut invocation_arguments = Vec::with_capacity(arguments.len());
            for (_, parameter, argument) in arguments {
                invocation_arguments.push(SysmlInvocationArgument {
                    parameter,
                    value: lower_expression(
                        &argument,
                        workspace,
                        file_index,
                        file_name,
                        source_revision,
                        source_fingerprint,
                        depth + 1,
                    ),
                });
            }
            make(SysmlExpressionData::Invocation {
                function,
                arguments: invocation_arguments,
            })
        }
        SyntaxKind::INDEX_EXPR => {
            let operands = node
                .children()
                .flat_map(|child| {
                    if child.kind() == SyntaxKind::ARG_LIST {
                        child.children().collect::<Vec<_>>()
                    } else {
                        vec![child]
                    }
                })
                .collect::<Vec<_>>();
            if operands.len() != 2 {
                return unsupported(SysmlUnsupportedExpression::Index);
            }
            let mut operands = operands.iter().map(|operand| {
                lower_expression(
                    operand,
                    workspace,
                    file_index,
                    file_name,
                    source_revision,
                    source_fingerprint,
                    depth + 1,
                )
            });
            match (operands.next(), operands.next(), operands.next()) {
                (Some(collection), Some(index), None) => make(SysmlExpressionData::Index {
                    collection: Box::new(collection),
                    index: Box::new(index),
                }),
                _ => unsupported(SysmlUnsupportedExpression::Index),
            }
        }
        SyntaxKind::METADATA_ACCESS_EXPR => unsupported(SysmlUnsupportedExpression::Metadata),
        SyntaxKind::ARROW_EXPR | SyntaxKind::BODY_EXPR => {
            unsupported(SysmlUnsupportedExpression::Arrow)
        }
        _ => unsupported(SysmlUnsupportedExpression::OtherSyntax),
    }
}

fn unary_expression_operator(kind: SyntaxKind) -> Option<SysmlExpressionOperator> {
    Some(match kind {
        SyntaxKind::PLUS => SysmlExpressionOperator::Positive,
        SyntaxKind::MINUS => SysmlExpressionOperator::Negative,
        SyntaxKind::NOT_KW | SyntaxKind::TILDE => SysmlExpressionOperator::Not,
        _ => return None,
    })
}

fn binary_expression_operator(kind: SyntaxKind) -> Option<SysmlExpressionOperator> {
    Some(match kind {
        SyntaxKind::PLUS => SysmlExpressionOperator::Add,
        SyntaxKind::MINUS => SysmlExpressionOperator::Subtract,
        SyntaxKind::STAR => SysmlExpressionOperator::Multiply,
        SyntaxKind::SLASH => SysmlExpressionOperator::Divide,
        SyntaxKind::CARET => SysmlExpressionOperator::Power,
        SyntaxKind::EQ_EQ | SyntaxKind::EQ_EQ_EQ => SysmlExpressionOperator::Equal,
        SyntaxKind::NOT_EQ | SyntaxKind::NOT_EQ_EQ => SysmlExpressionOperator::NotEqual,
        SyntaxKind::LT => SysmlExpressionOperator::Less,
        SyntaxKind::LT_EQ => SysmlExpressionOperator::LessEqual,
        SyntaxKind::GT => SysmlExpressionOperator::Greater,
        SyntaxKind::GT_EQ => SysmlExpressionOperator::GreaterEqual,
        SyntaxKind::AND_KW | SyntaxKind::AMP => SysmlExpressionOperator::And,
        SyntaxKind::OR_KW | SyntaxKind::PIPE => SysmlExpressionOperator::Or,
        SyntaxKind::IMPLIES_KW => SysmlExpressionOperator::Implies,
        SyntaxKind::EQ => SysmlExpressionOperator::Equal,
        _ => return None,
    })
}

fn semantic_type_id(workspace: &Workspace, name: &str) -> Option<ElementId> {
    (0..workspace.file_count())
        .flat_map(|file| workspace.file_elements(file).iter().copied())
        .find(|&id| workspace.qualified_name_of(id) == name)
}

fn resolved_type_semantics(
    workspace: &mut Workspace,
    target: ElementId,
    quantity_roots: &[Option<ElementId>; 3],
    cache: &mut HashMap<ElementId, ResolvedSysmlType>,
    source_revision: u64,
    source_fingerprint: u64,
) -> ResolvedSysmlType {
    if let Some(resolved) = cache.get(&target) {
        return resolved.clone();
    }

    let mut hierarchy = Vec::new();
    let mut direct_supertypes = HashMap::new();
    let mut seen = HashSet::new();
    let mut pending = VecDeque::from([(target, 0usize)]);
    while let Some((current, depth)) = pending.pop_front() {
        if !seen.insert(current) {
            continue;
        }
        let supertypes = workspace.supertypes(current);
        direct_supertypes.insert(current, supertypes.clone());
        hierarchy.push((current, depth));
        pending.extend(
            supertypes
                .into_iter()
                .map(|supertype| (supertype, depth + 1)),
        );
    }

    let quantity_root = quantity_roots
        .iter()
        .flatten()
        .find(|root| seen.contains(root))
        .copied();
    let kind_id = quantity_root.and_then(|root| {
        let candidates = hierarchy
            .iter()
            .filter(|(candidate, _)| {
                direct_supertypes
                    .get(candidate)
                    .is_some_and(|supertypes| supertypes.contains(&root))
            })
            .collect::<Vec<_>>();
        let nearest_depth = candidates.iter().map(|(_, depth)| *depth).min()?;
        let mut nearest = candidates
            .into_iter()
            .filter(|(_, depth)| *depth == nearest_depth)
            .map(|(candidate, _)| *candidate);
        let selected = nearest.next()?;
        nearest.next().is_none().then_some(selected)
    });

    let kind = workspace.model().kind(target);
    let primitive = hierarchy.iter().find_map(|(candidate, _)| {
        let qualified_name = workspace.qualified_name_of(*candidate);
        primitive_type(qualified_name.rsplit("::").next().unwrap_or_default())
    });
    let category = if quantity_root.is_some() {
        SysmlTypeCategory::Quantity
    } else if primitive.is_some() {
        SysmlTypeCategory::Primitive
    } else if hierarchy.iter().any(|(candidate, _)| {
        workspace
            .model()
            .kind(*candidate)
            .is_a(ElementKind::EnumerationDefinition)
    }) {
        SysmlTypeCategory::Enumeration
    } else if hierarchy.iter().any(|(candidate, _)| {
        workspace
            .model()
            .kind(*candidate)
            .is_a(ElementKind::PartDefinition)
    }) {
        SysmlTypeCategory::Part
    } else if hierarchy.iter().any(|(candidate, _)| {
        workspace
            .model()
            .kind(*candidate)
            .is_a(ElementKind::ItemDefinition)
    }) {
        SysmlTypeCategory::Item
    } else if hierarchy.iter().any(|(candidate, _)| {
        workspace
            .model()
            .kind(*candidate)
            .is_a(ElementKind::PortDefinition)
    }) {
        SysmlTypeCategory::Port
    } else if kind.is_a(ElementKind::AttributeDefinition) {
        SysmlTypeCategory::Structured
    } else {
        SysmlTypeCategory::Unknown
    };
    let resolved = ResolvedSysmlType {
        type_ref: SysmlTypeRef {
            element: SysmlElementHandle {
                source_revision,
                source_fingerprint,
                element_id: target.index() as u32,
            },
            qualified_name: workspace.qualified_name_of(target),
        },
        category,
        primitive,
        quantity_kind: kind_id.map(|id| SysmlTypeRef {
            element: SysmlElementHandle {
                source_revision,
                source_fingerprint,
                element_id: id.index() as u32,
            },
            qualified_name: workspace.qualified_name_of(id),
        }),
    };
    cache.insert(target, resolved.clone());
    resolved
}

fn attribute_type_reference(
    workspace: &Workspace,
    element: &SysmlElement,
    type_start: u32,
    type_end: u32,
) -> Option<ElementId> {
    let attribute_id = element.id as usize;
    let mut targets = workspace
        .references()
        .iter()
        .filter(|reference| {
            reference.from.index() == attribute_id
                && u32::from(reference.range.start()) >= type_start
                && u32::from(reference.range.end()) <= type_end
                && workspace
                    .model()
                    .kind(reference.target)
                    .is_a(ElementKind::Type)
        })
        .map(|reference| reference.target);
    let target = targets.next()?;
    targets
        .all(|candidate| candidate == target)
        .then_some(target)
}

fn resolved_measurement_reference(
    workspace: &mut Workspace,
    unit_resolver: &mut unit_resolution::SysmlUnitResolver,
    file_index: usize,
    source_start: usize,
    source_end: usize,
    measurement_reference_root: Option<ElementId>,
    source_revision: u64,
    source_fingerprint: u64,
) -> Option<SysmlMeasurementReference> {
    let start = u32::try_from(source_start).ok()?;
    let end = u32::try_from(source_end).ok()?;
    let candidates = workspace
        .references()
        .iter()
        .filter(|reference| {
            reference.file == file_index
                && u32::from(reference.name_range.start()) >= start
                && u32::from(reference.name_range.end()) <= end
        })
        .map(|reference| reference.target)
        .collect::<Vec<_>>();
    let mut resolved = candidates.into_iter().filter_map(|target| {
        let unit_type = workspace.model().type_of(target)?;
        let measurement_reference_root = measurement_reference_root?;
        let mut pending = vec![unit_type];
        let mut seen = HashSet::new();
        let mut is_measurement_unit = false;
        while let Some(candidate) = pending.pop() {
            if !seen.insert(candidate) {
                continue;
            }
            if candidate == measurement_reference_root {
                is_measurement_unit = true;
                break;
            }
            pending.extend(workspace.supertypes(candidate));
        }
        if !is_measurement_unit || !workspace.model().kind(target).is_a(ElementKind::Feature) {
            return None;
        }
        Some(SysmlMeasurementReference {
            feature: SysmlFeatureHandle {
                element: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: target.index() as u32,
                },
            },
            qualified_name: workspace.qualified_name_of(target),
            short_name: workspace
                .model()
                .declared_short_name(target)
                .map(str::to_owned),
            declared_type: Some(SysmlTypeRef {
                element: SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: unit_type.index() as u32,
                },
                qualified_name: workspace.qualified_name_of(unit_type),
            }),
            unit_definition: unit_resolver.definition(target),
        })
    });
    let reference = resolved.next()?;
    resolved.next().is_none().then_some(reference)
}

fn project_attributes(
    workspace: &mut Workspace,
    files: &[SysmlFile],
    elements: &[SysmlElement],
    type_catalog: &BTreeMap<String, SysmlTypeCategory>,
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlAttribute> {
    let quantity_roots = [
        semantic_type_id(workspace, "Quantities::ScalarQuantityValue"),
        semantic_type_id(workspace, "Quantities::VectorQuantityValue"),
        semantic_type_id(workspace, "Quantities::TensorQuantityValue"),
    ];
    let mut type_cache = HashMap::new();
    let scalar_measurement_reference_root = semantic_type_id(
        workspace,
        "MeasurementReferences::ScalarMeasurementReference",
    );
    let mut unit_resolver = unit_resolution::SysmlUnitResolver::new(workspace);
    elements
        .iter()
        .filter(|element| element.kind == "AttributeDefinition" || element.kind == "AttributeUsage")
        .filter_map(|element| {
            let source = files
                .iter()
                .find(|file| file.name == element.file)?
                .text
                .as_str();
            let declaration = source.get(element.start as usize..element.end as usize)?;
            let declaration_trimmed = declaration.trim_start();
            let declaration_leading = declaration.len() - declaration_trimmed.len();
            let after_keyword = declaration_trimmed.strip_prefix("attribute")?;
            let after_keyword_leading = after_keyword.len() - after_keyword.trim_start().len();
            let mut rest_offset = declaration_leading + "attribute".len() + after_keyword_leading;
            let mut rest = after_keyword.trim_start();
            if let Some(after_def) = rest.strip_prefix("def") {
                let definition_leading = after_def.len() - after_def.trim_start().len();
                rest_offset += "def".len() + definition_leading;
                rest = after_def.trim_start();
            }
            let name_end =
                rest.find(|c: char| c == ':' || c == '=' || c == ';' || c.is_whitespace())?;
            let name = rest[..name_end].trim();
            if name.is_empty() {
                return None;
            }
            let (type_name, type_span) = rest
                .find(':')
                .and_then(|colon| {
                    let tail_start = colon + 1;
                    let tail = &rest[tail_start..];
                    let type_end = tail.find(['=', ';', '{']).unwrap_or(tail.len());
                    let type_source = &tail[..type_end];
                    let leading = type_source.len() - type_source.trim_start().len();
                    let type_name = type_source.trim();
                    if type_name.is_empty() {
                        return None;
                    }
                    let start = element.start as usize + rest_offset + tail_start + leading;
                    let end = start + type_name.len();
                    Some((
                        Some(type_name.to_owned()),
                        Some((u32::try_from(start).ok()?, u32::try_from(end).ok()?)),
                    ))
                })
                .unwrap_or((None, None));
            let resolved = type_span
                .and_then(|(start, end)| attribute_type_reference(workspace, element, start, end))
                .map(|target| {
                    resolved_type_semantics(
                        workspace,
                        target,
                        &quantity_roots,
                        &mut type_cache,
                        source_revision,
                        source_fingerprint,
                    )
                });
            let declared_type = type_name.as_deref().and_then(|type_name| {
                let mut declared = SysmlType::parse_with_catalog(type_name, type_catalog)?;
                if let Some(resolved) = &resolved {
                    declared.apply_resolved_type(resolved);
                }
                Some(declared)
            });
            let value = declaration.find('=').and_then(|equals| {
                let tail = &declaration[equals + 1..];
                let leading = tail.len() - tail.trim_start().len();
                let literal = tail.trim().trim_end_matches(';').trim();
                if literal.is_empty() {
                    return None;
                }
                let source_start = element.start as usize + equals + 1 + leading;
                let file_index = (0..workspace.file_count())
                    .find(|&index| workspace.file_name(index) == element.file)?;
                let mut parsed = parse_literal(literal);
                bind_literal_measurement_references(
                    &mut parsed,
                    literal,
                    source_start,
                    file_index,
                    scalar_measurement_reference_root,
                    &mut unit_resolver,
                    workspace,
                    source_revision,
                    source_fingerprint,
                );
                if declared_type.as_ref().is_some_and(|ty| {
                    ty.value_category == SysmlTypeCategory::Structured
                        || matches!(
                            ty.primitive,
                            Some(
                                SysmlPrimitiveType::Real
                                    | SysmlPrimitiveType::Rational
                                    | SysmlPrimitiveType::Integer
                            )
                        )
                }) {
                    bind_literal_numeric_constants(
                        &mut parsed,
                        source_start,
                        file_index,
                        declared_type
                            .as_ref()
                            .is_some_and(|ty| ty.primitive == Some(SysmlPrimitiveType::Integer)),
                        workspace,
                    );
                }
                Some(parsed)
            });
            let owner = element
                .qualified_name
                .rsplit_once("::")
                .map(|(owner, _)| owner.to_owned())
                .unwrap_or_default();
            let owner_handle = elements
                .iter()
                .find(|candidate| candidate.qualified_name == owner)
                .map(|candidate| candidate.handle);
            Some(SysmlAttribute {
                handle: SysmlFeatureHandle {
                    element: element.handle,
                },
                owner_handle,
                owner,
                name: name.to_owned(),
                qualified_name: element.qualified_name.clone(),
                type_name,
                declared_type,
                value,
                file: element.file.clone(),
                start: element.start,
                end: element.end,
            })
        })
        .collect()
}

fn project_records(attributes: &[SysmlAttribute], revision: u64) -> Vec<SysmlRecord> {
    let mut grouped: BTreeMap<String, Vec<SysmlAttribute>> = BTreeMap::new();
    for attribute in attributes {
        grouped
            .entry(attribute.owner.clone())
            .or_default()
            .push(attribute.clone());
    }

    grouped
        .into_iter()
        .filter_map(|(type_name, fields)| {
            let first = fields.first()?;
            let last = fields.last()?;
            Some(SysmlRecord {
                type_name,
                source: SysmlSourceRef {
                    file: first.file.clone(),
                    start: first.start,
                    end: last.end,
                    revision,
                },
                fields,
            })
        })
        .collect()
}

fn parse_literal(literal: &str) -> SysmlLiteral {
    let literal = literal.trim();
    let elements = parse_vector_literal(literal);
    let (number_text, number_value, unit_symbol, _) = parse_number_with_unit(literal);
    let integer_value = if unit_symbol.is_none() {
        literal.parse::<i64>().ok()
    } else {
        None
    };
    let boolean_value = match literal {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    };
    let string_value = parse_string_literal(literal);
    let literal_kind = if elements.is_some() {
        SysmlLiteralKind::Collection
    } else if unit_symbol.is_some() {
        SysmlLiteralKind::Quantity
    } else if integer_value.is_some() {
        SysmlLiteralKind::Integer
    } else if number_value.is_some() {
        SysmlLiteralKind::Real
    } else if boolean_value.is_some() {
        SysmlLiteralKind::Boolean
    } else if string_value.is_some() {
        SysmlLiteralKind::String
    } else {
        SysmlLiteralKind::Expression
    };
    SysmlLiteral {
        literal: literal.to_owned(),
        kind: literal_kind.as_str().to_owned(),
        literal_kind,
        number: number_text,
        number_value,
        integer_value,
        boolean_value,
        string_value,
        unit_symbol,
        measurement_reference: None,
        elements,
    }
}

// Reuse the resolved semantic evaluator already used for unit conversion
// factors. This folds only finite, unitless numeric source constants; it does
// not execute functions, domain state, or general constraint programs.
fn bind_literal_numeric_constants(
    projected: &mut SysmlLiteral,
    source_start: usize,
    file_index: usize,
    integer: bool,
    workspace: &mut Workspace,
) {
    if let Some(elements) = &mut projected.elements {
        let literal = projected.literal.trim();
        let Some(inner) = literal.get(1..literal.len().saturating_sub(1)) else {
            return;
        };
        let Some(parts) = split_top_level_comma_ranges(inner) else {
            return;
        };
        if parts.len() != elements.len() {
            return;
        }
        for (element, (part, offset)) in elements.iter_mut().zip(parts) {
            let leading = part.len() - part.trim_start().len();
            bind_literal_numeric_constants(
                element,
                source_start + 1 + offset + leading,
                file_index,
                integer,
                workspace,
            );
        }
        return;
    }
    if projected.literal_kind != SysmlLiteralKind::Expression {
        return;
    }
    let end = source_start + projected.literal.len();
    let node = workspace
        .file_parse(file_index)
        .syntax()
        .descendants()
        .find(|node| {
            u32::from(node.text_range().start()) as usize == source_start
                && u32::from(node.text_range().end()) as usize == end
        });
    let Some(node) = node else {
        return;
    };
    let expression = lower_expression(
        &node,
        workspace,
        file_index,
        workspace.file_name(file_index),
        0,
        0,
        0,
    );
    let Some(value) = unit_resolution::numeric_projected_expression(workspace, &expression, 0)
        .and_then(SysmlNumber::new)
    else {
        return;
    };
    if integer {
        let number = value.as_f64();
        // Do not truncate fractional values or saturate an out-of-range Integer.
        if number.fract() != 0.0 || number.abs() > (1_u64 << 53) as f64 {
            return;
        }
        projected.integer_value = Some(number as i64);
    }
    projected.number_value = Some(value);
    projected.number = Some(value.as_f64().to_string());
}

fn bind_literal_measurement_references(
    projected: &mut SysmlLiteral,
    literal: &str,
    source_start: usize,
    file_index: usize,
    measurement_reference_root: Option<ElementId>,
    unit_resolver: &mut unit_resolution::SysmlUnitResolver,
    workspace: &mut Workspace,
    source_revision: u64,
    source_fingerprint: u64,
) {
    let leading = literal.len() - literal.trim_start().len();
    let source_start = source_start + leading;
    let literal = literal.trim();
    if let Some(elements) = &mut projected.elements {
        let Some(inner) = literal
            .strip_prefix('[')
            .or_else(|| literal.strip_prefix('('))
            .and_then(|value| value.get(..value.len().saturating_sub(1)))
        else {
            return;
        };
        let Some(parts) = split_top_level_comma_ranges(inner) else {
            return;
        };
        if parts.len() != elements.len() {
            return;
        }
        for (element, (part, offset)) in elements.iter_mut().zip(parts) {
            bind_literal_measurement_references(
                element,
                part,
                source_start + 1 + offset,
                file_index,
                measurement_reference_root,
                unit_resolver,
                workspace,
                source_revision,
                source_fingerprint,
            );
        }
        return;
    }

    let (_, _, _, Some((unit_start, unit_end))) = parse_number_with_unit(literal) else {
        return;
    };
    projected.measurement_reference = resolved_measurement_reference(
        workspace,
        unit_resolver,
        file_index,
        source_start + unit_start,
        source_start + unit_end,
        measurement_reference_root,
        source_revision,
        source_fingerprint,
    );
}

fn parse_number_with_unit(
    literal: &str,
) -> (
    Option<String>,
    Option<SysmlNumber>,
    Option<String>,
    Option<(usize, usize)>,
) {
    if let Some(value) = literal.parse::<f64>().ok().and_then(SysmlNumber::new) {
        return (Some(literal.to_owned()), Some(value), None, None);
    }

    if let Some(open) = literal.find('[') {
        if literal.ends_with(']') {
            let number = literal[..open].trim();
            let unit = literal[open + 1..literal.len() - 1].trim();
            if !unit.is_empty() {
                if let Some(value) = number.parse::<f64>().ok().and_then(SysmlNumber::new) {
                    return (
                        Some(number.to_owned()),
                        Some(value),
                        Some(unit.to_owned()),
                        Some((open + 1, literal.len() - 1)),
                    );
                }
            }
        }
    }

    let mut parts = literal.split_whitespace();
    let number = parts.next().unwrap_or_default();
    let unit = parts.next().unwrap_or_default();
    if !number.is_empty() && !unit.is_empty() && parts.next().is_none() {
        if let Some(value) = number.parse::<f64>().ok().and_then(SysmlNumber::new) {
            let Some(start) = literal.find(unit) else {
                return (None, None, None, None);
            };
            return (
                Some(number.to_owned()),
                Some(value),
                Some(unit.to_owned()),
                Some((start, start + unit.len())),
            );
        }
    }
    (None, None, None, None)
}

fn parse_string_literal(literal: &str) -> Option<String> {
    let inner = literal.strip_prefix('"')?.strip_suffix('"')?;
    let mut output = String::with_capacity(inner.len());
    let mut escaped = false;
    for character in inner.chars() {
        if escaped {
            output.push(match character {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else {
            output.push(character);
        }
    }
    if escaped {
        output.push('\\');
    }
    Some(output)
}

/// Parse a bracketed vector/tuple without evaluating expressions.
///
/// SysML source in the current Twin uses bracketed values for station tables,
/// while tuple-style values are common in textual SysML examples. Supporting
/// both here keeps the projection useful without inventing a second data
/// language. A parenthesized expression without a top-level comma remains an
/// expression, not a vector.
fn parse_vector_literal(literal: &str) -> Option<Vec<SysmlLiteral>> {
    let bytes = literal.as_bytes();
    let open = match (bytes.first().copied(), bytes.last().copied()) {
        (Some(b'['), Some(b']')) => b'[',
        (Some(b'('), Some(b')')) => b'(',
        _ => return None,
    };

    let inner = &literal[1..literal.len().saturating_sub(1)];
    if open == b'(' && !has_top_level_comma(inner) && !inner.trim().is_empty() {
        return None;
    }

    let parts = split_top_level_commas(inner)?;
    Some(parts.into_iter().map(parse_literal).collect())
}

fn has_top_level_comma(value: &str) -> bool {
    split_top_level_commas(value)
        .map(|parts| parts.len() > 1)
        .unwrap_or(false)
}

/// Split a collection body at commas that are not nested or quoted.
fn split_top_level_commas(value: &str) -> Option<Vec<&str>> {
    Some(
        split_top_level_comma_ranges(value)?
            .into_iter()
            .map(|(part, _)| part)
            .collect(),
    )
}

/// Split a collection body while preserving each trimmed value's byte offset.
fn split_top_level_comma_ranges(value: &str) -> Option<Vec<(&str, usize)>> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0_u32;
    let mut quote = false;
    let mut escaped = false;

    for (index, character) in value.char_indices() {
        if quote {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quote = false;
            }
            continue;
        }

        match character {
            '"' => quote = true,
            '[' | '(' => depth = depth.checked_add(1)?,
            ']' | ')' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                let raw = &value[start..index];
                let leading = raw.len() - raw.trim_start().len();
                let part = raw.trim();
                if part.is_empty() {
                    return None;
                }
                parts.push((part, start + leading));
                start = index + character.len_utf8();
            }
            _ => {}
        }
    }

    if quote || depth != 0 {
        return None;
    }
    let raw_tail = &value[start..];
    let leading = raw_tail.len() - raw_tail.trim_start().len();
    let tail = raw_tail.trim();
    if !tail.is_empty() {
        parts.push((tail, start + leading));
    } else if !value.trim().is_empty() {
        return None;
    }
    Some(parts)
}

fn project_requirements(
    workspace: &Workspace,
    project_files: &[usize],
    files: &[SysmlFile],
    elements: &[SysmlElement],
    attributes: &[SysmlAttribute],
) -> Vec<SysmlRequirementRecord> {
    elements
        .iter()
        .filter(|element| {
            element.kind == "RequirementDefinition" || element.kind == "RequirementUsage"
        })
        .filter_map(|element| {
            let source = files
                .iter()
                .find(|file| file.name == element.file)?
                .text
                .as_str();
            let block = source.get(element.start as usize..element.end as usize)?;
            // The semantic metamodel represents a `verify R;` membership as a
            // RequirementUsage as well.  It is owned by the verification case,
            // not a standalone requirement record, so keep only declarations
            // whose source actually starts with `requirement`.
            if !block.trim_start().starts_with("requirement") {
                return None;
            }
            let fields = parse_block_fields(block);
            let owned_attributes = attributes
                .iter()
                .filter(|attribute| {
                    attribute.file == element.file
                        && attribute.start >= element.start
                        && attribute.end <= element.end
                })
                .cloned()
                .collect();
            let semantic_file = project_files
                .iter()
                .copied()
                .find(|&file| workspace.file_name(file) == element.file);
            let semantic_id = semantic_file.and_then(|file| {
                workspace
                    .file_elements(file)
                    .iter()
                    .copied()
                    .find(|id| id.index() as u32 == element.id)
            });
            let constraints = semantic_id
                .map(|id| project_requirement_constraints(workspace, elements, id))
                .unwrap_or_default();
            Some(SysmlRequirementRecord {
                element: element.clone(),
                documentation: semantic_id
                    .map(|id| element_documentation(workspace, id))
                    .unwrap_or_default(),
                subjects: fields.subjects,
                attributes: owned_attributes,
                constraints,
                verifies: fields.verifies,
                satisfies: fields.satisfies,
                realizations: fields.realizations,
            })
        })
        .collect()
}

fn project_requirement_constraints(
    workspace: &Workspace,
    elements: &[SysmlElement],
    requirement: ElementId,
) -> Vec<SysmlRequirementConstraint> {
    let model = workspace.model();
    let mut owners = vec![requirement];
    if model.kind(requirement).is_a(ElementKind::RequirementUsage) {
        owners.extend(
            model
                .types_of(requirement)
                .filter(|&ty| model.kind(ty).is_a(ElementKind::RequirementDefinition)),
        );
    }

    let mut constraints = Vec::new();
    for owner in owners {
        for &constraint_usage in model.owned(owner) {
            if sysml_model::membership_kind(model, constraint_usage)
                != ElementKind::RequirementConstraintMembership
            {
                continue;
            }
            let kind = match model.member_role(constraint_usage) {
                Some(Role::Require) => SysmlRequirementConstraintKind::Require,
                Some(Role::Assume) => SysmlRequirementConstraintKind::Assume,
                _ => continue,
            };
            let Some(usage_element) = elements
                .iter()
                .find(|element| element.id == constraint_usage.index() as u32)
                .cloned()
            else {
                continue;
            };
            let definition = workspace
                .references()
                .iter()
                .filter(|reference| reference.from == constraint_usage)
                .filter_map(|reference| {
                    elements
                        .iter()
                        .find(|element| element.id == reference.target.index() as u32)
                })
                .find(|element| {
                    element.kind == "ConstraintDefinition" || element.kind == "ConstraintUsage"
                })
                .cloned();
            let record = SysmlRequirementConstraint {
                kind: kind.to_owned(),
                usage: usage_element,
                definition,
            };
            if !constraints.contains(&record) {
                constraints.push(record);
            }
        }
    }
    constraints
}

fn project_verifications(
    workspace: &Workspace,
    project_files: &[usize],
    files: &[SysmlFile],
    elements: &[SysmlElement],
    source_revision: u64,
    source_fingerprint: u64,
) -> Vec<SysmlVerificationRecord> {
    elements
        .iter()
        .filter(|element| {
            element.kind == "VerificationCaseDefinition" || element.kind == "VerificationCaseUsage"
        })
        .filter_map(|element| {
            let source = files
                .iter()
                .find(|file| file.name == element.file)?
                .text
                .as_str();
            let block = source.get(element.start as usize..element.end as usize)?;
            let fields = parse_block_fields(block);
            let semantic_file = project_files
                .iter()
                .copied()
                .find(|&file| workspace.file_name(file) == element.file)?;
            let semantic_id = workspace
                .file_elements(semantic_file)
                .iter()
                .copied()
                .find(|id| id.index() as u32 == element.id)?;
            let verified_requirements = workspace
                .model()
                .verified_requirement(semantic_id)
                .iter()
                .map(|target| SysmlElementHandle {
                    source_revision,
                    source_fingerprint,
                    element_id: target.index() as u32,
                })
                .collect();
            Some(SysmlVerificationRecord {
                element: element.clone(),
                documentation: element_documentation(workspace, semantic_id),
                subjects: fields.subjects,
                verifies: fields.verifies,
                verified_requirements,
                realizations: fields.realizations,
            })
        })
        .collect()
}

/// Project every directly owned Documentation body from the semantic model.
/// This preserves inline and multiline prose without attributing nested docs to
/// their parent. The upstream single-document getter exposes only the first body.
fn element_documentation(workspace: &Workspace, owner: ElementId) -> Vec<String> {
    let model = workspace.model();
    model
        .owned(owner)
        .iter()
        .filter(|&&id| model.kind(id) == ElementKind::Documentation)
        .filter_map(|&id| model.body(id))
        .map(|body| {
            body.lines()
                .map(|line| {
                    let line = line.trim();
                    line.strip_prefix("* ").unwrap_or(line).trim()
                })
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_owned()
        })
        .filter(|body| !body.is_empty())
        .collect()
}

#[derive(Default)]
struct BlockFields {
    subjects: Vec<SysmlSubject>,
    verifies: Vec<String>,
    satisfies: Vec<String>,
    realizations: Vec<String>,
}

fn parse_block_fields(block: &str) -> BlockFields {
    let mut fields = BlockFields::default();
    for line in block.lines() {
        let line = line.trim();
        if line.starts_with("doc /*") {
            continue;
        }

        // SysML permits short usages such as
        // `requirement r : R { subject vehicle : Rover; }`.  The old
        // line-prefix parser only saw a field when the author put it on its
        // own line, which made the semantic report look clean while dropping
        // the subject/verify links. Split statements at their semicolon and
        // discard the declaration prefix before interpreting the field.
        for statement in line.split(';') {
            let statement = statement
                .split_once('{')
                .map(|(_, tail)| tail)
                .unwrap_or(statement)
                .trim()
                .trim_end_matches('}')
                .trim();
            if let Some(rest) = statement.strip_prefix("subject ") {
                let rest = rest.trim();
                let (name, type_name) = rest
                    .split_once(':')
                    .map(|(name, ty)| (name.trim(), Some(ty.trim().to_owned())))
                    .unwrap_or((rest, None));
                if !name.is_empty() {
                    fields.subjects.push(SysmlSubject {
                        name: name.to_owned(),
                        type_name,
                    });
                }
            } else if let Some(rest) = statement.strip_prefix("verify ") {
                let target = rest.trim();
                if !target.is_empty() {
                    fields.verifies.push(target.to_owned());
                }
            } else if let Some(rest) = statement.strip_prefix("satisfy ") {
                let target = rest.trim();
                if !target.is_empty() {
                    fields.satisfies.push(target.to_owned());
                }
            } else if let Some(rest) = statement.strip_prefix("realize ") {
                let target = rest.trim();
                if !target.is_empty() {
                    fields.realizations.push(target.to_owned());
                }
            }
        }
    }
    fields
}

fn diagnostic_from_finding(
    workspace: &Workspace,
    file: usize,
    range: TextRange,
    message: String,
    kind: SysmlDiagnosticKind,
) -> SysmlDiagnostic {
    SysmlDiagnostic {
        file: workspace.file_name(file).to_string(),
        kind,
        start: u32::from(range.start()),
        end: u32::from(range.end()),
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static CACHE_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn source_numeric_expressions_resolve_across_packages_and_collections() {
        let analysis = SysmlAnalysis::from_files([
            (
                "cad.sysml",
                "package Cad { private import ScalarValues::*; part def Study { attribute mm : Real = 1000.0; attribute radius : Real = 450.0; attribute base : Real = 1700.0; } }",
            ),
            (
                "runtime.sysml",
                "package Runtime { private import ScalarValues::*; private import VectorValues::CartesianThreeVectorValue; attribute def Position :> CartesianThreeVectorValue; part def Rover { attribute radius : Real = Cad::Study::radius / Cad::Study::mm; attribute diameter : Real = 2.0 * radius; attribute stations : Real[2] = (-Cad::Study::base / (2.0 * Cad::Study::mm), Cad::Study::base / (2.0 * Cad::Study::mm)); attribute mounts : Position[2] = ((radius, 1.0, diameter), (-radius, 1.0, diameter)); } }",
            ),
        ]);
        let value = |name: &str| {
            analysis
                .attributes()
                .iter()
                .find(|a| a.qualified_name == name)
                .unwrap()
                .value
                .as_ref()
                .unwrap()
        };
        assert_eq!(
            value("Runtime::Rover::radius")
                .number_value
                .unwrap()
                .as_f64(),
            0.45
        );
        assert_eq!(
            value("Runtime::Rover::diameter")
                .number_value
                .unwrap()
                .as_f64(),
            0.9
        );
        let stations = value("Runtime::Rover::stations").elements.as_ref().unwrap();
        assert_eq!(stations[0].number_value.unwrap().as_f64(), -0.85);
        assert_eq!(stations[1].number_value.unwrap().as_f64(), 0.85);
        let mounts = value("Runtime::Rover::mounts").elements.as_ref().unwrap();
        for (mount, expected_x) in mounts.iter().zip([0.45, -0.45]) {
            let coordinates = mount.elements.as_ref().unwrap();
            assert_eq!(coordinates[0].number_value.unwrap().as_f64(), expected_x);
            assert_eq!(coordinates[2].number_value.unwrap().as_f64(), 0.9);
        }
        assert_eq!(
            value("Runtime::Rover::radius").literal_kind,
            SysmlLiteralKind::Expression
        );
        assert_eq!(
            value("Runtime::Rover::radius").literal,
            "Cad::Study::radius / Cad::Study::mm"
        );
    }

    #[test]
    fn source_numeric_expressions_reject_cycles_zero_division_and_nonfinite_results() {
        let analysis = SysmlAnalysis::from_files([(
            "bad.sysml",
            "package Bad { private import ScalarValues::*; part def Values { attribute a : Real = b + 1.0; attribute b : Real = a + 1.0; attribute zero : Real = 1.0 / 0.0; attribute overflow : Real = 1e308 * 1e308; attribute missing : Real = unknown / 2.0; } }",
        )]);
        for attribute in analysis
            .attributes()
            .iter()
            .filter(|a| a.owner == "Bad::Values")
        {
            assert!(
                attribute.value.as_ref().unwrap().number_value.is_none(),
                "{}",
                attribute.name
            );
        }
    }

    #[test]
    fn malformed_source_is_reported_without_panicking() {
        let analysis = SysmlAnalysis::from_files_without_stdlib([("broken.sysml", "package {")]);
        assert!(analysis.has_errors());
        assert!(
            analysis
                .diagnostics()
                .iter()
                .any(|diagnostic| diagnostic.kind == SysmlDiagnosticKind::Syntax)
        );
    }

    #[test]
    fn source_revision_is_preserved() {
        let analysis = SysmlAnalysis::build([("a.sysml", "part def A {}")], false, 42);
        assert_eq!(analysis.source_revision(), 42);
    }

    #[test]
    fn content_closure_addresses_project_and_standard_library_sources_stably() {
        let first = SysmlAnalysis::build(
            [("z.sysml", "part def Z {}"), ("a.sysml", "part def A {}")],
            true,
            0,
        );
        let second = SysmlAnalysis::build(
            [("a.sysml", "part def A {}"), ("z.sysml", "part def Z {}")],
            true,
            0,
        );
        let first = first.content_closure().expect("complete source closure");
        let second = second.content_closure().expect("complete source closure");

        assert_eq!(first, second);
        assert_eq!(first.sources.len(), sysml_stdlib::FILES.len() + 2,);
        assert!(first.sources.windows(2).all(|pair| {
            (pair[0].namespace, pair[0].source_name.as_str())
                < (pair[1].namespace, pair[1].source_name.as_str())
        }));
        assert!(
            first
                .sources
                .iter()
                .any(|source| { source.namespace == SysmlSourceNamespace::StandardLibrary })
        );
    }

    #[test]
    fn content_closure_rejects_diagnostics_and_unidentified_project_sources() {
        let malformed = SysmlAnalysis::from_files_without_stdlib([("broken.sysml", "package {")]);
        assert_eq!(
            malformed.content_closure(),
            Err(SysmlContentClosureError::AnalysisHasDiagnostics),
        );

        let unidentified = SysmlAnalysis::build([("", "part def A {}")], false, 0);
        assert_eq!(
            unidentified.content_closure(),
            Err(SysmlContentClosureError::EmptySourceName {
                namespace: SysmlSourceNamespace::Project,
            }),
        );
    }

    #[test]
    fn content_closure_rejects_duplicate_project_source_names() {
        let analysis = SysmlAnalysis::build(
            [
                ("duplicate.sysml", "part def A {}"),
                ("duplicate.sysml", "part def B {}"),
            ],
            false,
            0,
        );
        assert_eq!(
            analysis.content_closure(),
            Err(SysmlContentClosureError::DuplicateSourceName {
                namespace: SysmlSourceNamespace::Project,
                source_name: "duplicate.sysml".to_owned(),
            }),
        );
    }

    #[test]
    fn content_closure_changes_when_exact_source_bytes_change() {
        let first = SysmlAnalysis::build([("model.sysml", "part def A {}")], false, 0)
            .content_closure()
            .expect("complete source closure");
        let second = SysmlAnalysis::build([("model.sysml", "part def B {}")], false, 0)
            .content_closure()
            .expect("complete source closure");

        assert_ne!(first.sources[0].cid, second.sources[0].cid);
    }

    #[test]
    fn documentation_preserves_owned_inline_and_multiline_bodies() {
        let analysis = SysmlAnalysis::build(
            [(
                "model.sysml",
                r#"
            package Mission {
                requirement def Envelope {
                    doc /* First line.
                         * Second line. */
                    doc additional /* **Explicit** additional statement. */
                    requirement child { doc /* Child statement. */ }
                }
                verification def VerifyEnvelope { doc /* Verification statement. */ }
            }
        "#,
            )],
            true,
            7,
        );
        assert!(!analysis.has_errors(), "{:?}", analysis.diagnostics());
        let envelope = analysis
            .requirements()
            .iter()
            .find(|record| record.element.qualified_name == "Mission::Envelope")
            .unwrap();
        assert_eq!(
            envelope.documentation,
            [
                "First line.\nSecond line.",
                "**Explicit** additional statement."
            ]
        );
        let child = analysis
            .requirements()
            .iter()
            .find(|record| record.element.qualified_name == "Mission::Envelope::child")
            .unwrap();
        assert_eq!(child.documentation, ["Child statement."]);
        assert_eq!(
            analysis.verifications()[0].documentation,
            ["Verification statement."]
        );
    }

    #[test]
    fn requirement_projection_preserves_required_constraint_and_objective_links() {
        let source = include_str!(
            "../../../assets/scripting/tests/fixtures/sysml_requirement_constraint.sysml"
        );
        let analysis =
            SysmlAnalysis::build([("sysml_requirement_constraint.sysml", source)], true, 7);
        assert!(
            !analysis.has_errors(),
            "fixture diagnostics: {:?}",
            analysis.diagnostics()
        );

        let requirement = analysis
            .requirements()
            .iter()
            .find(|record| {
                record.element.qualified_name == "SysmlRequirementConstraint::payloadCapacity"
            })
            .expect("requirement usage is projected");
        assert_eq!(requirement.constraints.len(), 1);
        assert_eq!(
            requirement.constraints[0].kind,
            SysmlRequirementConstraintKind::Require
        );
        assert_eq!(
            requirement.constraints[0]
                .definition
                .as_ref()
                .map(|element| element.qualified_name.as_str()),
            Some("SysmlRequirementConstraint::PayloadWithinCapacity")
        );

        let verification = analysis
            .verifications()
            .iter()
            .find(|record| {
                record.element.qualified_name == "SysmlRequirementConstraint::VerifyPayloadCapacity"
            })
            .expect("verification case is projected");
        assert_eq!(verification.verifies, ["payloadCapacity"]);
    }

    #[test]
    fn typed_fact_selection_follows_requirement_and_source_handles() {
        use crate::lint_facts::{SysmlFactSelection, SysmlFactTable, selected_sysml_facts};
        use lunco_hooks::HookValue;

        let source =
            include_str!("../../../assets/scripting/tests/fixtures/sysml_provenance.sysml");
        let analysis = SysmlAnalysis::build([("sysml_provenance.sysml", source)], true, 17);
        assert!(
            !analysis.has_errors(),
            "fixture diagnostics: {:?}",
            analysis.diagnostics()
        );

        let requirement = analysis
            .requirements()
            .iter()
            .find(|record| record.element.short_name.as_deref() == Some("GR-001"))
            .expect("standard short name identifies the requirement usage");
        let target_link = analysis
            .references()
            .iter()
            .find(|reference| reference.target == requirement.element.handle)
            .expect("typed reference resolves to the requirement usage");
        let evidence_owner = target_link
            .from_owner
            .expect("requirement target reference has an owning evidence part");
        let source_link = analysis
            .references()
            .iter()
            .find(|reference| {
                reference.from_owner == Some(evidence_owner)
                    && analysis
                        .elements()
                        .iter()
                        .find(|element| element.handle == reference.from)
                        .and_then(|element| element.qualified_name.rsplit("::").next())
                        == Some("sources")
            })
            .expect("evidence source relationship resolves to a source element");
        let source_owner = source_link.target;

        let source_attributes = selected_sysml_facts(
            &analysis,
            &SysmlFactSelection {
                tables: Some([SysmlFactTable::Attributes].into_iter().collect()),
                attribute_owner_handles: Some([source_owner].into_iter().collect()),
                ..SysmlFactSelection::default()
            },
        );
        let attributes = match source_attributes.get("attributes") {
            Some(HookValue::Array(records)) => records,
            other => panic!("expected selected attribute table, got {other:?}"),
        };
        assert_eq!(
            attributes.len(),
            2,
            "source role and locator belong to one typed source"
        );

        let source_references = selected_sysml_facts(
            &analysis,
            &SysmlFactSelection {
                tables: Some([SysmlFactTable::References].into_iter().collect()),
                reference_target_handles: Some([source_owner].into_iter().collect()),
                reference_from_owner_handles: Some([evidence_owner].into_iter().collect()),
                ..SysmlFactSelection::default()
            },
        );
        let references = match source_references.get("references") {
            Some(HookValue::Array(records)) => records,
            other => panic!("expected selected reference table, got {other:?}"),
        };
        assert_eq!(
            references.len(),
            1,
            "handle selectors retain only the authored source link"
        );
    }

    #[test]
    fn cached_analysis_reuses_same_revision_snapshot() {
        let _guard = CACHE_TEST_LOCK.lock().expect("cache test lock poisoned");
        let first = SysmlAnalysis::build_cached([("a.sysml", "part def A {}")], false, 0x1234);
        let second = SysmlAnalysis::build_cached([("a.sysml", "part def A {}")], false, 0x1234);
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn cached_analysis_never_reuses_revision_for_different_sources() {
        let _guard = CACHE_TEST_LOCK.lock().expect("cache test lock poisoned");
        let first = SysmlAnalysis::build_cached([("a.sysml", "part def A {}")], false, 0x1234);
        let second = SysmlAnalysis::build_cached([("a.sysml", "part def B {}")], false, 0x1234);
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(
            second
                .elements()
                .iter()
                .any(|element| element.qualified_name == "B")
        );
    }
}
