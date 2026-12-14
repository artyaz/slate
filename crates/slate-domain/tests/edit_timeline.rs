//! SLA-64 acceptance checks: assembling chunk outputs delivered in
//! any order into one versioned, frame-based edit timeline.

use slate_domain::*;

fn range(start: u32, end: u32) -> FrameRange {
    FrameRange::new(start, end).unwrap()
}
fn fps(v: u32) -> Fps {
    Fps::new(v).unwrap()
}
fn hash(fill: char) -> ContentHash {
    ContentHash::new(fill.to_string().repeat(64)).unwrap()
}
fn chunk(index: u32) -> ChunkId {
    ChunkId::timed(index).unwrap()
}

fn shot(shot_id: &str, beat_id: &str, local_start: u32, local_end: u32) -> LocalShotInterval {
    LocalShotInterval::new(
        shot_id.to_string(),
        beat_id.to_string(),
        range(local_start, local_end),
        Some(format!("artifact:{shot_id}")),
    )
}

fn voice_cue(cue_id: &str, shot_id: &str, start: u32, end: u32) -> LocalVoiceCue {
    LocalVoiceCue::new(
        cue_id.to_string(),
        "speaker:narrator".to_string(),
        format!("line:{cue_id}"),
        shot_id.to_string(),
        range(start, end),
        hash('a'),
    )
}

fn audio_track(track_id: &str, target: Option<&str>, start: u32, end: u32) -> LocalAudioTrackRef {
    LocalAudioTrackRef::new(
        track_id.to_string(),
        AudioLayer::Sfx,
        target.map(str::to_string),
        range(start, end),
        -60,
        hash('b'),
    )
}

/// The Last Drop as three 120-frame chunks at 24 fps. The bead contact
/// voice cue sits at local frame 108 of chunk:2, i.e. absolute 228.
fn last_drop_chunks() -> Vec<ChunkOutput> {
    vec![
        ChunkOutput::new(
            chunk(1),
            range(0, 120),
            vec![shot("shot:1", "beat:bead-waits", 0, 120)],
            vec![],
            vec![],
            vec![audio_track("track:room-tone-1", None, 0, 120)],
        ),
        ChunkOutput::new(
            chunk(2),
            range(120, 240),
            vec![shot("shot:2", "beat:bead-roll", 0, 120)],
            vec![LocalTransition::new(
                "transition:cut-1-2".to_string(),
                TransitionKind::Cut,
                0,
                0,
                "shot:1".to_string(),
                "shot:2".to_string(),
            )],
            vec![voice_cue("cue:contact-click", "shot:2", 108, 114)],
            vec![audio_track("track:bead-roll", Some("shot:2"), 0, 108)],
        ),
        ChunkOutput::new(
            chunk(3),
            range(240, 360),
            vec![shot("shot:3", "beat:flower-bloom", 0, 120)],
            vec![LocalTransition::new(
                "transition:cut-2-3".to_string(),
                TransitionKind::Crossfade,
                0,
                12,
                "shot:2".to_string(),
                "shot:3".to_string(),
            )],
            vec![],
            vec![audio_track("track:bloom-chime", Some("shot:3"), 0, 96)],
        ),
    ]
}

fn request(outputs: Vec<ChunkOutput>) -> EditAssemblyRequest {
    EditAssemblyRequest {
        expected_chunk_count: 3,
        fps: fps(24),
        edit_revision: Revision::new(7),
        short_id: ShortId::new("short:last-drop".to_string()).unwrap(),
        chunk_outputs: outputs,
    }
}

fn assemble(outputs: Vec<ChunkOutput>) -> Result<EditTimeline, EditTimelineError> {
    assemble_edit_timeline(&request(outputs))
}

#[test]
fn out_of_order_delivery_produces_identical_edit() {
    let chunks = last_drop_chunks();
    let by_index = |order: &[usize]| -> Vec<ChunkOutput> {
        order.iter().map(|i| chunks[*i].clone()).collect()
    };
    let edit_123 = assemble(by_index(&[0, 1, 2])).unwrap();
    let edit_312 = assemble(by_index(&[2, 0, 1])).unwrap();
    let edit_231 = assemble(by_index(&[1, 2, 0])).unwrap();

    assert_eq!(edit_123, edit_312);
    assert_eq!(edit_123, edit_231);
    assert_eq!(
        edit_123.canonical_fingerprint(),
        edit_312.canonical_fingerprint()
    );
    assert_eq!(
        edit_123.canonical_fingerprint(),
        edit_231.canonical_fingerprint()
    );
    assert_eq!(edit_123.fingerprint_hash(), edit_312.fingerprint_hash());
    assert_eq!(edit_123.fingerprint_hash().len(), 16);

    assert_eq!(edit_123.edit_revision, Revision::new(7));
    assert_eq!(edit_123.short_id.as_str(), "short:last-drop");
    assert_eq!(edit_123.fps, fps(24));
    assert_eq!(edit_123.total_frames, 360);
    assert_eq!(
        edit_123.source_chunk_ids,
        vec![chunk(1), chunk(2), chunk(3)]
    );

    let spans: Vec<(u32, u32)> = edit_123
        .shots
        .iter()
        .map(|s| (s.absolute_range.start(), s.absolute_range.end()))
        .collect();
    assert_eq!(spans, vec![(0, 120), (120, 240), (240, 360)]);

    // Source identifiers survive normalization.
    assert_eq!(edit_123.shots[0].shot_id, "shot:1");
    assert_eq!(edit_123.shots[0].source_chunk_id, chunk(1));
    assert_eq!(edit_123.shots[0].source_beat_id, "beat:bead-waits");
    assert_eq!(edit_123.shots[1].source_chunk_id, chunk(2));
    assert_eq!(edit_123.shots[1].source_beat_id, "beat:bead-roll");
    assert_eq!(edit_123.shots[2].source_chunk_id, chunk(3));
    assert_eq!(edit_123.shots[2].local_range, range(0, 120));
    assert_eq!(
        edit_123.shots[2].artifact_ref_id.as_deref(),
        Some("artifact:shot:3")
    );

    // Bead contact cue: local [108, 114) in chunk:2 -> absolute 228.
    let cue = &edit_123.voice_cues[0];
    assert_eq!(cue.cue_id, "cue:contact-click");
    assert_eq!(cue.source_chunk_id, chunk(2));
    assert_eq!(cue.source_shot_id, "shot:2");
    assert_eq!(cue.absolute_range, range(228, 234));
    assert_eq!(cue.speaker_id, "speaker:narrator");

    // Transitions normalized to absolute frames.
    assert_eq!(edit_123.transitions.len(), 2);
    assert_eq!(edit_123.transitions[0].at_frame, 120);
    assert_eq!(edit_123.transitions[0].kind, TransitionKind::Cut);
    assert_eq!(edit_123.transitions[1].at_frame, 240);
    assert_eq!(edit_123.transitions[1].kind, TransitionKind::Crossfade);
    assert_eq!(edit_123.transitions[1].duration_frames, 12);

    // Audio track references normalized and sorted by absolute start.
    let tracks: Vec<(&str, u32, u32)> = edit_123
        .audio_tracks
        .iter()
        .map(|t| {
            (
                t.track_id.as_str(),
                t.absolute_range.start(),
                t.absolute_range.end(),
            )
        })
        .collect();
    assert_eq!(
        tracks,
        vec![
            ("track:room-tone-1", 0, 120),
            ("track:bead-roll", 120, 228),
            ("track:bloom-chime", 240, 336),
        ]
    );
}

#[test]
fn missing_chunk_is_rejected() {
    let chunks = last_drop_chunks();
    let outputs = vec![chunks[0].clone(), chunks[2].clone()];
    assert_eq!(
        assemble(outputs),
        Err(EditTimelineError::MissingChunk { chunk_id: chunk(2) })
    );
}

#[test]
fn setup_chunk_in_cut_is_rejected() {
    let mut chunks = last_drop_chunks();
    chunks[1] = ChunkOutput::new(
        ChunkId::SETUP,
        range(120, 240),
        vec![shot("shot:2", "beat:bead-roll", 0, 120)],
        vec![],
        vec![],
        vec![],
    );
    assert_eq!(
        assemble(chunks),
        Err(EditTimelineError::SetupInCut {
            chunk_id: ChunkId::SETUP
        })
    );
}

#[test]
fn duplicate_chunk_shot_and_cue_ids_are_rejected() {
    let chunks = last_drop_chunks();
    let mut dup_chunk = chunks.clone();
    dup_chunk.push(chunks[0].clone());
    assert_eq!(
        assemble(dup_chunk),
        Err(EditTimelineError::DuplicateChunk { chunk_id: chunk(1) })
    );

    // Duplicate shot id across chunks.
    let mut dup_shot = last_drop_chunks();
    dup_shot[2].shots[0].shot_id = "shot:1".to_string();
    assert_eq!(
        assemble(dup_shot),
        Err(EditTimelineError::DuplicateShotId {
            shot_id: "shot:1".to_string()
        })
    );

    // Duplicate voice cue id across chunks.
    let mut dup_cue = last_drop_chunks();
    dup_cue[2]
        .voice_cues
        .push(voice_cue("cue:contact-click", "shot:3", 0, 6));
    assert_eq!(
        assemble(dup_cue),
        Err(EditTimelineError::DuplicateCueId {
            cue_id: "cue:contact-click".to_string()
        })
    );
}

#[test]
fn unknown_shot_references_are_rejected() {
    // Voice cue referencing a ghost shot.
    let mut by_cue = last_drop_chunks();
    by_cue[1].voice_cues[0].source_shot_id = "shot-99-ghost".to_string();
    assert_eq!(
        assemble(by_cue),
        Err(EditTimelineError::UnknownShotRef {
            shot_id: "shot-99-ghost".to_string()
        })
    );

    // Transition referencing a ghost shot.
    let mut by_transition = last_drop_chunks();
    by_transition[1].transitions[0].to_shot_id = "shot-99-ghost".to_string();
    assert_eq!(
        assemble(by_transition),
        Err(EditTimelineError::UnknownShotRef {
            shot_id: "shot-99-ghost".to_string()
        })
    );

    // Audio track referencing a ghost shot.
    let mut by_track = last_drop_chunks();
    by_track[2].audio_tracks[0].target_shot_id = Some("shot-99-ghost".to_string());
    assert_eq!(
        assemble(by_track),
        Err(EditTimelineError::UnknownShotRef {
            shot_id: "shot-99-ghost".to_string()
        })
    );
}

#[test]
fn cue_or_track_past_assembled_duration_is_rejected() {
    // Voice cue in chunk:3 extending one frame past the 360-frame edit.
    let mut by_cue = last_drop_chunks();
    by_cue[2]
        .voice_cues
        .push(voice_cue("cue:final-line", "shot:3", 114, 121));
    assert_eq!(
        assemble(by_cue),
        Err(EditTimelineError::CueExceedsDuration {
            cue_id: "cue:final-line".to_string(),
            cue_end: 361,
            total_frames: 360,
        })
    );

    // Audio track in chunk:3 extending past the edit end.
    let mut by_track = last_drop_chunks();
    by_track[2].audio_tracks = vec![audio_track("track:overlong", Some("shot:3"), 0, 121)];
    assert_eq!(
        assemble(by_track),
        Err(EditTimelineError::CueExceedsDuration {
            cue_id: "track:overlong".to_string(),
            cue_end: 361,
            total_frames: 360,
        })
    );
}

#[test]
fn exact_300s_ceiling_accepted_one_frame_over_rejected() {
    let mk = |end: u32| {
        vec![ChunkOutput::new(
            chunk(1),
            range(0, end),
            vec![shot("shot:1", "beat:only", 0, end)],
            vec![],
            vec![],
            vec![],
        )]
    };
    let req = |outputs: Vec<ChunkOutput>| EditAssemblyRequest {
        expected_chunk_count: 1,
        fps: fps(24),
        edit_revision: Revision::new(1),
        short_id: ShortId::new("short:max".to_string()).unwrap(),
        chunk_outputs: outputs,
    };
    let ok = assemble_edit_timeline(&req(mk(7_200))).unwrap();
    assert_eq!(ok.total_frames, 7_200);
    assert_eq!(
        assemble_edit_timeline(&req(mk(7_201))),
        Err(EditTimelineError::ExceedsMaxDuration {
            total_frames: 7_201,
            fps: 24,
            max_frames: 7_200,
        })
    );
}

#[test]
fn chunk_gaps_overlaps_and_shot_gaps_are_rejected() {
    // Gap between chunk frame ranges.
    let mut gap = last_drop_chunks();
    gap[1].frame_range = range(121, 240);
    assert!(matches!(
        assemble(gap),
        Err(EditTimelineError::ChunkRangeGap {
            expected_start: 120,
            actual_start: 121,
            ..
        })
    ));

    // Overlap between chunk frame ranges.
    let mut overlap = last_drop_chunks();
    overlap[1].frame_range = range(119, 240);
    assert!(matches!(
        assemble(overlap),
        Err(EditTimelineError::ChunkRangeOverlap {
            expected_start: 120,
            actual_start: 119,
            ..
        })
    ));

    // Shot intervals that do not cover the chunk locally.
    let mut shot_gap = last_drop_chunks();
    shot_gap[0].shots = vec![shot("shot:1", "beat:bead-waits", 0, 100)];
    assert!(matches!(
        assemble(shot_gap),
        Err(EditTimelineError::ShotIntervalMismatch { .. })
    ));

    // Invalid (control-character) shot id.
    let mut bad_id = last_drop_chunks();
    bad_id[0].shots[0].shot_id = "shot:1\ninjected".to_string();
    assert!(matches!(
        assemble(bad_id),
        Err(EditTimelineError::InvalidIdentifier {
            field: "shot_id",
            ..
        })
    ));
}
