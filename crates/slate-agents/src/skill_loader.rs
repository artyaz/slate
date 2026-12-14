//! Pinned skill package validation and an in-memory registry.

use slate_domain::{ContentHash, PinnedSkillRef};
use slate_ports::{SkillPackage, SkillRegistry, SkillRegistryError};
use std::collections::HashMap;
use std::sync::Mutex;

/// Supported skill contract versions for this runtime.
pub const SUPPORTED_CONTRACTS: [u32; 1] = [1];

/// Validate a package against contract version and run-policy capabilities.
/// Unsupported capabilities (for example `publish` when not allowed) are
/// denied; there is no fallback to unvalidated instructions.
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
    pub fn insert(&self, package: SkillPackage) {
        let key = skill_key(&package.pinned_ref);
        if let Ok(mut map) = self.packages.lock() {
            map.insert(key, package);
        }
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
        SkillPackage {
            pinned_ref: PinnedSkillRef {
                skill_id: "slate.creative-director".to_string(),
                version: "1.0.0".to_string(),
                content_hash: ContentHash::new("a".repeat(64)).unwrap(),
            },
            contract: 1,
            requires_capabilities: capabilities,
            instructions: "Translate the premise.".to_string(),
            input_schema: "{}".to_string(),
            output_schema: "{}".to_string(),
            examples: vec!["story".to_string()],
            evaluations: vec!["story-visible-payoff".to_string()],
        }
    }

    #[test]
    fn publish_capability_is_denied_unless_allowed() {
        let pkg = package(vec!["publish".to_string()]);
        assert!(matches!(
            validate_skill_package(&pkg, &[]),
            Err(SkillRegistryError::CapabilityDenied { .. })
        ));
        assert!(validate_skill_package(&pkg, &["publish".to_string()]).is_ok());
    }

    #[tokio::test]
    async fn tuple_key_does_not_alias_distinct_pins() {
        let registry = InMemorySkillRegistry::new();
        let mut a = package(vec![]);
        a.pinned_ref = PinnedSkillRef {
            skill_id: "x@1".to_string(),
            version: "2".to_string(),
            content_hash: ContentHash::new("a".repeat(64)).unwrap(),
        };
        a.instructions = "A".to_string();
        let mut b = package(vec![]);
        b.pinned_ref = PinnedSkillRef {
            skill_id: "x".to_string(),
            version: "1@2".to_string(),
            content_hash: ContentHash::new("a".repeat(64)).unwrap(),
        };
        b.instructions = "B".to_string();
        registry.insert(a.clone());
        registry.insert(b.clone());
        assert_eq!(
            registry.resolve(&a.pinned_ref).await.unwrap().instructions,
            "A"
        );
        assert_eq!(
            registry.resolve(&b.pinned_ref).await.unwrap().instructions,
            "B"
        );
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
