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
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug)]
pub struct LocalArtifactStore {
    root: PathBuf,
    grants: Mutex<HashMap<(String, String), ArtifactGrant>>,
}

fn storage_err(reason: impl std::fmt::Display) -> ArtifactStoreError {
    ArtifactStoreError::StorageFailed {
        reason: reason.to_string(),
    }
}

impl LocalArtifactStore {
    /// Open (creating if needed) the store at `root`. Creates `blobs/` and
    /// loads any existing grant records.
    pub fn new(root: impl AsRef<Path>) -> Result<Self, ArtifactStoreError> {
        let root = root.as_ref().to_path_buf();
        let blobs = root.join("blobs");
        std::fs::create_dir_all(&blobs).map_err(storage_err)?;
        let mut grants = HashMap::new();
        let grant_path = root.join("grants.tsv");
        if grant_path.exists() {
            let text = std::fs::read_to_string(&grant_path).map_err(storage_err)?;
            for line in text.lines() {
                if let Some(grant) = parse_grant_line(line) {
                    let key = (
                        grant.project_id.as_str().to_string(),
                        grant.hash.as_str().to_string(),
                    );
                    grants.insert(key, grant);
                }
            }
        }
        Ok(Self {
            root,
            grants: Mutex::new(grants),
        })
    }

    fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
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

    fn record_grant(&self, grant: &ArtifactGrant) -> Result<(), ArtifactStoreError> {
        let mut map = self
            .grants
            .lock()
            .map_err(|_| storage_err("grant lock poisoned"))?;
        let key = (
            grant.project_id.as_str().to_string(),
            grant.hash.as_str().to_string(),
        );
        if map.contains_key(&key) {
            return Ok(());
        }
        map.insert(key, grant.clone());
        drop(map);
        let line = format!(
            "{}\t{}\t{}\t{}\n",
            grant.project_id.as_str(),
            grant.hash.as_str(),
            grant.run_id.as_ref().map_or("", |r| r.as_str()),
            grant.producing_stage.as_str()
        );
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join("grants.tsv"))
            .map_err(storage_err)?;
        file.write_all(line.as_bytes()).map_err(storage_err)?;
        file.sync_all().map_err(storage_err)
    }

    fn own_grant(
        &self,
        hash: &ContentHash,
        auth: &ReadAuthorization,
    ) -> Result<ArtifactGrant, ArtifactStoreError> {
        let map = self
            .grants
            .lock()
            .map_err(|_| storage_err("grant lock poisoned"))?;
        let key = (
            auth.project_id.as_str().to_string(),
            hash.as_str().to_string(),
        );
        map.get(&key)
            .cloned()
            .ok_or_else(|| ArtifactStoreError::Unauthorized { hash: hash.clone() })
    }
}

fn parse_grant_line(line: &str) -> Option<ArtifactGrant> {
    let parts: Vec<&str> = line.split('\t').collect();
    if parts.len() != 4 {
        return None;
    }
    Some(ArtifactGrant {
        project_id: ProjectId::new(parts[0].to_string()).ok()?,
        hash: ContentHash::new(parts[1].to_string()).ok()?,
        run_id: if parts[2].is_empty() {
            None
        } else {
            Some(RunId::new(parts[2].to_string()).ok()?)
        },
        producing_stage: StageId::new(parts[3].to_string()).ok()?,
    })
}

#[allow(async_fn_in_trait)]
impl ArtifactStore for LocalArtifactStore {
    async fn put(&self, put: PutArtifact) -> Result<ArtifactRef, ArtifactStoreError> {
        let hash = ContentHash::new(sha256_hex(&put.content))
            .map_err(|e| storage_err(format!("computed hash invalid: {e}")))?;
        let dest = self.blob_path(&hash)?;
        if dest.exists() {
            // Never mutate an existing blob: verify it still matches, then reuse.
            let existing = std::fs::read(&dest).map_err(storage_err)?;
            let actual = ContentHash::new(sha256_hex(&existing))
                .map_err(|e| storage_err(format!("stored hash invalid: {e}")))?;
            if actual != hash {
                return Err(ArtifactStoreError::HashMismatch {
                    expected: hash,
                    actual,
                });
            }
        } else {
            let tmp = self
                .root
                .join(format!(".tmp-{}-{}", hash.as_str(), std::process::id()));
            {
                let mut file = std::fs::File::create(&tmp).map_err(storage_err)?;
                file.write_all(&put.content).map_err(storage_err)?;
                file.sync_all().map_err(storage_err)?;
            }
            // Re-verify the temp file bytes before publishing.
            let written = std::fs::read(&tmp).map_err(storage_err)?;
            let actual = ContentHash::new(sha256_hex(&written))
                .map_err(|e| storage_err(format!("temp hash invalid: {e}")))?;
            if actual != hash {
                let _ = std::fs::remove_file(&tmp);
                return Err(ArtifactStoreError::HashMismatch {
                    expected: hash.clone(),
                    actual,
                });
            }
            if dest.exists() {
                let _ = std::fs::remove_file(&tmp);
            } else if let Err(e) = std::fs::rename(&tmp, &dest) {
                let _ = std::fs::remove_file(&tmp);
                return Err(storage_err(format!("publishing blob failed: {e}")));
            }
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
        let bytes = std::fs::read(&path).map_err(|_| ArtifactStoreError::NotFound {
            hash: artifact.hash.clone(),
        })?;
        let actual = ContentHash::new(sha256_hex(&bytes))
            .map_err(|e| storage_err(format!("stored hash invalid: {e}")))?;
        if actual != artifact.hash {
            return Err(ArtifactStoreError::HashMismatch {
                expected: artifact.hash.clone(),
                actual,
            });
        }
        if bytes.len() as u64 != artifact.size_bytes {
            return Err(ArtifactStoreError::SizeMismatch {
                expected: artifact.size_bytes,
                actual: bytes.len() as u64,
            });
        }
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
        let verified = self.verify(artifact).await?;
        let path = self.blob_path(&artifact.hash)?;
        let bytes = std::fs::read(&path).map_err(|_| ArtifactStoreError::NotFound {
            hash: artifact.hash.clone(),
        })?;
        if bytes.len() as u64 != verified.size_bytes {
            return Err(ArtifactStoreError::SizeMismatch {
                expected: verified.size_bytes,
                actual: bytes.len() as u64,
            });
        }
        Ok(bytes)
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
}
