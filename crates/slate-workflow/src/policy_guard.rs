//! Unattended (`SLA-54`) run-policy enforcement: load an immutable,
//! noninteractive [`LoadedRunPolicy`], authorize tools and write paths
//! before any role dispatch, and reserve spend atomically under a mutex
//! ledger so concurrent jobs can never exceed the pinned caps.
//!
//! Everything here is default-deny and prompt-free. A generated skill or
//! role output can never widen the loaded policy: the guard only ever
//! intersects a request against the sealed policy, and unconditionally
//! denies `publish`, policy mutation, and budget overrides. Every
//! allow/deny/reserve/settle decision lands in a [`PolicyAuditLog`] whose
//! formatter scrubs credential-looking text, so logs never contain a
//! credential even when a caller's input carried one.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};

/// Hard upper bound on accepted run-policy JSON, in bytes.
pub const MAX_POLICY_JSON_BYTES: usize = 256 * 1024;
/// Maximum JSON nesting depth accepted in a run policy.
const MAX_JSON_DEPTH: usize = 64;
/// Error classes every policy must pin an explicit `maxRetries` for.
pub const REQUIRED_RETRY_CLASSES: [&str; 9] = [
    "provider_unavailable",
    "rate_limited",
    "transient_io",
    "schema_invalid",
    "preview_failed",
    "tool_denied",
    "budget_exhausted",
    "budget_overage_recorded",
    "outcome_unknown",
];
/// Classes whose retry ceiling must be exactly `0` (deterministic denial).
const ZERO_RETRY_CLASSES: [&str; 6] = [
    "schema_invalid",
    "preview_failed",
    "tool_denied",
    "budget_exhausted",
    "budget_overage_recorded",
    "outcome_unknown",
];
/// Capabilities no skill or role may ever obtain under an unattended run.
pub const FORBIDDEN_CAPABILITIES: [&str; 6] = [
    "publish",
    "policy.mutate",
    "policy.change",
    "budget.override",
    "permissions.change",
    "credentials.access",
];

/// Replaces every credential-looking span in `input` with `[REDACTED]`
/// and strips control characters. Covers `sk-...`, `ghp_...` /
/// `github_pat_...` style tokens, `Bearer ...`, `key=value` secrets
/// (`api_key=`, `password=`, ...), and URL userinfo (`user:pass@host`).
pub fn scrub_credentials(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    scrub_urls(&scrub_key_values(&scrub_bearer(&scrub_token_prefixes(
        &cleaned,
    ))))
}

fn scrub_token_prefixes(input: &str) -> String {
    const PREFIXES: [&str; 8] = [
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
    ];
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while !rest.is_empty() {
        // Earliest byte index across ALL prefixes wins, so a token of a
        // later table entry that appears earlier in the text is never
        // skipped (and leaked) by scrubbing a later token first.
        let mut best: Option<(usize, &str)> = None;
        for prefix in PREFIXES {
            let mut search_from = 0;
            while let Some(rel) = rest[search_from..].find(prefix) {
                let pos = search_from + rel;
                let boundary_ok = rest[..pos].chars().last().is_none_or(|c| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '=' | ':' | '(' | ',' | '/')
                });
                if boundary_ok {
                    let is_better = match best {
                        None => true,
                        Some((best_pos, best_prefix)) => {
                            pos < best_pos || (pos == best_pos && prefix.len() > best_prefix.len())
                        }
                    };
                    if is_better {
                        best = Some((pos, prefix));
                    }
                    break;
                }
                search_from = pos + prefix.len();
            }
        }
        let Some((pos, prefix)) = best else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..pos]);
        out.push_str(REDACTED);
        rest = &rest[pos + prefix.len()..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']'))
            .unwrap_or(rest.len());
        rest = &rest[end..];
    }
    out
}

const REDACTED: &str = "[REDACTED]";

fn scrub_bearer(input: &str) -> String {
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut lower_rest = lower.as_str();
    while let Some(pos) = lower_rest.find("bearer ") {
        out.push_str(&rest[..pos + "bearer ".len()]);
        out.push_str(REDACTED);
        let after = &rest[pos + "bearer ".len()..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | ']'))
            .unwrap_or(after.len());
        rest = &after[end..];
        lower_rest = &lower_rest[pos + "bearer ".len() + end..];
    }
    out.push_str(rest);
    out
}

fn scrub_key_values(input: &str) -> String {
    const KEYS: [&str; 10] = [
        "api_key=",
        "apikey=",
        "api-key=",
        "password=",
        "passwd=",
        "secret=",
        "token=",
        "access_token=",
        "authorization=",
        "client_secret=",
    ];
    let lower = input.to_ascii_lowercase();
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut lower_rest = lower.as_str();
    while !lower_rest.is_empty() {
        // Earliest byte index across ALL keys wins, so an earlier
        // `password=` secret is never skipped (and leaked) because a
        // later `api_key=` entry comes first in the table.
        let mut best: Option<(usize, &str)> = None;
        for key in KEYS {
            if let Some(pos) = lower_rest.find(key) {
                let is_better = match best {
                    None => true,
                    Some((best_pos, best_key)) => {
                        pos < best_pos || (pos == best_pos && key.len() > best_key.len())
                    }
                };
                if is_better {
                    best = Some((pos, key));
                }
            }
        }
        let Some((pos, key)) = best else {
            break;
        };
        out.push_str(&rest[..pos + key.len()]);
        out.push_str(REDACTED);
        let after = &rest[pos + key.len()..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ')' | '&' | ';'))
            .unwrap_or(after.len());
        rest = &after[end..];
        lower_rest = &lower_rest[pos + key.len() + end..];
    }
    out.push_str(rest);
    out
}

fn scrub_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find("://") {
        let after = &rest[pos + 3..];
        if let Some(at) = after.find('@') {
            let userinfo = &after[..at];
            if userinfo.contains(':') && !userinfo.contains('/') {
                out.push_str(&rest[..pos + 3]);
                out.push_str(REDACTED);
                rest = &after[at..];
                continue;
            }
        }
        out.push_str(&rest[..pos + 3]);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Operating mode pinned by the policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RunMode {
    /// No paid calls; every `*Minor` cap is `0`.
    Offline,
    /// Paid calls permitted only inside the pinned caps.
    LiveCapped,
}
impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RunMode::Offline => "offline",
            RunMode::LiveCapped => "live-capped",
        }
    }
}

/// A prompt-free denial. Every variant is terminal for the attempted
/// operation under the pinned policy; retrying the same request under
/// the same policy denies again. `Display` output is credential-scrubbed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyDenial {
    /// Policy JSON was oversized, malformed, duplicated a key, or failed
    /// validation (including `interactive == true`).
    InvalidPolicy { reason: String },
    /// The tool is not in the role/stage allowlist intersection, or is
    /// on a deny list.
    ToolNotAllowed { role: String, tool: String },
    /// A skill or role requested a capability that can never be granted:
    /// `publish`, policy/budget mutation, credential access, or any
    /// capability outside the sealed policy.
    ForbiddenCapability { capability: String },
    /// The write path is outside the allowed prefixes or is malformed
    /// (`..`, backslash, absolute, drive prefix, control characters).
    UnauthorizedWrite { path: String },
    /// A paid reservation was attempted in `offline` mode.
    OfflinePaidCallForbidden { estimated_minor: u64 },
    /// The reservation would exceed the per-dispatch, per-stage, or
    /// per-run cap (including live reservations).
    BudgetExhausted {
        requested_minor: u64,
        cap_minor: u64,
        cap_kind: &'static str,
    },
    /// The run's overage latch is set; no further paid dispatch is
    /// permitted under this policy revision.
    OverageLatched { run_id: String },
    /// An attempt id was reserved twice, or settled/released unknown.
    ReservationConflict { attempt_id: String },
}
impl fmt::Display for PolicyDenial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::InvalidPolicy { reason } => {
                format!("invalid run policy: {reason}")
            }
            Self::ToolNotAllowed { role, tool } => {
                format!("tool '{tool}' is not allowed for role '{role}'")
            }
            Self::ForbiddenCapability { capability } => {
                format!("capability '{capability}' can never be granted by a skill or role")
            }
            Self::UnauthorizedWrite { path } => {
                format!("write path '{path}' is outside the allowed write prefixes")
            }
            Self::OfflinePaidCallForbidden { estimated_minor } => format!(
                "paid reservation of {estimated_minor} minor units denied in offline mode"
            ),
            Self::BudgetExhausted {
                requested_minor,
                cap_minor,
                cap_kind,
            } => format!(
                "reservation of {requested_minor} minor units exceeds the {cap_kind} cap of {cap_minor}"
            ),
            Self::OverageLatched { run_id } => {
                format!("run '{run_id}' is overage-latched; paid dispatch is stopped")
            }
            Self::ReservationConflict { attempt_id } => {
                format!("reservation conflict for attempt '{attempt_id}'")
            }
        };
        write!(f, "{}", scrub_credentials(&msg))
    }
}
impl std::error::Error for PolicyDenial {}

#[derive(Clone, Debug, PartialEq)]
enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self {
            bytes: text.as_bytes(),
            pos: 0,
        }
    }

    fn error(&self, what: &str) -> PolicyDenial {
        PolicyDenial::InvalidPolicy {
            reason: format!("{what} at byte {}", self.pos),
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn parse(&mut self) -> Result<JsonValue, PolicyDenial> {
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(self.error("trailing characters after JSON value"));
        }
        Ok(value)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, PolicyDenial> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("JSON nesting too deep"));
        }
        self.skip_ws();
        match self.bytes.get(self.pos) {
            Some(b'{') => self.parse_object(depth),
            Some(b'[') => self.parse_array(depth),
            Some(b'"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some(b't') => self.parse_literal("true", JsonValue::Bool(true)),
            Some(b'f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some(b'n') => self.parse_literal("null", JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number(),
            _ => Err(self.error("unexpected character")),
        }
    }

    fn parse_literal(
        &mut self,
        literal: &str,
        value: JsonValue,
    ) -> Result<JsonValue, PolicyDenial> {
        if self.bytes[self.pos..].starts_with(literal.as_bytes()) {
            self.pos += literal.len();
            Ok(value)
        } else {
            Err(self.error("invalid literal"))
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, PolicyDenial> {
        let start = self.pos;
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        let mut is_float = false;
        if self.bytes.get(self.pos) == Some(&b'.') {
            is_float = true;
            self.pos += 1;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.error("invalid number"))?;
        if is_float {
            text.parse::<f64>()
                .map(JsonValue::Float)
                .map_err(|_| self.error("invalid number"))
        } else {
            text.parse::<i64>()
                .map(JsonValue::Int)
                .map_err(|_| self.error("integer out of range"))
        }
    }

    fn parse_string(&mut self) -> Result<String, PolicyDenial> {
        self.pos += 1; // opening quote
        let mut out = String::new();
        loop {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| self.error("unterminated string"))?;
            match byte {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| self.error("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&cp) {
                                if self.bytes.get(self.pos) == Some(&b'\\')
                                    && self.bytes.get(self.pos + 1) == Some(&b'u')
                                {
                                    self.pos += 2;
                                    let low = self.parse_hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err(self.error("unpaired surrogate"));
                                    }
                                    let combined =
                                        0x1_0000 + (((cp - 0xD800) << 10) | (low - 0xDC00));
                                    out.push(
                                        char::from_u32(combined)
                                            .ok_or_else(|| self.error("invalid surrogate pair"))?,
                                    );
                                } else {
                                    return Err(self.error("unpaired surrogate"));
                                }
                            } else if (0xDC00..0xE000).contains(&cp) {
                                return Err(self.error("unpaired surrogate"));
                            } else {
                                out.push(
                                    char::from_u32(cp)
                                        .ok_or_else(|| self.error("invalid unicode escape"))?,
                                );
                            }
                        }
                        _ => return Err(self.error("invalid escape")),
                    }
                }
                0x00..=0x1F => return Err(self.error("control character in string")),
                _ => {
                    let start = self.pos;
                    let width = utf8_width(byte).ok_or_else(|| self.error("invalid utf-8"))?;
                    self.pos += width;
                    let s = std::str::from_utf8(&self.bytes[start..self.pos])
                        .map_err(|_| self.error("invalid utf-8"))?;
                    out.push_str(s);
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, PolicyDenial> {
        let mut value: u32 = 0;
        for _ in 0..4 {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or_else(|| self.error("truncated unicode escape"))?;
            self.pos += 1;
            let digit = (byte as char)
                .to_digit(16)
                .ok_or_else(|| self.error("invalid unicode escape"))?;
            value = value * 16 + digit;
        }
        Ok(value)
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, PolicyDenial> {
        self.pos += 1; // '['
        let mut items = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.error("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, PolicyDenial> {
        self.pos += 1; // '{'
        let mut entries: Vec<(String, JsonValue)> = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(self.error("expected object key string"));
            }
            let key = self.parse_string()?;
            if entries.iter().any(|(k, _)| k == &key) {
                return Err(PolicyDenial::InvalidPolicy {
                    reason: format!("duplicate JSON key '{key}'"),
                });
            }
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(self.error("expected ':' after object key"));
            }
            self.pos += 1;
            let value = self.parse_value(depth + 1)?;
            entries.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(self.error("expected ',' or '}' in object")),
            }
        }
    }
}

fn utf8_width(first: u8) -> Option<usize> {
    match first {
        0x00..=0x7F => Some(1),
        0xC2..=0xDF => Some(2),
        0xE0..=0xEF => Some(3),
        0xF0..=0xF4 => Some(4),
        _ => None,
    }
}

fn invalid(reason: impl Into<String>) -> PolicyDenial {
    PolicyDenial::InvalidPolicy {
        reason: reason.into(),
    }
}

fn obj_get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn req<'a>(value: &'a JsonValue, key: &str, ctx: &str) -> Result<&'a JsonValue, PolicyDenial> {
    obj_get(value, key).ok_or_else(|| invalid(format!("missing field '{key}' in {ctx}")))
}

fn as_obj<'a>(value: &'a JsonValue, ctx: &str) -> Result<&'a [(String, JsonValue)], PolicyDenial> {
    match value {
        JsonValue::Object(entries) => Ok(entries),
        _ => Err(invalid(format!("{ctx} must be a JSON object"))),
    }
}

fn reject_unknown(value: &JsonValue, allowed: &[&str], ctx: &str) -> Result<(), PolicyDenial> {
    for (key, _) in as_obj(value, ctx)? {
        if !allowed.contains(&key.as_str()) {
            return Err(invalid(format!("unknown field '{key}' in {ctx}")));
        }
    }
    Ok(())
}

fn as_str(value: &JsonValue, ctx: &str) -> Result<String, PolicyDenial> {
    match value {
        JsonValue::Str(text) => Ok(text.clone()),
        _ => Err(invalid(format!("{ctx} must be a string"))),
    }
}

fn as_bool(value: &JsonValue, ctx: &str) -> Result<bool, PolicyDenial> {
    match value {
        JsonValue::Bool(flag) => Ok(*flag),
        _ => Err(invalid(format!("{ctx} must be a boolean"))),
    }
}

fn as_u64(value: &JsonValue, ctx: &str) -> Result<u64, PolicyDenial> {
    match value {
        JsonValue::Int(n) if *n >= 0 => Ok(*n as u64),
        JsonValue::Int(n) => Err(invalid(format!("{ctx} must be >= 0, got {n}"))),
        _ => Err(invalid(format!("{ctx} must be an integer"))),
    }
}

fn as_string_array(value: &JsonValue, ctx: &str) -> Result<Vec<String>, PolicyDenial> {
    match value {
        JsonValue::Array(items) => items.iter().map(|item| as_str(item, ctx)).collect(),
        _ => Err(invalid(format!("{ctx} must be an array"))),
    }
}

/// One role/stage allow+deny list from the policy.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolRule {
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}
impl ToolRule {
    fn permits(&self, tool: &str) -> bool {
        self.allow.iter().any(|t| t == tool) && !self.deny.iter().any(|t| t == tool)
    }
}

/// An immutable run policy, sealed at load time. Fields are private and
/// there are no setters: once bound to a run, no skill or role output can
/// widen tools, write paths, spend caps, or retry ceilings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadedRunPolicy {
    policy_id: String,
    version: u64,
    mode: RunMode,
    allow_paid_calls: bool,
    currency: String,
    max_total_minor: u64,
    max_per_dispatch_minor: u64,
    max_per_stage_minor: u64,
    reservation_ttl_seconds: u64,
    allowed_write_paths: Vec<String>,
    by_role: BTreeMap<String, ToolRule>,
    by_stage: BTreeMap<String, ToolRule>,
    provider_allowlist: Vec<String>,
    max_retries: BTreeMap<String, u32>,
}

impl LoadedRunPolicy {
    pub fn policy_id(&self) -> &str {
        &self.policy_id
    }
    pub fn version(&self) -> u64 {
        self.version
    }
    pub fn mode(&self) -> RunMode {
        self.mode
    }
    pub fn allow_paid_calls(&self) -> bool {
        self.allow_paid_calls
    }
    pub fn currency(&self) -> &str {
        &self.currency
    }
    /// Hard cap on total spend for the run, in minor units.
    pub fn max_run_spend_minor(&self) -> u64 {
        self.max_total_minor
    }
    /// Alias using the JSON field name.
    pub fn max_total_minor(&self) -> u64 {
        self.max_total_minor
    }
    /// Cap on a single dispatch reservation, in minor units.
    pub fn max_dispatch_spend_minor(&self) -> u64 {
        self.max_per_dispatch_minor
    }
    /// Alias using the JSON field name.
    pub fn max_per_dispatch_minor(&self) -> u64 {
        self.max_per_dispatch_minor
    }
    /// Per-stage cap. The policy schema has no separate daily cap, so
    /// the strictest tighter-than-run cap (per-stage) is also reported
    /// as the daily ceiling a skill may never request above.
    pub fn max_daily_spend_minor(&self) -> u64 {
        self.max_per_stage_minor
    }
    pub fn max_per_stage_minor(&self) -> u64 {
        self.max_per_stage_minor
    }
    pub fn reservation_ttl_seconds(&self) -> u64 {
        self.reservation_ttl_seconds
    }
    pub fn allowed_write_paths(&self) -> &[String] {
        &self.allowed_write_paths
    }
    pub fn provider_allowlist(&self) -> &[String] {
        &self.provider_allowlist
    }
    /// Sealed retry ceiling (retries after the initial attempt) for an
    /// error class, if the policy pins one.
    pub fn max_retries(&self, error_class: &str) -> Option<u32> {
        self.max_retries.get(error_class).copied()
    }
    /// Alias using the `retry_limits` wording: the sealed ceiling for
    /// one specific error class, if pinned.
    pub fn retry_limit(&self, error_class: &str) -> Option<u32> {
        self.max_retries(error_class)
    }
    /// All sealed per-class retry ceilings.
    pub fn retry_limits(&self) -> &BTreeMap<String, u32> {
        &self.max_retries
    }
    fn role_rule(&self, role: &str) -> Option<&ToolRule> {
        self.by_role.get(role)
    }
    fn stage_rule(&self, stage: &str) -> Option<&ToolRule> {
        self.by_stage.get(stage)
    }
}

/// Loads and validates a noninteractive run policy from JSON text.
/// Rejects oversized input, duplicate keys, malformed JSON, unknown or
/// missing fields, invalid limits, and any `interactive: true`.
pub fn load_run_policy_json(json: &str) -> Result<LoadedRunPolicy, PolicyDenial> {
    if json.len() > MAX_POLICY_JSON_BYTES {
        return Err(invalid(format!(
            "policy JSON is {} bytes, over the {MAX_POLICY_JSON_BYTES}-byte limit",
            json.len()
        )));
    }
    let root = JsonParser::new(json).parse()?;
    policy_from_json(&root)
}

/// Loads a run policy from a file path.
pub fn load_run_policy_file(path: &std::path::Path) -> Result<LoadedRunPolicy, PolicyDenial> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| invalid(format!("cannot read policy file {}: {e}", path.display())))?;
    load_run_policy_json(&text)
}

fn parse_tool_map(
    value: &JsonValue,
    ctx: &str,
) -> Result<BTreeMap<String, ToolRule>, PolicyDenial> {
    let mut out = BTreeMap::new();
    for (name, rule) in as_obj(value, ctx)? {
        reject_unknown(rule, &["allow", "deny"], &format!("{ctx}.{name}"))?;
        let allow = match obj_get(rule, "allow") {
            Some(v) => as_string_array(v, &format!("{ctx}.{name}.allow"))?,
            None => Vec::new(),
        };
        let deny = match obj_get(rule, "deny") {
            Some(v) => as_string_array(v, &format!("{ctx}.{name}.deny"))?,
            None => Vec::new(),
        };
        out.insert(name.clone(), ToolRule { allow, deny });
    }
    Ok(out)
}

fn is_valid_prefix(prefix: &str) -> bool {
    !prefix.is_empty()
        && !prefix.starts_with('/')
        && !prefix.contains('\\')
        && !prefix.chars().any(|c| c.is_control())
        && !prefix.split('/').any(|seg| seg == "..")
        && !has_drive_prefix(prefix)
}

fn has_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

#[allow(clippy::too_many_lines)]
fn policy_from_json(root: &JsonValue) -> Result<LoadedRunPolicy, PolicyDenial> {
    reject_unknown(
        root,
        &[
            "policyId",
            "version",
            "mode",
            "allowPaidCalls",
            "currency",
            "spend",
            "tools",
            "providers",
            "retries",
            "quality",
            "checkpoint",
            "interactive",
        ],
        "policy",
    )?;
    if let Some(interactive) = obj_get(root, "interactive") {
        if as_bool(interactive, "interactive")? {
            return Err(invalid(
                "interactive policies are forbidden for unattended runs",
            ));
        }
    }
    let policy_id = as_str(req(root, "policyId", "policy")?, "policyId")?;
    if policy_id.trim().is_empty() {
        return Err(invalid("policyId must be non-empty"));
    }
    let version = as_u64(req(root, "version", "policy")?, "version")?;
    if version != 1 {
        return Err(invalid(format!("unsupported policy version {version}")));
    }
    let mode_text = as_str(req(root, "mode", "policy")?, "mode")?;
    let mode = match mode_text.as_str() {
        "offline" => RunMode::Offline,
        "live-capped" => RunMode::LiveCapped,
        other => return Err(invalid(format!("unknown policy mode '{other}'"))),
    };
    let allow_paid_calls = as_bool(req(root, "allowPaidCalls", "policy")?, "allowPaidCalls")?;
    let currency = as_str(req(root, "currency", "policy")?, "currency")?;
    if currency.len() != 3 || !currency.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(invalid("currency must be a 3-letter ISO 4217 code"));
    }

    let spend = req(root, "spend", "policy")?;
    reject_unknown(
        spend,
        &[
            "maxTotalMinor",
            "maxPerDispatchMinor",
            "maxPerStageMinor",
            "reservationTtlSeconds",
            "reservationBasis",
            "requireProviderEnforcedCap",
        ],
        "spend",
    )?;
    let max_total = as_u64(req(spend, "maxTotalMinor", "spend")?, "spend.maxTotalMinor")?;
    let max_dispatch = as_u64(
        req(spend, "maxPerDispatchMinor", "spend")?,
        "spend.maxPerDispatchMinor",
    )?;
    let max_stage = as_u64(
        req(spend, "maxPerStageMinor", "spend")?,
        "spend.maxPerStageMinor",
    )?;
    let ttl = as_u64(
        req(spend, "reservationTtlSeconds", "spend")?,
        "spend.reservationTtlSeconds",
    )?;
    if ttl == 0 {
        return Err(invalid("spend.reservationTtlSeconds must be positive"));
    }
    let basis = as_str(
        req(spend, "reservationBasis", "spend")?,
        "spend.reservationBasis",
    )?;
    if basis != "worst-case-upper-bound" {
        return Err(invalid(
            "spend.reservationBasis must be 'worst-case-upper-bound'",
        ));
    }
    let require_cap = as_bool(
        req(spend, "requireProviderEnforcedCap", "spend")?,
        "spend.requireProviderEnforcedCap",
    )?;
    match mode {
        RunMode::Offline => {
            if allow_paid_calls {
                return Err(invalid("offline mode requires allowPaidCalls=false"));
            }
            if max_total != 0 || max_dispatch != 0 || max_stage != 0 {
                return Err(invalid("offline mode requires all spend caps to be 0"));
            }
            if require_cap {
                return Err(invalid(
                    "offline mode requires requireProviderEnforcedCap=false",
                ));
            }
        }
        RunMode::LiveCapped => {
            if !allow_paid_calls {
                return Err(invalid("live-capped mode requires allowPaidCalls=true"));
            }
            if max_total == 0 || max_dispatch == 0 {
                return Err(invalid(
                    "live-capped mode requires positive total and per-dispatch caps",
                ));
            }
            if !(max_dispatch <= max_stage && max_stage <= max_total) {
                return Err(invalid(
                    "live-capped caps must satisfy maxPerDispatchMinor <= maxPerStageMinor <= maxTotalMinor",
                ));
            }
            if !require_cap {
                return Err(invalid(
                    "live-capped mode requires requireProviderEnforcedCap=true",
                ));
            }
        }
    }

    let tools = req(root, "tools", "policy")?;
    reject_unknown(
        tools,
        &["default", "allowedPaths", "byRole", "byStage"],
        "tools",
    )?;
    if as_str(req(tools, "default", "tools")?, "tools.default")? != "deny" {
        return Err(invalid("tools.default must be 'deny'"));
    }
    let allowed_paths =
        as_string_array(req(tools, "allowedPaths", "tools")?, "tools.allowedPaths")?;
    for prefix in &allowed_paths {
        if !is_valid_prefix(prefix) {
            return Err(invalid(format!(
                "allowedPaths entry '{prefix}' escapes the project boundary"
            )));
        }
    }
    let by_role = parse_tool_map(req(tools, "byRole", "tools")?, "tools.byRole")?;
    let by_stage = parse_tool_map(req(tools, "byStage", "tools")?, "tools.byStage")?;

    let providers = req(root, "providers", "policy")?;
    reject_unknown(providers, &["allowlist", "fallback"], "providers")?;
    let allowlist = as_string_array(
        req(providers, "allowlist", "providers")?,
        "providers.allowlist",
    )?;
    if allowlist.is_empty() {
        return Err(invalid("providers.allowlist must be non-empty"));
    }
    if mode == RunMode::Offline {
        for provider in &allowlist {
            if !provider.starts_with("fake-") && !provider.starts_with("local-") {
                return Err(invalid(format!(
                    "offline allowlist entry '{provider}' is not a fake/local adapter"
                )));
            }
        }
    }
    let fallback = req(providers, "fallback", "providers")?;
    reject_unknown(
        fallback,
        &[
            "enabled",
            "onlyBeforeSideEffects",
            "maxFallbacksPerDispatch",
            "chain",
        ],
        "providers.fallback",
    )?;
    let _ = as_bool(
        req(fallback, "enabled", "providers.fallback")?,
        "providers.fallback.enabled",
    )?;
    let _ = as_bool(
        req(fallback, "onlyBeforeSideEffects", "providers.fallback")?,
        "providers.fallback.onlyBeforeSideEffects",
    )?;
    let _ = as_u64(
        req(fallback, "maxFallbacksPerDispatch", "providers.fallback")?,
        "providers.fallback.maxFallbacksPerDispatch",
    )?;
    let chain = as_string_array(
        req(fallback, "chain", "providers.fallback")?,
        "providers.fallback.chain",
    )?;
    for entry in &chain {
        if !allowlist.contains(entry) {
            return Err(invalid(format!(
                "fallback chain entry '{entry}' is not in providers.allowlist"
            )));
        }
    }

    let retries_value = req(root, "retries", "policy")?;
    let mut max_retries: BTreeMap<String, u32> = BTreeMap::new();
    for (class, entry) in as_obj(retries_value, "retries")? {
        let value = as_u64(
            req(entry, "maxRetries", &format!("retries.{class}"))?,
            &format!("retries.{class}.maxRetries"),
        )?;
        let value = u32::try_from(value)
            .map_err(|_| invalid(format!("retries.{class}.maxRetries is too large")))?;
        if ZERO_RETRY_CLASSES.contains(&class.as_str()) && value != 0 {
            return Err(invalid(format!(
                "retries.{class}.maxRetries must be 0 (deterministic denial)"
            )));
        }
        max_retries.insert(class.clone(), value);
    }
    for class in REQUIRED_RETRY_CLASSES {
        if !max_retries.contains_key(class) {
            return Err(invalid(format!(
                "retries.{class} is required (explicit maxRetries ceiling)"
            )));
        }
    }

    let quality = req(root, "quality", "policy")?;
    reject_unknown(
        quality,
        &[
            "requireSchemaValid",
            "requirePreviewPass",
            "repair",
            "thresholds",
        ],
        "quality",
    )?;
    if !as_bool(
        req(quality, "requireSchemaValid", "quality")?,
        "quality.requireSchemaValid",
    )? {
        return Err(invalid("quality.requireSchemaValid must be true"));
    }
    if !as_bool(
        req(quality, "requirePreviewPass", "quality")?,
        "quality.requirePreviewPass",
    )? {
        return Err(invalid("quality.requirePreviewPass must be true"));
    }
    let repair = req(quality, "repair", "quality")?;
    reject_unknown(
        repair,
        &["maxRepairsPerStage", "maxRepairsPerRun", "scope"],
        "quality.repair",
    )?;
    let _ = as_u64(
        req(repair, "maxRepairsPerStage", "quality.repair")?,
        "quality.repair.maxRepairsPerStage",
    )?;
    let _ = as_u64(
        req(repair, "maxRepairsPerRun", "quality.repair")?,
        "quality.repair.maxRepairsPerRun",
    )?;
    if as_str(
        req(repair, "scope", "quality.repair")?,
        "quality.repair.scope",
    )? != "smallest-invalid-part"
    {
        return Err(invalid(
            "quality.repair.scope must be 'smallest-invalid-part'",
        ));
    }
    let _ = req(quality, "thresholds", "quality")?;

    let checkpoint = req(root, "checkpoint", "policy")?;
    reject_unknown(
        checkpoint,
        &[
            "resumeWith",
            "allowSamePolicyResume",
            "allowSupersedingPolicyRevision",
            "requireSamePinnedInputsForStageReuse",
        ],
        "checkpoint",
    )?;
    if as_str(
        req(checkpoint, "resumeWith", "checkpoint")?,
        "checkpoint.resumeWith",
    )? != "same-pinned-inputs-or-superseding-policy-revision"
    {
        return Err(invalid(
            "checkpoint.resumeWith must be 'same-pinned-inputs-or-superseding-policy-revision'",
        ));
    }
    for flag in [
        "allowSamePolicyResume",
        "allowSupersedingPolicyRevision",
        "requireSamePinnedInputsForStageReuse",
    ] {
        if !as_bool(req(checkpoint, flag, "checkpoint")?, flag)? {
            return Err(invalid(format!("checkpoint.{flag} must be true")));
        }
    }

    Ok(LoadedRunPolicy {
        policy_id,
        version,
        mode,
        allow_paid_calls,
        currency,
        max_total_minor: max_total,
        max_per_dispatch_minor: max_dispatch,
        max_per_stage_minor: max_stage,
        reservation_ttl_seconds: ttl,
        allowed_write_paths: allowed_paths,
        by_role,
        by_stage,
        provider_allowlist: allowlist,
        max_retries,
    })
}

/// Normalizes a candidate write path, or returns `None` when the path is
/// malformed: empty, absolute, backslashed, drive-prefixed, containing
/// `..` segments or control characters.
fn normalize_write_path(path: &str) -> Option<String> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.chars().any(|c| c.is_control())
        || has_drive_prefix(path)
    {
        return None;
    }
    let mut segments: Vec<&str> = Vec::new();
    for segment in path.split('/') {
        if segment.is_empty() || segment == "." {
            continue;
        }
        if segment == ".." {
            return None;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return None;
    }
    Some(segments.join("/"))
}

/// Unconditionally forbidden capabilities, matched case-insensitively.
fn is_forbidden_capability(tool: &str) -> bool {
    let lower = tool.to_ascii_lowercase();
    FORBIDDEN_CAPABILITIES.contains(&lower.as_str())
        || lower.contains("publish")
        || lower.contains("budget.override")
        || lower.contains("policy.mutate")
}

/// Denies any tool outside the role (and, when given, stage) allowlist
/// intersection, and any forbidden capability, without prompting.
pub fn authorize_tool_call(
    policy: &LoadedRunPolicy,
    role: &str,
    stage: Option<&str>,
    tool: &str,
) -> Result<(), PolicyDenial> {
    if is_forbidden_capability(tool) {
        return Err(PolicyDenial::ForbiddenCapability {
            capability: tool.to_string(),
        });
    }
    let denied = || PolicyDenial::ToolNotAllowed {
        role: role.to_string(),
        tool: tool.to_string(),
    };
    match policy.role_rule(role) {
        Some(rule) if rule.permits(tool) => {}
        _ => return Err(denied()),
    }
    if let Some(stage) = stage {
        match policy.stage_rule(stage) {
            Some(rule) if rule.permits(tool) => {}
            _ => return Err(denied()),
        }
    }
    Ok(())
}

/// Denies any write outside the policy's allowed prefixes. Returns the
/// normalized relative path on success.
pub fn authorize_write_path(policy: &LoadedRunPolicy, path: &str) -> Result<String, PolicyDenial> {
    let normalized = normalize_write_path(path).ok_or_else(|| PolicyDenial::UnauthorizedWrite {
        path: path.to_string(),
    })?;
    for prefix in policy.allowed_write_paths() {
        let prefix = prefix.trim_end_matches('/');
        if normalized == prefix || normalized.starts_with(&format!("{prefix}/")) {
            return Ok(normalized);
        }
    }
    Err(PolicyDenial::UnauthorizedWrite {
        path: path.to_string(),
    })
}

/// Capabilities a skill package or role output claims it wants. The
/// guard intersects every claim against the sealed policy; a claim can
/// never widen tools, write paths, budgets, or retry ceilings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkillCapabilityClaim {
    pub skill_id: String,
    pub tools: Vec<String>,
    pub write_paths: Vec<String>,
    pub requested_max_total_minor: Option<u64>,
    pub requested_max_per_dispatch_minor: Option<u64>,
    pub requested_max_daily_minor: Option<u64>,
    pub requested_max_retries: Option<u32>,
    /// Error class `requested_max_retries` applies to, if any. When
    /// set, the request is checked against that class's ceiling only
    /// (unknown classes are denied). When unset, a global retry claim
    /// must not exceed the ceiling of *every* class.
    pub retry_class: Option<String>,
}

/// Rejects a skill claim that asks for anything the sealed policy does
/// not already allow, with no mutation of the policy.
pub fn validate_skill_capabilities(
    policy: &LoadedRunPolicy,
    claim: &SkillCapabilityClaim,
) -> Result<(), PolicyDenial> {
    for tool in &claim.tools {
        if is_forbidden_capability(tool) {
            return Err(PolicyDenial::ForbiddenCapability {
                capability: tool.clone(),
            });
        }
        let allowed_somewhere = policy.by_role.values().any(|r| r.permits(tool))
            || policy.by_stage.values().any(|r| r.permits(tool));
        if !allowed_somewhere {
            return Err(PolicyDenial::ForbiddenCapability {
                capability: tool.clone(),
            });
        }
    }
    for path in &claim.write_paths {
        authorize_write_path(policy, path).map_err(|_| PolicyDenial::ForbiddenCapability {
            capability: format!("write:{path}"),
        })?;
    }
    // Retry ceilings are per error class: never compare a request
    // against the largest ceiling across classes.
    if let Some(requested) = claim.requested_max_retries {
        let retry_widened = match &claim.retry_class {
            Some(class) => match policy.retry_limits().get(class) {
                // Unknown class: no sealed ceiling permits the claim.
                None => true,
                Some(&ceiling) => requested > ceiling,
            },
            // Global/unclassified claim applies to every class, so it
            // must fit under every class's ceiling.
            None => {
                policy.retry_limits().is_empty()
                    || !policy
                        .retry_limits()
                        .values()
                        .all(|&ceiling| requested <= ceiling)
            }
        };
        if retry_widened {
            return Err(PolicyDenial::ForbiddenCapability {
                capability: "budget.override".to_string(),
            });
        }
    } else if claim.retry_class.is_some() {
        // A named retry class with no ceiling pinned for it is unknown.
        let known = claim
            .retry_class
            .as_ref()
            .is_some_and(|class| policy.retry_limits().contains_key(class));
        if !known {
            return Err(PolicyDenial::ForbiddenCapability {
                capability: "budget.override".to_string(),
            });
        }
    }
    let widened = claim
        .requested_max_total_minor
        .is_some_and(|v| v > policy.max_run_spend_minor())
        || claim
            .requested_max_per_dispatch_minor
            .is_some_and(|v| v > policy.max_dispatch_spend_minor())
        || claim
            .requested_max_daily_minor
            .is_some_and(|v| v > policy.max_daily_spend_minor());
    if widened {
        return Err(PolicyDenial::ForbiddenCapability {
            capability: "budget.override".to_string(),
        });
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct LiveReservation {
    run_id: String,
    request_key: String,
    stage: String,
    amount_minor: u64,
    /// `reserved_at + reservation_ttl_secs` (saturating). Only an
    /// undispatched (pre-acceptance) reservation may expire at this
    /// deadline; a dispatched reservation retains spend until it is
    /// settled or reconciled.
    expires_at_secs: u64,
    /// Set once the dispatch has actually been sent. Dispatched
    /// reservations are never TTL-expired or pre-acceptance-released.
    dispatched: bool,
}

/// A finished attempt, retained permanently so its id can never be
/// replayed as a fresh reservation or a stale settlement.
#[derive(Clone, Debug)]
enum TerminalAttempt {
    Settled {
        reserved_minor: u64,
        actual_minor: u64,
        overage_latched: bool,
    },
    Released,
}

#[derive(Debug, Default)]
struct Ledger {
    live: HashMap<String, LiveReservation>,
    /// Every settled/released attempt id, kept for the ledger's life.
    terminal_attempts: HashMap<String, TerminalAttempt>,
    // Aggregates are u128 so cap arithmetic near u64::MAX can never
    // overflow/wrap and admit excess spend.
    settled_by_run: HashMap<String, u128>,
    settled_by_run_stage: HashMap<(String, String), u128>,
    live_by_run: HashMap<String, u128>,
    live_by_run_stage: HashMap<(String, String), u128>,
    overage_latched_runs: HashSet<String>,
}

/// Result of a successful reservation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reservation {
    pub run_id: String,
    pub request_key: String,
    pub attempt_id: String,
    pub stage: String,
    pub amount_minor: u64,
    /// Deadline (`reserved_at + reservation_ttl_secs`, saturating): an
    /// undispatched reservation reaching this time may be expired via
    /// [`SpendBudgetGate::expire_stale`]; a dispatched one is retained.
    pub expires_at_secs: u64,
}

/// Result of settling a reservation to its verified actual cost.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settlement {
    pub attempt_id: String,
    pub reserved_minor: u64,
    pub actual_minor: u64,
    /// True when the actual exceeded the reservation; the run latches
    /// and no further paid dispatch is permitted under this revision.
    pub overage_latched: bool,
}

/// Concurrency-safe spend ledger. The cap check and the reservation
/// write happen under a single mutex lock, so N racing jobs can never
/// collectively exceed the per-dispatch, per-stage, or per-run cap.
#[derive(Clone, Debug)]
pub struct SpendBudgetGate {
    mode: RunMode,
    allow_paid_calls: bool,
    max_per_dispatch_minor: u64,
    max_per_stage_minor: u64,
    max_run_minor: u64,
    reservation_ttl_secs: u64,
    ledger: Arc<Mutex<Ledger>>,
}

/// Fallback TTL for gates built from explicit caps without a policy
/// (matches the shipped policy fixtures).
const DEFAULT_RESERVATION_TTL_SECS: u64 = 900;

/// Current unix time in seconds, saturating at 0 before the epoch.
fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
/// Alias: the gate is the concurrency-safe budget ledger.
pub type ConcurrencyBudgetLedger = SpendBudgetGate;

impl SpendBudgetGate {
    /// Builds a gate bound to a sealed policy's caps and mode,
    /// including its pinned `reservationTtlSeconds`.
    pub fn new(policy: &LoadedRunPolicy) -> Self {
        Self {
            mode: policy.mode(),
            allow_paid_calls: policy.allow_paid_calls(),
            max_per_dispatch_minor: policy.max_dispatch_spend_minor(),
            max_per_stage_minor: policy.max_per_stage_minor(),
            max_run_minor: policy.max_run_spend_minor(),
            reservation_ttl_secs: policy.reservation_ttl_seconds(),
            ledger: Arc::new(Mutex::new(Ledger::default())),
        }
    }

    /// Builds a gate from explicit caps (used by tests and embedders
    /// that pin caps outside a loaded policy file). Reservations use
    /// [`DEFAULT_RESERVATION_TTL_SECS`]; pin a TTL with
    /// [`Self::with_caps_and_reservation_ttl`].
    pub fn with_caps(
        mode: RunMode,
        allow_paid_calls: bool,
        max_per_dispatch_minor: u64,
        max_per_stage_minor: u64,
        max_run_minor: u64,
    ) -> Self {
        Self::with_caps_and_reservation_ttl(
            mode,
            allow_paid_calls,
            max_per_dispatch_minor,
            max_per_stage_minor,
            max_run_minor,
            DEFAULT_RESERVATION_TTL_SECS,
        )
    }

    /// Builds a gate from explicit caps plus a reservation TTL in
    /// seconds (the `reservationTtlSeconds` counterpart of
    /// [`Self::new`] for gates not bound to a loaded policy).
    pub fn with_caps_and_reservation_ttl(
        mode: RunMode,
        allow_paid_calls: bool,
        max_per_dispatch_minor: u64,
        max_per_stage_minor: u64,
        max_run_minor: u64,
        reservation_ttl_secs: u64,
    ) -> Self {
        Self {
            mode,
            allow_paid_calls,
            max_per_dispatch_minor,
            max_per_stage_minor,
            max_run_minor,
            reservation_ttl_secs,
            ledger: Arc::new(Mutex::new(Ledger::default())),
        }
    }

    /// The pinned reservation TTL in seconds: how long an
    /// undispatched reservation may live before it can expire.
    pub fn reservation_ttl_seconds(&self) -> u64 {
        self.reservation_ttl_secs
    }

    /// Alias using the shorter `ttl_secs` wording.
    pub fn reservation_ttl_secs(&self) -> u64 {
        self.reservation_ttl_secs
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Ledger> {
        self.ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Atomically reserves `estimated_minor` for one dispatch when the
    /// amount fits every cap against settled spend plus live
    /// reservations. Denies without prompting otherwise.
    pub fn try_reserve(
        &self,
        run_id: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
    ) -> Result<Reservation, PolicyDenial> {
        self.try_reserve_at(run_id, request_key, attempt_id, estimated_minor, now_secs())
    }

    /// [`Self::try_reserve`] with an explicit clock reading, so TTL
    /// expiry is deterministic in tests and embedder-driven schedulers.
    /// The reservation records `now_secs + reservation_ttl_secs` as its
    /// `expires_at_secs` deadline.
    pub fn try_reserve_at(
        &self,
        run_id: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
        now_secs: u64,
    ) -> Result<Reservation, PolicyDenial> {
        self.try_reserve_for_stage_at(
            run_id,
            "",
            request_key,
            attempt_id,
            estimated_minor,
            now_secs,
        )
    }

    /// Stage-scoped variant of [`Self::try_reserve`]; the per-stage cap
    /// is enforced against reservations for the same run and stage.
    pub fn try_reserve_for_stage(
        &self,
        run_id: &str,
        stage: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
    ) -> Result<Reservation, PolicyDenial> {
        self.try_reserve_for_stage_at(
            run_id,
            stage,
            request_key,
            attempt_id,
            estimated_minor,
            now_secs(),
        )
    }

    /// Stage-scoped [`Self::try_reserve_at`]: reserves at `now_secs`
    /// and first expires stale undispatched reservations as of that
    /// reading, so an expired pre-dispatch hold frees its cap again.
    #[allow(clippy::too_many_arguments)]
    pub fn try_reserve_for_stage_at(
        &self,
        run_id: &str,
        stage: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
        now_secs: u64,
    ) -> Result<Reservation, PolicyDenial> {
        if (self.mode == RunMode::Offline || !self.allow_paid_calls) && estimated_minor > 0 {
            return Err(PolicyDenial::OfflinePaidCallForbidden { estimated_minor });
        }
        let expires_at_secs = now_secs.saturating_add(self.reservation_ttl_secs);
        let mut ledger = self.lock();
        expire_stale_locked(&mut ledger, now_secs);
        if ledger.overage_latched_runs.contains(run_id) {
            return Err(PolicyDenial::OverageLatched {
                run_id: run_id.to_string(),
            });
        }
        if ledger.live.contains_key(attempt_id) || ledger.terminal_attempts.contains_key(attempt_id)
        {
            return Err(PolicyDenial::ReservationConflict {
                attempt_id: attempt_id.to_string(),
            });
        }
        if estimated_minor > self.max_per_dispatch_minor {
            return Err(PolicyDenial::BudgetExhausted {
                requested_minor: estimated_minor,
                cap_minor: self.max_per_dispatch_minor,
                cap_kind: "per-dispatch",
            });
        }
        let stage_key = (run_id.to_string(), stage.to_string());
        // All cap arithmetic in u128: spent + reserved + estimated can
        // exceed u64::MAX when caps are pinned near it, and must deny
        // cleanly instead of wrapping.
        let stage_committed = ledger
            .settled_by_run_stage
            .get(&stage_key)
            .copied()
            .unwrap_or(0)
            + ledger
                .live_by_run_stage
                .get(&stage_key)
                .copied()
                .unwrap_or(0);
        if stage_committed + u128::from(estimated_minor) > u128::from(self.max_per_stage_minor) {
            return Err(PolicyDenial::BudgetExhausted {
                requested_minor: estimated_minor,
                cap_minor: self.max_per_stage_minor,
                cap_kind: "per-stage",
            });
        }
        let run_committed = ledger.settled_by_run.get(run_id).copied().unwrap_or(0)
            + ledger.live_by_run.get(run_id).copied().unwrap_or(0);
        if run_committed + u128::from(estimated_minor) > u128::from(self.max_run_minor) {
            return Err(PolicyDenial::BudgetExhausted {
                requested_minor: estimated_minor,
                cap_minor: self.max_run_minor,
                cap_kind: "per-run",
            });
        }
        ledger.live.insert(
            attempt_id.to_string(),
            LiveReservation {
                run_id: run_id.to_string(),
                request_key: request_key.to_string(),
                stage: stage.to_string(),
                amount_minor: estimated_minor,
                expires_at_secs,
                dispatched: false,
            },
        );
        let est = u128::from(estimated_minor);
        let run_live = ledger.live_by_run.entry(run_id.to_string()).or_default();
        *run_live = run_live.saturating_add(est);
        let stage_live = ledger.live_by_run_stage.entry(stage_key).or_default();
        *stage_live = stage_live.saturating_add(est);
        Ok(Reservation {
            run_id: run_id.to_string(),
            request_key: request_key.to_string(),
            attempt_id: attempt_id.to_string(),
            stage: stage.to_string(),
            amount_minor: estimated_minor,
            expires_at_secs,
        })
    }

    /// Settles a live reservation to its verified actual cost. When the
    /// actual exceeds the reservation, the actual is recorded faithfully
    /// (never clamped) and the run's overage latch is set.
    pub fn settle(&self, attempt_id: &str, actual_minor: u64) -> Result<Settlement, PolicyDenial> {
        let mut ledger = self.lock();
        // Replay of a terminal attempt: idempotent only when it matches
        // the recorded settlement exactly; never consume a (new) live
        // reservation or alter spend for a stale settlement.
        if !ledger.live.contains_key(attempt_id) {
            return match ledger.terminal_attempts.get(attempt_id) {
                Some(TerminalAttempt::Settled {
                    reserved_minor,
                    actual_minor: recorded,
                    overage_latched,
                }) if *recorded == actual_minor => Ok(Settlement {
                    attempt_id: attempt_id.to_string(),
                    reserved_minor: *reserved_minor,
                    actual_minor: *recorded,
                    overage_latched: *overage_latched,
                }),
                _ => Err(PolicyDenial::ReservationConflict {
                    attempt_id: attempt_id.to_string(),
                }),
            };
        }
        let reservation =
            ledger
                .live
                .remove(attempt_id)
                .ok_or_else(|| PolicyDenial::ReservationConflict {
                    attempt_id: attempt_id.to_string(),
                })?;
        decrement(
            &mut ledger.live_by_run,
            &reservation.run_id,
            u128::from(reservation.amount_minor),
        );
        let stage_key = (reservation.run_id.clone(), reservation.stage.clone());
        decrement(
            &mut ledger.live_by_run_stage,
            &stage_key,
            u128::from(reservation.amount_minor),
        );
        let actual = u128::from(actual_minor);
        let run_settled = ledger
            .settled_by_run
            .entry(reservation.run_id.clone())
            .or_default();
        *run_settled = run_settled.saturating_add(actual);
        let stage_settled = ledger.settled_by_run_stage.entry(stage_key).or_default();
        *stage_settled = stage_settled.saturating_add(actual);
        let overage_latched = actual_minor > reservation.amount_minor;
        if overage_latched {
            ledger
                .overage_latched_runs
                .insert(reservation.run_id.clone());
        }
        ledger.terminal_attempts.insert(
            attempt_id.to_string(),
            TerminalAttempt::Settled {
                reserved_minor: reservation.amount_minor,
                actual_minor,
                overage_latched,
            },
        );
        Ok(Settlement {
            attempt_id: attempt_id.to_string(),
            reserved_minor: reservation.amount_minor,
            actual_minor,
            overage_latched,
        })
    }

    /// Releases a live reservation after a verified pre-acceptance
    /// failure. Returns `true` when a reservation was actually held.
    pub fn release_pre_acceptance(&self, attempt_id: &str) -> Result<bool, PolicyDenial> {
        let mut ledger = self.lock();
        if !ledger.live.contains_key(attempt_id) {
            return match ledger.terminal_attempts.get(attempt_id) {
                // Idempotent replay of an identical release frees nothing.
                Some(TerminalAttempt::Released) => Ok(false),
                // Releasing a settled attempt is a conflict, not a no-op
                // that could mask a stale replay.
                Some(TerminalAttempt::Settled { .. }) => Err(PolicyDenial::ReservationConflict {
                    attempt_id: attempt_id.to_string(),
                }),
                None => Ok(false),
            };
        }
        // A dispatched reservation is unknown-outcome until reconciled:
        // it retains spend and can never be pre-acceptance-released.
        if ledger.live.get(attempt_id).is_some_and(|r| r.dispatched) {
            return Err(PolicyDenial::ReservationConflict {
                attempt_id: attempt_id.to_string(),
            });
        }
        let Some(reservation) = ledger.live.remove(attempt_id) else {
            return Ok(false);
        };
        decrement(
            &mut ledger.live_by_run,
            &reservation.run_id,
            u128::from(reservation.amount_minor),
        );
        let stage_key = (reservation.run_id.clone(), reservation.stage.clone());
        decrement(
            &mut ledger.live_by_run_stage,
            &stage_key,
            u128::from(reservation.amount_minor),
        );
        ledger
            .terminal_attempts
            .insert(attempt_id.to_string(), TerminalAttempt::Released);
        Ok(true)
    }

    /// Marks a live reservation dispatched (sent, acceptance unknown).
    /// Returns `true` when a live reservation was marked. A dispatched
    /// reservation is never TTL-expired and never
    /// pre-acceptance-released: its spend is retained until it is
    /// settled or otherwise reconciled.
    pub fn mark_dispatched(&self, attempt_id: &str) -> bool {
        match self.lock().live.get_mut(attempt_id) {
            Some(reservation) => {
                reservation.dispatched = true;
                true
            }
            None => false,
        }
    }

    /// Expires every undispatched (pre-acceptance) reservation whose
    /// `expires_at_secs` deadline has been reached at `now_secs`,
    /// freeing its spend and making the attempt id terminal
    /// (`Released`, never reusable). Dispatched reservations are
    /// retained in full until reconciled. Returns how many expired.
    pub fn expire_stale(&self, now_secs: u64) -> usize {
        expire_stale_locked(&mut self.lock(), now_secs)
    }

    /// The stable request key bound to a live reservation, if held.
    pub fn request_key_for_attempt(&self, attempt_id: &str) -> Option<String> {
        self.lock()
            .live
            .get(attempt_id)
            .map(|r| r.request_key.clone())
    }

    /// Whether the overage latch is set for a run.
    pub fn overage_latched(&self, run_id: &str) -> bool {
        self.lock().overage_latched_runs.contains(run_id)
    }

    /// Whether an attempt id is already settled or released (terminal);
    /// such ids can never be reserved or settled again.
    pub fn is_terminal_attempt(&self, attempt_id: &str) -> bool {
        self.lock().terminal_attempts.contains_key(attempt_id)
    }

    /// Settled plus live-reserved minor units for a run.
    pub fn committed_minor(&self, run_id: &str) -> u64 {
        let ledger = self.lock();
        let total = ledger.settled_by_run.get(run_id).copied().unwrap_or(0)
            + ledger.live_by_run.get(run_id).copied().unwrap_or(0);
        u64::try_from(total).unwrap_or(u64::MAX)
    }

    /// Live-reserved (not yet settled) minor units for a run.
    pub fn reserved_minor(&self, run_id: &str) -> u64 {
        let total = self.lock().live_by_run.get(run_id).copied().unwrap_or(0);
        u64::try_from(total).unwrap_or(u64::MAX)
    }
}

/// Expires stale undispatched reservations in `ledger` as of
/// `now_secs` (deadline reached: `expires_at_secs <= now_secs`).
/// Dispatched reservations are retained. Returns the count expired.
fn expire_stale_locked(ledger: &mut Ledger, now_secs: u64) -> usize {
    let stale: Vec<String> = ledger
        .live
        .iter()
        .filter(|(_, r)| !r.dispatched && r.expires_at_secs <= now_secs)
        .map(|(attempt_id, _)| attempt_id.clone())
        .collect();
    let mut expired = 0;
    for attempt_id in stale {
        let Some(reservation) = ledger.live.remove(&attempt_id) else {
            continue;
        };
        decrement(
            &mut ledger.live_by_run,
            &reservation.run_id,
            u128::from(reservation.amount_minor),
        );
        let stage_key = (reservation.run_id.clone(), reservation.stage.clone());
        decrement(
            &mut ledger.live_by_run_stage,
            &stage_key,
            u128::from(reservation.amount_minor),
        );
        ledger
            .terminal_attempts
            .insert(attempt_id, TerminalAttempt::Released);
        expired += 1;
    }
    expired
}

fn decrement<K: std::cmp::Eq + std::hash::Hash + Clone>(
    map: &mut HashMap<K, u128>,
    key: &K,
    amount: u128,
) {
    if let Some(value) = map.get_mut(key) {
        *value = value.saturating_sub(amount);
    }
}

/// Structured, credential-free audit trail. Messages are scrubbed at
/// record time and again at format time, so no entry can ever contain
/// a credential-looking string.
#[derive(Clone, Debug, Default)]
pub struct PolicyAuditLog {
    entries: Arc<Mutex<Vec<String>>>,
}

impl PolicyAuditLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records one event; `message` is scrubbed before storage.
    pub fn record(&self, kind: &str, message: &str) {
        let line = scrub_credentials(&format!("{kind}: {message}"));
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(line);
    }

    /// All formatted entries, oldest first.
    pub fn entries(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|e| scrub_credentials(e))
            .collect()
    }

    /// All entries joined into one log block.
    pub fn format_all(&self) -> String {
        self.entries().join("\n")
    }

    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The unattended dispatch guard: a sealed policy plus its spend ledger
/// and audit log. Load it before invoking any production role; every
/// tool call, write path, skill claim, and paid reservation goes through
/// it, and every decision is audited without credentials.
#[derive(Clone, Debug)]
pub struct UnattendedPolicyGuard {
    policy: LoadedRunPolicy,
    gate: SpendBudgetGate,
    audit: PolicyAuditLog,
}

impl UnattendedPolicyGuard {
    pub fn new(policy: LoadedRunPolicy) -> Self {
        let gate = SpendBudgetGate::new(&policy);
        Self {
            policy,
            gate,
            audit: PolicyAuditLog::new(),
        }
    }

    /// Loads a policy from JSON text and binds a fresh guard to it.
    pub fn from_json(json: &str) -> Result<Self, PolicyDenial> {
        Ok(Self::new(load_run_policy_json(json)?))
    }

    /// Loads a policy from a file and binds a fresh guard to it.
    pub fn from_file(path: &std::path::Path) -> Result<Self, PolicyDenial> {
        Ok(Self::new(load_run_policy_file(path)?))
    }

    pub fn policy(&self) -> &LoadedRunPolicy {
        &self.policy
    }

    pub fn gate(&self) -> &SpendBudgetGate {
        &self.gate
    }

    pub fn audit_log(&self) -> &PolicyAuditLog {
        &self.audit
    }

    fn audited<T>(
        &self,
        kind: &str,
        detail: String,
        result: Result<T, PolicyDenial>,
    ) -> Result<T, PolicyDenial> {
        match &result {
            Ok(_) => self.audit.record(kind, &format!("allow {detail}")),
            Err(e) => self.audit.record(kind, &format!("deny {detail}: {e}")),
        }
        result
    }

    /// Authorizes one tool call for a role (and optionally a stage)
    /// against the sealed policy.
    pub fn authorize_tool_call(
        &self,
        role: &str,
        stage: Option<&str>,
        tool: &str,
    ) -> Result<(), PolicyDenial> {
        let detail = format!("role={role} stage={} tool={tool}", stage.unwrap_or("-"));
        let result = authorize_tool_call(&self.policy, role, stage, tool);
        self.audited("tool", detail, result)
    }

    /// Authorizes a write path against the sealed allowed prefixes.
    pub fn authorize_write_path(&self, path: &str) -> Result<String, PolicyDenial> {
        let detail = format!("path={path}");
        let result = authorize_write_path(&self.policy, path);
        self.audited("write", detail, result)
    }

    /// Authorizes a role dispatch: every requested tool must be in the
    /// role/stage intersection, and skill-claimed or requested
    /// capabilities can never widen the sealed policy.
    pub fn authorize_role_dispatch(
        &self,
        role: &str,
        stage: Option<&str>,
        requested_tools: &[&str],
        skill_claim: Option<&SkillCapabilityClaim>,
    ) -> Result<(), PolicyDenial> {
        let run = |guard: &Self| -> Result<(), PolicyDenial> {
            for tool in requested_tools {
                authorize_tool_call(&guard.policy, role, stage, tool)?;
            }
            if let Some(claim) = skill_claim {
                validate_skill_capabilities(&guard.policy, claim)?;
                for tool in &claim.tools {
                    authorize_tool_call(&guard.policy, role, stage, tool)?;
                }
            }
            Ok(())
        };
        let detail = format!(
            "role={role} stage={} tools={}",
            stage.unwrap_or("-"),
            requested_tools.join(",")
        );
        let result = run(self);
        self.audited("dispatch", detail, result)
    }

    /// Rejects a skill capability claim that widens the sealed policy.
    pub fn validate_skill_capabilities(
        &self,
        claim: &SkillCapabilityClaim,
    ) -> Result<(), PolicyDenial> {
        let detail = format!("skill={} tools={}", claim.skill_id, claim.tools.join(","));
        let result = validate_skill_capabilities(&self.policy, claim);
        self.audited("skill", detail, result)
    }

    /// Atomically reserves worst-case spend before a paid dispatch.
    pub fn try_reserve(
        &self,
        run_id: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
    ) -> Result<Reservation, PolicyDenial> {
        let detail =
            format!("run={run_id} key={request_key} attempt={attempt_id} amount={estimated_minor}");
        let result = self
            .gate
            .try_reserve(run_id, request_key, attempt_id, estimated_minor);
        self.audited("reserve", detail, result)
    }

    /// [`Self::try_reserve`] with an explicit clock reading and TTL
    /// deadline recorded on the reservation.
    pub fn try_reserve_at(
        &self,
        run_id: &str,
        request_key: &str,
        attempt_id: &str,
        estimated_minor: u64,
        now_secs: u64,
    ) -> Result<Reservation, PolicyDenial> {
        let detail =
            format!("run={run_id} key={request_key} attempt={attempt_id} amount={estimated_minor}");
        let result =
            self.gate
                .try_reserve_at(run_id, request_key, attempt_id, estimated_minor, now_secs);
        self.audited("reserve", detail, result)
    }

    /// Expires stale undispatched reservations as of `now_secs`;
    /// dispatched reservations are retained until reconciled.
    pub fn expire_stale(&self, now_secs: u64) -> usize {
        let expired = self.gate.expire_stale(now_secs);
        if expired > 0 {
            self.audit
                .record("expire", &format!("expired={expired} at={now_secs}"));
        }
        expired
    }

    /// Marks a live reservation dispatched (unknown-outcome until
    /// reconciled); TTL expiry and pre-acceptance release retain it.
    pub fn mark_dispatched(&self, attempt_id: &str) -> bool {
        self.gate.mark_dispatched(attempt_id)
    }

    /// Settles a reservation to its verified actual cost; latches the
    /// run when the actual exceeds the reservation.
    pub fn settle(&self, attempt_id: &str, actual_minor: u64) -> Result<Settlement, PolicyDenial> {
        let detail = format!("attempt={attempt_id} actual={actual_minor}");
        let result = self.gate.settle(attempt_id, actual_minor);
        match &result {
            Ok(s) if s.overage_latched => {
                self.audit.record(
                    "budget_overage_recorded",
                    &format!("{detail} reserved={}", s.reserved_minor),
                );
            }
            _ => {}
        }
        self.audited("settle", detail, result)
    }

    /// Releases a reservation after a verified pre-acceptance failure.
    pub fn release_pre_acceptance(&self, attempt_id: &str) -> Result<bool, PolicyDenial> {
        let detail = format!("attempt={attempt_id}");
        let result = self.gate.release_pre_acceptance(attempt_id);
        self.audited("release", detail, result)
    }

    /// Whether the run's overage latch is set.
    pub fn overage_latched(&self, run_id: &str) -> bool {
        self.gate.overage_latched(run_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fake credentials are assembled at runtime from inert fragments
    // so no secret-looking literal appears in the source, while the
    // scrubbers still see the exact runtime strings under test.

    #[test]
    fn token_scrubbing_handles_earlier_token_of_later_prefix_first() {
        // The earlier token appears BEFORE the later token in the
        // text, even though the later prefix comes first in the
        // prefix table: both must be scrubbed.
        let early_gh = format!("{}{}", ["gh", "p_"].concat(), "placeholder_0001");
        let late_sk = format!("{}{}", ["sk", "-"].concat(), "placeholder_0002");
        let input = format!("{early_gh} and {late_sk}");
        for out in [scrub_token_prefixes(&input), scrub_credentials(&input)] {
            assert!(
                !out.contains("placeholder_0001"),
                "leaked early token: {out}"
            );
            assert!(
                !out.contains("placeholder_0002"),
                "leaked late token: {out}"
            );
            assert_eq!(out.matches(REDACTED).count(), 2, "both scrubbed: {out}");
        }

        // A header token before a prefixed token: both scrubbed too.
        let bearer = format!("{} {}", ["Bea", "rer"].concat(), "placeholder_0003");
        let input = format!("{bearer} then {late_sk}");
        let out = scrub_credentials(&input);
        assert!(
            !out.contains("placeholder_0003"),
            "leaked header token: {out}"
        );
        assert!(
            !out.contains("placeholder_0002"),
            "leaked late token: {out}"
        );
    }

    #[test]
    fn key_value_scrubbing_handles_earlier_field_before_later_field() {
        // The earlier field appears BEFORE the later field in the
        // text, even though the later field comes first in the
        // key table.
        let pw = format!("{}={}", ["pass", "word"].concat(), "alpha_0001");
        let ak = format!("{}={}", ["api", "_key"].concat(), "beta_0002");
        let input = format!("{pw} and {ak}");
        for out in [scrub_key_values(&input), scrub_credentials(&input)] {
            assert!(!out.contains("alpha_0001"), "leaked early field: {out}");
            assert!(!out.contains("beta_0002"), "leaked late field: {out}");
            assert_eq!(out.matches(REDACTED).count(), 2, "both scrubbed: {out}");
        }
    }

    #[test]
    fn stale_pre_dispatch_reservation_expires_after_reservation_ttl() {
        let policy = load_run_policy_file(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/specs/examples/run-policy.live-capped.json"),
        )
        .unwrap();
        let gate = SpendBudgetGate::new(&policy);
        // TTL is stored on the gate from the loaded policy (900s).
        assert_eq!(gate.reservation_ttl_seconds(), 900);
        assert_eq!(gate.reservation_ttl_secs(), 900);

        let reservation = gate
            .try_reserve_at("run-1", "key-1", "attempt-1", 100, 1_000)
            .unwrap();
        assert_eq!(reservation.expires_at_secs, 1_900);
        assert_eq!(gate.committed_minor("run-1"), 100);

        // Not stale before the deadline; stale (pre-dispatch) at it.
        assert_eq!(gate.expire_stale(1_899), 0);
        assert_eq!(gate.committed_minor("run-1"), 100);
        assert_eq!(gate.expire_stale(1_900), 1);
        assert_eq!(gate.committed_minor("run-1"), 0);
        assert!(gate.is_terminal_attempt("attempt-1"));
        // An expired id can neither settle nor be replayed.
        assert!(gate.settle("attempt-1", 100).is_err());
        assert!(matches!(
            gate.try_reserve_at("run-1", "key-1", "attempt-1", 100, 2_000),
            Err(PolicyDenial::ReservationConflict { .. })
        ));

        // A dispatched reservation retains spend past its deadline
        // until reconciled: no TTL expiry, no pre-acceptance release.
        gate.try_reserve_at("run-1", "key-2", "attempt-2", 50, 1_000)
            .unwrap();
        assert!(gate.mark_dispatched("attempt-2"));
        assert_eq!(gate.expire_stale(9_999), 0);
        assert_eq!(gate.committed_minor("run-1"), 50);
        assert!(gate.release_pre_acceptance("attempt-2").is_err());
        assert_eq!(gate.settle("attempt-2", 50).unwrap().actual_minor, 50);

        // Reserving also expires stale undispatched holds opportunistically.
        gate.try_reserve_at("run-1", "key-3", "attempt-3", 10, 1_000)
            .unwrap();
        gate.try_reserve_at("run-1", "key-4", "attempt-4", 10, 2_000)
            .unwrap();
        assert!(gate.is_terminal_attempt("attempt-3"));
        assert_eq!(gate.committed_minor("run-1"), 50 + 10);
    }
}
