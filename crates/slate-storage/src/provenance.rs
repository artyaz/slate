//! Durable artifact provenance ledger (SLA-53).
//!
//! A provenance publish is verified-write-then-publish: the blob is staged
//! in `staging/`, synced, and published into `blobs/<hash>` without a
//! grant, then re-verified through `LocalArtifactStore::verify`, and only
//! then are the project grant and the SQLite provenance record committed
//! in one `BEGIN IMMEDIATE` transaction. An interrupted write therefore
//! never appears complete: no grant, no provenance row, and no blob.
//!
//! All SQL below is static `&'static str` literals with bound `?1`/`?2`
//! parameters; no SQL is built dynamically.

use slate_domain::*;
use slate_ports::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::artifact_store::LocalArtifactStore;
use crate::sha256_hex;

/// Maximum transitive lineage depth resolved by `trace_lineage`.
pub const MAX_LINEAGE_DEPTH: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishWithProvenance {
    pub content: Vec<u8>,
    pub media_type: String,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub stage: StageId,
    pub attempt_id: AttemptId,
    pub directory_rev: u64,
    pub short_rev: u64,
    pub upstream_artifact_hashes: Vec<ContentHash>,
    pub upstream_refs: Vec<String>,
    pub generator_settings_json: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactProvenanceRecord {
    pub artifact_hash: ContentHash,
    pub size_bytes: u64,
    pub media_type: String,
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub run_id: RunId,
    pub stage: StageId,
    pub attempt_id: AttemptId,
    pub directory_rev: u64,
    pub short_rev: u64,
    pub upstream_artifact_hashes: Vec<ContentHash>,
    pub upstream_refs: Vec<String>,
    pub generator_settings_json: String,
    pub published_at_ms: i64,
}

impl ArtifactProvenanceRecord {
    pub fn artifact_ref(&self) -> ArtifactRef {
        ArtifactRef {
            hash: self.artifact_hash.clone(),
            size_bytes: self.size_bytes,
            media_type: self.media_type.clone(),
            producing_stage: self.stage.clone(),
        }
    }
    pub fn producing_stage(&self) -> &StageId {
        &self.stage
    }
    /// `(directory_rev, short_rev)` this artifact was generated against.
    pub fn upstream_revisions(&self) -> (u64, u64) {
        (self.directory_rev, self.short_rev)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactLineage {
    /// The artifact's own provenance record (`records[0]`).
    pub artifact: ArtifactProvenanceRecord,
    /// Root first, then transitive ancestors in depth-first order.
    pub records: Vec<ArtifactProvenanceRecord>,
    /// Every record after the root, in the same depth-first order.
    pub upstream: Vec<ArtifactProvenanceRecord>,
}

impl ArtifactLineage {
    pub fn hashes(&self) -> Vec<ContentHash> {
        self.records
            .iter()
            .map(|r| r.artifact_hash.clone())
            .collect()
    }
    pub fn contains(&self, hash: &ContentHash) -> bool {
        self.records.iter().any(|r| &r.artifact_hash == hash)
    }
}

#[derive(Debug)]
pub enum ArtifactProvenanceError {
    NotFound {
        hash: ContentHash,
    },
    Unauthorized {
        hash: ContentHash,
    },
    InvalidSettings {
        reason: String,
    },
    InvalidInput {
        reason: String,
    },
    Conflict {
        reason: String,
    },
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    SizeMismatch {
        expected: u64,
        actual: u64,
    },
    StorageFailed {
        reason: String,
    },
}

impl std::fmt::Display for ArtifactProvenanceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound { hash } => write!(f, "artifact provenance not found: {hash}"),
            Self::Unauthorized { hash } => {
                write!(f, "unauthorized artifact provenance read: {hash}")
            }
            Self::InvalidSettings { reason } => {
                write!(f, "invalid generator settings: {reason}")
            }
            Self::InvalidInput { reason } => write!(f, "invalid provenance input: {reason}"),
            Self::Conflict { reason } => write!(f, "artifact provenance conflict: {reason}"),
            Self::HashMismatch { expected, actual } => {
                write!(f, "hash mismatch: expected {expected}, actual {actual}")
            }
            Self::SizeMismatch { expected, actual } => {
                write!(f, "size mismatch: expected {expected}, actual {actual}")
            }
            Self::StorageFailed { reason } => {
                write!(f, "artifact provenance storage failed: {reason}")
            }
        }
    }
}
impl std::error::Error for ArtifactProvenanceError {}

impl From<ArtifactStoreError> for ArtifactProvenanceError {
    fn from(e: ArtifactStoreError) -> Self {
        match e {
            ArtifactStoreError::NotFound { hash } => Self::NotFound { hash },
            ArtifactStoreError::Unauthorized { hash } => Self::Unauthorized { hash },
            ArtifactStoreError::HashMismatch { expected, actual } => {
                Self::HashMismatch { expected, actual }
            }
            ArtifactStoreError::SizeMismatch { expected, actual } => {
                Self::SizeMismatch { expected, actual }
            }
            ArtifactStoreError::StorageFailed { reason } => Self::StorageFailed { reason },
        }
    }
}

fn db_err(reason: impl std::fmt::Display) -> ArtifactProvenanceError {
    ArtifactProvenanceError::StorageFailed {
        reason: reason.to_string(),
    }
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}
fn now_ms_u64() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
fn u64_to_i64(v: u64, what: &str) -> Result<i64, ArtifactProvenanceError> {
    i64::try_from(v).map_err(|e| db_err(format!("{what} {v} overflows i64: {e}")))
}
fn i64_to_u64(v: i64, what: &str) -> Result<u64, ArtifactProvenanceError> {
    u64::try_from(v).map_err(|e| db_err(format!("stored {what} {v} is negative: {e}")))
}

// ---------------------------------------------------------------------------
// Canonical JSON for generator settings, with credential-key rejection.
// The storage crate has no JSON dependency, so this is a small strict
// parser: it rejects malformed input, sorts object keys, and re-emits
// compact canonical JSON. Any object key at any depth that names a
// credential (api_key, authorization, password, secret, token, ...)
// fails closed before anything is written.
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    Str(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn new(input: &str) -> Self {
        Self {
            chars: input.chars().collect(),
            pos: 0,
        }
    }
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
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | '\r')) {
            self.pos += 1;
        }
    }
    fn err(&self, what: &str) -> ArtifactProvenanceError {
        ArtifactProvenanceError::InvalidSettings {
            reason: format!("{what} at offset {}", self.pos),
        }
    }
    fn expect(&mut self, c: char) -> Result<(), ArtifactProvenanceError> {
        self.skip_ws();
        if self.bump() == Some(c) {
            Ok(())
        } else {
            Err(self.err("expected delimiter"))
        }
    }
    fn parse(&mut self) -> Result<Json, ArtifactProvenanceError> {
        let v = self.value(0)?;
        self.skip_ws();
        if self.pos != self.chars.len() {
            return Err(self.err("trailing characters"));
        }
        Ok(v)
    }
    fn value(&mut self, depth: usize) -> Result<Json, ArtifactProvenanceError> {
        if depth > 64 {
            return Err(self.err("nesting too deep"));
        }
        self.skip_ws();
        match self.peek() {
            Some('{') => self.object(depth),
            Some('[') => self.array(depth),
            Some('"') => Ok(Json::Str(self.string()?)),
            Some('t') => self.literal("true", Json::Bool(true)),
            Some('f') => self.literal("false", Json::Bool(false)),
            Some('n') => self.literal("null", Json::Null),
            Some('-' | '0'..='9') => self.number(),
            _ => Err(self.err("unexpected character")),
        }
    }
    fn literal(&mut self, word: &str, value: Json) -> Result<Json, ArtifactProvenanceError> {
        for expected in word.chars() {
            if self.bump() != Some(expected) {
                return Err(self.err("invalid literal"));
            }
        }
        Ok(value)
    }
    fn number(&mut self) -> Result<Json, ArtifactProvenanceError> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        match self.peek() {
            Some('0') => self.pos += 1,
            Some('1'..='9') => {
                while matches!(self.peek(), Some('0'..='9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.err("invalid number")),
        }
        if self.peek() == Some('.') {
            self.pos += 1;
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(self.err("invalid fraction"));
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some('e' | 'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some('+' | '-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some('0'..='9')) {
                return Err(self.err("invalid exponent"));
            }
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        }
        Ok(Json::Number(self.chars[start..self.pos].iter().collect()))
    }
    fn hex4(&mut self) -> Result<u32, ArtifactProvenanceError> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let c = self
                .bump()
                .ok_or_else(|| self.err("truncated unicode escape"))?;
            value = value * 16
                + c.to_digit(16)
                    .ok_or_else(|| self.err("bad unicode escape"))?;
        }
        Ok(value)
    }
    fn string(&mut self) -> Result<String, ArtifactProvenanceError> {
        if self.bump() != Some('"') {
            return Err(self.err("expected string"));
        }
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return Err(self.err("unterminated string")),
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
                        let hi = self.hex4()?;
                        if (0xD800..0xDC00).contains(&hi) {
                            if self.bump() != Some('\\') || self.bump() != Some('u') {
                                return Err(self.err("unpaired surrogate"));
                            }
                            let lo = self.hex4()?;
                            if !(0xDC00..0xE000).contains(&lo) {
                                return Err(self.err("unpaired surrogate"));
                            }
                            let cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00);
                            out.push(char::from_u32(cp).ok_or_else(|| self.err("bad codepoint"))?);
                        } else if (0xDC00..0xE000).contains(&hi) {
                            return Err(self.err("unpaired surrogate"));
                        } else {
                            out.push(char::from_u32(hi).ok_or_else(|| self.err("bad codepoint"))?);
                        }
                    }
                    _ => return Err(self.err("invalid escape")),
                },
                Some(c) if (c as u32) < 0x20 => return Err(self.err("control character in string")),
                Some(c) => out.push(c),
            }
        }
    }
    fn array(&mut self, depth: usize) -> Result<Json, ArtifactProvenanceError> {
        self.bump();
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Json::Array(items));
        }
        loop {
            items.push(self.value(depth + 1)?);
            self.skip_ws();
            match self.bump() {
                Some(',') => {}
                Some(']') => return Ok(Json::Array(items)),
                _ => return Err(self.err("expected ',' or ']'")),
            }
        }
    }
    fn object(&mut self, depth: usize) -> Result<Json, ArtifactProvenanceError> {
        self.bump();
        let mut entries: Vec<(String, Json)> = Vec::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Json::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            if entries.iter().any(|(existing, _)| existing == &key) {
                return Err(self.err("duplicate object key"));
            }
            self.expect(':')?;
            let value = self.value(depth + 1)?;
            entries.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(',') => {}
                Some('}') => return Ok(Json::Object(entries)),
                _ => return Err(self.err("expected ',' or '}'")),
            }
        }
    }
}

/// Split one delimiter-free key segment into subwords at camelCase and
/// letter/digit transitions, so `accessToken` yields `token` and
/// `token2` yields `token`, while `tokenizer` stays a single subword.
fn key_subwords(segment: &str) -> Vec<String> {
    let chars: Vec<char> = segment.chars().collect();
    let mut words = Vec::new();
    let mut start = 0;
    for i in 1..chars.len() {
        let prev = chars[i - 1];
        let curr = chars[i];
        let next = chars.get(i + 1).copied();
        let boundary = (prev.is_ascii_lowercase() || prev.is_ascii_digit())
            && curr.is_ascii_uppercase()
            || prev.is_ascii_uppercase()
                && curr.is_ascii_uppercase()
                && matches!(next, Some(c) if c.is_ascii_lowercase())
            || prev.is_ascii_alphabetic() != curr.is_ascii_alphabetic();
        if boundary {
            words.push(chars[start..i].iter().collect());
            start = i;
        }
    }
    if start < chars.len() {
        words.push(chars[start..].iter().collect());
    }
    words
}

fn is_credential_key(key: &str) -> bool {
    let normalized: String = key
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if normalized.is_empty() {
        return false;
    }
    // Strong substrings in the fully normalized form cover compound and
    // concatenated keys (`proxy_authorization`, `x-authorization`,
    // `set_cookie` -> `setcookie`, `private_key` -> `privatekey`,
    // `client_secret`, `myApiKey`). `token` and `session` are handled
    // at word level below so safe names such as `max_tokens` (word
    // `tokens`) and `tokenizer` are not rejected; compound token forms
    // (`accesstoken`, `refreshtoken`, ...) are listed here explicitly.
    if matches!(
        normalized.as_str(),
        "apikey"
            | "authorization"
            | "password"
            | "passwd"
            | "secret"
            | "clientsecret"
            | "token"
            | "credential"
            | "credentials"
            | "privatekey"
            | "auth"
            | "cookie"
            | "setcookie"
            | "bearer"
            | "sessionid"
            | "session"
    ) {
        return true;
    }
    if normalized.contains("apikey")
        || normalized.contains("authorization")
        || normalized.contains("password")
        || normalized.contains("passwd")
        || normalized.contains("secret")
        || normalized.contains("credential")
        || normalized.contains("privatekey")
        || normalized.contains("cookie")
        || normalized.contains("bearer")
        || normalized.contains("sessionid")
        || normalized.contains("sessiontoken")
        || normalized.contains("accesstoken")
        || normalized.contains("refreshtoken")
        || normalized.contains("authtoken")
        || normalized.contains("bearertoken")
        || normalized.contains("oauthtoken")
    {
        return true;
    }
    // Word-level matching: split the key on `_`, `-`, `.`, and space,
    // then on camelCase/letter-digit transitions inside each segment,
    // and reject when any resulting word names a credential. This
    // catches `proxy_authorization`, `oauth_token_value`,
    // `refresh_token_v2`, and `accessToken`, while `max_tokens` and
    // `tokenizer` pass because their word is `tokens`/`tokenizer`,
    // not the exact word `token`.
    for segment in key.split(['_', '-', '.', ' ']) {
        if segment.is_empty() {
            continue;
        }
        for word in key_subwords(segment) {
            let word = word.to_lowercase();
            if matches!(
                word.as_str(),
                "authorization"
                    | "token"
                    | "secret"
                    | "password"
                    | "passwd"
                    | "cookie"
                    | "bearer"
                    | "credential"
                    | "credentials"
                    | "apikey"
                    | "privatekey"
                    | "session"
                    | "auth"
            ) {
                return true;
            }
        }
    }
    false
}

fn reject_credential_keys(value: &Json) -> Result<(), ArtifactProvenanceError> {
    match value {
        Json::Object(entries) => {
            for (key, child) in entries {
                if is_credential_key(key) {
                    return Err(ArtifactProvenanceError::InvalidSettings {
                        reason: format!("generator settings contain credential key: {key}"),
                    });
                }
                reject_credential_keys(child)?;
            }
            Ok(())
        }
        Json::Array(items) => {
            for item in items {
                reject_credential_keys(item)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Normalize a syntactically valid JSON number to one canonical form
/// for its mathematical value, exactly (decimal coefficient/exponent
/// arithmetic, no `f64` rounding): `1`, `1.0`, and `1e2`/`100` collapse
/// to their value's plain form, `-0.0`/`-0` collapse to `0`, and
/// trailing/leading zeros never survive. Absurd exponents render in
/// scientific form instead of expanding to huge strings.
fn canonical_number(raw: &str) -> Result<String, ArtifactProvenanceError> {
    let invalid = || ArtifactProvenanceError::InvalidSettings {
        reason: format!("invalid number: {raw}"),
    };
    let (negative, rest) = match raw.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, raw),
    };
    let (mantissa, exp_part) = match rest.split_once(['e', 'E']) {
        Some((m, e)) => (m, e),
        None => (rest, "0"),
    };
    let exponent: i64 = exp_part.parse().map_err(|_| invalid())?;
    // Reject extreme exponents cleanly instead of overflowing the
    // i64 exponent arithmetic below (comparison form avoids the
    // `i64::MIN.abs()` overflow panic on `1e-9223372036854775808`).
    const MAX_ABS_EXPONENT: i64 = 308;
    if !(-MAX_ABS_EXPONENT..=MAX_ABS_EXPONENT).contains(&exponent) {
        return Err(invalid());
    }
    let (int_part, frac_part) = match mantissa.split_once('.') {
        Some((i, f)) => (i, f),
        None => (mantissa, ""),
    };
    if int_part.is_empty()
        || !int_part.bytes().all(|b| b.is_ascii_digit())
        || !frac_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid());
    }
    // Value = digits * 10^exponent_adj, digits read as an integer.
    let mut digits: String = int_part.to_string();
    digits.push_str(frac_part);
    let mut exponent_adj: i64 = exponent
        .checked_sub(frac_part.len() as i64)
        .ok_or_else(invalid)?;
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Ok("0".to_string());
    }
    let mut coeff = digits.to_string();
    while coeff.ends_with('0') {
        coeff.pop();
        exponent_adj = exponent_adj.checked_add(1).ok_or_else(invalid)?;
    }
    let sign = if negative { "-" } else { "" };
    // Scientific form: d[.ddd]e<sci_exp> with value = coeff * 10^exponent_adj.
    let scientific =
        |sign: &str, coeff: &str, exponent_adj: i64| -> Result<String, ArtifactProvenanceError> {
            let sci_exp = exponent_adj
                .checked_add(coeff.len() as i64)
                .and_then(|v| v.checked_sub(1))
                .ok_or_else(invalid)?;
            Ok(if coeff.len() == 1 {
                format!("{sign}{}e{sci_exp}", &coeff[0..1])
            } else {
                format!("{sign}{}.{}e{sci_exp}", &coeff[0..1], &coeff[1..])
            })
        };
    const MAX_PLAIN: i64 = 4096;
    if exponent_adj >= 0 {
        let plain_len = (coeff.len() as i64)
            .checked_add(exponent_adj)
            .ok_or_else(invalid)?;
        if plain_len > MAX_PLAIN {
            return scientific(sign, &coeff, exponent_adj);
        }
        return Ok(format!(
            "{sign}{coeff}{}",
            "0".repeat(exponent_adj as usize)
        ));
    }
    let point_pos = (coeff.len() as i64)
        .checked_add(exponent_adj)
        .ok_or_else(invalid)?;
    if point_pos < -MAX_PLAIN {
        return scientific(sign, &coeff, exponent_adj);
    }
    if point_pos > 0 {
        let split = point_pos as usize;
        Ok(format!("{sign}{}.{}", &coeff[..split], &coeff[split..]))
    } else {
        Ok(format!(
            "{sign}0.{}{coeff}",
            "0".repeat((-point_pos) as usize)
        ))
    }
}

fn emit_canonical(value: &Json, out: &mut String) -> Result<(), ArtifactProvenanceError> {
    match value {
        Json::Null => out.push_str("null"),
        Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Json::Number(raw) => out.push_str(&canonical_number(raw)?),
        Json::Str(s) => emit_string(s, out),
        Json::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                emit_canonical(item, out)?;
            }
            out.push(']');
        }
        Json::Object(entries) => {
            let mut sorted: Vec<&(String, Json)> = entries.iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            out.push('{');
            for (i, (key, child)) in sorted.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                emit_string(key, out);
                out.push(':');
                emit_canonical(child, out)?;
            }
            out.push('}');
        }
    }
    Ok(())
}

fn emit_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// Validate generator settings JSON and return its canonical form.
/// The top level must be an object and no key at any depth may name a
/// credential.
pub fn canonicalize_generator_settings(input: &str) -> Result<String, ArtifactProvenanceError> {
    if input.trim().is_empty() {
        return Err(ArtifactProvenanceError::InvalidSettings {
            reason: "generator settings JSON is empty".to_string(),
        });
    }
    let parsed = JsonParser::new(input).parse()?;
    if !matches!(parsed, Json::Object(_)) {
        return Err(ArtifactProvenanceError::InvalidSettings {
            reason: "generator settings must be a JSON object".to_string(),
        });
    }
    reject_credential_keys(&parsed)?;
    let mut out = String::new();
    emit_canonical(&parsed, &mut out)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// SQLite ledger. Every statement is a static literal with bound parameters.
// ---------------------------------------------------------------------------

const SCHEMA_V1: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS artifact_provenance (
    artifact_hash TEXT NOT NULL,
    project_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    short_id TEXT NOT NULL,
    stage TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    media_type TEXT NOT NULL,
    directory_rev INTEGER NOT NULL,
    short_rev INTEGER NOT NULL,
    generator_settings_json TEXT NOT NULL,
    published_at_ms INTEGER NOT NULL,
    PRIMARY KEY (project_id, artifact_hash, run_id, attempt_id)
);
CREATE TABLE IF NOT EXISTS artifact_upstream_inputs (
    project_id TEXT NOT NULL,
    artifact_hash TEXT NOT NULL,
    run_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('hash', 'ref')),
    ordinal INTEGER NOT NULL,
    value TEXT NOT NULL,
    PRIMARY KEY (project_id, artifact_hash, run_id, attempt_id, kind, ordinal),
    FOREIGN KEY (project_id, artifact_hash, run_id, attempt_id)
        REFERENCES artifact_provenance(project_id, artifact_hash, run_id, attempt_id)
);
CREATE INDEX IF NOT EXISTS idx_artifact_provenance_project_hash
    ON artifact_provenance(project_id, artifact_hash);
";

const SQL_SELECT_MIGRATION: &str = "SELECT version FROM schema_migrations WHERE version = ?1";
const SQL_INSERT_MIGRATION: &str =
    "INSERT INTO schema_migrations (version, applied_at_ms) VALUES (?1, ?2)";
const SQL_INSERT_PROVENANCE: &str = "INSERT INTO artifact_provenance (artifact_hash, project_id, run_id, attempt_id, short_id, stage, size_bytes, media_type, directory_rev, short_rev, generator_settings_json, published_at_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";
const SQL_INSERT_UPSTREAM: &str = "INSERT INTO artifact_upstream_inputs (project_id, artifact_hash, run_id, attempt_id, kind, ordinal, value) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";
const SQL_SELECT_ONE: &str = "SELECT artifact_hash, size_bytes, media_type, project_id, short_id, run_id, stage, attempt_id, directory_rev, short_rev, generator_settings_json, published_at_ms FROM artifact_provenance WHERE project_id = ?1 AND artifact_hash = ?2 AND run_id = ?3 AND attempt_id = ?4";
const SQL_SELECT_LATEST: &str = "SELECT artifact_hash, size_bytes, media_type, project_id, short_id, run_id, stage, attempt_id, directory_rev, short_rev, generator_settings_json, published_at_ms FROM artifact_provenance WHERE project_id = ?1 AND artifact_hash = ?2 ORDER BY published_at_ms DESC, rowid DESC LIMIT 1";
const SQL_SELECT_ALL_FOR_HASH: &str = "SELECT artifact_hash, size_bytes, media_type, project_id, short_id, run_id, stage, attempt_id, directory_rev, short_rev, generator_settings_json, published_at_ms FROM artifact_provenance WHERE project_id = ?1 AND artifact_hash = ?2 ORDER BY published_at_ms ASC, rowid ASC";
const SQL_SELECT_UPSTREAM: &str = "SELECT kind, ordinal, value FROM artifact_upstream_inputs WHERE project_id = ?1 AND artifact_hash = ?2 AND run_id = ?3 AND attempt_id = ?4 ORDER BY kind ASC, ordinal ASC";

type RawRecordRow = (
    String,
    i64,
    String,
    String,
    String,
    String,
    String,
    String,
    i64,
    i64,
    String,
    i64,
);

fn row_to_raw(row: &rusqlite::Row<'_>) -> rusqlite::Result<RawRecordRow> {
    Ok((
        row.get(0)?,
        row.get(1)?,
        row.get(2)?,
        row.get(3)?,
        row.get(4)?,
        row.get(5)?,
        row.get(6)?,
        row.get(7)?,
        row.get(8)?,
        row.get(9)?,
        row.get(10)?,
        row.get(11)?,
    ))
}

fn raw_to_record(raw: RawRecordRow) -> Result<ArtifactProvenanceRecord, ArtifactProvenanceError> {
    let (
        hash,
        size_bytes,
        media_type,
        project_id,
        short_id,
        run_id,
        stage,
        attempt_id,
        directory_rev,
        short_rev,
        generator_settings_json,
        published_at_ms,
    ) = raw;
    Ok(ArtifactProvenanceRecord {
        artifact_hash: ContentHash::new(hash).map_err(db_err)?,
        size_bytes: i64_to_u64(size_bytes, "size_bytes")?,
        media_type,
        project_id: ProjectId::new(project_id).map_err(db_err)?,
        short_id: ShortId::new(short_id).map_err(db_err)?,
        run_id: RunId::new(run_id).map_err(db_err)?,
        stage: StageId::new(stage).map_err(db_err)?,
        attempt_id: AttemptId::new(attempt_id).map_err(db_err)?,
        directory_rev: i64_to_u64(directory_rev, "directory_rev")?,
        short_rev: i64_to_u64(short_rev, "short_rev")?,
        upstream_artifact_hashes: Vec::new(),
        upstream_refs: Vec::new(),
        generator_settings_json,
        published_at_ms,
    })
}

fn load_upstream(
    conn: &rusqlite::Connection,
    record: &mut ArtifactProvenanceRecord,
) -> Result<(), ArtifactProvenanceError> {
    let mut stmt = conn.prepare(SQL_SELECT_UPSTREAM).map_err(db_err)?;
    let rows = stmt
        .query_map(
            rusqlite::params![
                record.project_id.as_str(),
                record.artifact_hash.as_str(),
                record.run_id.as_str(),
                record.attempt_id.as_str()
            ],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .map_err(db_err)?;
    let mut hashes: Vec<(i64, ContentHash)> = Vec::new();
    let mut refs: Vec<(i64, String)> = Vec::new();
    for row in rows {
        let (kind, ordinal, value) = row.map_err(db_err)?;
        if kind == "hash" {
            hashes.push((ordinal, ContentHash::new(value).map_err(db_err)?));
        } else if kind == "ref" {
            refs.push((ordinal, value));
        } else {
            return Err(db_err(format!("stored upstream kind {kind} is invalid")));
        }
    }
    hashes.sort_by_key(|(ordinal, _)| *ordinal);
    refs.sort_by_key(|(ordinal, _)| *ordinal);
    record.upstream_artifact_hashes = hashes.into_iter().map(|(_, h)| h).collect();
    record.upstream_refs = refs.into_iter().map(|(_, r)| r).collect();
    Ok(())
}

fn load_one(
    conn: &rusqlite::Connection,
    project_id: &str,
    hash: &str,
    run_id: &str,
    attempt_id: &str,
) -> Result<Option<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
    let found = conn
        .query_row(
            SQL_SELECT_ONE,
            rusqlite::params![project_id, hash, run_id, attempt_id],
            row_to_raw,
        )
        .optional()
        .map_err(db_err)?;
    match found {
        Some(raw) => {
            let mut record = raw_to_record(raw)?;
            load_upstream(conn, &mut record)?;
            Ok(Some(record))
        }
        None => Ok(None),
    }
}

fn load_latest(
    conn: &rusqlite::Connection,
    project_id: &str,
    hash: &str,
) -> Result<Option<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
    let found = conn
        .query_row(
            SQL_SELECT_LATEST,
            rusqlite::params![project_id, hash],
            row_to_raw,
        )
        .optional()
        .map_err(db_err)?;
    match found {
        Some(raw) => {
            let mut record = raw_to_record(raw)?;
            load_upstream(conn, &mut record)?;
            Ok(Some(record))
        }
        None => Ok(None),
    }
}

fn load_all_for_hash(
    conn: &rusqlite::Connection,
    project_id: &str,
    hash: &str,
) -> Result<Vec<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
    let mut stmt = conn.prepare(SQL_SELECT_ALL_FOR_HASH).map_err(db_err)?;
    let rows = stmt
        .query_map(rusqlite::params![project_id, hash], row_to_raw)
        .map_err(db_err)?;
    let mut raw_records = Vec::new();
    for row in rows {
        raw_records.push(row.map_err(db_err)?);
    }
    drop(stmt);
    let mut records = Vec::new();
    for raw in raw_records {
        let mut record = raw_to_record(raw)?;
        load_upstream(conn, &mut record)?;
        records.push(record);
    }
    Ok(records)
}

trait OptionalRow<T> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error>;
}
impl<T> OptionalRow<T> for Result<T, rusqlite::Error> {
    fn optional(self) -> Result<Option<T>, rusqlite::Error> {
        match self {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

#[derive(Debug)]
struct ProvenanceInner {
    conn: rusqlite::Connection,
}

/// SQLite-backed artifact provenance ledger over a `LocalArtifactStore`.
/// Clone shares the same connection and blob store.
#[derive(Clone, Debug)]
pub struct ArtifactProvenanceStore {
    artifacts: LocalArtifactStore,
    inner: Arc<Mutex<ProvenanceInner>>,
}

impl ArtifactProvenanceStore {
    /// Open the ledger at `db_path` (creating parent dirs and applying
    /// migration v1) over an existing artifact store.
    pub fn open(
        artifacts: LocalArtifactStore,
        db_path: impl AsRef<Path>,
    ) -> Result<Self, ArtifactProvenanceError> {
        let db_path = db_path.as_ref();
        if let Some(parent) = db_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(db_err)?;
            }
        }
        let mut conn = rusqlite::Connection::open(db_path).map_err(db_err)?;
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             PRAGMA journal_mode = WAL;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(db_err)?;
        Self::migrate(&mut conn)?;
        Ok(Self {
            artifacts,
            inner: Arc::new(Mutex::new(ProvenanceInner { conn })),
        })
    }

    /// Convenience constructor: open the blob store at `artifact_root`
    /// and the provenance ledger at `db_path`.
    pub fn open_at(
        artifact_root: impl AsRef<Path>,
        db_path: impl AsRef<Path>,
    ) -> Result<Self, ArtifactProvenanceError> {
        let artifacts = LocalArtifactStore::new(artifact_root.as_ref())
            .map_err(ArtifactProvenanceError::from)?;
        Self::open(artifacts, db_path)
    }

    fn migrate(conn: &mut rusqlite::Connection) -> Result<(), ArtifactProvenanceError> {
        conn.execute_batch(SCHEMA_V1).map_err(db_err)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        let existing = tx
            .query_row(SQL_SELECT_MIGRATION, rusqlite::params![1_i64], |row| {
                row.get::<_, i64>(0)
            })
            .optional()
            .map_err(db_err)?;
        if existing.is_none() {
            tx.execute(SQL_INSERT_MIGRATION, rusqlite::params![1_i64, now_ms()])
                .map_err(db_err)?;
        }
        tx.commit().map_err(db_err)
    }

    pub fn artifacts(&self) -> &LocalArtifactStore {
        &self.artifacts
    }

    pub fn staging_dir(&self) -> PathBuf {
        self.artifacts.staging_dir()
    }

    /// Remove stale `.tmp-*` staging files older than `max_age`;
    /// delegates to the artifact store (never touches grants/blobs).
    pub fn sweep_stale_staging(&self, max_age: Duration) -> Result<usize, ArtifactProvenanceError> {
        self.artifacts
            .sweep_stale_staging(max_age)
            .map_err(ArtifactProvenanceError::from)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, ProvenanceInner>, ArtifactProvenanceError> {
        self.inner
            .lock()
            .map_err(|_| db_err("provenance ledger lock poisoned"))
    }

    /// Verified write-then-publish with full provenance. See module docs.
    pub async fn publish_with_provenance(
        &self,
        req: PublishWithProvenance,
    ) -> Result<ArtifactProvenanceRecord, ArtifactProvenanceError> {
        self.publish_with_provenance_hook(req, None::<fn() -> Result<(), ArtifactProvenanceError>>)
            .await
    }

    /// Like `publish_with_provenance`, but `pre_publish` runs after the
    /// staged blob is synced and before it is published into `blobs/`.
    /// A hook failure aborts the publish: no blob, no grant, and no
    /// provenance record are left behind. The hook is not invoked when
    /// identical content is already published (blob reuse).
    pub async fn publish_with_provenance_hook<F>(
        &self,
        req: PublishWithProvenance,
        pre_publish: Option<F>,
    ) -> Result<ArtifactProvenanceRecord, ArtifactProvenanceError>
    where
        F: FnOnce() -> Result<(), ArtifactProvenanceError>,
    {
        // Validate settings and inputs before any write, so a rejected
        // publish never leaves a blob or grant behind.
        let canonical_settings = canonicalize_generator_settings(&req.generator_settings_json)?;
        if req.media_type.trim().is_empty() {
            return Err(ArtifactProvenanceError::InvalidInput {
                reason: "media_type is empty".to_string(),
            });
        }
        for upstream_ref in &req.upstream_refs {
            if upstream_ref.trim().is_empty() {
                return Err(ArtifactProvenanceError::InvalidInput {
                    reason: "upstream_refs contains an empty reference".to_string(),
                });
            }
        }
        let expected_hash = ContentHash::new(sha256_hex(&req.content)).map_err(db_err)?;
        let size_bytes = req.content.len() as u64;
        // Validate every fallible provenance field BEFORE any blob or
        // grant write, so a rejected publish (e.g. a revision that
        // overflows i64, or an overflowing publish timestamp) never
        // leaves a stray project grant behind.
        let directory_rev_i64 = u64_to_i64(req.directory_rev, "directory_rev")?;
        let short_rev_i64 = u64_to_i64(req.short_rev, "short_rev")?;
        let size_bytes_i64 = u64_to_i64(size_bytes, "size_bytes")?;
        let published_at_ms = u64_to_i64(now_ms_u64(), "published_at_ms")?;

        // Stage, sync, and publish the blob without a grant. Duplicate
        // content verifies and reuses the existing immutable blob.
        let blob_hook = pre_publish.map(|hook| {
            move || {
                hook().map_err(|e| ArtifactStoreError::StorageFailed {
                    reason: e.to_string(),
                })
            }
        });
        let blob_ref = self
            .artifacts
            .put_blob_only_with_hook(&req.content, &req.media_type, &req.stage, blob_hook)
            .await
            .map_err(ArtifactProvenanceError::from)?;
        if blob_ref.hash != expected_hash {
            return Err(ArtifactProvenanceError::HashMismatch {
                expected: expected_hash,
                actual: blob_ref.hash,
            });
        }
        if blob_ref.size_bytes != size_bytes {
            return Err(ArtifactProvenanceError::SizeMismatch {
                expected: size_bytes,
                actual: blob_ref.size_bytes,
            });
        }

        // Re-verify the stored blob before recording grant or provenance.
        let verified = ArtifactStore::verify(&self.artifacts, &blob_ref).await?;
        if verified.size_bytes != size_bytes {
            return Err(ArtifactProvenanceError::SizeMismatch {
                expected: size_bytes,
                actual: verified.size_bytes,
            });
        }

        // Commit provenance and grant together: the grant is published
        // inside the SQLite transaction, after the inserts but before
        // commit. A failed insert/conflict therefore never creates a
        // grant, and a failed grant publication rolls the transaction
        // back, so no provenance row is left without its grant either.
        let artifacts = self.artifacts.clone();
        let grant_project_id = req.project_id.clone();
        let grant_hash = expected_hash.clone();
        let grant_stage = req.stage.clone();
        self.insert_record(
            &req,
            &expected_hash,
            size_bytes,
            directory_rev_i64,
            short_rev_i64,
            size_bytes_i64,
            published_at_ms,
            &canonical_settings,
            move || {
                artifacts
                    .ensure_project_grant(&grant_project_id, &grant_hash, &grant_stage)
                    .map(|_| ())
                    .map_err(ArtifactProvenanceError::from)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_record<G>(
        &self,
        req: &PublishWithProvenance,
        hash: &ContentHash,
        size_bytes: u64,
        directory_rev: i64,
        short_rev: i64,
        size_bytes_i64: i64,
        published_at_ms: i64,
        canonical_settings: &str,
        before_commit: G,
    ) -> Result<ArtifactProvenanceRecord, ArtifactProvenanceError>
    where
        G: FnOnce() -> Result<(), ArtifactProvenanceError>,
    {
        let mut guard = self.lock()?;
        let tx = guard
            .conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        if let Some(existing) = load_one(
            &tx,
            req.project_id.as_str(),
            hash.as_str(),
            req.run_id.as_str(),
            req.attempt_id.as_str(),
        )? {
            let identical = existing.size_bytes == size_bytes
                && existing.media_type == req.media_type
                && existing.short_id == req.short_id
                && existing.stage == req.stage
                && existing.directory_rev == req.directory_rev
                && existing.short_rev == req.short_rev
                && existing.upstream_artifact_hashes == req.upstream_artifact_hashes
                && existing.upstream_refs == req.upstream_refs
                && existing.generator_settings_json == canonical_settings;
            if identical {
                // Idempotent retry: the row is already committed, so
                // just make sure its grant exists before reporting
                // success. (The transaction here holds no new rows.)
                before_commit()?;
                tx.commit().map_err(db_err)?;
                return Ok(existing);
            }
            // Conflict: returning drops `tx` (rollback) and the grant
            // closure is never invoked, so no grant is created here.
            return Err(ArtifactProvenanceError::Conflict {
                reason: format!(
                    "provenance already recorded for {} run {} attempt {} with different inputs",
                    hash,
                    req.run_id.as_str(),
                    req.attempt_id.as_str()
                ),
            });
        }
        tx.execute(
            SQL_INSERT_PROVENANCE,
            rusqlite::params![
                hash.as_str(),
                req.project_id.as_str(),
                req.run_id.as_str(),
                req.attempt_id.as_str(),
                req.short_id.as_str(),
                req.stage.as_str(),
                size_bytes_i64,
                req.media_type.as_str(),
                directory_rev,
                short_rev,
                canonical_settings,
                published_at_ms
            ],
        )
        .map_err(db_err)?;
        for (ordinal, upstream) in req.upstream_artifact_hashes.iter().enumerate() {
            tx.execute(
                SQL_INSERT_UPSTREAM,
                rusqlite::params![
                    req.project_id.as_str(),
                    hash.as_str(),
                    req.run_id.as_str(),
                    req.attempt_id.as_str(),
                    "hash",
                    ordinal as i64,
                    upstream.as_str()
                ],
            )
            .map_err(db_err)?;
        }
        for (ordinal, upstream_ref) in req.upstream_refs.iter().enumerate() {
            tx.execute(
                SQL_INSERT_UPSTREAM,
                rusqlite::params![
                    req.project_id.as_str(),
                    hash.as_str(),
                    req.run_id.as_str(),
                    req.attempt_id.as_str(),
                    "ref",
                    ordinal as i64,
                    upstream_ref.as_str()
                ],
            )
            .map_err(db_err)?;
        }
        // Publish the project grant after the inserts, before commit:
        // if it fails, `tx` drops and rolls back, leaving no row.
        before_commit()?;
        tx.commit().map_err(db_err)?;
        drop(guard);
        self.load_exact(&req.project_id, hash, &req.run_id, &req.attempt_id)?
            .ok_or_else(|| db_err("provenance record missing after insert"))
    }

    fn load_exact(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
        run_id: &RunId,
        attempt_id: &AttemptId,
    ) -> Result<Option<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
        let guard = self.lock()?;
        load_one(
            &guard.conn,
            project_id.as_str(),
            hash.as_str(),
            run_id.as_str(),
            attempt_id.as_str(),
        )
    }

    /// The most recent provenance record for `(project, hash)`, or `None`
    /// when the artifact was never completely published for this project
    /// (including interrupted writes and other projects' artifacts).
    pub fn trace_artifact(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
    ) -> Result<Option<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
        let guard = self.lock()?;
        load_latest(&guard.conn, project_id.as_str(), hash.as_str())
    }

    /// Every provenance record for `(project, hash)`, oldest first. Used
    /// to prove duplicate content published under several runs/attempts.
    pub fn trace_artifacts(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
    ) -> Result<Vec<ArtifactProvenanceRecord>, ArtifactProvenanceError> {
        let guard = self.lock()?;
        load_all_for_hash(&guard.conn, project_id.as_str(), hash.as_str())
    }

    /// Full transitive lineage for `(project, hash)`: the artifact's own
    /// record plus every ancestor reachable through
    /// `upstream_artifact_hashes` within the same project. Cycle-safe by
    /// visited hash and bounded by `MAX_LINEAGE_DEPTH`. A hash with no
    /// complete provenance record in this project (unknown, interrupted,
    /// or owned by another project) yields `NotFound` and never leaks the
    /// other project's record.
    pub fn trace_lineage(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
    ) -> Result<ArtifactLineage, ArtifactProvenanceError> {
        let guard = self.lock()?;
        let root = load_latest(&guard.conn, project_id.as_str(), hash.as_str())?
            .ok_or_else(|| ArtifactProvenanceError::NotFound { hash: hash.clone() })?;
        let mut records = vec![root.clone()];
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(root.artifact_hash.as_str().to_string());
        self.collect_lineage(&guard.conn, &root, 0, &mut visited, &mut records)?;
        let upstream = records.iter().skip(1).cloned().collect();
        Ok(ArtifactLineage {
            artifact: root,
            records,
            upstream,
        })
    }

    fn collect_lineage(
        &self,
        conn: &rusqlite::Connection,
        record: &ArtifactProvenanceRecord,
        depth: usize,
        visited: &mut HashSet<String>,
        out: &mut Vec<ArtifactProvenanceRecord>,
    ) -> Result<(), ArtifactProvenanceError> {
        // A terminal node at exactly MAX_LINEAGE_DEPTH is allowed: only
        // having an upstream edge FROM that depth (depth exceeding the
        // maximum) is an error, which the recursion into depth+1 trips.
        if depth > MAX_LINEAGE_DEPTH {
            return Err(db_err(format!(
                "artifact lineage exceeds maximum depth {MAX_LINEAGE_DEPTH}"
            )));
        }
        for upstream_hash in &record.upstream_artifact_hashes {
            if !visited.insert(upstream_hash.as_str().to_string()) {
                continue;
            }
            if let Some(upstream) =
                load_latest(conn, record.project_id.as_str(), upstream_hash.as_str())?
            {
                out.push(upstream.clone());
                self.collect_lineage(conn, &upstream, depth + 1, visited, out)?;
            }
            // A dangling or cross-project upstream hash stays recorded on
            // the parent as a reference but contributes no record here.
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{canonicalize_generator_settings, ArtifactProvenanceError};

    #[test]
    fn mathematically_equal_numbers_canonicalize_identically() {
        let one = canonicalize_generator_settings(r#"{"temperature":1}"#).unwrap();
        let one_point_zero = canonicalize_generator_settings(r#"{"temperature":1.0}"#).unwrap();
        assert_eq!(one, one_point_zero);
        assert_eq!(one, r#"{"temperature":1}"#);

        let hundred = canonicalize_generator_settings(r#"{"n":100}"#).unwrap();
        let hundred_exp = canonicalize_generator_settings(r#"{"n":1e2}"#).unwrap();
        assert_eq!(hundred, hundred_exp);
        assert_eq!(hundred, r#"{"n":100}"#);

        let zero = canonicalize_generator_settings(r#"{"n":0}"#).unwrap();
        for spelling in [r#"{"n":-0.0}"#, r#"{"n":-0}"#, r#"{"n":0.0}"#] {
            assert_eq!(
                canonicalize_generator_settings(spelling).unwrap(),
                zero,
                "{spelling}"
            );
        }
        assert_eq!(zero, r#"{"n":0}"#);

        // Non-integer values keep their distinct decimal form.
        assert_eq!(
            canonicalize_generator_settings(r#"{"t":0.20}"#).unwrap(),
            r#"{"t":0.2}"#
        );
        assert_eq!(
            canonicalize_generator_settings(r#"{"t":1.50}"#).unwrap(),
            r#"{"t":1.5}"#
        );
        assert_eq!(
            canonicalize_generator_settings(r#"{"t":-0.5}"#).unwrap(),
            r#"{"t":-0.5}"#
        );
    }

    #[test]
    fn expanded_credential_keys_are_rejected() {
        for settings in [
            r#"{"cookie":"session=secret"}"#,
            r#"{"bearer":"xyz"}"#,
            r#"{"set_cookie":"session=secret"}"#,
            r#"{"Set-Cookie":"session=secret"}"#,
            r#"{"session_id":"abc"}"#,
            r#"{"session_token":"abc"}"#,
            r#"{"private_key":"placeholder-value"}"#,
            r#"{"credential":"abc"}"#,
            r#"{"credentials":{"user":"u"}}"#,
            r#"{"nested":{"Cookie":"session=secret"}}"#,
            r#"{"proxy_authorization":"v"}"#,
            r#"{"x_authorization":"v"}"#,
            r#"{"oauth_token_value":"v"}"#,
            r#"{"refresh_token_v2":"v"}"#,
            r#"{"access_token":"v"}"#,
            r#"{"accessToken":"v"}"#,
        ] {
            assert!(
                matches!(
                    canonicalize_generator_settings(settings),
                    Err(ArtifactProvenanceError::InvalidSettings { .. })
                ),
                "{settings} must be rejected"
            );
        }
    }

    #[test]
    fn safe_token_like_keys_are_accepted() {
        // `max_tokens`/`tokenizer` contain `token` as a substring but
        // their word is `tokens`/`tokenizer`, not the exact word
        // `token`, so they are model settings, not credentials.
        for settings in [
            r#"{"max_tokens":1024}"#,
            r#"{"tokenizer":"cl100k"}"#,
            r#"{"model":"m1","max_tokens":1024,"temperature":0}"#,
        ] {
            assert!(
                canonicalize_generator_settings(settings).is_ok(),
                "{settings} must be accepted"
            );
        }
    }

    #[test]
    fn extreme_exponents_are_rejected_without_panic() {
        for settings in [
            r#"{"n":1e9223372036854775807}"#,
            r#"{"n":1e-9223372036854775808}"#,
            r#"{"n":1e309}"#,
            r#"{"n":1e-309}"#,
            r#"{"n":10e9223372036854775807}"#,
        ] {
            assert!(
                matches!(
                    canonicalize_generator_settings(settings),
                    Err(ArtifactProvenanceError::InvalidSettings { .. })
                ),
                "{settings} must be rejected"
            );
        }
        // Boundary exponents still canonicalize.
        assert!(canonicalize_generator_settings(r#"{"n":1e308}"#).is_ok());
        assert!(canonicalize_generator_settings(r#"{"n":1e-308}"#).is_ok());
    }
}
