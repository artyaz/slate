//! SLA-70: versioned, project-scoped skill registry.
//!
//! Built-in Contract v1 packages loaded from disk and compatible project
//! overrides resolve through the exact same validator
//! ([`load_package_str`]). Built-ins are an immutable read-only baseline.
//! Each project has its own isolated override lineage per skill: a broken
//! override is rejected before any active pointer moves, so it can never
//! replace a working pinned skill or affect another project. A run starts
//! from an immutable [`SkillSnapshot`] whose pinned packages never change,
//! even if the project's active pointers later advance or roll back.
//! Rollback appends an audit record and never deletes a revision.

use crate::skill_loader::{
    canonical_skill_content_hash, validate_skill_package, SUPPORTED_CAPABILITIES,
    SUPPORTED_CONTRACTS,
};
use slate_domain::{ContentHash, PinnedSkillRef, ProjectId};
use slate_ports::{SkillPackage, SkillRegistry, SkillRegistryError};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Runtime contract this registry validates against.
pub const RUNTIME_CONTRACT: u32 = 1;

/// Maximum JSON nesting depth accepted by the raw duplicate-key scanner.
/// Deeper input is rejected as [`VersionedSkillRegistryError::InvalidPackage`]
/// instead of recursing until the thread stack overflows.
pub const MAX_JSON_DEPTH: usize = 64;

/// Maximum raw JSON byte size accepted for a skill package. Larger input
/// is rejected as [`VersionedSkillRegistryError::InvalidPackage`] before
/// the scanner copies it into a `Vec<char>`.
pub const MAX_PACKAGE_JSON_BYTES: usize = 2 * 1024 * 1024;

const PACKAGE_FIELDS: [&str; 9] = [
    "id",
    "version",
    "contract",
    "requires",
    "instructions",
    "input",
    "output",
    "examples",
    "evaluations",
];

#[derive(Debug)]
pub enum VersionedSkillRegistryError {
    InvalidPackage {
        reason: String,
    },
    IncompatibleContract {
        found: u32,
        supported: Vec<u32>,
    },
    CapabilityDenied {
        capability: String,
    },
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    PinNotFound {
        pinned_ref: PinnedSkillRef,
    },
    SkillNotFound {
        skill_id: String,
    },
    /// The pin is not in this project's lineage (and is not the current
    /// built-in baseline revision), e.g. another project's private
    /// override or an older unactivated built-in revision.
    PinNotInProjectHistory {
        project_id: ProjectId,
        pinned_ref: PinnedSkillRef,
    },
    /// Atomic compare-and-apply failed: the project's active pin for
    /// the skill no longer matches the expected baseline, so the
    /// candidate was not registered and the registry was not mutated.
    /// Boxed to keep this error type (returned by many registry
    /// operations) below clippy's `result_large_err` threshold.
    ActivePinChanged(Box<ActivePinConflict>),
    Io {
        path: PathBuf,
        reason: String,
    },
    LockPoisoned,
    /// Internal registry failure that is not attributable to the supplied
    /// package, e.g. a poisoned lock while capturing a run snapshot.
    Internal {
        reason: String,
    },
}

/// Payload of [`VersionedSkillRegistryError::ActivePinChanged`]:
/// the expected active pin that no longer matches and the pin that
/// is active instead (`None` on either side means no active pin).
#[derive(Debug)]
pub struct ActivePinConflict {
    pub project_id: ProjectId,
    pub skill_id: String,
    pub expected: Option<PinnedSkillRef>,
    pub actual: Option<PinnedSkillRef>,
}

impl VersionedSkillRegistryError {
    fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidPackage {
            reason: reason.into(),
        }
    }
    fn lock() -> Self {
        Self::LockPoisoned
    }
    fn internal(reason: impl Into<String>) -> Self {
        Self::Internal {
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for VersionedSkillRegistryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPackage { reason } => write!(f, "invalid skill package: {reason}"),
            Self::IncompatibleContract { found, supported } => {
                write!(
                    f,
                    "incompatible skill contract {found}; supported {supported:?}"
                )
            }
            Self::CapabilityDenied { capability } => {
                write!(f, "skill capability denied: {capability}")
            }
            Self::HashMismatch { expected, actual } => {
                write!(
                    f,
                    "skill hash mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::PinNotFound { pinned_ref } => {
                write!(
                    f,
                    "skill pin not found: {}@{}",
                    pinned_ref.skill_id, pinned_ref.version
                )
            }
            Self::SkillNotFound { skill_id } => write!(f, "unknown skill: {skill_id}"),
            Self::PinNotInProjectHistory {
                project_id,
                pinned_ref,
            } => write!(
                f,
                "skill pin {}@{} is not in project {project_id}'s history",
                pinned_ref.skill_id, pinned_ref.version
            ),
            Self::ActivePinChanged(conflict) => write!(
                f,
                "active pin for skill {} in project {} changed: expected {:?}, actual {:?}",
                conflict.skill_id, conflict.project_id, conflict.expected, conflict.actual
            ),
            Self::Io { path, reason } => write!(f, "cannot read {}: {reason}", path.display()),
            Self::LockPoisoned => write!(f, "versioned skill registry lock poisoned"),
            Self::Internal { reason } => {
                write!(f, "internal versioned skill registry error: {reason}")
            }
        }
    }
}
impl std::error::Error for VersionedSkillRegistryError {}

impl From<SkillRegistryError> for VersionedSkillRegistryError {
    fn from(err: SkillRegistryError) -> Self {
        match err {
            SkillRegistryError::NotFound { pinned_ref } => Self::PinNotFound { pinned_ref },
            SkillRegistryError::HashMismatch { expected, actual } => {
                Self::HashMismatch { expected, actual }
            }
            SkillRegistryError::CapabilityDenied { capability } => {
                Self::CapabilityDenied { capability }
            }
            SkillRegistryError::IncompatibleContract { found, supported } => {
                Self::IncompatibleContract { found, supported }
            }
            SkillRegistryError::InvalidPackage { reason } => Self::InvalidPackage { reason },
        }
    }
}

impl From<VersionedSkillRegistryError> for SkillRegistryError {
    fn from(err: VersionedSkillRegistryError) -> Self {
        match err {
            VersionedSkillRegistryError::InvalidPackage { reason } => {
                SkillRegistryError::InvalidPackage { reason }
            }
            VersionedSkillRegistryError::IncompatibleContract { found, supported } => {
                SkillRegistryError::IncompatibleContract { found, supported }
            }
            VersionedSkillRegistryError::CapabilityDenied { capability } => {
                SkillRegistryError::CapabilityDenied { capability }
            }
            VersionedSkillRegistryError::HashMismatch { expected, actual } => {
                SkillRegistryError::HashMismatch { expected, actual }
            }
            VersionedSkillRegistryError::PinNotFound { pinned_ref } => {
                SkillRegistryError::NotFound { pinned_ref }
            }
            VersionedSkillRegistryError::SkillNotFound { skill_id } => {
                SkillRegistryError::InvalidPackage {
                    reason: format!("unknown skill: {skill_id}"),
                }
            }
            VersionedSkillRegistryError::PinNotInProjectHistory { pinned_ref, .. } => {
                SkillRegistryError::NotFound { pinned_ref }
            }
            VersionedSkillRegistryError::ActivePinChanged(conflict) => {
                SkillRegistryError::InvalidPackage {
                    reason: format!(
                        "active pin for skill {} in project {} changed: expected {:?}, actual {:?}",
                        conflict.skill_id, conflict.project_id, conflict.expected, conflict.actual
                    ),
                }
            }
            VersionedSkillRegistryError::Io { path, reason } => {
                SkillRegistryError::InvalidPackage {
                    reason: format!("cannot read {}: {reason}", path.display()),
                }
            }
            VersionedSkillRegistryError::LockPoisoned => SkillRegistryError::InvalidPackage {
                reason: "versioned skill registry lock poisoned".to_string(),
            },
            VersionedSkillRegistryError::Internal { reason } => {
                SkillRegistryError::InvalidPackage {
                    reason: format!("internal versioned skill registry error: {reason}"),
                }
            }
        }
    }
}

/// Result type for versioned-registry operations. Public because it
/// appears in public API signatures.
pub type VersionedResult<T> = Result<T, VersionedSkillRegistryError>;

fn invalid<T>(reason: impl Into<String>) -> VersionedResult<T> {
    Err(VersionedSkillRegistryError::invalid(reason))
}

fn has_line_terminator(s: &str) -> bool {
    s.chars()
        .any(|c| c == '\r' || c == '\n' || c == '\u{2028}' || c == '\u{2029}')
}

fn is_segment(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// `^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)+$`
fn is_skill_id(s: &str) -> bool {
    !has_line_terminator(s) && {
        let mut parts = s.split('.');
        let first_ok = parts.next().is_some_and(is_segment);
        let mut count = usize::from(first_ok);
        let mut ok = first_ok;
        for part in parts {
            count += 1;
            ok = ok && is_segment(part);
        }
        ok && count >= 2
    }
}

/// `^[a-z][a-z0-9-]*(\.[a-z][a-z0-9-]*)*$`
fn is_capability_token(s: &str) -> bool {
    !has_line_terminator(s) && !s.is_empty() && s.split('.').all(is_segment)
}

fn is_field_name(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() => {}
        _ => return false,
    }
    !has_line_terminator(s) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn nonempty_text(s: &str) -> bool {
    s.chars().any(|c| !c.is_whitespace())
}

fn is_valid_semver(s: &str) -> bool {
    if has_line_terminator(s) || s.is_empty() {
        return false;
    }
    let (without_build, build_ok) = match s.split_once('+') {
        Some((head, build)) => {
            let ok = !build.is_empty()
                && build.split('.').all(|id| {
                    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                });
            (head, ok)
        }
        None => (s, true),
    };
    if !build_ok {
        return false;
    }
    let (core, prerelease_ok) = match without_build.split_once('-') {
        Some((head, pre)) => {
            let ok = !pre.is_empty()
                && pre.split('.').all(|id| {
                    !id.is_empty()
                        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                        && !(id.chars().all(|c| c.is_ascii_digit())
                            && id.len() > 1
                            && id.starts_with('0'))
                });
            (head, ok)
        }
        None => (without_build, true),
    };
    if !prerelease_ok {
        return false;
    }
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars().all(|c| c.is_ascii_digit())
                && !(p.len() > 1 && p.starts_with('0'))
        })
}

struct ParsedVersion {
    core: (String, String, String),
    prerelease: Option<Vec<String>>,
}

/// Exact comparison of decimal digit strings without leading zeros
/// (guaranteed by [`is_valid_semver`]): longer means larger, equal
/// lengths compare lexically. Works for arbitrarily long components
/// that would overflow `u64`.
fn cmp_numeric_str(a: &str, b: &str) -> std::cmp::Ordering {
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

fn is_numeric_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// SemVer 2.0.0 precedence (build metadata ignored). Unparseable inputs
/// fall back to lexical order so baseline selection stays deterministic.
fn semver_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    fn parse(v: &str) -> Option<ParsedVersion> {
        let without_build = v.split('+').next()?;
        let (core, pre) = match without_build.split_once('-') {
            Some((c, p)) => (c, Some(p.split('.').map(str::to_string).collect())),
            None => (without_build, None),
        };
        let mut nums = core.split('.');
        let first = nums.next()?;
        let second = nums.next()?;
        let third = nums.next()?;
        if nums.next().is_some()
            || !is_numeric_id(first)
            || !is_numeric_id(second)
            || !is_numeric_id(third)
        {
            return None;
        }
        let core = (first.to_string(), second.to_string(), third.to_string());
        Some(ParsedVersion {
            core,
            prerelease: pre,
        })
    }
    let (
        Some(ParsedVersion {
            core: core_a,
            prerelease: pre_a,
        }),
        Some(ParsedVersion {
            core: core_b,
            prerelease: pre_b,
        }),
    ) = (parse(a), parse(b))
    else {
        return a.cmp(b);
    };
    match cmp_numeric_str(&core_a.0, &core_b.0)
        .then_with(|| cmp_numeric_str(&core_a.1, &core_b.1))
        .then_with(|| cmp_numeric_str(&core_a.2, &core_b.2))
    {
        Ordering::Equal => {}
        other => return other,
    }
    match (pre_a, pre_b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(ids_a), Some(ids_b)) => {
            for (x, y) in ids_a.iter().zip(&ids_b) {
                let ord = match (is_numeric_id(x), is_numeric_id(y)) {
                    (true, true) => cmp_numeric_str(x, y),
                    (true, false) => Ordering::Less,
                    (false, true) => Ordering::Greater,
                    _ => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            ids_a.len().cmp(&ids_b.len())
        }
    }
}

/// Canonical JSON text: object keys sorted at every depth, so the content
/// hash does not depend on source key order or serde_json map ordering.
pub fn canonical_json_string(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_string(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::String(s) => serde_json::to_string(s).unwrap_or_default(),
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json_string).collect();
            format!("[{}]", parts.join(","))
        }
        serde_json::Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .iter()
                .map(|k| {
                    format!(
                        "{}:{}",
                        serde_json::to_string(*k).unwrap_or_default(),
                        canonical_json_string(&map[*k])
                    )
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

/// Reject duplicate keys at any nesting level. serde_json silently keeps
/// the last value for a repeated key, so duplicates are detected by
/// scanning the raw text before parsing (string escapes decoded, so
/// `"id"` and `"i\u0064"` still collide).
///
/// Raw input is bounded first: at most [`MAX_PACKAGE_JSON_BYTES`] bytes
/// and [`MAX_JSON_DEPTH`] nesting levels. Oversized or over-deep input
/// returns `Err(InvalidPackage)` instead of recursing on the stack until
/// it overflows or copying an arbitrarily large document into a
/// `Vec<char>`.
fn reject_duplicate_keys(raw: &str) -> VersionedResult<()> {
    if raw.len() > MAX_PACKAGE_JSON_BYTES {
        return invalid(format!(
            "skill package JSON exceeds {MAX_PACKAGE_JSON_BYTES} bytes ({} bytes)",
            raw.len()
        ));
    }
    struct Scanner {
        chars: Vec<char>,
        pos: usize,
    }
    impl Scanner {
        fn peek(&self) -> Option<char> {
            self.chars.get(self.pos).copied()
        }
        fn bump(&mut self) -> Option<char> {
            let c = self.peek();
            if c.is_some() {
                self.pos += 1;
            }
            c
        }
        fn skip_ws(&mut self) {
            while self.peek().is_some_and(|c| c.is_whitespace()) {
                self.pos += 1;
            }
        }
        fn expect(&mut self, want: char) -> VersionedResult<()> {
            self.skip_ws();
            match self.bump() {
                Some(c) if c == want => Ok(()),
                other => invalid(format!(
                    "malformed JSON: expected '{want}', found {other:?}"
                )),
            }
        }
        fn string(&mut self) -> VersionedResult<String> {
            self.skip_ws();
            if self.bump() != Some('"') {
                return invalid("malformed JSON: expected string");
            }
            let mut out = String::new();
            loop {
                match self.bump() {
                    None => return invalid("malformed JSON: unterminated string"),
                    Some('"') => return Ok(out),
                    Some('\\') => match self.bump() {
                        Some('"') => out.push('"'),
                        Some('\\') => out.push('\\'),
                        Some('/') => out.push('/'),
                        Some('b') => out.push('\u{8}'),
                        Some('f') => out.push('\u{c}'),
                        Some('n') => out.push('\n'),
                        Some('r') => out.push('\r'),
                        Some('t') => out.push('\t'),
                        Some('u') => {
                            let cp = self.hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.bump() != Some('\\') || self.bump() != Some('u') {
                                    return invalid("malformed JSON: bad surrogate pair");
                                }
                                let lo = self.hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&lo) {
                                    return invalid("malformed JSON: bad surrogate pair");
                                }
                                let combined = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                out.push(char::from_u32(combined).ok_or_else(|| {
                                    VersionedSkillRegistryError::invalid(
                                        "malformed JSON: bad \\u escape",
                                    )
                                })?);
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return invalid("malformed JSON: lone surrogate");
                            } else {
                                out.push(char::from_u32(cp).ok_or_else(|| {
                                    VersionedSkillRegistryError::invalid(
                                        "malformed JSON: bad \\u escape",
                                    )
                                })?);
                            }
                        }
                        other => return invalid(format!("malformed JSON: bad escape {other:?}")),
                    },
                    Some(c) => out.push(c),
                }
            }
        }
        fn hex4(&mut self) -> VersionedResult<u32> {
            let mut value: u32 = 0;
            for _ in 0..4 {
                match self.bump().and_then(|c| c.to_digit(16)) {
                    Some(d) => value = value * 16 + d,
                    None => return invalid("malformed JSON: bad \\u escape"),
                }
            }
            Ok(value)
        }
        fn value(&mut self, depth: usize) -> VersionedResult<()> {
            if depth > MAX_JSON_DEPTH {
                return invalid(format!(
                    "malformed JSON: nesting deeper than {MAX_JSON_DEPTH} levels"
                ));
            }
            self.skip_ws();
            match self.peek() {
                Some('{') => {
                    self.bump();
                    let mut seen: HashSet<String> = HashSet::new();
                    self.skip_ws();
                    if self.peek() == Some('}') {
                        self.bump();
                        return Ok(());
                    }
                    loop {
                        let key = self.string()?;
                        if !seen.insert(key.clone()) {
                            return invalid(format!("duplicate JSON key: {key:?}"));
                        }
                        self.expect(':')?;
                        self.value(depth + 1)?;
                        self.skip_ws();
                        match self.bump() {
                            Some(',') => {}
                            Some('}') => return Ok(()),
                            other => {
                                return invalid(format!(
                                    "malformed JSON: expected ',' or '}}', found {other:?}"
                                ))
                            }
                        }
                    }
                }
                Some('[') => {
                    self.bump();
                    self.skip_ws();
                    if self.peek() == Some(']') {
                        self.bump();
                        return Ok(());
                    }
                    loop {
                        self.value(depth + 1)?;
                        self.skip_ws();
                        match self.bump() {
                            Some(',') => {}
                            Some(']') => return Ok(()),
                            other => {
                                return invalid(format!(
                                    "malformed JSON: expected ',' or ']', found {other:?}"
                                ))
                            }
                        }
                    }
                }
                Some('"') => {
                    self.string()?;
                    Ok(())
                }
                Some(_) => {
                    // Number / true / false / null: serde_json validates
                    // the exact token after this scan succeeds.
                    while self
                        .peek()
                        .is_some_and(|c| !c.is_whitespace() && c != ',' && c != ']' && c != '}')
                    {
                        self.pos += 1;
                    }
                    Ok(())
                }
                None => invalid("malformed JSON: unexpected end of input"),
            }
        }
    }
    let mut scanner = Scanner {
        chars: raw.chars().collect(),
        pos: 0,
    };
    scanner.value(1)?;
    scanner.skip_ws();
    if scanner.pos != scanner.chars.len() {
        return invalid("malformed JSON: trailing characters");
    }
    Ok(())
}

const DESCRIPTOR_TOKENS: [&str; 5] = ["text", "positiveInteger", "ref", "beat", "story|explainer"];
const LIST_DESCRIPTOR_TOKENS: [&str; 4] = ["text[]", "positiveInteger[]", "ref[]", "beat[]"];

fn validate_descriptor(desc: &serde_json::Value, path: &str) -> VersionedResult<()> {
    match desc {
        serde_json::Value::String(token)
            if DESCRIPTOR_TOKENS.contains(&token.as_str())
                || LIST_DESCRIPTOR_TOKENS.contains(&token.as_str()) =>
        {
            Ok(())
        }
        serde_json::Value::Object(fields) => validate_object_descriptor(fields, path),
        _ => invalid(format!("invalid descriptor at {path}: {desc}")),
    }
}

fn validate_object_descriptor(
    fields: &serde_json::Map<String, serde_json::Value>,
    path: &str,
) -> VersionedResult<()> {
    if fields.is_empty() {
        return invalid(format!(
            "descriptor at {path} must declare at least one field"
        ));
    }
    for (name, sub) in fields {
        if !is_field_name(name) {
            return invalid(format!("invalid descriptor field name {name:?} at {path}"));
        }
        validate_descriptor(sub, &format!("{path}.{name}"))?;
    }
    Ok(())
}

fn json_int(value: &serde_json::Value) -> Option<i128> {
    value
        .as_i64()
        .map(i128::from)
        .or_else(|| value.as_u64().map(i128::from))
}

fn require_exact_fields(
    obj: &serde_json::Map<String, serde_json::Value>,
    required: &[&str],
    path: &str,
) -> VersionedResult<()> {
    for name in required {
        if !obj.contains_key(*name) {
            return invalid(format!("{path} is missing required field {name:?}"));
        }
    }
    for name in obj.keys() {
        if !required.contains(&name.as_str()) {
            return invalid(format!("{path} has unknown field {name:?}"));
        }
    }
    Ok(())
}

fn as_nonempty_text(value: &serde_json::Value, name: &str) -> VersionedResult<String> {
    match value.as_str() {
        Some(s) if nonempty_text(s) => Ok(s.to_string()),
        _ => invalid(format!("field {name:?} must be nonempty text")),
    }
}

/// Validate one raw Contract v1 skill package and build its immutable
/// [`SkillPackage`] with the canonical SHA-256 `content_hash` pin.
///
/// This is the single validator used for built-in packages and project
/// overrides alike. Ordered pipeline (Contract 1 README): reject
/// duplicate JSON keys; route on integer `contract` (unsupported versions
/// stop with [`VersionedSkillRegistryError::IncompatibleContract`]);
/// envelope validation against `skill-package.v1.schema.json` (unknown or
/// missing fields, malformed id/SemVer/line-terminators, duplicate
/// capabilities, empty examples/evaluations, invalid descriptor tokens);
/// capability allowlist (`publish` and anything else unsupported is denied
/// unconditionally); `compatibility` bounds against runtime contract 1;
/// finally the
/// canonical content hash is computed, and a supplied `content_hash`
/// field, when present, must equal it. That optional pin-verification
/// field is not part of the hashed package content.
pub fn load_package_str(raw: &str) -> VersionedResult<SkillPackage> {
    reject_duplicate_keys(raw)?;
    let parsed: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| VersionedSkillRegistryError::invalid(format!("malformed JSON: {e}")))?;
    let serde_json::Value::Object(mut obj) = parsed else {
        return invalid("skill package must be a top-level JSON object");
    };
    // Route on contract before any v1 envelope validation.
    let Some(contract_value) = obj.get("contract") else {
        return invalid("skill package is missing required field \"contract\"");
    };
    let Some(found_signed) = json_int(contract_value) else {
        return invalid("skill package field \"contract\" must be an integer");
    };
    if found_signed != i128::from(RUNTIME_CONTRACT) {
        return Err(VersionedSkillRegistryError::IncompatibleContract {
            found: u32::try_from(found_signed).unwrap_or(u32::MAX),
            supported: SUPPORTED_CONTRACTS.to_vec(),
        });
    }
    let provided_hash = obj.remove("content_hash");
    for name in obj.keys() {
        if name != "compatibility" && !PACKAGE_FIELDS.contains(&name.as_str()) {
            return invalid(format!("skill package has unknown field {name:?}"));
        }
    }
    for name in PACKAGE_FIELDS {
        if !obj.contains_key(name) {
            return invalid(format!("skill package is missing required field {name:?}"));
        }
    }
    let skill_id = match obj["id"].as_str() {
        Some(s) if is_skill_id(s) => s.to_string(),
        _ => {
            return invalid(format!(
            "skill package id {:?} is not a valid namespaced identifier without line terminators",
            obj["id"]
        ))
        }
    };
    let version = match obj["version"].as_str() {
        Some(s) if is_valid_semver(s) => s.to_string(),
        _ => {
            return invalid(format!(
                "skill package version {:?} is not valid SemVer 2.0.0 without line terminators",
                obj["version"]
            ))
        }
    };
    let instructions = as_nonempty_text(&obj["instructions"], "instructions")?;
    let serde_json::Value::Array(requires_raw) = &obj["requires"] else {
        return invalid("skill package field \"requires\" must be an array");
    };
    let mut requires: Vec<String> = Vec::with_capacity(requires_raw.len());
    let mut seen_caps: HashSet<&str> = HashSet::new();
    for cap in requires_raw {
        let Some(cap) = cap.as_str().filter(|s| is_capability_token(s)) else {
            return invalid(format!("invalid capability token {cap}"));
        };
        if !seen_caps.insert(cap) {
            return invalid(format!("duplicate capability {cap:?}"));
        }
        requires.push(cap.to_string());
    }
    let (serde_json::Value::Object(input_desc), serde_json::Value::Object(output_desc)) =
        (&obj["input"], &obj["output"])
    else {
        return invalid("skill package input and output must be object descriptors");
    };
    validate_object_descriptor(input_desc, "input")?;
    validate_object_descriptor(output_desc, "output")?;
    // Examples: exact envelope fields and unique keys. Worked-example
    // values are checked against the descriptors by the runner at
    // execution time (Contract 1 README steps 5-7), not here.
    let serde_json::Value::Array(examples_raw) = &obj["examples"] else {
        return invalid("skill package field \"examples\" must be an array");
    };
    if examples_raw.is_empty() {
        return invalid("skill package needs at least one example");
    }
    let mut examples: Vec<String> = Vec::with_capacity(examples_raw.len());
    let mut seen_keys: HashSet<String> = HashSet::new();
    for (i, example) in examples_raw.iter().enumerate() {
        let serde_json::Value::Object(ex) = example else {
            return invalid(format!("example {i} must be an object"));
        };
        require_exact_fields(ex, &["key", "input", "output"], &format!("example {i}"))?;
        let key = as_nonempty_text(&ex["key"], "key")?;
        if !seen_keys.insert(key.clone()) {
            return invalid(format!("duplicate example key {key:?}"));
        }
        if !ex["input"].is_object() || !ex["output"].is_object() {
            return invalid(format!("example {key:?} input and output must be objects"));
        }
        examples.push(canonical_json_string(example));
    }
    // Evaluations: exact envelope fields, stable unique ids.
    let serde_json::Value::Array(evaluations_raw) = &obj["evaluations"] else {
        return invalid("skill package field \"evaluations\" must be an array");
    };
    if evaluations_raw.is_empty() {
        return invalid("skill package needs at least one evaluation");
    }
    let mut evaluations: Vec<String> = Vec::with_capacity(evaluations_raw.len());
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (i, evaluation) in evaluations_raw.iter().enumerate() {
        let serde_json::Value::Object(ev) = evaluation else {
            return invalid(format!("evaluation {i} must be an object"));
        };
        require_exact_fields(ev, &["id", "given", "expect"], &format!("evaluation {i}"))?;
        let id = match ev["id"].as_str() {
            Some(s) if !has_line_terminator(s) && is_segment(s) => s.to_string(),
            _ => return invalid(format!("evaluation {i} has invalid id {:?}", ev["id"])),
        };
        if !seen_ids.insert(id.clone()) {
            return invalid(format!("duplicate evaluation id {id:?}"));
        }
        as_nonempty_text(&ev["given"], "given")?;
        as_nonempty_text(&ev["expect"], "expect")?;
        evaluations.push(canonical_json_string(evaluation));
    }
    // Capability allowlist: unsupported tokens (including `publish`) are
    // denied unconditionally, before any run-policy grant is consulted.
    for capability in &requires {
        if !SUPPORTED_CAPABILITIES.contains(&capability.as_str()) {
            return Err(VersionedSkillRegistryError::CapabilityDenied {
                capability: capability.clone(),
            });
        }
    }
    // Optional runtime-contract compatibility bounds.
    if let Some(compat) = obj.get("compatibility") {
        let serde_json::Value::Object(compat) = compat else {
            return invalid("skill package compatibility must be an object");
        };
        if compat.is_empty() {
            return invalid("skill package compatibility must declare at least one bound");
        }
        for (name, value) in compat {
            if name != "minRuntimeContract" && name != "maxRuntimeContract" {
                return invalid(format!(
                    "skill package compatibility has unknown field {name:?}"
                ));
            }
            match json_int(value) {
                Some(n) if n >= 1 => {}
                _ => {
                    return invalid(format!(
                        "compatibility bound {name:?} must be an integer >= 1"
                    ))
                }
            }
        }
        let min = compat.get("minRuntimeContract").and_then(json_int);
        let max = compat.get("maxRuntimeContract").and_then(json_int);
        if min.is_some_and(|n| i128::from(RUNTIME_CONTRACT) < n)
            || max.is_some_and(|n| i128::from(RUNTIME_CONTRACT) > n)
        {
            return Err(VersionedSkillRegistryError::IncompatibleContract {
                found: RUNTIME_CONTRACT,
                supported: SUPPORTED_CONTRACTS.to_vec(),
            });
        }
    }
    let mut package = SkillPackage {
        pinned_ref: PinnedSkillRef {
            skill_id,
            version,
            content_hash: ContentHash::new("0".repeat(64))
                .expect("64 zeroes is a valid content hash"),
        },
        contract: RUNTIME_CONTRACT,
        requires_capabilities: requires,
        instructions,
        input_schema: canonical_json_string(&obj["input"]),
        output_schema: canonical_json_string(&obj["output"]),
        examples,
        evaluations,
    };
    let actual = canonical_skill_content_hash(&package);
    if let Some(provided) = provided_hash {
        let expected = provided
            .as_str()
            .filter(|s| !has_line_terminator(s))
            .and_then(|s| ContentHash::new(s.to_string()).ok());
        let Some(expected) = expected else {
            return invalid(format!(
                "supplied content_hash {provided} is not a SHA-256 hex digest"
            ));
        };
        if expected != actual {
            return Err(VersionedSkillRegistryError::HashMismatch { expected, actual });
        }
    }
    package.pinned_ref.content_hash = actual;
    // Final gate through the shared loader validator (contract, capability
    // allowlist + run policy over every supported capability, nonemptiness).
    let all_supported: Vec<String> = SUPPORTED_CAPABILITIES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    validate_skill_package(&package, &all_supported).map_err(VersionedSkillRegistryError::from)?;
    Ok(package)
}

/// Load and validate one skill package file through [`load_package_str`].
///
/// The file size is checked against [`MAX_PACKAGE_JSON_BYTES`] before
/// reading, and the read itself is bounded with
/// `take(MAX_PACKAGE_JSON_BYTES + 1)`, so an oversized package file on
/// disk cannot exhaust memory before the size check rejects it (the
/// extra byte lets a file that grows between the metadata check and
/// the read still fail the check in [`load_package_str`]).
pub fn load_package_file(path: &Path) -> VersionedResult<SkillPackage> {
    use std::io::Read;
    let file = std::fs::File::open(path).map_err(|e| VersionedSkillRegistryError::Io {
        path: path.to_path_buf(),
        reason: e.to_string(),
    })?;
    let len = file
        .metadata()
        .map_err(|e| VersionedSkillRegistryError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?
        .len();
    if len > MAX_PACKAGE_JSON_BYTES as u64 {
        return invalid(format!(
            "skill package JSON exceeds {MAX_PACKAGE_JSON_BYTES} bytes ({len} bytes)"
        ));
    }
    let mut raw = String::new();
    file.take((MAX_PACKAGE_JSON_BYTES as u64).saturating_add(1))
        .read_to_string(&mut raw)
        .map_err(|e| VersionedSkillRegistryError::Io {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
    load_package_str(&raw)
}

/// Parse one stored JSON entry (schema, example, or evaluation) the same
/// way the raw loader parses its source text: duplicate keys anywhere
/// are rejected before `serde_json` parsing.
fn parse_stored_json(raw: &str, what: &str) -> VersionedResult<serde_json::Value> {
    reject_duplicate_keys(raw).map_err(|e| match e {
        VersionedSkillRegistryError::InvalidPackage { reason } => {
            VersionedSkillRegistryError::invalid(format!("{what}: {reason}"))
        }
        other => other,
    })?;
    serde_json::from_str(raw)
        .map_err(|e| VersionedSkillRegistryError::invalid(format!("{what}: malformed JSON: {e}")))
}

fn validate_typed_schema(raw: &str, name: &str) -> VersionedResult<()> {
    let parsed = parse_stored_json(raw, &format!("skill package field {name:?}"))?;
    let serde_json::Value::Object(fields) = &parsed else {
        return invalid(format!(
            "skill package {name} must be an object descriptor: {raw}"
        ));
    };
    validate_object_descriptor(fields, name)
}

/// Validate a typed [`SkillPackage`] with the full structural checks the
/// raw loader applies in [`load_package_str`]: contract, capability
/// allowlist, pattern checks on id/version/capabilities, nonempty
/// instructions, object-descriptor `input_schema`/`output_schema`,
/// canonical example and evaluation entries with nonempty unique keys
/// and ids, and the canonical hash must equal the pin. Typed
/// registration therefore cannot bypass raw-package validation by
/// smuggling malformed schemas or entries past the shared loader.
fn validate_typed_package(package: &SkillPackage) -> VersionedResult<()> {
    if !is_skill_id(&package.pinned_ref.skill_id) {
        return invalid(format!(
            "invalid skill id {:?}",
            package.pinned_ref.skill_id
        ));
    }
    if !is_valid_semver(&package.pinned_ref.version) {
        return invalid(format!(
            "invalid skill version {:?}",
            package.pinned_ref.version
        ));
    }
    if !nonempty_text(&package.instructions) {
        return invalid("field \"instructions\" must be nonempty text");
    }
    let mut seen: HashSet<&str> = HashSet::new();
    for cap in &package.requires_capabilities {
        if !is_capability_token(cap) {
            return invalid(format!("invalid capability token {cap:?}"));
        }
        if !seen.insert(cap.as_str()) {
            return invalid(format!("duplicate capability {cap:?}"));
        }
    }
    validate_typed_schema(&package.input_schema, "input")?;
    validate_typed_schema(&package.output_schema, "output")?;
    if package.examples.is_empty() {
        return invalid("skill package needs at least one example");
    }
    let mut seen_keys: HashSet<String> = HashSet::new();
    for (i, example) in package.examples.iter().enumerate() {
        let parsed = parse_stored_json(example, &format!("example {i}"))?;
        let serde_json::Value::Object(entry) = &parsed else {
            return invalid(format!("example {i} must be an object"));
        };
        require_exact_fields(entry, &["key", "input", "output"], &format!("example {i}"))?;
        let key = as_nonempty_text(&entry["key"], "key")?;
        if !seen_keys.insert(key.clone()) {
            return invalid(format!("duplicate example key {key:?}"));
        }
        if !entry["input"].is_object() || !entry["output"].is_object() {
            return invalid(format!("example {key:?} input and output must be objects"));
        }
    }
    if package.evaluations.is_empty() {
        return invalid("skill package needs at least one evaluation");
    }
    let mut seen_ids: HashSet<String> = HashSet::new();
    for (i, evaluation) in package.evaluations.iter().enumerate() {
        let parsed = parse_stored_json(evaluation, &format!("evaluation {i}"))?;
        let serde_json::Value::Object(entry) = &parsed else {
            return invalid(format!("evaluation {i} must be an object"));
        };
        require_exact_fields(
            entry,
            &["id", "given", "expect"],
            &format!("evaluation {i}"),
        )?;
        let id = match entry["id"].as_str() {
            Some(s) if !has_line_terminator(s) && is_segment(s) => s.to_string(),
            _ => return invalid(format!("evaluation {i} has invalid id {:?}", entry["id"])),
        };
        if !seen_ids.insert(id.clone()) {
            return invalid(format!("duplicate evaluation id {id:?}"));
        }
        as_nonempty_text(&entry["given"], "given")?;
        as_nonempty_text(&entry["expect"], "expect")?;
    }
    let all_supported: Vec<String> = SUPPORTED_CAPABILITIES
        .iter()
        .map(|s| (*s).to_string())
        .collect();
    validate_skill_package(package, &all_supported).map_err(VersionedSkillRegistryError::from)?;
    let actual = canonical_skill_content_hash(package);
    if actual != package.pinned_ref.content_hash {
        return Err(VersionedSkillRegistryError::HashMismatch {
            expected: package.pinned_ref.content_hash.clone(),
            actual,
        });
    }
    Ok(())
}

/// How a revision entered a project's lineage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevisionKind {
    /// Immutable built-in baseline revision.
    Builtin,
    /// A validated project override.
    Override,
    /// Rollback restored this previously validated revision as active.
    Rollback,
}

/// One append-only audit entry in a project's per-skill lineage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkillRevisionRecord {
    pub sequence: u64,
    pub kind: RevisionKind,
    pub pinned_ref: PinnedSkillRef,
}

/// Immutable snapshot of one project's active skill pins, captured when a
/// run starts. Holds cloned packages, so later overrides, rejected broken
/// overrides, and rollbacks can never change what this snapshot resolves.
#[derive(Clone, Debug)]
pub struct SkillSnapshot {
    project_id: ProjectId,
    packages: BTreeMap<String, SkillPackage>,
}

impl SkillSnapshot {
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn skill_ids(&self) -> Vec<&str> {
        self.packages.keys().map(String::as_str).collect()
    }
    pub fn pins(&self) -> Vec<PinnedSkillRef> {
        self.packages
            .values()
            .map(|p| p.pinned_ref.clone())
            .collect()
    }
    pub fn pin_for(&self, skill_id: &str) -> Option<&PinnedSkillRef> {
        self.packages.get(skill_id).map(|p| &p.pinned_ref)
    }
    pub fn len(&self) -> usize {
        self.packages.len()
    }
    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }
    /// Resolve the exact pinned package this snapshot captured.
    pub fn resolve(&self, skill_id: &str) -> VersionedResult<SkillPackage> {
        let package = self.packages.get(skill_id).ok_or_else(|| {
            VersionedSkillRegistryError::SkillNotFound {
                skill_id: skill_id.to_string(),
            }
        })?;
        verify_package_hash(package)?;
        Ok(package.clone())
    }
}

fn verify_package_hash(package: &SkillPackage) -> VersionedResult<()> {
    let actual = canonical_skill_content_hash(package);
    if actual != package.pinned_ref.content_hash {
        return Err(VersionedSkillRegistryError::HashMismatch {
            expected: package.pinned_ref.content_hash.clone(),
            actual,
        });
    }
    Ok(())
}

#[derive(Debug, Default)]
struct ProjectState {
    active: BTreeMap<String, PinnedSkillRef>,
    history: BTreeMap<String, Vec<SkillRevisionRecord>>,
}

#[derive(Debug, Default)]
struct State {
    /// Every validated immutable package, by exact pin. Never deleted.
    packages: BTreeMap<(String, String, String), SkillPackage>,
    /// All built-in revisions per skill, and the baseline revision
    /// (highest SemVer) a project falls back to without an override.
    builtin_refs: BTreeMap<String, Vec<PinnedSkillRef>>,
    builtin_active: BTreeMap<String, PinnedSkillRef>,
    projects: BTreeMap<ProjectId, ProjectState>,
}

impl State {
    fn store(&mut self, package: &SkillPackage) -> VersionedResult<()> {
        let key = (
            package.pinned_ref.skill_id.clone(),
            package.pinned_ref.version.clone(),
            package.pinned_ref.content_hash.as_str().to_string(),
        );
        match self.packages.get(&key) {
            Some(existing) if existing != package => invalid(
                "conflicting package under an existing skill pin: same (skill_id, version, content_hash) with different content",
            ),
            Some(_) => Ok(()),
            None => {
                self.packages.insert(key, package.clone());
                Ok(())
            }
        }
    }

    fn ensure_baseline_record(&mut self, project_id: &ProjectId, skill_id: &str) {
        let Some(baseline) = self.builtin_active.get(skill_id).cloned() else {
            return;
        };
        let project = self.projects.entry(project_id.clone()).or_default();
        let records = project.history.entry(skill_id.to_string()).or_default();
        if records.is_empty() {
            records.push(SkillRevisionRecord {
                sequence: 1,
                kind: RevisionKind::Builtin,
                pinned_ref: baseline,
            });
        }
    }

    fn register_builtin(&mut self, package: SkillPackage) -> VersionedResult<PinnedSkillRef> {
        self.store(&package)?;
        let pinned = package.pinned_ref.clone();
        let refs = self
            .builtin_refs
            .entry(pinned.skill_id.clone())
            .or_default();
        if !refs.contains(&pinned) {
            refs.push(pinned.clone());
            refs.sort_by(|a, b| {
                semver_cmp(&a.version, &b.version).then_with(|| a.content_hash.cmp(&b.content_hash))
            });
        }
        let active = self
            .builtin_active
            .entry(pinned.skill_id.clone())
            .or_insert_with(|| pinned.clone());
        if semver_cmp(&pinned.version, &active.version) == std::cmp::Ordering::Greater {
            *active = pinned.clone();
        }
        Ok(pinned)
    }

    fn apply_override(
        &mut self,
        project_id: &ProjectId,
        package: SkillPackage,
    ) -> VersionedResult<PinnedSkillRef> {
        self.ensure_baseline_record(project_id, &package.pinned_ref.skill_id);
        self.store(&package)?;
        let pinned = package.pinned_ref.clone();
        let project = self.projects.entry(project_id.clone()).or_default();
        let records = project.history.entry(pinned.skill_id.clone()).or_default();
        let previous_active = project.active.get(&pinned.skill_id).cloned();
        project
            .active
            .insert(pinned.skill_id.clone(), pinned.clone());
        // Audit every active-pointer change, including reactivating a
        // previously-seen pin (A -> B -> A): the history must never omit
        // a change of the effective skill. Re-registering the pin that
        // is already active changes nothing and stays idempotent.
        if previous_active.as_ref() != Some(&pinned) {
            let sequence = records.len() as u64 + 1;
            records.push(SkillRevisionRecord {
                sequence,
                kind: RevisionKind::Override,
                pinned_ref: pinned.clone(),
            });
        }
        Ok(pinned)
    }

    fn project_allows_pin(&self, project_id: &ProjectId, pinned: &PinnedSkillRef) -> bool {
        // Only the current active built-in baseline is allowed for every
        // project; older unactivated built-in revisions are not, unless
        // they appear in this project's own recorded history below.
        if self.builtin_active.get(&pinned.skill_id) == Some(pinned) {
            return true;
        }
        self.projects.get(project_id).is_some_and(|project| {
            project
                .history
                .get(&pinned.skill_id)
                .is_some_and(|records| records.iter().any(|r| &r.pinned_ref == pinned))
                || project.active.get(&pinned.skill_id) == Some(pinned)
        })
    }

    fn active_ref(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
    ) -> VersionedResult<PinnedSkillRef> {
        if let Some(pinned) = self
            .projects
            .get(project_id)
            .and_then(|p| p.active.get(skill_id))
        {
            return Ok(pinned.clone());
        }
        self.builtin_active.get(skill_id).cloned().ok_or_else(|| {
            VersionedSkillRegistryError::SkillNotFound {
                skill_id: skill_id.to_string(),
            }
        })
    }

    fn package_for_pin(&self, pinned: &PinnedSkillRef) -> VersionedResult<SkillPackage> {
        let key = (
            pinned.skill_id.clone(),
            pinned.version.clone(),
            pinned.content_hash.as_str().to_string(),
        );
        let package = self
            .packages
            .get(&key)
            .ok_or_else(|| VersionedSkillRegistryError::PinNotFound {
                pinned_ref: pinned.clone(),
            })?
            .clone();
        verify_package_hash(&package)?;
        Ok(package)
    }
}

fn collect_skill_json_files(dir: &Path) -> VersionedResult<Vec<PathBuf>> {
    if dir.is_file() {
        return Ok(vec![dir.to_path_buf()]);
    }
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = std::fs::read_dir(&current).map_err(|e| VersionedSkillRegistryError::Io {
            path: current.clone(),
            reason: e.to_string(),
        })?;
        for entry in entries {
            let entry = entry.map_err(|e| VersionedSkillRegistryError::Io {
                path: current.clone(),
                reason: e.to_string(),
            })?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().is_some_and(|n| n == "skill.json") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Immutable, project-scoped versioned skill registry. See the module
/// docs. All pins ever validated stay resolvable by exact pin forever;
/// only a project's active pointer moves.
#[derive(Clone, Debug, Default)]
pub struct VersionedSkillRegistry {
    state: Arc<Mutex<State>>,
}

impl VersionedSkillRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registry preloaded with every `skill.json` under `dir` (recursive).
    pub fn from_builtin_dir(dir: &Path) -> VersionedResult<Self> {
        let registry = Self::new();
        registry.load_builtin_dir(dir)?;
        Ok(registry)
    }

    /// Load and register built-in packages from a file or a directory tree
    /// of `skill.json` files. Every file is validated before any of them is
    /// registered, so one broken package loads nothing. Returns the loaded
    /// pins in sorted path order.
    pub fn load_builtin_dir(&self, dir: &Path) -> VersionedResult<Vec<PinnedSkillRef>> {
        let files = collect_skill_json_files(dir)?;
        let mut packages = Vec::with_capacity(files.len());
        for file in &files {
            packages.push(load_package_file(file)?);
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        let mut pins = Vec::with_capacity(packages.len());
        for package in packages {
            pins.push(state.register_builtin(package)?);
        }
        Ok(pins)
    }

    /// Load one package file and register it as a built-in baseline revision.
    pub fn load_builtin_package_file(&self, path: &Path) -> VersionedResult<PinnedSkillRef> {
        let package = load_package_file(path)?;
        self.register_builtin_package(package)
    }

    /// Register an already-built typed package as a built-in baseline
    /// revision after the same validation as [`load_package_str`].
    pub fn register_builtin_package(
        &self,
        package: SkillPackage,
    ) -> VersionedResult<PinnedSkillRef> {
        validate_typed_package(&package)?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        state.register_builtin(package)
    }

    /// Built-in baseline pin for a skill (highest loaded SemVer), if any.
    pub fn builtin_ref(&self, skill_id: &str) -> Option<PinnedSkillRef> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.builtin_active.get(skill_id).cloned())
    }

    pub fn builtin_skill_ids(&self) -> Vec<String> {
        self.state
            .lock()
            .map(|s| s.builtin_active.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Every pin visible to one project: all built-in revisions, plus
    /// the pins in this project's own history (and active pointers).
    /// Another project's private overrides are never included. This is
    /// the project-scoped counterpart of the unscoped trait listing,
    /// which exposes built-ins only; run-time resolution for a project
    /// should use this or [`Self::snapshot_for_run`].
    pub fn list_for_project(&self, project_id: &ProjectId) -> VersionedResult<Vec<PinnedSkillRef>> {
        let state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        let mut pins: Vec<PinnedSkillRef> = Vec::new();
        let push_unique = |pin: &PinnedSkillRef, pins: &mut Vec<PinnedSkillRef>| {
            if !pins.contains(pin) {
                pins.push(pin.clone());
            }
        };
        for refs in state.builtin_refs.values() {
            for pin in refs {
                push_unique(pin, &mut pins);
            }
        }
        if let Some(project) = state.projects.get(project_id) {
            for records in project.history.values() {
                for record in records {
                    push_unique(&record.pinned_ref, &mut pins);
                }
            }
            for pin in project.active.values() {
                push_unique(pin, &mut pins);
            }
        }
        pins.sort_by(|a, b| {
            a.skill_id
                .cmp(&b.skill_id)
                .then_with(|| semver_cmp(&a.version, &b.version))
                .then_with(|| a.content_hash.cmp(&b.content_hash))
        });
        Ok(pins)
    }

    /// [`Self::list_for_project`] restricted to one skill: all built-in
    /// revisions of the skill plus this project's own pins for it.
    pub fn list_versions_for_project(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
    ) -> VersionedResult<Vec<PinnedSkillRef>> {
        Ok(self
            .list_for_project(project_id)?
            .into_iter()
            .filter(|pin| pin.skill_id == skill_id)
            .collect())
    }

    /// Register a project override from raw Contract v1 JSON. The candidate
    /// is fully validated before any state changes: on error the project's
    /// active revision is untouched and no other project is affected. On
    /// success a new immutable revision is appended to the project's
    /// lineage and becomes its active pin for that skill.
    pub fn register_project_override(
        &self,
        project_id: &ProjectId,
        raw_json: &str,
    ) -> VersionedResult<PinnedSkillRef> {
        let package = load_package_str(raw_json)?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        state.apply_override(project_id, package)
    }

    /// Typed-package form of [`Self::register_project_override`], with the
    /// same validate-before-mutate guarantee (including hash verification).
    pub fn register_project_package(
        &self,
        project_id: &ProjectId,
        package: SkillPackage,
    ) -> VersionedResult<PinnedSkillRef> {
        validate_typed_package(&package)?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        state.apply_override(project_id, package)
    }

    /// Atomic compare-and-apply form of [`Self::register_project_package`].
    ///
    /// The registry lock is acquired once: the project's current active
    /// pin for the package's skill must still equal `expected_active`
    /// (same skill id, version, and content hash), or be `None` when
    /// `expected_active` is `None` (promoting a brand-new skill with no
    /// active pin). Only on a match is the package validated, stored,
    /// and activated. On a mismatch the registry is not mutated at all
    /// and [`VersionedSkillRegistryError::ActivePinChanged`] is returned,
    /// so an evaluation captured against a stale baseline can never
    /// overwrite a newer pin installed after the baseline was read.
    pub fn register_project_package_if_active_matches(
        &self,
        project_id: &ProjectId,
        expected_active: Option<&PinnedSkillRef>,
        package: SkillPackage,
    ) -> VersionedResult<PinnedSkillRef> {
        validate_typed_package(&package)?;
        let skill_id = package.pinned_ref.skill_id.clone();
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        let actual = state.active_ref(project_id, &skill_id).ok();
        let matches = match (expected_active, &actual) {
            (None, None) => true,
            (Some(expected), Some(actual)) => expected == actual,
            _ => false,
        };
        if !matches {
            return Err(VersionedSkillRegistryError::ActivePinChanged(Box::new(
                ActivePinConflict {
                    project_id: project_id.clone(),
                    skill_id,
                    expected: expected_active.cloned(),
                    actual,
                },
            )));
        }
        state.apply_override(project_id, package)
    }

    /// Roll a project's active pin for one skill back to a revision in
    /// that project's own history (its overrides, plus any baseline
    /// recorded there) or to the current active built-in baseline.
    /// Appends a rollback audit record; prior revisions are retained.
    /// Pins from another project's lineage and older unactivated
    /// built-in revisions are rejected.
    pub fn rollback_project_skill(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
        target_ref: &PinnedSkillRef,
    ) -> VersionedResult<PinnedSkillRef> {
        if target_ref.skill_id != skill_id {
            return invalid(format!(
                "rollback target skill {:?} does not match {skill_id:?}",
                target_ref.skill_id
            ));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        if !state.project_allows_pin(project_id, target_ref) {
            return Err(VersionedSkillRegistryError::PinNotInProjectHistory {
                project_id: project_id.clone(),
                pinned_ref: target_ref.clone(),
            });
        }
        state.ensure_baseline_record(project_id, skill_id);
        let project = state.projects.entry(project_id.clone()).or_default();
        project
            .active
            .insert(skill_id.to_string(), target_ref.clone());
        let records = project.history.entry(skill_id.to_string()).or_default();
        let sequence = records.len() as u64 + 1;
        records.push(SkillRevisionRecord {
            sequence,
            kind: RevisionKind::Rollback,
            pinned_ref: target_ref.clone(),
        });
        Ok(target_ref.clone())
    }

    /// The project's current active pin: its override when present, else
    /// the built-in baseline.
    pub fn active_ref(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
    ) -> VersionedResult<PinnedSkillRef> {
        let state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        state.active_ref(project_id, skill_id)
    }

    pub fn resolve_active(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
    ) -> VersionedResult<SkillPackage> {
        // Active-pin lookup and package fetch happen under ONE lock
        // acquisition, so a concurrent built-in baseline update cannot
        // race between the two reads and leave the captured pin no
        // longer the current baseline when it is resolved.
        let state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        let pinned = state.active_ref(project_id, skill_id)?;
        if !state.project_allows_pin(project_id, &pinned) {
            return Err(VersionedSkillRegistryError::PinNotInProjectHistory {
                project_id: project_id.clone(),
                pinned_ref: pinned,
            });
        }
        state.package_for_pin(&pinned)
    }

    /// Resolve one exact pin only when it belongs to this project's lineage
    /// or is the current built-in baseline revision. Another project's
    /// private override and older unactivated built-in revisions are
    /// rejected even though the pin exists in the store.
    pub fn resolve_for_project(
        &self,
        project_id: &ProjectId,
        pinned: &PinnedSkillRef,
    ) -> VersionedResult<SkillPackage> {
        let state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        if !state.project_allows_pin(project_id, pinned) {
            return Err(VersionedSkillRegistryError::PinNotInProjectHistory {
                project_id: project_id.clone(),
                pinned_ref: pinned.clone(),
            });
        }
        state.package_for_pin(pinned)
    }

    /// Append-only audit history for one project skill, starting with the
    /// built-in baseline record when a baseline exists.
    pub fn history(
        &self,
        project_id: &ProjectId,
        skill_id: &str,
    ) -> VersionedResult<Vec<SkillRevisionRecord>> {
        let state = self
            .state
            .lock()
            .map_err(|_| VersionedSkillRegistryError::lock())?;
        if let Some(records) = state
            .projects
            .get(project_id)
            .and_then(|p| p.history.get(skill_id))
            .filter(|records| !records.is_empty())
        {
            return Ok(records.clone());
        }
        match state.builtin_active.get(skill_id) {
            Some(baseline) => Ok(vec![SkillRevisionRecord {
                sequence: 1,
                kind: RevisionKind::Builtin,
                pinned_ref: baseline.clone(),
            }]),
            None => Err(VersionedSkillRegistryError::SkillNotFound {
                skill_id: skill_id.to_string(),
            }),
        }
    }

    /// Capture the project's current active pins as an immutable snapshot
    /// for one run. Later overrides and rollbacks never mutate it.
    ///
    /// Fallible: a poisoned registry lock returns
    /// `Err(VersionedSkillRegistryError::Internal(..))` instead of a
    /// silently empty snapshot, and a pin whose package fails
    /// verification propagates its error instead of being dropped, so a
    /// partial snapshot is never mistaken for a complete one.
    pub fn snapshot_for_run(&self, project_id: &ProjectId) -> VersionedResult<SkillSnapshot> {
        let state = self.state.lock().map_err(|_| {
            VersionedSkillRegistryError::internal(
                "versioned skill registry lock poisoned while capturing a run snapshot",
            )
        })?;
        let mut pins: BTreeMap<String, PinnedSkillRef> = state.builtin_active.clone();
        if let Some(project) = state.projects.get(project_id) {
            for (skill_id, pinned) in &project.active {
                pins.insert(skill_id.clone(), pinned.clone());
            }
        }
        let mut packages = BTreeMap::new();
        for (skill_id, pinned) in &pins {
            let package = state.package_for_pin(pinned)?;
            packages.insert(skill_id.clone(), package);
        }
        Ok(SkillSnapshot {
            project_id: project_id.clone(),
            packages,
        })
    }

    /// Resolve a skill from a run snapshot: always the snapshot's exact
    /// pinned package, regardless of the project's current active pointer.
    pub fn resolve_for_snapshot(
        &self,
        snapshot: &SkillSnapshot,
        skill_id: &str,
    ) -> VersionedResult<SkillPackage> {
        snapshot.resolve(skill_id)
    }
}

#[allow(async_fn_in_trait)]
impl SkillRegistry for VersionedSkillRegistry {
    /// Exact-pin resolution over every validated immutable revision. This
    /// is the run-time path for snapshot pins: a pinned ref captured before
    /// an override or rollback still resolves to its original package.
    async fn resolve(&self, pinned: &PinnedSkillRef) -> Result<SkillPackage, SkillRegistryError> {
        let state = self
            .state
            .lock()
            .map_err(|_| SkillRegistryError::from(VersionedSkillRegistryError::lock()))?;
        state
            .package_for_pin(pinned)
            .map_err(SkillRegistryError::from)
    }

    /// Unscoped listing: built-in (non-project-private) revisions
    /// only. Project-private overrides must never leak through this
    /// project-unaware interface; project-scoped listings use the
    /// explicit [`VersionedSkillRegistry::list_for_project`] /
    /// [`VersionedSkillRegistry::list_versions_for_project`] API (or
    /// [`VersionedSkillRegistry::snapshot_for_run`]).
    async fn list_versions(
        &self,
        skill_id: &str,
    ) -> Result<Vec<PinnedSkillRef>, SkillRegistryError> {
        let state = self
            .state
            .lock()
            .map_err(|_| SkillRegistryError::from(VersionedSkillRegistryError::lock()))?;
        Ok(state
            .builtin_refs
            .get(skill_id)
            .cloned()
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn malformed_surrogate_pairs_are_rejected_without_panic() {
        // High surrogate followed by \u0000 (not a low surrogate): the
        // `lo - 0xDC00` subtraction must never run on this input.
        let bad_pair = r#"{"id":"slate.x\uD800\u0000"}"#;
        assert!(matches!(
            reject_duplicate_keys(bad_pair),
            Err(VersionedSkillRegistryError::InvalidPackage { .. })
        ));
        // High surrogate followed by a non-escape and by end of string.
        for raw in [
            r#"{"id":"slate.x\uD800n"}"#,
            r#"{"id":"slate.x\uD800"}"#,
            r#"{"id":"slate.x\uDBFF\u0041"}"#,
        ] {
            assert!(
                matches!(
                    reject_duplicate_keys(raw),
                    Err(VersionedSkillRegistryError::InvalidPackage { .. })
                ),
                "must reject without panic: {raw}"
            );
        }
        // Lone low surrogate.
        assert!(matches!(
            reject_duplicate_keys(r#"{"id":"slate.x\uDC00"}"#),
            Err(VersionedSkillRegistryError::InvalidPackage { .. })
        ));
        assert!(matches!(
            reject_duplicate_keys(r#"{"id":"slate.x\uDFFF"}"#),
            Err(VersionedSkillRegistryError::InvalidPackage { .. })
        ));
        // A well-formed pair (U+10000) is accepted by the scanner.
        assert!(reject_duplicate_keys(r#"{"id":"slate.x\uD800\uDC00"}"#).is_ok());
        // The public loader path rejects the malformed pair too, as
        // InvalidPackage and without panicking.
        assert!(matches!(
            load_package_str(bad_pair),
            Err(VersionedSkillRegistryError::InvalidPackage { .. })
        ));
    }

    #[test]
    fn semver_cmp_handles_oversized_numeric_components() {
        // Core components beyond u64 range must compare by exact value.
        assert_eq!(
            semver_cmp("100000000000000000000.0.0", "2.0.0"),
            Ordering::Greater
        );
        assert_eq!(
            semver_cmp("2.0.0", "100000000000000000000.0.0"),
            Ordering::Less
        );
        // 2^64, one past the largest u64.
        assert_eq!(
            semver_cmp("18446744073709551616.0.0", "9.0.0"),
            Ordering::Greater
        );
        assert_eq!(
            semver_cmp("0.100000000000000000000.0", "0.2.0"),
            Ordering::Greater
        );
        assert_eq!(
            semver_cmp("0.0.100000000000000000000", "0.0.2"),
            Ordering::Greater
        );
        // Same-length oversized components compare lexically.
        assert_eq!(
            semver_cmp("100000000000000000001.0.0", "100000000000000000000.0.0"),
            Ordering::Greater
        );
        assert_eq!(semver_cmp("1.0.0", "1.0.0"), Ordering::Equal);
    }

    #[test]
    fn semver_cmp_handles_oversized_numeric_prerelease() {
        assert_eq!(
            semver_cmp("1.0.0-100000000000000000000", "1.0.0-99"),
            Ordering::Greater
        );
        assert_eq!(
            semver_cmp("1.0.0-18446744073709551616", "1.0.0-9"),
            Ordering::Greater
        );
        // Numeric identifiers still sort below alphanumeric ones, and a
        // version with a prerelease precedes the plain release.
        assert_eq!(semver_cmp("1.0.0-99", "1.0.0-alpha"), Ordering::Less);
        assert_eq!(
            semver_cmp("1.0.0-100000000000000000000", "1.0.0"),
            Ordering::Less
        );
        assert_eq!(
            semver_cmp("1.0.0-alpha.100000000000000000000", "1.0.0-alpha.99"),
            Ordering::Greater
        );
    }

    #[test]
    fn deeply_nested_json_is_rejected_without_stack_overflow() {
        // 128 levels of nesting (and far deeper) must fail closed with
        // InvalidPackage, never overflow the scanner's call stack.
        let nested_array = format!("{}0{}", "[".repeat(128), "]".repeat(128));
        assert!(
            matches!(
                load_package_str(&nested_array),
                Err(VersionedSkillRegistryError::InvalidPackage { .. })
            ),
            "128 nested arrays must be rejected cleanly"
        );
        let nested_object = format!("{}0{}", "{\"a\":".repeat(128), "}".repeat(128));
        assert!(
            matches!(
                load_package_str(&nested_object),
                Err(VersionedSkillRegistryError::InvalidPackage { .. })
            ),
            "128 nested objects must be rejected cleanly"
        );
        let very_deep = format!("{}0{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(
            matches!(
                load_package_str(&very_deep),
                Err(VersionedSkillRegistryError::InvalidPackage { .. })
            ),
            "10,000 nested arrays must be rejected cleanly"
        );
        assert!(matches!(
            reject_duplicate_keys(&nested_array),
            Err(VersionedSkillRegistryError::InvalidPackage { .. })
        ));
    }

    #[test]
    fn oversized_json_is_rejected_before_scanning() {
        let raw = " ".repeat(MAX_PACKAGE_JSON_BYTES + 1);
        let err = load_package_str(&raw).expect_err("oversized JSON must be rejected");
        assert!(
            matches!(&err, VersionedSkillRegistryError::InvalidPackage { reason } if reason.contains("exceeds")),
            "got {err:?}"
        );
    }

    fn unit_probe_raw(version: &str, marker: &str) -> String {
        serde_json::to_string(&serde_json::json!({
            "id": "slate.unit-probe",
            "version": version,
            "contract": 1,
            "requires": [],
            "instructions": format!("{marker} Do the visible thing."),
            "input": {"premise": "text"},
            "output": {"result": "text"},
            "examples": [{"key": "k1", "input": {"premise": "x"}, "output": {"result": "y"}}],
            "evaluations": [{"id": "e1", "given": "g", "expect": "e"}]
        }))
        .expect("unit probe package serializes")
    }

    #[test]
    fn reactivating_a_known_override_appends_an_audit_transition() {
        let registry = VersionedSkillRegistry::new();
        let proj = ProjectId::new("proj-unit".to_string()).expect("valid project id");
        let raw_a = unit_probe_raw("1.1.0", "ALPHA.");
        let raw_b = unit_probe_raw("1.2.0", "BETA.");
        let pin_a = registry
            .register_project_override(&proj, &raw_a)
            .expect("override A valid");
        let pin_b = registry
            .register_project_override(&proj, &raw_b)
            .expect("override B valid");
        let pin_a_again = registry
            .register_project_override(&proj, &raw_a)
            .expect("reactivating override A valid");
        assert_eq!(pin_a, pin_a_again);
        assert_ne!(pin_a, pin_b);

        let history = registry.history(&proj, "slate.unit-probe").unwrap();
        assert_eq!(
            history.len(),
            3,
            "A -> B -> A must record 3 audit transitions: {history:?}"
        );
        let pins: Vec<PinnedSkillRef> = history.iter().map(|r| r.pinned_ref.clone()).collect();
        assert_eq!(
            pins,
            vec![pin_a.clone(), pin_b.clone(), pin_a_again.clone()]
        );
        let sequences: Vec<u64> = history.iter().map(|r| r.sequence).collect();
        assert_eq!(sequences, vec![1, 2, 3]);
        assert!(history.iter().all(|r| r.kind == RevisionKind::Override));

        // Re-registering the pin that is already active changes nothing
        // and appends no duplicate audit entry.
        registry
            .register_project_override(&proj, &raw_a)
            .expect("idempotent re-register valid");
        assert_eq!(
            registry.history(&proj, "slate.unit-probe").unwrap().len(),
            3
        );
        assert_eq!(
            registry.active_ref(&proj, "slate.unit-probe").unwrap(),
            pin_a
        );
    }

    #[test]
    fn snapshot_for_run_errors_on_a_poisoned_lock_instead_of_empty_snapshot() {
        let registry = VersionedSkillRegistry::new();
        let proj = ProjectId::new("proj-unit".to_string()).expect("valid project id");
        let state = Arc::clone(&registry.state);
        let poisoner = std::thread::spawn(move || {
            let _guard = state.lock().expect("lock before poisoning");
            panic!("poison the registry lock");
        });
        assert!(poisoner.join().is_err(), "poisoning thread must panic");
        let err = registry
            .snapshot_for_run(&proj)
            .expect_err("poisoned lock must surface as an error, not an empty snapshot");
        assert!(
            matches!(err, VersionedSkillRegistryError::Internal { .. }),
            "got {err:?}"
        );
    }

    #[tokio::test]
    async fn unscoped_list_versions_hides_project_private_overrides() {
        let registry = VersionedSkillRegistry::new();
        let proj_a = ProjectId::new("proj-a".to_string()).expect("valid project id");
        let proj_b = ProjectId::new("proj-b".to_string()).expect("valid project id");
        let builtin_pin = registry
            .register_builtin_package(
                load_package_str(&unit_probe_raw("1.0.0", "BUILTIN.")).expect("builtin valid"),
            )
            .expect("builtin registers");
        let override_pin = registry
            .register_project_override(&proj_a, &unit_probe_raw("1.1.0", "PROJECT A PRIVATE."))
            .expect("override valid");

        // The unscoped trait listing sees built-ins only: proj-a's
        // private override must not leak through it.
        let unscoped = <VersionedSkillRegistry as slate_ports::SkillRegistry>::list_versions(
            &registry,
            "slate.unit-probe",
        )
        .await
        .expect("unscoped listing succeeds");
        assert_eq!(unscoped, vec![builtin_pin.clone()]);
        assert!(
            !unscoped.contains(&override_pin),
            "project-private override leaked into unscoped list: {unscoped:?}"
        );

        // The explicit project-scoped listing does include proj-a's own
        // override, and still excludes it for any other project.
        let for_a = registry.list_for_project(&proj_a).expect("proj-a listing");
        assert!(for_a.contains(&builtin_pin));
        assert!(for_a.contains(&override_pin));
        assert_eq!(
            registry
                .list_versions_for_project(&proj_a, "slate.unit-probe")
                .expect("proj-a versions"),
            vec![builtin_pin.clone(), override_pin.clone()]
        );
        let for_b = registry.list_for_project(&proj_b).expect("proj-b listing");
        assert!(for_b.contains(&builtin_pin));
        assert!(
            !for_b.contains(&override_pin),
            "proj-a override leaked into proj-b listing: {for_b:?}"
        );

        // Project-scoped active resolution is unaffected.
        assert_eq!(
            registry.active_ref(&proj_a, "slate.unit-probe").unwrap(),
            override_pin
        );
        assert_eq!(
            registry
                .resolve_active(&proj_a, "slate.unit-probe")
                .unwrap()
                .pinned_ref,
            override_pin
        );
    }

    #[test]
    fn oversized_package_file_is_rejected_without_buffering_it_all() {
        let dir = std::env::temp_dir().join(format!(
            "slate-sla70-oversized-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock after epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("temp dir creates");
        let file = dir.join("skill.json");
        std::fs::write(&file, " ".repeat(MAX_PACKAGE_JSON_BYTES + 1))
            .expect("oversized file writes");
        let err = load_package_file(&file).expect_err("oversized package file must be rejected");
        assert!(
            matches!(&err, VersionedSkillRegistryError::InvalidPackage { reason } if reason.contains("exceeds")),
            "got {err:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
