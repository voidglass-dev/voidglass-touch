//! Detects a frozen stream: the game re-sends its last frame while it builds no new one.
//!
//! A frame's header numbers it, so a number that holds still is a frozen stream. Game builds from
//! before the header only show it by their content holding still.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use prost::Message;
use sc_telemetry_proto::v1::{GameState, TelemetryStreamResponse};
use tokio::time::{Duration, Instant};

pub const STALE_AFTER: Duration = Duration::from_secs(5);

/// What tells two frames apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Identity {
    Sequence(u64),
    Content(u64),
}

/// Detects a frozen or replayed stream by *progression* within
/// the stream (M7), not by mere difference: alternating old
/// samples (sequence 10, 11, 10, 11, or two old contents) reset
/// nothing. A numbered frame progresses only past the highest
/// sequence seen; an unnumbered frame progresses only with a
/// content not seen inside the stale window. The tracks reset
/// only on a verified stream change (`reset`: disconnect,
/// supervisor restart, demo change), so a sequence that
/// legitimately restarts on a new stream is not held against
/// the old stream's high-water mark, while a regression inside
/// one stream can never look fresh.
#[derive(Debug, Default)]
pub struct StaleDetector {
    /// Highest sequence seen and when it first arrived.
    sequence: Option<(u64, Instant)>,
    /// Contents seen inside the window, with last-seen times,
    /// and when the last genuinely new content arrived.
    contents: Vec<(u64, Instant)>,
    content_progress: Option<Instant>,
    /// The most recent content, however long ago: the same
    /// content again after a long gap is a frozen frame, not
    /// progression, even though its window entry expired.
    last_content: Option<u64>,
    stale: bool,
    buffer: Vec<u8>,
}

impl StaleDetector {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_stale(&self) -> bool {
        self.stale
    }

    /// Feeds the tick's frame; returns the new state on a transition. Call only while live.
    pub fn observe(
        &mut self,
        frame: Option<&TelemetryStreamResponse>,
        now: Instant,
    ) -> Option<bool> {
        let Some(frame) = frame else {
            return self.reset();
        };
        if !in_play(frame) {
            return self.reset();
        }

        let identity = match frame.header {
            Some(header) => Identity::Sequence(header.sequence),
            None => Identity::Content(self.hash(frame)),
        };
        let progressed = match identity {
            Identity::Sequence(sequence) => match self.sequence {
                Some((highest, _)) if sequence <= highest => false,
                _ => {
                    self.sequence = Some((sequence, now));
                    true
                }
            },
            Identity::Content(content) => {
                let repeated = self.last_content == Some(content);
                self.last_content = Some(content);
                self.contents
                    .retain(|(_, seen)| now.saturating_duration_since(*seen) <= STALE_AFTER);
                if let Some(entry) = self.contents.iter_mut().find(|(seen, _)| *seen == content) {
                    entry.1 = now;
                    false
                } else if repeated {
                    // Frozen frame after a gap: its window entry
                    // expired, but it is still the same content.
                    self.contents.push((content, now));
                    false
                } else {
                    self.contents.push((content, now));
                    self.content_progress = Some(now);
                    true
                }
            }
        };
        if progressed {
            return self.stale.then(|| {
                self.stale = false;
                false
            });
        }
        // No progression: stale once the last progression is
        // STALE_AFTER old, however often old samples alternate.
        let last_progress = match identity {
            Identity::Sequence(_) => self.sequence.map(|(_, at)| at),
            Identity::Content(_) => self.content_progress,
        };
        if !self.stale
            && last_progress
                .is_some_and(|at| now.saturating_duration_since(at) >= STALE_AFTER)
        {
            self.stale = true;
            return Some(true);
        }
        None
    }

    /// Forgets everything; returns `Some(false)` if this cleared an active STALE.
    /// Call only on a verified stream change (disconnect, restart,
    /// demo change, menus): within one stream, progression is
    /// judged against everything already seen (M7).
    pub fn reset(&mut self) -> Option<bool> {
        self.sequence = None;
        self.contents.clear();
        self.content_progress = None;
        self.last_content = None;
        self.stale.then(|| {
            self.stale = false;
            false
        })
    }

    // Hashes the encoding: prost writes in tag order and there are no maps, so bytes are stable.
    // The game section is left out: its debug statistics move every frame, even in a frozen stream.
    fn hash(&mut self, frame: &TelemetryStreamResponse) -> u64 {
        self.buffer.clear();
        self.buffer
            .reserve(frame.encoded_len() - frame.game.as_ref().map_or(0, Message::encoded_len));
        put(&mut self.buffer, frame.vehicle.as_ref());
        put(&mut self.buffer, frame.weapons.as_ref());
        put(&mut self.buffer, frame.events.as_ref());
        put(&mut self.buffer, frame.actor.as_ref());
        put(&mut self.buffer, frame.force_feedback.as_ref());
        put(&mut self.buffer, frame.turret.as_ref());

        let mut hasher = DefaultHasher::new();
        self.buffer.hash(&mut hasher);
        hasher.finish()
    }
}

/// Appends one section, with a marker so an absent section differs from an empty one.
fn put<M: Message>(buffer: &mut Vec<u8>, section: Option<&M>) {
    buffer.push(u8::from(section.is_some()));
    if let Some(section) = section {
        section
            .encode_length_delimited(buffer)
            .expect("encoding into a Vec cannot run out of room");
    }
}

/// False in the menus, on a loading screen or with the pause menu open: a still frame is expected there.
fn in_play(frame: &TelemetryStreamResponse) -> bool {
    frame.game.as_ref().is_none_or(|game| {
        !game.menu_open && GameState::try_from(game.state) == Ok(GameState::InGame)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_telemetry_proto::v1::{ActorFrame, ActorVitals, FrameHeader, GameDebugInfo, GameFrame};

    fn frame(heart_rate: f32) -> TelemetryStreamResponse {
        TelemetryStreamResponse {
            actor: Some(ActorFrame {
                vitals: Some(ActorVitals {
                    heart_rate,
                    ..ActorVitals::default()
                }),
                ..ActorFrame::default()
            }),
            ..TelemetryStreamResponse::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unchanging_frame_goes_stale_after_five_seconds_and_not_before() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let held = frame(60.0);

        assert_eq!(detector.observe(Some(&held), start), None);
        assert_eq!(
            detector.observe(Some(&held), start + STALE_AFTER - Duration::from_millis(1)),
            None,
            "one tick short of the threshold is not stale"
        );
        assert!(!detector.is_stale());

        assert_eq!(
            detector.observe(Some(&held), start + STALE_AFTER),
            Some(true)
        );
        assert!(detector.is_stale());
        assert_eq!(
            detector.observe(Some(&held), start + STALE_AFTER * 2),
            None,
            "staying stale is not a transition"
        );
    }

    fn with_game(
        mut frame: TelemetryStreamResponse,
        state: GameState,
        menu_open: bool,
        fps: f32,
    ) -> TelemetryStreamResponse {
        frame.game = Some(GameFrame {
            state: state as i32,
            menu_open,
            game_mode: "SC_Default".to_owned(),
            debug: Some(GameDebugInfo {
                fps,
                frame_time_ms: 1000.0 / fps,
                ..GameDebugInfo::default()
            }),
        });
        frame
    }

    fn numbered(mut frame: TelemetryStreamResponse, sequence: u64) -> TelemetryStreamResponse {
        frame.header = Some(FrameHeader {
            sequence,
            game_time_unix_ms: 0,
        });
        frame
    }

    #[tokio::test(start_paused = true)]
    async fn a_numbered_frame_goes_stale_only_when_its_number_holds() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let still = frame(60.0);
        for tick in 0..200u64 {
            let at = start + Duration::from_millis(tick * 75);
            assert_eq!(
                detector.observe(Some(&numbered(still.clone(), tick)), at),
                None,
                "a new number is a new frame, even with nothing in it moving"
            );
        }

        let held = numbered(still.clone(), 500);
        let from = start + Duration::from_secs(20);
        detector.observe(Some(&held), from);
        assert_eq!(
            detector.observe(Some(&held), from + STALE_AFTER - Duration::from_millis(1)),
            None
        );
        assert_eq!(
            detector.observe(Some(&held), from + STALE_AFTER),
            Some(true)
        );
        assert_eq!(
            detector.observe(Some(&numbered(still, 501)), from + STALE_AFTER),
            Some(false)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_moving_frame_rate_does_not_hide_a_frozen_frame() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        detector.observe(
            Some(&with_game(frame(60.0), GameState::InGame, false, 60.0)),
            start,
        );
        assert_eq!(
            detector.observe(
                Some(&with_game(frame(60.0), GameState::InGame, false, 61.0)),
                start + STALE_AFTER
            ),
            Some(true)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_still_frame_in_the_menus_or_paused_is_not_stale() {
        for (state, menu_open) in [
            (GameState::InGame, true),
            (GameState::FrontEnd, false),
            (GameState::Loading, false),
        ] {
            let mut detector = StaleDetector::new();
            let start = Instant::now();
            let held = with_game(frame(60.0), state, menu_open, 60.0);
            detector.observe(Some(&held), start);
            assert_eq!(detector.observe(Some(&held), start + STALE_AFTER), None);
            assert!(!detector.is_stale(), "{state:?} menu {menu_open}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_moving_frame_never_goes_stale() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        for tick in 0..200u32 {
            let at = start + Duration::from_millis(u64::from(tick) * 75);
            assert_eq!(
                detector.observe(Some(&frame(60.0 + tick as f32 * 0.01)), at),
                None
            );
        }
        assert!(!detector.is_stale());
    }

    #[tokio::test(start_paused = true)]
    async fn fresh_data_clears_stale_in_one_transition() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let held = frame(60.0);

        detector.observe(Some(&held), start);
        assert_eq!(
            detector.observe(Some(&held), start + STALE_AFTER),
            Some(true)
        );

        let moved = start + STALE_AFTER + Duration::from_millis(75);
        assert_eq!(detector.observe(Some(&frame(61.0)), moved), Some(false));
        assert!(!detector.is_stale());
        assert_eq!(detector.observe(Some(&frame(62.0)), moved), None);
    }

    #[tokio::test(start_paused = true)]
    async fn the_clock_restarts_from_the_last_change_not_from_the_first_frame() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();

        detector.observe(Some(&frame(60.0)), start);
        let changed = start + Duration::from_secs(4);
        detector.observe(Some(&frame(61.0)), changed);

        assert_eq!(
            detector.observe(
                Some(&frame(61.0)),
                changed + STALE_AFTER - Duration::from_millis(1)
            ),
            None
        );
        assert_eq!(
            detector.observe(Some(&frame(61.0)), changed + STALE_AFTER),
            Some(true)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn no_frame_at_all_is_not_stale() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        for tick in 0..200u32 {
            assert_eq!(
                detector.observe(None, start + Duration::from_millis(u64::from(tick) * 75)),
                None
            );
        }
        assert!(!detector.is_stale());
    }

    #[tokio::test(start_paused = true)]
    async fn a_reset_clears_stale_once() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let held = frame(60.0);
        detector.observe(Some(&held), start);
        detector.observe(Some(&held), start + STALE_AFTER);

        assert_eq!(detector.reset(), Some(false));
        assert_eq!(detector.reset(), None);
        assert!(!detector.is_stale());
    }

    #[tokio::test(start_paused = true)]
    async fn alternating_old_samples_go_stale_and_only_progression_clears() {
        // M7: replaying 10, 11, 10, 11 is not progression within
        // the stream; the clock runs from when 11 first arrived.
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let still = frame(60.0);
        for tick in 0..80u64 {
            let sequence = if tick % 2 == 0 { 10 } else { 11 };
            let at = start + Duration::from_millis(tick * 75);
            let outcome = detector.observe(Some(&numbered(still.clone(), sequence)), at);
            if at < start + Duration::from_millis(75) + STALE_AFTER {
                assert_eq!(outcome, None, "tick {tick} not yet stale");
            }
        }
        assert!(detector.is_stale(), "M7: alternating old sequences went stale");
        let at = start + Duration::from_secs(7);
        assert_eq!(
            detector.observe(Some(&numbered(still.clone(), 12)), at),
            Some(false),
            "M7: progression past the high-water mark clears stale"
        );
        assert!(!detector.is_stale());
        // Content identities: alternating two old contents is
        // likewise not progression.
        let mut detector = StaleDetector::new();
        for tick in 0..80u32 {
            let heart = if tick % 2 == 0 { 60.0 } else { 61.0 };
            detector.observe(
                Some(&frame(heart)),
                start + Duration::from_millis(u64::from(tick) * 75),
            );
        }
        assert!(detector.is_stale(), "M7: alternating old contents went stale");
        assert_eq!(
            detector.observe(Some(&frame(62.0)), start + Duration::from_secs(7)),
            Some(false),
            "M7: a content not seen in the window is progression"
        );
        // A frozen content observed again after a gap longer
        // than the window is stale, not progression.
        let mut detector = StaleDetector::new();
        detector.observe(Some(&frame(60.0)), start);
        assert_eq!(
            detector.observe(Some(&frame(60.0)), start + Duration::from_secs(6)),
            Some(true),
            "M7: frozen content after a long gap goes stale"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn losing_the_frame_restarts_the_clock_rather_than_carrying_it() {
        let mut detector = StaleDetector::new();
        let start = Instant::now();
        let held = frame(60.0);

        detector.observe(Some(&held), start);
        detector.reset();

        let resumed = start + Duration::from_secs(4);
        detector.observe(Some(&held), resumed);
        assert_eq!(
            detector.observe(
                Some(&held),
                resumed + STALE_AFTER - Duration::from_millis(1)
            ),
            None,
            "the pre-reset dwell must not count towards the new session"
        );
        assert_eq!(
            detector.observe(Some(&held), resumed + STALE_AFTER),
            Some(true)
        );
    }
}
