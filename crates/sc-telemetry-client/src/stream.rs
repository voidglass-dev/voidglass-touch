// SPDX-FileCopyrightText: Cloud Imperium Games
//
// SPDX-License-Identifier: LicenseRef-StarCitizen-Developer-Terms

//! The game task: connect, stream, publish, reconnect.

use std::{sync::Arc, time::Instant};

use sc_telemetry_proto::v1::{
    game_event::GameEventType, TelemetryStreamRequest, TelemetryStreamResponse, TriggerableAction,
};
use tokio::{
    sync::{watch, Notify},
    task::JoinHandle,
};

use crate::{
    backoff::{retry_delay, BACKOFF_MIN},
    conn, rpc, ClientError, ContractLatch, Link, Passphrase,
};

/// The state of the game task's connection, published on the `status` channel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectionStatus {
    /// Nothing is connected. `last_error` is `None` before the first attempt and after a clean end.
    Disconnected {
        /// The message of the error that ended the last session, or `None`.
        last_error: Option<String>,
    },
    /// The task is dialling the game or waiting for the allowlist.
    Connecting,
    /// The session is live: the channel and the allowlist are published, and frames can arrive.
    Connected,
    /// Reserved. This crate never sets it.
    Stale,
    /// The game refused the passphrase. The task stops dialling for good: to try a new passphrase,
    /// abort the task and spawn a new one.
    Unauthenticated,
}

impl ConnectionStatus {
    /// `Disconnected` with no `last_error`: the status before the first attempt.
    pub fn disconnected() -> Self {
        Self::Disconnected { last_error: None }
    }
}

/// Sends the newest telemetry frame, or `None` whenever there is no session.
pub type FrameSender = watch::Sender<Option<TelemetryStreamResponse>>;

/// Receives the newest telemetry frame, or `None` whenever there is no session.
pub type FrameReceiver = watch::Receiver<Option<TelemetryStreamResponse>>;

/// Sends the [`ConnectionStatus`].
pub type StatusSender = watch::Sender<ConnectionStatus>;
/// Receives the [`ConnectionStatus`].
pub type StatusReceiver = watch::Receiver<ConnectionStatus>;

/// The live channel, or `None` whenever there is no session.
pub type ChannelSender = watch::Sender<Option<Link>>;

/// Receives the live channel, or `None` whenever there is no session. Pass the channel to
/// [`crate::trigger_game_action`] or [`crate::list_triggerable_actions`].
pub type ChannelReceiver = watch::Receiver<Option<Link>>;

/// The game's allowlist from the connect probe, or `None` whenever there is no session.
pub type ActionsSender = watch::Sender<Option<Arc<[TriggerableAction]>>>;

/// Receives the game's allowlist, or `None` whenever there is no session.
pub type ActionsReceiver = watch::Receiver<Option<Arc<[TriggerableAction]>>>;

/// Sends the [`LifeEvents`] counter.
pub type LifeSender = watch::Sender<LifeEvents>;

/// Receives the [`LifeEvents`] counter.
pub type LifeReceiver = watch::Receiver<LifeEvents>;

/// The eligibility revision (H1): advances at ingestion of
/// every relevant transition — seat, regime, operator mode,
/// pause/menu, loading, death/revival, health reaching or
/// leaving zero, session publish/end (link replacement) — so
/// a loss and recovery that coalesce in the latest-frame
/// channel still move it. A dispatch decision captures the
/// revision (or, equivalently, the status watch version: the
/// status is re-published at the same ingestion points) and
/// re-checks it at the last cancellable point.
pub type EligibilitySender = watch::Sender<u64>;

/// Receives the [`EligibilitySender`] revision.
pub type EligibilityReceiver = watch::Receiver<u64>;

/// The tracked contract, kept across the frames that carry only its revision.
pub type ContractSender = watch::Sender<ContractLatch>;

/// Receives the tracked contract. It is empty whenever there is no session.
pub type ContractReceiver = watch::Receiver<ContractLatch>;

/// A death or a revival of the player, taken from the game events in a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifeEvent {
    /// The player died (`ACTOR_DEAD`).
    Died,
    /// The player spawned or respawned (`ACTOR_SPAWN` or `ACTOR_RESPAWN`).
    Revived,
}

/// A counter of life events. Compare `seq` with the value you saw before to detect new events,
/// because a watch channel keeps only the newest value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LifeEvents {
    /// The number of life events seen, wrapping at `u64::MAX`. It is not reset between sessions.
    pub seq: u64,
    /// The number of deaths seen, wrapping at `u64::MAX`. Separate
    /// from `seq`/`last`: a Died and a Revived coalesced between
    /// two reads leave `last == Revived`, indistinguishable from a
    /// revival alone, but `deaths` still moved — a hold armed
    /// before the death must cancel, not complete (H1).
    pub deaths: u64,
    /// The newest life event, or `None` before the first.
    pub last: Option<LifeEvent>,
}

impl LifeEvents {
    /// Counts each death, spawn and respawn event in `frame` and ignores other events.
    /// Returns whether the frame held at least one life event.
    pub fn absorb(&mut self, frame: &TelemetryStreamResponse) -> bool {
        let Some(events) = frame.events.as_ref() else {
            return false;
        };
        let mut changed = false;
        for event in &events.events {
            let kind = match GameEventType::try_from(event.r#type) {
                Ok(GameEventType::ActorDead) => LifeEvent::Died,
                Ok(GameEventType::ActorSpawn | GameEventType::ActorRespawn) => LifeEvent::Revived,
                _ => continue,
            };
            self.seq = self.seq.wrapping_add(1);
            if kind == LifeEvent::Died {
                self.deaths = self.deaths.wrapping_add(1);
            }
            self.last = Some(kind);
            changed = true;
        }
        changed
    }
}

/// The sending halves of the watch channels. Pass them to [`spawn`]; the game task owns them.
pub struct Senders {
    /// The newest frame.
    pub frames: FrameSender,
    /// The connection status.
    pub status: StatusSender,
    /// The live channel.
    pub channel: ChannelSender,
    /// The game's allowlist.
    pub actions: ActionsSender,
    /// The life event counter.
    pub life: LifeSender,
    /// The tracked contract.
    pub contract: ContractSender,
    /// The eligibility revision (H1).
    pub eligibility: EligibilitySender,
}

/// The receiving halves of the watch channels. Clone it to give each consumer its own copy.
#[derive(Clone)]
pub struct Receivers {
    /// The newest frame, or `None` whenever there is no session.
    pub frames: FrameReceiver,
    /// The connection status.
    pub status: StatusReceiver,
    /// The live channel, or `None` whenever there is no session.
    pub channel: ChannelReceiver,
    /// The game's allowlist, or `None` whenever there is no session.
    pub actions: ActionsReceiver,
    /// The life event counter.
    pub life: LifeReceiver,
    /// The tracked contract.
    pub contract: ContractReceiver,
    /// The eligibility revision (H1).
    pub eligibility: EligibilityReceiver,
}

/// Makes the watch channels for one game task. The initial values are `None`, an empty counter,
/// an empty contract and [`ConnectionStatus::disconnected`].
pub fn channels() -> (Senders, Receivers) {
    let (frame_tx, frame_rx) = watch::channel(None);
    let (status_tx, status_rx) = watch::channel(ConnectionStatus::disconnected());
    let (channel_tx, channel_rx) = watch::channel(None);
    let (actions_tx, actions_rx) = watch::channel(None);
    let (life_tx, life_rx) = watch::channel(LifeEvents::default());
    let (contract_tx, contract_rx) = watch::channel(ContractLatch::default());
    let (eligibility_tx, eligibility_rx) = watch::channel(0u64);
    (
        Senders {
            frames: frame_tx,
            status: status_tx,
            channel: channel_tx,
            actions: actions_tx,
            life: life_tx,
            contract: contract_tx,
            eligibility: eligibility_tx,
        },
        Receivers {
            frames: frame_rx,
            status: status_rx,
            channel: channel_rx,
            actions: actions_rx,
            life: life_rx,
            contract: contract_rx,
            eligibility: eligibility_rx,
        },
    )
}

/// A running game task. Dropping it does not stop the task; call [`GameTask::abort`].
pub struct GameTask {
    handle: JoinHandle<()>,
    reconnect: Arc<Notify>,
}

impl GameTask {
    /// Skips the backoff and redials now; during a live session, redials as soon as it ends.
    /// It has no effect after [`ConnectionStatus::Unauthenticated`]: spawn a new task instead.
    pub fn reconnect_now(&self) {
        self.reconnect.notify_one();
    }

    /// Stops the task. The channels keep the last values the task published.
    pub fn abort(&self) {
        self.handle.abort();
    }

    /// Returns whether the task has ended. The task runs until [`GameTask::abort`] stops it, or
    /// until it panics.
    pub fn is_finished(&self) -> bool {
        self.handle.is_finished()
    }
}

const MIN_SESSION_FOR_BACKOFF_RESET: std::time::Duration = BACKOFF_MIN;

/// The game throttles every call for a second after a burst of wrong passphrases.
pub const AUTH_RETRY_GAP: std::time::Duration = std::time::Duration::from_secs(1);

/// Where to dial and with which passphrase. `after_rejection` waits [`AUTH_RETRY_GAP`] before the first call.
pub struct Dial {
    /// The game's address: `host:port` or a full URI. The game listens on `127.0.0.1:2942` by default.
    pub addr: String,
    /// The passphrase from Options > Comms, FOIP, VR & Head Tracking in the game, or `None` to send
    /// no `authorization` header.
    pub passphrase: Option<Passphrase>,
    /// If `true`, the task waits [`AUTH_RETRY_GAP`] before its first call. Set it when the game
    /// rejected the previous passphrase.
    pub after_rejection: bool,
    /// Until this instant, retries wait at most [`crate::LAUNCH_RETRY_CAP`].
    pub fast_until: Option<tokio::time::Instant>,
}

/// Starts the game task on the current tokio runtime and returns its handle.
///
/// The task connects, fetches the allowlist, streams frames and publishes them on `senders`.
/// After a session ends, it reconnects with backoff. When the game rejects the passphrase, it sets
/// [`ConnectionStatus::Unauthenticated`] and stops dialling: abort it and spawn a new task with
/// another passphrase. Dropping the returned [`GameTask`] does not stop the task.
/// Panics when called outside a tokio runtime.
pub fn spawn(dial: Dial, senders: Senders) -> GameTask {
    let reconnect = Arc::new(Notify::new());
    let handle = tokio::spawn({
        let reconnect = Arc::clone(&reconnect);
        async move { run(dial, senders, reconnect).await }
    });
    GameTask { handle, reconnect }
}

async fn run(dial: Dial, senders: Senders, reconnect: Arc<Notify>) {
    let Dial {
        addr,
        passphrase,
        after_rejection,
        fast_until,
    } = dial;
    let mut attempt: u32 = 0;
    if after_rejection {
        tokio::time::sleep(AUTH_RETRY_GAP).await;
    }

    loop {
        senders.status.send_replace(ConnectionStatus::Connecting);

        let started = Instant::now();
        let outcome = {
            let _published = PublishedSession(&senders);
            session(&addr, passphrase.as_ref(), &senders).await
        };

        match outcome {
            Err(ClientError::Unauthenticated) => {
                tracing::warn!(addr, "the game refused the telemetry passphrase");
                senders
                    .status
                    .send_replace(ConnectionStatus::Unauthenticated);
                // Retrying with the same passphrase only feeds the game's throttle.
                std::future::pending::<()>().await;
            }
            Ok(()) => {
                tracing::info!(addr, "telemetry stream ended");
                senders
                    .status
                    .send_replace(ConnectionStatus::disconnected());
            }
            Err(error) => {
                tracing::warn!(addr, %error, "telemetry session failed");
                senders.status.send_replace(ConnectionStatus::Disconnected {
                    last_error: Some(error.to_string()),
                });
            }
        }

        if started.elapsed() >= MIN_SESSION_FOR_BACKOFF_RESET {
            attempt = 0;
        }

        let delay = retry_delay(attempt, tokio::time::Instant::now(), fast_until);
        attempt = attempt.saturating_add(1);
        tracing::debug!(addr, ?delay, attempt, "backing off before reconnect");
        tokio::select! {
            () = tokio::time::sleep(delay) => {}
            () = reconnect.notified() => {
                tracing::info!(addr, "reconnect requested; redialling now");
                attempt = 0;
            }
        }
    }
}

/// Advance the eligibility revision and re-publish the
/// status at the same ingestion point (H1). The status value
/// is unchanged while connected; its watch version is the
/// revision consumers that only hold a status receiver (the
/// deck's dispatch gate) check at the last cancellable point.
/// Re-publishing `Connected` therefore means "a relevant
/// transition was ingested", not a fresh connection.
fn bump_eligibility(senders: &Senders) {
    senders
        .eligibility
        .send_modify(|revision| *revision = revision.wrapping_add(1));
    if *senders.status.borrow() == ConnectionStatus::Connected {
        senders.status.send_replace(ConnectionStatus::Connected);
    }
}

/// The eligibility-relevant shape of one frame (H1): where
/// the player is, which seat and operator mode they hold,
/// what holds the game still, and whether they just died or
/// revived. Volatile values (vitals, positions, debug stats)
/// are excluded, so ordinary frames do not move the revision;
/// any change to this shape at ingestion does, including a
/// change that the next frame already reverses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FrameSignature {
    locomotion: Option<i32>,
    crew_role: Option<i32>,
    operator_mode: Option<i32>,
    game_state: Option<i32>,
    menu_open: bool,
    health_zero: bool,
    vehicle_type: Option<i32>,
    has_altitude: bool,
    died: bool,
    revived: bool,
}

fn frame_signature(frame: &TelemetryStreamResponse) -> FrameSignature {
    let actor = frame.actor.as_ref();
    let state = actor.and_then(|actor| actor.state.as_ref());
    let vehicle = frame
        .vehicle
        .as_ref()
        .and_then(|vehicle| vehicle.state.as_ref());
    let (mut died, mut revived) = (false, false);
    if let Some(events) = frame.events.as_ref() {
        for event in &events.events {
            match GameEventType::try_from(event.r#type) {
                Ok(GameEventType::ActorDead) => died = true,
                Ok(GameEventType::ActorSpawn | GameEventType::ActorRespawn) => {
                    revived = true;
                }
                _ => {}
            }
        }
    }
    FrameSignature {
        locomotion: state.map(|state| state.locomotion),
        crew_role: state.map(|state| state.crew_role),
        operator_mode: state.and_then(|state| state.operator_mode),
        game_state: frame.game.as_ref().map(|game| game.state),
        menu_open: frame.game.as_ref().is_some_and(|game| game.menu_open),
        health_zero: actor
            .and_then(|actor| actor.vitals.as_ref())
            .and_then(|vitals| vitals.health.as_ref())
            .is_some_and(|health| health.max > 0.0 && health.current <= 0.0),
        vehicle_type: vehicle.map(|vehicle| vehicle.r#type),
        has_altitude: vehicle
            .and_then(|vehicle| vehicle.flight.as_ref())
            .and_then(|flight| flight.instruments.as_ref())
            .is_some_and(|instruments| instruments.altitude.is_some()),
        died,
        revived,
    }
}

struct PublishedSession<'a>(&'a Senders);

impl Drop for PublishedSession<'_> {
    fn drop(&mut self) {
        // Link loss/replacement invalidates at ingestion (H1),
        // before the status change that follows it.
        bump_eligibility(self.0);
        self.0.channel.send_if_modified(|published| {
            let was_published = published.is_some();
            *published = None;
            was_published
        });
        self.0.frames.send_if_modified(|published| {
            let was_published = published.is_some();
            *published = None;
            was_published
        });
        self.0.actions.send_if_modified(|published| {
            let was_published = published.is_some();
            *published = None;
            was_published
        });
        self.0.contract.send_if_modified(ContractLatch::clear);
    }
}

async fn session(
    addr: &str,
    passphrase: Option<&Passphrase>,
    senders: &Senders,
) -> Result<(), ClientError> {
    let channel = conn::connect(addr, passphrase).await?;

    let actions = rpc::list_triggerable_actions(&channel).await?;
    tracing::info!(addr, actions = actions.len(), "connected to game telemetry");

    // Channel and allowlist before status, so whatever reacts to `Connected` finds them set.
    // A published channel is a new link: invalidate anything
    // approved against the old one before announcing it (H1).
    bump_eligibility(senders);
    senders.actions.send_replace(Some(Arc::from(actions)));
    senders.channel.send_replace(Some(channel.clone()));
    senders.status.send_replace(ConnectionStatus::Connected);

    pump_frames(channel, senders).await
}

async fn pump_frames(channel: Link, senders: &Senders) -> Result<(), ClientError> {
    let mut client = crate::service_client(&channel);
    let mut stream = client
        .telemetry_stream(TelemetryStreamRequest {})
        .await?
        .into_inner();

    // The previous frame's eligibility shape in this session.
    // The first frame establishes it and invalidates anything
    // approved before the stream showed a context (H1).
    let mut previous: Option<FrameSignature> = None;
    loop {
        match stream.message().await {
            Ok(Some(frame)) => {
                // Invalidate at ingestion, before publishing the
                // frame: a relevant transition that the next
                // frame already reverses (seat A->B->A, pause->
                // resume, death+revival) must still move the
                // revision a pending dispatch checks (H1).
                let signature = frame_signature(&frame);
                if previous != Some(signature) {
                    previous = Some(signature);
                    bump_eligibility(senders);
                }
                if frame.events.is_some() {
                    senders.life.send_if_modified(|life| life.absorb(&frame));
                }
                senders
                    .contract
                    .send_if_modified(|contract| contract.absorb(&frame));
                senders.frames.send_replace(Some(frame));
            }
            Ok(None) => return Ok(()),
            Err(status) if is_decode_error(&status) => {
                tracing::warn!(%status, "malformed telemetry frame; reconnecting");
                return Err(ClientError::MalformedFrame {
                    message: status.message().to_owned(),
                });
            }
            Err(status) => return Err(status.into()),
        }
    }
}

fn is_decode_error(status: &tonic::Status) -> bool {
    status.code() == tonic::Code::Internal
        && status
            .message()
            .starts_with("failed to decode Protobuf message")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonic::{Code, Status};

    #[test]
    fn coalesced_death_and_revival_still_count_the_death() {
        // H1: Died+Revived in one frame leaves last == Revived;
        // deaths is what a hold armed before it compares.
        use sc_telemetry_proto::v1::{game_event::GameEventType, EventsFrame, GameEvent};
        let frame = |types: &[GameEventType]| TelemetryStreamResponse {
            events: Some(EventsFrame {
                events: types.iter().map(|kind| GameEvent { r#type: *kind as i32 }).collect(),
            }),
            ..TelemetryStreamResponse::default()
        };
        let mut life = LifeEvents::default();
        assert!(life.absorb(&frame(&[GameEventType::ActorRespawn])));
        assert_eq!((life.seq, life.deaths, life.last), (1, 0, Some(LifeEvent::Revived)),
            "revival alone moves no death count");
        assert!(life.absorb(&frame(&[
            GameEventType::ActorDead, GameEventType::ActorRespawn])));
        assert_eq!((life.seq, life.deaths, life.last), (3, 1, Some(LifeEvent::Revived)),
            "coalesced death still counts");
        assert!(life.absorb(&frame(&[GameEventType::ActorDead])));
        assert_eq!((life.seq, life.deaths, life.last), (4, 2, Some(LifeEvent::Died)));
    }

    #[test]
    fn eligibility_signature_moves_on_relevant_transitions_only() {
        // H1: seat, pause and death shapes differ; volatile
        // content does not move the signature, and a reversal
        // differs from both neighbours, so A->B->A ingestion
        // bumps twice even though the latest frame equals A.
        use sc_telemetry_proto::v1::{
            ActorCrewRole, ActorFrame, ActorLocomotionState, ActorState, EventsFrame,
            GameEvent, GameFrame, GameState,
        };
        let seated = |role: ActorCrewRole, menu_open: bool| TelemetryStreamResponse {
            actor: Some(ActorFrame {
                state: Some(ActorState {
                    locomotion: ActorLocomotionState::Seated as i32,
                    crew_role: role as i32,
                    ..ActorState::default()
                }),
                ..ActorFrame::default()
            }),
            game: Some(GameFrame {
                state: GameState::InGame as i32,
                menu_open,
                ..GameFrame::default()
            }),
            ..TelemetryStreamResponse::default()
        };
        let pilot = frame_signature(&seated(ActorCrewRole::Pilot, false));
        let gunner = frame_signature(&seated(ActorCrewRole::Gunner, false));
        let paused = frame_signature(&seated(ActorCrewRole::Pilot, true));
        assert_ne!(pilot, gunner, "seat change is a transition");
        assert_ne!(pilot, paused, "pause is a transition");
        assert_eq!(pilot, frame_signature(&seated(ActorCrewRole::Pilot, false)),
            "same shape, no transition");
        let mut died = seated(ActorCrewRole::Pilot, false);
        died.events = Some(EventsFrame {
            events: vec![GameEvent { r#type: GameEventType::ActorDead as i32 }],
        });
        assert_ne!(pilot, frame_signature(&died), "death event is a transition");
    }

    #[test]
    fn bump_eligibility_advances_revision_and_status_version() {
        // H1: consumers holding only the status watch see the
        // ingestion revision move even though the value stays
        // Connected.
        let (senders, mut receivers) = channels();
        senders.status.send_replace(ConnectionStatus::Connected);
        receivers.status.borrow_and_update();
        assert_eq!(*receivers.eligibility.borrow(), 0);
        bump_eligibility(&senders);
        assert_eq!(*receivers.eligibility.borrow(), 1);
        assert!(receivers.status.has_changed().expect("sender alive"),
            "status version moved at ingestion");
        assert_eq!(*receivers.status.borrow(), ConnectionStatus::Connected);
    }

    #[test]
    fn prost_decode_failures_are_recognised() {
        for message in [
            "failed to decode Protobuf message: invalid varint",
            "failed to decode Protobuf message: TelemetryStreamResponse.vehicle: invalid wire type value: 7",
            "failed to decode Protobuf message: invalid tag value: 0",
        ] {
            assert!(
                is_decode_error(&Status::internal(message)),
                "should be classed as a malformed frame: {message}"
            );
        }
    }

    #[test]
    fn framing_and_transport_failures_are_not_decode_errors() {
        let transport = [
            Status::internal(
                "protocol error: received message with compressed-flag but no grpc-encoding was specified",
            ),
            Status::new(
                Code::OutOfRange,
                "Error, decoded message length too large: found 9 bytes, the limit is: 4 bytes",
            ),
            Status::unavailable("transport error"),
            // A server reporting its own decode failure is remote, not a local bad frame.
            Status::new(Code::Unknown, "failed to decode Protobuf message: whatever"),
        ];
        for status in transport {
            assert!(
                !is_decode_error(&status),
                "should be classed as transport loss: {status:?}"
            );
        }
    }

    #[test]
    fn status_starts_disconnected_with_no_error() {
        let (tx, _rx) = watch::channel(ConnectionStatus::disconnected());
        assert_eq!(
            *tx.borrow(),
            ConnectionStatus::Disconnected { last_error: None }
        );
    }
}
