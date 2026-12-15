// Exercise the same pure report filter in Linux CI; no WinRT or media player.
#[path = "../src/media/timeline.rs"]
mod timeline;
use timeline::{Report, Timeline};
use vk_core::monitor::MusicProgress;

const SECOND: i64 = 10_000_000;
const SONG: Report = Report {
    start: 5 * SECOND,
    end: 205 * SECOND,
    min_seek: 5 * SECOND,
    max_seek: 205 * SECOND,
    position: 5 * SECOND,
    updated: 10,
};

#[test]
fn nonzero_start_pause_forward_and_backward_seek_only_follow_reports() {
    let mut session = Timeline::default();
    assert_eq!(session.observe(true, Some(SONG)), None);
    for (updated, offset, ms) in [
        (10, 0, 0),
        (11, 12 * SECOND + 3_456_789, 12_345),
        (11, 12 * SECOND + 3_456_789, 12_345),
        (12, 200 * SECOND, 200_000),
        (13, SECOND, 1_000),
    ] {
        let report = Report {
            position: SONG.start + offset,
            updated,
            ..SONG
        };
        assert_eq!(
            session.observe(false, Some(report)),
            Some(MusicProgress {
                position_ms: ms,
                duration_ms: 200_000,
            })
        );
    }
    assert_eq!(session.observe(false, None), None);
    assert_eq!(session.observe(false, Some(SONG)), None); // late
    assert_eq!(
        session.observe(
            false,
            Some(Report {
                updated: 13,
                ..SONG
            })
        ),
        None
    ); // contradictory
}

#[test]
fn missing_invalid_and_moving_windows_do_not_reuse_or_invent_progress() {
    for sample in [
        Report { updated: 0, ..SONG },
        Report {
            start: -1,
            min_seek: -1,
            ..SONG
        },
        Report {
            end: SONG.start,
            max_seek: SONG.start,
            ..SONG
        },
        Report {
            end: SONG.start - 1,
            max_seek: SONG.start - 1,
            ..SONG
        },
        Report {
            end: i64::MAX,
            max_seek: i64::MAX,
            ..SONG
        },
        Report {
            position: SONG.start - 1,
            ..SONG
        },
        Report {
            position: SONG.end + 1,
            ..SONG
        },
        Report {
            min_seek: SONG.start + SECOND,
            ..SONG
        },
        Report {
            max_seek: SONG.end - SECOND,
            ..SONG
        },
    ] {
        let mut session = Timeline::default();
        for _ in 0..2 {
            assert_eq!(session.observe(false, Some(sample)), None);
        }
    }
    let mut session = Timeline::default();
    for i in 1..=4 {
        let live = Report {
            start: i * SECOND,
            end: (i + 30) * SECOND,
            position: (i + 29) * SECOND,
            min_seek: 0,
            max_seek: 0,
            updated: i,
        };
        assert_eq!(session.observe(false, Some(live)), None);
    }
}

#[test]
fn new_track_needs_its_own_timestamp_and_new_session_has_independent_history() {
    let mut session = Timeline::default();
    assert_eq!(session.observe(true, Some(SONG)), None);
    assert!(session.observe(false, Some(SONG)).is_some());
    assert_eq!(session.observe(true, None), None);
    for _ in 0..2 {
        assert_eq!(session.observe(false, Some(SONG)), None);
    }
    let next = Report {
        updated: 12,
        position: SONG.end,
        ..SONG
    };
    assert_eq!(session.observe(false, Some(next)), None);
    assert_eq!(
        session.observe(false, Some(next)).unwrap().position_ms,
        200_000
    );
    let mut other = Timeline::default();
    assert_eq!(other.observe(true, Some(SONG)), None);
    assert_eq!(other.observe(false, Some(SONG)).unwrap().position_ms, 0);
}

#[test]
fn invalid_window_raises_watermark_and_recovery_reconfirms_a_fresh_report() {
    let mut session = Timeline::default();
    assert!(session.observe(false, Some(SONG)).is_none());
    assert!(session.observe(false, Some(SONG)).is_some());

    let sliding = Report {
        min_seek: SONG.start + SECOND,
        updated: 20,
        ..SONG
    };
    assert!(session.observe(false, Some(sliding)).is_none());
    for updated in [10, 10, 19, 20] {
        assert!(
            session
                .observe(false, Some(Report { updated, ..SONG }))
                .is_none()
        );
    }
    let recovered = Report {
        updated: 21,
        position: SONG.start + 30 * SECOND,
        ..SONG
    };
    assert!(session.observe(false, Some(recovered)).is_none());
    assert_eq!(
        session.observe(false, Some(recovered)).unwrap().position_ms,
        30_000
    );
    let backward_seek = Report {
        updated: 22,
        position: SONG.start + SECOND,
        ..SONG
    };
    assert_eq!(
        session
            .observe(false, Some(backward_seek))
            .unwrap()
            .position_ms,
        1_000
    );
}

#[test]
fn absent_metadata_and_conflicting_observations_clear_confirmation() {
    let mut session = Timeline::default();
    session.observe(false, Some(SONG));
    assert!(session.observe(false, Some(SONG)).is_some());

    // The worker sees no metadata before reaching the timeline query.
    session.invalidate();
    assert!(session.observe(false, Some(SONG)).is_none());
    let fresh = Report {
        updated: 11,
        ..SONG
    };
    assert!(session.observe(false, Some(fresh)).is_none());
    // Same timestamp, different position after our first valid poll.
    let conflict = Report {
        position: SONG.start + SECOND,
        ..fresh
    };
    assert!(session.observe(false, Some(conflict)).is_none());
    for _ in 0..2 {
        assert!(session.observe(false, Some(fresh)).is_none());
    }

    let next = Report {
        updated: 12,
        ..conflict
    };
    assert!(session.observe(false, Some(next)).is_none());
    assert!(session.observe(false, Some(next)).is_some());
    // A timeline query timed out; even the last valid observation may not
    // be substituted for a missing sample or for subsequent repeats.
    assert!(session.observe(false, None).is_none());
    for _ in 0..2 {
        assert!(session.observe(false, Some(next)).is_none());
    }
}
