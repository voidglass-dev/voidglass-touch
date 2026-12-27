//! The deck task: the websocket to the Stream Deck app, the key registry, and event dispatch.

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use futures_util::{SinkExt, StreamExt};
use sc_telemetry_client::FrameReceiver;
use sc_telemetry_proto::v1::TriggerableAction;
use sd_protocol::outbound::SwitchToProfilePayload;
use sd_protocol::{
    event_name, AssistantReply, DeckSink, DeckStream, DeviceInfo, Inbound, Outbound, PluginArgs,
    Settings,
};
use serde_json::json;
use tokio::sync::mpsc::{unbounded_channel, Receiver, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::Message;

use crate::actions::Drift;
use crate::assistant::{self, AssistantError, Schemas};
use crate::context::{Change, ContextWatch, Flags, GameContext, Regime, Trackers};
use crate::demo::{Demo, DemoMode};
use crate::game::GameSupervisor;
use crate::game_install::{self, Found, Miss};
use crate::game_process::{Edge, GameProcess};
use crate::keys::encoder::{self, Effect, Gesture, Ignored};
use crate::keys::game::key::Press as GameKeyPress;
use crate::keys::{
    trigger,
    trigger::{PressMeta, TriggerDispatcher},
    ActionKind, KeyInstance,
};
use crate::log::Logger;
use crate::outbound::Outbox;
use crate::press::{PressAction, PressSettings};
use crate::profiles::{Decision, InstallQueue, PlacedPage, ProfileSupervisor};
use crate::render::trigger_face::PressEffect;
use crate::settings::{self, GlobalSettings};
use crate::tick::RenderTick;

#[derive(Clone)]
pub struct DeckHandle {
    out: UnboundedSender<Outbound>,
    logger: Arc<Logger>,
}

impl DeckHandle {
    pub fn new(out: UnboundedSender<Outbound>, logger: Arc<Logger>) -> Self {
        Self { out, logger }
    }

    pub fn logger(&self) -> &Arc<Logger> {
        &self.logger
    }

    pub fn send(&self, command: Outbound) {
        let _ = self.out.send(command);
    }

    pub fn show_ok(&self, context: &str) {
        self.send(Outbound::show_ok(context));
    }

    pub fn show_alert(&self, context: &str) {
        self.send(Outbound::show_alert(context));
    }

    pub fn set_state(&self, context: &str, state: u32) {
        self.send(Outbound::set_state(context, state));
    }

    pub fn set_title(&self, context: &str, title: impl Into<String>) {
        self.send(Outbound::set_title(context, title));
    }

    pub fn clear_title(&self, context: &str) {
        self.send(Outbound::clear_title(context));
    }
}

pub fn spawn_writer(
    mut sink: DeckSink,
    mut events: UnboundedReceiver<Outbound>,
    mut render: Receiver<Outbound>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let command = tokio::select! {
                biased;
                command = events.recv() => command,
                command = render.recv() => command,
            };
            let Some(command) = command else {
                break;
            };
            let Ok(json) = command.to_json() else {
                // Logging would recurse into this queue, so drop the one message.
                continue;
            };
            if sink.send(Message::text(json)).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    })
}

const LAUNCH_WINDOW: Duration = Duration::from_secs(180);
const PASSPHRASE_POLL: Duration = Duration::from_secs(2);
const BLIND_POLL_GAP: Duration = Duration::from_secs(10);

enum Lookup {
    Unchanged,
    Done {
        result: Result<Found, Miss>,
        watched: Option<(PathBuf, SystemTime)>,
    },
}

fn look_up(root: Option<PathBuf>, known: Option<(PathBuf, SystemTime)>) -> Lookup {
    if let Some((file, modified)) = known {
        if game_install::modified(&file) == Some(modified) {
            return Lookup::Unchanged;
        }
    }
    let roots = root.map_or_else(game_install::roots, |root| vec![root]);
    if roots.is_empty() {
        return Lookup::Done {
            result: Err(Miss::NoGame),
            watched: None,
        };
    }
    let result = game_install::lookup_in(&roots);
    let file = match &result {
        Ok(found) => Some(found.file.clone()),
        Err(_) => game_install::newest_profile(&roots),
    };
    let watched = file.and_then(|file| {
        let modified = game_install::modified(&file)?;
        Some((file, modified))
    });
    Lookup::Done { result, watched }
}

pub struct Plugin {
    args: PluginArgs,
    deck: DeckHandle,
    keys: HashMap<String, KeyInstance>,
    game: GameSupervisor,
    triggers: Arc<TriggerDispatcher>,
    tick: RenderTick,
    outbox: Arc<Outbox>,
    profiles: ProfileSupervisor,
    watch: ContextWatch,
    install: InstallQueue,
    frames: FrameReceiver,
    /// Last raw connection status seen, to tell a fresh
    /// connection from the stream re-publishing `Connected`
    /// at ingestion of a relevant transition (H1).
    last_raw_status: sc_telemetry_client::ConnectionStatus,
    stale: bool,
    // The game refused the passphrase; game keys show the PASSPHRASE face.
    locked: bool,
    inspectors: HashMap<String, String>,
    drift: Option<Drift>,
    settings: GlobalSettings,
    settings_received: bool,
    // Appearance: the current ship's maker as telemetry/demo last reported
    // it, and the theme that resolved to (for the inspector's truthful label).
    theme_manufacturer: Option<String>,
    theme_current: crate::style::ResolvedTheme,
    // What inspectors were last told about the theme: (source, resolved
    // id, resolved name, reported manufacturer). The label is stale the
    // moment any of these moves, even when the resolved id does not
    // (pinned Drake -> Auto in a Drake, one unknown maker -> another).
    theme_reported: Option<ThemeReport>,
    setup_hint_logged: bool,
    last_disconnect: Option<String>,
    demo: Option<Demo>,
    demo_contract: sc_telemetry_client::ContractLatch,
    charging: HashMap<String, Charging>,
    // Page keys that act on release, by when they went down.
    paging: HashMap<String, tokio::time::Instant>,
    // Dials that went down, by when, to tell a push from a hold.
    dial_downs: HashMap<String, DialDown>,
    process: GameProcess,
    launching_until: Option<tokio::time::Instant>,
    launch_unknown_logged: BTreeSet<String>,
    // The app replaces the whole object on a write, so writes start from what it sent.
    raw_globals: serde_json::Map<String, serde_json::Value>,
    placements: HashMap<String, (String, PlacedPage)>,
    game_passphrase: Option<Found>,
    last_miss: Option<Miss>,
    passphrase_poll: Option<tokio::time::Instant>,
    lookup_tx: UnboundedSender<Lookup>,
    lookup_rx: UnboundedReceiver<Lookup>,
    lookup_running: bool,
    lookup_queued: bool,
    watched: Option<(PathBuf, SystemTime)>,
    last_blind_lookup: Option<tokio::time::Instant>,
    pending_launch: bool,
    launch_window: Duration,
    game_root: Option<PathBuf>,
    schemas: Schemas,
}

/// A press-and-hold (WhileHeld) key currently down. Speed-limiter
/// up/down are `live`: they send bounded 250 ms increments while held
/// so the limit moves on the gauge as you hold and you release at the
/// value you want, instead of one apply-on-release jump. Every other
/// WhileHeld action (FOIP push-to-talk, scanning, ...) keeps the
/// upstream apply-on-release behaviour exactly.
/// Eligibility captured when a charged/dial press went down
/// (B03): the dispatcher's epoch, the raw game context the
/// latest frame showed then, and the life-event sequence. A
/// release must still match all three — a seat/regime/pause/
/// death that arrived in a frame but has not ticked
/// through publish/cancellation yet still stops the release.
#[derive(Clone, Default)]
struct Eligibility {
    /// (shared epoch, this context's epoch) — M8 scoping.
    epoch: (u64, u64),
    context: GameContext,
    life_deaths: u64,
    /// Live status watch marked seen at down (H1): a relevant
    /// transition ingested during the press, even one that
    /// already recovered before any tick observed it, binds
    /// the release/increment to cancellation.
    live: Option<sc_telemetry_client::StatusReceiver>,
}

/// Pure B03 release check: epoch still current, no death
/// event since the down, raw regime/seat unchanged (when the
/// down knew them), and no newly frozen/paused/stale flag. A
/// flag already set at down is not a transition and keeps
/// prior behaviour.
fn eligibility_valid(
    was: GameContext,
    now: GameContext,
    epoch_current: bool,
    died_since_down: bool,
) -> bool {
    if !epoch_current || died_since_down {
        return false;
    }
    if was.regime != Regime::Unknown
        && (now.regime != was.regime || now.seat != was.seat)
    {
        return false;
    }
    let froze = (now.flags.dead && !was.flags.dead)
        || (now.flags.paused && !was.flags.paused)
        || (now.flags.loading && !was.flags.loading)
        || (now.flags.menu && !was.flags.menu)
        || (now.flags.stale && !was.flags.stale)
        || (now.flags.offline && !was.flags.offline);
    !froze
}

struct Charging {
    since: tokio::time::Instant,
    action: String,
    live: bool,
    sent_ms: u32,
    last_sent: tokio::time::Instant,
    meta: PressMeta,
    last_evidence: tokio::time::Instant,
    /// Last accepted beat sequence / generation held time
    /// (B3): a duplicate beat sends no second increment.
    last_seq: u64,
    last_held_ms: u64,
    eligibility: Eligibility,
}

/// A dial/push (or navigation key) currently down, with the
/// touchscreen gesture that put it there when it came from
/// Voidglass Touch.
struct DialDown {
    since: tokio::time::Instant,
    meta: PressMeta,
    last_evidence: tokio::time::Instant,
    last_seq: u64,
    last_held_ms: u64,
    eligibility: Eligibility,
}

impl DialDown {
    fn new(meta: PressMeta, eligibility: Eligibility) -> Self {
        let now = tokio::time::Instant::now();
        Self {
            since: now,
            meta,
            last_evidence: now,
            last_seq: 0,
            last_held_ms: 0,
            eligibility,
        }
    }
}

impl Charging {
    #[cfg(test)]
    fn new(action: String) -> Self {
        Self::with_meta(action, PressMeta::default(), Eligibility::default())
    }

    fn with_meta(action: String, meta: PressMeta, eligibility: Eligibility) -> Self {
        let now = tokio::time::Instant::now();
        let live = matches!(
            action.as_str(),
            "v_ifcs_speed_limiter_up" | "v_ifcs_speed_limiter_down"
        );
        Self {
            since: now,
            action,
            live,
            sent_ms: 0,
            last_sent: now,
            meta,
            last_evidence: now,
            last_seq: 0,
            last_held_ms: 0,
            eligibility,
        }
    }
}

/// Live speed-limiter increment cadence/size. 250 ms is above the
/// trigger coalescing window (200 ms default), so increments are not
/// swallowed as duplicates, and small enough to stop near a value.
const LIVE_HOLD_STEP_MS: u32 = 250;

/// What an inspector's truthful theme label is built from: the source,
/// the resolved theme's id and name, and the ship manufacturer as
/// reported. Any change to the tuple makes the last label stale, even
/// when the resolved theme itself is the same (pinned Drake -> Auto in
/// a Drake ship, or one unknown maker -> another under Auto/Default).
type ThemeReport = (
    crate::style::ThemeSource,
    &'static str,
    &'static str,
    Option<String>,
);

fn theme_report(
    config: &crate::style::ThemeConfig,
    manufacturer: Option<&str>,
    resolved: &crate::style::ResolvedTheme,
) -> ThemeReport {
    (
        config.source,
        resolved.id,
        resolved.name,
        manufacturer.map(str::to_owned),
    )
}

/// Resolves and installs the Appearance theme; true when anything the
/// inspector label says changed, so open inspectors need the new
/// truthful label. A free function over disjoint fields: the render
/// tick holds a frame borrow.
fn install_theme(
    config: &crate::style::ThemeConfig,
    manufacturer: Option<&str>,
    current: &mut crate::style::ResolvedTheme,
    reported: &mut Option<ThemeReport>,
    outbox: &Outbox,
    logger: &Logger,
) -> bool {
    let resolved = config.resolve(manufacturer);
    let report = theme_report(config, manufacturer, &resolved);
    let relabel = reported.as_ref() != Some(&report);
    *reported = Some(report);
    *current = resolved;
    if crate::style::Theme::install(current.theme) {
        outbox.invalidate_all();
        logger.info(format!(
            "theme is now {} ({})",
            current.name,
            config.source.as_str()
        ));
    }
    relabel
}

impl Plugin {
    pub fn new(args: PluginArgs, deck: DeckHandle) -> Self {
        let settings = GlobalSettings::default();
        let game = GameSupervisor::new(settings.addr());

        let mut profiles = ProfileSupervisor::new();
        if let Ok(info) = args.parse_info() {
            for device in &info.devices {
                if let Some(id) = device.id.as_deref() {
                    let _ = profiles.attach(id, device.device_type);
                }
            }
        }

        let (lookup_tx, lookup_rx) = unbounded_channel();

        let plugin = Self {
            frames: game.frame_receiver(),
            game,
            args,
            deck,
            keys: HashMap::new(),
            triggers: Arc::new(TriggerDispatcher::new()),
            tick: RenderTick::new(),
            outbox: Arc::new(Outbox::new(settings.max_emit_rate)),
            profiles,
            watch: ContextWatch::default(),
            install: InstallQueue::default(),
            last_raw_status: sc_telemetry_client::ConnectionStatus::disconnected(),
            stale: false,
            locked: false,
            inspectors: HashMap::new(),
            drift: None,
            settings,
            settings_received: false,
            theme_manufacturer: None,
            theme_current: crate::style::ThemeConfig::default().resolve(None),
            theme_reported: None,
            setup_hint_logged: false,
            last_disconnect: None,
            demo: None,
            demo_contract: sc_telemetry_client::ContractLatch::default(),
            charging: HashMap::new(),
            paging: HashMap::new(),
            dial_downs: HashMap::new(),
            process: GameProcess::default(),
            launching_until: None,
            launch_unknown_logged: BTreeSet::new(),
            raw_globals: serde_json::Map::new(),
            placements: HashMap::new(),
            game_passphrase: None,
            last_miss: None,
            passphrase_poll: None,
            lookup_tx,
            lookup_rx,
            lookup_running: false,
            lookup_queued: false,
            watched: None,
            last_blind_lookup: None,
            pending_launch: false,
            launch_window: LAUNCH_WINDOW,
            game_root: None,
            schemas: Schemas::load_all(&crate::render::art::plugin_dir().unwrap_or_default()),
        };
        // H1: dispatch decisions capture this live watch and
        // re-check its version at the last cancellable point.
        plugin
            .triggers
            .set_live_status(plugin.game.status_receiver());
        plugin
    }

    /// Reads the Assistant's settings schemas from `dir` instead of the plugin's folder.
    #[must_use]
    pub fn with_plugin_dir(mut self, dir: PathBuf) -> Self {
        self.schemas = Schemas::load_all(&dir);
        self
    }

    /// Searches only `root` for the game profile, never the running processes or default installs.
    #[must_use]
    pub fn with_game_root(mut self, root: PathBuf) -> Self {
        self.game_root = Some(root);
        self
    }

    /// How long a game launch shows STARTING and retries fast.
    #[must_use]
    pub fn with_launch_window(mut self, window: Duration) -> Self {
        self.launch_window = window;
        self
    }

    pub fn outbox(&self) -> Arc<Outbox> {
        Arc::clone(&self.outbox)
    }

    pub fn request_global_settings(&self) {
        self.deck.send(Outbound::GetGlobalSettings {
            context: self.args.plugin_uuid.clone(),
            id: "startup".to_owned(),
        });
    }

    pub async fn run(mut self, mut events: DeckStream) -> anyhow::Result<()> {
        let mut status_rx = self.game.status_receiver();
        let mut actions_rx = self.game.actions_receiver();

        let mut interval = RenderTick::interval();
        let mut lookups = std::mem::replace(&mut self.lookup_rx, unbounded_channel().1);
        for (id, problem) in self.schemas.failures() {
            self.deck
                .logger()
                .warn(format!("no Assistant schema for {id}: {problem}"));
        }

        loop {
            tokio::select! {
                event = events.next() => {
                    match event {
                        None => {
                            self.deck.logger().info("the Stream Deck app closed the connection");
                            break;
                        }
                        Some(Err(error)) => {
                            self.deck.logger().warn(format!("deck socket error: {error}"));
                            break;
                        }
                        Some(Ok(message)) => {
                            if self.on_message(&message).is_break() {
                                break;
                            }
                        }
                    }
                }
                changed = status_rx.changed() => {
                    if changed.is_err() {
                        status_rx = self.game.status_receiver();
                    }
                    let status = status_rx.borrow_and_update().clone();
                    self.on_raw_status_change(&status);
                }
                changed = actions_rx.changed() => {
                    if changed.is_err() {
                        actions_rx = self.game.actions_receiver();
                    }
                    let live = actions_rx.borrow_and_update().clone();
                    self.on_actions_change(live.as_deref());
                }
                _ = interval.tick() => {
                    self.on_render_tick();
                }
                // cancel-safe: `recv` loses no message when another branch wins.
                Some(outcome) = lookups.recv() => {
                    self.on_lookup(outcome);
                }
            }

            if self.game.take_restarted() {
                // Verified stream change (H1/M7): fresh channels
                // mean a new link. Holds approved against the old
                // one cancel, stale progression resets, and the
                // dispatch gate re-wires to the new live watch.
                // Captured clones of the old watch see their
                // sender drop and cancel at dispatch.
                self.cancel_holds_if_any("telemetry link replaced");
                self.tick.reset_staleness();
                self.stale = false;
                status_rx = self.game.status_receiver();
                actions_rx = self.game.actions_receiver();
                self.frames = self.game.frame_receiver();
                self.triggers
                    .set_live_status(self.game.status_receiver());
                let status = status_rx.borrow_and_update().clone();
                self.on_raw_status_change(&status);
                let live = actions_rx.borrow_and_update().clone();
                self.on_actions_change(live.as_deref());
            }
        }

        self.game.abort();
        Ok(())
    }

    fn on_render_tick(&mut self) {
        let live = self.game.is_connected();
        self.tick.set_starting(self.launching());
        self.tick.set_demo(self.demo.is_some());
        self.tick.set_holding(self.triggers.holding());

        let now = tokio::time::Instant::now();
        let frame = self.frames.borrow_and_update();

        let demo_frame = self.demo.as_ref().map(|demo| demo.frame(now));
        // Appearance Auto follows the ship actually shown: the demo's
        // synthetic ship in demo mode, the game's otherwise. Resolved
        // before the pass so a maker change recolours this very frame.
        let shown = if self.demo.is_some() {
            demo_frame.as_ref()
        } else {
            frame.as_ref()
        };
        let manufacturer = shown
            .and_then(|frame| frame.vehicle.as_ref())
            .and_then(|vehicle| vehicle.state.as_ref())
            .map(|state| state.manufacturer.trim().to_owned())
            .filter(|maker| !maker.is_empty());
        if manufacturer != self.theme_manufacturer {
            self.theme_manufacturer = manufacturer;
        }
        // Disjoint fields, not apply_theme(): `frame` borrows self.frames.
        let theme_relabel = install_theme(
            &self.settings.theme,
            self.theme_manufacturer.as_deref(),
            &mut self.theme_current,
            &mut self.theme_reported,
            &self.outbox,
            self.deck.logger(),
        );
        let outcome = match (&self.demo, &demo_frame) {
            (Some(demo), Some(synthetic)) => {
                let deaths = self.settings.demo_mode == DemoMode::DataAndDeaths;
                self.tick.set_life_events(demo.life(now, deaths));
                self.demo_contract.absorb(synthetic);
                self.tick
                    .set_contract(self.demo_contract.current().cloned(), unix_ms());
                self.tick
                    .pass(Some(synthetic), true, &self.keys, &self.outbox, now)
            }
            _ => {
                self.tick.set_life_events(self.game.life());
                self.tick.set_contract(self.game.contract(), unix_ms());
                self.tick
                    .pass(frame.as_ref(), live, &self.keys, &self.outbox, now)
            }
        };
        for problem in crate::render::meter::take_problems() {
            // clone: one copy for the log, one for the status key
            self.deck.logger().warn(problem.clone());
            self.deck.logger().set_last_error(Some(problem));
        }
        // The render tick reads demo frames in demo mode; the context reads only the game.
        let real = self.demo.is_none();
        let flags = Flags::of(
            frame.as_ref(),
            Trackers {
                live,
                dead: real && self.tick.is_dead(),
                stale: real && self.tick.is_stale(),
            },
        );
        let change = self.watch.observe(frame.as_ref(), flags, now);
        drop(frame);
        // Gate sync + H1: demo, telemetry loss, or staleness cancels
        // armed/charged holds before any of them can complete. After
        // the frame borrow ends: cancelling borrows self mutably.
        self.triggers
            .set_demo(&self.deck, &self.outbox, self.demo.is_some());
        if self.demo.is_some() {
            self.cancel_holds_if_any("demo mode");
        } else if !live {
            self.cancel_holds_if_any("telemetry disconnected");
        } else if self.tick.is_stale() {
            self.cancel_holds_if_any("telemetry stale");
        }
        // B03: seat/regime/flags loss observed this tick applies
        // BEFORE any hold completes or live increment sends this
        // tick. Applying it after (the old order) let a hold
        // expiring in the same frame as a seat change fire into
        // the new seat, and the completed call had already left
        // the hold map so cancellation could not reach it.
        self.on_context_change(change);
        // B03, release-before-tick: the latest frame may already
        // show a seat/regime/pause/death the publish delay has
        // not applied yet (change == None above). No hold
        // completes and no increment sends into that context:
        // cancel first, exactly as the applied change would.
        if self.demo.is_none()
            && live
            && !eligibility_valid(
                self.watch.context(),
                self.raw_context_now(),
                true,
                false,
            )
        {
            self.cancel_holds_if_any("context changed in latest frame");
        }
        if outcome.dead_changed == Some(true) {
            self.cancel_holds_if_any("the player died");
        }
        if outcome.stale_changed == Some(true) && self.demo.is_none() {
            self.cancel_holds_if_any("telemetry stale");
        }
        self.expire_touch_holds(now);
        // H1: note deaths before any hold completes this tick, so
        // a death-event-only change (or Died+Revived coalesced,
        // which reported no dead_changed) cancels armed holds in
        // tick_holds by their captured count.
        self.triggers.note_life_deaths(self.game.life().deaths);
        let _ = self.triggers.tick_holds(&self.deck, &self.outbox, now);
        if theme_relabel {
            self.push_to_inspectors();
        }
        self.tick_live_holds(now);
        self.on_launch_tick(now);
        let decision = self.profiles.observe(&self.watch.context(), now);
        self.tick.set_pages(self.profiles.page_views());

        if let Some(switch) = self.install.tick(now) {
            self.send_switch(&switch);
        }

        if let Some(decision) = decision {
            self.on_decision(decision);
        }

        if let Some(stale) = outcome.stale_changed {
            self.on_stale_change(stale);
        }

        if let Some(dead) = outcome.dead_changed {
            self.deck.logger().info(if dead {
                "the player is dead; tinting keys"
            } else {
                "the player is alive again; clearing the death tint"
            });
        }
    }

    /// Cancels every in-flight game hold without firing it (H1/H2):
    /// armed hold-to-confirm keys and charged WhileHeld keys.
    /// Local page/dial gestures are not game holds and survive
    /// (page-nav must keep working in demo/stale/disconnected).
    /// Cancellation is distinct from a genuine `keyUp` release,
    /// which is the only path that may fire a charged action.
    fn cancel_holds(&mut self, reason: &str) {
        let armed = self.triggers.cancel_all(&self.deck, &self.outbox, reason);
        let charged = self.charging.len();
        if charged > 0 {
            self.deck.logger().info(format!(
                "{charged} charged hold(s) cancelled ({reason}); not fired"
            ));
        }
        self.charging.clear();
        let _ = armed;
    }

    fn cancel_holds_if_any(&mut self, reason: &str) {
        // Always, even with nothing armed or charged: eligibility
        // must advance so a call already decided/spawned (a hold
        // that completed and left the map, a live increment) is
        // stopped at dispatch (B03). cancel_all only logs for
        // holds it actually drains.
        self.cancel_holds(reason);
    }

    /// B04: touchscreen charged/dial holds whose still-down
    /// evidence has gone stale are cancelled (never fired, never
    /// revived by later traffic). Armed hold-to-confirm keys
    /// expire inside the dispatcher's tick.
    fn expire_touch_holds(&mut self, now: tokio::time::Instant) {
        let expired: Vec<String> = self
            .charging
            .iter()
            .filter(|(_, c)| {
                c.meta.require_still_down
                    && now.saturating_duration_since(c.last_evidence)
                        > trigger::STILL_DOWN_MAX_AGE
            })
            .map(|(context, _)| context.clone())
            .collect();
        for context in expired {
            self.cancel_context(&context, "still-down evidence stopped");
        }
        let expired_dials: Vec<String> = self
            .dial_downs
            .iter()
            .filter(|(_, d)| {
                d.meta.require_still_down
                    && now.saturating_duration_since(d.last_evidence)
                        > trigger::STILL_DOWN_MAX_AGE
            })
            .map(|(context, _)| context.clone())
            .collect();
        for context in expired_dials {
            self.cancel_context(&context, "still-down evidence stopped");
        }
    }

    /// One context's cancellation (willDisappear, device gone,
    /// rebind, shell cancellation): never a synthesised release.
    fn cancel_context(&mut self, context: &str, reason: &str) {
        self.triggers
            .cancel_context(&self.deck, &self.outbox, context, reason);
        if self.charging.remove(context).is_some() {
            self.deck.logger().info(format!(
                "charged hold on {context} cancelled ({reason}); not fired"
            ));
        }
        self.paging.remove(context);
        self.dial_downs.remove(context);
    }

    /// Gesture-scoped shell cancellation (M8): a delayed
    /// cancel naming an old gesture must not kill a new press
    /// the same context has since started. Scoped to this
    /// context and gesture; other decks are untouched either
    /// way.
    fn cancel_context_gesture(&mut self, context: &str, gesture: &str, reason: &str) {
        if gesture.is_empty() {
            self.cancel_context(context, reason);
            return;
        }
        let charging = self
            .charging
            .get(context)
            .map(|c| c.meta.gesture.clone());
        let dial = self
            .dial_downs
            .get(context)
            .map(|d| d.meta.gesture.clone());
        let hold = self.triggers.hold_gesture(context);
        let any_held = charging.is_some() || dial.is_some() || self.triggers.is_holding(context);
        let matches = charging.as_ref().is_some_and(|g| g.as_deref() == Some(gesture))
            || dial.as_ref().is_some_and(|g| g.as_deref() == Some(gesture))
            || hold.as_deref() == Some(gesture);
        if any_held && !matches {
            return;
        }
        self.cancel_context(context, reason);
    }

    /// The raw context the latest frame shows, computed the
    /// same way the render tick computes it but without waiting
    /// for that tick (B03 release-before-tick).
    fn raw_context_now(&self) -> GameContext {
        let live = self.game.is_connected();
        let frame = self.frames.borrow();
        let health_zero = frame.as_ref().is_some_and(|frame| {
            frame
                .actor
                .as_ref()
                .and_then(|actor| actor.vitals.as_ref())
                .and_then(|vitals| vitals.health.as_ref())
                .is_some_and(|health| health.max > 0.0 && health.current <= 0.0)
        });
        let flags = Flags::of(
            frame.as_ref(),
            Trackers {
                live,
                dead: self.demo.is_none() && (self.tick.is_dead() || health_zero),
                stale: self.demo.is_none() && self.tick.is_stale(),
            },
        );
        self.watch.raw_context(frame.as_ref(), flags)
    }

    fn capture_eligibility(&self, context: &str) -> Eligibility {
        Eligibility {
            epoch: self.triggers.eligibility_epoch(context),
            context: self.raw_context_now(),
            life_deaths: self.game.life().deaths,
            live: self.triggers.live_status_snapshot(),
        }
    }

    /// B03: a charged/dial release fires only while the
    /// eligibility it went down under still stands. The epoch
    /// catches every loss already applied (seat/regime/pause/
    /// death/stale/demo/cancel, including a completed hold's
    /// spawned call); the raw-context comparison catches a
    /// seat/regime/pause/death change sitting in the latest
    /// frame that the publish-delayed tick has not applied yet,
    /// so release-before-tick cannot fire into the new context.
    fn eligibility_still_valid(&self, context: &str, captured: &Eligibility) -> bool {
        if captured
            .live
            .as_ref()
            .is_some_and(|rx| !matches!(rx.has_changed(), Ok(false)))
        {
            return false;
        }
        // Death count, not seq/last (H1): Died coalesced with
        // Revived since the down still counts as died.
        let died = self.game.life().deaths != captured.life_deaths;
        eligibility_valid(
            captured.context,
            self.raw_context_now(),
            self.triggers.epoch_current(context, captured.epoch),
            died,
        )
    }

    fn on_context_change(&mut self, change: Change) {
        match change {
            Change::None => {}
            Change::Flags => {
                let flags = self.watch.context().flags;
                if flags.freezes() || flags.paused || flags.stale {
                    // Death/loading/menu/pause/stale/offline: a hold
                    // begun before must not complete after (H1).
                    self.cancel_holds_if_any("game context changed");
                }
                self.deck
                    .logger()
                    .debug(|| format!("game flags are now {flags:?}"));
            }
            Change::Regime | Change::Seat => {
                // A hold begun in the old regime/seat must never
                // complete in the new one (H1).
                self.cancel_holds_if_any("game context changed");
                self.deck.logger().info(format!(
                    "game context is now {}",
                    self.watch.context().describe()
                ));
            }
        }
    }

    fn on_decision(&self, decision: Decision) {
        for warning in decision.warnings {
            self.deck.logger().warn(warning);
        }
        for missing in decision.missing_pages {
            // clone: one copy for the log, one for the status key
            self.deck.logger().warn(missing.clone());
            self.deck.logger().set_last_error(Some(missing));
        }
        if !decision.switches.is_empty() {
            self.deck.logger().info(format!(
                "auto-switching {} deck(s): {}",
                decision.switches.len(),
                self.watch.context().describe()
            ));
        }
        for switch in &decision.switches {
            self.send_switch(switch);
        }
    }

    fn send_switch(&self, switch: &crate::profiles::Switch) {
        self.deck.logger().debug(|| {
            format!(
                "switching deck {} to profile `{}`, page {}",
                switch.device, switch.profile, switch.page
            )
        });
        self.deck.send(Outbound::SwitchToProfile {
            context: self.args.plugin_uuid.clone(),
            device: switch.device.clone(),
            payload: SwitchToProfilePayload {
                profile: crate::profiles::manifest_name(switch.profile),
                page: Some(u32::from(switch.page)),
            },
        });
    }

    fn on_inspector_message(&mut self, payload: &serde_json::Value) {
        // Distinct cancellation (H2): the shell must send this, not a
        // synthesised keyUp, when it cancels a press (page change,
        // disconnect, revoke, globals change). A keyUp is a genuine
        // release and fires charged WhileHeld actions; this never does.
        if let Some(context) = payload
            .get("cancel_press")
            .and_then(serde_json::Value::as_str)
        {
            let context = context.to_owned();
            let gesture = payload
                .get("gesture")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            self.cancel_context_gesture(&context, &gesture, "cancelled by the shell");
            return;
        }
        // Positive still-down evidence from the shell for one
        // touchscreen gesture (B3/B04): only the exact gesture
        // that went down counts, and a destructive hold
        // completes only on a decision generated after the
        // threshold (`seq` + `held_ms` generation evidence,
        // `final: true` for the distinct still-final message),
        // never on arrival time. Live increments likewise send
        // only on a fresh sequenced beat, never on the render
        // tick with merely-recent evidence and never twice for
        // a duplicate. A beat after an evidence gap past
        // expiry cancels instead of refreshing — delayed or
        // replayed traffic revives nothing.
        if let Some(context) = payload
            .get("still_down")
            .and_then(serde_json::Value::as_str)
        {
            let context = context.to_owned();
            let gesture = payload
                .get("gesture")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let now = tokio::time::Instant::now();
            // H1: a death event that arrived since the arm (health
            // still positive, or already revived) cancels on this
            // beat by captured count; it never completes.
            self.triggers.note_life_deaths(self.game.life().deaths);
            // B03/B04: a beat must not complete a hold into a
            // seat/pause/death already in the latest frame but
            // not yet published. Cancel, never complete.
            if self.demo.is_none()
                && self.game.is_connected()
                && !eligibility_valid(
                    self.watch.context(),
                    self.raw_context_now(),
                    true,
                    false,
                )
            {
                self.cancel_context(&context, "context changed in latest frame");
                return;
            }
            let evidence = trigger::StillDown {
                seq: payload.get("seq").and_then(serde_json::Value::as_u64),
                held_ms: payload
                    .get("held_ms")
                    .and_then(serde_json::Value::as_u64),
                final_decision: payload
                    .get("final")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true),
            };
            self.triggers.still_down(
                &self.deck,
                &self.outbox,
                &context,
                &gesture,
                evidence,
                now,
            );
            // Duplicate/replayed generation evidence is not
            // contact proof for charged/dial holds either: no
            // refresh, no second live increment (B3). A
            // generation gap past expiry cancels them.
            if evidence.is_generation_bound() {
                let seq = evidence.seq.expect("bound");
                let held_ms = evidence.held_ms.expect("bound");
                let duplicate = self.charging.get(&context).is_some_and(|c| {
                    c.meta.gesture.as_deref() == Some(gesture.as_str())
                        && (seq <= c.last_seq || held_ms < c.last_held_ms)
                }) || self.dial_downs.get(&context).is_some_and(|d| {
                    d.meta.gesture.as_deref() == Some(gesture.as_str())
                        && (seq <= d.last_seq || held_ms < d.last_held_ms)
                });
                if duplicate {
                    return;
                }
                let generation_gap = self.charging.get(&context).is_some_and(|c| {
                    c.meta.gesture.as_deref() == Some(gesture.as_str())
                        && c.last_held_ms > 0
                        && held_ms - c.last_held_ms
                            > trigger::STILL_DOWN_MAX_AGE.as_millis() as u64
                }) || self.dial_downs.get(&context).is_some_and(|d| {
                    d.meta.gesture.as_deref() == Some(gesture.as_str())
                        && d.last_held_ms > 0
                        && held_ms - d.last_held_ms
                            > trigger::STILL_DOWN_MAX_AGE.as_millis() as u64
                });
                if generation_gap {
                    self.cancel_context(&context, "still-down evidence stopped");
                    return;
                }
            }
            let charging_expired = self.charging.get(&context).is_some_and(|c| {
                c.meta.gesture.as_deref() == Some(gesture.as_str())
                    && now.saturating_duration_since(c.last_evidence)
                        > trigger::STILL_DOWN_MAX_AGE
            });
            let dial_expired = self.dial_downs.get(&context).is_some_and(|d| {
                d.meta.gesture.as_deref() == Some(gesture.as_str())
                    && now.saturating_duration_since(d.last_evidence)
                        > trigger::STILL_DOWN_MAX_AGE
            });
            if charging_expired || dial_expired {
                self.cancel_context(&context, "still-down evidence stopped");
                return;
            }
            if let Some(charging) = self.charging.get_mut(&context) {
                if charging.meta.gesture.as_deref() == Some(gesture.as_str()) {
                    charging.last_evidence = now;
                    if evidence.is_generation_bound() {
                        charging.last_seq = evidence.seq.expect("bound");
                        charging.last_held_ms = evidence.held_ms.expect("bound");
                    }
                }
            }
            if let Some(down) = self.dial_downs.get_mut(&context) {
                if down.meta.gesture.as_deref() == Some(gesture.as_str()) {
                    down.last_evidence = now;
                    if evidence.is_generation_bound() {
                        down.last_seq = evidence.seq.expect("bound");
                        down.last_held_ms = evidence.held_ms.expect("bound");
                    }
                }
            }
            // Evidence-driven live increment (B04): this beat is
            // the proof of continuing contact an increment needs.
            self.send_live_increment(&context, now);
            return;
        }
        if payload
            .get("cancel_all_presses")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            self.cancel_holds("cancelled by the shell");
            return;
        }
        // A reconnected inspector cleared what it last heard (the ship
        // may have changed while it was gone) and asks for a fresh
        // payload; in the shell a same-context reconnect gets no
        // second propertyInspectorDidAppear, so this is its only way
        // back to a truthful label.
        if payload
            .get("request_inspector_payload")
            .and_then(serde_json::Value::as_bool)
            == Some(true)
        {
            self.push_to_inspectors();
            return;
        }
        if payload
            .get("install_profiles")
            .and_then(serde_json::Value::as_bool)
            != Some(true)
        {
            return;
        }
        let switches = self.profiles.install_switches();
        if switches.is_empty() {
            self.deck
                .logger()
                .warn("Install profiles: no attached deck has a StarDeck profile in this build");
            return;
        }
        self.deck.logger().info(format!(
            "Install profiles: switching {} deck(s) to their StarDeck profile, one at a time",
            switches.len()
        ));
        if let Some(switch) = self.install.start(switches, tokio::time::Instant::now()) {
            self.send_switch(&switch);
        }
    }

    fn on_stale_change(&mut self, stale: bool) {
        if stale && self.demo.is_none() {
            self.cancel_holds_if_any("telemetry stale");
        }
        self.stale = stale;
        let shown = self.shown_status();
        self.report_status(&shown);
    }

    fn on_raw_status_change(&mut self, status: &sc_telemetry_client::ConnectionStatus) {
        use sc_telemetry_client::ConnectionStatus as Status;
        let previous = std::mem::replace(&mut self.last_raw_status, status.clone());
        if *status == Status::Connected && previous == Status::Connected {
            // The stream re-published Connected at ingestion of
            // a relevant transition (H1: seat, regime, pause,
            // menu, loading, death/revival, health zero) or a
            // link replacement. Holds begun against the old
            // context cancel now, before any tick or beat can
            // complete them; this is not a fresh connection, so
            // no status report or log line.
            self.cancel_holds_if_any("game context changed");
            return;
        }
        if *status != Status::Connected {
            self.cancel_holds_if_any("telemetry disconnected");
            self.stale = false;
            self.tick.reset_staleness();
        }
        let shown = self.shown_status();
        self.report_status(&shown);
    }

    fn shown_status(&self) -> sc_telemetry_client::ConnectionStatus {
        use sc_telemetry_client::ConnectionStatus as Status;
        let raw = self.game.status();
        if self.stale && raw == Status::Connected {
            Status::Stale
        } else {
            raw
        }
    }

    fn on_message(&mut self, message: &Message) -> std::ops::ControlFlow<()> {
        match message {
            Message::Text(text) => {
                self.on_event(text);
                std::ops::ControlFlow::Continue(())
            }
            Message::Close(_) => {
                self.deck.logger().info("the Stream Deck app said goodbye");
                std::ops::ControlFlow::Break(())
            }
            _ => std::ops::ControlFlow::Continue(()),
        }
    }

    fn on_event(&mut self, raw: &str) {
        let event = match serde_json::from_str::<Inbound>(raw) {
            Ok(event) => event,
            Err(error) => {
                let name = event_name(raw).unwrap_or_else(|| "(unnamed)".to_owned());
                if !self.on_unreadable_request(&name, raw) {
                    self.deck
                        .logger()
                        .warn(format!("unreadable {name} event: {error}"));
                }
                return;
            }
        };

        // H1: sync the dispatcher's death count before this event
        // can arm, release or fire anything.
        self.triggers.note_life_deaths(self.game.life().deaths);
        self.deck.logger().debug(|| describe(&event, raw));

        // TODO(verify): encoder payloads are from Elgato's docs; logged raw at info until seen.
        if encoder::is_encoder_surface(&event) {
            self.deck
                .logger()
                .info(format!("<- encoder event, verbatim: {}", raw.trim()));
        }

        match event {
            Inbound::WillAppear(appear) => {
                let intro = (appear.payload.controller != Some(sd_protocol::Controller::Encoder))
                    .then(|| {
                        appear
                            .payload
                            .coordinates
                            .as_ref()
                            .map(|at| (at.column, at.row))
                    });
                self.on_will_appear(
                    &appear.action,
                    &appear.context,
                    &appear.device,
                    appear.payload.settings,
                );
                if let Some(position) = intro {
                    self.tick.note_appear(&appear.context, position);
                }
            }
            Inbound::WillDisappear(disappear) => {
                self.on_will_disappear(&disappear.context);
            }
            Inbound::DidReceiveSettings(update) => {
                let changed = self
                    .keys
                    .get(&update.context)
                    .is_some_and(|key| key.settings != update.payload.settings);
                if changed {
                    // A rebind mid-hold must not complete against
                    // the new settings (H1).
                    self.cancel_context(&update.context, "key settings changed");
                }
                if let Some(key) = self.keys.get_mut(&update.context) {
                    key.settings = update.payload.settings;
                }
            }
            Inbound::DidReceiveGlobalSettings(global) => {
                self.on_global_settings(&global.payload.settings);
            }
            Inbound::KeyDown(press) => {
                let meta = PressMeta {
                    gesture: press.payload.voidglass_gesture.clone(),
                    require_still_down: press.payload.voidglass_require_still_down,
                    life_deaths: self.game.life().deaths,
                };
                self.on_key_down(&press.action, &press.context, press.payload.settings, &meta);
            }
            Inbound::PropertyInspectorDidAppear(inspector) => {
                self.on_inspector_appear(&inspector.action, &inspector.context);
            }
            Inbound::PropertyInspectorDidDisappear(inspector) => {
                self.inspectors.remove(&inspector.context);
            }
            Inbound::DialRotate(_)
            | Inbound::DialDown(_)
            | Inbound::DialUp(_)
            | Inbound::TouchTap(_) => {
                let ids = event.ids();
                let tap = match &event {
                    Inbound::TouchTap(touch) => touch.payload.tap_pos,
                    _ => None,
                };
                let meta = match &event {
                    Inbound::DialDown(dial) | Inbound::DialUp(dial) => PressMeta {
                        gesture: dial.payload.voidglass_gesture.clone(),
                        require_still_down: dial.payload.voidglass_require_still_down,
                        life_deaths: self.game.life().deaths,
                    },
                    _ => PressMeta::default(),
                };
                if let (Some(context), Some(gesture)) = (ids.context, encoder::gesture(&event)) {
                    let context = context.to_owned();
                    self.on_encoder(&context, gesture, tap, &meta);
                }
            }
            Inbound::DeviceDidConnect(event) => {
                self.on_device_connect(&event.device, &event.device_info);
            }
            Inbound::DeviceDidDisconnect(event) => {
                self.on_device_disconnect(&event.device);
            }
            Inbound::KeyUp(event) => self.on_key_up(&event.context),
            Inbound::SendToPlugin(message) => self.on_inspector_message(&message.payload),
            Inbound::ApplicationDidLaunch(event) => {
                self.on_application_launch(&event.payload.application);
            }
            Inbound::ApplicationDidTerminate(event) => {
                self.on_application_exit(&event.payload.application);
            }
            Inbound::GetConfigurationContext(request) => {
                let short = request
                    .action
                    .strip_prefix(crate::keys::ACTION_PREFIX)
                    .unwrap_or(&request.action);
                let answer = assistant::configuration_context(&self.schemas, &request.action);
                self.reply(
                    "getConfigurationContext",
                    short,
                    &request.id,
                    answer,
                    Outbound::configuration_context,
                );
            }
            Inbound::InvokeMethod(request) => {
                let answer = assistant::invoke(&request.payload.name, &request.payload.arguments);
                self.reply(
                    "invokeMethod",
                    &request.payload.name,
                    &request.id,
                    answer,
                    Outbound::method_result,
                );
            }
            _ => {}
        }
    }

    fn reply(
        &self,
        event: &str,
        subject: &str,
        id: &str,
        answer: Result<serde_json::Value, AssistantError>,
        wrap: fn(String, AssistantReply) -> Outbound,
    ) {
        let reply = match answer {
            Ok(value) => AssistantReply::Result(value),
            Err(error) => AssistantReply::Error {
                code: error.code(),
                message: error.to_string(),
            },
        };
        self.deck.logger().debug(|| {
            let outcome = match &reply {
                AssistantReply::Result(_) => "ok".to_owned(),
                AssistantReply::Error { code, .. } => code.to_string(),
            };
            format!("assistant: {event} {subject} -> {outcome}")
        });
        self.deck.send(wrap(id.to_owned(), reply));
    }

    // Never logs the serde error: it can quote the request's arguments.
    fn on_unreadable_request(&self, name: &str, raw: &str) -> bool {
        let wrap: fn(String, AssistantReply) -> Outbound = match name {
            "getConfigurationContext" => Outbound::configuration_context,
            "invokeMethod" => Outbound::method_result,
            _ => return false,
        };
        self.deck.logger().warn(format!("unreadable {name} event"));
        let id = serde_json::from_str::<serde_json::Value>(raw)
            .ok()
            .and_then(|event| event.get("id")?.as_str().map(str::to_owned));
        let Some(id) = id else {
            return true;
        };
        self.reply(
            name,
            "(unreadable)",
            &id,
            Err(AssistantError::InvalidArguments(
                "StarDeck could not read this request".to_owned(),
            )),
            wrap,
        );
        true
    }

    fn on_encoder(&mut self, context: &str, gesture: Gesture, tap: Option<[u32; 2]>, meta: &PressMeta) {
        let Some(key) = self.keys.get(context).cloned() else {
            self.deck
                .logger()
                .warn(format!("{gesture:?} on unknown encoder {context}"));
            return;
        };

        if gesture == Gesture::Release {
            self.triggers.release(&self.deck, &self.outbox, context);
            // B03: the dial release is bound to the eligibility
            // captured at down. A seat/regime/pause/death loss —
            // applied, or in the latest frame ahead of its tick —
            // cancels the release (and any charged push it would
            // have fired) instead of converting it to a hold or
            // firing its push action into the new context.
            if let Some(down) = self.dial_downs.get(context) {
                if !self.eligibility_still_valid(context, &down.eligibility) {
                    self.deck.logger().info(format!(
                        "dial release on {context} cancelled \
                         (game context changed); not fired"
                    ));
                    self.cancel_context(context, "game context changed");
                    return;
                }
            }
        }
        let gesture = match gesture {
            Gesture::Press => {
                self.dial_downs
                    .insert(context.to_owned(), DialDown::new(meta.clone(), self.capture_eligibility(context)));
                gesture
            }
            Gesture::Release => match self.dial_downs.remove(context) {
                Some(down)
                    if tokio::time::Instant::now()
                        .saturating_duration_since(down.since)
                        .as_millis()
                        >= encoder::HOLD_MS =>
                {
                    Gesture::Hold
                }
                _ => gesture,
            },
            other => other,
        };
        let effect = self.tick.apply_dial(context, &key, gesture, tap);
        match effect {
            Effect::Moved => self
                .deck
                .logger()
                .debug(|| format!("{gesture:?} moved {} {context}", key.kind.as_str())),
            Effect::OwnPress => {
                let press = PressSettings::from_settings(&key.settings).action();
                self.on_dial_action(context, &key.settings, press, true, meta);
            }
            Effect::Fire(action) => {
                self.on_dial_action(
                    context,
                    &key.settings,
                    PressAction::Game(action.to_owned()),
                    true,
                    meta,
                );
            }
            Effect::Turn { clockwise, count } => {
                let action = crate::keys::instruments::turn_action(&key.settings, clockwise);
                for _ in 0..count {
                    // clone: each detent sends its own copy
                    self.on_dial_action(context, &key.settings, action.clone(), false, meta);
                }
            }
            Effect::Ignored(Ignored::Release) => self.on_key_up(context),
            Effect::Ignored(reason) => self
                .deck
                .logger()
                .debug(|| format!("{gesture:?} on {context} ignored: {reason:?}")),
        }
    }

    /// A push or turn that fires; only a push shows the app's check mark.
    fn on_dial_action(
        &mut self,
        context: &str,
        settings: &Settings,
        press: PressAction,
        pushed: bool,
        meta: &PressMeta,
    ) {
        let app_check = pushed && PressEffect::for_dial(settings).uses_app_check();
        self.triggers.set_own_feedback(context, !app_check);
        if self.demo.is_some() {
            if app_check {
                self.deck.show_ok(context);
            }
            return;
        }
        if !pushed
            && matches!(&press, PressAction::Game(action) if trigger::holds_by_default(action))
        {
            self.deck.logger().warn(format!(
                "a turn of {context} cannot fire a hold-to-confirm action; put it on a push"
            ));
            self.deck.show_alert(context);
            return;
        }
        let charge = if pushed {
            trigger::Charge::from_settings(settings)
        } else {
            trigger::Charge::Tap
        };
        self.on_press_action(context, press, app_check, charge, meta);
    }

    fn on_device_connect(&mut self, device: &str, info: &DeviceInfo) {
        if !self.profiles.attach(device, info.device_type) {
            return;
        }
        let known = self.profiles.can_switch(info.device_type);
        self.deck.logger().info(format!(
            "{} attached as {device} ({}x{} keys, {}){}",
            info.name,
            info.size.columns,
            info.size.rows,
            info.device_type,
            if known {
                ""
            } else {
                ", which this build ships no profiles for"
            }
        ));
    }

    fn on_device_disconnect(&mut self, device: &str) {
        let contexts: Vec<String> = self
            .keys
            .iter()
            .filter(|(_, key)| key.device == device)
            .map(|(context, _)| context.clone())
            .collect();
        for context in contexts {
            self.cancel_context(&context, "device disconnected");
        }
        self.placements
            .retain(|_, (placed_on, _)| placed_on != device);
        if self.profiles.detach(device) {
            self.deck
                .logger()
                .info(format!("deck {device} was detached"));
        }
    }

    fn on_will_appear(
        &mut self,
        action_uuid: &str,
        context: &str,
        device: &str,
        settings: Settings,
    ) {
        if let Some(switch) = self.install.appeared(device, tokio::time::Instant::now()) {
            self.send_switch(&switch);
        }
        let placed = crate::profiles::placed_page(&settings);
        let key = KeyInstance::new(action_uuid, device, settings);
        if !key.kind.is_implemented() {
            self.deck.logger().warn(format!(
                "action {action_uuid} is not implemented by this build; the key will not update"
            ));
        }
        let kind = key.kind.clone();
        let first_key = self.keys.is_empty();
        self.keys.insert(context.to_owned(), key);
        self.outbox.register(context);
        self.deck.logger().info(format!(
            "{} key appeared ({} live)",
            kind.as_str(),
            self.keys.len()
        ));

        if first_key {
            self.start_game_task();
        }

        if kind == ActionKind::Status {
            // The face draws its own state words; drop any title an earlier build left on the key.
            self.deck.clear_title(context);
        }

        if let Some((old_device, old)) = self.placements.remove(context) {
            self.profiles.note_gone(&old_device, &old);
        }
        if let Some(placed) = placed {
            let note = self
                .profiles
                .note_page(device, &placed, tokio::time::Instant::now());
            if note.page_changed {
                self.tick.set_pages(self.profiles.page_views());
            }
            if self.profiles.take_installed_change() && self.settings_received {
                self.write_installed();
            }
            self.placements
                .insert(context.to_owned(), (device.to_owned(), placed));
        }
    }

    /// Send bounded live increments for held speed-limiter keys.
    /// Each step is a fixed 250 ms press (never a catch-up burst), so
    /// the total sent can never exceed the time actually held, and
    /// stopping is simply: key up / disappear / disconnect removes
    /// the entry and no further steps are sent.
    ///
    /// Touchscreen holds are evidence-driven only (B04): their
    /// increments send from the still-down beat handler, never
    /// from this tick on merely-recent evidence — silence after
    /// a beat must not keep stepping the limiter. Physical keys
    /// keep ticking here exactly as upstream.
    fn tick_live_holds(&mut self, now: tokio::time::Instant) {
        if self.demo.is_some() || self.stale || self.tick.is_stale() || !self.game.is_connected() {
            if !self.charging.is_empty() {
                self.cancel_holds("telemetry unavailable or demo mode");
            }
            return;
        }
        let due: Vec<String> = self
            .charging
            .iter()
            .filter(|(_, c)| c.live && !c.meta.require_still_down)
            .map(|(context, _)| context.clone())
            .collect();
        for context in due {
            self.send_live_increment(&context, now);
        }
    }

    /// One due live increment for one held key, if its step is
    /// due. Eligibility is re-checked here (B03): an increment
    /// decided after a seat/pause/death loss — applied or still
    /// sitting in the latest frame — never sends.
    fn send_live_increment(&mut self, context: &str, now: tokio::time::Instant) {
        if self.demo.is_some() || self.stale || self.tick.is_stale() || !self.game.is_connected() {
            return;
        }
        let Some(charging) = self.charging.get(context) else {
            return;
        };
        if !charging.live
            || charging.sent_ms + LIVE_HOLD_STEP_MS > trigger::MAX_HOLD_MS
            || now.saturating_duration_since(charging.last_sent).as_millis()
                < u128::from(LIVE_HOLD_STEP_MS)
        {
            return;
        }
        if !self.eligibility_still_valid(context, &charging.eligibility) {
            let context = context.to_owned();
            self.cancel_context(&context, "game context changed");
            return;
        }
        let Some(charging) = self.charging.get_mut(context) else {
            return;
        };
        charging.sent_ms += LIVE_HOLD_STEP_MS;
        charging.last_sent = now;
        let action = charging.action.clone();
        self.triggers.press_for_direct(
            &self.deck,
            self.game.channel(),
            &action,
            context,
            LIVE_HOLD_STEP_MS,
        );
    }

    fn on_key_up(&mut self, context: &str) {
        if let Some(since) = self.paging.remove(context) {
            let held = tokio::time::Instant::now()
                .saturating_duration_since(since)
                .as_millis()
                >= crate::keys::page_nav::HOLD_FOR_HOME_MS;
            self.on_page_key(context, held);
            return;
        }
        if let Some(down) = self.dial_downs.remove(context) {
            // B03: a dial/navigation release bound to eligibility
            // that no longer stands fires nothing.
            if self.eligibility_still_valid(context, &down.eligibility) {
                self.on_nav_key_up(context, down.since);
            } else {
                self.deck.logger().info(format!(
                    "dial release on {context} cancelled (game context changed); not fired"
                ));
            }
            return;
        }
        self.triggers.release(&self.deck, &self.outbox, context);
        let Some(charging) = self.charging.remove(context) else {
            return;
        };
        if charging.meta.require_still_down
            && tokio::time::Instant::now().saturating_duration_since(charging.last_evidence)
                > trigger::STILL_DOWN_MAX_AGE
        {
            // The release arrived after evidence stopped (delayed
            // or replayed traffic): the hold already expired in
            // spirit; firing the charged remainder now would be
            // acting on a finger that left long ago (B04).
            self.deck.logger().info(format!(
                "charged hold `{}` on {context} cancelled on release \
                 (still-down evidence stopped); not fired",
                charging.action
            ));
            return;
        }
        if !self.eligibility_still_valid(context, &charging.eligibility) {
            // B03: seat/regime/pause/death loss — applied to the
            // epoch, or still in the latest frame ahead of the
            // tick — binds this release: it cancels, never fires
            // the charged remainder into the new context.
            self.deck.logger().info(format!(
                "charged hold `{}` on {context} cancelled on release \
                 (game context changed); not fired",
                charging.action
            ));
            return;
        }
        if self.demo.is_some() || self.stale || self.tick.is_stale() || !self.game.is_connected() {
            // The world changed under this hold; a release now is a
            // cancellation, not a charged fire (H1/H2).
            self.deck.logger().info(format!(
                "charged hold `{}` on {context} cancelled on release                  (demo/stale/disconnected); not fired",
                charging.action
            ));
            return;
        }
        let held = tokio::time::Instant::now().saturating_duration_since(charging.since);
        let total = u32::try_from(held.as_millis())
            .unwrap_or(trigger::MAX_HOLD_MS)
            .min(trigger::MAX_HOLD_MS);
        // Live actions already sent bounded increments; send only the
        // remainder. A tap (nothing sent yet) keeps the old behaviour:
        // one press of the held duration, minimum 50 ms.
        let remainder = total.saturating_sub(charging.sent_ms);
        let ms = if charging.sent_ms == 0 {
            remainder.clamp(50, trigger::MAX_HOLD_MS)
        } else if remainder >= 50 {
            remainder
        } else {
            0
        };
        self.deck.logger().debug(|| {
            format!(
                "{context}: `{}` held for {total} ms ({} sent live, {ms} on release)",
                charging.action, charging.sent_ms
            )
        });
        if ms > 0 && charging.live {
            self.triggers.press_for_direct(
                &self.deck,
                self.game.channel(),
                &charging.action,
                context,
                ms,
            );
        } else if ms > 0 {
            self.triggers.press_for(
                &self.deck,
                self.game.channel(),
                &charging.action,
                context,
                Some(ms),
            );
        }
    }

    fn on_nav_key_up(&mut self, context: &str, since: tokio::time::Instant) {
        let Some(key) = self.keys.get(context).cloned() else {
            return;
        };
        let gesture = if tokio::time::Instant::now()
            .saturating_duration_since(since)
            .as_millis()
            >= encoder::HOLD_MS
        {
            Gesture::Hold
        } else {
            Gesture::Release
        };
        if self.tick.apply_dial(context, &key, gesture, None) == Effect::Moved {
            self.deck
                .logger()
                .debug(|| format!("{gesture:?} moved navigation {context}"));
        }
    }

    fn on_will_disappear(&mut self, context: &str) {
        self.cancel_context(context, "key disappeared");
        self.inspectors.remove(context);
        self.tick.encoders_mut().forget(context);
        if let Some((device, placed)) = self.placements.remove(context) {
            self.profiles.note_gone(&device, &placed);
        }
        if let Some(key) = self.keys.remove(context) {
            self.outbox.forget(context);
            self.deck.logger().info(format!(
                "{} key disappeared ({} live)",
                key.kind.as_str(),
                self.keys.len()
            ));
        }
    }

    fn on_inspector_appear(&mut self, action_uuid: &str, context: &str) {
        self.inspectors
            .insert(context.to_owned(), action_uuid.to_owned());
        let payload = self.inspector_payload();
        self.deck.send(Outbound::SendToPropertyInspector {
            action: action_uuid.to_owned(),
            context: context.to_owned(),
            payload,
        });
    }

    fn on_actions_change(&mut self, live: Option<&[TriggerableAction]>) {
        let drift = live.map(|live| {
            let drift = crate::actions::drift(live);
            self.report_drift(live.len(), &drift);
            drift
        });
        self.drift = drift;
        self.push_to_inspectors();
    }

    fn report_drift(&self, live_count: usize, drift: &Drift) {
        use crate::actions::sample;

        if drift.is_empty() {
            self.deck.logger().debug(|| {
                format!("the game's {live_count} triggerable actions match this build's allowlist")
            });
            return;
        }

        if !drift.missing_from_game.is_empty() {
            self.deck.logger().warn(format!(
                "{} action(s) this build offers are not in the game's allowlist and will report \
                 UNKNOWN_ACTION if a key is bound to one: {}",
                drift.missing_from_game.len(),
                sample(&drift.missing_from_game)
            ));
        }

        if !drift.unknown_to_plugin.is_empty() {
            self.deck.logger().info(format!(
                "the game offers {} action(s) of {live_count} that this build has no label or \
                 artwork for; they are bindable but will show their raw names: {}",
                drift.unknown_to_plugin.len(),
                sample(&drift.unknown_to_plugin)
            ));
        }
    }

    /// Installs the Appearance theme for the current ship; a change
    /// redraws every key and re-labels open inspectors.
    fn apply_theme(&mut self) {
        let relabel = install_theme(
            &self.settings.theme,
            self.theme_manufacturer.as_deref(),
            &mut self.theme_current,
            &mut self.theme_reported,
            &self.outbox,
            self.deck.logger(),
        );
        if relabel {
            self.push_to_inspectors();
        }
    }

    fn push_to_inspectors(&self) {
        if self.inspectors.is_empty() {
            return;
        }
        let payload = self.inspector_payload();
        for (context, action_uuid) in &self.inspectors {
            self.deck.send(Outbound::SendToPropertyInspector {
                action: action_uuid.clone(),
                context: context.clone(),
                payload: payload.clone(),
            });
        }
    }

    fn inspector_payload(&self) -> serde_json::Value {
        let live = self.game.actions();
        let actions = live.as_ref().map(|actions| {
            actions
                .iter()
                .map(|action| {
                    json!({
                        "name": action.action_name,
                        "category": action.category,
                        "holdable": action.holdable,
                    })
                })
                .collect::<Vec<_>>()
        });
        json!({
            "source": if actions.is_some() { "live" } else { "none" },
            "passphrase_refused": self.locked,
            "actions": actions,
            "drift": self.drift.as_ref().map(|drift| json!({
                "unknown_to_plugin": drift.unknown_to_plugin,
                "missing_from_game": drift.missing_from_game,
            })),
            "profile_switch": {
                "enabled": self.settings.auto_profile_switch,
                "prompted": self.settings.auto_profile_switch_prompted,
                "switchable_devices": self.profiles.switchable(),
            },
            "installed_decks": self.profiles.installed(),
            "passphrase_source": self.passphrase_source(),
            "theme": {
                "source": self.settings.theme.source.as_str(),
                "id": self.theme_current.id,
                "name": self.theme_current.name,
                "manufacturer": self.theme_manufacturer,
                "roles": crate::style::Role::ALL.iter().map(|role| {
                    (role.name().to_owned(), serde_json::Value::from(
                        self.theme_current.theme.get(*role).to_string(),
                    ))
                }).collect::<serde_json::Map<String, serde_json::Value>>(),
            },
        })
    }

    fn passphrase_source(&self) -> serde_json::Value {
        match (&self.game_passphrase, &self.settings.passphrase) {
            (Some(found), _) if self.settings.passphrase_from_game => {
                json!({ "game": found.channel })
            }
            (_, Some(_)) => json!("manual"),
            _ => serde_json::Value::Null,
        }
    }

    /// The demo for a capture pins its content when `SC_STREAMDECK_DEMO_AT` holds seconds.
    fn new_demo(&self) -> Demo {
        let now = tokio::time::Instant::now();
        let Ok(text) = std::env::var("SC_STREAMDECK_DEMO_AT") else {
            return Demo::new(now);
        };
        match text.trim().parse::<f32>() {
            Ok(at) if at.is_finite() => Demo::pinned(now, at),
            _ => {
                self.deck.logger().info(format!(
                    "SC_STREAMDECK_DEMO_AT is not a number of seconds ({text:?}); the demo runs live"
                ));
                Demo::new(now)
            }
        }
    }

    fn on_global_settings(&mut self, payload: &Settings) {
        self.raw_globals = payload.as_object().cloned().unwrap_or_default();
        let source_before = self.passphrase_source();
        let first = !self.settings_received;
        let from_game_before = self.settings.passphrase_from_game;
        let (settings, complaints) = GlobalSettings::parse(payload);
        for complaint in complaints {
            self.deck.logger().warn(complaint);
        }

        if self.deck.logger().set_level(settings.log_level) {
            self.deck
                .logger()
                .info(format!("log level is now {}", settings.log_level.as_str()));
        }

        self.outbox.set_max_emit_rate(settings.max_emit_rate);
        self.tick.set_dead_timeout(settings.dead_timeout);
        self.tick.set_intro(settings.key_intro);
        self.tick.set_terrain(settings.terrain);

        if settings.demo_mode.is_on() != self.demo.is_some() {
            self.demo = settings.demo_mode.is_on().then(|| self.new_demo());
            self.deck.logger().info(if self.demo.is_some() {
                "demo mode is on; keys show synthetic data and presses are not sent to the game"
            } else {
                "demo mode is off; keys show the game again"
            });
            if self.demo.is_none() {
                // A demo death must not carry over to the game.
                if self.tick.reset_life(self.game.life()).is_some() {
                    self.deck
                        .logger()
                        .info("the player is alive again; clearing the death tint");
                }
            }
        }
        let demo_changed = settings.demo_mode != self.settings.demo_mode;
        if demo_changed {
            // Holds begun against the old world never complete
            // against the new one (H1); the dispatcher gate is the
            // demo isolation boundary for every action type (B2).
            self.cancel_holds("demo mode changed");
        }
        self.triggers
            .set_demo(&self.deck, &self.outbox, settings.demo_mode.is_on());

        if self.profiles.set_enabled(settings.auto_profile_switch) {
            self.deck.logger().info(if settings.auto_profile_switch {
                "profile auto-switching is on; each deck will follow what you are doing"
            } else {
                "profile auto-switching is off; decks stay on the profile you leave them on"
            });
        }
        self.watch.set_delays(settings.auto_switch.delays);
        // clone: kept by both the supervisor and `self.settings`; small, once per save.
        if self.profiles.set_rules(settings.auto_switch.rules.clone()) {
            self.deck
                .logger()
                .info(format!("auto-switch pages: {}", settings.auto_switch.rules));
        }
        self.profiles.set_manual(
            settings.auto_switch.manual,
            settings.auto_switch.manual_return,
            tokio::time::Instant::now(),
        );
        // clone: kept by both the supervisor and `self.settings`; small, once per save.
        if self
            .profiles
            .set_decks_off(settings.auto_switch.decks_off.clone())
        {
            self.deck
                .logger()
                .info(if settings.auto_switch.decks_off.is_empty() {
                    "every deck auto-switches".to_owned()
                } else {
                    format!(
                        "these decks never auto-switch: {}",
                        settings
                            .auto_switch
                            .decks_off
                            .iter()
                            .map(String::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                });
        }

        self.profiles.set_on_launch(settings.profile_on_launch);
        // clone: compared with the merged set; small, once per save.
        let mut installed = settings.installed_decks.clone();
        installed.extend(self.profiles.installed().iter().cloned());
        let unrecorded = installed != settings.installed_decks;
        self.profiles.set_installed(installed);
        self.profiles.take_installed_change();

        let addr = settings.addr();
        let changed = addr != self.settings.addr();
        self.settings = settings;
        self.settings_received = true;
        if demo_changed {
            // The shown ship changes with the demo; the next tick
            // reports its maker. Until then Auto truthfully falls back.
            self.theme_manufacturer = None;
        }
        self.apply_theme();
        if unrecorded {
            self.write_installed();
        }

        if self.settings.passphrase_from_game {
            if (first || !from_game_before) && !self.process.has_exited() {
                self.request_lookup(false);
                if self.game.status() == sc_telemetry_client::ConnectionStatus::Unauthenticated {
                    self.passphrase_poll = Some(tokio::time::Instant::now() + PASSPHRASE_POLL);
                }
            }
        } else {
            self.game_passphrase = None;
            self.last_miss = None;
            self.passphrase_poll = None;
            self.watched = None;
        }
        self.apply_passphrase();
        if self.passphrase_source() != source_before {
            self.push_to_inspectors();
        }

        // Either direction is a new stream: the demo restarts its
        // sequence near zero, so a live stream's high-water mark
        // would read every demo frame as a replay and grey the
        // deck STALE five seconds after switching.
        if demo_changed && self.tick.reset_staleness().is_some() {
            self.on_stale_change(false);
        }
        if demo_changed {
            self.sync_lock();
        }

        if changed {
            self.deck
                .logger()
                .info(format!("telemetry endpoint is now {addr}"));
            self.game.set_addr(addr, self.deck.logger());
        }
        if std::mem::take(&mut self.pending_launch) {
            self.start_launch();
        }
    }

    fn on_key_down(
        &mut self,
        action_uuid: &str,
        context: &str,
        payload_settings: Settings,
        meta: &PressMeta,
    ) {
        // Prefer the registry's copy: `keyDown`'s payload shape is unverified.
        let known = self.keys.get(context);
        let kind = known.map_or_else(
            || ActionKind::from_uuid(action_uuid),
            |key| key.kind.clone(),
        );
        let settings = known.map_or(&payload_settings, |key| &key.settings);

        let effect = PressEffect::from_settings(settings);
        self.triggers
            .set_own_feedback(context, !effect.uses_app_check());
        self.tick.note_press(context);
        let app_check = effect.uses_app_check();

        let game_press = (kind == ActionKind::Status).then(|| GameKeyPress::of(settings));
        let press = if game_press == Some(GameKeyPress::Reconnect) {
            PressAction::Nothing
        } else if matches!(
            kind,
            ActionKind::Gauge | ActionKind::Boost | ActionKind::Annunciator | ActionKind::Status
        ) {
            PressSettings::from_settings(settings).action()
        } else {
            PressAction::Nothing
        };

        if self.demo.is_some()
            && (matches!(
                kind,
                ActionKind::Trigger
                    | ActionKind::StateToggle
                    | ActionKind::MasterMode
                    | ActionKind::OperatorMode
                    | ActionKind::QuantumDrive
                    | ActionKind::Mission
                    | ActionKind::FlightInstrument
                    | ActionKind::Pilot
                    | ActionKind::ShipStatus
            ) || press != PressAction::Nothing)
        {
            if app_check {
                self.deck.show_ok(context);
            }
            return;
        }

        let to_the_game = matches!(press, PressAction::Game(_))
            || (press == PressAction::Nothing
                && match kind {
                    ActionKind::Trigger => settings::action_name(settings).is_some(),
                    ActionKind::StateToggle => settings::field_id(settings).is_some(),
                    ActionKind::MasterMode
                    | ActionKind::OperatorMode
                    | ActionKind::QuantumDrive => true,
                    ActionKind::Mission => crate::keys::mission::press_action(settings).is_some(),
                    ActionKind::FlightInstrument => {
                        crate::keys::flight::press_action(settings).is_some()
                    }
                    ActionKind::Pilot => crate::keys::pilot::press_action(settings).is_some(),
                    ActionKind::ShipStatus => {
                        crate::keys::ship::key::press_action(settings).is_some()
                    }
                    _ => false,
                });
        if to_the_game && self.game.channel().is_none() {
            self.deck
                .logger()
                .debug(|| format!("press on {context} while the game is not connected: INOP"));
            self.tick.note_inop(context);
            return;
        }

        if press != PressAction::Nothing {
            let charge = trigger::Charge::from_settings(settings);
            self.on_press_action(context, press, app_check, charge, meta);
            return;
        }

        match kind {
            ActionKind::Trigger => {
                let action = settings::action_name(settings)
                    .unwrap_or_default()
                    .to_owned();
                if trigger::requires_hold(&action, settings) {
                    // Dangerous (forced, L1) or opted-in: the hold
                    // gate wins over any press_hold charge setting.
                    self.triggers.press_key_with_meta(
                        &self.deck,
                        &self.outbox,
                        self.game.channel(),
                        &action,
                        context,
                        settings,
                        meta,
                    );
                    return;
                }
                let charge = if crate::actions::is_holdable(&action) {
                    trigger::Charge::from_settings(settings)
                } else {
                    trigger::Charge::Tap
                };
                match charge {
                    trigger::Charge::WhileHeld => {
                        self.charging.insert(
                            context.to_owned(),
                            Charging::with_meta(action.clone(), meta.clone(), self.capture_eligibility(context)),
                        );
                    }
                    trigger::Charge::For(ms) => self.triggers.press_for(
                        &self.deck,
                        self.game.channel(),
                        &action,
                        context,
                        Some(ms),
                    ),
                    trigger::Charge::Tap => self.triggers.press_key_with_meta(
                        &self.deck,
                        &self.outbox,
                        self.game.channel(),
                        &action,
                        context,
                        settings,
                        meta,
                    ),
                }
            }
            ActionKind::StateToggle => {
                let field_id = settings::field_id(settings).unwrap_or_default().to_owned();
                self.on_state_toggle_press(context, &field_id);
            }
            ActionKind::Status => {
                if let Some(press) = game_press {
                    self.on_status_press(context, press);
                }
            }
            ActionKind::Navigation => {
                self.dial_downs
                    .insert(context.to_owned(), DialDown::new(meta.clone(), self.capture_eligibility(context)));
            }
            ActionKind::PageNav => {
                if crate::keys::page_nav::NavKind::from_settings(settings).waits_for_release() {
                    self.paging
                        .insert(context.to_owned(), tokio::time::Instant::now());
                } else {
                    self.on_page_key(context, false);
                }
            }
            ActionKind::MasterMode => {
                let press = crate::keys::master_mode::MasterStyle::from_settings(settings).press;
                let current = {
                    let frame = self.frames.borrow();
                    frame
                        .as_ref()
                        .and_then(crate::keys::master_mode::reading)
                        .map(|(mode, _)| mode)
                };
                self.triggers.press(
                    &self.deck,
                    self.game.channel(),
                    press.action(current),
                    context,
                );
            }
            ActionKind::OperatorMode => {
                let press =
                    crate::keys::operator_mode::OperatorStyle::from_settings(settings).press;
                self.triggers
                    .press(&self.deck, self.game.channel(), press.action(), context);
            }
            ActionKind::QuantumDrive => {
                if let Some(action) = crate::keys::quantum_drive::press_action(settings) {
                    self.triggers
                        .press(&self.deck, self.game.channel(), action, context);
                }
            }
            ActionKind::Mission => {
                if let Some(action) = crate::keys::mission::press_action(settings) {
                    self.triggers
                        .press(&self.deck, self.game.channel(), action, context);
                }
            }
            ActionKind::FlightInstrument => {
                if let Some(action) = crate::keys::flight::press_action(settings) {
                    self.triggers
                        .press(&self.deck, self.game.channel(), action, context);
                }
            }
            ActionKind::Pilot => {
                if let Some(action) = crate::keys::pilot::press_action(settings) {
                    self.triggers
                        .press(&self.deck, self.game.channel(), action, context);
                }
            }
            ActionKind::ShipStatus => {
                if let Some(action) = crate::keys::ship::key::press_action(settings) {
                    self.triggers
                        .press(&self.deck, self.game.channel(), action, context);
                }
            }
            other => {
                self.deck
                    .logger()
                    .debug(|| format!("press on a {} key is not handled yet", other.as_str()));
            }
        }
    }

    fn on_page_key(&mut self, context: &str, held: bool) {
        let Some(key) = self.keys.get(context) else {
            return;
        };
        let target = crate::keys::page_nav::NavKind::from_settings(&key.settings)
            .target(&key.settings, held);
        let device = key.device.clone(); // clone: `navigate` borrows the supervisor mutably
        match self
            .profiles
            .navigate(&device, target, tokio::time::Instant::now())
        {
            Some(switch) => {
                self.send_switch(&switch);
                self.tick.set_pages(self.profiles.page_views());
            }
            None => self
                .deck
                .logger()
                .debug(|| format!("page key {context}: deck {device} has no StarDeck pages")),
        }
    }

    fn on_press_action(
        &mut self,
        context: &str,
        press: PressAction,
        _app_check: bool,
        charge: trigger::Charge,
        meta: &PressMeta,
    ) {
        match press {
            PressAction::Nothing => {}
            PressAction::Game(action) if trigger::holds_by_default(&action) => {
                self.triggers.press_key_with_meta(
                    &self.deck,
                    &self.outbox,
                    self.game.channel(),
                    &action,
                    context,
                    &Settings::Null,
                    meta,
                );
            }
            PressAction::Game(action) => {
                let charge = if crate::actions::is_holdable(&action) {
                    charge
                } else {
                    trigger::Charge::Tap
                };
                match charge {
                    trigger::Charge::WhileHeld => {
                        self.charging.insert(
                            context.to_owned(),
                            Charging::with_meta(action, meta.clone(), self.capture_eligibility(context)),
                        );
                    }
                    trigger::Charge::For(ms) => self.triggers.press_for(
                        &self.deck,
                        self.game.channel(),
                        &action,
                        context,
                        Some(ms),
                    ),
                    trigger::Charge::Tap => {
                        self.triggers
                            .press(&self.deck, self.game.channel(), &action, context);
                    }
                }
            }
        }
    }

    fn on_state_toggle_press(&mut self, context: &str, field_id: &str) {
        use crate::keys::state_toggle::{self, Press, Swallowed};

        if field_id.is_empty() {
            self.deck.logger().warn(format!(
                "state-toggle key {context} has no field configured; pick one in the Property \
                 Inspector"
            ));
            self.deck.show_alert(context);
            return;
        }
        let Some(def) = sc_field_catalog::field(field_id) else {
            self.deck.logger().warn(format!(
                "state-toggle key {context} is bound to `{field_id}`, which this build has no \
                 catalog entry for"
            ));
            self.deck.show_alert(context);
            return;
        };

        // Drop the frame guard before the press spawns its RPC.
        let state = {
            let frame = self.frames.borrow();
            state_toggle::state(def, frame.as_ref())
        };

        match state_toggle::press(def, state) {
            Press::Fire(action) => {
                let action = action.to_owned();
                self.tick.note_toggle_fired(context, state);
                self.triggers
                    .press(&self.deck, self.game.channel(), &action, context);
            }
            Press::Swallow(Swallowed::NotToggleable) => {
                self.deck.logger().warn(format!(
                    "state-toggle key {context} is bound to `{field_id}`, which has no action to \
                     fire"
                ));
                self.deck.show_alert(context);
            }
            Press::Swallow(reason) => self.deck.logger().debug(|| {
                format!(
                    "press on {context} ignored: `{field_id}` is {} ({reason:?})",
                    state.as_str()
                )
            }),
        }
    }

    fn on_status_press(&mut self, context: &str, press: GameKeyPress) {
        let flowing = self.demo.is_some()
            || self.shown_status() == sc_telemetry_client::ConnectionStatus::Connected;
        if let (GameKeyPress::Cycle(starting), true) = (press, flowing) {
            let view = self.tick.encoders_mut().cycle_game_key(context, starting);
            self.deck.logger().info(format!(
                "game key pressed; showing the {} view",
                view.as_str()
            ));
            return;
        }
        self.deck
            .logger()
            .info("game key pressed; reconnecting now");
        self.start_game_task();
        self.game.reconnect_now();
    }

    /// Locks the game keys while the game refuses the passphrase, outside the demo.
    fn sync_lock(&mut self) {
        let locked = self.demo.is_none()
            && self.game.status() == sc_telemetry_client::ConnectionStatus::Unauthenticated;
        if locked != self.locked {
            self.locked = locked;
            self.tick.set_locked(locked);
            self.push_to_inspectors();
        }
    }

    fn report_status(&mut self, status: &sc_telemetry_client::ConnectionStatus) {
        use sc_telemetry_client::ConnectionStatus as Status;

        self.sync_lock();
        match status {
            Status::Unauthenticated => {
                let hint = sc_telemetry_client::PASSPHRASE_HINT;
                self.deck.logger().warn(hint);
                self.deck.logger().set_last_error(Some(hint.to_owned()));
                if self.settings.passphrase_from_game && !self.process.has_exited() {
                    self.request_lookup(false);
                    self.passphrase_poll = Some(tokio::time::Instant::now() + PASSPHRASE_POLL);
                }
            }
            Status::Connected => {
                self.passphrase_poll = None;
                self.launching_until = None;
                self.deck
                    .logger()
                    .info(format!("connected to the game at {}", self.settings.addr()));
                self.deck.logger().set_last_error(None);
                self.last_disconnect = None;
            }
            Status::Connecting => self
                .deck
                .logger()
                .debug(|| format!("dialling {}", self.settings.addr())),
            Status::Stale => self
                .deck
                .logger()
                .warn("telemetry frames stopped changing; the game may be at the main menu"),
            Status::Disconnected { last_error } => match last_error {
                Some(error) if self.last_disconnect.as_ref() == Some(error) => {
                    self.deck
                        .logger()
                        .debug(|| format!("still disconnected: {error}"));
                }
                Some(error) => {
                    self.deck.logger().warn(format!("disconnected: {error}"));
                    self.deck.logger().set_last_error(Some(error.clone()));
                    self.last_disconnect = Some(error.clone()); // clone: kept to compare the next one
                    self.log_setup_hint();
                }
                None => self
                    .deck
                    .logger()
                    .info("the game closed the telemetry stream"),
            },
        }
    }

    fn launching(&self) -> bool {
        use sc_telemetry_client::ConnectionStatus as Status;
        self.launching_until
            .is_some_and(|until| tokio::time::Instant::now() < until)
            && matches!(
                self.game.status(),
                Status::Connecting | Status::Disconnected { .. }
            )
    }

    fn on_application_launch(&mut self, application: &str) {
        if self.process.launched(application) != Some(Edge::Launched) {
            return;
        }
        if self.settings_received {
            self.start_launch();
        } else {
            self.pending_launch = true;
        }
    }

    fn start_launch(&mut self) {
        self.deck.logger().info("Star Citizen started");
        let deadline = tokio::time::Instant::now() + self.launch_window;
        self.launching_until = Some(deadline);
        self.game.relaunch(deadline, self.deck.logger());

        let plan = self.profiles.launch_switches();
        for device in plan.not_installed {
            if !self.launch_unknown_logged.contains(&device) {
                self.deck.logger().info(format!(
                    "deck {device} has not shown StarDeck yet; open it once or use Install"
                ));
                self.launch_unknown_logged.insert(device);
            }
        }
        if !plan.switches.is_empty() {
            self.deck.logger().info(format!(
                "opening StarDeck on {} deck(s) as the game starts",
                plan.switches.len()
            ));
        }
        for switch in &plan.switches {
            self.send_switch(switch);
        }

        if self.settings.passphrase_from_game {
            self.request_lookup(false);
        }
    }

    fn on_launch_tick(&mut self, now: tokio::time::Instant) {
        if self.launching_until.is_some_and(|until| now >= until) {
            self.launching_until = None;
        }
        let Some(due) = self.passphrase_poll else {
            return;
        };
        if now < due {
            return;
        }
        if self.game.status() == sc_telemetry_client::ConnectionStatus::Unauthenticated {
            self.request_lookup(true);
            self.passphrase_poll = Some(now + PASSPHRASE_POLL);
        } else {
            self.passphrase_poll = None;
        }
    }

    fn request_lookup(&mut self, poll: bool) {
        let now = tokio::time::Instant::now();
        let known = if poll { self.watched.clone() } else { None }; // clone: sent to the blocking task
        if poll
            && known.is_none()
            && self
                .last_blind_lookup
                .is_some_and(|at| now < at + BLIND_POLL_GAP)
        {
            return;
        }
        if self.lookup_running {
            self.lookup_queued |= !poll;
            return;
        }
        self.lookup_running = true;
        if known.is_none() {
            self.last_blind_lookup = Some(now);
        }
        let root = self.game_root.clone(); // clone: sent to the blocking task
        let results = self.lookup_tx.clone(); // clone: the task outlives this borrow
        tokio::spawn(async move {
            let outcome = tokio::task::spawn_blocking(move || look_up(root, known))
                .await
                .unwrap_or(Lookup::Done {
                    result: Err(Miss::NoProfile),
                    watched: None,
                });
            let _ = results.send(outcome);
        });
    }

    fn on_lookup(&mut self, outcome: Lookup) {
        self.lookup_running = false;
        if !self.settings.passphrase_from_game {
            self.lookup_queued = false;
            return;
        }
        let result = match outcome {
            Lookup::Unchanged => None,
            Lookup::Done { result, watched } => {
                self.watched = watched;
                Some(result)
            }
        };
        match result {
            None => {}
            Some(Ok(found)) => {
                let new = self.game_passphrase.as_ref().is_none_or(|old| {
                    old.channel != found.channel || old.passphrase != found.passphrase
                });
                if new {
                    self.deck.logger().info(format!(
                        "passphrase read from the game profile ({})",
                        found.channel
                    ));
                }
                self.last_miss = None;
                self.game_passphrase = Some(found);
                self.apply_passphrase();
                if new {
                    self.push_to_inspectors();
                }
            }
            Some(Err(miss)) => self.note_miss(miss),
        }
        if std::mem::take(&mut self.lookup_queued) {
            self.request_lookup(false);
        }
    }

    fn note_miss(&mut self, miss: Miss) {
        if self.last_miss == Some(miss) {
            return;
        }
        self.last_miss = Some(miss);
        let logger = self.deck.logger();
        match miss {
            Miss::NoGame | Miss::NoProfile => logger.info("game profile not found"),
            Miss::NoPassphrase => logger.info("no passphrase in the game profile"),
            Miss::Invalid => logger.warn("the game profile's passphrase is not valid"),
        }
    }

    fn on_application_exit(&mut self, application: &str) {
        if self.process.terminated(application) == Some(Edge::Exited) {
            self.cancel_holds_if_any("the game exited");
            self.passphrase_poll = None;
            self.pending_launch = false;
        }
    }

    fn apply_passphrase(&mut self) {
        // clone: the supervisor keeps its own copy to dial with
        let passphrase = match &self.game_passphrase {
            Some(found) if self.settings.passphrase_from_game => Some(found.passphrase.clone()),
            _ => self.settings.passphrase.clone(),
        };
        self.game.set_passphrase(passphrase, self.deck.logger());
    }

    fn write_installed(&mut self) {
        let ids = self
            .profiles
            .installed()
            .iter()
            .map(|id| serde_json::Value::String(id.clone()))
            .collect();
        self.raw_globals.insert(
            settings::INSTALLED_DECKS.to_owned(),
            serde_json::Value::Array(ids),
        );
        self.deck.logger().debug(|| {
            format!(
                "recording the decks that showed StarDeck: {:?}",
                self.profiles.installed()
            )
        });
        self.deck.send(Outbound::SetGlobalSettings {
            context: self.args.plugin_uuid.clone(),
            // clone: the map stays the base of the next write
            payload: serde_json::Value::Object(self.raw_globals.clone()),
        });
        self.push_to_inspectors();
    }

    fn log_setup_hint(&mut self) {
        if self.setup_hint_logged {
            return;
        }
        self.setup_hint_logged = true;
        self.deck.logger().warn(
            "if the game is running, check that Game Telemetry is on in \
             Options > COMMS/FOIP > Game Telemetry (turn every option on)",
        );
    }

    fn start_game_task(&mut self) {
        if self.game.is_running() {
            return;
        }
        if !self.settings_received {
            self.deck.logger().debug(|| {
                "starting the game task before global settings arrived; using defaults".to_owned()
            });
        }
        self.deck.logger().info(format!(
            "connecting to the game telemetry service at {}",
            self.game.addr()
        ));
        self.game.start();
    }
}

/// The local UTC clock in Unix milliseconds; 0 if the clock reads before 1970.
fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

fn describe(event: &Inbound, raw: &str) -> String {
    let name = event_name(raw).unwrap_or_else(|| "(unnamed)".to_owned());
    let ids = event.ids();
    match (ids.action, ids.context) {
        (Some(action), Some(context)) => format!("<- {name} {action} {context}"),
        (None, Some(context)) => format!("<- {name} {context}"),
        _ => match ids.device {
            Some(device) => format!("<- {name} device {device}"),
            None => format!("<- {name}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn only_speed_limiter_holds_are_live() {
        // Live increments are scoped: FOIP/scanning/other WhileHeld
        // actions must keep apply-on-release exactly.
        assert!(Charging::new("v_ifcs_speed_limiter_up".to_owned()).live);
        assert!(Charging::new("v_ifcs_speed_limiter_down".to_owned()).live);
        for action in ["v_foip_pushtotalk", "v_scanning_ping", "v_lights", ""] {
            assert!(!Charging::new(action.to_owned()).live, "{action}");
        }
        assert_eq!(LIVE_HOLD_STEP_MS, 250);
    }

    #[test]
    fn charged_and_dial_releases_bind_eligibility_context() {
        // B03 release-before-tick: the raw frame already shows
        // the new seat / pause / death, publish has not run.
        use crate::context::{OperatorMode, Role, Seat};
        let pilot = GameContext {
            regime: Regime::VehicleSpace,
            seat: Some(Seat {
                role: Role::Pilot,
                operator: Some(OperatorMode::Flight),
            }),
            flags: Flags::default(),
        };
        assert!(eligibility_valid(pilot, pilot, true, false),
            "unchanged context releases");
        let gunner = GameContext {
            seat: Some(Seat {
                role: Role::Gunner,
                operator: Some(OperatorMode::Combat),
            }),
            ..pilot
        };
        assert!(!eligibility_valid(pilot, gunner, true, false),
            "seat change before tick cancels the release");
        let on_foot = GameContext {
            regime: Regime::OnFoot,
            seat: None,
            ..pilot
        };
        assert!(!eligibility_valid(pilot, on_foot, true, false),
            "regime change before tick cancels the release");
        let paused = GameContext {
            flags: Flags { paused: true, ..Flags::default() },
            ..pilot
        };
        assert!(!eligibility_valid(pilot, paused, true, false),
            "pause before tick cancels the release");
        let dead = GameContext {
            flags: Flags { dead: true, ..Flags::default() },
            ..pilot
        };
        assert!(!eligibility_valid(pilot, dead, true, false),
            "death (health zero) before tick cancels the release");
        assert!(!eligibility_valid(pilot, pilot, true, true),
            "death event since down cancels the release");
        assert!(!eligibility_valid(pilot, pilot, false, false),
            "epoch loss cancels the release");
        // Already-paused at down is not a transition.
        assert!(eligibility_valid(paused, paused, true, false));
    }

    #[test]
    fn a_theme_label_goes_stale_on_source_or_manufacturer_change_alone() {
        use crate::style::{ThemeConfig, ThemeSource};
        let report = |source, pinned: &str, maker| {
            let config = ThemeConfig {
                source,
                pinned: pinned.to_owned(),
                ..ThemeConfig::default()
            };
            theme_report(&config, maker, &config.resolve(maker))
        };
        // Same resolved id (Drake), different source: pinned -> Auto
        // in a Drake ship must still re-label.
        assert_ne!(
            report(ThemeSource::Pinned, "drake", Some("Drake Interplanetary")),
            report(ThemeSource::Auto, "drake", Some("Drake Interplanetary"))
        );
        // Same resolved id (Default), different unknown maker.
        assert_ne!(
            report(ThemeSource::Auto, "drake", Some("Vanduul")),
            report(ThemeSource::Auto, "drake", Some("Tumbril Land Systems"))
        );
        // Default -> Auto with no ship: both resolve Default.
        assert_ne!(
            report(ThemeSource::Default, "drake", None),
            report(ThemeSource::Auto, "drake", None)
        );
        // Nothing the label says moved: no re-label.
        assert_eq!(
            report(ThemeSource::Auto, "drake", Some("Aegis Dynamics")),
            report(ThemeSource::Auto, "anvil", Some("Aegis Dynamics"))
        );
    }

    #[test]
    fn describe_names_the_event_and_its_ids() {
        let raw = r#"{"event":"willAppear","action":"com.cloudimperiumgames.stardeck.trigger",
            "context":"ctx","device":"dev","payload":{}}"#;
        let event = serde_json::from_str::<Inbound>(raw).expect("captured shape");
        assert_eq!(
            describe(&event, raw),
            "<- willAppear com.cloudimperiumgames.stardeck.trigger ctx"
        );
    }

    #[test]
    fn describe_falls_back_to_the_device_or_the_bare_name() {
        let raw = r#"{"event":"systemDidWakeUp"}"#;
        let event = serde_json::from_str::<Inbound>(raw).expect("captured shape");
        assert_eq!(describe(&event, raw), "<- systemDidWakeUp");

        let raw = r#"{"event":"deviceDidDisconnect","device":"dev"}"#;
        let event = serde_json::from_str::<Inbound>(raw).expect("captured shape");
        assert_eq!(describe(&event, raw), "<- deviceDidDisconnect device dev");
    }

    #[test]
    fn the_handle_emits_exactly_the_command_it_is_asked_for() {
        let (tx, mut rx) = unbounded_channel();
        let deck = DeckHandle::new(tx, Arc::new(Logger::new(unbounded_channel().0)));

        deck.show_ok("ctx");
        deck.show_alert("ctx");
        deck.set_state("ctx", 2);
        deck.clear_title("ctx");

        assert_eq!(rx.try_recv().expect("showOk"), Outbound::show_ok("ctx"));
        assert_eq!(
            rx.try_recv().expect("showAlert"),
            Outbound::show_alert("ctx")
        );
        assert_eq!(
            rx.try_recv().expect("setState"),
            Outbound::set_state("ctx", 2)
        );
        assert_eq!(
            rx.try_recv().expect("setTitle"),
            Outbound::clear_title("ctx")
        );
    }
}
