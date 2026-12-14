//! Noninteractive production commands: `start`, `inspect`, `cancel`,
//! and `resume` over a deterministic offline fixture pipeline.
//!
//! Every command runs unattended: nothing here reads stdin, and invalid
//! input, policy denial, cancellation, and recoverable stage failure
//! each end with a structured JSON report and a dedicated exit code:
//! `0` success, `2` usage/validation, `3` policy/budget denial,
//! `4` cancelled or unrecoverable, `5` run not found, `10` recoverable
//! failure (resume with `resume`). Stage checkpoints and artifacts are
//! persisted in the real SQLite run store and content-addressed
//! artifact store after every stage, and `resume` re-verifies every
//! committed artifact before reusing it.

use crate::json::{parse as parse_json, serialize as serialize_json, Json, MAX_JSON_BYTES};
use slate_domain::*;
use slate_ports::*;
use slate_storage::{
    sha256_hex, LocalArtifactStore, LocalRunStore, ProjectDirectoryStore, RunManifestStore,
};
use slate_workflow::{scrub_credentials, UnattendedPolicyGuard};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

/// Exit code: usage or validation error.
pub const EXIT_USAGE: u8 = 2;
/// Exit code: policy or budget denial.
pub const EXIT_POLICY: u8 = 3;
/// Exit code: cancelled or otherwise unrecoverable run.
pub const EXIT_CANCELLED: u8 = 4;
/// Exit code: run not found.
pub const EXIT_NOT_FOUND: u8 = 5;
/// Exit code: recoverable stage failure; resume the run.
pub const EXIT_RECOVERABLE: u8 = 10;

/// Hard bound on raw JSON/text input files (brief, snapshot, policy).
const MAX_INPUT_BYTES: usize = MAX_JSON_BYTES;
/// Pinned skill recorded on every run manifest.
const SKILL_ID: &str = "slate.creative-director";
const SKILL_VERSION: &str = "1.0.0";

const USAGE: &str = "\
Usage: slate-app <command> [flags]

Commands:
  start     Run the unattended fixture pipeline noninteractively
  inspect   Print a recovery report for one run
  cancel    Persist cancellation for one run (artifacts are kept)
  resume    Verify committed stages and execute only the rest
  smoke     Run the offline rehearsal smoke workflow (zero paid calls)
  --help    Show this help

start flags:
  --brief <path>             validated JSON or text brief (required)
  --project-snapshot <path>  validated project snapshot JSON (required)
  --policy <path>            unattended run policy JSON (required)
  --output <dir>             manifest and fixture output directory (required)
  --storage-dir <dir>        durable store dir (default: SLATE_STORAGE_DIR or .slate-storage)
  --run-id <id>              run identity (default: derived from inputs)
  --project-id <id>          project identity (default: snapshot or brief)
  --short-id <id>            short identity (default: snapshot or brief)
  --fail-at-stage <stage>    rehearsal: fail recoverably at plan|assets|render|audio|package

inspect flags:  --run-id <id> [--storage-dir <dir>]
cancel flags:   --run-id <id> [--reason <text>] [--storage-dir <dir>]
resume flags:   --run-id <id> [--policy <path>] [--output <dir>] [--storage-dir <dir>]

Exit codes: 0 ok, 2 validation, 3 policy, 4 cancelled/unrecoverable,
5 not found, 10 recoverable failure (resume). No command reads stdin.
";

/// One stage of the deterministic fixture pipeline.
#[derive(Clone, Copy)]
struct StageSpec {
    name: &'static str,
    role: &'static str,
    tool: &'static str,
}

const STAGE_SPECS: [StageSpec; 5] = [
    StageSpec {
        name: "plan",
        role: "director",
        tool: "project.read",
    },
    StageSpec {
        name: "assets",
        role: "writer",
        tool: "project.read",
    },
    StageSpec {
        name: "render",
        role: "render",
        tool: "media.blender",
    },
    StageSpec {
        name: "audio",
        role: "sound",
        tool: "audio.recorded",
    },
    StageSpec {
        name: "package",
        role: "render",
        tool: "media.ffmpeg",
    },
];

/// A terminal command failure with its dedicated exit code. Messages
/// are scrubbed before printing and never carry secret values.
#[derive(Clone, Debug)]
struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_USAGE,
            message: message.into(),
        }
    }
    fn policy(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_POLICY,
            message: message.into(),
        }
    }
    fn cancelled(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_CANCELLED,
            message: message.into(),
        }
    }
    fn not_found(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_NOT_FOUND,
            message: message.into(),
        }
    }
    fn storage(message: impl Into<String>) -> Self {
        Self {
            code: EXIT_CANCELLED,
            message: message.into(),
        }
    }
}

/// Scrubs credential-looking text and replaces the exact configured
/// provider key value, if one is set, so reports never leak it.
fn scrub(text: &str) -> String {
    let mut out = scrub_credentials(text);
    if let Ok(key) = std::env::var("SLATE_PROVIDER_API_KEY") {
        if !key.trim().is_empty() && out.contains(&key) {
            out = out.replace(&key, "[REDACTED]");
        }
    }
    out
}

fn emit_json(value: &Json) {
    println!("{}", serialize_json(value));
}

fn emit_failure(failure: &Failure) -> ExitCode {
    let message = scrub(&failure.message);
    emit_json(&Json::from_pairs(vec![
        ("status", Json::Str("Error".to_string())),
        ("error", Json::Str(message.clone())),
        ("exit_code", Json::num(u64::from(failure.code))),
    ]));
    eprintln!("error: {message}");
    ExitCode::from(failure.code)
}

/// Parses `--flag value` and `--flag=value` pairs. Unknown, duplicated,
/// or valueless flags are usage errors. Reads no stdin.
fn parse_flags(args: &[String], allowed: &[&str]) -> Result<BTreeMap<String, String>, Failure> {
    let mut out: BTreeMap<String, String> = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let Some(rest) = arg.strip_prefix("--") else {
            return Err(Failure::usage(format!(
                "unexpected argument '{arg}' (flags only; see --help)"
            )));
        };
        let (name, inline) = match rest.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (rest, None),
        };
        if !allowed.contains(&name) {
            return Err(Failure::usage(format!("unknown flag --{name}")));
        }
        let value = match inline {
            Some(value) => value,
            None => {
                i += 1;
                let next = args
                    .get(i)
                    .ok_or_else(|| Failure::usage(format!("flag --{name} needs a value")))?;
                if next.starts_with("--") {
                    return Err(Failure::usage(format!("flag --{name} needs a value")));
                }
                next.clone()
            }
        };
        if value.is_empty() {
            return Err(Failure::usage(format!(
                "flag --{name} needs a non-empty value"
            )));
        }
        if out.insert(name.to_string(), value).is_some() {
            return Err(Failure::usage(format!("flag --{name} given twice")));
        }
        i += 1;
    }
    Ok(out)
}

fn required<'a>(flags: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, Failure> {
    flags
        .get(name)
        .map(|v| v.as_str())
        .ok_or_else(|| Failure::usage(format!("missing required flag --{name}")))
}

/// Reads a file with a hard size bound; reads at most limit + 1 bytes.
fn read_bounded(path: &Path, what: &str) -> Result<Vec<u8>, Failure> {
    let file = std::fs::File::open(path)
        .map_err(|_| Failure::usage(format!("cannot read {what} file: {}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::usage(format!("cannot read {what} file: {}", path.display())))?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(Failure::usage(format!(
            "{what} file exceeds the {MAX_INPUT_BYTES}-byte limit"
        )));
    }
    Ok(bytes)
}

fn utf8_text(bytes: &[u8], what: &str) -> Result<String, Failure> {
    String::from_utf8(bytes.to_vec())
        .map_err(|_| Failure::usage(format!("{what} file is not valid UTF-8")))
}

/// Validates a plain identifier: domain rules plus path safety (no
/// separators, no parent references, no surrounding whitespace).
fn validate_id(value: &str, field: &str) -> Result<String, Failure> {
    let usage = |why: &str| Failure::usage(format!("invalid {field}: {why}"));
    if value.is_empty() {
        return Err(usage("must not be empty"));
    }
    if value != value.trim() {
        return Err(usage("must not have leading or trailing whitespace"));
    }
    if value == "."
        || value == ".."
        || value.contains("..")
        || value.contains('/')
        || value.contains('\\')
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(usage("contains a path separator or parent reference"));
    }
    // Domain constructors reject empty/control-bearing identifiers.
    match field {
        "run id" => {
            RunId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
        "project id" => {
            ProjectId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
        _ => {
            ShortId::new(value.to_string()).map_err(|e| usage(&e.to_string()))?;
        }
    }
    Ok(value.to_string())
}

fn validate_run_id(value: &str) -> Result<RunId, Failure> {
    let text = validate_id(value, "run id")?;
    RunId::new(text).map_err(|e| Failure::usage(format!("invalid run id: {e}")))
}

/// Validates and creates the output directory. Parent (`..`)
/// components are rejected before anything is created; the returned
/// canonical path anchors every later write inside it.
fn validate_output_dir(raw: &str) -> Result<PathBuf, Failure> {
    if raw.is_empty() || raw.chars().any(|c| c.is_control()) || raw.contains('\\') {
        return Err(Failure::usage(format!(
            "invalid output directory: {}",
            scrub(raw)
        )));
    }
    let path = Path::new(raw);
    if path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(Failure::usage(
            "output directory must not contain a '..' path component",
        ));
    }
    std::fs::create_dir_all(path)
        .map_err(|e| Failure::usage(format!("cannot create output directory: {e}")))?;
    if !path.is_dir() {
        return Err(Failure::usage("output path is not a directory"));
    }
    path.canonicalize()
        .map_err(|e| Failure::usage(format!("cannot resolve output directory: {e}")))
}

fn resolve_storage_dir(flags: &BTreeMap<String, String>) -> PathBuf {
    if let Some(dir) = flags.get("storage-dir") {
        return PathBuf::from(dir);
    }
    if let Ok(dir) = std::env::var("SLATE_STORAGE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(".slate-storage")
}

/// Finds the first string value among `keys` at the top level.
fn first_string<'a>(value: &'a Json, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| value.get(key).and_then(Json::as_str))
}

/// Returns the first present string among `keys`, validating every
/// listed key: a present non-string, non-null value is a usage error
/// rather than being silently treated as omitted. Absent keys and
/// explicit `null` values count as omitted.
fn identity_field<'a>(
    value: &'a Json,
    keys: &[&str],
    field: &str,
) -> Result<Option<&'a str>, Failure> {
    let mut found: Option<&'a str> = None;
    for key in keys {
        if let Some(item) = value.get(key) {
            match item {
                Json::Str(text) => {
                    if found.is_none() {
                        found = Some(text.as_str());
                    }
                }
                Json::Null => {}
                _ => {
                    return Err(Failure::usage(format!("{field} must be a string")));
                }
            }
        }
    }
    Ok(found)
}

/// Reads an identity from a nested object (`project.id`, `short.id`).
/// A present non-object, non-null parent or a non-string identity
/// value inside it is a usage error.
fn nested_identity(
    value: &Json,
    parent: &str,
    keys: &[&str],
    field: &str,
) -> Result<Option<String>, Failure> {
    match value.get(parent) {
        None | Some(Json::Null) => Ok(None),
        Some(obj @ Json::Object(_)) => Ok(identity_field(obj, keys, field)?.map(str::to_string)),
        Some(_) => Err(Failure::usage(format!("{field} must be a string"))),
    }
}

/// A validated brief: content hash plus any identity it pins.
struct Brief {
    hash: String,
    project_id: Option<String>,
    short_id: Option<String>,
}

/// Loads and validates a brief file. JSON objects must be non-empty
/// and carry a narrative field (`premise`, `story`, `description`,
/// `title`, `brief`, or `text`); plain non-empty text is also accepted.
/// Missing, empty, malformed, duplicate-key, over-deep, or oversized
/// briefs are usage errors.
fn load_brief(path: &Path) -> Result<Brief, Failure> {
    let bytes = read_bounded(path, "brief")?;
    let text = utf8_text(&bytes, "brief")?;
    if text.trim().is_empty() {
        return Err(Failure::usage("brief file is empty"));
    }
    let hash = sha256_hex(&bytes);
    if !text.trim_start().starts_with('{') {
        return Ok(Brief {
            hash,
            project_id: None,
            short_id: None,
        });
    }
    let value =
        parse_json(&text).map_err(|e| Failure::usage(format!("malformed brief JSON: {e}")))?;
    if !matches!(value, Json::Object(_)) {
        return Err(Failure::usage("brief JSON must be an object"));
    }
    let narrative = first_string(
        &value,
        &["premise", "story", "description", "title", "brief", "text"],
    );
    match narrative {
        Some(text) if !text.trim().is_empty() => {}
        _ => {
            return Err(Failure::usage(
                "brief JSON needs a non-empty premise, story, description, title, brief, or text field",
            ));
        }
    }
    let project_id = match identity_field(&value, &["project_id", "projectId"], "project id")? {
        Some(id) => Some(validate_id(id, "project id")?),
        None => None,
    };
    let short_id = match identity_field(&value, &["short_id", "shortId"], "short id")? {
        Some(id) => Some(validate_id(id, "short id")?),
        None => None,
    };
    Ok(Brief {
        hash,
        project_id,
        short_id,
    })
}

/// A validated project snapshot: content hash plus pinned identities.
#[derive(Clone)]
struct Snapshot {
    hash: String,
    project_id: Option<String>,
    short_id: Option<String>,
    revision: Option<u64>,
}

/// Strips a trailing `@<revision>` ref suffix, when present.
fn strip_ref_suffix(value: &str) -> &str {
    match value.rsplit_once('@') {
        Some((base, suffix))
            if base.contains(':')
                && !suffix.is_empty()
                && suffix.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        }
        _ => value,
    }
}

fn snapshot_project_id(value: &Json) -> Result<Option<String>, Failure> {
    // Validate every alias before picking one, so a non-string value
    // on any identity key is an error even when another key is usable.
    let direct = identity_field(value, &["project_id", "projectId", "id"], "project id")?;
    let nested = nested_identity(value, "project", &["id"], "project id")?;
    let reference = identity_field(value, &["projectRef", "ref"], "project id")?;
    Ok(direct
        .map(str::to_string)
        .or(nested)
        .or_else(|| reference.map(|r| strip_ref_suffix(r).to_string())))
}

fn pinned_short_id(value: &Json) -> Result<Option<String>, Failure> {
    match value.get("pinnedShorts") {
        None | Some(Json::Null) => Ok(None),
        Some(Json::Array(items)) => {
            let mut found: Option<String> = None;
            for item in items {
                match item {
                    Json::Object(_) => {
                        let id = identity_field(item, &["id"], "short id")?;
                        let reference = identity_field(item, &["ref"], "short id")?;
                        if found.is_none() {
                            found = id
                                .map(str::to_string)
                                .or_else(|| reference.map(|r| strip_ref_suffix(r).to_string()));
                        }
                    }
                    Json::Null => {}
                    _ => {
                        return Err(Failure::usage("short id must be a string"));
                    }
                }
            }
            Ok(found)
        }
        Some(_) => Err(Failure::usage("short id must be a string")),
    }
}

fn snapshot_short_id(value: &Json) -> Result<Option<String>, Failure> {
    let direct = identity_field(value, &["short_id", "shortId"], "short id")?;
    let nested = nested_identity(value, "short", &["id"], "short id")?;
    let pinned = pinned_short_id(value)?;
    Ok(direct.map(str::to_string).or(nested).or(pinned))
}

/// Loads and validates a project snapshot JSON file. Missing,
/// malformed, duplicate-key, over-deep, or oversized snapshots are
/// usage errors, as are non-string identity fields.
fn load_snapshot(path: &Path) -> Result<Snapshot, Failure> {
    let bytes = read_bounded(path, "project snapshot")?;
    let text = utf8_text(&bytes, "project snapshot")?;
    if text.trim().is_empty() {
        return Err(Failure::usage("project snapshot file is empty"));
    }
    let value = parse_json(&text)
        .map_err(|e| Failure::usage(format!("malformed project snapshot JSON: {e}")))?;
    if !matches!(value, Json::Object(_)) {
        return Err(Failure::usage("project snapshot JSON must be an object"));
    }
    let project_id = match snapshot_project_id(&value)? {
        Some(id) => Some(validate_id(&id, "project id")?),
        None => None,
    };
    let short_id = match snapshot_short_id(&value)? {
        Some(id) => Some(validate_id(&id, "short id")?),
        None => None,
    };
    let revision = value
        .get("revision")
        .or_else(|| value.get("pinned_directory_revision"))
        .and_then(Json::as_u64)
        .or_else(|| {
            first_string(&value, &["ref"]).and_then(|reference| {
                reference
                    .rsplit_once('@')
                    .and_then(|(_, suffix)| suffix.parse::<u64>().ok())
            })
        });
    Ok(Snapshot {
        hash: sha256_hex(&bytes),
        project_id,
        short_id,
        revision,
    })
}

/// Loads an unattended policy through the sealed guard. The raw file
/// is size-bounded first; denial (including `interactive: true`) is a
/// policy exit, while an unreadable file is a usage error.
fn load_policy(path: &Path) -> Result<(UnattendedPolicyGuard, String), Failure> {
    let bytes = read_bounded(path, "policy")?;
    let text = utf8_text(&bytes, "policy")?;
    let guard = UnattendedPolicyGuard::from_json(&text)
        .map_err(|e| Failure::policy(scrub(&e.to_string())))?;
    Ok((guard, text))
}

fn load_policy_text(text: &str) -> Result<UnattendedPolicyGuard, Failure> {
    UnattendedPolicyGuard::from_json(text).map_err(|e| Failure::policy(scrub(&e.to_string())))
}

/// The durable stores backing one storage directory.
struct Stores {
    runs: LocalRunStore,
    artifacts: LocalArtifactStore,
    manifests: RunManifestStore,
    storage_dir: PathBuf,
}

impl Stores {
    fn open(storage_dir: PathBuf) -> Result<Self, Failure> {
        std::fs::create_dir_all(&storage_dir)
            .map_err(|e| Failure::storage(format!("cannot create storage directory: {e}")))?;
        let runs = LocalRunStore::open(storage_dir.join("slate.db"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        let artifacts = LocalArtifactStore::new(storage_dir.join("artifacts"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        let manifests = RunManifestStore::open(storage_dir.join("run-manifests.sqlite"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        Ok(Self {
            runs,
            artifacts,
            manifests,
            storage_dir,
        })
    }

    fn manifest_db_path(&self) -> PathBuf {
        self.storage_dir.join("run-manifests.sqlite")
    }

    fn runs_dir(&self) -> PathBuf {
        self.storage_dir.join("runs")
    }
}

fn pinned_skill() -> Result<PinnedSkillRef, Failure> {
    Ok(PinnedSkillRef {
        skill_id: SKILL_ID.to_string(),
        version: SKILL_VERSION.to_string(),
        content_hash: ContentHash::new(sha256_hex(b"creative-director-1.0.0"))
            .map_err(|e| Failure::storage(e.to_string()))?,
    })
}

/// Pins (idempotently) the immutable manifest row set for one run.
fn pin_manifest(
    stores: &Stores,
    project_id: &ProjectId,
    short_id: &ShortId,
    run_id: &RunId,
) -> Result<(), Failure> {
    let directory =
        ProjectDirectoryStore::open(stores.storage_dir.join("project-directory.sqlite"))
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    let skill = pinned_skill()?;
    stores
        .manifests
        .pin_run_manifest(
            &directory,
            project_id,
            short_id,
            run_id,
            &[],
            &[],
            std::slice::from_ref(&skill),
        )
        .map_err(|e| match e {
            slate_storage::ManifestError::Conflict { .. } => {
                Failure::usage("run manifest already pinned with different inputs")
            }
            other => Failure::storage(scrub(&other.to_string())),
        })?;
    Ok(())
}

/// Durable per-run production state, stored beside the run record so
/// `resume` can reconstruct pinned inputs without re-asking the user.
#[derive(Clone, Debug)]
struct RunState {
    run_id: String,
    project_id: String,
    short_id: String,
    policy_id: String,
    policy_mode: String,
    brief_hash: String,
    snapshot_hash: String,
    policy_hash: String,
    output_dir: String,
    failed_stage: Option<String>,
    cancel_reason: Option<String>,
    manifest_path: Option<String>,
}

impl RunState {
    fn to_json(&self) -> Json {
        Json::from_pairs(vec![
            ("run_id", Json::Str(self.run_id.clone())),
            ("project_id", Json::Str(self.project_id.clone())),
            ("short_id", Json::Str(self.short_id.clone())),
            ("policy_id", Json::Str(self.policy_id.clone())),
            ("policy_mode", Json::Str(self.policy_mode.clone())),
            ("brief_hash", Json::Str(self.brief_hash.clone())),
            ("snapshot_hash", Json::Str(self.snapshot_hash.clone())),
            ("policy_hash", Json::Str(self.policy_hash.clone())),
            ("output_dir", Json::Str(self.output_dir.clone())),
            ("failed_stage", opt_str(&self.failed_stage)),
            ("cancel_reason", opt_str(&self.cancel_reason)),
            ("manifest_path", opt_str(&self.manifest_path)),
        ])
    }

    fn from_json(value: &Json) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Json::as_str).map(str::to_string);
        Some(Self {
            run_id: text("run_id")?,
            project_id: text("project_id")?,
            short_id: text("short_id")?,
            policy_id: text("policy_id").unwrap_or_default(),
            policy_mode: text("policy_mode").unwrap_or_default(),
            brief_hash: text("brief_hash").unwrap_or_default(),
            snapshot_hash: text("snapshot_hash").unwrap_or_default(),
            policy_hash: text("policy_hash").unwrap_or_default(),
            output_dir: text("output_dir").unwrap_or_default(),
            failed_stage: text("failed_stage"),
            cancel_reason: text("cancel_reason"),
            manifest_path: text("manifest_path"),
        })
    }
}

fn opt_str(value: &Option<String>) -> Json {
    match value {
        Some(text) => Json::Str(text.clone()),
        None => Json::Null,
    }
}

fn state_path(runs_dir: &Path, run_id: &str) -> PathBuf {
    runs_dir.join(format!("{run_id}.production.json"))
}

fn policy_copy_path(runs_dir: &Path, run_id: &str) -> PathBuf {
    runs_dir.join(format!("{run_id}.policy.json"))
}

/// Writes `bytes` to `dest` via a temp sibling and rename, so readers
/// never observe a partial file. `file_name` must be a plain name.
fn write_atomic(dest: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| Failure::storage("invalid output file name"))?;
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(Failure::storage("unsafe output file name"));
    }
    let dir = dest
        .parent()
        .ok_or_else(|| Failure::storage("output file has no parent directory"))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| Failure::storage(format!("cannot create directory: {e}")))?;
    let tmp = dir.join(format!(".{name}.tmp-{}", std::process::id()));
    std::fs::write(&tmp, bytes)
        .map_err(|e| Failure::storage(format!("cannot write output file: {e}")))?;
    std::fs::rename(&tmp, dest)
        .map_err(|e| Failure::storage(format!("cannot publish output file: {e}")))?;
    Ok(())
}

fn save_state(stores: &Stores, state: &RunState) -> Result<(), Failure> {
    std::fs::create_dir_all(stores.runs_dir())
        .map_err(|e| Failure::storage(format!("cannot create runs directory: {e}")))?;
    let text = serialize_json(&state.to_json());
    write_atomic(
        &state_path(&stores.runs_dir(), &state.run_id),
        format!("{text}\n").as_bytes(),
    )
}

/// Reads a state file with a hard size bound (metadata check plus a
/// `take(MAX_JSON_BYTES + 1)` read), so an oversized
/// `<run-id>.production.json` fails cleanly instead of exhausting
/// memory. A missing file is `Ok(None)`; oversized, non-UTF-8, or
/// malformed content is an error.
fn load_state_strict(stores: &Stores, run_id: &str) -> Result<Option<RunState>, Failure> {
    let path = state_path(&stores.runs_dir(), run_id);
    let file = match std::fs::File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(Failure::usage(format!(
                "production state file cannot be read: {}",
                path.display()
            )));
        }
    };
    let metadata = file.metadata().map_err(|_| {
        Failure::usage(format!(
            "production state file cannot be read: {}",
            path.display()
        ))
    })?;
    if metadata.len() > MAX_JSON_BYTES as u64 {
        return Err(Failure::usage(format!(
            "production state file exceeds the {MAX_JSON_BYTES}-byte limit"
        )));
    }
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| {
            Failure::usage(format!(
                "production state file cannot be read: {}",
                path.display()
            ))
        })?;
    if bytes.len() > MAX_JSON_BYTES {
        return Err(Failure::usage(format!(
            "production state file exceeds the {MAX_JSON_BYTES}-byte limit"
        )));
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::usage("production state file is malformed (not valid UTF-8)"))?;
    let value = parse_json(&text)
        .map_err(|e| Failure::usage(format!("production state file is malformed: {e}")))?;
    match RunState::from_json(&value) {
        Some(state) => Ok(Some(state)),
        None => Err(Failure::usage(
            "production state file is malformed (missing identity fields)",
        )),
    }
}

fn load_state(stores: &Stores, run_id: &str) -> Option<RunState> {
    load_state_strict(stores, run_id).ok().flatten()
}

fn save_policy_copy(stores: &Stores, run_id: &str, raw: &str) -> Result<(), Failure> {
    std::fs::create_dir_all(stores.runs_dir())
        .map_err(|e| Failure::storage(format!("cannot create runs directory: {e}")))?;
    write_atomic(
        &policy_copy_path(&stores.runs_dir(), run_id),
        raw.as_bytes(),
    )
}

fn load_policy_copy(stores: &Stores, run_id: &str) -> Option<String> {
    let file = std::fs::File::open(policy_copy_path(&stores.runs_dir(), run_id)).ok()?;
    if file.metadata().ok()?.len() > MAX_JSON_BYTES as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_JSON_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_JSON_BYTES {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn stage_id(spec: &StageSpec) -> Result<StageId, Failure> {
    StageId::new(spec.name.to_string()).map_err(|e| Failure::storage(e.to_string()))
}

fn stage_subject(spec: &StageSpec) -> Result<SubjectKey, Failure> {
    SubjectKey::new(format!("fixture:{}", spec.name)).map_err(|e| Failure::storage(e.to_string()))
}

fn stage_key(run_id: &RunId, spec: &StageSpec) -> String {
    format!("{}:{}:fixture:1", run_id.as_str(), spec.name)
}

fn status_name(lifecycle: RunLifecycle) -> &'static str {
    match lifecycle {
        RunLifecycle::Succeeded => "Succeeded",
        RunLifecycle::Cancelled => "Cancelled",
        RunLifecycle::ResumableStop | RunLifecycle::OverageLatched => "RecoverableFailure",
        RunLifecycle::Active => "InProgress",
    }
}

async fn load_run_record(stores: &Stores, run_id: &RunId) -> Result<RunRecord, Failure> {
    stores.runs.load_run(run_id).await.map_err(|e| match e {
        RunStoreError::NotFound { .. } => Failure::not_found(format!("run not found: {run_id}")),
        other => Failure::storage(scrub(&other.to_string())),
    })
}

async fn transition(
    stores: &Stores,
    run_id: &RunId,
    lifecycle: RunLifecycle,
) -> Result<RunRecord, Failure> {
    let current = load_run_record(stores, run_id).await?;
    if !current.lifecycle().can_transition_to(lifecycle) {
        return Err(Failure::cancelled(format!(
            "run {run_id} in state {:?} cannot transition to {lifecycle:?}",
            current.lifecycle()
        )));
    }
    stores
        .runs
        .transition_run_lifecycle(run_id, current.revision(), lifecycle)
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))
}

/// One stage's durable status as observed by `inspect`.
struct StageObservation {
    name: &'static str,
    checkpoint_status: Option<StageStatus>,
    refs: Vec<ArtifactRef>,
    verified: bool,
}

async fn observe_stage(
    stores: &Stores,
    run_id: &RunId,
    spec: &StageSpec,
) -> Result<StageObservation, Failure> {
    let loaded = stores
        .runs
        .load_checkpoint(run_id, &stage_id(spec)?, &stage_subject(spec)?)
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    let (checkpoint_status, refs) = match &loaded {
        Some(cp) => (Some(cp.status), cp.output_refs.clone()),
        None => (None, Vec::new()),
    };
    let mut verified = checkpoint_status == Some(StageStatus::Succeeded) && !refs.is_empty();
    if verified {
        for artifact in &refs {
            if stores.artifacts.verify(artifact).await.is_err() {
                verified = false;
                break;
            }
        }
    }
    Ok(StageObservation {
        name: spec.name,
        checkpoint_status,
        refs,
        verified,
    })
}

fn stage_observation_json(obs: &StageObservation) -> Json {
    let artifacts: Vec<Json> = obs
        .refs
        .iter()
        .map(|artifact| {
            Json::from_pairs(vec![
                ("hash", Json::Str(artifact.hash.as_str().to_string())),
                ("size_bytes", Json::num(artifact.size_bytes)),
                ("media_type", Json::Str(artifact.media_type.clone())),
                ("verified", Json::Bool(obs.verified)),
            ])
        })
        .collect();
    let first_hash = obs.refs.first().map(|a| a.hash.as_str().to_string());
    Json::from_pairs(vec![
        ("stage", Json::Str(obs.name.to_string())),
        (
            "hash",
            match first_hash {
                Some(hash) => Json::Str(hash),
                None => Json::Null,
            },
        ),
        ("artifacts", Json::Array(artifacts)),
        ("verified", Json::Bool(obs.verified)),
        (
            "status",
            Json::Str(
                match obs.checkpoint_status {
                    Some(StageStatus::Succeeded) => "Succeeded",
                    Some(_) => "Failed",
                    None => "Pending",
                }
                .to_string(),
            ),
        ),
    ])
}

/// Builds the structured recovery report for one run from durable
/// state: run record, checkpoints, artifact verification, and the
/// persisted production state (failed stage, manifest path).
async fn build_report(
    stores: &Stores,
    record: &RunRecord,
    state: Option<&RunState>,
) -> Result<Json, Failure> {
    let mut completed: Vec<Json> = Vec::new();
    let mut completed_names: Vec<Json> = Vec::new();
    let mut pending: Vec<Json> = Vec::new();
    for spec in &STAGE_SPECS {
        let obs = observe_stage(stores, record.run_id(), spec).await?;
        let is_completed = obs.checkpoint_status == Some(StageStatus::Succeeded);
        if is_completed {
            completed_names.push(Json::Str(obs.name.to_string()));
        }
        if !is_completed || !obs.verified {
            pending.push(Json::Str(obs.name.to_string()));
        }
        completed.push(stage_observation_json(&obs));
    }
    let status = status_name(record.lifecycle());
    let can_resume = matches!(
        record.lifecycle(),
        RunLifecycle::Active | RunLifecycle::ResumableStop
    );
    let action = if can_resume { "resume" } else { "none" };
    let failed_stage = if record.lifecycle() == RunLifecycle::ResumableStop {
        state.and_then(|s| s.failed_stage.clone())
    } else {
        None
    };
    let manifest_path = state.and_then(|s| {
        s.manifest_path
            .clone()
            .filter(|path| path.is_empty() || std::path::Path::new(path).exists())
    });
    let manifest_pinned = stores.manifest_db_path().exists()
        && stores
            .manifests
            .load_run_manifest(record.project_id(), record.run_id())
            .is_ok();
    Ok(Json::from_pairs(vec![
        ("run_id", Json::Str(record.run_id().as_str().to_string())),
        (
            "project_id",
            Json::Str(record.project_id().as_str().to_string()),
        ),
        (
            "short_id",
            Json::Str(record.short_id().as_str().to_string()),
        ),
        ("status", Json::Str(status.to_string())),
        ("lifecycle", Json::Str(format!("{:?}", record.lifecycle()))),
        (
            "policy_id",
            Json::Str(
                state
                    .map(|s| s.policy_id.clone())
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| record.policy_ref().to_string()),
            ),
        ),
        (
            "brief_hash",
            opt_str(&state.and_then(|s| non_empty(&s.brief_hash))),
        ),
        (
            "snapshot_hash",
            opt_str(&state.and_then(|s| non_empty(&s.snapshot_hash))),
        ),
        ("completed_stages", Json::Array(completed)),
        ("completed_stage_names", Json::Array(completed_names)),
        ("pending_stages", Json::Array(pending)),
        ("failed_stage", opt_str(&failed_stage)),
        ("manifest_path", opt_str(&manifest_path)),
        ("manifest_pinned", Json::Bool(manifest_pinned)),
        ("recoverable", Json::Bool(status == "RecoverableFailure")),
        ("can_resume", Json::Bool(can_resume)),
        ("recommended_action", Json::Str(action.to_string())),
        ("next_action", Json::Str(action.to_string())),
        (
            "cancel_reason",
            opt_str(&state.and_then(|s| s.cancel_reason.clone())),
        ),
    ]))
}

fn non_empty(value: &str) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Context for one pipeline execution (start or resume).
struct ExecCtx {
    guard: UnattendedPolicyGuard,
    run_id: RunId,
    project_id: ProjectId,
    short_id: ShortId,
    brief_hash: String,
    snapshot_hash: String,
    state: RunState,
}

/// Outcome of a successful execution loop.
struct ExecSuccess {
    reused_stages: Vec<String>,
    executed_stages: Vec<String>,
    stage_refs: Vec<(String, ArtifactRef)>,
}

/// A recoverable stage failure: earlier stages are durably committed
/// and the run sits in `ResumableStop`.
struct ExecRecoverable {
    failed_stage: String,
    message: String,
}

enum ExecOutcome {
    Success(ExecSuccess),
    Recoverable(ExecRecoverable),
}

/// Deterministic fixture bytes for one stage, bound to the pinned
/// brief/snapshot hashes and every upstream artifact hash.
fn stage_content(ctx: &ExecCtx, spec: &StageSpec, index: usize, upstream: &[String]) -> Vec<u8> {
    let value = Json::from_pairs(vec![
        ("stage", Json::Str(spec.name.to_string())),
        ("index", Json::num(index as u64)),
        ("run_id", Json::Str(ctx.run_id.as_str().to_string())),
        ("project_id", Json::Str(ctx.project_id.as_str().to_string())),
        ("short_id", Json::Str(ctx.short_id.as_str().to_string())),
        ("brief_hash", Json::Str(ctx.brief_hash.clone())),
        ("snapshot_hash", Json::Str(ctx.snapshot_hash.clone())),
        (
            "upstream",
            Json::Array(upstream.iter().cloned().map(Json::Str).collect()),
        ),
        ("tool", Json::Str(spec.tool.to_string())),
    ]);
    serialize_json(&value).into_bytes()
}

/// Removes every blob file that fails verification for these refs.
/// Only validated 64-hex hash names directly inside `blobs/` are
/// touched, so a corrupt blob can be regenerated by a fresh `put`
/// (the store never overwrites an existing blob).
fn remove_damaged_blobs(storage_dir: &Path, refs: &[ArtifactRef]) {
    let blobs = storage_dir.join("artifacts").join("blobs");
    for artifact in refs {
        let hash = artifact.hash.as_str();
        if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            let path = blobs.join(hash);
            if path.parent() == Some(blobs.as_path()) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

async fn commit_stage(
    stores: &Stores,
    ctx: &ExecCtx,
    spec: &StageSpec,
    artifact: &ArtifactRef,
) -> Result<(), Failure> {
    let current = load_run_record(stores, &ctx.run_id).await?;
    let key = stage_key(&ctx.run_id, spec);
    let request_key = RequestKey::new(key).map_err(|e| Failure::storage(e.to_string()))?;
    stores
        .runs
        .commit_checkpoint(CheckpointCommit {
            run_id: ctx.run_id.clone(),
            expected_revision: current.revision(),
            checkpoint: Checkpoint {
                run_id: ctx.run_id.clone(),
                stage: stage_id(spec)?,
                subject: stage_subject(spec)?,
                input_revision: Revision::new(1),
                output_refs: vec![artifact.clone()],
                status: StageStatus::Succeeded,
                request_keys: vec![request_key],
            },
        })
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    Ok(())
}

async fn next_attempt_id(
    stores: &Stores,
    ctx: &ExecCtx,
    spec: &StageSpec,
) -> Result<String, Failure> {
    let key = RequestKey::new(stage_key(&ctx.run_id, spec))
        .map_err(|e| Failure::storage(e.to_string()))?;
    let prior = stores
        .runs
        .list_attempts(&ctx.run_id, &key)
        .await
        .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
    Ok(format!(
        "{}-{}-attempt-{}",
        ctx.run_id,
        spec.name,
        prior.len() + 1
    ))
}

/// Runs the fixture pipeline. Verified committed stages are reused;
/// missing or damaged stages are executed. Policy is checked through
/// the guard on every stage, spend is reserved/settled at zero minor
/// units through the guard budget gate, and each executed stage
/// persists a verified artifact plus a checkpoint before the next
/// stage starts. `already_succeeded` runs verify/regenerate only:
/// no lifecycle transitions and no checkpoint commits (terminal).
async fn execute_pipeline(
    stores: &Stores,
    ctx: &mut ExecCtx,
    fail_at_stage: Option<&str>,
    already_succeeded: bool,
) -> Result<ExecOutcome, Failure> {
    let mut reused: Vec<String> = Vec::new();
    let mut executed: Vec<String> = Vec::new();
    let mut stage_refs: Vec<(String, ArtifactRef)> = Vec::new();

    for (index, spec) in STAGE_SPECS.iter().enumerate() {
        ctx.guard
            .authorize_role_dispatch(spec.role, None, &[spec.tool], None)
            .map_err(|e| Failure::policy(scrub(&e.to_string())))?;

        let key_text = stage_key(&ctx.run_id, spec);
        let existing = stores
            .runs
            .load_checkpoint(&ctx.run_id, &stage_id(spec)?, &stage_subject(spec)?)
            .await
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;

        let mut stage_ref: Option<ArtifactRef> = None;
        if let Some(cp) = &existing {
            if cp.status == StageStatus::Succeeded && !cp.output_refs.is_empty() {
                let mut damaged: Vec<ArtifactRef> = Vec::new();
                let mut all_verified = true;
                for artifact in &cp.output_refs {
                    if stores.artifacts.verify(artifact).await.is_err() {
                        all_verified = false;
                        damaged.push(artifact.clone());
                    }
                }
                if all_verified {
                    reused.push(spec.name.to_string());
                    stage_ref = cp.output_refs.first().cloned();
                } else {
                    // Never blindly trust a damaged artifact: drop the
                    // corrupt blobs so regeneration can republish them.
                    remove_damaged_blobs(&stores.storage_dir, &damaged);
                }
            }
        }

        if stage_ref.is_none() {
            if !already_succeeded && fail_at_stage == Some(spec.name) {
                // Injected deterministic failure, before this stage
                // produces anything: earlier checkpoints stay committed.
                let current = load_run_record(stores, &ctx.run_id).await?;
                if current.lifecycle() == RunLifecycle::Active {
                    transition(stores, &ctx.run_id, RunLifecycle::ResumableStop).await?;
                }
                ctx.state.failed_stage = Some(spec.name.to_string());
                save_state(stores, &ctx.state)?;
                return Ok(ExecOutcome::Recoverable(ExecRecoverable {
                    failed_stage: spec.name.to_string(),
                    message: format!(
                        "stage '{}' failed with a transient fixture error",
                        spec.name
                    ),
                }));
            }

            let attempt_id = next_attempt_id(stores, ctx, spec).await?;
            ctx.guard
                .try_reserve(ctx.run_id.as_str(), &key_text, &attempt_id, 0)
                .map_err(|e| Failure::policy(scrub(&e.to_string())))?;
            let upstream: Vec<String> = stage_refs
                .iter()
                .map(|(_, artifact)| artifact.hash.as_str().to_string())
                .collect();
            let content = stage_content(ctx, spec, index, &upstream);
            let put_result = stores
                .artifacts
                .put(PutArtifact {
                    content,
                    media_type: "application/json".to_string(),
                    grant: NewArtifactGrant {
                        project_id: ctx.project_id.clone(),
                        run_id: Some(ctx.run_id.clone()),
                        producing_stage: stage_id(spec)?,
                    },
                })
                .await;
            let artifact = match put_result {
                Ok(art) => match stores.artifacts.verify(&art).await {
                    Ok(_) => art,
                    Err(e) => {
                        let _ = ctx.guard.release_pre_acceptance(&attempt_id);
                        return Err(Failure::storage(scrub(&e.to_string())));
                    }
                },
                Err(e) => {
                    let _ = ctx.guard.release_pre_acceptance(&attempt_id);
                    return Err(Failure::storage(scrub(&e.to_string())));
                }
            };
            let _ = ctx.guard.settle(&attempt_id, 0);
            if !already_succeeded {
                commit_stage(stores, ctx, spec, &artifact).await?;
            }
            executed.push(spec.name.to_string());
            stage_ref = Some(artifact);
        }

        let artifact = stage_ref
            .ok_or_else(|| Failure::storage(format!("stage {} produced no artifact", spec.name)))?;
        stage_refs.push((spec.name.to_string(), artifact));
    }

    Ok(ExecOutcome::Success(ExecSuccess {
        reused_stages: reused,
        executed_stages: executed,
        stage_refs,
    }))
}

/// Writes verified fixture outputs and the run manifest into the
/// validated output directory, transitions the run to `Succeeded`,
/// persists state, and prints the manifest summary JSON.
async fn finalize_success(
    stores: &Stores,
    ctx: &mut ExecCtx,
    output_dir: &Path,
    success: ExecSuccess,
    already_succeeded: bool,
) -> Result<ExitCode, Failure> {
    if !already_succeeded {
        transition(stores, &ctx.run_id, RunLifecycle::Succeeded).await?;
    }
    let auth = ReadAuthorization {
        project_id: ctx.project_id.clone(),
        run_id: Some(ctx.run_id.clone()),
    };
    let mut stage_entries: Vec<Json> = Vec::new();
    for (name, artifact) in &success.stage_refs {
        // Read back through the store: this re-verifies hash and size.
        let bytes = stores
            .artifacts
            .read(artifact, &auth)
            .await
            .map_err(|e| Failure::storage(scrub(&e.to_string())))?;
        let out_name = format!("{}-{name}.output.json", ctx.run_id.as_str());
        let out_path = output_dir.join(&out_name);
        if out_path.parent() != Some(output_dir) {
            return Err(Failure::storage(
                "fixture output escapes the output directory",
            ));
        }
        write_atomic(&out_path, &bytes)?;
        stage_entries.push(Json::from_pairs(vec![
            ("stage", Json::Str(name.clone())),
            ("hash", Json::Str(artifact.hash.as_str().to_string())),
            ("size_bytes", Json::num(artifact.size_bytes)),
            ("media_type", Json::Str(artifact.media_type.clone())),
            ("verified", Json::Bool(true)),
            ("output_file", Json::Str(out_name)),
        ]));
    }

    let manifest_name = format!("{}.manifest.json", ctx.run_id.as_str());
    let manifest_path = output_dir.join(&manifest_name);
    if manifest_path.parent() != Some(output_dir) {
        return Err(Failure::storage("manifest escapes the output directory"));
    }
    let policy = ctx.guard.policy();
    let names = |list: &[String]| Json::Array(list.iter().cloned().map(Json::Str).collect());
    let manifest = Json::from_pairs(vec![
        ("run_id", Json::Str(ctx.run_id.as_str().to_string())),
        ("project_id", Json::Str(ctx.project_id.as_str().to_string())),
        ("short_id", Json::Str(ctx.short_id.as_str().to_string())),
        ("status", Json::Str("Succeeded".to_string())),
        ("policy_id", Json::Str(policy.policy_id().to_string())),
        ("policy_mode", Json::Str(policy.mode().as_str().to_string())),
        ("brief_hash", Json::Str(ctx.brief_hash.clone())),
        ("snapshot_hash", Json::Str(ctx.snapshot_hash.clone())),
        ("stages", Json::Array(stage_entries)),
        (
            "completed_stages",
            names(
                &success
                    .stage_refs
                    .iter()
                    .map(|(n, _)| n.clone())
                    .collect::<Vec<_>>(),
            ),
        ),
        ("reused_stages", names(&success.reused_stages)),
        ("executed_stages", names(&success.executed_stages)),
        (
            "manifest_path",
            Json::Str(manifest_path.to_string_lossy().into_owned()),
        ),
        ("recoverable", Json::Bool(false)),
        ("can_resume", Json::Bool(false)),
        ("recommended_action", Json::Str("none".to_string())),
        ("next_action", Json::Str("none".to_string())),
        ("paid_calls", Json::num(0)),
    ]);
    write_atomic(
        &manifest_path,
        format!("{}\n", serialize_json(&manifest)).as_bytes(),
    )?;

    ctx.state.failed_stage = None;
    ctx.state.manifest_path = Some(manifest_path.to_string_lossy().into_owned());
    ctx.state.output_dir = output_dir.to_string_lossy().into_owned();
    ctx.state.policy_id = policy.policy_id().to_string();
    ctx.state.policy_mode = policy.mode().as_str().to_string();
    save_state(stores, &ctx.state)?;

    emit_json(&manifest);
    Ok(ExitCode::SUCCESS)
}

/// Emits the structured recovery report for a recoverable failure and
/// returns the dedicated recoverable exit code.
async fn emit_recoverable(
    stores: &Stores,
    ctx: &ExecCtx,
    recoverable: ExecRecoverable,
) -> Result<ExitCode, Failure> {
    let record = load_run_record(stores, &ctx.run_id).await?;
    let mut report = build_report(stores, &record, Some(&ctx.state)).await?;
    report.set("status", Json::Str("RecoverableFailure".to_string()));
    report.set("failed_stage", Json::Str(recoverable.failed_stage.clone()));
    report.set("recoverable", Json::Bool(true));
    report.set("can_resume", Json::Bool(true));
    report.set("next_action", Json::Str("resume".to_string()));
    report.set("recommended_action", Json::Str("resume".to_string()));
    report.set("error", Json::Str(scrub(&recoverable.message)));
    emit_json(&report);
    Ok(ExitCode::from(EXIT_RECOVERABLE))
}

/// Creates the run record, or loads the existing one when the pinned
/// identity and policy match exactly (idempotent restart).
async fn create_or_load_run(
    stores: &Stores,
    ctx: &ExecCtx,
    snapshot_revision: u64,
) -> Result<RunRecord, Failure> {
    let skill = pinned_skill()?;
    let new_run = NewRun {
        run_id: ctx.run_id.clone(),
        project_id: ctx.project_id.clone(),
        short_id: ctx.short_id.clone(),
        short_revision: Revision::new(1),
        pinned_directory_revision: Revision::new(snapshot_revision.max(1)),
        pinned_skill_refs: vec![skill],
        policy_ref: ctx.guard.policy().policy_id().to_string(),
    };
    match stores.runs.create_run(new_run).await {
        Ok(record) => Ok(record),
        Err(RunStoreError::Conflict { .. }) => {
            let existing = load_run_record(stores, &ctx.run_id).await?;
            if existing.project_id() != &ctx.project_id
                || existing.short_id() != &ctx.short_id
                || existing.policy_ref() != ctx.guard.policy().policy_id()
            {
                return Err(Failure::usage(format!(
                    "run {} already exists with different project, short, or policy inputs",
                    ctx.run_id
                )));
            }
            Ok(existing)
        }
        Err(e) => Err(Failure::storage(scrub(&e.to_string()))),
    }
}

fn derive_run_id(
    brief_hash: &str,
    snapshot_hash: &str,
    project_id: &str,
    short_id: &str,
    policy_id: &str,
) -> Result<RunId, Failure> {
    let material = format!("{brief_hash}:{snapshot_hash}:{project_id}:{short_id}:{policy_id}");
    let digest = sha256_hex(material.as_bytes());
    RunId::new(format!("run-{}", &digest[..16]))
        .map_err(|e| Failure::usage(format!("invalid derived run id: {e}")))
}

fn validated_fail_stage(flags: &BTreeMap<String, String>) -> Result<Option<String>, Failure> {
    match flags.get("fail-at-stage") {
        None => Ok(None),
        Some(stage) => {
            if STAGE_SPECS.iter().any(|spec| spec.name == stage) {
                Ok(Some(stage.clone()))
            } else {
                Err(Failure::usage(format!(
                    "invalid --fail-at-stage '{stage}' (expected one of plan, assets, render, audio, package)"
                )))
            }
        }
    }
}

/// Resolves one identity from the flag, brief, and snapshot sources.
/// Every present pair must agree; any disagreement is a usage error.
fn resolve_identity(
    flag: Option<&String>,
    brief_id: Option<&str>,
    snapshot_id: Option<&str>,
    field: &str,
    default: &str,
) -> Result<String, Failure> {
    let sources: [(&str, Option<&str>); 3] = [
        ("--flag", flag.map(|v| v.as_str())),
        ("brief", brief_id),
        ("snapshot", snapshot_id),
    ];
    let mut resolved: Option<&str> = None;
    for (_label, value) in sources {
        if let Some(value) = value {
            if let Some(existing) = resolved {
                if existing != value {
                    return Err(Failure::usage(format!(
                        "conflicting {field} values supplied by flag, brief, and snapshot"
                    )));
                }
            } else {
                resolved = Some(value);
            }
        }
    }
    Ok(resolved
        .map(str::to_string)
        .unwrap_or_else(|| default.to_string()))
}

#[allow(clippy::too_many_lines)]
async fn cmd_start(flags: &BTreeMap<String, String>) -> Result<ExitCode, Failure> {
    let brief = load_brief(Path::new(required(flags, "brief")?))?;
    let snapshot = load_snapshot(Path::new(required(flags, "project-snapshot")?))?;
    let (guard, policy_raw) = load_policy(Path::new(required(flags, "policy")?))?;
    let output_dir = validate_output_dir(required(flags, "output")?)?;
    let fail_at = validated_fail_stage(flags)?;

    // Resolve identities: every present source (flag, brief, snapshot)
    // must agree, otherwise it is a usage error before any dispatch.
    let project_text = resolve_identity(
        flags.get("project-id"),
        brief.project_id.as_deref(),
        snapshot.project_id.as_deref(),
        "project id",
        "proj:fixture",
    )?;
    let short_text = resolve_identity(
        flags.get("short-id"),
        brief.short_id.as_deref(),
        snapshot.short_id.as_deref(),
        "short id",
        "short:fixture",
    )?;
    let project_id = ProjectId::new(validate_id(&project_text, "project id")?)
        .map_err(|e| Failure::usage(format!("invalid project id: {e}")))?;
    let short_id = ShortId::new(validate_id(&short_text, "short id")?)
        .map_err(|e| Failure::usage(format!("invalid short id: {e}")))?;
    let run_id = match flags.get("run-id") {
        Some(id) => validate_run_id(id)?,
        None => derive_run_id(
            &brief.hash,
            &snapshot.hash,
            project_id.as_str(),
            short_id.as_str(),
            guard.policy().policy_id(),
        )?,
    };

    let stores = Stores::open(resolve_storage_dir(flags))?;

    let policy_id = guard.policy().policy_id().to_string();
    let policy_mode = guard.policy().mode().as_str().to_string();
    let policy_hash = sha256_hex(policy_raw.as_bytes());

    // Pinned inputs rule: an existing run is never silently continued
    // under unverifiable or different inputs. If a run record already
    // exists, its persisted state must be present, well-formed, and
    // match the supplied brief/snapshot/policy hashes; a missing or
    // malformed state file fails closed instead of permitting reuse
    // of old checkpoints under new manifest hashes.
    let existing_record = match load_run_record(&stores, &run_id).await {
        Ok(record) => Some(record),
        Err(failure) if failure.code == EXIT_NOT_FOUND => None,
        Err(failure) => return Err(failure),
    };
    let existing_state = load_state_strict(&stores, run_id.as_str())?;
    if existing_record.is_some() {
        let Some(existing) = existing_state.clone() else {
            return Err(Failure::usage(format!(
                "run {run_id} already exists but its persisted production state is missing or malformed; refusing to reuse it with unverifiable pinned inputs"
            )));
        };
        if existing.brief_hash != brief.hash
            || existing.snapshot_hash != snapshot.hash
            || existing.project_id != project_id.as_str()
            || existing.short_id != short_id.as_str()
            || (!existing.policy_hash.is_empty() && existing.policy_hash != policy_hash)
            || (!existing.policy_id.is_empty() && existing.policy_id != policy_id)
        {
            return Err(Failure::usage(format!(
                "run {run_id} already exists with different pinned inputs"
            )));
        }
    }
    let mut ctx = ExecCtx {
        guard,
        run_id: run_id.clone(),
        project_id: project_id.clone(),
        short_id: short_id.clone(),
        brief_hash: brief.hash.clone(),
        snapshot_hash: snapshot.hash.clone(),
        state: RunState {
            run_id: run_id.as_str().to_string(),
            project_id: project_id.as_str().to_string(),
            short_id: short_id.as_str().to_string(),
            policy_id: policy_id.clone(),
            policy_mode: policy_mode.clone(),
            brief_hash: brief.hash.clone(),
            snapshot_hash: snapshot.hash.clone(),
            policy_hash: policy_hash.clone(),
            output_dir: output_dir.to_string_lossy().into_owned(),
            // Preserve terminal-run fields from any existing state so a
            // repeated start never erases them (e.g. a cancelled run's
            // reason) before the lifecycle check below.
            failed_stage: existing_state.as_ref().and_then(|s| s.failed_stage.clone()),
            cancel_reason: existing_state
                .as_ref()
                .and_then(|s| s.cancel_reason.clone()),
            manifest_path: existing_state
                .as_ref()
                .and_then(|s| s.manifest_path.clone()),
        },
    };

    let _ = &existing_record;
    let record = create_or_load_run(&stores, &ctx, snapshot.revision.unwrap_or(1)).await?;

    // Check the lifecycle before overwriting any persisted state: a
    // cancelled run reports its preserved state untouched.
    if record.lifecycle() == RunLifecycle::Cancelled {
        let report_state = existing_state.as_ref().unwrap_or(&ctx.state);
        let report = build_report(&stores, &record, Some(report_state)).await?;
        emit_json(&report);
        return Ok(ExitCode::from(EXIT_CANCELLED));
    }
    pin_manifest(&stores, &project_id, &short_id, &run_id)?;
    save_policy_copy(&stores, run_id.as_str(), &policy_raw)?;
    save_state(&stores, &ctx.state)?;
    let already_succeeded = record.lifecycle() == RunLifecycle::Succeeded;
    if record.lifecycle() == RunLifecycle::ResumableStop {
        transition(&stores, &run_id, RunLifecycle::Active).await?;
    }

    match execute_pipeline(&stores, &mut ctx, fail_at.as_deref(), already_succeeded).await? {
        ExecOutcome::Success(success) => {
            finalize_success(&stores, &mut ctx, &output_dir, success, already_succeeded).await
        }
        ExecOutcome::Recoverable(recoverable) => emit_recoverable(&stores, &ctx, recoverable).await,
    }
}

async fn open_run(flags: &BTreeMap<String, String>) -> Result<(Stores, RunId, RunRecord), Failure> {
    let run_id = validate_run_id(required(flags, "run-id")?)?;
    let stores = Stores::open(resolve_storage_dir(flags))?;
    let record = load_run_record(&stores, &run_id).await?;
    Ok((stores, run_id, record))
}

async fn cmd_inspect(flags: &BTreeMap<String, String>) -> Result<ExitCode, Failure> {
    let (stores, _run_id, record) = open_run(flags).await?;
    let state = load_state(&stores, record.run_id().as_str());
    let report = build_report(&stores, &record, state.as_ref()).await?;
    emit_json(&report);
    Ok(ExitCode::SUCCESS)
}

async fn cmd_cancel(flags: &BTreeMap<String, String>) -> Result<ExitCode, Failure> {
    let (stores, run_id, record) = open_run(flags).await?;
    let mut state = load_state(&stores, run_id.as_str()).unwrap_or_else(|| RunState {
        run_id: run_id.as_str().to_string(),
        project_id: record.project_id().as_str().to_string(),
        short_id: record.short_id().as_str().to_string(),
        policy_id: record.policy_ref().to_string(),
        policy_mode: String::new(),
        brief_hash: String::new(),
        snapshot_hash: String::new(),
        policy_hash: String::new(),
        output_dir: String::new(),
        failed_stage: None,
        cancel_reason: None,
        manifest_path: None,
    });

    if record.lifecycle() == RunLifecycle::Cancelled {
        let report = build_report(&stores, &record, Some(&state)).await?;
        emit_json(&report);
        return Ok(ExitCode::SUCCESS);
    }
    if record.lifecycle() == RunLifecycle::Succeeded {
        let mut report = build_report(&stores, &record, Some(&state)).await?;
        report.set(
            "error",
            Json::Str("cannot cancel an already succeeded run".to_string()),
        );
        emit_json(&report);
        return Ok(ExitCode::from(EXIT_CANCELLED));
    }

    let reason = flags
        .get("reason")
        .map(|r| scrub(&r.chars().take(500).collect::<String>()));
    transition(&stores, &run_id, RunLifecycle::Cancelled).await?;
    state.cancel_reason = reason;
    state.failed_stage = None;
    save_state(&stores, &state)?;

    let updated = load_run_record(&stores, &run_id).await?;
    let mut report = build_report(&stores, &updated, Some(&state)).await?;
    report.set("action", Json::Str("cancel".to_string()));
    report.set("cancelled", Json::Bool(true));
    emit_json(&report);
    Ok(ExitCode::SUCCESS)
}

async fn cmd_resume(flags: &BTreeMap<String, String>) -> Result<ExitCode, Failure> {
    let (stores, run_id, record) = open_run(flags).await?;
    let mut state = load_state(&stores, run_id.as_str()).ok_or_else(|| {
        Failure::storage(format!(
            "durable production state for run {run_id} is missing; cannot resume"
        ))
    })?;

    if record.lifecycle() == RunLifecycle::Cancelled {
        // Refuse without touching verified artifacts or stage state.
        let mut report = build_report(&stores, &record, Some(&state)).await?;
        report.set(
            "error",
            Json::Str("cannot resume a cancelled run".to_string()),
        );
        emit_json(&report);
        return Ok(ExitCode::from(EXIT_CANCELLED));
    }

    // Policy: an explicit --policy supersedes; otherwise the copy
    // pinned at start is reloaded through the guard.
    let (guard, policy_raw) = match flags.get("policy") {
        Some(path) => load_policy(Path::new(path))?,
        None => {
            let raw = load_policy_copy(&stores, run_id.as_str()).ok_or_else(|| {
                Failure::usage(format!(
                    "no saved policy for run {run_id}; pass --policy to resume"
                ))
            })?;
            (load_policy_text(&raw)?, raw)
        }
    };
    state.policy_hash = sha256_hex(policy_raw.as_bytes());

    let output_dir = match flags.get("output") {
        Some(raw) => validate_output_dir(raw)?,
        None => {
            if state.output_dir.is_empty() {
                return Err(Failure::usage(
                    "no output directory recorded for this run; pass --output",
                ));
            }
            validate_output_dir(&state.output_dir)?
        }
    };
    let fail_at = validated_fail_stage(flags)?;

    if state.project_id != record.project_id().as_str()
        || state.short_id != record.short_id().as_str()
    {
        return Err(Failure::storage(format!(
            "durable production state for run {run_id} does not match the run record"
        )));
    }

    pin_manifest(&stores, record.project_id(), record.short_id(), &run_id)?;
    save_policy_copy(&stores, run_id.as_str(), &policy_raw)?;

    let already_succeeded = record.lifecycle() == RunLifecycle::Succeeded;
    if record.lifecycle() == RunLifecycle::ResumableStop {
        transition(&stores, &run_id, RunLifecycle::Active).await?;
    }

    let mut ctx = ExecCtx {
        guard,
        run_id: run_id.clone(),
        project_id: record.project_id().clone(),
        short_id: record.short_id().clone(),
        brief_hash: state.brief_hash.clone(),
        snapshot_hash: state.snapshot_hash.clone(),
        state,
    };

    match execute_pipeline(&stores, &mut ctx, fail_at.as_deref(), already_succeeded).await? {
        ExecOutcome::Success(success) => {
            finalize_success(&stores, &mut ctx, &output_dir, success, already_succeeded).await
        }
        ExecOutcome::Recoverable(recoverable) => emit_recoverable(&stores, &ctx, recoverable).await,
    }
}

/// Entry point for the noninteractive production commands. Never
/// reads stdin; every path ends in a structured report or error.
pub async fn run(command: &str, args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let allowed: &[&str] = match command {
        "start" => &[
            "brief",
            "project-snapshot",
            "policy",
            "output",
            "storage-dir",
            "run-id",
            "project-id",
            "short-id",
            "fail-at-stage",
        ],
        "inspect" => &["run-id", "storage-dir"],
        "cancel" => &["run-id", "reason", "storage-dir"],
        "resume" => &["run-id", "policy", "output", "storage-dir", "fail-at-stage"],
        _ => &[],
    };
    let flags = match parse_flags(args, allowed) {
        Ok(flags) => flags,
        Err(failure) => return emit_failure(&failure),
    };
    let result = match command {
        "start" => cmd_start(&flags).await,
        "inspect" => cmd_inspect(&flags).await,
        "cancel" => cmd_cancel(&flags).await,
        "resume" => cmd_resume(&flags).await,
        other => Err(Failure::usage(format!("unknown command: {other}"))),
    };
    match result {
        Ok(code) => code,
        Err(failure) => emit_failure(&failure),
    }
}
