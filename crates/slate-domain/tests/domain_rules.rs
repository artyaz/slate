use slate_domain::*;

fn range(start: u32, end: u32) -> FrameRange {
    FrameRange::new(start, end).unwrap()
}
fn fps24() -> Fps {
    Fps::new(24).unwrap()
}
fn beat(id: &str, start: u32, end: u32, speaker: Option<&str>) -> Beat {
    Beat::new(
        BeatId::new(id.to_string()).unwrap(),
        range(start, end),
        speaker.map(|s| SpeakerId::new(s.to_string()).unwrap()),
    )
}

#[test]
fn frame_range_invariants() {
    assert_eq!(FrameRange::new(0, 120).unwrap().len(), 120);
    assert!(FrameRange::new(1, 0).is_err());
    assert!(FrameRange::new(5, 5).is_err());
    let r = range(0, 360);
    assert!(r.contains(359));
    assert!(!r.contains(360));
}

#[test]
fn fps_and_id_invariants() {
    assert!(matches!(
        Fps::new(0),
        Err(DomainError::InvalidFps { value: 0 })
    ));
    assert_eq!(fps24().value(), 24);
    assert!(matches!(
        ProjectId::new(String::new()),
        Err(DomainError::EmptyIdentifier { .. })
    ));
    assert!(matches!(
        RunId::new("  ".to_string()),
        Err(DomainError::EmptyIdentifier { .. })
    ));
    assert_eq!(ProjectId::new("p1".to_string()).unwrap().as_str(), "p1");
}

#[test]
fn content_hash_shape() {
    let good = "a".repeat(64);
    assert!(ContentHash::new(good).is_ok());
    assert!(ContentHash::new("A".repeat(64)).is_err());
    assert!(ContentHash::new("abc".to_string()).is_err());
    assert!(ContentHash::new("g".repeat(64)).is_err());
}

#[test]
fn duration_boundaries() {
    assert!(validate_duration(7200, fps24()).is_ok());
    assert!(matches!(
        validate_duration(7201, fps24()),
        Err(DomainError::DurationExceeded { .. })
    ));
    assert!(matches!(
        validate_duration(0, fps24()),
        Err(DomainError::EmptyCut)
    ));
    assert!(validate_duration(360, fps24()).is_ok());
}

#[test]
fn exact_contiguous_coverage() {
    assert_eq!(
        assert_full_coverage(&[range(0, 120), range(120, 360)]).unwrap(),
        360
    );
    assert!(matches!(
        assert_full_coverage(&[range(0, 120), range(240, 360)]),
        Err(DomainError::Gap { .. })
    ));
    assert!(matches!(
        assert_full_coverage(&[range(0, 240), range(120, 360)]),
        Err(DomainError::Overlap { .. })
    ));
    assert!(matches!(
        assert_full_coverage(&[]),
        Err(DomainError::EmptyCut)
    ));
    // Unsorted input still tiles exactly.
    assert_eq!(
        assert_full_coverage(&[range(120, 360), range(0, 120)]).unwrap(),
        360
    );
}

#[test]
fn beat_validation_unique_speakers_and_duration() {
    let mira = SpeakerId::new("char:mira@1".to_string()).unwrap();
    let beats = vec![
        beat("b1", 0, 120, Some("char:mira@1")),
        beat("b2", 120, 360, None),
    ];
    assert!(validate_beats(&beats, std::slice::from_ref(&mira), fps24()).is_ok());

    let dup = vec![beat("b1", 0, 120, None), beat("b1", 120, 360, None)];
    assert!(matches!(
        validate_beats(&dup, &[], fps24()),
        Err(DomainError::DuplicateBeatId { .. })
    ));

    let unknown = vec![beat("b1", 0, 360, Some("char:ghost@1"))];
    assert!(matches!(
        validate_beats(&unknown, &[], fps24()),
        Err(DomainError::UnknownSpeaker { .. })
    ));

    let overlong = vec![beat("b1", 0, 7201, None)];
    assert!(matches!(
        validate_beats(&overlong, &[], fps24()),
        Err(DomainError::DurationExceeded { .. })
    ));
}

#[test]
fn chunk0_must_be_untimed() {
    assert!(validate_untimed_chunk0(0, false, false).is_ok());
    assert!(matches!(
        validate_untimed_chunk0(1, false, false),
        Err(DomainError::Chunk0HasScreenTime { .. })
    ));
    assert!(validate_untimed_chunk0(0, true, false).is_err());
    assert!(validate_chunk0_has_no_screen_time(Some(range(0, 10)), false, false).is_err());
    assert!(validate_chunk0_has_no_screen_time(None, false, false).is_ok());
}

#[test]
fn default_deny_permissions() {
    assert!(check_tool_allowed(&[], "publish").is_err());
    assert!(check_tool_allowed(&["read".to_string()], "publish").is_err());
    assert!(check_tool_allowed(&["read".to_string()], "read").is_ok());
}

#[test]
fn spend_transitions_and_replay() {
    let reserved = ReservationState::Reserved;
    assert!(reserved
        .transition(&ReservationState::Settled {
            actual_minor: MinorUnits::new(5)
        })
        .is_ok());
    let settled = ReservationState::Settled {
        actual_minor: MinorUnits::new(5),
    };
    assert!(settled.is_terminal());
    // Exact replay ok, conflicting terminal transition rejected.
    assert!(settled.transition(&settled.clone()).is_ok());
    assert!(settled.transition(&ReservationState::Released).is_err());
    assert!(ReservationState::UnknownOutcomeRetained
        .transition(&ReservationState::Released)
        .is_ok());
}

#[test]
fn lifecycle_dispatchable_only_when_active() {
    assert!(RunLifecycle::Active.is_dispatchable());
    assert!(!RunLifecycle::Cancelled.is_dispatchable());
    assert!(!RunLifecycle::ResumableStop.is_dispatchable());
    assert!(!RunLifecycle::OverageLatched.is_dispatchable());
    assert!(!RunLifecycle::Succeeded.is_dispatchable());
}

#[test]
fn cancellation_token_shares_state() {
    let token = CancellationToken::new();
    let clone = token.clone();
    assert!(!clone.is_cancelled());
    token.cancel();
    assert!(clone.is_cancelled());
    assert_eq!(token, clone);
}

#[test]
fn ids_reject_control_characters_and_revision_overflow_is_error() {
    for bad in [
        "a\nb",
        "a\rb",
        "a\tb",
        "a\u{0}b",
        "a\u{2028}b",
        "a\u{2029}b",
        "a\u{7f}b",
    ] {
        assert!(
            matches!(
                ProjectId::new(bad.to_string()),
                Err(DomainError::InvalidIdentifier { .. })
            ),
            "should reject {bad:?}"
        );
        assert!(RunId::new(bad.to_string()).is_err());
        assert!(RequestKey::new(bad.to_string()).is_err());
        assert!(SpeakerId::new(bad.to_string()).is_err());
    }
    assert!(matches!(
        Revision::new(u64::MAX).next(),
        Err(DomainError::RevisionOverflow)
    ));
    assert_eq!(Revision::new(41).next().unwrap(), Revision::new(42));
    // Terminal lifecycle states have no outgoing transitions.
    for terminal in [RunLifecycle::Succeeded, RunLifecycle::Cancelled] {
        for next in [
            RunLifecycle::Active,
            RunLifecycle::ResumableStop,
            RunLifecycle::OverageLatched,
            RunLifecycle::Succeeded,
            RunLifecycle::Cancelled,
        ] {
            assert!(!terminal.can_transition_to(next));
        }
    }
    assert!(RunLifecycle::Active.can_transition_to(RunLifecycle::OverageLatched));
    assert!(!RunLifecycle::OverageLatched.can_transition_to(RunLifecycle::Active));
}

#[test]
fn invalid_content_hash_display_escapes_control_characters() {
    let err = ContentHash::new("bad\r\n\x1b[31mhash".to_string()).unwrap_err();
    let shown = err.to_string();
    assert!(!shown.contains('\r'), "raw CR in: {shown:?}");
    assert!(!shown.contains('\n'), "raw LF in: {shown:?}");
    assert!(!shown.contains('\x1b'), "raw ESC in: {shown:?}");
    assert!(
        shown.contains("\\r") || shown.contains("\\u{"),
        "got: {shown:?}"
    );
    let denied = DomainError::ToolDenied {
        tool: "x\r\n\x1b[31my".to_string(),
    }
    .to_string();
    assert!(
        !denied.contains('\r') && !denied.contains('\n') && !denied.contains('\x1b'),
        "got: {denied:?}"
    );
}
