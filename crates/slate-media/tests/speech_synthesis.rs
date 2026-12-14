//! SLA-65 offline tests: cross-chunk voice consistency, selective
//! single-line regeneration, model/delivery invalidation, missing
//! voice policy, cache bounds, and the local command argv contract.

use slate_domain::*;
use slate_media::*;
use slate_ports::*;
use slate_storage::LocalArtifactStore;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn test_store(tag: &str) -> (LocalArtifactStore, PathBuf) {
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let root =
        std::env::temp_dir().join(format!("slate-speech-{}-{tag}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let store = LocalArtifactStore::new(root.join("store")).expect("artifact store");
    (store, root)
}

fn project(id: &str) -> ProjectId {
    ProjectId::new(id.to_string()).unwrap()
}
fn speaker(id: &str) -> SpeakerId {
    SpeakerId::new(id.to_string()).unwrap()
}
fn voice_rev(value: u64) -> VoiceRevision {
    VoiceRevision::new(Revision::new(value))
}

fn narrator_profile() -> VoiceProfile {
    VoiceProfile::new(
        speaker("speaker-narrator"),
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v1",
        120,
        150,
        "en",
    )
    .unwrap()
}

fn fallback_profile() -> VoiceProfile {
    VoiceProfile::new(
        speaker("speaker-default"),
        "voice-default",
        voice_rev(1),
        "kokoro-local-v1",
        140,
        160,
        "en",
    )
    .unwrap()
}

fn registry() -> VoiceProfileRegistry {
    VoiceProfileRegistry::from_profiles(vec![narrator_profile()]).unwrap()
}

fn line(chunk_id: &str, line_id: &str, text: &str, delivery: &str) -> SpeechLineRequest {
    SpeechLineRequest::new(
        chunk_id,
        line_id,
        speaker("speaker-narrator"),
        voice_rev(3),
        text,
        delivery,
    )
    .with_run_id(RunId::new("run-speech".to_string()).unwrap())
}

type Adapter = CachingSpeechAdapter<RecordedSpeechBackend, LocalArtifactStore>;

fn adapter(
    store: LocalArtifactStore,
    backend: RecordedSpeechBackend,
    policy: MissingVoicePolicy,
) -> Adapter {
    CachingSpeechAdapter::new(backend, store, project("proj-speech"), registry(), policy)
}

async fn read_outcome(store: &LocalArtifactStore, outcome: &SynthesisOutcome) -> DecodedWav {
    let bytes = store
        .read(
            &outcome.artifact_ref,
            &ReadAuthorization {
                project_id: project("proj-speech"),
                run_id: Some(RunId::new("run-speech".to_string()).unwrap()),
            },
        )
        .await
        .expect("read synthesized clip");
    decode_pcm16_wav(&bytes).expect("synthesized clip decodes")
}

#[tokio::test]
async fn voice_is_consistent_across_chunks() {
    let (store, root) = test_store("chunks");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let first = adapter
        .synthesize_line(line(
            "chunk:1",
            "line-1",
            "The bead rolls down",
            "narration",
        ))
        .await
        .unwrap();
    let second = adapter
        .synthesize_line(line(
            "chunk:2",
            "line-2",
            "It lands in the basin",
            "narration",
        ))
        .await
        .unwrap();

    assert_eq!(first.resolved_voice_id, "voice-narrator");
    assert_eq!(second.resolved_voice_id, first.resolved_voice_id);
    assert_eq!(second.voice_revision, first.voice_revision);
    assert_eq!(second.model_revision, first.model_revision);
    assert_eq!(second.model_revision, "kokoro-local-v1");
    assert!(!first.used_fallback && !second.used_fallback);
    assert!(!first.from_cache && !second.from_cache);
    assert_eq!(probe.total_calls(), 2);

    // Stored clips are valid mono WAV with measured duration.
    for outcome in [&first, &second] {
        assert_eq!(outcome.artifact_ref.media_type, "audio/wav");
        assert_eq!(outcome.artifact_ref.producing_stage.as_str(), SPEECH_STAGE);
        let decoded = read_outcome(&store, outcome).await;
        assert_eq!(decoded.channels, 1);
        let measured_ms = decoded.frames() as u64 * 1000 / u64::from(decoded.sample_rate_hz);
        assert_eq!(measured_ms, outcome.duration_ms);
        assert!(outcome.duration_ms > 0);
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn rewriting_one_line_regenerates_only_that_clip() {
    let (store, root) = test_store("rewrite");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let batch = vec![
        line("chunk:1", "line-1", "First spoken line", "narration"),
        line("chunk:1", "line-2", "Original second line", "narration"),
        line("chunk:2", "line-3", "Third spoken line", "narration"),
    ];
    let first_run = adapter.synthesize_lines(batch.clone()).await.unwrap();
    assert_eq!(probe.total_calls(), 3);
    assert!(first_run.iter().all(|o| !o.from_cache));
    assert_eq!(probe.calls_for("line-1"), 1);
    assert_eq!(probe.calls_for("line-2"), 1);
    assert_eq!(probe.calls_for("line-3"), 1);

    // Identical re-run: pure cache hits, zero new backend calls.
    let replay = adapter.synthesize_lines(batch.clone()).await.unwrap();
    assert_eq!(probe.total_calls(), 3);
    assert!(replay.iter().all(|o| o.from_cache));
    assert_eq!(replay[1].content_hash, first_run[1].content_hash);

    // Edit only line-2's text: only line-2 regenerates.
    let edited = vec![
        batch[0].clone(),
        line("chunk:1", "line-2", "Rewritten second line", "narration"),
        batch[2].clone(),
    ];
    let third_run = adapter.synthesize_lines(edited).await.unwrap();
    assert_eq!(probe.total_calls(), 4, "exactly one new synthesis");
    assert_eq!(probe.calls_for("line-1"), 1);
    assert_eq!(probe.calls_for("line-2"), 2);
    assert_eq!(probe.calls_for("line-3"), 1);
    assert!(third_run[0].from_cache);
    assert!(!third_run[1].from_cache);
    assert!(third_run[2].from_cache);
    assert_eq!(third_run[0].content_hash, first_run[0].content_hash);
    assert_eq!(third_run[2].content_hash, first_run[2].content_hash);
    assert_ne!(
        third_run[1].content_hash, first_run[1].content_hash,
        "edited line must produce a new clip"
    );
    assert_ne!(third_run[1].cache_key, first_run[1].cache_key);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn model_revision_and_delivery_invalidate_cache() {
    let (store, root) = test_store("invalidate");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let base = adapter
        .synthesize_line(line("chunk:1", "line-1", "Same words here", "calm"))
        .await
        .unwrap();
    assert!(!base.from_cache);
    assert_eq!(probe.total_calls(), 1);

    // Delivery change: new key, new synthesis, new clip.
    let delivered = adapter
        .synthesize_line(line("chunk:1", "line-1", "Same words here", "excited"))
        .await
        .unwrap();
    assert!(!delivered.from_cache);
    assert_ne!(delivered.cache_key, base.cache_key);
    assert_ne!(delivered.content_hash, base.content_hash);
    assert_eq!(probe.total_calls(), 2);

    // Model revision change (same voice_id, new pinned revision):
    // a new adapter over the same store/backend with an updated registry.
    let v2 = VoiceProfile::new(
        speaker("speaker-narrator"),
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v2",
        120,
        150,
        "en",
    )
    .unwrap();
    let adapter_v2 = CachingSpeechAdapter::new(
        probe.clone(),
        store.clone(),
        project("proj-speech"),
        VoiceProfileRegistry::from_profiles(vec![v2]).unwrap(),
        MissingVoicePolicy::FailClosed,
    );
    let remodeled = adapter_v2
        .synthesize_line(line("chunk:1", "line-1", "Same words here", "calm"))
        .await
        .unwrap();
    assert!(!remodeled.from_cache);
    assert_eq!(remodeled.model_revision, "kokoro-local-v2");
    assert_ne!(remodeled.cache_key, base.cache_key);
    assert_ne!(remodeled.content_hash, base.content_hash);
    assert_eq!(probe.total_calls(), 3);

    // Original inputs still hit the first adapter's cache untouched.
    let again = adapter
        .synthesize_line(line("chunk:9", "line-1", "Same words here", "calm"))
        .await
        .unwrap();
    assert!(again.from_cache, "chunk must not enter the cache key");
    assert_eq!(again.content_hash, base.content_hash);
    assert_eq!(probe.total_calls(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn missing_voice_fails_closed_with_zero_backend_calls() {
    let (store, root) = test_store("failclosed");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let ghost = SpeechLineRequest::new(
        "chunk:1",
        "line-ghost",
        speaker("speaker-ghost"),
        voice_rev(1),
        "Nobody speaks this",
        "narration",
    );
    let err = adapter.synthesize_line(ghost).await.unwrap_err();
    match err {
        SoundError::VoiceNotFound {
            speaker: failed_speaker,
            voice_revision,
        } => {
            assert_eq!(failed_speaker.as_str(), "speaker-ghost");
            assert_eq!(voice_revision, voice_rev(1));
        }
        other => panic!("expected VoiceNotFound, got {other:?}"),
    }
    assert_eq!(probe.total_calls(), 0, "fail-closed must not synthesize");

    // Pinned revision mismatch for a known speaker also fails closed.
    let stale = SpeechLineRequest::new(
        "chunk:1",
        "line-stale",
        speaker("speaker-narrator"),
        voice_rev(2),
        "Stale revision line",
        "narration",
    );
    let err = adapter.synthesize_line(stale).await.unwrap_err();
    assert!(
        matches!(err, SoundError::VoiceNotFound { .. }),
        "got {err:?}"
    );
    assert_eq!(probe.total_calls(), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn missing_voice_fallback_is_explicit_in_metadata() {
    let (store, root) = test_store("fallback");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(
        store.clone(),
        backend,
        MissingVoicePolicy::Fallback(fallback_profile()),
    );

    let ghost = SpeechLineRequest::new(
        "chunk:1",
        "line-ghost",
        speaker("speaker-ghost"),
        voice_rev(1),
        "Fallback voice speaks",
        "narration",
    )
    .with_run_id(RunId::new("run-speech".to_string()).unwrap());
    let outcome = adapter.synthesize_line(ghost.clone()).await.unwrap();
    assert!(outcome.used_fallback);
    assert_eq!(outcome.resolved_voice_id, "voice-default");
    assert_eq!(outcome.voice_revision, voice_rev(1));
    assert!(!outcome.from_cache);
    assert_eq!(probe.total_calls(), 1);
    assert_eq!(probe.calls_for("line-ghost"), 1);

    // Fallback result is cached under the fallback voice identity.
    let replay = adapter.synthesize_line(ghost).await.unwrap();
    assert!(replay.from_cache);
    assert!(replay.used_fallback);
    assert_eq!(replay.content_hash, outcome.content_hash);
    assert_eq!(probe.total_calls(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cache_bound_evicts_oldest_entries() {
    let (store, root) = test_store("bound");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter =
        adapter(store.clone(), backend, MissingVoicePolicy::FailClosed).with_max_cache_entries(2);

    let mut keys = Vec::new();
    for i in 1..=4 {
        let text = format!("Bounded cache line number {i}");
        let outcome = adapter
            .synthesize_line(line("chunk:1", &format!("line-{i}"), &text, "calm"))
            .await
            .unwrap();
        assert!(!outcome.from_cache);
        keys.push(outcome.cache_key);
    }
    assert_eq!(probe.total_calls(), 4);
    assert_eq!(adapter.cache_len(), 2, "cache must stay at its bound");
    assert!(!adapter.cache_contains(&keys[0]), "oldest evicted");
    assert!(!adapter.cache_contains(&keys[1]), "second oldest evicted");
    assert!(adapter.cache_contains(&keys[2]));
    assert!(adapter.cache_contains(&keys[3]));

    // Evicted line-1 regenerates; newest still hits.
    let evicted = adapter
        .synthesize_line(line(
            "chunk:1",
            "line-1",
            "Bounded cache line number 1",
            "calm",
        ))
        .await
        .unwrap();
    assert!(!evicted.from_cache);
    assert_eq!(probe.total_calls(), 5);
    assert_eq!(adapter.cache_len(), 2);
    let newest = adapter
        .synthesize_line(line(
            "chunk:1",
            "line-4",
            "Bounded cache line number 4",
            "calm",
        ))
        .await
        .unwrap();
    assert!(newest.from_cache);
    assert_eq!(probe.total_calls(), 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn recorded_clips_replay_and_local_argv_is_strict() {
    let (store, root) = test_store("recorded");
    let backend = RecordedSpeechBackend::new();
    let recorded = encode_pcm16_wav(&vec![100i16; 4_800], 1, 48_000);
    backend.register_recorded_clip("line-fixed", recorded.clone());
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let outcome = adapter
        .synthesize_line(line("chunk:1", "line-fixed", "Any text at all", "calm"))
        .await
        .unwrap();
    assert_eq!(outcome.duration_ms, 100);
    assert_eq!(outcome.sample_rate_hz, 48_000);
    assert_eq!(outcome.artifact_ref.size_bytes as usize, recorded.len());
    assert_eq!(probe.calls_for("line-fixed"), 1);

    // Local backend argv: text with shell metacharacters stays one arg.
    let job = SpeechSynthesisJob {
        project_id: project("proj-speech"),
        run_id: None,
        speaker_id: speaker("speaker-narrator"),
        chunk_id: "chunk:1".to_string(),
        line_id: "line-shell".to_string(),
        line_text: "Run; rm -rf / $(whoami) `id`".to_string(),
        delivery: "calm".to_string(),
        voice: narrator_profile(),
        used_fallback: false,
        cancellation: CancellationToken::new(),
    };
    let args = build_local_speech_args(&job);
    assert_eq!(args[0], "-nostdin");
    let text_at = args.iter().position(|a| a == "--text").unwrap();
    assert_eq!(
        args.len(),
        text_at + 2,
        "text is exactly one final argv entry"
    );
    assert_eq!(args[text_at + 1], "Run; rm -rf / $(whoami) `id`");
    assert!(args.contains(&"voice-narrator".to_string()));
    assert!(args.contains(&"kokoro-local-v1".to_string()));

    // Local config validation rejects empty executable and bad bounds.
    assert!(LocalSpeechConfig::new("", 60, 1024).is_err());
    assert!(LocalSpeechConfig::new("/bin/tts", 0, 1024).is_err());
    assert!(
        LocalCommandSpeechBackend::new(LocalSpeechConfig::with_defaults("/bin/tts").unwrap())
            .executable()
            .to_str()
            .unwrap()
            == "/bin/tts"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cache_key_depends_on_all_synthesis_inputs_but_not_chunk() {
    let project_id = project("proj-speech");
    let narrator = speaker("speaker-narrator");
    let base = speech_cache_key(
        &project_id,
        &narrator,
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v1",
        120,
        150,
        "en",
        "calm",
        "Hello world",
    );
    let changed = |voice: &str, rev: u64, model: &str, delivery: &str, text: &str| {
        speech_cache_key(
            &project_id,
            &narrator,
            voice,
            voice_rev(rev),
            model,
            120,
            150,
            "en",
            delivery,
            text,
        )
    };
    assert_ne!(
        base,
        changed("voice-other", 3, "kokoro-local-v1", "calm", "Hello world")
    );
    assert_ne!(
        base,
        changed(
            "voice-narrator",
            4,
            "kokoro-local-v1",
            "calm",
            "Hello world"
        )
    );
    assert_ne!(
        base,
        changed(
            "voice-narrator",
            3,
            "kokoro-local-v2",
            "calm",
            "Hello world"
        )
    );
    assert_ne!(
        base,
        changed(
            "voice-narrator",
            3,
            "kokoro-local-v1",
            "excited",
            "Hello world"
        )
    );
    assert_ne!(
        base,
        changed(
            "voice-narrator",
            3,
            "kokoro-local-v1",
            "calm",
            "Hello world!"
        )
    );
    assert_eq!(
        base,
        speech_cache_key(
            &project_id,
            &narrator,
            "voice-narrator",
            voice_rev(3),
            "kokoro-local-v1",
            120,
            150,
            "en",
            "calm",
            "Hello world"
        )
    );
}

fn profile_with(pitch_hz: u32, rate_wpm: u32, language: &str) -> VoiceProfile {
    VoiceProfile::new(
        speaker("speaker-narrator"),
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v1",
        pitch_hz,
        rate_wpm,
        language,
    )
    .unwrap()
}

#[tokio::test]
async fn pitch_rate_and_language_change_key_and_regenerate_clip() {
    let project_id = project("proj-speech");
    let narrator = speaker("speaker-narrator");
    let base_key = speech_cache_key(
        &project_id,
        &narrator,
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v1",
        120,
        150,
        "en",
        "calm",
        "Same words here",
    );
    for (pitch, rate, language) in [(121u32, 150u32, "en"), (120, 151, "en"), (120, 150, "fr")] {
        let key = speech_cache_key(
            &project_id,
            &narrator,
            "voice-narrator",
            voice_rev(3),
            "kokoro-local-v1",
            pitch,
            rate,
            language,
            "calm",
            "Same words here",
        );
        assert_ne!(
            base_key, key,
            "pitch {pitch} rate {rate} language {language} must change the cache key"
        );
    }

    let (store, root) = test_store("voicefields");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);
    let base = adapter
        .synthesize_line(line("chunk:1", "line-1", "Same words here", "calm"))
        .await
        .unwrap();
    assert!(!base.from_cache);
    assert_eq!(base.cache_key, base_key);
    assert_eq!(probe.total_calls(), 1);

    // Each single-field profile change regenerates (no stale cache hit).
    for (tag, profile) in [
        ("pitch", profile_with(121, 150, "en")),
        ("rate", profile_with(120, 151, "en")),
        ("language", profile_with(120, 150, "fr")),
    ] {
        let variant_adapter = CachingSpeechAdapter::new(
            probe.clone(),
            store.clone(),
            project("proj-speech"),
            VoiceProfileRegistry::from_profiles(vec![profile]).unwrap(),
            MissingVoicePolicy::FailClosed,
        );
        let outcome = variant_adapter
            .synthesize_line(line("chunk:1", "line-1", "Same words here", "calm"))
            .await
            .unwrap();
        assert!(!outcome.from_cache, "{tag} change must regenerate the clip");
        assert_ne!(outcome.cache_key, base.cache_key, "{tag} change must rekey");
        assert_ne!(
            outcome.content_hash, base.content_hash,
            "{tag} change must produce a new clip"
        );
    }
    assert_eq!(probe.total_calls(), 4);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn cache_hit_is_readable_by_second_run_in_same_project_only() {
    let (store, root) = test_store("multirun");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let run1 = SpeechLineRequest::new(
        "chunk:1",
        "line-1",
        speaker("speaker-narrator"),
        voice_rev(3),
        "Shared across runs",
        "calm",
    )
    .with_run_id(RunId::new("run-1".to_string()).unwrap());
    let first = adapter.synthesize_line(run1).await.unwrap();
    assert!(!first.from_cache);
    assert_eq!(probe.total_calls(), 1);

    let run2 = SpeechLineRequest::new(
        "chunk:1",
        "line-1",
        speaker("speaker-narrator"),
        voice_rev(3),
        "Shared across runs",
        "calm",
    )
    .with_run_id(RunId::new("run-2".to_string()).unwrap());
    let hit = adapter.synthesize_line(run2).await.unwrap();
    assert!(hit.from_cache, "second run in same project must cache-hit");
    assert_eq!(hit.content_hash, first.content_hash);
    assert_eq!(probe.total_calls(), 1, "cache hit must not synthesize");

    let run2_auth = ReadAuthorization {
        project_id: project("proj-speech"),
        run_id: Some(RunId::new("run-2".to_string()).unwrap()),
    };
    let granted = store
        .grant(&hit.artifact_ref, &run2_auth)
        .await
        .expect("run-2 grant on project-wide cache artifact");
    assert_eq!(granted.project_id, project("proj-speech"));
    assert_eq!(granted.run_id, None, "shared cache grant is project-wide");
    let bytes = store
        .read(&hit.artifact_ref, &run2_auth)
        .await
        .expect("run-2 read on cache hit");
    assert!(decode_pcm16_wav(&bytes).is_ok());

    let other_project_auth = ReadAuthorization {
        project_id: project("project-b"),
        run_id: Some(RunId::new("run-2".to_string()).unwrap()),
    };
    assert!(
        matches!(
            store.grant(&hit.artifact_ref, &other_project_auth).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ),
        "another project must be rejected by grant"
    );
    assert!(
        matches!(
            store.read(&hit.artifact_ref, &other_project_auth).await,
            Err(ArtifactStoreError::Unauthorized { .. })
        ),
        "another project must be rejected by read"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn duration_guard_is_exact_millisecond_300_seconds() {
    let (store, root) = test_store("duration");
    let backend = RecordedSpeechBackend::new();
    let probe = backend.clone();
    // 8 kHz mono: 300_000 ms = 2_400_000 frames; 300_001 ms = 2_400_008.
    backend.register_recorded_clip(
        "line-exact",
        encode_pcm16_wav(&vec![7i16; 2_400_000], 1, 8_000),
    );
    backend.register_recorded_clip(
        "line-over",
        encode_pcm16_wav(&vec![7i16; 2_400_008], 1, 8_000),
    );
    let adapter = adapter(store.clone(), backend, MissingVoicePolicy::FailClosed);

    let exact = adapter
        .synthesize_line(line("chunk:1", "line-exact", "Exact bound words", "calm"))
        .await
        .unwrap();
    assert_eq!(exact.duration_ms, 300_000, "300_000 ms must pass");

    let err = adapter
        .synthesize_line(line("chunk:1", "line-over", "Over bound words", "calm"))
        .await
        .unwrap_err();
    assert!(
        matches!(err, SoundError::SynthesisFailed { .. }),
        "300_001 ms must be rejected, got {err:?}"
    );
    assert_eq!(probe.calls_for("line-over"), 1);
    assert!(!adapter.cache_contains(&speech_cache_key(
        &project("proj-speech"),
        &speaker("speaker-narrator"),
        "voice-narrator",
        voice_rev(3),
        "kokoro-local-v1",
        120,
        150,
        "en",
        "calm",
        "Over bound words",
    )));
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[tokio::test]
async fn local_backend_pipe_drain_is_bounded_by_process_deadline() {
    use std::os::unix::fs::PermissionsExt;

    let (store, root) = test_store("pipedrain");
    let _ = store;
    let script = root.join("hanging-speech.sh");
    std::fs::write(&script, "#!/bin/sh\nsleep 30 &\nexit 0\n").unwrap();
    let mut perms = std::fs::metadata(&script).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script, perms).unwrap();

    let backend =
        LocalCommandSpeechBackend::new(LocalSpeechConfig::new(&script, 1, 1_048_576).unwrap());
    let job = SpeechSynthesisJob {
        project_id: project("proj-speech"),
        run_id: None,
        speaker_id: speaker("speaker-narrator"),
        chunk_id: "chunk:1".to_string(),
        line_id: "line-hang".to_string(),
        line_text: "This drain must time out".to_string(),
        delivery: "calm".to_string(),
        voice: narrator_profile(),
        used_fallback: false,
        cancellation: CancellationToken::new(),
    };
    let started = std::time::Instant::now();
    let err = backend.synthesize_pcm(&job).await.unwrap_err();
    let elapsed = started.elapsed();
    assert!(
        matches!(
            err,
            SoundError::SynthesisFailed {
                retryable: true,
                ..
            }
        ),
        "expected typed retryable timeout error, got {err:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "descendant holding stdout must not hang the drain join, took {elapsed:?}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
