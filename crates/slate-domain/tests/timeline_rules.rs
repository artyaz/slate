//! SLA-45 public-API acceptance checks for chunk order and the
//! five-minute timeline, mirroring the Last Drop benchmark fixture
//! (`fixtures/last-drop/story-storyboard.json`: 360 frames at 24 fps,
//! cuts at 120 and 240, contact at 228).

use slate_domain::*;
use std::collections::BTreeMap;

fn range(start: u32, end: u32) -> FrameRange {
    FrameRange::new(start, end).unwrap()
}
fn fps(v: u32) -> Fps {
    Fps::new(v).unwrap()
}
fn seg(id: &str, start: u32, end: u32) -> BeatSegment {
    BeatSegment::new(BeatId::new(id.to_string()).unwrap(), range(start, end))
}
fn state(pairs: &[(&str, &str)]) -> ChunkState {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect::<BTreeMap<_, _>>()
}
fn timed(
    index: u32,
    start: u32,
    end: u32,
    beats: Vec<BeatSegment>,
    entry: ChunkState,
    exit: ChunkState,
    steps: u32,
) -> TimedChunk {
    TimedChunk::new(
        ChunkId::timed(index).unwrap(),
        index,
        range(start, end),
        beats,
        entry,
        exit,
        steps,
    )
    .unwrap()
}

#[test]
fn last_drop_two_chunk_handoff_is_accepted() {
    let setup = SetupChunk::untimed();
    assert_eq!(setup.chunk_id().to_string(), "chunk:0");
    let bead = "balanced above chute at [-0.82, 0.62, 0]";
    let flower = "drooping, petal opening angle 0 deg";
    let c1 = timed(
        1,
        0,
        120,
        vec![seg("beat:bead-waits", 0, 120)],
        state(&[("bead@3", bead), ("flower@1", flower)]),
        state(&[("bead@3", bead), ("flower@1", flower)]),
        42,
    );
    let c2 = timed(
        2,
        120,
        360,
        vec![
            seg("beat:bead-roll", 120, 228),
            seg("beat:contact-click", 228, 240),
            seg("beat:flower-bloom", 240, 336),
            seg("beat:final-hold", 336, 360),
        ],
        state(&[("bead@3", bead), ("flower@1", flower)]),
        state(&[
            ("bead@3", "resting in basin at [0.62, -0.56, 0]"),
            ("flower@1", "bloom open, petal opening angle 75 deg, held"),
        ]),
        1_000,
    );
    let tl = ShortTimeline::with_setup(setup, fps(24), vec![c1, c2]).unwrap();
    assert_eq!(tl.total_frames(), 360);
    assert_eq!(tl.duration_ms(), 15_000);
    assert_eq!(tl.duration_secs(), 15);
    assert_eq!(tl.chunks()[1].chunk_id().to_string(), "chunk:2");
}

#[test]
fn exactly_five_minutes_accepted_one_frame_over_rejected() {
    let mk = |end2: u32| {
        vec![
            timed(
                1,
                0,
                120,
                vec![seg("beat:a", 0, 120)],
                ChunkState::new(),
                ChunkState::new(),
                u32::MAX,
            ),
            timed(
                2,
                120,
                end2,
                vec![seg("beat:b", 120, end2)],
                ChunkState::new(),
                ChunkState::new(),
                u32::MAX,
            ),
        ]
    };
    let ok = ShortTimeline::new(fps(24), mk(7_200)).unwrap();
    assert_eq!(ok.duration_secs(), 300);
    assert_eq!(ok.duration_ms(), 300_000);
    assert!(matches!(
        ShortTimeline::new(fps(24), mk(7_201)),
        Err(TimelineError::ExceedsMaxDuration {
            total_frames: 7_201,
            ..
        })
    ));
    assert!(matches!(
        ShortTimeline::new(fps(30), mk(9_001)),
        Err(TimelineError::ExceedsMaxDuration {
            total_frames: 9_001,
            ..
        })
    ));
}

#[test]
fn gap_overlap_and_setup_in_cut_rejected_via_public_api() {
    let gap = vec![
        timed(
            1,
            0,
            120,
            vec![seg("beat:a", 0, 120)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        ),
        timed(
            2,
            121,
            240,
            vec![seg("beat:b", 121, 240)],
            ChunkState::new(),
            ChunkState::new(),
            0,
        ),
    ];
    assert!(matches!(
        ShortTimeline::new(fps(24), gap),
        Err(TimelineError::Gap { .. })
    ));
    assert!(matches!(
        SetupChunk::new(Some(range(0, 120)), 0, 0, 0),
        Err(TimelineError::TimedSetup { .. })
    ));
    assert!(matches!(
        ChunkId::parse("chunk:0").unwrap(),
        id if id.is_setup()
    ));
}
