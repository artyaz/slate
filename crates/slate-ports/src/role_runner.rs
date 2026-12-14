//! `RoleRunner`: typed model roles behind the port, with scoped-context checks.

use crate::artifact_store::{ArtifactStore, ReadAuthorization};
use crate::run_store::{RunScope, RunStore};
use slate_domain::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleKind {
    PitchWriter,
    Critic,
    Director,
    ChunkWriter,
    ArtDepartment,
    PreviewCritic,
}

/// Default-deny tool list. Empty means no tools.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolAllowlist {
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelProfile {
    pub profile_id: String,
    pub provider: String,
    pub model: String,
    pub fallback_profile_ids: Vec<String>,
    pub max_cost: CostEstimate,
}

/// Everything the role may see. Anything not listed must be absent from the request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopedContext {
    pub project_id: ProjectId,
    pub short_id: ShortId,
    pub allowed_refs: Vec<ArtifactRef>,
    pub allowed_skill_refs: Vec<PinnedSkillRef>,
    pub premise: String,
    pub audience: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BriefDirectionInput {
    pub project_id: ProjectId,
    pub premise_ref: ArtifactRef,
    pub audience_ref: ArtifactRef,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineInput {
    pub project_id: ProjectId,
    pub brief_ref: ArtifactRef,
    pub direction_refs: Vec<ArtifactRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChunkScriptInput {
    pub project_id: ProjectId,
    pub outline_ref: ArtifactRef,
    pub chunk_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotPlanInput {
    pub project_id: ProjectId,
    pub chunk_script_ref: ArtifactRef,
    pub shot_subject: SubjectKey,
    pub direction_refs: Vec<ArtifactRef>,
}

/// Closed role-input type: structured variants with explicit pins, no raw bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleInput {
    BriefDirection(BriefDirectionInput),
    Outline(OutlineInput),
    ChunkScript(ChunkScriptInput),
    ShotPlan(ShotPlanInput),
}
impl RoleInput {
    pub fn project_id(&self) -> &ProjectId {
        match self {
            Self::BriefDirection(i) => &i.project_id,
            Self::Outline(i) => &i.project_id,
            Self::ChunkScript(i) => &i.project_id,
            Self::ShotPlan(i) => &i.project_id,
        }
    }
    pub fn referenced_pins(&self) -> Vec<ArtifactRef> {
        match self {
            Self::BriefDirection(i) => vec![i.premise_ref.clone(), i.audience_ref.clone()],
            Self::Outline(i) => {
                let mut pins = vec![i.brief_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            Self::ChunkScript(i) => {
                let mut pins = vec![i.outline_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
            Self::ShotPlan(i) => {
                let mut pins = vec![i.chunk_script_ref.clone()];
                pins.extend(i.direction_refs.iter().cloned());
                pins
            }
        }
    }
}

pub fn validate_scoped_input(
    input: &RoleInput,
    context: &ScopedContext,
) -> Result<(), RoleRunnerError> {
    if input.project_id() != &context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role input project does not match scoped context".into(),
        });
    }
    for pin in input.referenced_pins() {
        if !context.allowed_refs.contains(&pin) {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason: "role input references an artifact outside allowed_refs".into(),
            });
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleRequest {
    pub request_key: RequestKey,
    pub run_id: RunId,
    pub stage: StageId,
    pub subject: SubjectKey,
    pub input_revision: Revision,
    pub role: RoleKind,
    pub skill: PinnedSkillRef,
    pub context: ScopedContext,
    pub allowed_tools: ToolAllowlist,
    pub model_profile: ModelProfile,
    pub input: RoleInput,
    pub cancellation: CancellationToken,
}

/// Scope-binding pre-dispatch check (run scope built only by the store helper).
pub fn validate_scoped_request(
    request: &RoleRequest,
    run_scope: &RunScope,
) -> Result<(), RoleRunnerError> {
    if &request.run_id != run_scope.run_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request run_id does not match authoritative run scope".into(),
        });
    }
    if &request.context.project_id != run_scope.project_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project"
                .into(),
        });
    }
    if &request.context.short_id != run_scope.short_id() {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context short does not match authoritative run scope short"
                .into(),
        });
    }
    validate_scoped_input(&request.input, &request.context)?;
    if !request.context.allowed_skill_refs.contains(&request.skill) {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not authorized in scoped context allowed_skill_refs".into(),
        });
    }
    if !run_scope.pinned_skill_refs().contains(&request.skill) {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not pinned on the authoritative run record".into(),
        });
    }
    Ok(())
}

/// The only supported pre-dispatch entry point: loads the authoritative run
/// record from the store itself, then checks scope, pins, and skill, and
/// verifies every referenced/allowed artifact against the authoritative
/// artifact store. Caller-supplied `allowed_refs` alone never authorizes.
#[allow(async_fn_in_trait)]
pub async fn validate_scoped_request_with_store<S, A>(
    store: &S,
    artifact_store: &A,
    request: &RoleRequest,
) -> Result<(), RoleRunnerError>
where
    S: RunStore + ?Sized,
    A: ArtifactStore + ?Sized,
{
    let record = match store.load_run(&request.run_id).await {
        Ok(record) => record,
        Err(_) => {
            return Err(RoleRunnerError::UnauthorizedContext {
                reason:
                    "authoritative run record for request run_id could not be loaded from RunStore"
                        .into(),
            });
        }
    };
    if record.project_id() != &request.context.project_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context project does not match authoritative run scope project"
                .into(),
        });
    }
    if record.short_id() != &request.context.short_id {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role request context short does not match authoritative run scope short"
                .into(),
        });
    }
    // Authoritative skill pin check (fail closed): the skill must be pinned
    // on the stored RunRecord AND present in caller context. Caller-supplied
    // allowed_skill_refs alone is never sufficient.
    if !record.pinned_skill_refs().contains(&request.skill)
        || !request.context.allowed_skill_refs.contains(&request.skill)
    {
        return Err(RoleRunnerError::UnauthorizedContext {
            reason: "role skill is not pinned on the authoritative run record".into(),
        });
    }
    let run_scope = RunScope::from_loaded_record(&record);
    validate_scoped_request(request, &run_scope)?;
    // Authoritative artifact check: every pin in the input and every ref in
    // allowed_refs must have a verified grant for the run's project.
    let auth = ReadAuthorization {
        project_id: run_scope.project_id().clone(),
        run_id: Some(run_scope.run_id().clone()),
    };
    let mut pins = request.input.referenced_pins();
    for pin in &request.context.allowed_refs {
        if !pins.contains(pin) {
            pins.push(pin.clone());
        }
    }
    for pin in &pins {
        match artifact_store.grant(pin, &auth).await {
            Ok(grant) if grant.hash == pin.hash && &grant.project_id == run_scope.project_id() => {}
            _ => {
                return Err(RoleRunnerError::UnauthorizedContext {
                    reason: "artifact ref lacks an authoritative project grant".into(),
                });
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost: CostEstimate,
    pub provider_job_id: Option<String>,
    pub model_used: String,
}

#[derive(Debug)]
pub enum RoleOutcome<O> {
    Validated {
        output: O,
        usage: RoleUsage,
        transcript_ref: ArtifactRef,
    },
    UnknownOutcome {
        request_key: RequestKey,
        reason: String,
        provider_job_id: Option<String>,
    },
}

#[derive(Debug)]
pub enum RoleRunnerError {
    UnauthorizedContext {
        reason: String,
    },
    Denied {
        tool: Option<String>,
        reason: String,
    },
    SchemaRejected {
        violations: Vec<String>,
        repairable: bool,
    },
    ProviderUnavailable {
        retryable: bool,
        reason: String,
    },
    RateLimited {
        retry_after_hint: Option<String>,
    },
    BudgetExceeded {
        reserved: CostEstimate,
    },
    Cancelled,
    ReconciliationRequired {
        request_key: RequestKey,
    },
}
impl std::fmt::Display for RoleRunnerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnauthorizedContext { reason } => write!(f, "unauthorized context: {reason}"),
            Self::Denied { tool, reason } => write!(f, "denied tool {tool:?}: {reason}"),
            Self::SchemaRejected {
                violations,
                repairable,
            } => {
                write!(
                    f,
                    "schema rejected (repairable={repairable}): {violations:?}"
                )
            }
            Self::ProviderUnavailable { retryable, reason } => {
                write!(f, "provider unavailable (retryable={retryable}): {reason}")
            }
            Self::RateLimited { retry_after_hint } => {
                write!(f, "rate limited (retry_after={retry_after_hint:?})")
            }
            Self::BudgetExceeded { reserved } => {
                write!(
                    f,
                    "budget exceeded: reserved {} {}",
                    reserved.amount_minor.value(),
                    reserved.currency
                )
            }
            Self::Cancelled => write!(f, "role run cancelled"),
            Self::ReconciliationRequired { request_key } => {
                write!(f, "reconciliation required for {request_key}")
            }
        }
    }
}
impl std::error::Error for RoleRunnerError {}

#[allow(async_fn_in_trait)]
pub trait RoleRunner<O>: Send + Sync
where
    O: Send + std::fmt::Debug,
{
    async fn run_role(&self, request: RoleRequest) -> Result<RoleOutcome<O>, RoleRunnerError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_store::{RunRecord, RunScope};

    fn request_for(short_id: &str) -> (RunRecord, RoleRequest) {
        let project = ProjectId::new("proj-1".to_string()).unwrap();
        let run_id = RunId::new("run-a".to_string()).unwrap();
        let skill = PinnedSkillRef {
            skill_id: "director".to_string(),
            version: "1".to_string(),
            content_hash: ContentHash::new("a".repeat(64)).unwrap(),
        };
        let record = RunRecord::new(
            run_id.clone(),
            project.clone(),
            ShortId::new("short-a".to_string()).unwrap(),
            Revision::new(1),
            Revision::new(1),
            Revision::new(0),
            StageStatus::Pending,
            RunLifecycle::Active,
            vec![skill.clone()],
        );
        let premise_ref = ArtifactRef {
            hash: ContentHash::new("b".repeat(64)).unwrap(),
            size_bytes: 3,
            media_type: "text/plain".to_string(),
            producing_stage: StageId::new("smoke".to_string()).unwrap(),
        };
        let request = RoleRequest {
            request_key: RequestKey::new("k1".to_string()).unwrap(),
            run_id,
            stage: StageId::new("smoke".to_string()).unwrap(),
            subject: SubjectKey::new("subj".to_string()).unwrap(),
            input_revision: Revision::new(1),
            role: RoleKind::Director,
            skill: skill.clone(),
            context: ScopedContext {
                project_id: project,
                short_id: ShortId::new(short_id.to_string()).unwrap(),
                allowed_refs: vec![premise_ref.clone()],
                allowed_skill_refs: vec![skill],
                premise: "p".to_string(),
                audience: "a".to_string(),
            },
            allowed_tools: ToolAllowlist { tools: vec![] },
            model_profile: ModelProfile {
                profile_id: "p".to_string(),
                provider: "offline".to_string(),
                model: "m".to_string(),
                fallback_profile_ids: vec![],
                max_cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: "USD".to_string(),
                },
            },
            input: RoleInput::Outline(OutlineInput {
                project_id: ProjectId::new("proj-1".to_string()).unwrap(),
                brief_ref: premise_ref,
                direction_refs: vec![],
            }),
            cancellation: CancellationToken::new(),
        };
        (record, request)
    }

    #[test]
    fn mismatched_short_id_is_unauthorized() {
        let (record, request) = request_for("short-b");
        let scope = RunScope::from_loaded_record(&record);
        assert_eq!(scope.short_id().as_str(), "short-a");
        let err = validate_scoped_request(&request, &scope).unwrap_err();
        assert!(
            matches!(err, RoleRunnerError::UnauthorizedContext { .. }),
            "got: {err:?}"
        );
        // Positive control: the run's own short passes.
        let (record, request) = request_for("short-a");
        let scope = RunScope::from_loaded_record(&record);
        validate_scoped_request(&request, &scope).unwrap();
    }
}
