//! Local content-addressed artifact store.
//!
//! Blobs are keyed by SHA-256 alone and are immutable: bytes go to a temp
//! file, are hashed and verified, fsynced, then renamed into place. An
//! existing blob is never overwritten. Per-project grants live in a separate
//! append-only grant record keyed by `(project_id, hash)`; reads require the
//! caller's own grant.

use crate::sha256_hex;
use slate_domain::*;
use slate_ports::*;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug)]
struct ArtifactStoreInner {
    root: PathBuf,
    grants: Mutex<HashMap<(String, String), ArtifactGrant>>,
}

#[derive(Clone, Debug)]
pub struct LocalArtifactStore {
    inner: Arc<ArtifactStoreInner>,
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn from_hex(s: &str) -> Result<Vec<u8>, ArtifactStoreError> {
    if !s.len().is_multiple_of(2) {
        return Err(storage_err("malformed grant encoding"));
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    let bytes = s.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let hi = (pair[0] as char)
            .to_digit(16)
            .ok_or_else(|| storage_err("malformed grant encoding"))?;
        let lo = (pair[1] as char)
            .to_digit(16)
            .ok_or_else(|| storage_err("malformed grant encoding"))?;
        out.push(((hi << 4) | lo) as u8);
    }
    Ok(out)
}

/// Verify an already-existing blob without unbounded allocation: check
/// metadata length against the expected length first, then read at most
/// `expected + 1` bytes and hash exactly those bytes.
fn verify_existing_blob(
    path: &Path,
    expected_hash: &ContentHash,
    expected_len: u64,
) -> Result<(), ArtifactStoreError> {
    let file = std::fs::File::open(path).map_err(storage_err)?;
    let metadata_len = file
        .metadata()
        .map_err(|e| storage_err(format!("artifact metadata failed: {e}")))?
        .len();
    if metadata_len != expected_len {
        return Err(ArtifactStoreError::SizeMismatch {
            expected: expected_len,
            actual: metadata_len,
        });
    }
    let mut bytes = Vec::new();
    file.take(expected_len.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(storage_err)?;
    if bytes.len() as u64 > expected_len {
        return Err(ArtifactStoreError::SizeMismatch {
            expected: expected_len,
            actual: bytes.len() as u64,
        });
    }
    let actual = ContentHash::new(sha256_hex(&bytes))
        .map_err(|e| storage_err(format!("stored hash invalid: {e}")))?;
    if actual != *expected_hash {
        return Err(ArtifactStoreError::HashMismatch {
            expected: expected_hash.clone(),
            actual,
        });
    }
    Ok(())
}

/// Best-effort fsync of a directory so a publish inside it is durable.
fn sync_dir(dir: &Path) {
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

/// Publish a synced temp blob to `dest` without ever overwriting a
/// valid existing blob. The primary path is a no-replace hard link. If
/// the hard link fails with `AlreadyExists`, the existing blob is
/// verified first: a valid blob is left untouched and the temp is
/// removed, while a blob that provably does not match its own content
/// hash (hash or size mismatch) is corrupt on disk and is healed by
/// atomically renaming the freshly synced, hash-verified temp over it
/// and re-verifying. For any other hard-link failure (e.g. a
/// filesystem without hard links) this fails cleanly instead of doing
/// a racy `exists()` -> `rename()` over a potentially concurrent
/// destination: the only success path left is an already-present
/// destination that verifies identically (read-only, so no overwrite
/// race). When this call creates `dest`, `blobs/` is synced afterwards.
fn publish_blob_no_replace(
    tmp: &Path,
    dest: &Path,
    hash: &ContentHash,
    expected_len: u64,
) -> Result<(), ArtifactStoreError> {
    match std::fs::hard_link(tmp, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(tmp);
            if let Some(blobs_dir) = dest.parent() {
                sync_dir(blobs_dir);
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            match verify_existing_blob(dest, hash, expected_len) {
                Ok(()) => {
                    // Valid immutable blob: never overwritten.
                    let _ = std::fs::remove_file(tmp);
                    Ok(())
                }
                Err(
                    ArtifactStoreError::HashMismatch { .. }
                    | ArtifactStoreError::SizeMismatch { .. },
                ) => {
                    // The blob at `blobs/<hash>` does not match its own
                    // content hash, so it is provably corrupt, whereas
                    // `tmp` is our freshly synced staging file whose
                    // content just hashed to `hash`. Heal atomically by
                    // renaming the verified bytes over the corrupt blob.
                    match std::fs::rename(tmp, dest) {
                        Ok(()) => {
                            if let Some(blobs_dir) = dest.parent() {
                                sync_dir(blobs_dir);
                            }
                            verify_existing_blob(dest, hash, expected_len)
                        }
                        Err(rename_err) => {
                            let _ = std::fs::remove_file(tmp);
                            Err(storage_err(format!(
                                "healing corrupt blob {hash} failed: {rename_err}"
                            )))
                        }
                    }
                }
                Err(verify_err) => {
                    let _ = std::fs::remove_file(tmp);
                    Err(verify_err)
                }
            }
        }
        Err(e) => {
            // No rename fallback: never replace a destination that a
            // concurrent publisher may have created after any check.
            match verify_existing_blob(dest, hash, expected_len) {
                Ok(()) => {
                    let _ = std::fs::remove_file(tmp);
                    Ok(())
                }
                Err(verify_err) => {
                    let _ = std::fs::remove_file(tmp);
                    if dest.exists() {
                        // Dest is present but does not verify: surface
                        // the bounded verifier's mismatch, not the
                        // hard-link failure masking it.
                        Err(verify_err)
                    } else {
                        Err(storage_err(format!("publishing blob failed: {e}")))
                    }
                }
            }
        }
    }
}

/// Remove `.tmp-*` staging files older than `max_age`. Only regular
/// files directly inside `staging_dir` whose names start with `.tmp-`
/// are eligible: `.grant` files, other names, subdirectories, symlinks,
/// and anything under `blobs/` are never touched. A missing staging
/// directory is not an error.
fn sweep_stale_staging_dir(
    staging_dir: &Path,
    max_age: Duration,
) -> Result<usize, ArtifactStoreError> {
    if !staging_dir.exists() {
        return Ok(0);
    }
    let cutoff = SystemTime::now()
        .checked_sub(max_age)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut removed = 0usize;
    for entry in std::fs::read_dir(staging_dir).map_err(storage_err)? {
        let entry = entry.map_err(storage_err)?;
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with(".tmp-") {
            continue;
        }
        let metadata = entry.metadata().map_err(storage_err)?;
        // Regular files only: never follow or remove symlinks, dirs, etc.
        if !metadata.is_file() || metadata.file_type().is_symlink() {
            continue;
        }
        let modified = match metadata.modified() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if modified <= cutoff {
            std::fs::remove_file(entry.path()).map_err(storage_err)?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn storage_err(reason: impl std::fmt::Display) -> ArtifactStoreError {
    ArtifactStoreError::StorageFailed {
        reason: reason.to_string(),
    }
}

/// Read a blob through a bounded reader: metadata length is checked against
/// the expected size before any allocation, and at most `expected + 1`
/// bytes are read, so an oversized/corrupt blob cannot exhaust memory.
/// Hash and exact size are validated over the bytes actually read.
fn read_blob_bounded(path: &Path, artifact: &ArtifactRef) -> Result<Vec<u8>, ArtifactStoreError> {
    let file = std::fs::File::open(path).map_err(|_| ArtifactStoreError::NotFound {
        hash: artifact.hash.clone(),
    })?;
    let metadata_len = file
        .metadata()
        .map_err(|e| storage_err(format!("artifact metadata failed: {e}")))?
        .len();
    if metadata_len != artifact.size_bytes {
        return Err(ArtifactStoreError::SizeMismatch {
            expected: artifact.size_bytes,
            actual: metadata_len,
        });
    }
    let mut bytes = Vec::new();
    file.take(artifact.size_bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(storage_err)?;
    if bytes.len() as u64 > artifact.size_bytes {
        return Err(ArtifactStoreError::SizeMismatch {
            expected: artifact.size_bytes,
            actual: bytes.len() as u64,
        });
    }
    let actual_hash = ContentHash::new(sha256_hex(&bytes))
        .map_err(|e| storage_err(format!("stored hash invalid: {e}")))?;
    if actual_hash != artifact.hash {
        return Err(ArtifactStoreError::HashMismatch {
            expected: artifact.hash.clone(),
            actual: actual_hash,
        });
    }
    if bytes.len() as u64 != artifact.size_bytes {
        return Err(ArtifactStoreError::SizeMismatch {
            expected: artifact.size_bytes,
            actual: bytes.len() as u64,
        });
    }
    Ok(bytes)
}

impl LocalArtifactStore {
    /// Open (creating if needed) the store at `root`. Creates `blobs/` and
    /// loads any existing grant records.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, ArtifactStoreError> {
        let root = root.as_ref().to_path_buf();
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&blobs).map_err(storage_err)?;
        // Best-effort cleanup of orphaned staging temps from crashed
        // writes, older than one hour so no live writer is disturbed.
        // Fresh torn files (e.g. from an interrupted write) survive and
        // stay invisible: staging names are never published blobs.
        let _ = sweep_stale_staging_dir(&root.join("staging"), Duration::from_secs(3600));
        let mut grants = HashMap::new();
        // Per-grant atomic files: grants/<project_hex>/<hash>.grant
        // Leftover `.tmp-*` files from a crashed write are ignored.
        let grants_dir = root.join("grants");
        if grants_dir.exists() {
            for proj_entry in std::fs::read_dir(&grants_dir).map_err(storage_err)? {
                let proj_entry = proj_entry.map_err(storage_err)?;
                let proj_path = proj_entry.path();
                if !proj_path.is_dir() {
                    continue;
                }
                for entry in std::fs::read_dir(&proj_path).map_err(storage_err)? {
                    let entry = entry.map_err(storage_err)?;
                    let name = entry.file_name();
                    let name_str = name.to_string_lossy();
                    if name_str.starts_with(".tmp-") {
                        continue;
                    }
                    if !name_str.ends_with(".grant") {
                        continue;
                    }
                    let text = std::fs::read_to_string(entry.path()).map_err(storage_err)?;
                    if Self::grant_text_is_torn(&text) {
                        // A torn grant (empty or no trailing newline) is
                        // an unpublished exclusive-create claim from the
                        // no-hard-link fallback. It may be a live writer
                        // between claim and write or a crashed claim that
                        // was never acknowledged. Skip it without deleting
                        // it: only valid newline-terminated grants enter
                        // the cache. `load_grant_file` and
                        // `load_grant_file_waiting` still fail closed on
                        // torn files. Complete malformed grants below
                        // remain hard errors.
                        continue;
                    }
                    let line = text.trim_end_matches(['\n', '\r']);
                    if line.is_empty() {
                        return Err(storage_err("malformed grant file: empty"));
                    }
                    // Any malformed complete grant file is a hard error:
                    // never silently accept a forged/corrupt grant record.
                    let grant = parse_grant_line(line)?;
                    // File location must match its content.
                    let expected_name = format!("{}.grant", grant.hash.as_str());
                    if name_str != expected_name
                        || proj_path.file_name().and_then(|n| n.to_str())
                            != Some(to_hex(grant.project_id.as_str().as_bytes()).as_str())
                    {
                        return Err(storage_err(
                            "malformed grant file: location does not match content",
                        ));
                    }
                    let key = (
                        grant.project_id.as_str().to_string(),
                        grant.hash.as_str().to_string(),
                    );
                    grants.insert(key, grant);
                }
            }
        }
        Ok(Self {
            inner: Arc::new(ArtifactStoreInner {
                root,
                grants: Mutex::new(grants),
            }),
        })
    }

    fn blobs_dir(&self) -> PathBuf {
        self.inner.root.join("blobs")
    }
    fn root(&self) -> &Path {
        &self.inner.root
    }

    /// Blob path for a validated hash. The hash is 64 lowercase hex, so it
    /// cannot escape `blobs/`; the parent check is defense in depth.
    fn blob_path(&self, hash: &ContentHash) -> Result<PathBuf, ArtifactStoreError> {
        let blobs = self.blobs_dir();
        let path = blobs.join(hash.as_str());
        let parent_ok = path.parent().map(|p| p == blobs).unwrap_or(false);
        if !parent_ok || hash.as_str().contains('/') || hash.as_str().contains('\\') {
            return Err(storage_err("artifact hash escapes the blob directory"));
        }
        Ok(path)
    }

    fn grant_dest(&self, grant: &ArtifactGrant) -> (PathBuf, PathBuf) {
        let proj_hex = to_hex(grant.project_id.as_str().as_bytes());
        let dir = self.root().join("grants").join(&proj_hex);
        let dest = dir.join(format!("{}.grant", grant.hash.as_str()));
        (dir, dest)
    }

    /// A grant file is torn when it is empty or lacks the trailing
    /// newline every acknowledged publish ends with.
    fn grant_text_is_torn(text: &str) -> bool {
        text.is_empty() || !text.ends_with('\n')
    }

    fn dest_is_claim(dest: &Path, path_ino: u64) -> bool {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(dest)
                .map(|m| m.ino() == path_ino)
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            // No inode identity is available, and mere existence proves
            // nothing about ownership: report "not proven ours" so
            // callers fail closed (never delete, never claim success)
            // until the file content itself is loaded and compared
            // against the requested grant.
            let _ = (dest, path_ino);
            false
        }
    }

    fn remove_claim_if_ours(dest: &Path, path_ino: u64) {
        if Self::dest_is_claim(dest, path_ino) {
            let _ = std::fs::remove_file(dest);
        }
    }

    /// Load a durable grant, briefly waiting for a live exclusive-create
    /// claimant to finish writing its line before declaring it torn.
    fn load_grant_file_waiting(dest: &Path) -> Result<ArtifactGrant, ArtifactStoreError> {
        for _ in 0..100 {
            match std::fs::read_to_string(dest) {
                Ok(text) if !Self::grant_text_is_torn(&text) => {
                    return Self::load_grant_file(dest);
                }
                Ok(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
                Err(e) => return Err(storage_err(e)),
            }
        }
        // Still torn after the poll window: load_grant_file rejects it
        // with an explicit torn-grant error (fail closed).
        Self::load_grant_file(dest)
    }

    /// Load and validate the durable grant file at `dest`.
    fn load_grant_file(dest: &Path) -> Result<ArtifactGrant, ArtifactStoreError> {
        let text = std::fs::read_to_string(dest).map_err(storage_err)?;
        // Fail closed on a torn grant: a complete record always ends
        // with its newline terminator, so a file without one is an
        // unpublished or crashed claim and is never authoritative,
        // even if the partial line happens to parse.
        if Self::grant_text_is_torn(&text) {
            return Err(storage_err("malformed grant file: torn grant"));
        }
        let line = text.trim_end_matches(['\n', '\r']);
        if line.is_empty() {
            return Err(storage_err("malformed grant file: empty"));
        }
        let grant = parse_grant_line(line)?;
        let expected_name = format!("{}.grant", grant.hash.as_str());
        let dir_hex = dest
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("");
        if dest.file_name().and_then(|n| n.to_str()) != Some(expected_name.as_str())
            || dir_hex != to_hex(grant.project_id.as_str().as_bytes())
        {
            return Err(storage_err(
                "malformed grant file: location does not match content",
            ));
        }
        Ok(grant)
    }

    fn record_grant(&self, grant: &ArtifactGrant) -> Result<(), ArtifactStoreError> {
        // Hold the lock across persistence, and persist+fsync BEFORE the
        // in-memory insert, so an I/O failure never leaves a volatile grant.
        // Grants are immutable: publish is no-replace (hard link), and an
        // existing durable grant is authoritative — a conflicting request
        // (different run_id scope or producing_stage) is rejected and the
        // durable grant is never overwritten or replaced in memory.
        let mut map = self
            .inner
            .grants
            .lock()
            .map_err(|_| storage_err("grant lock poisoned"))?;
        let key = (
            grant.project_id.as_str().to_string(),
            grant.hash.as_str().to_string(),
        );
        let enc = |s: &str| to_hex(s.as_bytes());
        let line = format!(
            "{}\t{}\t{}\t{}\n",
            enc(grant.project_id.as_str()),
            enc(grant.hash.as_str()),
            enc(grant.run_id.as_ref().map_or("", |r| r.as_str())),
            enc(grant.producing_stage.as_str())
        );
        let (dir, dest) = self.grant_dest(grant);
        // Reconcile with an existing durable/cached grant: identical reuse
        // is Ok; any scope/stage conflict is an error and the authoritative
        // existing grant stays cached.
        let reconcile = |map: &mut HashMap<(String, String), ArtifactGrant>,
                         existing: &ArtifactGrant|
         -> Result<(), ArtifactStoreError> {
            if existing == grant {
                map.insert(key.clone(), existing.clone());
                Ok(())
            } else {
                map.insert(key.clone(), existing.clone());
                Err(ArtifactStoreError::Unauthorized {
                    hash: grant.hash.clone(),
                })
            }
        };
        if dest.exists() {
            let existing = Self::load_grant_file_waiting(&dest)?;
            return reconcile(&mut map, &existing);
        }
        if let Some(existing) = map.get(&key).cloned() {
            return reconcile(&mut map, &existing);
        }
        std::fs::create_dir_all(&dir).map_err(storage_err)?;
        // Unique exclusive temp -> write -> fsync -> hard-link publish
        // (no-replace). A crash before publish leaves only a `.tmp-*`
        // leftover (ignored on open), never a torn grant.
        let mut tmp_path = PathBuf::new();
        let mut file_opt: Option<std::fs::File> = None;
        for _ in 0..64 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
            let candidate = dir.join(format!(
                ".tmp-{}-{}-{seq}",
                grant.hash.as_str(),
                std::process::id()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => {
                    tmp_path = candidate;
                    file_opt = Some(f);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(storage_err(e)),
            }
        }
        let mut file = match file_opt {
            Some(f) => f,
            None => return Err(storage_err("could not create unique grant temp file")),
        };
        if let Err(e) = file
            .write_all(line.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(storage_err(e));
        }
        drop(file);
        match std::fs::hard_link(&tmp_path, &dest) {
            Ok(()) => {
                let _ = std::fs::remove_file(&tmp_path);
                // Best-effort directory fsync so the publish is durable.
                if let Ok(d) = std::fs::File::open(&dir) {
                    let _ = d.sync_all();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // A concurrent store published first: the durable grant
                // wins. Load it and reconcile instead of overwriting.
                let _ = std::fs::remove_file(&tmp_path);
                let existing = Self::load_grant_file_waiting(&dest)?;
                return reconcile(&mut map, &existing);
            }
            Err(e) => {
                // Filesystem without hard links: publish by an atomic
                // exclusive create of dest itself. `create_new` is the
                // no-replace claim — a conflicting publisher gets
                // AlreadyExists and reconciles with the durable winner,
                // so a conflicting rename/write can NEVER overwrite an
                // existing `.grant`, stale lock or not (no lock file is
                // involved). The complete line goes into the claimed
                // file in one write + fsync; a crash before that leaves
                // a torn file with no trailing newline, which open()
                // skips without deleting (only valid grants are cached)
                // and reconcile waits briefly for a live writer to
                // finish. Before acknowledging success the claim holder
                // verifies the path still names its own file, so a
                // removed claim fails closed instead of reporting a
                // durable grant that is not on disk.
                let _ = std::fs::remove_file(&tmp_path);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&dest)
                {
                    Ok(mut claimed) => {
                        let path_ino = claimed
                            .metadata()
                            .map(|m| {
                                #[cfg(unix)]
                                {
                                    use std::os::unix::fs::MetadataExt;
                                    m.ino()
                                }
                                #[cfg(not(unix))]
                                {
                                    0
                                }
                            })
                            .unwrap_or(0);
                        let write_result = claimed
                            .write_all(line.as_bytes())
                            .and_then(|()| claimed.sync_all());
                        if let Err(write_err) = write_result {
                            drop(claimed);
                            Self::remove_claim_if_ours(&dest, path_ino);
                            return Err(storage_err(format!(
                                "publishing grant failed: {write_err}: {e}"
                            )));
                        }
                        drop(claimed);
                        // On Unix, inode identity proves the path still
                        // names our claimed file. On non-Unix there is
                        // no inode proof and existence alone proves
                        // nothing, so the content check below is the
                        // authority: load, validate completeness, and
                        // compare the durable grant exactly against the
                        // requested grant before success or caching.
                        #[cfg(unix)]
                        if !Self::dest_is_claim(&dest, path_ino) {
                            return Err(storage_err(
                                "grant publish claim was lost before completion (fail closed)",
                            ));
                        }
                        match Self::load_grant_file_waiting(&dest) {
                            Ok(existing) if existing == *grant => {}
                            Ok(existing) => {
                                return reconcile(&mut map, &existing);
                            }
                            Err(e) => return Err(e),
                        }
                        if let Ok(d) = std::fs::File::open(&dir) {
                            let _ = d.sync_all();
                        }
                    }
                    Err(e2) if e2.kind() == std::io::ErrorKind::AlreadyExists => {
                        // A concurrent publisher claimed dest first: the
                        // durable grant wins, reconciled like the
                        // hard-link path above.
                        let existing = Self::load_grant_file_waiting(&dest)?;
                        return reconcile(&mut map, &existing);
                    }
                    Err(e2) => {
                        return Err(storage_err(format!("publishing grant failed: {e2}: {e}")));
                    }
                }
            }
        }
        map.insert(key, grant.clone());
        Ok(())
    }

    pub(crate) fn staging_dir(&self) -> PathBuf {
        self.root().join("staging")
    }

    /// Remove stale `.tmp-*` files from `staging/` older than `max_age`
    /// (orphans of crashed writes) and return how many were removed.
    /// Only `.tmp-*` regular files in `staging/` are ever deleted:
    /// `.grant` files, other names, and everything under `blobs/` are
    /// untouched. Callers should use a generous age (e.g. one hour) so
    /// a live writer's in-flight temp file is never swept.
    pub fn sweep_stale_staging(&self, max_age: Duration) -> Result<usize, ArtifactStoreError> {
        sweep_stale_staging_dir(&self.staging_dir(), max_age)
    }

    /// Sweep staging temps older than one hour; see
    /// [`Self::sweep_stale_staging`]. Also run best-effort on open.
    pub fn cleanup_staging(&self) -> Result<usize, ArtifactStoreError> {
        self.sweep_stale_staging(Duration::from_secs(3600))
    }

    fn existing_project_grant(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
    ) -> Result<Option<ArtifactGrant>, ArtifactStoreError> {
        let map = self
            .inner
            .grants
            .lock()
            .map_err(|_| storage_err("grant lock poisoned"))?;
        let key = (project_id.as_str().to_string(), hash.as_str().to_string());
        Ok(map.get(&key).cloned())
    }

    /// Record a project-wide grant (`run_id == None`) for `hash` if none
    /// exists yet for this project, otherwise return the existing grant
    /// unchanged. Duplicate publishes of identical content under a new
    /// run/attempt reuse the existing grant instead of failing on a
    /// run/stage conflict.
    ///
    /// Scope matching is exact: a durable run-scoped grant
    /// (`run_id == Some(..)`, e.g. recorded by an ordinary run-scoped
    /// `put`) is never reused as a project-wide grant, because that
    /// would silently widen a run-private artifact to the whole project
    /// (or claim provenance readable by runs the grant rejects). Such a
    /// mismatch is rejected with `Unauthorized`, leaving the durable
    /// run-scoped grant untouched.
    pub(crate) fn ensure_project_grant(
        &self,
        project_id: &ProjectId,
        hash: &ContentHash,
        producing_stage: &StageId,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        // The requested scope for a provenance publish is project-wide.
        let requested_run_id: Option<&RunId> = None;
        if let Some(existing) = self.existing_project_grant(project_id, hash)? {
            if existing.run_id.as_ref() != requested_run_id {
                return Err(ArtifactStoreError::Unauthorized { hash: hash.clone() });
            }
            return Ok(existing);
        }
        let grant = ArtifactGrant {
            project_id: project_id.clone(),
            hash: hash.clone(),
            run_id: None,
            producing_stage: producing_stage.clone(),
        };
        match self.record_grant(&grant) {
            Ok(()) => Ok(grant),
            Err(ArtifactStoreError::Unauthorized { .. }) => {
                // A concurrent publisher recorded a grant first. Reuse
                // it only on an exact scope match; a concurrent
                // run-scoped grant must not become project-wide here.
                match self.existing_project_grant(project_id, hash)? {
                    Some(existing) if existing.run_id.as_ref() == requested_run_id => Ok(existing),
                    _ => Err(ArtifactStoreError::Unauthorized { hash: hash.clone() }),
                }
            }
            Err(e) => Err(e),
        }
    }

    /// Write an immutable blob without recording any grant. Content goes
    /// to an exclusively created temp file in `staging/`, is synced, then
    /// published into `blobs/<hash>` by no-replace hard link; a non-
    /// `AlreadyExists` hard-link failure fails cleanly (never a racy
    /// rename) unless the destination already exists and verifies.
    /// `pre_publish`, when given,
    /// runs after the temp file is synced and before the publish link; a
    /// failure there removes the temp file and leaves no blob behind, so
    /// an interrupted write never appears complete. An already-present
    /// blob is verified and reused without invoking `pre_publish`.
    pub(crate) async fn put_blob_only_with_hook<F>(
        &self,
        content: &[u8],
        media_type: &str,
        producing_stage: &StageId,
        pre_publish: Option<F>,
    ) -> Result<ArtifactRef, ArtifactStoreError>
    where
        F: FnOnce() -> Result<(), ArtifactStoreError>,
    {
        let hash = ContentHash::new(sha256_hex(content))
            .map_err(|e| storage_err(format!("computed hash invalid: {e}")))?;
        let dest = self.blob_path(&hash)?;
        if dest.exists() {
            match verify_existing_blob(&dest, &hash, content.len() as u64) {
                Ok(()) => {
                    return Ok(ArtifactRef {
                        hash,
                        size_bytes: content.len() as u64,
                        media_type: media_type.to_string(),
                        producing_stage: producing_stage.clone(),
                    });
                }
                // Provably corrupt blob at `blobs/<hash>`: fall through
                // so the staging publish below heals it by rename.
                Err(
                    ArtifactStoreError::HashMismatch { .. }
                    | ArtifactStoreError::SizeMismatch { .. },
                ) => {}
                Err(e) => return Err(e),
            }
        }
        let staging = self.staging_dir();
        std::fs::create_dir_all(&staging).map_err(storage_err)?;
        let mut tmp = PathBuf::new();
        let mut file: Option<std::fs::File> = None;
        for _ in 0..64 {
            let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
            let candidate = staging.join(format!(
                ".tmp-{}-{}-{seq}",
                hash.as_str(),
                std::process::id()
            ));
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(f) => {
                    tmp = candidate;
                    file = Some(f);
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(storage_err(e)),
            }
        }
        let mut file = match file {
            Some(f) => f,
            None => return Err(storage_err("could not create unique temp file")),
        };
        let write_result = file.write_all(content).and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(storage_err(e));
        }
        if let Some(hook) = pre_publish {
            if let Err(e) = hook() {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        publish_blob_no_replace(&tmp, &dest, &hash, content.len() as u64)?;
        Ok(ArtifactRef {
            hash,
            size_bytes: content.len() as u64,
            media_type: media_type.to_string(),
            producing_stage: producing_stage.clone(),
        })
    }

    fn own_grant(
        &self,
        hash: &ContentHash,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        let map = self
            .inner
            .grants
            .lock()
            .map_err(|_| storage_err("grant lock poisoned"))?;
        let key = (
            auth.project_id.as_str().to_string(),
            hash.as_str().to_string(),
        );
        let grant = map
            .get(&key)
            .cloned()
            .ok_or_else(|| ArtifactStoreError::Unauthorized { hash: hash.clone() })?;
        // Run-scoped grants are bound to exactly one run: a caller with
        // a different run (or no run) must not use them. Project-wide
        // grants (run_id == None) remain readable by runs in the project.
        if let Some(grant_run) = &grant.run_id {
            if auth.run_id.as_ref() != Some(grant_run) {
                return Err(ArtifactStoreError::Unauthorized { hash: hash.clone() });
            }
        }
        Ok(grant)
    }
}

fn parse_grant_line(line: &str) -> Result<ArtifactGrant, ArtifactStoreError> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 4 {
        return Err(storage_err("malformed grant row: wrong field count"));
    }
    let dec = |s: &str| -> Result<String, ArtifactStoreError> {
        String::from_utf8(from_hex(s)?).map_err(|_| storage_err("malformed grant row: utf8"))
    };
    let run_raw = dec(parts[2])?;
    // Domain constructors reject control characters, so a forged row
    // smuggling newline/tab into an ID fails here.
    Ok(ArtifactGrant {
        project_id: ProjectId::new(dec(parts[0])?).map_err(storage_err)?,
        hash: ContentHash::new(dec(parts[1])?).map_err(storage_err)?,
        run_id: if run_raw.is_empty() {
            None
        } else {
            Some(RunId::new(run_raw).map_err(storage_err)?)
        },
        producing_stage: StageId::new(dec(parts[3])?).map_err(storage_err)?,
    })
}

#[allow(async_fn_in_trait)]
impl ArtifactStore for LocalArtifactStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        let hash = ContentHash::new(sha256_hex(&put.content))
            .map_err(|e| storage_err(format!("computed hash invalid: {e}")))?;
        let dest = self.blob_path(&hash)?;
        // Never mutate a valid existing blob: verify it still matches
        // (metadata length first, then bounded read), then reuse. A
        // blob that provably does not match its own hash is corrupt:
        // fall through to the staging publish, which heals it by
        // renaming the freshly verified bytes over it.
        let mut needs_publish = true;
        if dest.exists() {
            match verify_existing_blob(&dest, &hash, put.content.len() as u64) {
                Ok(()) => needs_publish = false,
                Err(
                    ArtifactStoreError::HashMismatch { .. }
                    | ArtifactStoreError::SizeMismatch { .. },
                ) => {}
                Err(e) => return Err(e),
            }
        }
        if needs_publish {
            // Unique per-operation temp file, exclusively created, so
            // concurrent identical puts never share a temp path.
            let mut tmp = PathBuf::new();
            let mut file: Option<std::fs::File> = None;
            for _ in 0..64 {
                let seq = TEMP_SEQ.fetch_add(1, Ordering::SeqCst);
                let candidate = self.root().join(format!(
                    ".tmp-{}-{}-{seq}",
                    hash.as_str(),
                    std::process::id()
                ));
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&candidate)
                {
                    Ok(f) => {
                        tmp = candidate;
                        file = Some(f);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(storage_err(e)),
                }
            }
            let mut file = match file {
                Some(f) => f,
                None => return Err(storage_err("could not create unique temp file")),
            };
            let write_result = file.write_all(&put.content).and_then(|()| file.sync_all());
            drop(file);
            if let Err(e) = write_result {
                let _ = std::fs::remove_file(&tmp);
                return Err(storage_err(e));
            }
            // Publish without clobbering an already-present blob: no-replace
            // hard link, AlreadyExists verifies the winner, any other
            // hard-link failure fails cleanly (no racy rename), and a
            // publish that creates dest syncs `blobs/` afterwards. Any
            // mismatch propagates before recording a grant.
            publish_blob_no_replace(&tmp, &dest, &hash, put.content.len() as u64)?;
        }
        let grant = ArtifactGrant {
            project_id: put.grant.project_id.clone(),
            hash: hash.clone(),
            run_id: put.grant.run_id.clone(),
            producing_stage: put.grant.producing_stage.clone(),
        };
        self.record_grant(&grant)?;
        Ok(ArtifactRef {
            hash,
            size_bytes: put.content.len() as u64,
            media_type: put.media_type.clone(),
            producing_stage: put.grant.producing_stage.clone(),
        })
    }

    async fn verify(&self, artifact: &ArtifactRef) -> Result<VerifiedArtifact, ArtifactStoreError> {
        let path = self.blob_path(&artifact.hash)?;
        let bytes = read_blob_bounded(&path, artifact)?;
        Ok(VerifiedArtifact {
            artifact_ref: artifact.clone(),
            size_bytes: bytes.len() as u64,
        })
    }

    async fn read(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<Vec<u8>, ArtifactStoreError> {
        self.own_grant(&artifact.hash, auth)?;
        // Single bounded read: verify hash and length over these exact
        // bytes and return them (no verify-then-reread TOCTOU window).
        let path = self.blob_path(&artifact.hash)?;
        read_blob_bounded(&path, artifact)
    }

    async fn grant(
        &self,
        artifact: &ArtifactRef,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        self.own_grant(&artifact.hash, auth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("slate-artifact-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[tokio::test]
    async fn put_read_verify_and_grants_are_per_project() {
        let dir = temp_dir("basic");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let put_ref = store
            .put(PutArtifact {
                content: b"hello slate".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage.clone(),
                },
            })
            .await
            .unwrap();
        assert_eq!(put_ref.size_bytes, 11);
        let auth = ReadAuthorization {
            project_id: project.clone(),
            run_id: None,
        };
        assert_eq!(store.read(&put_ref, &auth).await.unwrap(), b"hello slate");
        assert!(store.verify(&put_ref).await.is_ok());

        // Another project has no grant for this hash.
        let other = ReadAuthorization {
            project_id: ProjectId::new("proj-b".to_string()).unwrap(),
            run_id: None,
        };
        assert!(matches!(
            store.read(&put_ref, &other).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ));

        // Identical bytes from project B reuse the blob, gain B's own grant,
        // and never touch A's grant.
        let bref = store
            .put(PutArtifact {
                content: b"hello slate".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: ProjectId::new("proj-b".to_string()).unwrap(),
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .unwrap();
        assert_eq!(bref.hash, put_ref.hash);
        assert_eq!(store.read(&put_ref, &auth).await.unwrap(), b"hello slate");
        assert_eq!(
            store
                .grant(&put_ref, &auth)
                .await
                .unwrap()
                .project_id
                .as_str(),
            "proj-a"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn grants_survive_reopen_and_corruption_is_detected() {
        let dir = temp_dir("persist");
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let (store, artifact_ref) = {
            let store = LocalArtifactStore::new(&dir).unwrap();
            let artifact_ref = store
                .put(PutArtifact {
                    content: b"persisted".to_vec(),
                    media_type: "text/plain".to_string(),
                    grant: NewArtifactGrant {
                        project_id: project.clone(),
                        run_id: None,
                        producing_stage: stage,
                    },
                })
                .await
                .unwrap();
            (store, artifact_ref)
        };
        drop(store);
        let reopened = LocalArtifactStore::new(&dir).unwrap();
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert_eq!(
            reopened.read(&artifact_ref, &auth).await.unwrap(),
            b"persisted"
        );

        // Corrupt the blob; verification must fail.
        let blob = dir.join("blobs").join(artifact_ref.hash.as_str());
        std::fs::write(&blob, b"tampered!").unwrap();
        assert!(matches!(
            reopened.verify(&artifact_ref).await,
            Err(ArtifactStoreError::HashMismatch { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn forged_grant_lines_are_rejected_on_load() {
        let dir = temp_dir("forge");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifact_ref = store
            .put(PutArtifact {
                content: b"secret".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project,
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .unwrap();
        drop(store);
        // Forged per-grant file for proj-evil with raw (non-hex) content.
        let evil_hex = to_hex(b"proj-evil");
        let forged_dir = dir.join("grants").join(&evil_hex);
        std::fs::create_dir_all(&forged_dir).unwrap();
        let forged = format!("proj-evil\t{}\t\tsmoke\n", artifact_ref.hash.as_str());
        std::fs::write(
            forged_dir.join(format!("{}.grant", artifact_ref.hash.as_str())),
            forged,
        )
        .unwrap();
        assert!(LocalArtifactStore::new(&dir).is_err());
        // Control-character IDs cannot even be constructed.
        assert!(ProjectId::new("evil\nproj-b".to_string()).is_err());
        assert!(ProjectId::new("evil\tproj-b".to_string()).is_err());
        assert!(ProjectId::new("evil\u{0}proj-b".to_string()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn leftover_tmp_grant_files_do_not_brick_open() {
        let dir = temp_dir("crashsafe");
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifact_ref = {
            let store = LocalArtifactStore::new(&dir).unwrap();
            store
                .put(PutArtifact {
                    content: b"crash safe".to_vec(),
                    media_type: "text/plain".to_string(),
                    grant: NewArtifactGrant {
                        project_id: project.clone(),
                        run_id: None,
                        producing_stage: stage,
                    },
                })
                .await
                .unwrap()
        };
        // Simulate a crash mid-grant-write: torn temps in grants tree.
        let proj_hex = to_hex(project.as_str().as_bytes());
        let gdir = dir.join("grants").join(&proj_hex);
        std::fs::write(gdir.join(".tmp-torn-1-999"), b"partial garbage\t\t").unwrap();
        std::fs::write(dir.join(".tmp-blah"), b"torn").unwrap();
        let reopened = LocalArtifactStore::new(&dir).unwrap();
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert_eq!(
            reopened.read(&artifact_ref, &auth).await.unwrap(),
            b"crash safe"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn oversized_blob_is_rejected_without_returning_data() {
        let dir = temp_dir("oversized");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifact_ref = store
            .put(PutArtifact {
                content: b"tiny".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .unwrap();
        // Corrupt the blob into a much larger one on disk.
        let blob = dir.join("blobs").join(artifact_ref.hash.as_str());
        std::fs::write(&blob, vec![b'x'; 1_000_000]).unwrap();
        assert!(matches!(
            store.verify(&artifact_ref).await,
            Err(ArtifactStoreError::SizeMismatch { .. })
        ));
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert!(matches!(
            store.read(&artifact_ref, &auth).await,
            Err(ArtifactStoreError::SizeMismatch { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn run_scoped_grant_is_rejected_for_other_run() {
        let dir = temp_dir("runscoped");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifact_ref = store
            .put(PutArtifact {
                content: b"run-a only".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: Some(RunId::new("run-a".to_string()).unwrap()),
                    producing_stage: stage.clone(),
                },
            })
            .await
            .unwrap();
        let auth_a = ReadAuthorization {
            project_id: project.clone(),
            run_id: Some(RunId::new("run-a".to_string()).unwrap()),
        };
        assert_eq!(
            store.read(&artifact_ref, &auth_a).await.unwrap(),
            b"run-a only"
        );
        assert!(store.grant(&artifact_ref, &auth_a).await.is_ok());
        // Same project, different run: rejected.
        let auth_b = ReadAuthorization {
            project_id: project.clone(),
            run_id: Some(RunId::new("run-b".to_string()).unwrap()),
        };
        assert!(matches!(
            store.read(&artifact_ref, &auth_b).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ));
        assert!(matches!(
            store.grant(&artifact_ref, &auth_b).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ));
        // No run in auth: also rejected for a run-scoped grant.
        let auth_none = ReadAuthorization {
            project_id: project.clone(),
            run_id: None,
        };
        assert!(matches!(
            store.read(&artifact_ref, &auth_none).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ));
        // Project-wide grant remains readable by any run in the project.
        let wide_ref = store
            .put(PutArtifact {
                content: b"wide".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .unwrap();
        assert_eq!(store.read(&wide_ref, &auth_b).await.unwrap(), b"wide");
        assert_eq!(store.read(&wide_ref, &auth_none).await.unwrap(), b"wide");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn put_heals_oversized_corrupt_blob_with_verified_bytes() {
        let dir = temp_dir("putoversized");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let content = b"tiny".to_vec();
        let artifact_ref = store
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage.clone(),
                },
            })
            .await
            .unwrap();
        let blob = dir.join("blobs").join(artifact_ref.hash.as_str());
        std::fs::write(&blob, vec![b'x'; 1_000_000]).unwrap();
        // Re-putting the exact verified bytes heals the corrupt blob:
        // the on-disk file no longer matches its own hash, so it is
        // atomically replaced by the freshly synced staging bytes.
        let healed = store
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .expect("corrupt blob heals on re-put of verified bytes");
        assert_eq!(healed.hash, artifact_ref.hash);
        assert!(store.verify(&healed).await.is_ok());
        assert_eq!(std::fs::read(&blob).unwrap(), content);
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert_eq!(store.read(&healed, &auth).await.unwrap(), content);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn second_store_conflicting_grant_rejects_and_preserves_durable() {
        let dir = temp_dir("concurrent-grant");
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let run_a = RunId::new("run-a".to_string()).unwrap();
        // Both stores opened before either writes: B's in-memory map is
        // empty when A publishes, simulating a concurrent store.
        let store_a = LocalArtifactStore::new(&dir).unwrap();
        let store_b = LocalArtifactStore::new(&dir).unwrap();
        let content = b"immutable grant".to_vec();
        let first = store_a
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: Some(run_a.clone()),
                    producing_stage: stage.clone(),
                },
            })
            .await
            .unwrap();
        // Same content, same project, different run scope: conflict.
        let conflict_run = store_b
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: Some(RunId::new("run-b".to_string()).unwrap()),
                    producing_stage: stage.clone(),
                },
            })
            .await;
        assert!(
            matches!(conflict_run, Err(ArtifactStoreError::Unauthorized { .. })),
            "got: {conflict_run:?}"
        );
        // Same content and run, different producing stage: conflict.
        let conflict_stage = store_b
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: Some(run_a.clone()),
                    producing_stage: StageId::new("other-stage".to_string()).unwrap(),
                },
            })
            .await;
        assert!(
            matches!(conflict_stage, Err(ArtifactStoreError::Unauthorized { .. })),
            "got: {conflict_stage:?}"
        );
        // Identical grant from the second store reuses the durable grant.
        let identical = store_b
            .put(PutArtifact {
                content: content.clone(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: Some(run_a.clone()),
                    producing_stage: stage.clone(),
                },
            })
            .await
            .unwrap();
        assert_eq!(identical.hash, first.hash);
        // The original durable scope is preserved after reopening.
        drop(store_a);
        drop(store_b);
        let reopened = LocalArtifactStore::new(&dir).unwrap();
        let auth_a = ReadAuthorization {
            project_id: project.clone(),
            run_id: Some(run_a),
        };
        let grant = reopened.grant(&first, &auth_a).await.unwrap();
        assert_eq!(grant.producing_stage.as_str(), "smoke");
        assert_eq!(grant.run_id.as_ref().unwrap().as_str(), "run-a");
        assert_eq!(
            reopened.read(&first, &auth_a).await.unwrap(),
            b"immutable grant"
        );
        let auth_b = ReadAuthorization {
            project_id: project,
            run_id: Some(RunId::new("run-b".to_string()).unwrap()),
        };
        assert!(matches!(
            reopened.read(&first, &auth_b).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn torn_grant_files_fail_closed() {
        let dir = temp_dir("torn-grant");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let grant = ArtifactGrant {
            project_id: ProjectId::new("proj-a".to_string()).unwrap(),
            hash: ContentHash::new("a".repeat(64)).unwrap(),
            run_id: None,
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        let (_gdir, dest) = store.grant_dest(&grant);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let enc = |s: &str| to_hex(s.as_bytes());
        let complete = format!(
            "{}\t{}\t{}\t{}\n",
            enc(grant.project_id.as_str()),
            enc(grant.hash.as_str()),
            enc(""),
            enc(grant.producing_stage.as_str())
        );
        // A complete record (with terminator) loads.
        std::fs::write(&dest, &complete).unwrap();
        assert_eq!(LocalArtifactStore::load_grant_file(&dest).unwrap(), grant);
        // The same record without its trailing newline is torn and must
        // be rejected, never accepted as authoritative.
        std::fs::write(&dest, complete.trim_end_matches('\n')).unwrap();
        assert!(LocalArtifactStore::load_grant_file(&dest).is_err());
        // An empty claim file is torn too.
        std::fs::write(&dest, "").unwrap();
        assert!(LocalArtifactStore::load_grant_file(&dest).is_err());
        // Startup skips torn grants without deleting them and without
        // failing: only valid newline-terminated grants enter the cache.
        assert!(LocalArtifactStore::new(&dir).is_ok());
        assert!(dest.exists());
        std::fs::write(&dest, complete.trim_end_matches('\n')).unwrap();
        assert!(LocalArtifactStore::new(&dir).is_ok());
        assert!(dest.exists());
        // A complete record still loads at startup.
        std::fs::write(&dest, &complete).unwrap();
        assert!(LocalArtifactStore::new(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sweep_stale_staging_only_removes_old_tmp_files() {
        let dir = temp_dir("sweep-staging");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-a".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let artifact_ref = store
            .put(PutArtifact {
                content: b"sweep target".to_vec(),
                media_type: "text/plain".to_string(),
                grant: NewArtifactGrant {
                    project_id: project.clone(),
                    run_id: None,
                    producing_stage: stage,
                },
            })
            .await
            .unwrap();
        let staging = store.staging_dir();
        std::fs::create_dir_all(&staging).unwrap();
        let tmp_a = staging.join(".tmp-stale-1-0");
        let tmp_b = staging.join(".tmp-fresh-1-0");
        let grant_like = staging.join("keep.grant");
        let other = staging.join("notes.txt");
        std::fs::write(&tmp_a, b"stale").unwrap();
        std::fs::write(&tmp_b, b"fresh").unwrap();
        std::fs::write(&grant_like, b"not a staging temp").unwrap();
        std::fs::write(&other, b"keep me").unwrap();

        // A one-hour threshold leaves fresh temps alone.
        assert_eq!(
            store
                .sweep_stale_staging(Duration::from_secs(3600))
                .unwrap(),
            0
        );
        assert!(tmp_a.exists());
        assert!(tmp_b.exists());

        // A zero threshold sweeps every `.tmp-*` staging file, and only
        // those: grant-like files, other names, and blobs survive.
        assert_eq!(store.sweep_stale_staging(Duration::ZERO).unwrap(), 2);
        assert!(!tmp_a.exists());
        assert!(!tmp_b.exists());
        assert!(grant_like.exists());
        assert!(other.exists());
        let blob = dir.join("blobs").join(artifact_ref.hash.as_str());
        assert!(blob.exists());
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert_eq!(
            store.read(&artifact_ref, &auth).await.unwrap(),
            b"sweep target"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn valid_blob_untouched_while_corrupt_blob_is_healed_on_reput() {
        let dir = temp_dir("heal-corrupt");
        let store = LocalArtifactStore::new(&dir).unwrap();
        let project = ProjectId::new("proj-heal".to_string()).unwrap();
        let stage = StageId::new("smoke".to_string()).unwrap();
        let put = |content: Vec<u8>| PutArtifact {
            content,
            media_type: "application/octet-stream".to_string(),
            grant: NewArtifactGrant {
                project_id: project.clone(),
                run_id: None,
                producing_stage: stage.clone(),
            },
        };

        // A valid blob is never overwritten by a re-put of the same bytes.
        let valid_ref = store.put(put(b"valid bytes".to_vec())).await.unwrap();
        let valid_blob = dir.join("blobs").join(valid_ref.hash.as_str());
        let valid_before = std::fs::read(&valid_blob).unwrap();
        let valid_modified = std::fs::metadata(&valid_blob).unwrap().modified().unwrap();
        let reput = store.put(put(b"valid bytes".to_vec())).await.unwrap();
        assert_eq!(reput.hash, valid_ref.hash);
        assert_eq!(std::fs::read(&valid_blob).unwrap(), valid_before);
        assert_eq!(
            std::fs::metadata(&valid_blob).unwrap().modified().unwrap(),
            valid_modified,
            "valid blob must be untouched"
        );

        // A corrupted blob (same length, wrong bytes) is healed when the
        // exact verified bytes are re-put.
        let heal_ref = store.put(put(b"heal me please".to_vec())).await.unwrap();
        let heal_blob = dir.join("blobs").join(heal_ref.hash.as_str());
        let mut corrupted = std::fs::read(&heal_blob).unwrap();
        corrupted[0] ^= 0xFF;
        std::fs::write(&heal_blob, &corrupted).unwrap();
        assert!(matches!(
            store.verify(&heal_ref).await,
            Err(ArtifactStoreError::HashMismatch { .. })
        ));
        let healed = store.put(put(b"heal me please".to_vec())).await.unwrap();
        assert_eq!(healed.hash, heal_ref.hash);
        assert_eq!(std::fs::read(&heal_blob).unwrap(), b"heal me please");
        assert!(store.verify(&healed).await.is_ok());
        let auth = ReadAuthorization {
            project_id: project,
            run_id: None,
        };
        assert_eq!(store.read(&healed, &auth).await.unwrap(), b"heal me please");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
