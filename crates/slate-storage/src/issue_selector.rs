//! Deterministic, fail-closed selection of ready executable Linear issues.
//!
//! The selector composes with [`super::work_claims::WorkClaimStore`]: live
//! (active, non-expired at `now_ms`) claims exclude an issue and may add a
//! path-conflict reason, while a [`SelectionResult`] converts a ready issue
//! into an [`EligibilitySnapshot`] that `try_acquire_claim` accepts and an
//! excluded issue into one it rejects. Expired claims never block, so a lost
//! worker's issue becomes reclaimable again once its lease lapses.
//!
//! Fail-closed rules, each recorded as an [`IneligibilityReason`] (a single
//! excluded issue carries every reason that applies, in a fixed order):
//! organizational parents (flagged, or referenced as a parent by another
//! issue in the project), review handoffs (`InReview` or flagged), statuses
//! outside the ready queue, active claims (store or external set), unresolved
//! blockers (unknown, not `Done`, or `Canceled` without an explicit
//! [`ReconciledPrerequisite`]), and missing or invalid work-packet fields.

use crate::work_claims::{
    EligibilitySnapshot, PathScope, WorkClaimError, WorkClaimRequest, WorkClaimStore,
};
use std::collections::{BTreeMap, BTreeSet};

/// Linear workflow status of one issue.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinearIssueStatus {
    Backlog,
    Todo,
    InProgress,
    InReview,
    Done,
    Canceled,
}

impl LinearIssueStatus {
    /// Only `Backlog` and `Todo` may be newly dispatched. `InProgress`,
    /// `InReview` (a review handoff), `Done`, and `Canceled` never are.
    pub fn is_ready_queue_state(self) -> bool {
        matches!(self, Self::Backlog | Self::Todo)
    }
}

impl std::fmt::Display for LinearIssueStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::Backlog => "Backlog",
            Self::Todo => "Todo",
            Self::InProgress => "InProgress",
            Self::InReview => "InReview",
            Self::Done => "Done",
            Self::Canceled => "Canceled",
        };
        write!(f, "{text}")
    }
}

/// Required work-packet fields for dispatch (see `docs/specs/work-packet.md`):
/// a non-empty single-line `work_type` identifier, at least one acceptance
/// criterion, a valid non-empty `allowed_paths` allowlist, a non-empty
/// single-line `role` identifier, and at least one verification command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkPacketFields {
    pub work_type: String,
    pub acceptance_criteria: Vec<String>,
    pub allowed_paths: Vec<String>,
    pub role: String,
    pub verification_commands: Vec<String>,
}

impl WorkPacketFields {
    pub fn new(
        work_type: impl Into<String>,
        acceptance_criteria: Vec<String>,
        allowed_paths: Vec<String>,
        role: impl Into<String>,
        verification_commands: Vec<String>,
    ) -> Self {
        Self {
            work_type: work_type.into(),
            acceptance_criteria,
            allowed_paths,
            role: role.into(),
            verification_commands,
        }
    }

    /// Names of every missing or invalid required field, in fixed order.
    pub fn missing_or_invalid_fields(&self) -> Vec<String> {
        let mut out = Vec::new();
        if !is_valid_identifier(&self.work_type) {
            out.push("work_type".to_string());
        }
        if !is_valid_text_list(&self.acceptance_criteria) {
            out.push("acceptance_criteria".to_string());
        }
        if !is_valid_allowed_paths(&self.allowed_paths) {
            out.push("allowed_paths".to_string());
        }
        if !is_valid_identifier(&self.role) {
            out.push("role".to_string());
        }
        if !is_valid_text_list(&self.verification_commands) {
            out.push("verification_commands".to_string());
        }
        out
    }

    pub fn is_valid(&self) -> bool {
        self.missing_or_invalid_fields().is_empty()
    }

    /// Normalized `PathScope`s for `allowed_paths`; empty when invalid.
    pub fn path_scopes(&self) -> Vec<PathScope> {
        self.allowed_paths
            .iter()
            .filter_map(|p| PathScope::new(p).ok())
            .collect()
    }
}

fn has_forbidden_separator(text: &str) -> bool {
    text.contains('\0') || text.contains('\u{2028}') || text.contains('\u{2029}')
}

fn is_single_line(text: &str) -> bool {
    !has_forbidden_separator(text) && !text.chars().any(|c| c.is_control())
}

fn is_valid_identifier(text: &str) -> bool {
    !text.is_empty()
        && text == text.trim()
        && !text.chars().any(|c| c.is_control() || c.is_whitespace())
        && !has_forbidden_separator(text)
}

fn is_valid_text_list(entries: &[String]) -> bool {
    !entries.is_empty()
        && entries
            .iter()
            .all(|e| !e.trim().is_empty() && e == e.trim() && is_single_line(e))
        && entries.iter().collect::<BTreeSet<_>>().len() == entries.len()
}

fn is_valid_allowed_path(raw: &str) -> bool {
    if raw.is_empty() || raw.trim().is_empty() || raw != raw.trim() {
        return false;
    }
    // Windows drive prefix (`C:/...` or `C:...`) escapes the repo-relative
    // literal-path contract even though a segment check would pass it.
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    // `PathScope` rejects absolute paths, backslashes, globs, whitespace,
    // line separators, empty segments, and `.` / `..` segments.
    PathScope::new(raw).is_ok()
}

fn is_valid_allowed_paths(paths: &[String]) -> bool {
    !paths.is_empty() && paths.iter().all(|p| is_valid_allowed_path(p)) && {
        let normalized: BTreeSet<String> = paths
            .iter()
            .filter_map(|p| PathScope::new(p).ok())
            .map(|s| s.normalized().to_string())
            .collect();
        normalized.len() == paths.len()
    }
}

/// One node of a Linear project issue graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinearIssueNode {
    pub issue_id: String,
    pub project_id: String,
    pub title: String,
    pub status: LinearIssueStatus,
    pub parent_id: Option<String>,
    /// Explicit category / epic / organizational-parent marking. An issue
    /// referenced as `parent_id` by another project issue is treated as an
    /// organizational parent even when this flag is false.
    pub is_organizational_parent: bool,
    /// Explicit review-handoff marking; `InReview` status also counts.
    pub is_review_handoff: bool,
    /// Incoming blocker issue IDs.
    pub blocked_by: BTreeSet<String>,
    pub work_packet: Option<WorkPacketFields>,
}

impl LinearIssueNode {
    pub fn new(
        issue_id: impl Into<String>,
        project_id: impl Into<String>,
        title: impl Into<String>,
        status: LinearIssueStatus,
    ) -> Self {
        Self {
            issue_id: issue_id.into(),
            project_id: project_id.into(),
            title: title.into(),
            status,
            parent_id: None,
            is_organizational_parent: false,
            is_review_handoff: false,
            blocked_by: BTreeSet::new(),
            work_packet: None,
        }
    }

    /// A leaf issue in `Todo` with no blockers and no work packet yet.
    pub fn todo(issue_id: impl Into<String>, project_id: impl Into<String>) -> Self {
        Self::new(issue_id, project_id, "", LinearIssueStatus::Todo)
    }

    pub fn with_parent_id(mut self, parent_id: impl Into<String>) -> Self {
        self.parent_id = Some(parent_id.into());
        self
    }

    pub fn with_work_packet(mut self, work_packet: WorkPacketFields) -> Self {
        self.work_packet = Some(work_packet);
        self
    }

    pub fn with_blocked_by(
        mut self,
        blockers: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.blocked_by = blockers.into_iter().map(Into::into).collect();
        self
    }

    pub fn mark_organizational_parent(mut self) -> Self {
        self.is_organizational_parent = true;
        self
    }

    pub fn mark_review_handoff(mut self) -> Self {
        self.is_review_handoff = true;
        self
    }
}

impl Default for LinearIssueNode {
    fn default() -> Self {
        Self::new("", "", "", LinearIssueStatus::Backlog)
    }
}

/// Explicit operator reconciliation of one prerequisite: an issue that is
/// blocked by a `Canceled` issue may proceed only when a record exists for
/// the exact `(issue_id, blocker_id)` pair with a non-empty reconciler and
/// reason. A blank or malformed record does not reconcile anything.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReconciledPrerequisite {
    pub issue_id: String,
    pub blocker_id: String,
    pub reconciled_by: String,
    pub reason: String,
}

impl ReconciledPrerequisite {
    pub fn new(
        issue_id: impl Into<String>,
        blocker_id: impl Into<String>,
        reconciled_by: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            issue_id: issue_id.into(),
            blocker_id: blocker_id.into(),
            reconciled_by: reconciled_by.into(),
            reason: reason.into(),
        }
    }

    pub fn is_valid(&self) -> bool {
        is_valid_identifier(&self.issue_id)
            && is_valid_identifier(&self.blocker_id)
            && !self.reconciled_by.trim().is_empty()
            && is_single_line(self.reconciled_by.as_str())
            && !self.reason.trim().is_empty()
            && is_single_line(self.reason.as_str())
    }
}

/// A snapshot of one Linear project's issues plus its reconciliations and
/// any claims held outside the local [`WorkClaimStore`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinearProjectSnapshot {
    pub project_id: String,
    pub issues: Vec<LinearIssueNode>,
    pub reconciled_prerequisites: Vec<ReconciledPrerequisite>,
    /// Issue IDs under an active claim owned elsewhere.
    pub external_active_claim_ids: BTreeSet<String>,
}

impl LinearProjectSnapshot {
    pub fn new(project_id: impl Into<String>, issues: Vec<LinearIssueNode>) -> Self {
        Self {
            project_id: project_id.into(),
            issues,
            reconciled_prerequisites: Vec::new(),
            external_active_claim_ids: BTreeSet::new(),
        }
    }

    pub fn with_reconciled_prerequisite(mut self, prerequisite: ReconciledPrerequisite) -> Self {
        self.reconciled_prerequisites.push(prerequisite);
        self
    }

    pub fn with_external_active_claims(
        mut self,
        issue_ids: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.external_active_claim_ids = issue_ids.into_iter().map(Into::into).collect();
        self
    }

    /// Equivalent to the free [`select_ready_issues`] function.
    pub fn select_ready_issues(
        &self,
        project_id: &str,
        claims: Option<&WorkClaimStore>,
        now_ms: u64,
    ) -> Result<SelectionResult, IssueSelectorError> {
        select_ready_issues(self, project_id, claims, now_ms)
    }
}

/// One concrete reason an issue was excluded from selection.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum IneligibilityReason {
    /// Flagged as a category / epic, or referenced as a parent by another
    /// issue in the project snapshot.
    OrganizationalParent,
    /// `InReview` status, or explicitly flagged as a review handoff.
    ReviewHandoff,
    /// `InProgress`, `Done`, or `Canceled` (not `Backlog` / `Todo`).
    NotInReadyStatus { status: LinearIssueStatus },
    /// A live claim exists in the `WorkClaimStore` or the external set.
    ActiveClaimExists,
    /// An incoming blocker whose status is not `Done`.
    UnresolvedBlocker {
        blocker_id: String,
        blocker_status: LinearIssueStatus,
    },
    /// A `Canceled` blocker with no explicit reconciliation record.
    CanceledBlockerUnreconciled { blocker_id: String },
    /// A blocker ID absent from the project snapshot.
    UnknownBlocker { blocker_id: String },
    /// A required work-packet field is missing or invalid; `field` is one
    /// of `work_type`, `acceptance_criteria`, `allowed_paths`, `role`, or
    /// `verification_commands`.
    MissingWorkPacketField { field: String },
    /// The issue's allowed paths overlap a live claim on another issue.
    PathConflictWithActiveClaim {
        conflicting_issue_id: String,
        conflicting_path: String,
    },
    /// The issue belongs to a different project than the selected one.
    CrossProject { project_id: String },
}

impl std::fmt::Display for IneligibilityReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OrganizationalParent => write!(f, "organizational parent"),
            Self::ReviewHandoff => write!(f, "review handoff"),
            Self::NotInReadyStatus { status } => {
                write!(f, "not in a ready status ({status})")
            }
            Self::ActiveClaimExists => write!(f, "active claim exists"),
            Self::UnresolvedBlocker {
                blocker_id,
                blocker_status,
            } => write!(f, "unresolved blocker {blocker_id} ({blocker_status})"),
            Self::CanceledBlockerUnreconciled { blocker_id } => {
                write!(f, "canceled blocker {blocker_id} is not reconciled")
            }
            Self::UnknownBlocker { blocker_id } => {
                write!(f, "unknown blocker {blocker_id}")
            }
            Self::MissingWorkPacketField { field } => {
                write!(f, "missing or invalid work packet field: {field}")
            }
            Self::PathConflictWithActiveClaim {
                conflicting_issue_id,
                conflicting_path,
            } => write!(
                f,
                "path {conflicting_path} conflicts with active claim on {conflicting_issue_id}"
            ),
            Self::CrossProject { project_id } => {
                write!(f, "issue belongs to project {project_id}")
            }
        }
    }
}

/// Errors from issue selection. Per-issue ineligibility is reported in the
/// [`SelectionResult`], not as an error; this covers ambiguous input and
/// claim-store failures, both of which fail closed.
#[derive(Debug)]
pub enum IssueSelectorError {
    InvalidInput { reason: String },
    WorkClaim { reason: String },
}

impl std::fmt::Display for IssueSelectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidInput { reason } => write!(f, "invalid selector input: {reason}"),
            Self::WorkClaim { reason } => write!(f, "work-claim lookup failed: {reason}"),
        }
    }
}
impl std::error::Error for IssueSelectorError {}
impl From<WorkClaimError> for IssueSelectorError {
    fn from(err: WorkClaimError) -> Self {
        Self::WorkClaim {
            reason: err.to_string(),
        }
    }
}

fn invalid(reason: impl std::fmt::Display) -> IssueSelectorError {
    IssueSelectorError::InvalidInput {
        reason: reason.to_string(),
    }
}

/// Per-issue eligibility verdict: eligible, or every reason it is not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IssueEligibilityReport {
    pub issue_id: String,
    pub is_eligible: bool,
    pub reasons: Vec<IneligibilityReason>,
}

impl IssueEligibilityReport {
    pub fn to_eligibility_snapshot(&self) -> EligibilitySnapshot {
        snapshot_from_reasons(&self.issue_id, &self.reasons)
    }
}

fn snapshot_from_reasons(issue_id: &str, reasons: &[IneligibilityReason]) -> EligibilitySnapshot {
    use IneligibilityReason as R;
    let has = |pred: &dyn Fn(&R) -> bool| reasons.iter().any(pred);
    EligibilitySnapshot {
        issue_id: issue_id.to_string(),
        is_ready: !has(&|r| {
            matches!(
                r,
                R::NotInReadyStatus { .. }
                    | R::ReviewHandoff
                    | R::ActiveClaimExists
                    | R::PathConflictWithActiveClaim { .. }
                    | R::CrossProject { .. }
            )
        }),
        blockers_resolved: !has(&|r| {
            matches!(
                r,
                R::UnresolvedBlocker { .. }
                    | R::CanceledBlockerUnreconciled { .. }
                    | R::UnknownBlocker { .. }
            )
        }),
        is_leaf: !reasons.contains(&R::OrganizationalParent),
        packet_valid: !has(&|r| matches!(r, R::MissingWorkPacketField { .. })),
    }
}

/// An issue that passed every eligibility rule.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyIssue {
    pub issue_id: String,
    pub project_id: String,
    pub title: String,
    pub status: LinearIssueStatus,
    pub work_packet: WorkPacketFields,
}

impl ReadyIssue {
    pub fn allowed_paths(&self) -> &[String] {
        &self.work_packet.allowed_paths
    }

    pub fn path_scopes(&self) -> Vec<PathScope> {
        self.work_packet.path_scopes()
    }

    /// Snapshot that `WorkClaimStore::try_acquire_claim` accepts.
    pub fn to_eligibility_snapshot(&self) -> EligibilitySnapshot {
        EligibilitySnapshot::eligible(self.issue_id.clone())
    }

    /// A claim request for this issue over its allowed paths.
    pub fn claim_request(
        &self,
        owner_id: impl Into<String>,
        attempt_id: impl Into<String>,
        ttl_ms: u64,
    ) -> Result<WorkClaimRequest, WorkClaimError> {
        WorkClaimRequest::new(
            self.issue_id.clone(),
            owner_id,
            attempt_id,
            self.work_packet.allowed_paths.clone(),
            ttl_ms,
        )
    }
}

/// A non-selected issue with every reason it was excluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExcludedIssue {
    pub issue_id: String,
    pub reasons: Vec<IneligibilityReason>,
}

impl ExcludedIssue {
    pub fn report(&self) -> IssueEligibilityReport {
        IssueEligibilityReport {
            issue_id: self.issue_id.clone(),
            is_eligible: false,
            reasons: self.reasons.clone(),
        }
    }

    pub fn to_eligibility_snapshot(&self) -> EligibilitySnapshot {
        self.report().to_eligibility_snapshot()
    }
}

/// Deterministic selection outcome: ready issues sorted by issue ID, and
/// every other snapshot issue (including cross-project ones) excluded with
/// its reasons, also sorted by issue ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionResult {
    pub ready: Vec<ReadyIssue>,
    pub excluded: Vec<ExcludedIssue>,
}

impl SelectionResult {
    pub fn ready_issue_ids(&self) -> Vec<&str> {
        self.ready.iter().map(|i| i.issue_id.as_str()).collect()
    }

    pub fn is_ready(&self, issue_id: &str) -> bool {
        self.ready.iter().any(|i| i.issue_id == issue_id)
    }

    pub fn ready_issue(&self, issue_id: &str) -> Option<&ReadyIssue> {
        self.ready.iter().find(|i| i.issue_id == issue_id)
    }

    pub fn excluded_issue(&self, issue_id: &str) -> Option<&ExcludedIssue> {
        self.excluded.iter().find(|i| i.issue_id == issue_id)
    }

    /// Full per-issue report; `None` for an issue absent from the snapshot.
    pub fn report_for(&self, issue_id: &str) -> Option<IssueEligibilityReport> {
        if let Some(ready) = self.ready_issue(issue_id) {
            return Some(IssueEligibilityReport {
                issue_id: ready.issue_id.clone(),
                is_eligible: true,
                reasons: Vec::new(),
            });
        }
        self.excluded_issue(issue_id).map(ExcludedIssue::report)
    }

    /// Bridge into `WorkClaimStore::try_acquire_claim`: a ready issue maps
    /// to a fully eligible snapshot, an excluded issue to one failing on
    /// exactly its recorded reasons, and an unknown issue to an all-false
    /// snapshot (fail closed).
    pub fn to_eligibility_snapshot(&self, issue_id: &str) -> EligibilitySnapshot {
        if let Some(ready) = self.ready_issue(issue_id) {
            return ready.to_eligibility_snapshot();
        }
        if let Some(excluded) = self.excluded_issue(issue_id) {
            return excluded.to_eligibility_snapshot();
        }
        EligibilitySnapshot {
            issue_id: issue_id.to_string(),
            is_ready: false,
            blockers_resolved: false,
            is_leaf: false,
            packet_valid: false,
        }
    }
}

/// Select the ready executable issues of `project_id` from `snapshot`.
///
/// Every issue is evaluated and reported: `ready` holds sorted issues with
/// no ineligibility reasons, `excluded` holds every other issue with all
/// reasons that apply. Cross-project issues are excluded with
/// `CrossProject` and never selected. When `claims` is given, a live
/// (active and non-expired at `now_ms`) claim excludes its issue, and a
/// candidate whose allowed paths overlap a live claim on another issue
/// gains `PathConflictWithActiveClaim`; expired claims do neither. A
/// `Canceled` blocker stays unresolved until a valid
/// [`ReconciledPrerequisite`] names the exact `(issue_id, blocker_id)` pair.
pub fn select_ready_issues(
    snapshot: &LinearProjectSnapshot,
    project_id: &str,
    claims: Option<&WorkClaimStore>,
    now_ms: u64,
) -> Result<SelectionResult, IssueSelectorError> {
    if project_id.is_empty() || project_id.trim().is_empty() {
        return Err(invalid("project_id must not be empty"));
    }
    if !snapshot.project_id.is_empty() && snapshot.project_id != project_id {
        return Err(invalid(format!(
            "snapshot project {} does not match selected project {project_id}",
            snapshot.project_id
        )));
    }

    // Ambiguous graphs fail closed: blank or duplicate issue IDs are an
    // input error, not a per-issue exclusion.
    let mut by_id: BTreeMap<&str, &LinearIssueNode> = BTreeMap::new();
    for issue in &snapshot.issues {
        if issue.issue_id.trim().is_empty() {
            return Err(invalid("issue_id must not be empty"));
        }
        if by_id.insert(issue.issue_id.as_str(), issue).is_some() {
            return Err(invalid(format!(
                "duplicate issue_id in snapshot: {}",
                issue.issue_id
            )));
        }
    }

    // Parents within the selected project only.
    let parent_ids: BTreeSet<&str> = snapshot
        .issues
        .iter()
        .filter(|i| i.project_id == project_id)
        .filter_map(|i| i.parent_id.as_deref())
        .collect();

    let reconciled: BTreeSet<(&str, &str)> = snapshot
        .reconciled_prerequisites
        .iter()
        .filter(|r| r.is_valid())
        .map(|r| (r.issue_id.as_str(), r.blocker_id.as_str()))
        .collect();

    // Live claims, fetched once: (issue_id, leased paths) at `now_ms`.
    let live_claims: Vec<crate::work_claims::WorkClaimLease> = match claims {
        Some(store) => store.list_active_claims(now_ms)?,
        None => Vec::new(),
    };
    let claimed_issue_ids: BTreeSet<&str> =
        live_claims.iter().map(|l| l.issue_id.as_str()).collect();

    let mut ready = Vec::new();
    let mut excluded = Vec::new();

    for issue in &snapshot.issues {
        let mut reasons: Vec<IneligibilityReason> = Vec::new();

        if issue.project_id != project_id {
            reasons.push(IneligibilityReason::CrossProject {
                project_id: issue.project_id.clone(),
            });
            excluded.push(ExcludedIssue {
                issue_id: issue.issue_id.clone(),
                reasons,
            });
            continue;
        }

        if issue.is_organizational_parent || parent_ids.contains(issue.issue_id.as_str()) {
            reasons.push(IneligibilityReason::OrganizationalParent);
        }

        if issue.is_review_handoff || issue.status == LinearIssueStatus::InReview {
            reasons.push(IneligibilityReason::ReviewHandoff);
        }

        // `InReview` is covered by ReviewHandoff above; the remaining
        // non-ready-queue statuses are named here.
        if matches!(
            issue.status,
            LinearIssueStatus::InProgress | LinearIssueStatus::Done | LinearIssueStatus::Canceled
        ) {
            reasons.push(IneligibilityReason::NotInReadyStatus {
                status: issue.status,
            });
        }

        if claimed_issue_ids.contains(issue.issue_id.as_str())
            || snapshot.external_active_claim_ids.contains(&issue.issue_id)
        {
            reasons.push(IneligibilityReason::ActiveClaimExists);
        }

        for blocker_id in &issue.blocked_by {
            match by_id.get(blocker_id.as_str()) {
                None => reasons.push(IneligibilityReason::UnknownBlocker {
                    blocker_id: blocker_id.clone(),
                }),
                Some(blocker) if blocker.project_id != project_id => {
                    reasons.push(IneligibilityReason::UnknownBlocker {
                        blocker_id: blocker_id.clone(),
                    });
                }
                Some(blocker) => match blocker.status {
                    LinearIssueStatus::Done => {}
                    LinearIssueStatus::Canceled => {
                        if !reconciled.contains(&(issue.issue_id.as_str(), blocker_id.as_str())) {
                            reasons.push(IneligibilityReason::CanceledBlockerUnreconciled {
                                blocker_id: blocker_id.clone(),
                            });
                        }
                    }
                    other => reasons.push(IneligibilityReason::UnresolvedBlocker {
                        blocker_id: blocker_id.clone(),
                        blocker_status: other,
                    }),
                },
            }
        }

        let missing_fields: Vec<String> = match &issue.work_packet {
            Some(packet) => packet.missing_or_invalid_fields(),
            None => [
                "work_type",
                "acceptance_criteria",
                "allowed_paths",
                "role",
                "verification_commands",
            ]
            .iter()
            .map(|f| f.to_string())
            .collect(),
        };
        for field in missing_fields {
            reasons.push(IneligibilityReason::MissingWorkPacketField { field });
        }

        // Path conflicts only against other issues' live claims, and only
        // for a packet whose paths parse.
        if let Some(packet) = &issue.work_packet {
            if packet.is_valid() {
                let mut conflicts: BTreeSet<(String, String)> = BTreeSet::new();
                for lease in &live_claims {
                    if lease.issue_id == issue.issue_id {
                        continue;
                    }
                    for held in &lease.leased_paths {
                        for wanted in &packet.path_scopes() {
                            if held.overlaps(wanted) {
                                conflicts.insert((
                                    lease.issue_id.clone(),
                                    held.normalized().to_string(),
                                ));
                            }
                        }
                    }
                }
                for (conflicting_issue_id, conflicting_path) in conflicts {
                    reasons.push(IneligibilityReason::PathConflictWithActiveClaim {
                        conflicting_issue_id,
                        conflicting_path,
                    });
                }
            }
        }

        if reasons.is_empty() {
            // `work_packet` is present and valid here: a missing packet
            // always produced MissingWorkPacketField reasons above.
            ready.push(ReadyIssue {
                issue_id: issue.issue_id.clone(),
                project_id: issue.project_id.clone(),
                title: issue.title.clone(),
                status: issue.status,
                work_packet: match &issue.work_packet {
                    Some(packet) => packet.clone(),
                    None => WorkPacketFields::new("", Vec::new(), Vec::new(), "", Vec::new()),
                },
            });
        } else {
            excluded.push(ExcludedIssue {
                issue_id: issue.issue_id.clone(),
                reasons,
            });
        }
    }

    ready.sort_by(|a, b| a.issue_id.cmp(&b.issue_id));
    excluded.sort_by(|a, b| a.issue_id.cmp(&b.issue_id));
    Ok(SelectionResult { ready, excluded })
}
