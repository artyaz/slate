//! Typed identities with private fields and validating constructors.

use crate::DomainError;
use std::fmt;

fn non_empty_id(value: String, field: &'static str) -> Result<String, DomainError> {
    if value.trim().is_empty() {
        return Err(DomainError::EmptyIdentifier { field });
    }
    // Reject control characters (including NUL, tab, CR, LF and other Cc)
    // and Unicode line/paragraph separators, so no ID can inject into
    // TSV/log/SQL-adjacent framing or forge another record.
    if value
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(DomainError::InvalidIdentifier { field });
    }
    Ok(value)
}

macro_rules! string_id {
    ($name:ident, $field:literal, $doc:literal) => {
        #[doc = $doc]
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);
        impl $name {
            pub fn new(value: String) -> Result<Self, DomainError> {
                Ok(Self(non_empty_id(value, $field)?))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
            pub fn into_string(self) -> String {
                self.0
            }
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

string_id!(ProjectId, "project_id", "Stable project identity.");
string_id!(
    ShortId,
    "short_id",
    "Stable short identity inside a project."
);
string_id!(RunId, "run_id", "One attempt at one short revision.");
string_id!(AttemptId, "attempt_id", "One recorded dispatch attempt.");
string_id!(
    ReservationId,
    "reservation_id",
    "One spend reservation (unique per attempt)."
);
string_id!(StageId, "stage_id", "A named pipeline stage.");
string_id!(
    SubjectKey,
    "subject_key",
    "Work subject: run + stage + subject + input revision."
);
string_id!(
    RequestKey,
    "request_key",
    "Deterministic idempotency key derived before dispatch."
);
string_id!(WorkerId, "worker_id", "Worker holding a dispatch lease.");
string_id!(
    SpeakerId,
    "speaker_id",
    "Resolved speaker identity from Chunk 0 or the directory."
);
string_id!(
    BeatId,
    "beat_id",
    "Unique story beat identity across a short."
);

/// SHA-256 of content, lowercase hex. The only identity a blob has.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentHash(String);
impl ContentHash {
    pub fn new(value: String) -> Result<Self, DomainError> {
        let valid = value.len() == 64
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if !valid {
            return Err(DomainError::InvalidContentHash { hash: value });
        }
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn into_string(self) -> String {
        self.0
    }
}
impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
