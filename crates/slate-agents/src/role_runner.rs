//! Offline recorded role runner.
//!
//! Strictly enforces `validate_scoped_request_with_store` and the
//! default-deny tool policy before returning any scripted output. It makes
//! zero paid calls and needs zero credentials: outputs come from recorded
//! transcripts keyed by `RequestKey`.

use crate::policy::enforce_default_deny;
use slate_domain::*;
use slate_ports::*;
use std::collections::HashMap;
use std::fmt::Debug;

/// Recorded-transcript `RoleRunner` generic over run/artifact stores and output type.
#[derive(Clone, Debug)]
pub struct OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    store: S,
    artifacts: A,
    scripted: HashMap<String, (O, ArtifactRef)>,
    allowed_tools: Vec<String>,
    calls: std::sync::Arc<std::sync::Mutex<Vec<RequestKey>>>,
}

impl<S, A, O> OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    pub fn new(store: S, artifacts: A) -> Self {
        Self {
            store,
            artifacts,
            scripted: HashMap::new(),
            allowed_tools: Vec::new(),
            calls: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    pub fn with_allowed_tools(mut self, tools: Vec<String>) -> Self {
        self.allowed_tools = tools;
        self
    }

    /// Record one scripted outcome for an exact request key.
    pub fn with_scripted(
        mut self,
        request_key: &RequestKey,
        output: O,
        transcript_ref: ArtifactRef,
    ) -> Self {
        self.scripted
            .insert(request_key.as_str().to_string(), (output, transcript_ref));
        self
    }

    /// Recorded request keys accepted so far (for tests and audit).
    pub fn accepted_request_keys(&self) -> Vec<RequestKey> {
        self.calls.lock().map(|c| c.clone()).unwrap_or_default()
    }

    pub fn store(&self) -> &S {
        &self.store
    }
    pub fn artifacts(&self) -> &A {
        &self.artifacts
    }
}

#[allow(async_fn_in_trait)]
impl<S, A, O> RoleRunner<O> for OfflineRecordedRoleRunner<S, A, O>
where
    S: RunStore,
    A: ArtifactStore,
    O: Send + Sync + Debug + Clone,
{
    async fn run_role(&self, request: RoleRequest) -> Result<RoleOutcome<O>, RoleRunnerError> {
        if request.cancellation.is_cancelled() {
            return Err(RoleRunnerError::Cancelled);
        }
        // Containment first: authoritative run record from the store itself,
        // closed RoleInput pins, and skill authorization. Fails closed with
        // zero skill resolutions, zero provider calls, zero tool handlers.
        validate_scoped_request_with_store(&self.store, &self.artifacts, &request).await?;
        enforce_default_deny(&self.allowed_tools, &request.allowed_tools)?;

        let Some((output, transcript_ref)) =
            self.scripted.get(request.request_key.as_str()).cloned()
        else {
            return Err(RoleRunnerError::ProviderUnavailable {
                retryable: false,
                reason: "no recorded transcript for this request key (offline runner)".to_string(),
            });
        };
        if let Ok(mut calls) = self.calls.lock() {
            calls.push(request.request_key.clone());
        }
        Ok(RoleOutcome::Validated {
            output,
            usage: RoleUsage {
                input_tokens: 0,
                output_tokens: 0,
                cost: CostEstimate {
                    amount_minor: MinorUnits::new(0),
                    currency: request.model_profile.max_cost.currency.clone(),
                },
                provider_job_id: None,
                model_used: "offline-recorded".to_string(),
            },
            transcript_ref,
        })
    }
}
