//! SLA-76: fit measured dialogue and subtitles to shot timing.

use slate_media::{
    encode_pcm16_wav, fit_dialogue_and_subtitles, measured_audio_ms_from_wav, render_srt,
    render_webvtt, BeatTimingSlot, DialogueTimingError, DialogueTimingOutcome,
    DialogueTimingRequest, MeasuredDialogueLine, RetimingPolicy,
};

fn policy(borrow: bool) -> RetimingPolicy {
    RetimingPolicy {
        max_speedup_ratio: 1.15,
        min_gap_between_lines_ms: 100,
        allow_borrow_slack_within_beat: borrow,
    }
}

/// Last Drop layout at 24 fps / 360 frames (15.0 s): beat 1 silent
/// action [0,120), beats 2 and 3 spoken [120,240) and [240,360).
fn last_drop_beats() -> Vec<BeatTimingSlot> {
    vec![
        BeatTimingSlot::new("beat-1", (0, 120), true),
        BeatTimingSlot::new("beat-2", (120, 240), false),
        BeatTimingSlot::new("beat-3", (240, 360), false),
    ]
}

fn line(
    line_id: &str,
    beat_id: &str,
    speaker_id: &str,
    text: &str,
    allocated_range: (u32, u32),
    measured_audio_ms: u64,
) -> MeasuredDialogueLine {
    MeasuredDialogueLine::new(
        line_id,
        beat_id,
        speaker_id,
        text,
        allocated_range,
        measured_audio_ms,
    )
}

fn approved(request: &DialogueTimingRequest) -> slate_media::ApprovedDialoguePlan {
    match fit_dialogue_and_subtitles(request).expect("fit succeeds") {
        DialogueTimingOutcome::Approved(plan) => plan,
        DialogueTimingOutcome::NeedsShorterLine(_) => panic!("expected Approved"),
    }
}

#[test]
fn normal_fit_preserves_speaker_order_and_generates_srt_and_webvtt() {
    let request = DialogueTimingRequest::new(
        24,
        360,
        last_drop_beats(),
        vec![
            line(
                "line-1",
                "beat-2",
                "narrator",
                "The bead rolls down.",
                (120, 144),
                800,
            ),
            line(
                "line-2",
                "beat-3",
                "narrator",
                "It lands in the basin.",
                (240, 264),
                900,
            ),
        ],
        policy(false),
    );
    let plan = approved(&request);
    assert_eq!(plan.edit_duration_ms, 15_000);
    assert_eq!(plan.clips.len(), 2);
    assert_eq!(plan.caption_cues.len(), 2);
    // Speaker order preserved with the policy gap.
    assert!(plan.clips[0].end_ms <= plan.clips[1].start_ms);
    assert_eq!(plan.clips[0].start_ms, 5_000);
    assert_eq!(plan.clips[0].end_ms, 5_800);
    assert_eq!(plan.clips[0].speed_ratio, 1.0);
    assert_eq!(plan.clips[1].start_ms, 10_000);
    assert!(plan.clips.iter().all(|c| c.end_ms <= plan.edit_duration_ms));
    assert!(plan
        .caption_cues
        .iter()
        .all(|c| c.end_ms <= plan.edit_duration_ms));

    let srt = render_srt(&plan);
    assert!(
        srt.contains("1\n00:00:05,000 --> 00:00:05,800\nThe bead rolls down.\n"),
        "{srt}"
    );
    assert!(
        srt.contains("2\n00:00:10,000 --> 00:00:10,900\nIt lands in the basin.\n"),
        "{srt}"
    );

    let vtt = render_webvtt(&plan);
    assert!(vtt.starts_with("WEBVTT\n"));
    assert!(
        vtt.contains("00:00:05.000 --> 00:00:05.800\nThe bead rolls down.\n"),
        "{vtt}"
    );
    assert!(vtt.contains("00:00:10.000 --> 00:00:10.900"), "{vtt}");
}

#[test]
fn moderately_overlong_line_is_retimed_without_truncation() {
    // 1100 ms measured in a 1000 ms slot (24 frames @ 24 fps), ceiling 1.15.
    let request = DialogueTimingRequest::new(
        24,
        24,
        vec![BeatTimingSlot::new("beat-1", (0, 24), false)],
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "A little bit too long to stay put.",
            (0, 24),
            1100,
        )],
        policy(false),
    );
    let plan = approved(&request);
    assert_eq!(plan.clips.len(), 1);
    let clip = &plan.clips[0];
    assert!(
        (clip.speed_ratio - 1.10).abs() < 1e-9,
        "speed {}",
        clip.speed_ratio
    );
    assert_eq!(clip.start_ms, 0);
    assert_eq!(clip.end_ms, 1000);
    assert!(clip.end_ms <= 1000);
    // Full untruncated text preserved in clip and caption.
    assert_eq!(clip.text, "A little bit too long to stay put.");
    assert_eq!(
        plan.caption_cues[0].text,
        "A little bit too long to stay put."
    );
    assert_eq!(plan.caption_cues[0].end_ms, 1000);
}

#[test]
fn severely_overlong_line_requests_shorter_line_without_truncation() {
    // 4000 ms measured in an 1800 ms slot (45 frames @ 25 fps).
    let request = DialogueTimingRequest::new(
        25,
        45,
        vec![BeatTimingSlot::new("beat-1", (0, 45), false)],
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "one two three four five six seven eight",
            (0, 45),
            4000,
        )],
        policy(false),
    );
    match fit_dialogue_and_subtitles(&request).expect("fit succeeds") {
        DialogueTimingOutcome::NeedsShorterLine(requests) => {
            assert_eq!(requests.len(), 1);
            let rewrite = &requests[0];
            assert_eq!(rewrite.line_id, "line-1");
            assert_eq!(rewrite.beat_id, "beat-1");
            assert_eq!(rewrite.speaker_id, "narrator");
            assert_eq!(rewrite.measured_audio_ms, 4000);
            // floor(1800 * 1.15) == 2070 exactly (integer ratio math).
            assert_eq!(rewrite.max_fittable_ms, 2070);
            // floor(8 words * 2070 / 4000) == 4.
            assert_eq!(rewrite.target_max_words, 4);
        }
        DialogueTimingOutcome::Approved(_) => panic!("expected NeedsShorterLine"),
    }
}

#[test]
fn edit_boundary_guard_never_runs_past_edit_end() {
    // Line allocated in the final second of the 15.0 s / 360-frame edit.
    let beats = vec![BeatTimingSlot::new("beat-1", (0, 360), false)];
    // 1300 ms in the final 1000 ms slot: ratio 1.30 > 1.15 -> rewrite,
    // never an overflowing placement.
    let over = DialogueTimingRequest::new(
        24,
        360,
        beats.clone(),
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "Too long at the end.",
            (336, 360),
            1300,
        )],
        policy(true),
    );
    match fit_dialogue_and_subtitles(&over).expect("fit succeeds") {
        DialogueTimingOutcome::NeedsShorterLine(requests) => {
            assert_eq!(requests[0].max_fittable_ms, 1150);
        }
        DialogueTimingOutcome::Approved(plan) => {
            panic!("approved with overflow: {:?}", plan.clips[0].end_ms)
        }
    }
    // 1100 ms in the same slot: bounded retiming ends exactly at 15_000 ms.
    let fits = DialogueTimingRequest::new(
        24,
        360,
        beats,
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "Fits at the very end.",
            (336, 360),
            1100,
        )],
        policy(true),
    );
    let plan = approved(&fits);
    assert_eq!(plan.clips[0].end_ms, 15_000);
    assert_eq!(plan.caption_cues[0].end_ms, 15_000);
    assert!(render_srt(&plan).contains("00:00:15,000"));
    assert!(render_webvtt(&plan).contains("00:00:15.000"));
}

#[test]
fn silent_beats_stay_silent_and_speech_there_is_rejected() {
    let request = DialogueTimingRequest::new(
        24,
        360,
        last_drop_beats(),
        vec![
            line(
                "line-1",
                "beat-2",
                "narrator",
                "Narration over shot two.",
                (120, 144),
                900,
            ),
            line(
                "line-2",
                "beat-3",
                "narrator",
                "Narration over shot three.",
                (240, 264),
                900,
            ),
        ],
        policy(false),
    );
    let plan = approved(&request);
    // Beat 1 is silent action [0, 120) frames == [0, 5000) ms:
    // zero clips and zero captions overlap it.
    let silent = &last_drop_beats()[0];
    assert!(!plan.overlaps_silent_beat(silent));
    assert!(plan.clips.iter().all(|c| c.start_ms >= 5_000));
    assert!(plan.caption_cues.iter().all(|c| c.start_ms >= 5_000));
    assert_eq!(
        plan.clips.iter().filter(|c| c.beat_id == "beat-1").count(),
        0
    );
    assert_eq!(
        plan.caption_cues
            .iter()
            .filter(|c| c.beat_id == "beat-1")
            .count(),
        0
    );

    // Assigning a line to the silent beat is rejected outright.
    let bad = DialogueTimingRequest::new(
        24,
        360,
        last_drop_beats(),
        vec![line(
            "line-x",
            "beat-1",
            "narrator",
            "Should never be spoken.",
            (0, 24),
            500,
        )],
        policy(false),
    );
    let err = fit_dialogue_and_subtitles(&bad).expect_err("speech in silent beat rejected");
    assert!(
        matches!(err, DialogueTimingError::SpeechInSilentBeat { .. }),
        "{err:?}"
    );
    if let DialogueTimingError::SpeechInSilentBeat { line_id, beat_id } = &err {
        assert_eq!(line_id, "line-x");
        assert_eq!(beat_id, "beat-1");
    }
}

#[test]
fn zero_line_silent_story_succeeds_with_empty_captions() {
    let beats = vec![
        BeatTimingSlot::new("beat-1", (0, 120), true),
        BeatTimingSlot::new("beat-2", (120, 240), true),
        BeatTimingSlot::new("beat-3", (240, 360), true),
    ];
    let request = DialogueTimingRequest::new(24, 360, beats, vec![], policy(false));
    let plan = approved(&request);
    assert!(plan.clips.is_empty());
    assert!(plan.cues.is_empty());
    assert!(plan.captions.is_empty());
    assert!(plan.caption_cues.is_empty());
    assert_eq!(render_srt(&plan), "");
    assert!(render_webvtt(&plan).starts_with("WEBVTT"));
}

#[test]
fn borrow_slack_within_beat_fits_without_speedup_but_never_enters_silent_beat() {
    // 1200 ms measured in a 1000 ms allocation inside a 2000 ms beat.
    let beats = vec![
        BeatTimingSlot::new("beat-1", (0, 48), false),
        BeatTimingSlot::new("beat-2", (48, 72), true),
    ];
    let line1 = line(
        "line-1",
        "beat-1",
        "narrator",
        "Borrow a little room.",
        (0, 24),
        1200,
    );
    let no_borrow =
        DialogueTimingRequest::new(24, 72, beats.clone(), vec![line1.clone()], policy(false));
    assert!(matches!(
        fit_dialogue_and_subtitles(&no_borrow).expect("fit"),
        DialogueTimingOutcome::NeedsShorterLine(_)
    ));
    let borrow = DialogueTimingRequest::new(24, 72, beats.clone(), vec![line1], policy(true));
    let plan = approved(&borrow);
    assert_eq!(plan.clips[0].speed_ratio, 1.0);
    assert_eq!(plan.clips[0].end_ms, 1200);
    assert!(plan.clips[0].end_ms <= 2000);

    // 2500 ms cannot fit even borrowing to the beat end (2000 ms),
    // and borrowing may never intrude on the silent next beat.
    let too_long = DialogueTimingRequest::new(
        24,
        72,
        beats,
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "Way too long here.",
            (0, 24),
            2500,
        )],
        policy(true),
    );
    match fit_dialogue_and_subtitles(&too_long).expect("fit") {
        DialogueTimingOutcome::NeedsShorterLine(requests) => {
            assert_eq!(requests[0].max_fittable_ms, 2300); // floor(2000*1.15)
        }
        DialogueTimingOutcome::Approved(plan) => panic!("overflow {:?}", plan.clips[0].end_ms),
    }
}

#[test]
fn sequential_speakers_keep_minimum_gap() {
    // Back-to-back allocations: second speaker starts 100 ms after
    // the first ends, and its window shrinks accordingly.
    let request = DialogueTimingRequest::new(
        24,
        48,
        vec![BeatTimingSlot::new("beat-1", (0, 48), false)],
        vec![
            line(
                "line-1",
                "beat-1",
                "alice",
                "First speaker line.",
                (0, 24),
                1000,
            ),
            line(
                "line-2",
                "beat-1",
                "bob",
                "Second speaker line.",
                (24, 48),
                900,
            ),
        ],
        policy(false),
    );
    let plan = approved(&request);
    assert_eq!(plan.clips[0].end_ms, 1000);
    assert_eq!(plan.clips[1].start_ms, 1100);
    assert_eq!(plan.clips[1].end_ms, 2000);
    assert!(plan.clips[0].end_ms + 100 <= plan.clips[1].start_ms);
}

#[test]
fn caption_text_is_sanitized_against_malformed_cue_breaks() {
    let request = DialogueTimingRequest::new(
        24,
        24,
        vec![BeatTimingSlot::new("beat-1", (0, 24), false)],
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "hello\nworld\r\nagain\u{0007}now",
            (0, 24),
            500,
        )],
        policy(false),
    );
    let plan = approved(&request);
    // Clip text keeps the original line; caption text is sanitized.
    assert!(plan.clips[0].text.contains('\n'));
    assert_eq!(plan.caption_cues[0].text, "hello world again now");
    let srt = render_srt(&plan);
    assert!(srt.contains("hello world again now"));
    assert!(!srt.contains("hello\nworld"));
    // Exactly one timestamp arrow in the whole SRT output.
    assert_eq!(srt.matches(" --> ").count(), 1);
}

#[test]
fn invalid_inputs_are_rejected() {
    let base_beats = vec![BeatTimingSlot::new("beat-1", (0, 24), false)];
    let good_line = line("line-1", "beat-1", "narrator", "Hello there.", (0, 24), 500);

    // fps == 0
    let req = DialogueTimingRequest::new(
        0,
        24,
        base_beats.clone(),
        vec![good_line.clone()],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::InvalidFps)
    ));

    // Edit longer than fps * 300.
    let req =
        DialogueTimingRequest::new(24, 24 * 300 + 1, base_beats.clone(), vec![], policy(false));
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::EditTooLong { .. })
    ));

    // Non-contiguous beats (gap) and beats not covering the edit.
    let req = DialogueTimingRequest::new(
        24,
        48,
        vec![
            BeatTimingSlot::new("a", (0, 12), false),
            BeatTimingSlot::new("b", (24, 48), false),
        ],
        vec![],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::NonContiguousBeats)
    ));

    // Invalid policies: 1.0 (not > 1.0), 1.26 (past the bound), NaN.
    for bad_ratio in [1.0, 1.26, f64::NAN] {
        let bad = RetimingPolicy {
            max_speedup_ratio: bad_ratio,
            ..policy(false)
        };
        let req =
            DialogueTimingRequest::new(24, 24, base_beats.clone(), vec![good_line.clone()], bad);
        assert!(matches!(
            fit_dialogue_and_subtitles(&req),
            Err(DialogueTimingError::InvalidPolicy { .. })
        ));
    }
    assert!(RetimingPolicy::new(1.25, 100, false).is_ok());
    assert!(RetimingPolicy::new(1.0, 100, false).is_err());

    // Duplicate line ids.
    let req = DialogueTimingRequest::new(
        24,
        24,
        base_beats.clone(),
        vec![good_line.clone(), good_line.clone()],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::DuplicateLineId { .. })
    ));

    // Empty text.
    let req = DialogueTimingRequest::new(
        24,
        24,
        base_beats.clone(),
        vec![line("line-1", "beat-1", "narrator", "   ", (0, 24), 500)],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::EmptyText { .. })
    ));

    // Unknown beat.
    let req = DialogueTimingRequest::new(
        24,
        24,
        base_beats.clone(),
        vec![line("line-1", "nope", "narrator", "Hello.", (0, 24), 500)],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::UnknownBeat { .. })
    ));

    // Allocation outside its beat.
    let req = DialogueTimingRequest::new(
        24,
        48,
        vec![BeatTimingSlot::new("beat-1", (0, 48), false)],
        vec![line(
            "line-1",
            "beat-1",
            "narrator",
            "Hello.",
            (24, 49),
            500,
        )],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::InvalidAllocatedRange { .. })
    ));

    // Out-of-order (overlapping) allocations.
    let req = DialogueTimingRequest::new(
        24,
        48,
        vec![BeatTimingSlot::new("beat-1", (0, 48), false)],
        vec![
            line("line-1", "beat-1", "alice", "First.", (12, 36), 500),
            line("line-2", "beat-1", "bob", "Second.", (24, 48), 500),
        ],
        policy(false),
    );
    assert!(matches!(
        fit_dialogue_and_subtitles(&req),
        Err(DialogueTimingError::OutOfOrderLines { .. })
    ));
}

#[test]
fn measured_audio_ms_decodes_from_wav_bytes() {
    // 16_000 mono samples at 16 kHz == 1000 ms exactly.
    let samples = vec![0i16; 16_000];
    let wav = encode_pcm16_wav(&samples, 1, 16_000);
    assert_eq!(measured_audio_ms_from_wav(&wav).expect("wav decodes"), 1000);

    let line = MeasuredDialogueLine::from_wav(
        "line-1",
        "beat-1",
        "narrator",
        "Measured from wav.",
        (0, 24),
        &wav,
    )
    .expect("line builds");
    assert_eq!(line.measured_audio_ms, 1000);

    assert!(measured_audio_ms_from_wav(b"not a wav").is_err());
}

#[test]
fn edit_duration_uses_exact_floor_frame_math() {
    // floor(360 * 1000 / 24) == 15_000; floor(100 * 1000 / 24) == 4166.
    let req = DialogueTimingRequest::new(24, 360, last_drop_beats(), vec![], policy(false));
    assert_eq!(req.edit_duration_ms(), Some(15_000));
    let req = DialogueTimingRequest::new(
        24,
        100,
        vec![BeatTimingSlot::new("b", (0, 100), true)],
        vec![],
        policy(false),
    );
    assert_eq!(req.edit_duration_ms(), Some(4166));
}
