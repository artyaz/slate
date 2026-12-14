//! Resume a render from verified frame artifacts (SLA-79).
//!
//! A shot render is a set of content-addressed frame artifacts plus a
//! durable ledger record per frame. [`ResumableShotRenderer`] plans work
//! frame by frame against that ledger and the [`ArtifactStore`]:
//!
//! * a frame is **reused** only when its ledger entry matches the current
//!   `(shot_revision, renderer_profile_id, input_fingerprint)`, the caller
//!   holds a read grant for its artifact in the project, and
//!   `ArtifactStore::verify` succeeds over the stored bytes;
//! * a frame with no ledger entry is **missing**, an entry whose inputs no
//!   longer match is **invalidated**, and a matching entry whose blob is
//!   missing, truncated, or hash-mismatched is **corrupt**.
//!
//! Only missing, corrupt, and invalidated frames are scheduled. Each
//! rendered frame is stored, verified, and recorded in the
//! [`FrameRenderLedger`] before the next frame starts, so an interruption
//! (cancellation or renderer failure) keeps every completed frame and a
//! later resume re-renders only what is absent or damaged. A shot sequence
//! is published atomically: [`PublishedShotSequence`] exists only after
//! every frame in `[start_frame, end_frame)` has been re-verified against
//! the exact current fingerprint, and a partial sequence is never
//! published. Editing one shot changes only that shot's fingerprint, so
//! unaffected shots stay fully reusable.

#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};
use slate_domain::*;
use slate_ports::*;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Producing stage recorded on every rendered frame artifact.
pub const FRAME_RENDER_STAGE: &str = "frame-render";
/// Media type recorded on every rendered frame artifact.
pub const FRAME_ARTIFACT_MEDIA_TYPE: &str = "image/png";
/// Ceiling on one rendered frame artifact (32 MiB, mirroring the encoder).
pub const MAX_FRAME_ARTIFACT_BYTES: u64 = 32 * 1024 * 1024;
/// Longest shot duration in seconds; `end_frame <= fps * MAX_SHOT_SECONDS`.
pub const MAX_SHOT_SECONDS: u32 = 300;
/// Practical fps ceiling for one resumable shot render. Together with
/// [`MAX_RENDER_FRAMES`] this bounds frame-plan allocation before any
/// per-frame work is planned, so a hostile spec cannot force billions
/// of plan entries.
pub const MAX_RENDER_FPS: u32 = 120;
/// Absolute frame-count ceiling for one shot: 300s at
/// [`MAX_RENDER_FPS`]. Enforced in [`ShotRenderSpec::validate`] before
/// `plan_frame_work` allocates its per-frame vector.
pub const MAX_RENDER_FRAMES: u32 = 36_000;
/// Ceiling on decompressed PNG scanline data validated for one frame
/// (64 MiB). Real frames are validated against their exact expected
/// raw size, which is also capped by this bound.
pub const MAX_PNG_RAW_SCANLINE_BYTES: usize = 64 * 1024 * 1024;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn push_field(out: &mut String, field: &str) {
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}

fn valid_identifier(value: &str) -> bool {
    !value.trim().is_empty()
        && !value
            .chars()
            .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
}

/// Errors from planning, rendering, or publishing a resumable shot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResumableRenderError {
    /// The shot specification itself is invalid.
    InvalidSpec { reason: String },
    /// The artifact store failed in a way that is not per-frame damage
    /// (for example a storage outage during verification).
    StorageFailed { reason: String },
    /// The frame renderer failed; frames completed earlier in the same
    /// call stay recorded in the ledger.
    RendererFailed {
        shot_id: String,
        frame_index: u32,
        reason: String,
        retryable: bool,
        completed_this_call: usize,
    },
    /// Rendering stopped before the shot completed (cancellation token
    /// fired, or the renderer reported the interruption). No sequence is
    /// published; a later call resumes from the ledger.
    Interrupted {
        shot_id: String,
        next_frame: u32,
        completed_this_call: usize,
    },
}
impl fmt::Display for ResumableRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSpec { reason } => write!(f, "invalid shot render spec: {reason}"),
            Self::StorageFailed { reason } => write!(f, "artifact storage failed: {reason}"),
            Self::RendererFailed {
                shot_id,
                frame_index,
                reason,
                retryable,
                completed_this_call,
            } => write!(
                f,
                "frame render failed for shot {shot_id} frame {frame_index} \
                 (retryable={retryable}, completed_this_call={completed_this_call}): {reason}"
            ),
            Self::Interrupted {
                shot_id,
                next_frame,
                completed_this_call,
            } => write!(
                f,
                "shot {shot_id} interrupted before frame {next_frame} \
                 (completed_this_call={completed_this_call}); no sequence published"
            ),
        }
    }
}
impl std::error::Error for ResumableRenderError {}

fn storage_failed(context: &str, error: &ArtifactStoreError) -> ResumableRenderError {
    ResumableRenderError::StorageFailed {
        reason: format!("{context}: {error}"),
    }
}

/// One shot to render resumably, with every input that changes its frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotRenderSpec {
    pub shot_id: String,
    pub frame_range: FrameRange,
    pub shot_revision: Revision,
    pub renderer_profile_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: Fps,
    pub scene_input_hash: ContentHash,
}

impl ShotRenderSpec {
    /// Validate one shot: non-empty identifiers, positive dimensions, and
    /// `end_frame <= fps * 300` (plus the shared duration rule).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        shot_id: String,
        frame_range: FrameRange,
        shot_revision: Revision,
        renderer_profile_id: String,
        width: u32,
        height: u32,
        fps: Fps,
        scene_input_hash: ContentHash,
    ) -> Result<Self, ResumableRenderError> {
        let spec = Self {
            shot_id,
            frame_range,
            shot_revision,
            renderer_profile_id,
            width,
            height,
            fps,
            scene_input_hash,
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), ResumableRenderError> {
        let invalid = |reason: String| ResumableRenderError::InvalidSpec { reason };
        if !valid_identifier(&self.shot_id) {
            return Err(invalid(
                "shot_id must be a non-empty identifier".to_string(),
            ));
        }
        if !valid_identifier(&self.renderer_profile_id) {
            return Err(invalid(
                "renderer_profile_id must be a non-empty identifier".to_string(),
            ));
        }
        if self.width == 0 || self.height == 0 {
            return Err(invalid(format!(
                "dimensions must be positive, got {}x{}",
                self.width, self.height
            )));
        }
        // Bound plan allocation up front: an extreme fps would otherwise
        // let `end_frame <= fps * 300` admit billions of frames and
        // `plan_frame_work` would allocate a plan entry per frame.
        if self.fps.value() > MAX_RENDER_FPS {
            return Err(invalid(format!(
                "fps {} exceeds MAX_RENDER_FPS {MAX_RENDER_FPS}",
                self.fps.value()
            )));
        }
        if self.frame_range.len() > MAX_RENDER_FRAMES {
            return Err(invalid(format!(
                "frame count {} exceeds MAX_RENDER_FRAMES {MAX_RENDER_FRAMES}",
                self.frame_range.len()
            )));
        }
        if u64::from(self.frame_range.end()) > self.fps.max_frames() {
            return Err(invalid(format!(
                "end_frame {} exceeds fps*300 = {} at {} fps",
                self.frame_range.end(),
                self.fps.max_frames(),
                self.fps.value()
            )));
        }
        validate_duration(self.frame_range.len(), self.fps).map_err(|e| {
            invalid(format!(
                "frame range [{}, {}) invalid at {} fps: {e}",
                self.frame_range.start(),
                self.frame_range.end(),
                self.fps.value()
            ))
        })?;
        Ok(())
    }

    /// Deterministic fingerprint over every render-affecting input:
    /// `(shot_id, frame_range.start, frame_range.end, shot_revision,
    /// renderer_profile_id, width, height, fps, scene_input_hash)`.
    /// Changing any one changes the fingerprint, so exactly the edited
    /// shot's frames are invalidated.
    pub fn input_fingerprint(&self) -> ContentHash {
        compute_input_fingerprint(
            &self.shot_id,
            self.shot_revision,
            &self.renderer_profile_id,
            self.width,
            self.height,
            self.fps,
            &self.scene_input_hash,
            self.frame_range.start(),
            self.frame_range.end(),
        )
    }
}

/// Compute the input fingerprint for one shot (see
/// [`ShotRenderSpec::input_fingerprint`]).
#[allow(clippy::too_many_arguments)]
pub fn compute_input_fingerprint(
    shot_id: &str,
    shot_revision: Revision,
    renderer_profile_id: &str,
    width: u32,
    height: u32,
    fps: Fps,
    scene_input_hash: &ContentHash,
    frame_range_start: u32,
    frame_range_end: u32,
) -> ContentHash {
    let mut seed = String::new();
    push_field(&mut seed, shot_id);
    push_field(&mut seed, &frame_range_start.to_string());
    push_field(&mut seed, &frame_range_end.to_string());
    push_field(&mut seed, &shot_revision.value().to_string());
    push_field(&mut seed, renderer_profile_id);
    push_field(&mut seed, &width.to_string());
    push_field(&mut seed, &height.to_string());
    push_field(&mut seed, &fps.value().to_string());
    push_field(&mut seed, scene_input_hash.as_str());
    ContentHash::new(sha256_hex(seed.as_bytes())).expect("sha256 hex is a valid hash")
}

/// CRC-32 (IEEE, as used by PNG chunks) over `data`.
fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// Validate rendered frame bytes as a structurally sound PNG of exactly
/// `expected_width` x `expected_height`: the 8-byte signature, a leading
/// `IHDR` chunk (length 13, matching dimensions and legal
/// bit-depth/color-type/compression/filter/interlace fields), valid
/// CRC-32 on every chunk, no truncated chunks, at least one `IDAT`
/// whose concatenated zlib payload decompresses (bounded) to exactly
/// `height * (1 + row_bytes)` scanline bytes with legal filter bytes,
/// and a terminating `IEND` with no trailing bytes. Returns a reason
/// on any mismatch.
pub(crate) fn validate_png_bytes(
    bytes: &[u8],
    expected_width: u32,
    expected_height: u32,
) -> Result<(), String> {
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < SIGNATURE.len() || bytes[..SIGNATURE.len()] != SIGNATURE {
        return Err("missing PNG signature".to_string());
    }
    let mut offset = SIGNATURE.len();
    let mut first = true;
    let mut seen_idat = false;
    let mut seen_iend = false;
    // Concatenated IDAT payload, bounded by the frame-artifact ceiling.
    let mut idat: Vec<u8> = Vec::new();
    // `(row_bytes, expected_raw_len)` derived from the validated IHDR:
    // `expected_raw_len = height * (1 + row_bytes)`, checked and capped
    // at MAX_PNG_RAW_SCANLINE_BYTES before any decompression runs.
    let mut ihdr_layout: Option<(usize, usize)> = None;
    while offset < bytes.len() {
        if offset + 8 > bytes.len() {
            return Err("truncated PNG chunk header".to_string());
        }
        let length = u32::from_be_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = &bytes[offset + 4..offset + 8];
        if !chunk_type.iter().all(|b| b.is_ascii_alphabetic()) {
            return Err("invalid PNG chunk type".to_string());
        }
        let data_start = offset + 8;
        let data_end = data_start
            .checked_add(length)
            .ok_or("PNG chunk length overflow")?;
        let crc_end = data_end.checked_add(4).ok_or("PNG chunk length overflow")?;
        if crc_end > bytes.len() {
            return Err("truncated PNG chunk".to_string());
        }
        let stored_crc = u32::from_be_bytes([
            bytes[data_end],
            bytes[data_end + 1],
            bytes[data_end + 2],
            bytes[data_end + 3],
        ]);
        if crc32_ieee(&bytes[offset + 4..data_end]) != stored_crc {
            return Err(format!(
                "bad CRC in PNG chunk {}",
                String::from_utf8_lossy(chunk_type)
            ));
        }
        if first {
            if chunk_type != b"IHDR" || length != 13 {
                return Err("first PNG chunk must be IHDR of length 13".to_string());
            }
            let width = u32::from_be_bytes([
                bytes[data_start],
                bytes[data_start + 1],
                bytes[data_start + 2],
                bytes[data_start + 3],
            ]);
            let height = u32::from_be_bytes([
                bytes[data_start + 4],
                bytes[data_start + 5],
                bytes[data_start + 6],
                bytes[data_start + 7],
            ]);
            if width != expected_width || height != expected_height {
                return Err(format!(
                    "PNG dimensions {width}x{height} do not match expected {expected_width}x{expected_height}"
                ));
            }
            if width == 0 || height == 0 {
                return Err("PNG dimensions must be positive".to_string());
            }
            let bit_depth = bytes[data_start + 8];
            let color_type = bytes[data_start + 9];
            let compression = bytes[data_start + 10];
            let filter_method = bytes[data_start + 11];
            let interlace = bytes[data_start + 12];
            // Legal (bit_depth, color_type) combinations per the PNG
            // spec; channel counts follow from the color type.
            let channels: u64 = match color_type {
                0 => 1,
                2 => 3,
                3 => 1,
                4 => 2,
                6 => 4,
                other => return Err(format!("invalid PNG color type {other} in IHDR")),
            };
            let legal_bit_depth = match color_type {
                0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
                2 | 4 | 6 => matches!(bit_depth, 8 | 16),
                3 => matches!(bit_depth, 1 | 2 | 4 | 8),
                _ => false,
            };
            if !legal_bit_depth {
                return Err(format!(
                    "invalid PNG bit depth {bit_depth} for color type {color_type} in IHDR"
                ));
            }
            if compression != 0 {
                return Err(format!(
                    "unsupported PNG compression method {compression} in IHDR"
                ));
            }
            if filter_method != 0 {
                return Err(format!(
                    "unsupported PNG filter method {filter_method} in IHDR"
                ));
            }
            if interlace != 0 {
                return Err(format!(
                    "unsupported PNG interlace method {interlace} in IHDR (only non-interlaced frames are accepted)"
                ));
            }
            let row_bits = u64::from(width)
                .checked_mul(channels)
                .and_then(|b| b.checked_mul(u64::from(bit_depth)))
                .ok_or("PNG row size overflow")?;
            let row_bytes = row_bits.checked_add(7).ok_or("PNG row size overflow")? / 8;
            let expected_raw = (row_bytes + 1)
                .checked_mul(u64::from(height))
                .ok_or("PNG scanline size overflow")?;
            if expected_raw > MAX_PNG_RAW_SCANLINE_BYTES as u64 {
                return Err(format!(
                    "PNG scanline data {expected_raw} bytes exceeds limit {MAX_PNG_RAW_SCANLINE_BYTES}"
                ));
            }
            ihdr_layout = Some((row_bytes as usize, expected_raw as usize));
        } else if chunk_type == b"IHDR" {
            return Err("duplicate IHDR PNG chunk".to_string());
        }
        first = false;
        if chunk_type == b"IDAT" {
            seen_idat = true;
            let payload = &bytes[data_start..data_end];
            let total = idat
                .len()
                .checked_add(payload.len())
                .ok_or("IDAT size overflow")?;
            if total as u64 > MAX_FRAME_ARTIFACT_BYTES {
                return Err("PNG IDAT data exceeds the frame artifact ceiling".to_string());
            }
            idat.extend_from_slice(payload);
        }
        offset = crc_end;
        if chunk_type == b"IEND" {
            if length != 0 {
                return Err("IEND PNG chunk must have length 0".to_string());
            }
            seen_iend = true;
            break;
        }
    }
    if first {
        return Err("truncated PNG: no chunks after signature".to_string());
    }
    if !seen_iend {
        return Err("truncated PNG: missing IEND chunk".to_string());
    }
    if offset != bytes.len() {
        return Err("trailing bytes after IEND PNG chunk".to_string());
    }
    if !seen_idat || idat.is_empty() {
        return Err("PNG has no IDAT chunk data".to_string());
    }
    let (row_bytes, expected_raw_len) = ihdr_layout.ok_or("PNG missing validated IHDR layout")?;
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&idat, expected_raw_len)
        .map_err(|e| format!("PNG IDAT zlib decompression failed: {e}"))?;
    if raw.len() != expected_raw_len {
        return Err(format!(
            "PNG scanline data is {} bytes, expected {expected_raw_len}",
            raw.len()
        ));
    }
    let stride = row_bytes + 1;
    for row in 0..expected_height as usize {
        let filter_byte = raw[row * stride];
        if filter_byte > 4 {
            return Err(format!(
                "invalid PNG scanline filter byte {filter_byte} on row {row}"
            ));
        }
    }
    Ok(())
}

/// Durable per-frame ledger record: the verified artifact for one frame
/// plus the exact inputs that produced it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameManifestEntry {
    pub shot_id: String,
    pub frame_index: u32,
    pub shot_revision: Revision,
    pub renderer_profile_id: String,
    pub input_fingerprint: ContentHash,
    pub artifact_ref: ArtifactRef,
}
impl FrameManifestEntry {
    /// True when this entry was rendered from exactly `spec`'s inputs.
    pub fn matches_spec(&self, spec: &ShotRenderSpec) -> bool {
        self.shot_id == spec.shot_id
            && self.shot_revision == spec.shot_revision
            && self.renderer_profile_id == spec.renderer_profile_id
            && self.input_fingerprint == spec.input_fingerprint()
    }
}

/// Why one frame does or does not need rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameDisposition {
    /// Ledger entry matches the current inputs, the caller holds a read
    /// grant, and the blob verifies. The frame is reused as-is.
    Reused,
    /// No ledger entry exists for this frame yet.
    Missing,
    /// Ledger entry matches the current inputs but its blob is missing,
    /// truncated, size- or hash-mismatched, or not readable under the
    /// caller's project grant.
    Corrupt,
    /// Ledger entry exists but with a different `shot_revision`,
    /// `renderer_profile_id`, or `input_fingerprint`.
    Invalidated,
}
impl FrameDisposition {
    /// True when the frame must be (re-)rendered.
    pub fn needs_render(self) -> bool {
        !matches!(self, Self::Reused)
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reused => "reused",
            Self::Missing => "missing",
            Self::Corrupt => "corrupt",
            Self::Invalidated => "invalidated",
        }
    }
}

/// One frame's planned disposition, with its ledger entry when one exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedFrame {
    pub frame_index: u32,
    pub disposition: FrameDisposition,
    pub entry: Option<FrameManifestEntry>,
}

/// The full per-frame plan for one shot, in frame order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameWorkPlan {
    pub shot_id: String,
    pub frame_range: FrameRange,
    pub shot_revision: Revision,
    pub renderer_profile_id: String,
    pub input_fingerprint: ContentHash,
    pub frames: Vec<PlannedFrame>,
}
impl FrameWorkPlan {
    pub fn from_spec(spec: &ShotRenderSpec, frames: Vec<PlannedFrame>) -> Self {
        Self {
            shot_id: spec.shot_id.clone(),
            frame_range: spec.frame_range,
            shot_revision: spec.shot_revision,
            renderer_profile_id: spec.renderer_profile_id.clone(),
            input_fingerprint: spec.input_fingerprint(),
            frames,
        }
    }
    pub fn count(&self, disposition: FrameDisposition) -> usize {
        self.frames
            .iter()
            .filter(|f| f.disposition == disposition)
            .count()
    }
    pub fn reused_count(&self) -> usize {
        self.count(FrameDisposition::Reused)
    }
    pub fn missing_count(&self) -> usize {
        self.count(FrameDisposition::Missing)
    }
    pub fn corrupt_count(&self) -> usize {
        self.count(FrameDisposition::Corrupt)
    }
    pub fn invalidated_count(&self) -> usize {
        self.count(FrameDisposition::Invalidated)
    }
    /// Every frame that must be rendered, in ascending frame order.
    pub fn scheduled_frames(&self) -> Vec<u32> {
        self.frames
            .iter()
            .filter(|f| f.disposition.needs_render())
            .map(|f| f.frame_index)
            .collect()
    }
    pub fn scheduled_count(&self) -> usize {
        self.frames
            .iter()
            .filter(|f| f.disposition.needs_render())
            .count()
    }
    /// True when every frame can be reused without rendering.
    pub fn is_complete(&self) -> bool {
        self.scheduled_count() == 0
    }
    pub fn disposition_of(&self, frame_index: u32) -> Option<FrameDisposition> {
        self.frames
            .iter()
            .find(|f| f.frame_index == frame_index)
            .map(|f| f.disposition)
    }
}

/// Snapshot of one shot's ledger state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotRenderState {
    pub shot_id: String,
    pub frame_range: FrameRange,
    pub input_fingerprint: ContentHash,
    pub entries: Vec<FrameManifestEntry>,
    pub published: Option<PublishedShotSequence>,
}

/// A complete, atomically published shot sequence: every frame verified
/// against the exact current inputs before publication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishedShotSequence {
    pub shot_id: String,
    pub frame_range: FrameRange,
    pub shot_revision: Revision,
    pub renderer_profile_id: String,
    pub input_fingerprint: ContentHash,
    pub frames: Vec<FrameRecord>,
}
impl PublishedShotSequence {
    pub fn len(&self) -> usize {
        self.frames.len()
    }
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }
    pub fn frame_ref(&self, frame_index: u32) -> Option<&ArtifactRef> {
        self.frames
            .iter()
            .find(|f| f.frame_index == frame_index)
            .map(|f| &f.artifact_ref)
    }
}

/// Outcome of one successful [`ResumableShotRenderer::render_shot`] call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShotRenderOutcome {
    pub shot_id: String,
    pub plan: FrameWorkPlan,
    /// Frames actually rendered by this call, ascending.
    pub rendered_frames: Vec<u32>,
    /// Frames reused from the ledger by this call, ascending.
    pub reused_frames: Vec<u32>,
    /// The atomically published complete sequence.
    pub published: PublishedShotSequence,
}
impl ShotRenderOutcome {
    pub fn rendered_count(&self) -> usize {
        self.rendered_frames.len()
    }
    pub fn reused_count(&self) -> usize {
        self.reused_frames.len()
    }
}

#[derive(Debug, Default)]
struct LedgerInner {
    entries: BTreeMap<(String, u32), FrameManifestEntry>,
    published: BTreeMap<String, PublishedShotSequence>,
    /// Monotonic per-shot generation, bumped whenever a recorded entry
    /// for the shot actually changes. `try_publish` snapshots it before
    /// its async verifications and re-checks it under the lock before
    /// installing a publication, so a concurrent update cannot let a
    /// stale snapshot publish.
    shot_generation: BTreeMap<String, u64>,
}

/// Durable per-frame ledger plus atomically published shot sequences.
/// Cloneable and shareable; all mutation goes through one lock so a
/// publication is a single atomic swap.
#[derive(Clone, Debug, Default)]
pub struct FrameRenderLedger {
    inner: Arc<Mutex<LedgerInner>>,
}

impl FrameRenderLedger {
    pub fn new() -> Self {
        Self::default()
    }
    fn lock(&self) -> std::sync::MutexGuard<'_, LedgerInner> {
        self.inner
            .lock()
            .expect("frame render ledger lock poisoned")
    }
    /// Record one verified frame. Recording a different artifact (or
    /// different inputs) for a frame of an already-published shot
    /// unpublishes that shot: the published sequence no longer matches
    /// the ledger until it is re-verified and re-published.
    pub fn record(&self, entry: FrameManifestEntry) {
        let key = (entry.shot_id.clone(), entry.frame_index);
        let mut inner = self.lock();
        let changed = inner.entries.get(&key) != Some(&entry);
        inner.entries.insert(key, entry.clone());
        if changed {
            let generation = inner
                .shot_generation
                .entry(entry.shot_id.clone())
                .or_insert(0);
            *generation = generation.wrapping_add(1);
            if let Some(published) = inner.published.get(&entry.shot_id) {
                let stale = published.input_fingerprint != entry.input_fingerprint
                    || published.shot_revision != entry.shot_revision
                    || published.renderer_profile_id != entry.renderer_profile_id
                    || published.frame_ref(entry.frame_index) != Some(&entry.artifact_ref);
                if stale {
                    inner.published.remove(&entry.shot_id);
                }
            }
        }
    }
    pub fn entry(&self, shot_id: &str, frame_index: u32) -> Option<FrameManifestEntry> {
        self.lock()
            .entries
            .get(&(shot_id.to_string(), frame_index))
            .cloned()
    }
    /// All ledger entries for one shot, in frame order.
    pub fn entries_for_shot(&self, shot_id: &str) -> Vec<FrameManifestEntry> {
        self.lock()
            .entries
            .iter()
            .filter(|((shot, _), _)| shot == shot_id)
            .map(|(_, entry)| entry.clone())
            .collect()
    }
    pub fn entry_count(&self, shot_id: &str) -> usize {
        self.lock()
            .entries
            .keys()
            .filter(|(shot, _)| shot == shot_id)
            .count()
    }
    pub fn total_entries(&self) -> usize {
        self.lock().entries.len()
    }
    /// The atomically published sequence for one shot, when complete.
    pub fn published_sequence(&self, shot_id: &str) -> Option<PublishedShotSequence> {
        self.lock().published.get(shot_id).cloned()
    }
    /// Drop the published sequence for `spec`'s shot when it was published
    /// under different inputs than `spec` now describes.
    pub fn invalidate_published_if_mismatched(&self, spec: &ShotRenderSpec) {
        let mut inner = self.lock();
        if let Some(published) = inner.published.get(&spec.shot_id) {
            if published.input_fingerprint != spec.input_fingerprint()
                || published.shot_revision != spec.shot_revision
                || published.renderer_profile_id != spec.renderer_profile_id
                || published.frame_range != spec.frame_range
            {
                inner.published.remove(&spec.shot_id);
            }
        }
    }
    // NOTE: there is deliberately no public `publish`. A sequence can
    // only enter `published` through `publish_if_unchanged`, which the
    // renderer calls after re-verifying the full frame range against
    // the exact current fingerprint, so external callers can never
    // install an unverified or partial shot sequence.
    /// Snapshot the ledger entries for `spec`'s frame range together
    /// with the shot's generation, under one lock acquisition. Pair with
    /// [`Self::publish_if_unchanged`]: if any entry changes while the
    /// caller verifies asynchronously, the generation moves and the
    /// stale snapshot is refused.
    fn snapshot_for_publish(
        &self,
        spec: &ShotRenderSpec,
    ) -> (Vec<Option<FrameManifestEntry>>, u64) {
        let inner = self.lock();
        let generation = inner
            .shot_generation
            .get(&spec.shot_id)
            .copied()
            .unwrap_or(0);
        let entries = (spec.frame_range.start()..spec.frame_range.end())
            .map(|frame_index| {
                inner
                    .entries
                    .get(&(spec.shot_id.clone(), frame_index))
                    .cloned()
            })
            .collect();
        (entries, generation)
    }
    /// Install `sequence` only when the ledger still holds exactly the
    /// entries captured in `expected_entries` and the shot generation
    /// has not moved from `expected_generation`. Returns `false` (and
    /// publishes nothing) when a concurrent update changed the ledger
    /// while the caller was verifying, so the stale sequence is never
    /// exposed.
    fn publish_if_unchanged(
        &self,
        sequence: PublishedShotSequence,
        expected_entries: &[FrameManifestEntry],
        expected_generation: u64,
    ) -> bool {
        let mut inner = self.lock();
        let current_generation = inner
            .shot_generation
            .get(&sequence.shot_id)
            .copied()
            .unwrap_or(0);
        if current_generation != expected_generation {
            return false;
        }
        for expected in expected_entries {
            let current = inner
                .entries
                .get(&(expected.shot_id.clone(), expected.frame_index));
            if current != Some(expected) {
                return false;
            }
        }
        inner.published.insert(sequence.shot_id.clone(), sequence);
        true
    }
    /// Snapshot one shot's state under `spec`'s fingerprint.
    pub fn state(&self, spec: &ShotRenderSpec) -> ShotRenderState {
        let inner = self.lock();
        ShotRenderState {
            shot_id: spec.shot_id.clone(),
            frame_range: spec.frame_range,
            input_fingerprint: spec.input_fingerprint(),
            entries: inner
                .entries
                .iter()
                .filter(|((shot, _), _)| shot == &spec.shot_id)
                .map(|(_, entry)| entry.clone())
                .collect(),
            published: inner.published.get(&spec.shot_id).cloned(),
        }
    }
}

/// Failure reported by a [`FrameRangeRenderer`] for one frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameRenderError {
    pub reason: String,
    pub retryable: bool,
}
impl FrameRenderError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retryable: true,
        }
    }
    pub fn non_retryable(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
            retryable: false,
        }
    }
}
impl fmt::Display for FrameRenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (retryable={})", self.reason, self.retryable)
    }
}
impl std::error::Error for FrameRenderError {}

/// Replaceable per-frame renderer. The executor calls it one frame at a
/// time, in ascending order, and stores + verifies + ledgers each frame
/// before rendering the next, so an interruption mid-shot never loses a
/// completed frame and never publishes a partial sequence.
#[allow(async_fn_in_trait)]
pub trait FrameRangeRenderer: Send + Sync {
    async fn render_frame(
        &self,
        spec: &ShotRenderSpec,
        frame_index: u32,
    ) -> Result<Vec<u8>, FrameRenderError>;
}

/// Plans and executes resumable shot renders against one artifact store.
#[derive(Clone, Debug)]
pub struct ResumableShotRenderer<S: ArtifactStore> {
    store: S,
    project_id: ProjectId,
    run_id: Option<RunId>,
    ledger: FrameRenderLedger,
}

impl<S: ArtifactStore> ResumableShotRenderer<S> {
    pub fn new(
        store: S,
        project_id: ProjectId,
        run_id: Option<RunId>,
        ledger: FrameRenderLedger,
    ) -> Self {
        Self {
            store,
            project_id,
            run_id,
            ledger,
        }
    }
    pub fn with_fresh_ledger(store: S, project_id: ProjectId, run_id: Option<RunId>) -> Self {
        Self::new(store, project_id, run_id, FrameRenderLedger::new())
    }
    pub fn store(&self) -> &S {
        &self.store
    }
    pub fn project_id(&self) -> &ProjectId {
        &self.project_id
    }
    pub fn ledger(&self) -> &FrameRenderLedger {
        &self.ledger
    }
    /// The atomically published sequence for one shot, if complete.
    pub fn published_sequence(&self, shot_id: &str) -> Option<PublishedShotSequence> {
        self.ledger.published_sequence(shot_id)
    }

    /// Classify every frame of `spec` against the ledger and the store.
    /// A frame is reused only when its entry matches the current inputs,
    /// the caller holds a project read grant for its artifact, and
    /// `ArtifactStore::verify` succeeds. A storage outage during
    /// verification is an error, never silently reclassified as damage.
    pub async fn plan_frame_work(
        &self,
        spec: &ShotRenderSpec,
        auth: &ReadAuthorization,
    ) -> Result<FrameWorkPlan, ResumableRenderError> {
        spec.validate()?;
        self.ledger.invalidate_published_if_mismatched(spec);
        let fingerprint = spec.input_fingerprint();
        let mut frames = Vec::with_capacity(spec.frame_range.len() as usize);
        for frame_index in spec.frame_range.start()..spec.frame_range.end() {
            let entry = self.ledger.entry(&spec.shot_id, frame_index);
            let disposition = match &entry {
                None => FrameDisposition::Missing,
                Some(entry) if !entry.matches_spec(spec) => FrameDisposition::Invalidated,
                Some(entry) => {
                    // Matches the current inputs; the artifact itself must
                    // still be readable under this project and verify.
                    match self.store.grant(&entry.artifact_ref, auth).await {
                        Ok(_) => match self.store.verify(&entry.artifact_ref).await {
                            Ok(verified)
                                if verified.artifact_ref == entry.artifact_ref
                                    && verified.size_bytes == entry.artifact_ref.size_bytes =>
                            {
                                FrameDisposition::Reused
                            }
                            Ok(_) => FrameDisposition::Corrupt,
                            Err(ArtifactStoreError::StorageFailed { reason }) => {
                                return Err(ResumableRenderError::StorageFailed {
                                    reason: format!(
                                        "verifying frame artifact during planning: {reason}"
                                    ),
                                });
                            }
                            Err(_) => FrameDisposition::Corrupt,
                        },
                        Err(ArtifactStoreError::StorageFailed { reason }) => {
                            return Err(ResumableRenderError::StorageFailed {
                                reason: format!(
                                    "checking frame artifact grant during planning: {reason}"
                                ),
                            });
                        }
                        Err(_) => FrameDisposition::Corrupt,
                    }
                }
            };
            debug_assert!(
                entry.is_none()
                    || entry
                        .as_ref()
                        .is_some_and(|e| e.input_fingerprint != fingerprint)
                    || matches!(
                        disposition,
                        FrameDisposition::Reused | FrameDisposition::Corrupt
                    )
            );
            frames.push(PlannedFrame {
                frame_index,
                disposition,
                entry,
            });
        }
        Ok(FrameWorkPlan::from_spec(spec, frames))
    }

    /// Verify every frame of `spec` end-to-end and, only when all pass,
    /// publish the complete sequence atomically. Returns `None` (and
    /// publishes nothing) when any frame is missing, mismatched, or
    /// unverifiable.
    pub async fn try_publish(
        &self,
        spec: &ShotRenderSpec,
        auth: &ReadAuthorization,
    ) -> Result<Option<PublishedShotSequence>, ResumableRenderError> {
        spec.validate()?;
        self.ledger.invalidate_published_if_mismatched(spec);
        // Snapshot the candidate entries and the shot generation before
        // any async verification. Publication below re-checks both under
        // the ledger lock, so a concurrent `record` during verification
        // refuses the stale snapshot instead of publishing it.
        let (snapshot, generation) = self.ledger.snapshot_for_publish(spec);
        let mut expected_entries: Vec<FrameManifestEntry> = Vec::with_capacity(snapshot.len());
        for entry in &snapshot {
            let Some(entry) = entry else {
                return Ok(None);
            };
            if !entry.matches_spec(spec) {
                return Ok(None);
            }
            expected_entries.push(entry.clone());
        }
        let mut records = Vec::with_capacity(spec.frame_range.len() as usize);
        for (frame_index, entry) in
            (spec.frame_range.start()..spec.frame_range.end()).zip(&expected_entries)
        {
            match self.store.grant(&entry.artifact_ref, auth).await {
                Ok(_) => {}
                Err(ArtifactStoreError::StorageFailed { reason }) => {
                    return Err(ResumableRenderError::StorageFailed {
                        reason: format!(
                            "checking frame {frame_index} grant for publication: {reason}"
                        ),
                    });
                }
                Err(_) => return Ok(None),
            }
            match self.store.verify(&entry.artifact_ref).await {
                Ok(verified)
                    if verified.artifact_ref == entry.artifact_ref
                        && verified.size_bytes == entry.artifact_ref.size_bytes => {}
                Ok(_) => return Ok(None),
                Err(ArtifactStoreError::StorageFailed { reason }) => {
                    return Err(ResumableRenderError::StorageFailed {
                        reason: format!("verifying frame {frame_index} for publication: {reason}"),
                    });
                }
                Err(_) => return Ok(None),
            }
            records.push(FrameRecord {
                frame_index,
                artifact_ref: entry.artifact_ref.clone(),
            });
        }
        let sequence = PublishedShotSequence {
            shot_id: spec.shot_id.clone(),
            frame_range: spec.frame_range,
            shot_revision: spec.shot_revision,
            renderer_profile_id: spec.renderer_profile_id.clone(),
            input_fingerprint: spec.input_fingerprint(),
            frames: records,
        };
        // Re-check the snapshot under the ledger lock: a concurrent
        // ledger update during the async verifications above must not
        // let this (now stale) sequence publish.
        if !self
            .ledger
            .publish_if_unchanged(sequence.clone(), &expected_entries, generation)
        {
            return Ok(None);
        }
        Ok(Some(sequence))
    }

    /// Render `spec`, reusing every verified frame and rendering only the
    /// missing, corrupt, or invalidated ones. Each new frame is stored,
    /// verified, and ledgered before the next begins; on interruption the
    /// completed frames stay recorded and nothing is published. On full
    /// completion the shot sequence is published atomically.
    pub async fn render_shot<R: FrameRangeRenderer>(
        &self,
        spec: &ShotRenderSpec,
        renderer: &R,
        auth: &ReadAuthorization,
        cancellation: &CancellationToken,
    ) -> Result<ShotRenderOutcome, ResumableRenderError> {
        spec.validate()?;
        let plan = self.plan_frame_work(spec, auth).await?;
        let scheduled = plan.scheduled_frames();
        let mut rendered_frames: Vec<u32> = Vec::with_capacity(scheduled.len());
        for frame_index in &scheduled {
            let frame_index = *frame_index;
            if cancellation.is_cancelled() {
                return Err(ResumableRenderError::Interrupted {
                    shot_id: spec.shot_id.clone(),
                    next_frame: frame_index,
                    completed_this_call: rendered_frames.len(),
                });
            }
            let bytes = match renderer.render_frame(spec, frame_index).await {
                Ok(bytes) => bytes,
                Err(error) => {
                    if cancellation.is_cancelled() {
                        return Err(ResumableRenderError::Interrupted {
                            shot_id: spec.shot_id.clone(),
                            next_frame: frame_index,
                            completed_this_call: rendered_frames.len(),
                        });
                    }
                    return Err(ResumableRenderError::RendererFailed {
                        shot_id: spec.shot_id.clone(),
                        frame_index,
                        reason: error.reason,
                        retryable: error.retryable,
                        completed_this_call: rendered_frames.len(),
                    });
                }
            };
            if bytes.is_empty() {
                return Err(ResumableRenderError::RendererFailed {
                    shot_id: spec.shot_id.clone(),
                    frame_index,
                    reason: "renderer returned an empty frame".to_string(),
                    retryable: false,
                    completed_this_call: rendered_frames.len(),
                });
            }
            if bytes.len() as u64 > MAX_FRAME_ARTIFACT_BYTES {
                return Err(ResumableRenderError::RendererFailed {
                    shot_id: spec.shot_id.clone(),
                    frame_index,
                    reason: format!(
                        "rendered frame {} bytes exceeds MAX_FRAME_ARTIFACT_BYTES {}",
                        bytes.len(),
                        MAX_FRAME_ARTIFACT_BYTES
                    ),
                    retryable: false,
                    completed_this_call: rendered_frames.len(),
                });
            }
            // Frames are stored as image/png, so reject non-PNG (or
            // wrong-dimension / truncated) bytes before they can reach
            // the store or the ledger.
            if let Err(reason) = validate_png_bytes(&bytes, spec.width, spec.height) {
                return Err(ResumableRenderError::RendererFailed {
                    shot_id: spec.shot_id.clone(),
                    frame_index,
                    reason: format!("renderer returned invalid PNG frame: {reason}"),
                    retryable: false,
                    completed_this_call: rendered_frames.len(),
                });
            }
            let artifact_ref = self
                .store
                .put(PutArtifact {
                    content: bytes,
                    media_type: FRAME_ARTIFACT_MEDIA_TYPE.to_string(),
                    grant: NewArtifactGrant {
                        project_id: self.project_id.clone(),
                        run_id: self.run_id.clone(),
                        producing_stage: StageId::new(FRAME_RENDER_STAGE.to_string())
                            .expect("non-empty stage"),
                    },
                })
                .await
                .map_err(|e| ResumableRenderError::RendererFailed {
                    shot_id: spec.shot_id.clone(),
                    frame_index,
                    reason: format!("storing rendered frame failed: {e}"),
                    retryable: matches!(e, ArtifactStoreError::StorageFailed { .. }),
                    completed_this_call: rendered_frames.len(),
                })?;
            // Verify before ledgering: an entry exists only for bytes the
            // store itself confirms.
            let verified = self
                .store
                .verify(&artifact_ref)
                .await
                .map_err(|e| storage_failed("verifying freshly rendered frame", &e))?;
            if verified.size_bytes != artifact_ref.size_bytes {
                return Err(ResumableRenderError::StorageFailed {
                    reason: format!(
                        "freshly rendered frame {frame_index} verified at {} bytes, expected {}",
                        verified.size_bytes, artifact_ref.size_bytes
                    ),
                });
            }
            self.ledger.record(FrameManifestEntry {
                shot_id: spec.shot_id.clone(),
                frame_index,
                shot_revision: spec.shot_revision,
                renderer_profile_id: spec.renderer_profile_id.clone(),
                input_fingerprint: spec.input_fingerprint(),
                artifact_ref,
            });
            rendered_frames.push(frame_index);
        }
        let Some(published) = self.try_publish(spec, auth).await? else {
            // Every scheduled frame rendered and verified individually,
            // yet the whole-shot re-verification disagreed (for example a
            // blob damaged concurrently). Publish nothing.
            return Err(ResumableRenderError::StorageFailed {
                reason: format!(
                    "shot {} did not verify completely at publication; nothing published",
                    spec.shot_id
                ),
            });
        };
        let reused_frames: Vec<u32> = plan
            .frames
            .iter()
            .filter(|f| f.disposition == FrameDisposition::Reused)
            .map(|f| f.frame_index)
            .collect();
        Ok(ShotRenderOutcome {
            shot_id: spec.shot_id.clone(),
            plan,
            rendered_frames,
            reused_frames,
            published,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_data = Vec::with_capacity(4 + data.len());
        crc_data.extend_from_slice(chunk_type);
        crc_data.extend_from_slice(data);
        out.extend_from_slice(&crc32_ieee(&crc_data).to_be_bytes());
    }

    /// Real PNG for `width`x`height` (color type 2, bit depth 8):
    /// every scanline is filter byte 0 followed by zero pixel bytes,
    /// zlib-compressed into IDAT. `ihdr_tail` overrides the five IHDR
    /// bytes after width/height; `filter` overrides scanline filters.
    fn real_png(
        width: u32,
        height: u32,
        ihdr_tail: [u8; 5],
        idat_payload: Option<Vec<u8>>,
        filter: u8,
    ) -> Vec<u8> {
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = Vec::with_capacity(13);
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&ihdr_tail);
        chunk(&mut out, b"IHDR", &ihdr);
        let row_bytes = (width as usize) * 3;
        let mut raw = Vec::with_capacity((row_bytes + 1) * height as usize);
        for _ in 0..height {
            raw.push(filter);
            raw.extend_from_slice(&vec![0u8; row_bytes]);
        }
        let idat =
            idat_payload.unwrap_or_else(|| miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6));
        chunk(&mut out, b"IDAT", &idat);
        chunk(&mut out, b"IEND", &[]);
        out
    }

    #[test]
    fn validate_png_accepts_real_zlib_fixture() {
        let png = real_png(8, 8, [8, 2, 0, 0, 0], None, 0);
        assert_eq!(validate_png_bytes(&png, 8, 8), Ok(()));
        // Wrong expected dimensions still reject.
        assert!(validate_png_bytes(&png, 16, 8).is_err());
    }

    #[test]
    fn validate_png_rejects_invalid_ihdr_fields() {
        // bit_depth 0, illegal combo (16-bit indexed), compression 1,
        // filter method 1, unknown interlace 2: all rejected.
        for tail in [
            [0, 2, 0, 0, 0],
            [16, 3, 0, 0, 0],
            [8, 2, 1, 0, 0],
            [8, 2, 0, 1, 0],
            [8, 2, 0, 0, 2],
            [8, 5, 0, 0, 0],
        ] {
            let png = real_png(8, 8, tail, None, 0);
            assert!(
                validate_png_bytes(&png, 8, 8).is_err(),
                "IHDR tail {tail:?} must be rejected"
            );
        }
    }

    #[test]
    fn validate_png_rejects_bogus_empty_and_short_idat() {
        // Non-zlib garbage IDAT.
        let bogus = real_png(8, 8, [8, 2, 0, 0, 0], Some(b"not zlib".to_vec()), 0);
        assert!(validate_png_bytes(&bogus, 8, 8).is_err());
        // Empty IDAT payload.
        let empty = real_png(8, 8, [8, 2, 0, 0, 0], Some(Vec::new()), 0);
        assert!(validate_png_bytes(&empty, 8, 8).is_err());
        // Valid zlib but truncated scanlines (half the raw data).
        let mut raw = vec![0u8; (1 + 24) * 4];
        for row in 0..4 {
            raw[row * 25] = 0;
        }
        let short = real_png(
            8,
            8,
            [8, 2, 0, 0, 0],
            Some(miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6)),
            0,
        );
        assert!(validate_png_bytes(&short, 8, 8).is_err());
        // Illegal scanline filter byte 5.
        let bad_filter = real_png(8, 8, [8, 2, 0, 0, 0], None, 5);
        assert!(validate_png_bytes(&bad_filter, 8, 8).is_err());
    }

    #[test]
    fn extreme_fps_and_frame_counts_are_rejected_by_validate() {
        let scene = ContentHash::new(sha256_hex(b"scene")).unwrap();
        let base = |fps: u32, end: u32| ShotRenderSpec {
            shot_id: "shot-x".to_string(),
            frame_range: FrameRange::new(0, end).unwrap(),
            shot_revision: Revision::new(1),
            renderer_profile_id: "profile-v1".to_string(),
            width: 16,
            height: 16,
            fps: Fps::new(fps).unwrap(),
            scene_input_hash: scene.clone(),
        };
        // One million fps for a single second still exceeds the ceiling,
        // before any frame plan could be allocated.
        assert!(matches!(
            base(1_000_000, 1_000_000).validate(),
            Err(ResumableRenderError::InvalidSpec { .. })
        ));
        assert!(matches!(
            base(121, 121).validate(),
            Err(ResumableRenderError::InvalidSpec { .. })
        ));
        // Absolute frame ceiling: 36_001 frames at a legal fps.
        assert!(matches!(
            base(120, 36_001).validate(),
            Err(ResumableRenderError::InvalidSpec { .. })
        ));
        assert!(base(120, 36_000).validate().is_ok());
        assert!(base(24, 120).validate().is_ok());
    }
}
