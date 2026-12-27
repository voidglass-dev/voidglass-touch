//! The trigger key: fires one allowlisted action per press, or after a hold if destructive.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use parking_lot::Mutex;
use sc_telemetry_client::trigger_game_action;
use sc_telemetry_proto::v1::TriggerGameActionStatus;
use sd_protocol::{ImageSource, Outbound, Settings};
// Paused-clock tests move the render tick and these timestamps together.
use sc_telemetry_client::Link;
use tokio::time::{Duration, Instant};

use crate::deck::DeckHandle;
use crate::keys::KeyInstance;
use crate::outbound::COMPOSITED;
use crate::outbound::{DrainClass, KeyUpdate, Outbox};
use crate::render::art;
use crate::render::hold::{self, Overlay};
use crate::render::stale::Veil;
use crate::render::trigger_face::{keys as face_keys, IconStyle, TriggerFace, TriggerStyle};
use crate::style::{Face, FaceKind, Role, Shade, Theme};
use crate::tick::RenderContext;

/// Start of the adaptive coalescing window: the server's default `trigger_debounce_ms`.
pub const DEFAULT_WINDOW: Duration = Duration::from_millis(200);

pub const MAX_WINDOW: Duration = Duration::from_millis(2_000);

pub const WIDEN_MARGIN: Duration = Duration::from_millis(100);

pub const QUIET_PERIOD: Duration = Duration::from_secs(10);

pub const RPC_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a destructive action is held before it fires; a whole number of [`crate::tick::TICK`]s.
pub const HOLD_DURATION: Duration = Duration::from_millis(1_500);

/// A touchscreen hold may complete only on a still-down
/// decision *generated* after the threshold by the same
/// continuously held gesture (B3). Arrival time proves
/// nothing: a beat generated at 1,200 ms and delayed until
/// 1,510 ms, with the finger already up, must send zero.
/// Every beat therefore carries its generation evidence —
/// a per-gesture sequence and the shell-measured held time
/// at generation — and completion requires that evidence to
/// be at/after the threshold, strictly sequenced after the
/// previous beat, with no generation or arrival gap past
/// expiry. The shell's distinct final decision
/// (`still_final`, forwarded with `final: true`) is the
/// canonical completion message; a generation-bound ordinary
/// beat at/after the threshold is accepted as the same
/// decision for shells that only add the fields to the
/// existing beat. A legacy beat without generation evidence
/// refreshes evidence but can never complete a hold.
/// The shell sends evidence about every 200 ms while the
/// finger is down; 650 ms tolerates a lost beat or two, and
/// a longer silence expires and cancels the hold. Physical
/// Stream Deck presses carry no such requirement and keep
/// upstream behaviour.
pub const STILL_DOWN_MAX_AGE: Duration = Duration::from_millis(650);

/// Generation evidence for one still-down beat (B3): the
/// per-gesture sequence (strictly increasing, starting at 1)
/// and the shell's monotonic held time in milliseconds when
/// the beat was generated, plus whether this is the distinct
/// final contact decision. Both numbers are `None` only for
/// a legacy beat, which can refresh but never complete.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StillDown {
    pub seq: Option<u64>,
    pub held_ms: Option<u64>,
    pub final_decision: bool,
}

impl StillDown {
    /// A legacy beat with no generation evidence.
    #[must_use]
    pub fn legacy() -> Self {
        Self::default()
    }

    /// A generation-bound beat; `final_decision` marks the
    /// distinct still-final message.
    #[must_use]
    pub fn generated(seq: u64, held_ms: u64, final_decision: bool) -> Self {
        Self {
            seq: Some(seq),
            held_ms: Some(held_ms),
            final_decision,
        }
    }

    /// True when both generation numbers are present and sane.
    #[must_use]
    pub fn is_generation_bound(&self) -> bool {
        matches!((self.seq, self.held_ms), (Some(seq), Some(_)) if seq > 0)
    }
}

/// How a press arrived: a Voidglass Touch gesture (with its id)
/// or physical hardware (no id, no evidence requirement).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PressMeta {
    pub gesture: Option<String>,
    pub require_still_down: bool,
    /// Deaths seen when the press went down (H1): an armed hold
    /// captures it, and a death after the arm — even one coalesced
    /// with its revival before any tick or beat — cancels the hold
    /// instead of completing it. A revival alone moves nothing.
    pub life_deaths: u64,
}

mod assets {
    include!(concat!(env!("OUT_DIR"), "/action_assets.rs"));
}

pub use assets::{ActionAsset, ACTION_ASSETS};

#[must_use]
pub fn asset(action: &str) -> Option<&'static ActionAsset> {
    ACTION_ASSETS.iter().find(|entry| entry.action == action)
}

/// The glyph colour when the key sets none.
pub(crate) fn trigger_default(action: &str, settings: &Settings) -> Shade {
    if let Some(role) = crate::style::text(settings, face_keys::ICON_ROLE).and_then(Role::from_name)
    {
        return Shade::Role(role);
    }
    if asset(action).is_some_and(|entry| entry.danger) {
        return Shade::Role(Role::Danger);
    }
    Shade::Role(Role::Accent)
}

#[must_use]
pub fn holds_by_default(action: &str) -> bool {
    asset(action).is_some_and(|entry| entry.hold_to_confirm)
}

#[must_use]
/// A dangerous action (the compiled `hold_to_confirm` data) always
/// holds: a per-key `hold_to_confirm: false` cannot opt it out (L1).
/// A benign action holds only when the key opts in.
pub fn requires_hold(action: &str, settings: &Settings) -> bool {
    holds_by_default(action)
        || crate::settings::hold_to_confirm(settings) == Some(true)
}

fn icon_art(action: &str) -> Option<art::Art> {
    art::load(&icon_path(action)?)
}

fn icon_path(action: &str) -> Option<String> {
    let declared = format!("{}.png", asset(action)?.icon);
    if art::load(&declared).is_some() {
        return Some(declared);
    }
    Some(format!("imgs/fallback/{action}.png"))
}

pub fn render(
    context: &str,
    key: &KeyInstance,
    ctx: &RenderContext<'_>,
    press: Option<u8>,
    composited: impl FnOnce() -> bool,
    already_showing: impl FnOnce(&str) -> bool,
) -> Option<KeyUpdate> {
    let action = crate::settings::action_name(&key.settings)?;
    let style = TriggerStyle::from_settings(
        &key.settings,
        &Theme::current(),
        trigger_default(action, &key.settings),
    );
    let face = Face::from_settings(&key.settings, ctx.dead, FaceKind::Art);
    let custom = crate::style::text(&key.settings, face_keys::ICON_IMAGE);
    let press = press.filter(|_| !style.uses_app_check());
    let veil = ctx.veil();
    let composite = style.is_drawn()
        || face.needs_compositing()
        || press.is_some()
        || custom.is_some()
        || veil.is_some()
        || ctx.must_draw;

    if !composite {
        if style.icon == IconStyle::App {
            return composited().then(|| {
                KeyUpdate::new(
                    DrainClass::Gauge,
                    hold::CLEARED,
                    vec![Outbound::set_image(context, ImageSource::Clear)],
                )
            });
        }
        let path = icon_path(action)?;
        let digest = format!("{COMPOSITED}art:{path}");
        if already_showing(&digest) {
            return None;
        }
        return Some(KeyUpdate::new(
            DrainClass::Gauge,
            digest,
            vec![Outbound::set_image(context, ImageSource::Path(path))],
        ));
    }

    let path = custom.map_or_else(|| icon_path(action), |custom| Some(custom.to_owned()));
    let label = crate::style::text(&key.settings, crate::render::gauge::keys::LABEL_TEXT)
        .or_else(|| asset(action).map(|asset| asset.label))
        .unwrap_or(action);
    let digest = format!(
        "{COMPOSITED}{}\u{1f}{label}\u{1f}{:x}\u{1f}{}\u{1f}{}{}",
        path.as_deref().unwrap_or(""),
        crate::style::hash_of(&style),
        face.digest(),
        press.map_or_else(String::new, |frame| frame.to_string()),
        Veil::digest(veil)
    );
    if already_showing(&digest) {
        return None;
    }
    let icon = path.as_deref().and_then(art::load_background);
    let image = TriggerFace {
        label,
        style,
        face: &face,
        press,
        veil,
    }
    .compose(icon.as_deref())
    .ok()?;
    Some(KeyUpdate::new(
        DrainClass::Gauge,
        digest,
        vec![Outbound::set_image(context, image)],
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TriggerOutcome {
    Status(TriggerGameActionStatus),
    CallFailed(String),
    NotConnected,
    Unconfigured,
    /// Demo mode: deliberately not sent to the game (B2).
    Demo,
    /// Cancelled before the RPC started (demo/telemetry/context
    /// transition); distinct from a genuine release (H1/H2).
    Cancelled,
    /// A dangerous action reached a direct-fire path without the
    /// hold gate; refused (L1).
    Refused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feedback {
    ShowOk,
    ShowAlert,
    Silent,
}

pub fn feedback(outcome: &TriggerOutcome) -> Feedback {
    match outcome {
        TriggerOutcome::Status(TriggerGameActionStatus::Ok) => Feedback::ShowOk,
        TriggerOutcome::Status(TriggerGameActionStatus::RateLimited) => Feedback::Silent,
        TriggerOutcome::Demo => Feedback::ShowOk,
        TriggerOutcome::Cancelled => Feedback::Silent,
        TriggerOutcome::Status(_)
        | TriggerOutcome::CallFailed(_)
        | TriggerOutcome::NotConnected
        | TriggerOutcome::Unconfigured
        | TriggerOutcome::Refused => Feedback::ShowAlert,
    }
}

pub const PRESS_HOLD: &str = "press_hold";

/// The longest hold the game accepts; it clamps anything longer.
pub const MAX_HOLD_MS: u32 = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Charge {
    Tap,
    For(u32),
    WhileHeld,
}

impl Charge {
    #[must_use]
    pub fn from_settings(settings: &Settings) -> Self {
        match crate::style::text(settings, PRESS_HOLD) {
            Some("held") => Charge::WhileHeld,
            Some(text) => text
                .parse::<u32>()
                .ok()
                .filter(|ms| *ms > 0)
                .map_or(Charge::Tap, |ms| Charge::For(ms.min(MAX_HOLD_MS))),
            None => Charge::Tap,
        }
    }
}

/// The common outbound gate every game RPC passes through (B2/H1):
/// demo mode blocks all of them here, whatever key type or entry
/// point asked, and `epoch` is the eligibility revision: every
/// telemetry/stale/disconnect/context/demo/cancel transition
/// advances it, so a hold armed before the transition — or a call
/// already decided and spawned but not yet dispatched — can never
/// fire after it (B03). Spawned dispatch re-checks the revision
/// it captured at decision time immediately before the RPC.
#[derive(Clone, Default)]
struct Gate {
    demo: bool,
    /// Shared-loss revision: demo, telemetry/context/stale
    /// loss, cancel-all. Advances for every context at once.
    epoch: u64,
    /// Per-context cancellation revisions (M8): cancelling one
    /// context advances only its own revision, so another
    /// deck's still-valid hold and already-decided calls are
    /// untouched. A context with no entry is at revision 0.
    context_epochs: HashMap<String, u64>,
    /// Deaths the deck has noted so far (H1), compared against
    /// the count each armed hold captured at arm time.
    life_deaths: u64,
}

impl Gate {
    fn context_epoch(&self, context: &str) -> u64 {
        self.context_epochs.get(context).copied().unwrap_or(0)
    }
}

/// The eligibility a dispatch decision binds to (H1/M8): the
/// shared epoch, the deciding context's own epoch, the death
/// count, and a clone of the live status watch marked seen at
/// decision time. The stream re-publishes its status at
/// ingestion of every relevant transition (seat, regime,
/// pause, menu, loading, death, link replacement), so the
/// watch version is the authoritative live revision: a loss
/// and recovery that coalesce between deck ticks still move
/// it, and the spawned dispatch checks it at the last
/// cancellable point before the RPC.
struct Captured {
    demo: bool,
    epoch: u64,
    context_epoch: u64,
    life_deaths: u64,
    live: Option<sc_telemetry_client::StatusReceiver>,
}

#[derive(Default)]
pub struct TriggerDispatcher {
    windows: Mutex<HashMap<String, ActionWindow>>,
    holds: Mutex<HashMap<String, Hold>>,
    own_feedback: Mutex<HashSet<String>>,
    gate: Mutex<Gate>,
    /// Live status watch for the H1 dispatch check, wired by
    /// the deck (and re-wired when the supervisor respawns
    /// with fresh channels). `None` in unit rigs that drive
    /// the gate directly.
    live_status: Mutex<Option<sc_telemetry_client::StatusReceiver>>,
}

struct Hold {
    action: String,
    channel: Link,
    started_at: Instant,
    epoch: u64,
    context_epoch: u64,
    life_deaths: u64,
    gesture: Option<String>,
    require_still_down: bool,
    last_evidence: Instant,
    /// Last accepted beat sequence / generation held time
    /// (B3): duplicates and replays are not evidence.
    last_seq: u64,
    last_held_ms: u64,
    /// Live status watch marked seen at arm (H1): a relevant
    /// transition ingested during the hold — even one that
    /// already recovered before the deck tick or beat handler
    /// observed it — cancels instead of completing.
    live: Option<sc_telemetry_client::StatusReceiver>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HoldOutcome {
    pub repainted: usize,
    pub fired: Vec<String>,
    pub cancelled: Vec<String>,
}

struct ActionWindow {
    window: Duration,
    opened_at: Instant,
    last_press: Instant,
    state: WindowState,
}

enum WindowState {
    InFlight { waiters: Vec<String> },
    Settled(TriggerOutcome),
}

enum Decision {
    Attached,
    Reuse(TriggerOutcome),
    Call {
        window: Duration,
        since_previous: Option<Duration>,
    },
}

impl TriggerDispatcher {
    pub fn new() -> Self {
        Self::default()
    }

    /// Demo isolation at the common outbound boundary (B2): while
    /// demo is on, every entry point below refuses to issue a real
    /// RPC, whatever key type asked. Turning demo on or off also
    /// cancels every armed hold, so a hold begun against one world
    /// never completes against the other.
    pub fn set_demo(&self, deck: &DeckHandle, outbox: &Outbox, demo: bool) -> bool {
        {
            let mut gate = self.gate.lock();
            if gate.demo == demo {
                return false;
            }
            gate.demo = demo;
        }
        self.cancel_all(deck, outbox, "demo mode changed");
        true
    }

    #[must_use]
    pub fn demo(&self) -> bool {
        self.gate.lock().demo
    }

    /// Note the game's death count (H1). Called on every render
    /// tick and before a still-down beat is judged, so a
    /// death-event-only change (health never read zero, or Died
    /// coalesced with Revived) is seen before any hold completes.
    /// Holds compare it against the count they captured at arm:
    /// a hold armed after the death carries the new count and is
    /// untouched, so this never blanket-cancels.
    pub fn note_life_deaths(&self, deaths: u64) {
        self.gate.lock().life_deaths = deaths;
    }

    /// Cancels every armed hold-to-confirm (H1): telemetry loss,
    /// staleness, disconnect, context (regime/seat/device) change,
    /// demo change. Bumps the epoch so a hold that somehow survives
    /// in the map still cannot fire on a later tick. This is
    /// cancellation, not a release: nothing fires (H2).
    pub fn cancel_all(&self, deck: &DeckHandle, outbox: &Outbox, reason: &str) -> usize {
        self.gate.lock().epoch += 1;
        let cancelled: Vec<(String, Hold)> = self.holds.lock().drain().collect();
        for (context, hold) in &cancelled {
            deck.logger().info(format!(
                "`{}` hold cancelled ({reason}) after {} ms of {} ms; not fired",
                hold.action,
                Instant::now()
                    .saturating_duration_since(hold.started_at)
                    .as_millis(),
                HOLD_DURATION.as_millis()
            ));
            restore(outbox, context);
        }
        cancelled.len()
    }

    /// Wire (or re-wire after a supervisor respawn) the live
    /// status watch the H1 dispatch check reads. Captured
    /// clones from a replaced stream see their sender drop,
    /// which also cancels: an approved call never rides the
    /// old link.
    pub fn set_live_status(&self, status: sc_telemetry_client::StatusReceiver) {
        *self.live_status.lock() = Some(status);
    }

    /// A clone of the live status watch marked seen now, for
    /// binding a hold or release to the stream revision at
    /// arm/down (H1). `None` when unwired (unit rigs).
    pub fn live_status_snapshot(&self) -> Option<sc_telemetry_client::StatusReceiver> {
        self.live_status.lock().clone().map(|mut rx| {
            rx.borrow_and_update();
            rx
        })
    }

    /// Cancels one context's armed hold without firing it: the
    /// distinct cancellation path for willDisappear, device
    /// disconnect, rebind, and shell cancellation — never routed
    /// through the genuine-release (`keyUp`) path (H2).
    /// Scoped to this context only (M8): it advances this
    /// context's revision, never the shared epoch, so another
    /// deck's hold or decided call survives it.
    pub fn cancel_context(
        &self,
        deck: &DeckHandle,
        outbox: &Outbox,
        context: &str,
        reason: &str,
    ) -> bool {
        // Advance this context's eligibility even when no hold
        // is armed: a call already decided for this context may
        // be spawned but not yet dispatched, and cancellation
        // must still stop it — without touching any other
        // context (M8).
        *self
            .gate
            .lock()
            .context_epochs
            .entry(context.to_owned())
            .or_default() += 1;
        let Some(hold) = self.holds.lock().remove(context) else {
            return false;
        };
        deck.logger().info(format!(
            "`{}` hold cancelled ({reason}) after {} ms of {} ms; not fired",
            hold.action,
            Instant::now()
                .saturating_duration_since(hold.started_at)
                .as_millis(),
            HOLD_DURATION.as_millis()
        ));
        restore(outbox, context);
        true
    }

    /// Gesture-scoped shell cancellation (M8): a delayed
    /// cancel naming an old gesture must not kill a new hold
    /// the same context has since armed. An empty gesture is
    /// the legacy unscoped form and cancels the context.
    /// Returns true when this call cancelled (or retired) the
    /// named gesture's hold.
    pub fn cancel_context_gesture(
        &self,
        deck: &DeckHandle,
        outbox: &Outbox,
        context: &str,
        gesture: &str,
        reason: &str,
    ) -> bool {
        if !gesture.is_empty() {
            let armed = self.holds.lock();
            if let Some(hold) = armed.get(context) {
                if hold.gesture.as_deref() != Some(gesture) {
                    return false;
                }
            }
        }
        self.cancel_context(deck, outbox, context, reason);
        true
    }

    /// Positive still-down evidence for one touchscreen gesture
    /// (B3/B04). Only the exact gesture that armed the hold
    /// counts; delayed or replayed evidence for another
    /// gesture, or after cancellation, revives nothing.
    ///
    /// Completion is generation-bound: the beat must carry a
    /// strictly increasing sequence and a shell-measured held
    /// time at/after the threshold, generated with no gap past
    /// expiry from the previous beat, and arrive with no gap
    /// past expiry either. A beat generated before the
    /// threshold can therefore never complete the hold however
    /// late it arrives (early lift + delayed beat = zero), a
    /// duplicate or replayed sequence is ignored entirely, and
    /// the completing decision is consumed once because the
    /// hold leaves the map. The render tick never completes a
    /// touchscreen hold. A beat arriving after an evidence gap
    /// past expiry cancels instead of refreshing or completing.
    pub fn still_down(
        self: &Arc<Self>,
        deck: &DeckHandle,
        outbox: &Outbox,
        context: &str,
        gesture: &str,
        evidence: StillDown,
        now: Instant,
    ) -> HoldOutcome {
        let gate = self.gate.lock().clone();
        enum Beat {
            Ignored,
            Refreshed,
            Cancelled(String, &'static str),
            Complete(String, Link),
        }
        let beat = {
            let mut holds = self.holds.lock();
            match holds.get(context) {
                Some(hold) if hold.gesture.as_deref() == Some(gesture) => {
                    if hold
                        .live
                        .as_ref()
                        .is_some_and(|rx| !matches!(rx.has_changed(), Ok(false)))
                    {
                        // H1: a relevant transition was ingested
                        // during the hold, even if it already
                        // recovered and no tick has applied it.
                        let action = hold.action.clone();
                        holds.remove(context);
                        Beat::Cancelled(action, "game context changed")
                    } else if gate.demo
                        || hold.epoch != gate.epoch
                        || hold.context_epoch != gate.context_epoch(context)
                    {
                        let action = hold.action.clone();
                        holds.remove(context);
                        Beat::Cancelled(action, "gate changed")
                    } else if hold.life_deaths != gate.life_deaths {
                        // Died after the arm (H1): this beat must
                        // cancel, never complete — however the
                        // death arrived (event-only, or coalesced
                        // with its revival before this beat).
                        let action = hold.action.clone();
                        holds.remove(context);
                        Beat::Cancelled(action, "the player died")
                    } else if now.saturating_duration_since(hold.last_evidence)
                        > STILL_DOWN_MAX_AGE
                    {
                        // Expiry cancels: this beat arrived after
                        // the evidence had already stopped for
                        // too long, so it proves nothing about
                        // the interval in between.
                        let action = hold.action.clone();
                        holds.remove(context);
                        Beat::Cancelled(action, "still-down evidence stopped")
                    } else if evidence.is_generation_bound()
                        && (evidence.seq.expect("bound") <= hold.last_seq
                            || evidence.held_ms.expect("bound") < hold.last_held_ms)
                    {
                        // Duplicate or replayed beat (B3): not
                        // evidence, no refresh, no completion.
                        Beat::Ignored
                    } else if evidence.is_generation_bound()
                        && hold.last_held_ms > 0
                        && evidence.held_ms.expect("bound") - hold.last_held_ms
                            > STILL_DOWN_MAX_AGE.as_millis() as u64
                    {
                        // Generation gap past expiry: contact
                        // evidence stopped in shell time even if
                        // arrival was compressed (B3).
                        let action = hold.action.clone();
                        holds.remove(context);
                        Beat::Cancelled(action, "still-down evidence stopped")
                    } else if evidence.is_generation_bound()
                        && evidence.held_ms.expect("bound")
                            >= HOLD_DURATION.as_millis() as u64
                        && now.saturating_duration_since(hold.started_at)
                            >= HOLD_DURATION
                    {
                        // The final contact decision: generated
                        // after the interval by the continuously
                        // held gesture, sequenced, in date, and
                        // consumed once by removing the hold.
                        let hold = holds.remove(context).expect("checked above");
                        Beat::Complete(hold.action, hold.channel)
                    } else {
                        let hold = holds.get_mut(context).expect("checked above");
                        hold.last_evidence = now;
                        if evidence.is_generation_bound() {
                            hold.last_seq = evidence.seq.expect("bound");
                            hold.last_held_ms = evidence.held_ms.expect("bound");
                        }
                        Beat::Refreshed
                    }
                }
                _ => Beat::Ignored,
            }
        };
        let mut outcome = HoldOutcome::default();
        match beat {
            Beat::Ignored | Beat::Refreshed => {}
            Beat::Cancelled(action, reason) => {
                deck.logger().info(format!(
                    "`{action}` hold cancelled ({reason}); not fired"
                ));
                restore(outbox, context);
                outcome.cancelled.push(action);
            }
            Beat::Complete(action, channel) => {
                deck.logger().info(format!(
                    "`{action}` confirmed by a {} ms hold",
                    HOLD_DURATION.as_millis()
                ));
                restore(outbox, context);
                self.press_confirmed(deck, Some(channel), &action, context);
                outcome.fired.push(action);
            }
        }
        outcome
    }

    /// The eligibility revisions for one context (B03/M8):
    /// charged and dial releases capture them at down and must
    /// still match at release, so a shared loss (seat, regime,
    /// pause, death, stale, demo) or this context's own
    /// cancellation stops the release firing even when it is
    /// processed before the tick that would have cancelled the
    /// hold — while another context's cancellation does not.
    #[must_use]
    pub fn eligibility_epoch(&self, context: &str) -> (u64, u64) {
        let gate = self.gate.lock();
        (gate.epoch, gate.context_epoch(context))
    }

    /// True only while both captured revisions still stand
    /// for this context and demo is off.
    #[must_use]
    pub fn epoch_current(&self, context: &str, epoch: (u64, u64)) -> bool {
        let gate = self.gate.lock();
        !gate.demo && gate.epoch == epoch.0 && gate.context_epoch(context) == epoch.1
    }

    /// The eligibility a dispatch decision for `context`
    /// binds to, including the live status watch marked seen
    /// now (H1).
    fn eligibility(&self, context: &str) -> Captured {
        let gate = self.gate.lock();
        let live = self.live_status_snapshot();
        Captured {
            demo: gate.demo,
            epoch: gate.epoch,
            context_epoch: gate.context_epoch(context),
            life_deaths: gate.life_deaths,
            live,
        }
    }

    /// True only while the captured eligibility still stands
    /// at the last cancellable dispatch point: same shared and
    /// context revisions, same death count, still not demo,
    /// and the live stream revision has not moved since the
    /// decision (H1: a relevant transition ingested after the
    /// decision — even one that already recovered, or a link
    /// replacement that dropped the old sender — cancels).
    fn still_eligible(&self, context: &str, captured: &Captured) -> bool {
        {
            let gate = self.gate.lock();
            if gate.demo
                || gate.epoch != captured.epoch
                || gate.context_epoch(context) != captured.context_epoch
                || gate.life_deaths != captured.life_deaths
            {
                return false;
            }
        }
        match &captured.live {
            None => true,
            Some(rx) => matches!(rx.has_changed(), Ok(false)),
        }
    }

    pub fn press(
        self: &Arc<Self>,
        deck: &DeckHandle,
        channel: Option<Link>,
        action: &str,
        context: &str,
    ) {
        self.press_for(deck, channel, action, context, None);
    }

    pub fn press_for(
        self: &Arc<Self>,
        deck: &DeckHandle,
        channel: Option<Link>,
        action: &str,
        context: &str,
        hold_ms: Option<u32>,
    ) {
        self.press_inner(deck, channel, action, context, hold_ms, false);
    }

    /// Only a completed hold-to-confirm may fire a dangerous action.
    fn press_confirmed(
        self: &Arc<Self>,
        deck: &DeckHandle,
        channel: Option<Link>,
        action: &str,
        context: &str,
    ) {
        self.press_inner(deck, channel, action, context, None, true);
    }

    fn press_inner(
        self: &Arc<Self>,
        deck: &DeckHandle,
        channel: Option<Link>,
        action: &str,
        context: &str,
        hold_ms: Option<u32>,
        confirmed: bool,
    ) {
        if action.is_empty() {
            deck.logger().warn(format!(
                "trigger key {context} has no action configured; pick one in the Property Inspector"
            ));
            self.report(deck, context, "", &TriggerOutcome::Unconfigured);
            return;
        }
        let captured = self.eligibility(context);
        if captured.demo {
            self.report(deck, context, action, &TriggerOutcome::Demo);
            return;
        }
        if !confirmed && holds_by_default(action) {
            deck.logger().warn(format!(
                "`{action}` is destructive and was not hold-confirmed; refusing to fire it \
                 from {context}"
            ));
            self.report(deck, context, action, &TriggerOutcome::Refused);
            return;
        }

        let Some(channel) = channel else {
            self.report(deck, context, action, &TriggerOutcome::NotConnected);
            return;
        };

        match self.decide(action, context, Instant::now()) {
            Decision::Attached => {}
            Decision::Reuse(outcome) => self.report(deck, context, action, &outcome),
            Decision::Call {
                window,
                since_previous,
            } => {
                let dispatcher = Arc::clone(self);
                let deck = deck.clone();
                let action = action.to_owned();
                let dispatch_context = context.to_owned();
                tokio::spawn(async move {
                    // Re-check eligibility at the last dispatch
                    // decision, against the live stream revision
                    // (H1): demo, seat/context loss, stale or
                    // cancellation after this press was decided —
                    // even after a completed hold left the hold
                    // map, and even if the loss already recovered
                    // before any tick observed it — means zero
                    // real RPCs leave (B02/B03).
                    let outcome = if dispatcher.still_eligible(&dispatch_context, &captured) {
                        call(&channel, &action, hold_ms).await
                    } else {
                        TriggerOutcome::Cancelled
                    };
                    let waiters = dispatcher.settle(&action, &outcome, window, since_previous);
                    for context in waiters {
                        dispatcher.report(&deck, &context, &action, &outcome);
                    }
                });
            }
        }
    }

    /// Like `press_for` but bypasses the coalescing window: live
    /// speed-limiter increments/remainder are distinct intended
    /// presses, and swallowing them would silently shorten the hold.
    pub fn press_for_direct(
        self: &Arc<Self>,
        deck: &DeckHandle,
        channel: Option<Link>,
        action: &str,
        context: &str,
        hold_ms: u32,
    ) {
        let captured = self.eligibility(context);
        if captured.demo {
            self.report(deck, context, action, &TriggerOutcome::Demo);
            return;
        }
        if holds_by_default(action) {
            deck.logger().warn(format!(
                "`{action}` is destructive and cannot be charged/direct-fired from {context}"
            ));
            self.report(deck, context, action, &TriggerOutcome::Refused);
            return;
        }
        let Some(channel) = channel else {
            self.report(deck, context, action, &TriggerOutcome::NotConnected);
            return;
        };
        let dispatcher = Arc::clone(self);
        let deck = deck.clone();
        let action = action.to_owned();
        let context = context.to_owned();
        tokio::spawn(async move {
            let outcome = if dispatcher.still_eligible(&context, &captured) {
                call(&channel, &action, Some(hold_ms)).await
            } else {
                TriggerOutcome::Cancelled
            };
            dispatcher.report(&deck, &context, &action, &outcome);
        });
    }

    pub fn press_key(
        self: &Arc<Self>,
        deck: &DeckHandle,
        outbox: &Outbox,
        channel: Option<Link>,
        action: &str,
        context: &str,
        settings: &Settings,
    ) {
        self.press_key_with_meta(
            deck,
            outbox,
            channel,
            action,
            context,
            settings,
            &PressMeta::default(),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn press_key_with_meta(
        self: &Arc<Self>,
        deck: &DeckHandle,
        outbox: &Outbox,
        channel: Option<Link>,
        action: &str,
        context: &str,
        settings: &Settings,
        meta: &PressMeta,
    ) {
        if self.demo() && !action.is_empty() {
            self.report(deck, context, action, &TriggerOutcome::Demo);
            return;
        }
        if action.is_empty() || !requires_hold(action, settings) {
            self.press(deck, channel, action, context);
            return;
        }
        let Some(channel) = channel else {
            self.press(deck, None, action, context);
            return;
        };

        {
            let (epoch, context_epoch) = self.eligibility_epoch(context);
            let mut holds = self.holds.lock();
            if holds.contains_key(context) {
                deck.logger().debug(|| {
                    format!("{context} is already arming `{action}`; ignoring the press")
                });
                return;
            }
            let now = Instant::now();
            holds.insert(
                context.to_owned(),
                Hold {
                    action: action.to_owned(),
                    channel,
                    started_at: now,
                    epoch,
                    context_epoch,
                    life_deaths: meta.life_deaths,
                    gesture: meta.gesture.clone(),
                    require_still_down: meta.require_still_down,
                    // The down itself is the first evidence.
                    last_evidence: now,
                    last_seq: 0,
                    last_held_ms: 0,
                    live: self.live_status_snapshot(),
                },
            );
        }

        deck.logger().info(format!(
            "`{action}` is destructive; hold {} ms to confirm",
            HOLD_DURATION.as_millis()
        ));
        self.paint(outbox, context, action, Overlay::new(0));
    }

    /// A genuine release before the gate: cancels the armed hold.
    /// Cancellation from elsewhere must use `cancel_context` /
    /// `cancel_all`, never synthesise this release (H2).
    pub fn release(&self, deck: &DeckHandle, outbox: &Outbox, context: &str) {
        let Some(hold) = self.holds.lock().remove(context) else {
            return;
        };
        deck.logger().info(format!(
            "`{}` cancelled — released after {} ms of {} ms",
            hold.action,
            Instant::now()
                .saturating_duration_since(hold.started_at)
                .as_millis(),
            HOLD_DURATION.as_millis()
        ));
        restore(outbox, context);
    }

    pub fn forget(&self, context: &str) -> bool {
        self.holds.lock().remove(context).is_some()
    }

    /// Advances every armed hold; called once per render tick, which is the hold's only clock.
    pub fn tick_holds(
        self: &Arc<Self>,
        deck: &DeckHandle,
        outbox: &Outbox,
        now: Instant,
    ) -> HoldOutcome {
        let gate = self.gate.lock().clone();
        // Resolved under the lock, acted on after it: firing takes the window lock.
        let mut running = Vec::new();
        let mut complete = Vec::new();
        let mut cancelled = Vec::new();
        {
            let mut holds = self.holds.lock();
            holds.retain(|context, held| {
                if held
                    .live
                    .as_ref()
                    .is_some_and(|rx| !matches!(rx.has_changed(), Ok(false)))
                {
                    cancelled.push((
                        context.clone(),
                        held.action.clone(),
                        "game context changed",
                    ));
                    return false;
                }
                if gate.demo
                    || held.epoch != gate.epoch
                    || held.context_epoch != gate.context_epoch(context)
                {
                    cancelled.push((context.clone(), held.action.clone(), "gate changed"));
                    return false;
                }
                if held.life_deaths != gate.life_deaths {
                    // Died after the arm (H1): cancel on this
                    // tick, never complete — including a death
                    // coalesced with its revival, which no
                    // dead_changed transition ever reported.
                    cancelled.push((context.clone(), held.action.clone(), "the player died"));
                    return false;
                }
                // B04: a touchscreen hold with no recent positive
                // still-down evidence from its own gesture is
                // cancelled, never completed on the down alone —
                // checked before completion, so silence that spans
                // the threshold cannot fire at the threshold.
                if held.require_still_down
                    && now.saturating_duration_since(held.last_evidence) > STILL_DOWN_MAX_AGE
                {
                    cancelled.push((
                        context.clone(),
                        held.action.clone(),
                        "still-down evidence stopped",
                    ));
                    return false;
                }
                let elapsed = now.saturating_duration_since(held.started_at);
                // Evidence-driven completion (B04): a touchscreen
                // hold completes only on a still-down beat at or
                // after the threshold (see `still_down`), never on
                // this tick with merely-recent evidence. The tick
                // only expires it once evidence stops. Physical
                // holds keep completing here.
                if elapsed >= HOLD_DURATION && !held.require_still_down {
                    complete.push((context.clone(), held.action.clone(), held.channel.clone()));
                    return false;
                }
                // The ring stays below complete until the final
                // contact decision lands (B3): a touchscreen
                // hold at/past the threshold with no decision
                // yet has not fired and must not look complete.
                let overlay = if held.require_still_down {
                    Overlay::new(
                        Overlay::at(elapsed.as_millis(), HOLD_DURATION.as_millis())
                            .step
                            .min(hold::STEPS - 1),
                    )
                } else {
                    Overlay::at(elapsed.as_millis(), HOLD_DURATION.as_millis())
                };
                running.push((context.clone(), held.action.clone(), overlay));
                true
            });
        }

        let mut outcome = HoldOutcome::default();
        for (context, action, reason) in cancelled {
            deck.logger().info(format!(
                "`{action}` hold cancelled ({reason}); not fired"
            ));
            restore(outbox, &context);
            outcome.cancelled.push(action);
        }
        for (context, action, overlay) in running {
            if self.paint(outbox, &context, &action, overlay) {
                outcome.repainted += 1;
            }
        }
        for (context, action, channel) in complete {
            deck.logger().info(format!(
                "`{action}` confirmed by a {} ms hold",
                HOLD_DURATION.as_millis()
            ));
            restore(outbox, &context);
            self.press_confirmed(deck, Some(channel), &action, &context);
            outcome.fired.push(action);
        }
        outcome
    }

    #[must_use]
    pub fn holding(&self) -> HashSet<String> {
        self.holds.lock().keys().cloned().collect()
    }

    #[must_use]
    pub fn is_holding(&self, context: &str) -> bool {
        self.holds.lock().contains_key(context)
    }

    /// The gesture that armed this context's hold, if any.
    #[must_use]
    pub fn hold_gesture(&self, context: &str) -> Option<String> {
        self.holds
            .lock()
            .get(context)
            .and_then(|hold| hold.gesture.clone())
    }

    fn paint(&self, outbox: &Outbox, context: &str, action: &str, overlay: Overlay) -> bool {
        let digest = overlay.digest();
        if outbox.is_current(context, &digest) {
            return false;
        }

        let beneath = icon_art(action);
        let image = match overlay
            .render(beneath.is_some())
            .png_image(beneath.as_deref())
        {
            Ok(image) => image,
            Err(error) => {
                debug_assert!(false, "the hold overlay failed to render: {error}");
                return false;
            }
        };

        outbox.enqueue_if_changed(
            context,
            KeyUpdate::new(
                DrainClass::Flash,
                digest,
                vec![Outbound::set_image(context, image)],
            ),
        )
    }

    pub fn window_for(&self, action: &str) -> Duration {
        self.windows
            .lock()
            .get(action)
            .map_or(DEFAULT_WINDOW, |entry| entry.window)
    }

    fn decide(&self, action: &str, context: &str, now: Instant) -> Decision {
        let mut windows = self.windows.lock();

        let previous = windows.get(action).map(|entry| {
            (
                entry.window,
                entry.opened_at,
                entry.last_press,
                entry.state.is_in_flight(),
            )
        });

        let coalesce = previous.is_some_and(|(window, opened_at, _, in_flight)| {
            in_flight || now.saturating_duration_since(opened_at) < window
        });

        if coalesce {
            let entry = windows
                .get_mut(action)
                .expect("previous was read from this map under the same lock");
            entry.last_press = now;
            return match &mut entry.state {
                WindowState::InFlight { waiters } => {
                    waiters.push(context.to_owned());
                    Decision::Attached
                }
                WindowState::Settled(outcome) => Decision::Reuse(outcome.clone()),
            };
        }

        let window = match previous {
            Some((window, _, last_press, _)) => {
                decayed(window, now.saturating_duration_since(last_press))
            }
            None => DEFAULT_WINDOW,
        };
        let since_previous =
            previous.map(|(_, opened_at, _, _)| now.saturating_duration_since(opened_at));

        windows.insert(
            action.to_owned(),
            ActionWindow {
                window,
                opened_at: now,
                last_press: now,
                state: WindowState::InFlight {
                    waiters: vec![context.to_owned()],
                },
            },
        );

        Decision::Call {
            window,
            since_previous,
        }
    }

    fn settle(
        &self,
        action: &str,
        outcome: &TriggerOutcome,
        window_at_issue: Duration,
        since_previous: Option<Duration>,
    ) -> Vec<String> {
        let mut windows = self.windows.lock();
        let Some(entry) = windows.get_mut(action) else {
            return Vec::new();
        };

        if *outcome == TriggerOutcome::Status(TriggerGameActionStatus::RateLimited) {
            if let Some(gap) = since_previous.filter(|gap| *gap >= window_at_issue) {
                entry.window = entry.window.max((gap + WIDEN_MARGIN).min(MAX_WINDOW));
            }
        }

        match std::mem::replace(&mut entry.state, WindowState::Settled(outcome.clone())) {
            WindowState::InFlight { waiters } => waiters,
            WindowState::Settled(_) => Vec::new(),
        }
    }

    fn report(&self, deck: &DeckHandle, context: &str, action: &str, outcome: &TriggerOutcome) {
        log_outcome(deck, action, context, outcome);
        match feedback(outcome) {
            Feedback::ShowOk if self.own_feedback.lock().contains(context) => {}
            Feedback::ShowOk => deck.show_ok(context),
            Feedback::ShowAlert => deck.show_alert(context),
            Feedback::Silent => {}
        }
    }

    pub fn set_own_feedback(&self, context: &str, own: bool) {
        let mut keys = self.own_feedback.lock();
        if own {
            keys.insert(context.to_owned());
        } else {
            keys.remove(context);
        }
    }
}

impl WindowState {
    fn is_in_flight(&self) -> bool {
        matches!(self, WindowState::InFlight { .. })
    }
}

fn restore(outbox: &Outbox, context: &str) -> bool {
    outbox.enqueue_if_changed(
        context,
        KeyUpdate::new(
            DrainClass::Flash,
            hold::CLEARED,
            vec![Outbound::set_image(context, ImageSource::Clear)],
        ),
    )
}

async fn call(channel: &Link, action: &str, hold_ms: Option<u32>) -> TriggerOutcome {
    match tokio::time::timeout(RPC_TIMEOUT, trigger_game_action(channel, action, hold_ms)).await {
        Ok(Ok(status)) => TriggerOutcome::Status(status),
        Ok(Err(error)) => TriggerOutcome::CallFailed(error.to_string()),
        Err(_elapsed) => TriggerOutcome::CallFailed(format!(
            "the game did not answer within {}s",
            RPC_TIMEOUT.as_secs()
        )),
    }
}

fn log_outcome(deck: &DeckHandle, action: &str, context: &str, outcome: &TriggerOutcome) {
    let logger = deck.logger();
    match outcome {
        TriggerOutcome::Status(TriggerGameActionStatus::UnknownAction) => logger.warn(format!(
            "the game rejected `{action}` as UNKNOWN_ACTION; the plugin's allowlist and the \
             running game version disagree"
        )),
        TriggerOutcome::Status(TriggerGameActionStatus::Unspecified) => logger.warn(format!(
            "`{action}` returned UNSPECIFIED; treating it as FAILED"
        )),
        TriggerOutcome::Status(TriggerGameActionStatus::Filtered) => logger.info(format!(
            "the game is blocking `{action}` right now (FILTERED — a cutscene, a menu, or the \
             pilot incapacitated)"
        )),
        TriggerOutcome::CallFailed(error) => {
            logger.warn(format!("`{action}` could not be sent: {error}"));
        }
        TriggerOutcome::NotConnected => {
            logger.info(format!(
                "`{action}` pressed while not connected to the game"
            ));
        }
        TriggerOutcome::Unconfigured => {}
        TriggerOutcome::Demo => logger.debug(|| {
            format!("demo mode: `{action}` on {context} not sent to the game")
        }),
        TriggerOutcome::Cancelled => logger.info(format!(
            "`{action}` on {context} cancelled before it was sent"
        )),
        TriggerOutcome::Refused => {}
        TriggerOutcome::Status(status) => {
            let name = status.as_str_name();
            logger.debug(|| format!("`{action}` on {context}: {name}"));
        }
    }
}

fn decayed(window: Duration, quiet: Duration) -> Duration {
    if window <= DEFAULT_WINDOW || quiet < QUIET_PERIOD {
        return window.max(DEFAULT_WINDOW);
    }
    let periods = u32::try_from(quiet.as_millis() / QUIET_PERIOD.as_millis()).unwrap_or(u32::MAX);
    let factor = 1u32 << periods.min(4);
    (window / factor).max(DEFAULT_WINDOW)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeSet;

    use crate::style::Rgb;
    use serde_json::json;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

    use crate::log::{LogLevel, Logger};
    use crate::tick::TICK;

    const ASSETS_TOML: &str = include_str!("../../../../assets.toml");

    struct Rig {
        dispatcher: Arc<TriggerDispatcher>,
        deck: DeckHandle,
        events: UnboundedReceiver<Outbound>,
        outbox: Outbox,
    }

    impl Rig {
        fn new() -> Self {
            let (out, events) = unbounded_channel();
            let logger = Arc::new(Logger::new(out.clone()));
            logger.set_level(LogLevel::Debug);
            Self {
                dispatcher: Arc::new(TriggerDispatcher::new()),
                deck: DeckHandle::new(out, logger),
                events,
                outbox: Outbox::default(),
            }
        }

        fn appear(&self, context: &str) {
            self.outbox.register(context);
        }

        fn press(&self, context: &str, action: &str, settings: &Settings) {
            self.dispatcher.press_key(
                &self.deck,
                &self.outbox,
                Some(dead_channel()),
                action,
                context,
                settings,
            );
        }

        fn tick(&self, now: Instant) -> HoldOutcome {
            self.dispatcher.tick_holds(&self.deck, &self.outbox, now)
        }

        fn drain(&self) -> Vec<KeyUpdate> {
            let mut seen = Vec::new();
            while let Some((context, update)) = self.outbox.take_next() {
                assert_eq!(
                    update.class,
                    DrainClass::Flash,
                    "hold overlays drain on the flash class"
                );
                self.outbox.commit(&context, &update.digest);
                seen.push(update);
            }
            seen
        }

        fn events(&mut self) -> Vec<Outbound> {
            let mut seen = Vec::new();
            while let Ok(command) = self.events.try_recv() {
                seen.push(command);
            }
            seen
        }
    }

    fn dead_channel() -> Link {
        Link::new(
            tonic::transport::Channel::from_static("http://127.0.0.1:1").connect_lazy(),
            sc_telemetry_client::Bearer::default(),
        )
    }

    fn issued_a_call(dispatcher: &TriggerDispatcher, action: &str) -> bool {
        dispatcher.windows.lock().contains_key(action)
    }

    fn set_images(commands: &[Outbound]) -> Vec<&Outbound> {
        commands
            .iter()
            .filter(|command| matches!(command, Outbound::SetImage { .. }))
            .collect()
    }

    #[test]
    fn the_danger_list_is_read_out_of_assets_toml() {
        let mut from_file = BTreeSet::new();
        for block in ASSETS_TOML.split("[[asset]]").skip(1) {
            let name = block
                .lines()
                .find_map(|line| line.split_once('=').filter(|(k, _)| k.trim() == "action"))
                .map(|(_, value)| value.trim().trim_matches('"'))
                .expect("every [[asset]] names an action");
            if block
                .lines()
                .any(|line| line.replace(' ', "") == "hold_to_confirm=true")
            {
                from_file.insert(name);
            }
        }

        let compiled: BTreeSet<&str> = ACTION_ASSETS
            .iter()
            .filter(|entry| entry.hold_to_confirm)
            .map(|entry| entry.action)
            .collect();
        assert_eq!(
            compiled, from_file,
            "the compiled table has drifted from assets.toml"
        );
        assert!(
            !compiled.is_empty(),
            "assets.toml marks nothing destructive, so this test proves nothing"
        );
    }

    #[test]
    fn the_destructive_actions_this_build_ships_arm_on_a_hold() {
        for action in ["v_self_destruct", "v_eject", "v_emergency_exit"] {
            if asset(action).is_some() {
                assert!(holds_by_default(action), "`{action}` is destructive");
            }
        }
        assert!(holds_by_default("v_self_destruct"));
        assert!(holds_by_default("v_eject"));
        assert!(holds_by_default("v_emergency_exit"));
        assert!(holds_by_default("v_jettison_volatile_cargo"));

        assert!(!holds_by_default("v_lights"));
        assert!(!holds_by_default("v_toggle_landing_system"));
        assert!(!holds_by_default("v_something_new"));
        assert!(!holds_by_default(""));
    }

    fn theme() -> Theme {
        Theme::default()
            .with(Role::Accent, Rgb(1, 2, 3))
            .with(Role::Mode, Rgb(4, 5, 6))
            .with(Role::Danger, Rgb(7, 8, 9))
    }

    fn glyph(action: &str, settings: &serde_json::Value) -> Rgb {
        TriggerStyle::from_settings(settings, &theme(), trigger_default(action, settings)).color
    }

    #[test]
    fn danger_actions_default_to_the_danger_role() {
        assert_eq!(glyph("v_eject", &json!({})), theme().get(Role::Danger));
        assert_eq!(
            glyph("v_self_destruct", &json!({})),
            theme().get(Role::Danger)
        );
    }

    #[test]
    fn a_role_setting_beats_the_danger_default() {
        let settings = json!({ "icon_color": "role:mode" });
        assert_eq!(glyph("v_eject", &settings), theme().get(Role::Mode));
    }

    #[test]
    fn a_hex_setting_beats_the_danger_default() {
        let settings = json!({ "icon_color": "#00ff00" });
        assert_eq!(
            glyph("v_eject", &settings),
            Rgb::parse("#00ff00").expect("hex")
        );
    }

    #[test]
    fn icon_role_sets_the_default() {
        let settings = json!({ "icon_role": "mode" });
        assert_eq!(glyph("v_invoke_ping", &settings), theme().get(Role::Mode));
    }

    #[test]
    fn a_colour_setting_beats_the_page_role() {
        let settings = json!({ "icon_role": "mode", "icon_color": "role:danger" });
        assert_eq!(glyph("v_invoke_ping", &settings), theme().get(Role::Danger));
    }

    #[test]
    fn default_keeps_the_page_role() {
        let settings = json!({ "icon_role": "mode", "icon_style": "glyph" });
        assert_eq!(glyph("v_eject", &settings), theme().get(Role::Mode));
    }

    #[test]
    fn ordinary_triggers_default_to_accent() {
        assert_eq!(glyph("v_lights", &json!({})), theme().get(Role::Accent));
    }

    #[test]
    fn a_dangerous_action_cannot_be_opted_out_and_a_benign_one_can_opt_in() {
        // L1: the compiled danger data forces the hold.
        assert!(requires_hold(
            "v_eject",
            &json!({ "hold_to_confirm": false })
        ));
        assert!(!requires_hold(
            "v_lights",
            &json!({ "hold_to_confirm": false })
        ));
        assert!(requires_hold(
            "v_lights",
            &json!({ "hold_to_confirm": true })
        ));

        assert!(requires_hold("v_eject", &json!({})));
        assert!(requires_hold(
            "v_eject",
            &json!({ "action_name": "v_eject" })
        ));
        assert!(!requires_hold("v_lights", &json!({})));

        assert!(requires_hold(
            "v_eject",
            &json!({ "hold_to_confirm": "false" })
        ));
        assert!(requires_hold("v_eject", &json!({ "hold_to_confirm": 0 })));
    }

    #[test]
    fn the_hold_is_a_whole_number_of_ticks_and_of_overlay_steps() {
        assert_eq!(HOLD_DURATION, Duration::from_millis(1_500));
        assert_eq!(HOLD_DURATION.as_millis() % TICK.as_millis(), 0);
        assert_eq!(
            HOLD_DURATION.as_millis() / TICK.as_millis(),
            u128::from(hold::STEPS)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_hold_fires_the_action_exactly_once() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));

        let mut fired = Vec::new();
        let mut fired_on = None;
        for pass in 0..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            if !outcome.fired.is_empty() {
                fired_on.get_or_insert(pass);
            }
            fired.extend(outcome.fired);
        }

        assert_eq!(fired, vec!["v_eject".to_owned()]);
        assert_eq!(fired_on, Some(hold::STEPS.into()));
        assert!(issued_a_call(&rig.dispatcher, "v_eject"));
        assert!(!rig.dispatcher.is_holding("eject-key"));
    }

    #[tokio::test(start_paused = true)]
    async fn round2_silent_touchscreen_hold_expires_and_never_revives() {
        // B04: down delivered, then silence (no socket close, local
        // release unseen). Evidence expiry cancels; replayed
        // evidence/down revives nothing.
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        let meta = PressMeta {
            gesture: Some("g1".to_owned()),
            require_still_down: true,
            life_deaths: 0,
        };
        let beat = |rig: &Rig, gesture: &str, ms: u64| {
            rig.dispatcher.still_down(
                &rig.deck, &rig.outbox, "eject-key", gesture,
                StillDown::generated(ms / 200, ms, ms >= 1_600),
                start + Duration::from_millis(ms))
        };
        rig.dispatcher.press_key_with_meta(
            &rig.deck, &rig.outbox, Some(dead_channel()),
            "v_eject", "eject-key", &json!({}), &meta);
        assert!(rig.dispatcher.is_holding("eject-key"));
        // Wrong-gesture evidence does not refresh.
        assert!(beat(&rig, "other", 600).fired.is_empty());
        let outcome = rig.tick(start + Duration::from_millis(700));
        assert!(outcome.fired.is_empty(), "B04: stale evidence fires nothing");
        assert!(!rig.dispatcher.is_holding("eject-key"),
            "B04: stale evidence cancels the hold");
        // Drain past the threshold and replay: still zero.
        assert!(beat(&rig, "g1", 1_400).fired.is_empty());
        let outcome = rig.tick(start + Duration::from_millis(2_000));
        assert!(outcome.fired.is_empty(), "B04: replay revives nothing");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        // Regression: beats at 1.0 s and 1.4 s, then silence and
        // an unseen local release. The 1.5 s tick must not
        // complete on the merely-recent 1.4 s beat; expiry then
        // cancels, and a late release/replayed beat sends zero.
        let rig = Rig::new();
        rig.appear("eject-key");
        rig.dispatcher.press_key_with_meta(
            &rig.deck, &rig.outbox, Some(dead_channel()),
            "v_eject", "eject-key", &json!({}), &meta);
        for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400] {
            assert!(beat(&rig, "g1", ms).fired.is_empty());
        }
        for ms in [1_500, 1_600, 2_000] {
            assert!(rig.tick(start + Duration::from_millis(ms)).fired.is_empty(),
                "B04: tick at {ms} ms completes nothing without a beat");
        }
        // Expiry (last beat 1.4 s + 650 ms) cancels.
        let outcome = rig.tick(start + Duration::from_millis(2_100));
        assert!(outcome.fired.is_empty());
        assert!(!rig.dispatcher.is_holding("eject-key"),
            "B04: expiry cancels after silence");
        rig.dispatcher.release(&rig.deck, &rig.outbox, "eject-key");
        assert!(beat(&rig, "g1", 2_200).fired.is_empty(),
            "B04: replayed beat after expiry revives nothing");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"),
            "B04: beats 1000/1400 + silence + release = 0 calls");

        // A beat arriving after an evidence gap past expiry
        // cancels instead of completing, even past threshold.
        let rig = Rig::new();
        rig.appear("eject-key");
        rig.dispatcher.press_key_with_meta(
            &rig.deck, &rig.outbox, Some(dead_channel()),
            "v_eject", "eject-key", &json!({}), &meta);
        assert!(beat(&rig, "g1", 400).fired.is_empty());
        let outcome = beat(&rig, "g1", 1_600);
        assert!(outcome.fired.is_empty(),
            "B04: late beat after expiry gap completes nothing");
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()],
            "B04: late beat cancels the hold");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        // Positive control: continuous evidence completes on
        // the first beat at/after the threshold, exactly once;
        // the tick alone at the threshold fires nothing.
        let rig = Rig::new();
        rig.appear("eject-key");
        rig.dispatcher.press_key_with_meta(
            &rig.deck, &rig.outbox, Some(dead_channel()),
            "v_eject", "eject-key", &json!({}), &meta);
        for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400] {
            assert!(beat(&rig, "g1", ms).fired.is_empty());
            assert!(rig.tick(start + Duration::from_millis(ms)).fired.is_empty());
        }
        assert!(rig.tick(start + HOLD_DURATION).fired.is_empty(),
            "B04: threshold tick alone does not complete a touchscreen hold");
        let outcome = beat(&rig, "g1", 1_600);
        assert_eq!(outcome.fired, vec!["v_eject".to_owned()],
            "B04: continuous contact fires exactly once on the beat");
        assert!(beat(&rig, "g1", 1_800).fired.is_empty(),
            "B04: no second fire");
        assert!(issued_a_call(&rig.dispatcher, "v_eject"));
    }

    #[tokio::test(start_paused = true)]
    async fn round2_context_loss_on_threshold_tick_wins() {
        // B03: eligibility loss applied before the hold tick on
        // the exact threshold frame sends zero calls; an
        // uninterrupted hold is the positive control.
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));
        rig.dispatcher.cancel_context(
            &rig.deck, &rig.outbox, "eject-key", "seat changed");
        let outcome = rig.tick(start + HOLD_DURATION);
        assert!(outcome.fired.is_empty(),
            "B03: same-tick context loss beats hold completion");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));
        let outcome = rig.tick(start + HOLD_DURATION);
        assert_eq!(outcome.fired, vec!["v_eject".to_owned()],
            "B03: uninterrupted hold fires once");
    }

    #[tokio::test(start_paused = true)]
    async fn death_event_only_cancels_destructive_hold_by_captured_count() {
        // H1 exact permutations. The death is event-only: no
        // health-zero, no context change, no tick transition —
        // only the death count the hold captured at arm moving.
        // (a) Died before the completing beat: beat cancels.
        // (b) Died+Revived coalesced before the beat: cancels.
        // (c) Revived alone: positive control, beat fires once.
        // (d) Armed after the death: positive control, fires.
        // (e) Died before the physical threshold tick: cancels.
        // (f) Died before an early beat: cancels at once, and a
        //     later beat past the threshold revives nothing.
        let arm_touch = |rig: &Rig, deaths: u64| {
            rig.appear("eject-key");
            rig.dispatcher.press_key_with_meta(
                &rig.deck, &rig.outbox, Some(dead_channel()),
                "v_eject", "eject-key", &json!({}),
                &PressMeta {
                    gesture: Some("g1".to_owned()),
                    require_still_down: true,
                    life_deaths: deaths,
                });
            assert!(rig.dispatcher.is_holding("eject-key"));
        };
        let beat = |rig: &Rig, start: Instant, ms: u64| {
            rig.dispatcher.still_down(
                &rig.deck, &rig.outbox, "eject-key", "g1",
                StillDown::generated(ms / 200, ms, ms >= 1_600),
                start + Duration::from_millis(ms))
        };
        // (a) + (b): deaths 0 -> 1 noted before the 1.6 s beat.
        // (b) is the same count move with a revival after it;
        // the count cannot tell them apart and must not try.
        for label in ["died", "died+revived"] {
            let rig = Rig::new();
            let start = Instant::now();
            arm_touch(&rig, 0);
            for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400] {
                assert!(beat(&rig, start, ms).fired.is_empty());
            }
            rig.dispatcher.note_life_deaths(1);
            let outcome = beat(&rig, start, 1_600);
            assert!(outcome.fired.is_empty(),
                "H1 {label}: completing beat after death fires nothing");
            assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()],
                "H1 {label}: beat cancels the hold");
            assert!(!rig.dispatcher.is_holding("eject-key"));
            assert!(beat(&rig, start, 1_800).fired.is_empty(),
                "H1 {label}: later beat revives nothing");
            assert!(!issued_a_call(&rig.dispatcher, "v_eject"),
                "H1 {label}: zero calls");
        }
        // (c) Revived alone: death count unchanged.
        let rig = Rig::new();
        let start = Instant::now();
        arm_touch(&rig, 1);
        rig.dispatcher.note_life_deaths(1);
        for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400] {
            assert!(beat(&rig, start, ms).fired.is_empty());
        }
        assert_eq!(beat(&rig, start, 1_600).fired,
            vec!["v_eject".to_owned()],
            "H1: revival alone does not cancel; beat fires once");
        // (d) Armed after the death, count already noted.
        let rig = Rig::new();
        let start = Instant::now();
        rig.dispatcher.note_life_deaths(1);
        arm_touch(&rig, 1);
        for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400] {
            assert!(beat(&rig, start, ms).fired.is_empty());
        }
        assert_eq!(beat(&rig, start, 1_600).fired,
            vec!["v_eject".to_owned()],
            "H1: hold armed after the death completes normally");
        // (e) Physical hold, death noted before threshold tick.
        let rig = Rig::new();
        let start = Instant::now();
        rig.appear("eject-key");
        rig.press("eject-key", "v_eject", &json!({}));
        rig.dispatcher.note_life_deaths(1);
        let outcome = rig.tick(start + HOLD_DURATION);
        assert!(outcome.fired.is_empty(),
            "H1: threshold tick after death fires nothing");
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()]);
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
        // (f) Early beat after death cancels immediately.
        let rig = Rig::new();
        let start = Instant::now();
        arm_touch(&rig, 0);
        rig.dispatcher.note_life_deaths(1);
        let outcome = beat(&rig, start, 200);
        assert!(outcome.fired.is_empty());
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()],
            "H1: early beat after death cancels, not refreshes");
        assert!(beat(&rig, start, 1_600).fired.is_empty(),
            "H1: no revival past the threshold");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_completed_hold_puts_the_artwork_back() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));

        for pass in 0..=u32::from(hold::STEPS) {
            rig.tick(start + TICK * pass);
        }
        let sent = rig.drain();
        let last = sent.last().expect("the hold painted something");
        assert_eq!(last.digest, hold::CLEARED);
        assert_eq!(
            last.commands,
            vec![Outbound::set_image("eject-key", ImageSource::Clear)],
            "`image: null` is what restores the manifest art"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn releasing_early_fires_nothing_and_restores_the_image() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));

        for pass in 0..10u32 {
            assert!(
                rig.tick(start + TICK * pass).fired.is_empty(),
                "pass {pass}"
            );
        }
        rig.dispatcher.release(&rig.deck, &rig.outbox, "eject-key");

        let sent = rig.drain();
        assert_eq!(
            sent.last().map(|update| update.digest.as_str()),
            Some(hold::CLEARED)
        );
        assert_eq!(
            sent.last().map(|update| update.commands.clone()),
            Some(vec![Outbound::set_image("eject-key", ImageSource::Clear)])
        );
        assert!(!rig.dispatcher.is_holding("eject-key"));
        assert!(
            !issued_a_call(&rig.dispatcher, "v_eject"),
            "a cancelled hold must not have reached the game"
        );

        for pass in 10..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            assert!(outcome.fired.is_empty(), "pass {pass}");
            assert_eq!(outcome.repainted, 0, "pass {pass}");
        }
        assert!(rig.drain().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn every_dangerous_action_holds_then_fires_once_and_cancels_on_release() {
        // Voidglass Touch regression matrix: self-destruct, eject,
        // emergency exit and jettison all share the hold gate. A tap /
        // early release fires zero; a full hold fires exactly once.
        for action in [
            "v_self_destruct",
            "v_eject",
            "v_emergency_exit",
            "v_jettison_volatile_cargo",
        ] {
            let rig = Rig::new();
            rig.appear("k");
            let start = Instant::now();
            rig.press("k", action, &json!({ "hold_to_confirm": true }));
            assert!(rig.dispatcher.is_holding("k"), "{action} arms");
            for pass in 0..10u32 {
                assert!(rig.tick(start + TICK * pass).fired.is_empty(), "{action}");
            }
            rig.dispatcher.release(&rig.deck, &rig.outbox, "k");
            assert!(!issued_a_call(&rig.dispatcher, action), "{action} early release");
            // Full hold: exactly one fire at the threshold.
            let rig = Rig::new();
            rig.appear("k");
            let start = Instant::now();
            rig.press("k", action, &json!({ "hold_to_confirm": true }));
            let mut fired = Vec::new();
            for pass in 0..60u32 {
                fired.extend(rig.tick(start + TICK * pass).fired);
            }
            assert_eq!(fired, vec![action.to_owned()], "{action} fires once");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_second_press_during_a_hold_neither_restarts_it_nor_doubles_it() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));

        for pass in 0..10u32 {
            rig.tick(start + TICK * pass);
        }
        rig.press("eject-key", "v_eject", &json!({}));
        assert!(rig.dispatcher.is_holding("eject-key"));
        assert_eq!(rig.dispatcher.holds.lock().len(), 1);

        let mut fired = Vec::new();
        let mut fired_on = None;
        for pass in 10..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            if !outcome.fired.is_empty() {
                fired_on.get_or_insert(pass);
            }
            fired.extend(outcome.fired);
        }
        assert_eq!(fired, vec!["v_eject".to_owned()]);
        assert_eq!(
            fired_on,
            Some(hold::STEPS.into()),
            "the second press restarted the clock"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn will_disappear_mid_hold_cancels_and_leaves_nothing_behind() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));
        for pass in 0..8u32 {
            rig.tick(start + TICK * pass);
        }
        assert!(rig.dispatcher.is_holding("eject-key"));

        assert!(rig.dispatcher.forget("eject-key"));
        rig.outbox.forget("eject-key");

        assert!(!rig.dispatcher.is_holding("eject-key"));
        assert!(rig.dispatcher.holds.lock().is_empty());
        assert_eq!(rig.outbox.depth(), 0);
        assert_eq!(rig.outbox.sent_digest("eject-key"), None);
        assert!(
            !rig.dispatcher.forget("eject-key"),
            "forgetting twice must not report a hold that is already gone"
        );

        for pass in 8..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            assert!(outcome.fired.is_empty(), "pass {pass}");
            assert_eq!(outcome.repainted, 0, "pass {pass}");
        }
        assert!(
            !issued_a_call(&rig.dispatcher, "v_eject"),
            "a key that went away must not eject the player"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_release_after_the_hold_completed_does_nothing() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));
        for pass in 0..=u32::from(hold::STEPS) {
            rig.tick(start + TICK * pass);
        }
        rig.drain();

        rig.dispatcher.release(&rig.deck, &rig.outbox, "eject-key");
        assert!(rig.drain().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn an_opted_out_dangerous_key_still_arms_and_a_tap_fires_nothing() {
        // L1: hold_to_confirm:false in stored settings cannot bypass.
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({ "hold_to_confirm": false }));

        assert!(rig.dispatcher.is_holding("eject-key"), "danger forces the gate");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
        rig.dispatcher.release(&rig.deck, &rig.outbox, "eject-key");
        for pass in 0..60u32 {
            assert!(rig.tick(start + TICK * pass).fired.is_empty());
        }
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"), "a tap must not eject");
    }

    #[tokio::test(start_paused = true)]
    async fn a_dangerous_action_on_a_direct_path_is_refused_not_fired() {
        // L1 at the boundary: mission/flight/gauge/charge paths that
        // call press/press_for/press_for_direct cannot bypass the gate.
        let rig = Rig::new();
        rig.appear("k");
        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_eject", "k");
        rig.dispatcher.press_for(
            &rig.deck,
            Some(dead_channel()),
            "v_self_destruct",
            "k",
            Some(2_000),
        );
        rig.dispatcher.press_for_direct(
            &rig.deck,
            Some(dead_channel()),
            "v_emergency_exit",
            "k",
            250,
        );
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
        assert!(!issued_a_call(&rig.dispatcher, "v_self_destruct"));
        assert!(!rig.dispatcher.is_holding("k"));
    }

    #[tokio::test(start_paused = true)]
    async fn demo_blocks_every_entry_point_and_cancels_armed_holds() {
        // B2/H1: press, charged, direct, benign and dangerous
        // press_key, and a hold armed before demo turned on.
        let rig = Rig::new();
        rig.appear("k");
        let start = Instant::now();
        rig.press("k", "v_eject", &json!({}));
        assert!(rig.dispatcher.is_holding("k"));
        assert!(rig.dispatcher.set_demo(&rig.deck, &rig.outbox, true));
        assert!(!rig.dispatcher.is_holding("k"), "demo cancels the armed hold");
        for pass in 0..60u32 {
            assert!(rig.tick(start + TICK * pass).fired.is_empty());
        }

        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_lights", "k");
        rig.dispatcher.press_for(
            &rig.deck,
            Some(dead_channel()),
            "v_invoke_ping",
            "k",
            Some(2_000),
        );
        rig.dispatcher.press_for_direct(
            &rig.deck,
            Some(dead_channel()),
            "v_ifcs_speed_limiter_up",
            "k",
            250,
        );
        rig.press("k", "v_lights", &json!({}));
        rig.press("k", "v_eject", &json!({}));
        assert!(!rig.dispatcher.is_holding("k"), "demo never arms");
        for action in ["v_lights", "v_invoke_ping", "v_eject"] {
            assert!(!issued_a_call(&rig.dispatcher, action), "{action} in demo");
        }
        // Turning demo off re-opens the gate.
        assert!(rig.dispatcher.set_demo(&rig.deck, &rig.outbox, false));
        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_lights", "k");
        assert!(issued_a_call(&rig.dispatcher, "v_lights"));
    }

    #[tokio::test(start_paused = true)]
    async fn cancel_all_mid_hold_fires_nothing_and_restores_the_face() {
        // H1/H2: cancellation is not a release and never completes.
        let rig = Rig::new();
        rig.appear("k");
        let start = Instant::now();
        rig.press("k", "v_eject", &json!({}));
        for pass in 0..10u32 {
            rig.tick(start + TICK * pass);
        }
        assert_eq!(
            rig.dispatcher
                .cancel_all(&rig.deck, &rig.outbox, "telemetry stale"),
            1
        );
        assert!(!rig.dispatcher.is_holding("k"));
        let sent = rig.drain();
        assert_eq!(
            sent.last().map(|update| update.digest.as_str()),
            Some(hold::CLEARED)
        );
        for pass in 10..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            assert!(outcome.fired.is_empty(), "pass {pass}");
        }
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
    }

    #[tokio::test(start_paused = true)]
    async fn round3_final_decision_is_generation_bound_sequenced_and_consumed_once() {
        // B3 permutations. Arrival time never completes a hold;
        // only a decision generated after the interval by the
        // continuously held gesture does, exactly once.
        let meta = PressMeta {
            gesture: Some("g1".to_owned()),
            require_still_down: true,
            life_deaths: 0,
        };
        let arm = |rig: &Rig| {
            rig.appear("eject-key");
            rig.dispatcher.press_key_with_meta(
                &rig.deck, &rig.outbox, Some(dead_channel()),
                "v_eject", "eject-key", &json!({}), &meta);
            assert!(rig.dispatcher.is_holding("eject-key"));
        };
        let beat = |rig: &Rig, start: Instant, seq: u64, held_ms: u64, arrive_ms: u64, fin: bool| {
            rig.dispatcher.still_down(
                &rig.deck, &rig.outbox, "eject-key", "g1",
                StillDown::generated(seq, held_ms, fin),
                start + Duration::from_millis(arrive_ms))
        };
        let continuous = |rig: &Rig, start: Instant| {
            for seq in 1..=7u64 {
                assert!(beat(rig, start, seq, seq * 200, seq * 200, false).fired.is_empty());
            }
        };

        // Early lift: beat generated 1,200 ms delayed to
        // 1,510 ms arrival, then release. Zero, and a replayed
        // final after the release revives nothing.
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        for seq in 1..=5u64 {
            assert!(beat(&rig, start, seq, seq * 200, seq * 200, false).fired.is_empty());
        }
        assert!(beat(&rig, start, 6, 1_200, 1_510, false).fired.is_empty(),
            "B3: delayed pre-threshold beat completes nothing");
        rig.dispatcher.release(&rig.deck, &rig.outbox, "eject-key");
        assert!(beat(&rig, start, 7, 1_600, 1_600, true).fired.is_empty(),
            "B3: final after release revives nothing");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        // Duplicate beat: same seq generated 1,400 ms arriving
        // at 1,501 ms is ignored; the real final then fires once
        // and its duplicate adds nothing.
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        continuous(&rig, start);
        assert!(beat(&rig, start, 7, 1_400, 1_501, false).fired.is_empty(),
            "B3: duplicate beat is not evidence");
        assert_eq!(beat(&rig, start, 8, 1_600, 1_600, true).fired,
            vec!["v_eject".to_owned()], "B3: continuous final fires once");
        assert!(beat(&rig, start, 8, 1_600, 1_700, true).fired.is_empty(),
            "B3: duplicate final consumed once");

        // Legacy beats refresh but never complete, however late
        // they arrive; a generation-bound final still can.
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        for ms in [200, 400, 600, 800, 1_000, 1_200, 1_400, 1_600] {
            let outcome = rig.dispatcher.still_down(
                &rig.deck, &rig.outbox, "eject-key", "g1",
                StillDown::legacy(), start + Duration::from_millis(ms));
            assert!(outcome.fired.is_empty(), "B3: legacy beat at {ms} completes nothing");
        }
        assert!(rig.dispatcher.is_holding("eject-key"));
        assert_eq!(beat(&rig, start, 8, 1_600, 1_650, true).fired,
            vec!["v_eject".to_owned()], "B3: final after legacy beats fires");

        // Generation gap past expiry cancels even when arrival
        // is compressed; a final arriving after an arrival gap
        // past expiry cancels too. Both zero.
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        assert!(beat(&rig, start, 1, 200, 200, false).fired.is_empty());
        let outcome = beat(&rig, start, 2, 1_000, 400, false);
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()],
            "B3: generation gap cancels");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        continuous(&rig, start);
        let outcome = beat(&rig, start, 8, 1_600, 2_200, true);
        assert!(outcome.fired.is_empty());
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()],
            "B3: final after expiry gap cancels");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        // The ring stays below complete until the decision.
        let rig = Rig::new();
        let start = Instant::now();
        arm(&rig);
        continuous(&rig, start);
        rig.tick(start + Duration::from_millis(1_600));
        let digests: Vec<String> = rig.drain().iter().map(|u| u.digest.clone()).collect();
        assert!(digests.iter().all(|d| !d.contains("hold 20")),
            "B3: ring below complete before final: {digests:?}");
    }

    #[tokio::test]
    async fn round3_dispatch_checks_live_stream_revision_at_last_point() {
        // H1: a relevant transition ingested after the decision
        // (status watch re-published by the stream), even with
        // recovery before any tick, cancels the spawned dispatch
        // before the RPC. A fresh decision afterwards proceeds.
        use sc_telemetry_client::ConnectionStatus;
        fn settled(rig: &Rig, action: &str) -> Option<TriggerOutcome> {
            rig.dispatcher.windows.lock().get(action).and_then(|window| {
                match &window.state {
                    WindowState::Settled(outcome) => Some(outcome.clone()),
                    WindowState::InFlight { .. } => None,
                }
            })
        }
        async fn wait_settled(rig: &Rig, action: &str, case: &str) -> TriggerOutcome {
            // Deadline, not a yield count: yields pass no time, so
            // a bounded yield loop exhausts before a dispatch that
            // settles via the dead channel's RPC failure/timeout
            // on a platform where connecting to a closed port is
            // not refused instantly (Windows CI, 0c39cf9: "dispatch
            // never settled"; Linux refuses at once, so local
            // passed). Settling is bounded by RPC_TIMEOUT once
            // the spawned task runs; allow well past it for a
            // loaded CI runner.
            let deadline = tokio::time::Instant::now() + RPC_TIMEOUT + Duration::from_secs(7);
            loop {
                if let Some(outcome) = settled(rig, action) {
                    return outcome;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "dispatch never settled ({case})"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        // Loss + recovery between decision and dispatch: zero.
        let rig = Rig::new();
        rig.appear("k");
        let (status_tx, status_rx) =
            tokio::sync::watch::channel(ConnectionStatus::Connected);
        rig.dispatcher.set_live_status(status_rx);
        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_lights", "k");
        // Ingestion of seat B, then back to A, before dispatch.
        status_tx.send_replace(ConnectionStatus::Connected);
        status_tx.send_replace(ConnectionStatus::Connected);
        assert_eq!(
            wait_settled(&rig, "v_lights", "coalesced loss+recovery").await,
            TriggerOutcome::Cancelled,
            "H1: coalesced loss+recovery cancels before dispatch"
        );

        // Link replacement: the old sender drops. Zero.
        let rig = Rig::new();
        rig.appear("k");
        let (status_tx, status_rx) =
            tokio::sync::watch::channel(ConnectionStatus::Connected);
        rig.dispatcher.set_live_status(status_rx);
        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_lights", "k");
        drop(status_tx);
        assert_eq!(
            wait_settled(&rig, "v_lights", "link replacement").await,
            TriggerOutcome::Cancelled,
            "H1: approved call does not ride the old link"
        );

        // Positive control: no transition, dispatch proceeds
        // (and fails only because the channel is dead).
        let rig = Rig::new();
        rig.appear("k");
        let (_status_tx, status_rx) =
            tokio::sync::watch::channel(ConnectionStatus::Connected);
        rig.dispatcher.set_live_status(status_rx);
        rig.dispatcher
            .press(&rig.deck, Some(dead_channel()), "v_lights", "k");
        assert_ne!(
            wait_settled(&rig, "v_lights", "positive control").await,
            TriggerOutcome::Cancelled,
            "H1: uninterrupted dispatch proceeds"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn round3_transition_during_hold_cancels_before_beat_or_tick() {
        // H1: seat A->B->A ingested during the hold, recovered
        // before any tick/beat observes it. The final decision
        // and the physical threshold tick both cancel; zero.
        use sc_telemetry_client::ConnectionStatus;
        let meta = PressMeta {
            gesture: Some("g1".to_owned()),
            require_still_down: true,
            life_deaths: 0,
        };
        // Touchscreen final after the coalesced transition.
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        let (status_tx, status_rx) =
            tokio::sync::watch::channel(ConnectionStatus::Connected);
        rig.dispatcher.set_live_status(status_rx);
        rig.dispatcher.press_key_with_meta(
            &rig.deck, &rig.outbox, Some(dead_channel()),
            "v_eject", "eject-key", &json!({}), &meta);
        for seq in 1..=7u64 {
            rig.dispatcher.still_down(
                &rig.deck, &rig.outbox, "eject-key", "g1",
                StillDown::generated(seq, seq * 200, false),
                start + Duration::from_millis(seq * 200));
        }
        status_tx.send_replace(ConnectionStatus::Connected);
        status_tx.send_replace(ConnectionStatus::Connected);
        let outcome = rig.dispatcher.still_down(
            &rig.deck, &rig.outbox, "eject-key", "g1",
            StillDown::generated(8, 1_600, true),
            start + Duration::from_millis(1_600));
        assert!(outcome.fired.is_empty(),
            "H1: final after coalesced transition fires nothing");
        assert_eq!(outcome.cancelled, vec!["v_eject".to_owned()]);
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));

        // Physical hold, threshold tick after the transition.
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        let (status_tx, status_rx) =
            tokio::sync::watch::channel(ConnectionStatus::Connected);
        rig.dispatcher.set_live_status(status_rx);
        rig.press("eject-key", "v_eject", &json!({}));
        status_tx.send_replace(ConnectionStatus::Connected);
        let outcome = rig.tick(start + HOLD_DURATION);
        assert!(outcome.fired.is_empty(),
            "H1: threshold tick after transition fires nothing");
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
    }

    #[tokio::test(start_paused = true)]
    async fn round3_cancelling_one_context_leaves_another_decks_hold() {
        // M8: context B's cancellation (page change, rebind,
        // removal) is scoped to B. A's still-valid hold completes
        // exactly once; a shared loss (cancel_all) still kills it.
        let rig = Rig::new();
        rig.appear("a-key");
        rig.appear("b-key");
        let start = Instant::now();
        rig.press("a-key", "v_eject", &json!({}));
        assert!(rig.dispatcher.is_holding("a-key"));
        // B has no hold; cancelling it must not touch A.
        rig.dispatcher
            .cancel_context(&rig.deck, &rig.outbox, "b-key", "key disappeared");
        let outcome = rig.tick(start + HOLD_DURATION);
        assert_eq!(
            outcome.fired,
            vec!["v_eject".to_owned()],
            "M8: A's hold completes after B is cancelled"
        );
        // Shared loss still wins over a fresh hold.
        let rig = Rig::new();
        rig.appear("a-key");
        let start = Instant::now();
        rig.press("a-key", "v_eject", &json!({}));
        rig.dispatcher
            .cancel_all(&rig.deck, &rig.outbox, "demo mode changed");
        assert!(rig.tick(start + HOLD_DURATION).fired.is_empty());
        assert!(!issued_a_call(&rig.dispatcher, "v_eject"));
    }

    #[tokio::test(start_paused = true)]
    async fn an_ordinary_trigger_key_fires_at_once_and_never_calls_set_image() {
        let mut rig = Rig::new();
        rig.appear("lights-key");
        let start = Instant::now();
        rig.press("lights-key", "v_lights", &json!({}));

        assert!(issued_a_call(&rig.dispatcher, "v_lights"));
        assert!(!rig.dispatcher.is_holding("lights-key"));

        for pass in 0..60u32 {
            let outcome = rig.tick(start + TICK * pass);
            assert_eq!(outcome, HoldOutcome::default(), "pass {pass}");
        }

        assert_eq!(rig.outbox.depth(), 0);
        assert_eq!(
            rig.outbox.sent_digest("lights-key"),
            None,
            "a plain trigger key must still be showing the art the manifest gave it"
        );
        let events = rig.events();
        assert!(
            set_images(&events).is_empty(),
            "a plain trigger key called setImage: {events:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn an_opted_in_benign_action_arms_like_a_destructive_one() {
        let rig = Rig::new();
        rig.appear("lights-key");
        let start = Instant::now();
        rig.press(
            "lights-key",
            "v_lights",
            &json!({ "hold_to_confirm": true }),
        );

        assert!(rig.dispatcher.is_holding("lights-key"));
        assert!(!issued_a_call(&rig.dispatcher, "v_lights"));

        let mut fired = Vec::new();
        for pass in 0..30u32 {
            fired.extend(rig.tick(start + TICK * pass).fired);
        }
        assert_eq!(fired, vec!["v_lights".to_owned()]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_overlay_advances_one_frame_per_tick_and_then_stops() {
        let rig = Rig::new();
        rig.appear("eject-key");
        let start = Instant::now();
        rig.press("eject-key", "v_eject", &json!({}));

        let armed = rig.drain();
        assert_eq!(
            armed.iter().map(|u| u.digest.as_str()).collect::<Vec<_>>(),
            vec![hold::Overlay::new(0).digest()]
        );

        let mut digests = Vec::new();
        for pass in 0..u32::from(hold::STEPS) {
            rig.tick(start + TICK * pass);
            digests.extend(rig.drain().into_iter().map(|update| update.digest));
        }
        let expected: Vec<String> = (1..hold::STEPS)
            .map(|step| hold::Overlay::new(step).digest())
            .collect();
        assert_eq!(digests, expected);

        rig.tick(start + TICK * u32::from(hold::STEPS));
        assert_eq!(
            rig.drain()
                .into_iter()
                .map(|update| update.digest)
                .collect::<Vec<_>>(),
            vec![hold::CLEARED.to_owned()]
        );
        for pass in u32::from(hold::STEPS) + 1..80 {
            assert_eq!(rig.tick(start + TICK * pass).repainted, 0, "pass {pass}");
        }
        assert!(rig.drain().is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_press_with_no_connection_reports_instead_of_arming() {
        let rig = Rig::new();
        rig.appear("eject-key");
        rig.dispatcher.press_key(
            &rig.deck,
            &rig.outbox,
            None,
            "v_eject",
            "eject-key",
            &json!({}),
        );
        assert!(!rig.dispatcher.is_holding("eject-key"));
        assert_eq!(rig.outbox.depth(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unconfigured_key_reports_instead_of_arming() {
        let rig = Rig::new();
        rig.appear("blank-key");
        rig.press("blank-key", "", &json!({ "hold_to_confirm": true }));
        assert!(!rig.dispatcher.is_holding("blank-key"));
        assert_eq!(rig.outbox.depth(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn two_keys_bound_to_one_destructive_action_hold_independently() {
        let rig = Rig::new();
        rig.appear("left");
        rig.appear("right");
        let start = Instant::now();
        rig.press("left", "v_eject", &json!({}));
        for pass in 0..5u32 {
            rig.tick(start + TICK * pass);
        }
        rig.press("right", "v_eject", &json!({}));
        assert_eq!(rig.dispatcher.holds.lock().len(), 2);

        let mut fired = Vec::new();
        for pass in 5..40u32 {
            fired.extend(rig.tick(start + TICK * pass).fired);
        }
        assert_eq!(fired, vec!["v_eject".to_owned(), "v_eject".to_owned()]);
        assert!(rig.dispatcher.holds.lock().is_empty());
    }

    #[test]
    fn the_status_table_matches_section_6_1() {
        use TriggerGameActionStatus as S;
        let expected = [
            (S::Ok, Feedback::ShowOk),
            (S::MapInactive, Feedback::ShowAlert),
            (S::RateLimited, Feedback::Silent),
            (S::UnknownAction, Feedback::ShowAlert),
            (S::Failed, Feedback::ShowAlert),
            (S::Unspecified, Feedback::ShowAlert),
            (S::Filtered, Feedback::ShowAlert),
            (S::HoldNotAllowed, Feedback::ShowAlert),
        ];
        for (status, want) in expected {
            assert_eq!(
                feedback(&TriggerOutcome::Status(status)),
                want,
                "{} is mapped wrong",
                status.as_str_name()
            );
        }
    }

    #[test]
    fn non_status_outcomes_alert_like_failed() {
        assert_eq!(
            feedback(&TriggerOutcome::CallFailed("gone".to_owned())),
            Feedback::ShowAlert
        );
        assert_eq!(feedback(&TriggerOutcome::NotConnected), Feedback::ShowAlert);
        assert_eq!(feedback(&TriggerOutcome::Unconfigured), Feedback::ShowAlert);
    }

    #[test]
    fn the_first_press_of_an_action_opens_a_default_window() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        match dispatcher.decide("v_lights", "key-1", now) {
            Decision::Call {
                window,
                since_previous,
            } => {
                assert_eq!(window, DEFAULT_WINDOW);
                assert_eq!(
                    since_previous, None,
                    "there is no earlier call to compare to"
                );
            }
            _ => panic!("the first press must issue a call"),
        }
    }

    #[test]
    fn a_second_key_inside_the_window_attaches_to_the_outstanding_call() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        assert!(matches!(
            dispatcher.decide("v_lights", "key-2", now + Duration::from_millis(20)),
            Decision::Attached
        ));

        let waiters = dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::Ok),
            DEFAULT_WINDOW,
            None,
        );
        assert_eq!(waiters, vec!["key-1".to_owned(), "key-2".to_owned()]);
    }

    #[test]
    fn a_press_inside_a_settled_window_reuses_the_result() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::MapInactive),
            DEFAULT_WINDOW,
            None,
        );

        match dispatcher.decide("v_lights", "key-2", now + Duration::from_millis(100)) {
            Decision::Reuse(outcome) => assert_eq!(
                outcome,
                TriggerOutcome::Status(TriggerGameActionStatus::MapInactive)
            ),
            _ => panic!("a press inside a settled window must not call again"),
        }
    }

    #[test]
    fn a_press_after_the_window_calls_again() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::Ok),
            DEFAULT_WINDOW,
            None,
        );

        let later = now + DEFAULT_WINDOW + Duration::from_millis(1);
        match dispatcher.decide("v_lights", "key-1", later) {
            Decision::Call { since_previous, .. } => assert_eq!(
                since_previous,
                Some(DEFAULT_WINDOW + Duration::from_millis(1))
            ),
            _ => panic!("a press past the window must issue a fresh call"),
        }
    }

    #[test]
    fn different_actions_do_not_coalesce_with_each_other() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        assert!(matches!(
            dispatcher.decide("v_eject", "key-2", now + Duration::from_millis(1)),
            Decision::Call { .. }
        ));
    }

    #[test]
    fn an_outstanding_call_coalesces_even_past_the_window() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        assert!(matches!(
            dispatcher.decide("v_lights", "key-2", now + Duration::from_secs(1)),
            Decision::Attached
        ));
    }

    #[test]
    fn a_rate_limited_call_widens_the_window() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::Ok),
            DEFAULT_WINDOW,
            None,
        );
        assert_eq!(dispatcher.window_for("v_lights"), DEFAULT_WINDOW);

        let gap = Duration::from_millis(300);
        let _ = dispatcher.decide("v_lights", "key-1", now + gap);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::RateLimited),
            DEFAULT_WINDOW,
            Some(gap),
        );

        assert_eq!(dispatcher.window_for("v_lights"), gap + WIDEN_MARGIN);
    }

    #[test]
    fn widening_is_capped() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::RateLimited),
            DEFAULT_WINDOW,
            Some(Duration::from_secs(60)),
        );
        assert_eq!(dispatcher.window_for("v_lights"), MAX_WINDOW);
    }

    #[test]
    fn a_successful_call_never_widens() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::Ok),
            DEFAULT_WINDOW,
            Some(Duration::from_secs(5)),
        );
        assert_eq!(dispatcher.window_for("v_lights"), DEFAULT_WINDOW);
    }

    #[test]
    fn the_window_decays_after_a_quiet_period() {
        let dispatcher = TriggerDispatcher::new();
        let now = Instant::now();
        let _ = dispatcher.decide("v_lights", "key-1", now);
        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::RateLimited),
            DEFAULT_WINDOW,
            Some(Duration::from_millis(700)),
        );
        assert_eq!(
            dispatcher.window_for("v_lights"),
            Duration::from_millis(800)
        );

        let quiet = now + QUIET_PERIOD + Duration::from_millis(1);
        let _ = dispatcher.decide("v_lights", "key-1", quiet);
        assert_eq!(
            dispatcher.window_for("v_lights"),
            Duration::from_millis(400)
        );

        dispatcher.settle(
            "v_lights",
            &TriggerOutcome::Status(TriggerGameActionStatus::Ok),
            Duration::from_millis(400),
            None,
        );
        let much_later = quiet + QUIET_PERIOD * 4;
        let _ = dispatcher.decide("v_lights", "key-1", much_later);
        assert_eq!(dispatcher.window_for("v_lights"), DEFAULT_WINDOW);
    }

    #[test]
    fn decay_arithmetic_stays_in_range() {
        assert_eq!(decayed(DEFAULT_WINDOW, Duration::ZERO), DEFAULT_WINDOW);
        assert_eq!(
            decayed(DEFAULT_WINDOW, QUIET_PERIOD * 1_000),
            DEFAULT_WINDOW
        );
        assert_eq!(decayed(MAX_WINDOW, Duration::ZERO), MAX_WINDOW);
        assert_eq!(decayed(MAX_WINDOW, QUIET_PERIOD), MAX_WINDOW / 2);
        assert_eq!(
            decayed(MAX_WINDOW, Duration::from_secs(60 * 60 * 24 * 7)),
            DEFAULT_WINDOW
        );
    }
}
