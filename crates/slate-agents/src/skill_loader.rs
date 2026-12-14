//! Pinned skill package validation and an in-memory registry.

use sha2::{Digest, Sha256};
use slate_domain::{ContentHash, PinnedSkillRef};
use slate_ports::{SkillPackage, SkillRegistry, SkillRegistryError};
use std::collections::HashMap;
use std::sync::Mutex;

fn push_len_prefixed(buf: &mut Vec<u8>, field: &str) {
    buf.extend_from_slice(field.len().to_string().as_bytes());
    buf.push(b':');
    buf.extend_from_slice(field.as_bytes());
}

/// Deterministic canonical SHA-256 of every normative skill package field
/// (id, version, contract, capabilities, instructions, schemas, examples,
/// evaluations). The pinned `content_hash` itself is excluded: it is the
/// value this hash must equal.
pub fn canonical_skill_content_hash(package: &SkillPackage) -> ContentHash {
    let mut buf: Vec<u8> = Vec::new();
    push_len_prefixed(&mut buf, &package.pinned_ref.skill_id);
    push_len_prefixed(&mut buf, &package.pinned_ref.version);
    push_len_prefixed(&mut buf, &package.contract.to_string());
    push_len_prefixed(&mut buf, &package.requires_capabilities.len().to_string());
    for capability in &package.requires_capabilities {
        push_len_prefixed(&mut buf, capability);
    }
    push_len_prefixed(&mut buf, &package.instructions);
    push_len_prefixed(&mut buf, &package.input_schema);
    push_len_prefixed(&mut buf, &package.output_schema);
    push_len_prefixed(&mut buf, &package.examples.len().to_string());
    for example in &package.examples {
        push_len_prefixed(&mut buf, example);
    }
    push_len_prefixed(&mut buf, &package.evaluations.len().to_string());
    for evaluation in &package.evaluations {
        push_len_prefixed(&mut buf, evaluation);
    }
    let hex = Sha256::digest(&buf)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    ContentHash::new(hex).expect("sha256 hex is a valid content hash")
}

/// Return `package` with its pin hash set to the canonical content hash.
/// Fixtures and smoke helpers must build skill pins this way.
pub fn canonicalize_skill_package(mut package: SkillPackage) -> SkillPackage {
    package.pinned_ref.content_hash = canonical_skill_content_hash(&package);
    package
}

fn verify_skill_hash(
    package: &SkillPackage,
    pinned: &PinnedSkillRef,
) -> Result<(), SkillRegistryError> {
    let actual = canonical_skill_content_hash(package);
    if actual != pinned.content_hash || actual != package.pinned_ref.content_hash {
        return Err(SkillRegistryError::HashMismatch {
            expected: pinned.content_hash.clone(),
            actual,
        });
    }
    Ok(())
}

/// Supported skill contract versions for this runtime.
pub const SUPPORTED_CONTRACTS: [u32; 1] = [1];

/// Runtime-supported skill capabilities (Contract 1 allowlist, see
/// `skills/contract/README.md`). Anything outside this set — including
/// `publish`, writes, shell access, and arbitrary tools — is unsupported
/// for every caller and can never be granted by run policy.
pub const SUPPORTED_CAPABILITIES: [&str; 6] = [
    "project.read",
    "canon.read",
    "assets.read",
    "short.read",
    "timeline.read",
    "text.compose",
];

/// Validate a package against contract version and run-policy capabilities.
/// Unsupported capabilities are denied unconditionally, before the
/// caller-supplied `allowed_capabilities` are consulted: a run policy that
/// lists `publish` (or any other unsupported capability) still cannot make
/// a creative skill package that requires it valid. There is no fallback
/// to unvalidated instructions.
pub fn validate_skill_package(
    package: &SkillPackage,
    allowed_capabilities: &[String],
) -> Result<(), SkillRegistryError> {
    if !SUPPORTED_CONTRACTS.contains(&package.contract) {
        return Err(SkillRegistryError::IncompatibleContract {
            found: package.contract,
            supported: SUPPORTED_CONTRACTS.to_vec(),
        });
    }
    // Unsupported-capability check first, independent of run policy:
    // `publish` and every other capability outside the runtime-supported
    // set are rejected even if the caller listed them as allowed.
    for capability in &package.requires_capabilities {
        if !SUPPORTED_CAPABILITIES.contains(&capability.as_str()) {
            return Err(SkillRegistryError::CapabilityDenied {
                capability: capability.clone(),
            });
        }
    }
    if package.instructions.trim().is_empty() || package.evaluations.is_empty() {
        return Err(SkillRegistryError::InvalidPackage {
            reason: "skill package needs instructions and at least one evaluation".to_string(),
        });
    }
    for capability in &package.requires_capabilities {
        if !allowed_capabilities.iter().any(|a| a == capability) {
            return Err(SkillRegistryError::CapabilityDenied {
                capability: capability.clone(),
            });
        }
    }
    Ok(())
}

/// In-memory exact-pin registry: resolution takes an exact `PinnedSkillRef`
/// and never resolves "latest".
type SkillKey = (String, String, ContentHash);

#[derive(Clone, Debug, Default)]
pub struct InMemorySkillRegistry {
    packages: std::sync::Arc<Mutex<HashMap<SkillKey, SkillPackage>>>,
}

fn skill_key(pinned: &PinnedSkillRef) -> SkillKey {
    (
        pinned.skill_id.clone(),
        pinned.version.clone(),
        pinned.content_hash.clone(),
    )
}

impl InMemorySkillRegistry {
    pub fn new() -> Self {
        Self::default()
    }
    /// Insert a package only when its pin hash equals the canonical content
    /// hash. Re-inserting the identical package is idempotent; a conflicting
    /// package under an existing pin is rejected, never overwritten.
    pub fn insert(&self, package: SkillPackage) -> Result<(), SkillRegistryError> {
        verify_skill_hash(&package, &package.pinned_ref.clone())?;
        let key = skill_key(&package.pinned_ref);
        let mut map = self
            .packages
            .lock()
            .map_err(|_| SkillRegistryError::InvalidPackage {
                reason: "skill registry lock poisoned".to_string(),
            })?;
        if let Some(existing) = map.get(&key) {
            if *existing == package {
                return Ok(());
            }
            return Err(SkillRegistryError::InvalidPackage {
                reason: "conflicting duplicate skill pin: same (skill_id, version, \
                         content_hash) with different package content"
                    .to_string(),
            });
        }
        map.insert(key, package);
        Ok(())
    }
}

#[allow(async_fn_in_trait)]
impl SkillRegistry for InMemorySkillRegistry {
    async fn resolve(&self, pinned: &PinnedSkillRef) -> Result<SkillPackage, SkillRegistryError> {
        let key = skill_key(pinned);
        let map = self
            .packages
            .lock()
            .map_err(|_| SkillRegistryError::InvalidPackage {
                reason: "skill registry lock poisoned".to_string(),
            })?;
        let package = map
            .get(&key)
            .cloned()
            .ok_or_else(|| SkillRegistryError::NotFound {
                pinned_ref: pinned.clone(),
            })?;
        if package.pinned_ref != *pinned {
            return Err(SkillRegistryError::InvalidPackage {
                reason: "skill registry pin mismatch".to_string(),
            });
        }
        verify_skill_hash(&package, pinned)?;
        Ok(package)
    }

    async fn list_versions(
        &self,
        skill_id: &str,
    ) -> Result<Vec<PinnedSkillRef>, SkillRegistryError> {
        let map = self
            .packages
            .lock()
            .map_err(|_| SkillRegistryError::InvalidPackage {
                reason: "skill registry lock poisoned".to_string(),
            })?;
        Ok(map
            .values()
            .filter(|p| p.pinned_ref.skill_id == skill_id)
            .map(|p| p.pinned_ref.clone())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slate_domain::{ContentHash, PinnedSkillRef};
    use slate_ports::SkillRegistryError;

    fn package(capabilities: Vec<String>) -> SkillPackage {
        canonicalize_skill_package(SkillPackage {
            pinned_ref: PinnedSkillRef {
                skill_id: "slate.creative-director".to_string(),
                version: "1.0.0".to_string(),
                content_hash: ContentHash::new("0".repeat(64)).unwrap(),
            },
            contract: 1,
            requires_capabilities: capabilities,
            instructions: "Translate the premise.".to_string(),
            input_schema: "{}".to_string(),
            output_schema: "{}".to_string(),
            examples: vec!["story".to_string()],
            evaluations: vec!["story-visible-payoff".to_string()],
        })
    }

    fn rehashed(mut package: SkillPackage) -> SkillPackage {
        package.pinned_ref.content_hash = canonical_skill_content_hash(&package);
        package
    }

    #[test]
    fn publish_capability_is_denied_even_when_allowed() {
        // `publish` is never a supported capability for creative skills:
        // it is rejected before caller-supplied allowed capabilities are
        // consulted, so listing it in the run policy cannot grant it.
        let pkg = package(vec!["publish".to_string()]);
        for allowed in [&[][..], &["publish".to_string()][..]] {
            assert!(
                matches!(
                    validate_skill_package(&pkg, allowed),
                    Err(SkillRegistryError::CapabilityDenied { .. })
                ),
                "publish must be denied even when allowed: {allowed:?}"
            );
        }
        let err = validate_skill_package(&pkg, &["publish".to_string()]).unwrap_err();
        assert!(
            matches!(&err, SkillRegistryError::CapabilityDenied { capability } if capability == "publish"),
            "got: {err:?}"
        );
        // Any other unsupported capability is likewise denied even when
        // the caller supplied it as allowed.
        let shell = package(vec!["shell".to_string()]);
        assert!(matches!(
            validate_skill_package(&shell, &["shell".to_string()]),
            Err(SkillRegistryError::CapabilityDenied { .. })
        ));
        // A supported capability still requires run-policy authorization:
        // denied when not allowed, accepted when allowed.
        let read = package(vec!["project.read".to_string()]);
        assert!(matches!(
            validate_skill_package(&read, &[]),
            Err(SkillRegistryError::CapabilityDenied { .. })
        ));
        assert!(validate_skill_package(&read, &["project.read".to_string()]).is_ok());
    }

    #[tokio::test]
    async fn tuple_key_does_not_alias_distinct_pins() {
        let registry = InMemorySkillRegistry::new();
        let mut a = package(vec![]);
        a.pinned_ref.skill_id = "x@1".to_string();
        a.pinned_ref.version = "2".to_string();
        a.instructions = "A".to_string();
        let a = rehashed(a);
        let mut b = package(vec![]);
        b.pinned_ref.skill_id = "x".to_string();
        b.pinned_ref.version = "1@2".to_string();
        b.instructions = "B".to_string();
        let b = rehashed(b);
        registry.insert(a.clone()).unwrap();
        registry.insert(b.clone()).unwrap();
        assert_eq!(
            registry.resolve(&a.pinned_ref).await.unwrap().instructions,
            "A"
        );
        assert_eq!(
            registry.resolve(&b.pinned_ref).await.unwrap().instructions,
            "B"
        );
    }

    #[tokio::test]
    async fn hash_mismatch_is_rejected_on_insert_and_resolve() {
        let registry = InMemorySkillRegistry::new();
        let mut tampered = package(vec![]);
        tampered.instructions = "Tampered instructions.".to_string();
        // Content changed but the pin hash was not recomputed.
        assert!(matches!(
            registry.insert(tampered),
            Err(SkillRegistryError::HashMismatch { .. })
        ));
        let valid = package(vec![]);
        registry.insert(valid.clone()).unwrap();
        let mut wrong_pin = valid.pinned_ref.clone();
        wrong_pin.content_hash = ContentHash::new("f".repeat(64)).unwrap();
        assert!(matches!(
            registry.resolve(&wrong_pin).await,
            Err(SkillRegistryError::HashMismatch { .. } | SkillRegistryError::NotFound { .. })
        ));
        // Canonical hash changes with normative content.
        let mut changed = valid.clone();
        changed.instructions = "Other instructions.".to_string();
        assert_ne!(
            canonical_skill_content_hash(&changed),
            valid.pinned_ref.content_hash
        );
    }

    #[tokio::test]
    async fn conflicting_duplicate_pin_is_rejected_not_overwritten() {
        let registry = InMemorySkillRegistry::new();
        let original = package(vec![]);
        registry.insert(original.clone()).unwrap();
        // Identical re-insert is idempotent.
        registry.insert(original.clone()).unwrap();
        // Same pin, different content: rejected, original preserved.
        let mut conflicting = original.clone();
        conflicting.instructions = "Conflicting instructions.".to_string();
        assert!(registry.insert(conflicting).is_err());
        let resolved = registry.resolve(&original.pinned_ref).await.unwrap();
        assert_eq!(resolved.instructions, original.instructions);
    }

    #[test]
    fn bad_contract_is_incompatible() {
        let mut pkg = package(vec![]);
        pkg.contract = 99;
        assert!(matches!(
            validate_skill_package(&pkg, &[]),
            Err(SkillRegistryError::IncompatibleContract { .. })
        ));
    }
}
