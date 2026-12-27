//! Dependency injection: the only place concrete adapters meet the workflow.
//!
//! Offline mode wires the recorded role runner and offline media adapters and
//! never requires live credentials. Live-capped mode is validated by config
//! but not executed in this bootstrap slice.

use crate::config::{Config, RunMode};
use slate_agents::{
    OfflineRecordedRoleRunner, OpenAiCompatibleConfig, OpenAiCompatibleLlm, PapercraftStudio,
    TokenPricing,
};
use slate_domain::*;
use slate_media::{OfflineMediaAdapters, PapercraftRenderer};
use slate_ports::*;
use slate_storage::{sha256_hex, LocalArtifactStore, LocalRunStore};
use slate_workflow::{smoke_request_key_for_premise, SmokeOutput, SmokeRequest};
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug)]
pub enum WiringError {
    Message(String),
    ArtifactStore(ArtifactStoreError),
    RunStore(slate_ports::RunStoreError),
    Domain(DomainError),
}
impl std::fmt::Display for WiringError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(m) => write!(f, "{m}"),
            Self::ArtifactStore(e) => write!(f, "{e}"),
            Self::RunStore(e) => write!(f, "{e}"),
            Self::Domain(e) => write!(f, "{e}"),
        }
    }
}
impl std::error::Error for WiringError {}
impl From<ArtifactStoreError> for WiringError {
    fn from(e: ArtifactStoreError) -> Self {
        Self::ArtifactStore(e)
    }
}
impl From<slate_ports::RunStoreError> for WiringError {
    fn from(e: slate_ports::RunStoreError) -> Self {
        Self::RunStore(e)
    }
}
impl From<DomainError> for WiringError {
    fn from(e: DomainError) -> Self {
        Self::Domain(e)
    }
}

/// Fixed smoke identity for the offline rehearsal.
pub fn smoke_request() -> Result<SmokeRequest, DomainError> {
    Ok(SmokeRequest {
        run_id: RunId::new("run-smoke-1".to_string())?,
        project_id: ProjectId::new("proj-smoke".to_string())?,
        short_id: ShortId::new("short-smoke".to_string())?,
        skill: PinnedSkillRef {
            skill_id: "slate.creative-director".to_string(),
            version: "1.0.0".to_string(),
            content_hash: ContentHash::new(sha256_hex(b"creative-director-1.0.0"))?,
        },
        premise: b"The Last Drop: a blue bead lands in a basin and a flower opens.".to_vec(),
    })
}

/// Concrete adapters wired for one run mode.
pub struct Services {
    pub run_store: LocalRunStore,
    pub artifacts: LocalArtifactStore,
    pub roles: OfflineRecordedRoleRunner<LocalRunStore, LocalArtifactStore, SmokeOutput>,
    #[allow(dead_code)]
    pub media: OfflineMediaAdapters,
}

/// Build the offline services for `config`.
///
/// The recorded transcript is stored as a real artifact first, so the
/// workflow's `ArtifactStore::verify` checks a genuine blob and hash.
#[allow(clippy::result_large_err)]
pub async fn wire_offline(config: &Config) -> Result<Services, WiringError> {
    match config.run_mode {
        RunMode::Offline => {}
        RunMode::LiveCapped => {
            // Config already proved a credential exists; never print it.
            let credential_note = if config.has_provider_api_key() {
                "credential present"
            } else {
                "credential absent"
            };
            return Err(WiringError::Message(format!(
                "{} mode is not wired in the SLA-35 bootstrap ({credential_note}); \
                 run with SLATE_RUN_MODE=offline for the smoke rehearsal",
                config.run_mode.as_str()
            )));
        }
    }
    std::fs::create_dir_all(&config.storage_dir)
        .map_err(|e| WiringError::Message(format!("creating storage directory failed: {e}")))?;
    let run_store = LocalRunStore::open(&config.database_path)?;
    let artifacts = LocalArtifactStore::new(&config.artifacts_dir)?;

    let request = smoke_request()?;
    let transcript_ref = artifacts
        .put(PutArtifact {
            content: b"offline-smoke-transcript".to_vec(),
            media_type: "application/json".to_string(),
            grant: NewArtifactGrant {
                project_id: request.project_id.clone(),
                run_id: Some(request.run_id.clone()),
                producing_stage: StageId::new("smoke-outline".to_string())?,
            },
        })
        .await?;

    let premise_hash = ContentHash::new(sha256_hex(&request.premise))?;
    let request_key = smoke_request_key_for_premise(&request.run_id, &premise_hash)?;
    let roles = OfflineRecordedRoleRunner::new(run_store.clone(), artifacts.clone()).with_scripted(
        &request_key,
        SmokeOutput {
            title: "The Last Drop".to_string(),
            ordered_beat_ids: vec![
                "beat-1".to_string(),
                "beat-2".to_string(),
                "beat-3".to_string(),
            ],
            frame_count: 360,
        },
        transcript_ref,
    );

    Ok(Services {
        run_store,
        artifacts,
        roles,
        media: OfflineMediaAdapters::new(),
    })
}

/// Construct a validated OpenAI-compatible LLM client from `config` (using
/// `model_override` when a sub-agent overrides the default model).
#[allow(clippy::result_large_err)]
pub fn wire_openai_llm(
    config: &Config,
    model_override: Option<&str>,
) -> Result<Arc<OpenAiCompatibleLlm>, WiringError> {
    if config.run_mode != RunMode::LiveCapped {
        return Err(WiringError::Message(
            "OpenAI-compatible AI calls require SLATE_RUN_MODE=live-capped \
             (set SLATE_PROVIDER_ENDPOINT, SLATE_PROVIDER_MODEL, and \
             SLATE_PROVIDER_API_KEY for remote HTTPS endpoints)"
                .to_string(),
        ));
    }
    let model = model_override.unwrap_or(&config.provider_model);
    let mut openai_cfg = OpenAiCompatibleConfig::new(&config.provider_endpoint, model)
        .with_timeout(Duration::from_secs(config.provider_timeout_secs))
        .with_pricing(TokenPricing::free_offline());
    if let Some(key) = config.provider_api_key() {
        openai_cfg = openai_cfg
            .with_api_key(key)
            .with_api_key_env("SLATE_PROVIDER_API_KEY");
    }
    let llm = OpenAiCompatibleLlm::new(openai_cfg).map_err(|e| {
        WiringError::Message(format!("OpenAI-compatible endpoint config error: {e}"))
    })?;
    Ok(Arc::new(llm))
}

/// Wire the multi-agent [`PapercraftStudio`] (Designer, Builder, Critic, and
/// Scene Director sub-agents) against the configured OpenAI-compatible
/// endpoint, honoring any per-subagent model overrides in `config`.
#[allow(clippy::result_large_err)]
pub fn wire_papercraft_studio(config: &Config) -> Result<PapercraftStudio, WiringError> {
    let builder_llm = wire_openai_llm(config, None)?;
    let designer_llm = match config.designer_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    let critic_llm = match config.critic_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    let scene_llm = match config.scene_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    let character_designer_llm = match config.character_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    let facial_acting_llm = match config.facial_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    let choreography_llm = match config.choreography_model.as_deref() {
        Some(m) => wire_openai_llm(config, Some(m))?,
        None => builder_llm.clone(),
    };
    Ok(PapercraftStudio {
        designer_llm,
        builder_llm,
        critic_llm,
        scene_llm,
        character_designer_llm,
        facial_acting_llm,
        choreography_llm,
    })
}

/// Wire the native Rust Papercraft 3D renderer (replaces Blender).
pub fn wire_papercraft_renderer() -> PapercraftRenderer {
    PapercraftRenderer::new()
}
