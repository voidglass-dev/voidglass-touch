//! A browser-drawn Stream Deck that hosts the real plugin binary, for work with no deck attached.

mod pairing;
mod profile;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::extract::ws::{Message as BrowserMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Json, Path as UrlPath, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message as PluginMessage;

use profile::{deck_of, dial_grid, Action, Profile};

const PLUGIN_DIR_ENV: &str = "SC_STREAMDECK_PLUGIN_DIR";
const BUNDLE_NAME: &str = "com.cloudimperiumgames.stardeck.sdPlugin";
const UI: &str = include_str!("ui.html");
const SESSION_COOKIE: &str = "vg_session";
/// Game actions that must never fire from a single stray touch.
const DANGEROUS: [&str; 4] = [
    "v_eject",
    "v_self_destruct",
    "v_emergency_exit",
    "v_jettison_volatile_cargo",
];
const LOG_LINES: usize = 300;
/// The virtual inspector deckview registers with the plugin so the
/// plugin's resolved-theme report (which only travels in inspector
/// payloads) reaches the shell surround even when no Property
/// Inspector is open: Auto's ship manufacturer is known only there.
/// Its payloads are intercepted for the theme and never forwarded to
/// a real inspector (no deck slot has this context).
const SHELL_THEME_CONTEXT: &str = "voidglass-shell-theme";
/// Manufacturer theme ids, as in the plugin's style.rs table and
/// ui.html's SHELL_THEMES (a seam test holds ui.html against style.rs;
/// a deckview test holds this list against ui.html).
const THEME_MAKERS: [&str; 15] = [
    "drake", "anvil", "greys", "cnou", "esperia", "misc", "banu", "gatac", "mirai",
    "origin", "aegis", "crusader", "rsi", "kruger", "argo",
];
/// The legacy per-role theme colour keys (the Default theme).
const THEME_ROLE_KEYS: [&str; 12] = [
    "theme_accent", "theme_mode", "theme_danger", "theme_caution", "theme_active",
    "theme_ready", "theme_charge", "theme_label", "theme_value", "theme_track",
    "theme_face", "theme_absent",
];
const THEME_SLOTS: [&str; 5] = ["accent", "bright", "text", "value", "panel"];

struct Args {
    bundle: PathBuf,
    plugin: PathBuf,
    host: String,
    port: u16,
    profile: Option<String>,
    log_level: String,
    edits: Option<PathBuf>,
    pair_code: Option<String>,
    /// Explicit --demo only: None means the persisted demo_mode
    /// (or the first-run default, off) decides. The packaged
    /// launcher passes no --demo, so the Telemetry selector's
    /// choice survives restarting; a forwarded --demo overrides
    /// the saved mode for that launch.
    demo: Option<String>,
    open: bool,
    /// Double-clicked packaged exe (no arguments, bundle beside the
    /// exe): LAN host, browser opens, edits in LocalAppData, console
    /// banner and pause-on-error like the .bat launcher. The
    /// console host owns the taskbar button, so this does not
    /// claim a B2 taskbar icon. Any argument turns this off, so the .bat
    /// and developer runs behave exactly as before.
    packaged: bool,
}

/// Packaged-launcher decision, kept pure for tests.
fn packaged_launch(arg_count: usize, bundle_beside_exe: bool) -> bool {
    arg_count == 0 && bundle_beside_exe
}

/// Edits path for the packaged launcher, mirroring the .bat:
/// %LOCALAPPDATA%\VoidglassTouch\edits.json.
fn packaged_edits_path(local_app_data: Option<&str>, user_profile: Option<&str>) -> Option<PathBuf> {
    let base = match (local_app_data, user_profile) {
        (Some(dir), _) if !dir.is_empty() => PathBuf::from(dir),
        (_, Some(home)) if !home.is_empty() => {
            PathBuf::from(home).join("AppData").join("Local")
        }
        _ => return None,
    };
    Some(base.join("VoidglassTouch").join("edits.json"))
}

/// In packaged mode the console is the user's only diagnostics, so a
/// fatal error waits for Enter instead of the window vanishing —
/// the .bat's `pause`, preserved. No-op when stdin is not a terminal
/// (redirected runs must never hang).
fn pause_before_exit(packaged: bool) {
    use std::io::IsTerminal;
    if packaged && std::io::stdin().is_terminal() {
        eprintln!("Press Enter to close.");
        let mut line = String::new();
        let _ = std::io::stdin().read_line(&mut line);
    }
}

/// Console identity for the packaged launcher (tester, 26 Dec 2026):
/// double-clicking the exe opened Windows Terminal titled with the
/// full exe path and a generic terminal taskbar icon, because the
/// terminal host owns the window — the exe's embedded B2 icon only
/// shows in Explorer, and the taskbar button is the terminal's, so
/// no call here can rebrand it. What this does fix is the title
/// (OSC 0 for Windows Terminal's tab, SetConsoleTitleW for conhost)
/// and, on legacy conhost, the window icon (SetConsoleIcon/
/// WM_SETICON). The AppUserModelID claim is harmless best-effort
/// identity for grouping/pinning heuristics. Every step is
/// best-effort: a refused call must never stop the deck starting.
const CONSOLE_TITLE: &str = "Voidglass Touch";
const APP_USER_MODEL_ID: &str = "Voidglass.Touch";

fn set_console_identity() {
    #[cfg(windows)]
    {
        use std::io::{IsTerminal, Write};
        if std::io::stdout().is_terminal() {
            // OSC 0: Windows Terminal takes the tab title from this.
            let _ = write!(std::io::stdout(), "\x1b]0;{CONSOLE_TITLE}\x07");
            let _ = std::io::stdout().flush();
        }
    }
    #[cfg(windows)]
    unsafe {
        #[link(name = "kernel32")]
        extern "system" {
            fn SetConsoleTitleW(title: *const u16) -> i32;
            fn GetConsoleWindow() -> *mut std::ffi::c_void;
            fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
            fn LoadLibraryW(name: *const u16) -> *mut std::ffi::c_void;
            fn GetProcAddress(
                module: *mut std::ffi::c_void,
                name: *const u8,
            ) -> *mut std::ffi::c_void;
        }
        #[link(name = "user32")]
        extern "system" {
            fn LoadIconW(
                instance: *mut std::ffi::c_void,
                name: *const u16,
            ) -> *mut std::ffi::c_void;
            fn SendMessageW(
                window: *mut std::ffi::c_void,
                message: u32,
                wparam: usize,
                lparam: isize,
            ) -> isize;
        }
        #[link(name = "shell32")]
        extern "system" {
            fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> i32;
        }
        fn wide(text: &str) -> Vec<u16> {
            text.encode_utf16().chain(std::iter::once(0)).collect()
        }
        SetConsoleTitleW(wide(CONSOLE_TITLE).as_ptr());
        SetCurrentProcessExplicitAppUserModelID(wide(APP_USER_MODEL_ID).as_ptr());
        // Icon resource id 1 is the B2 mark embedded by build.rs.
        let icon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as *const u16);
        if !icon.is_null() {
            // SetConsoleIcon is undocumented but long-lived in
            // kernel32; resolve it dynamically so its absence is a
            // no-op, never a load failure.
            let kernel32 = LoadLibraryW(wide("kernel32.dll").as_ptr());
            if !kernel32.is_null() {
                let proc = GetProcAddress(kernel32, b"SetConsoleIcon\0".as_ptr());
                if !proc.is_null() {
                    let set_console_icon: extern "system" fn(*mut std::ffi::c_void) -> i32 =
                        std::mem::transmute(proc);
                    set_console_icon(icon);
                }
            }
            let window = GetConsoleWindow();
            if !window.is_null() {
                const WM_SETICON: u32 = 0x0080;
                SendMessageW(window, WM_SETICON, 0, icon as isize); // ICON_SMALL
                SendMessageW(window, WM_SETICON, 1, icon as isize); // ICON_BIG
            }
        }
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: voidglass-touch [--plugin <exe>] [--bundle <dir>] [--host 127.0.0.1] [--port 8642] \
         [--profile <name>] [--log debug|info|warn] [--edits <path>] [--pair-code <code>] \
         [--demo data|deaths|off] [--open]"
    );
    std::process::exit(2)
}

fn args() -> Args {
    let mut plugin = None;
    let mut bundle = None;
    let mut host = "127.0.0.1".to_owned();
    let mut port = 8642;
    let mut profile = None;
    let mut log_level = "info".to_owned();
    let mut edits = None;
    let mut pair_code = std::env::var("VOIDGLASS_PAIR_CODE").ok();
    let mut demo = None;
    let mut open = false;
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let bundle_beside_exe = exe_dir
        .as_ref()
        .map(|dir| dir.join(BUNDLE_NAME).join("manifest.json").is_file())
        .unwrap_or(false);
    let packaged = packaged_launch(argv.len(), bundle_beside_exe);
    if packaged {
        set_console_identity();
        host = "0.0.0.0".to_owned();
        open = true;
        edits = packaged_edits_path(
            std::env::var("LOCALAPPDATA").ok().as_deref(),
            std::env::var("USERPROFILE").ok().as_deref(),
        );
        let edits_dir = edits.as_ref().and_then(|path| path.parent());
        let edits_ok = edits_dir
            .map(|dir| std::fs::create_dir_all(dir).is_ok())
            .unwrap_or(false);
        if !edits_ok {
            eprintln!(
                "voidglass-touch: could not create the edits folder under \
                 %LOCALAPPDATA%\\VoidglassTouch. Check that your user profile \
                 folder is writable, then try again."
            );
            pause_before_exit(true);
            std::process::exit(1);
        }
    }
    let mut args = argv.into_iter();
    while let Some(flag) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match flag.as_str() {
            "--plugin" => plugin = Some(PathBuf::from(value())),
            "--bundle" => bundle = Some(PathBuf::from(value())),
            "--host" => host = value(),
            "--port" => port = value().parse().unwrap_or_else(|_| usage()),
            "--profile" => profile = Some(value()),
            "--log" => {
                log_level = value();
                if !matches!(log_level.as_str(), "debug" | "info" | "warn") {
                    usage()
                }
            }
            "--edits" => edits = Some(PathBuf::from(value())),
            "--pair-code" => pair_code = Some(value()),
            "--demo" => {
                let mode = value();
                if !matches!(mode.as_str(), "data" | "deaths" | "off") {
                    usage()
                }
                demo = Some(mode);
            }
            "--open" => open = true,
            _ => usage(),
        }
    }
    let bundle = bundle
        .or_else(|| {
            exe_dir
                .as_ref()
                .map(|dir| dir.join(BUNDLE_NAME))
                .filter(|candidate| candidate.join("manifest.json").is_file())
        })
        .or_else(find_bundle)
        .unwrap_or_else(|| {
            eprintln!("voidglass-touch: no {BUNDLE_NAME} here or above; pass --bundle");
            std::process::exit(2)
        });
    let plugin = plugin.unwrap_or_else(|| {
        let repo = bundle.parent().unwrap_or(Path::new("."));
        if cfg!(windows) {
            bundle.join("sc-streamdeck.exe")
        } else {
            repo.join("target/debug/sc-streamdeck")
        }
    });
    Args {
        bundle,
        plugin,
        host,
        port,
        profile,
        log_level,
        edits,
        pair_code,
        demo,
        open,
        packaged,
    }
}

fn find_bundle() -> Option<PathBuf> {
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join(BUNDLE_NAME);
        if candidate.join("manifest.json").is_file() {
            return Some(candidate);
        }
        if !dir.pop() {
            return None;
        }
    }
}

struct Slot {
    context: String,
    /// Input revision binding this exact slot/binding/face
    /// presentation (B01). Fresh on appear and on every rebind;
    /// a press naming any other revision is refused, so a new
    /// action can never take effect behind the old face.
    input_rev: u64,
    /// Render revision (round3 B1): the input revision the
    /// current face (image/title/feedback) was rendered for.
    /// Retained at its old value across a rebind, advanced only
    /// when the plugin renders for the current binding, so the
    /// shell can tell a retained old face from the new
    /// binding's face even when they are byte-identical.
    /// 0 = nothing rendered yet; non-plugin slots are rendered
    /// by the host itself, so theirs starts at input_rev.
    /// The stamp is only truthful because a settings rebind
    /// rotates the plugin context (willDisappear old /
    /// willAppear new): a frame the plugin rendered for the
    /// old settings names the old context, finds no slot, and
    /// is ignored instead of being laundered into the new
    /// binding by stamping it with the current input_rev.
    render_rev: u64,
    action: Action,
    state: u32,
    images: HashMap<u32, String>,
    titles: HashMap<u32, String>,
    feedback: Map<String, Value>,
    layout: Option<String>,
}

impl Slot {
    fn key(&self, grid: u32) -> String {
        slot_key(&self.action.controller, self.action.column, self.action.row, grid)
    }
}

/// A dial's slot key is its index: its column on a single row of dials, `row * grid + column` on a grid.
fn slot_key(controller: &str, column: u32, row: u32, grid: u32) -> String {
    if controller == "Encoder" {
        format!("e:{}", row * grid + column)
    } else {
        format!("k:{column},{row}")
    }
}

/// The binding a newly placed action starts with, for the four types
/// whose face is blank/Unknown until one is chosen. On a real Stream
/// Deck the app seeds a placed action the same way; here assign used
/// to store `{}`, so the Property Inspector showed its picker's first
/// entry (v_lights, All Power, …) while nothing was actually stored,
/// and changing any other option saved settings still missing the
/// binding — the slot stayed blank no matter what was picked
/// (tester, 24 Dec: Trigger v_lights/Test, State Toggle gear, Gauge,
/// Annunciator). Seeding makes the inspector, the stored settings
/// and the rendered face agree from the first moment. The other 18
/// types render their defaults from `{}` and need no seed.
fn default_settings(uuid: &str) -> Value {
    match uuid.rsplit('.').next().unwrap_or_default() {
        "trigger" => json!({ "action_name": "v_lights" }),
        "state-toggle" => json!({ "field_id": "gear" }),
        "gauge" => json!({ "field_id": "shields" }),
        "annunciator" => json!({ "field_id": "ann_pwr" }),
        _ => json!({}),
    }
}

/// Heal settings that are missing their required binding (edits saved
/// before seeding existed, or a JSON-tab edit that dropped it): the
/// inspector has no "none" choice for these pickers, so a missing or
/// blank binding is never a deliberate state — it only ever meant
/// "the default the picker was showing". Existing choices, labels,
/// colours and every other setting are preserved untouched.
/// Neutralise legacy keyboard-shortcut settings wherever settings
/// enter the shell (saved edits on load, inspector/browser saves,
/// the JSON tab): `press_keys`/`turn_*_keys` are deleted and a
/// `press_kind`/`turn_kind` of "keys" becomes the explicit
/// Nothing/default. tester, 26 Dec 2026: Health on a paired mobile
/// deck typed lowercase v into Notepad — the shipped profile and
/// packaged exes carry no keyboard dispatch (the plugin exe has no
/// USER32 import at all), so the binding survived in saved edits
/// from an older build and reached whatever plugin copy was
/// running. Stripping at load means poisoned edits can never hand
/// a keyboard binding to any plugin again, and the healed edits
/// are persisted on load so the poison does not survive on disk
/// either. A lone `press_action` with no explicit
/// `press_kind: "game"` is likewise dropped: it is the residue of
/// a shortcut binding, not a chosen game action. Kinds are read
/// trimmed exactly as the plugin reads them (`style::text`), so
/// `" game "` is a deliberate game press and `" keys "` is legacy;
/// every other shape — bogus, `"KEYS"`, null, non-string, blank or
/// absent — keeps no action at all. `reconnect` is a real press
/// kind but carries no game action.
fn trimmed_setting<'a>(settings: &'a Value, key: &str) -> Option<&'a str> {
    settings
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

/// Every settings field that can change what a press, push,
/// turn or release does (B01), across all press families:
/// Trigger/Toggle/Gauge/Annunciator/Boost/Status press
/// (`action_name`, `field_id`, `press_kind`, `press_action`,
/// `press_hold`, `hold_to_confirm`, Status `gk_view`), the
/// per-family press pickers, PageNav target, encoder turn
/// (`turn_kind`, both turn actions) and dial push/start/auto
/// paging targets. The binding identity names all of them
/// that are set, so no effect change can hide behind another
/// field's unchanged name (a Status `press_kind` flip behind
/// its `field_id`, an encoder `turn_kind` flip behind its
/// `press_action`) while the old face is presented.
const EFFECT_FIELDS: &[&str] = &[
    "action_name", "field_id",
    "press_kind", "press_action", "press_hold", "hold_to_confirm",
    "gk_view", "mm_press", "om_press", "qt_press", "ms_press",
    "fi_press", "pl_press", "ss_press",
    "nav_kind", "nav_page",
    "turn_kind", "turn_right_action", "turn_left_action",
    "navd_push",
    "fd_start", "fd_auto", "gmd_start", "msd_start", "msd_auto",
    "navd_start", "navd_auto", "pld_start", "pld_auto",
    "ssd_start", "ssd_auto",
];

/// The binding identity for one slot's settings: every effect
/// field set, as `field=value` joined, or the single value
/// alone when only one is set (the common Trigger/Toggle
/// face keeps reading as just its action/field). Empty when
/// no effect field is set — the shell then withholds presses
/// until the face image itself has decoded (B01).
fn binding_identity(settings: &Value) -> String {
    let set: Vec<(&str, String)> = EFFECT_FIELDS
        .iter()
        .filter_map(|field| {
            let value = settings.get(field)?;
            let text = match value {
                Value::String(text) => text.trim().to_owned(),
                Value::Bool(flag) => flag.to_string(),
                Value::Number(number) => number.to_string(),
                _ => return None,
            };
            (!text.is_empty()).then_some((*field, text))
        })
        .collect();
    match set.as_slice() {
        [] => String::new(),
        [(_, only)] => only.clone(),
        _ => set
            .iter()
            .map(|(field, value)| format!("{field}={value}"))
            .collect::<Vec<_>>()
            .join(" \u{b7} "),
    }
}

fn strip_legacy_keyboard(settings: &mut Value) {
    let press_kind = trimmed_setting(settings, "press_kind").map(str::to_owned);
    let turn_kind = trimmed_setting(settings, "turn_kind").map(str::to_owned);
    let Some(map) = settings.as_object_mut() else { return };
    for key in ["press_keys", "turn_right_keys", "turn_left_keys"] {
        map.remove(key);
    }
    // A deliberate game action survives, trimmed as the plugin
    // reads it; a non-string or blank action is no action.
    let keep_action = |map: &mut Map<String, Value>, key: &str| {
        match map.get(key).and_then(Value::as_str).map(str::trim) {
            Some(action) if !action.is_empty() => {
                map.insert(key.to_owned(), json!(action));
            }
            _ => {
                map.remove(key);
            }
        }
    };
    match press_kind.as_deref() {
        Some("game") => {
            map.insert("press_kind".to_owned(), json!("game"));
            keep_action(map, "press_action");
        }
        Some("reconnect") => {
            map.insert("press_kind".to_owned(), json!("reconnect"));
            map.remove("press_action");
        }
        Some("none" | "keys") => {
            // Legacy "keys" becomes the explicit Nothing, as before.
            map.insert("press_kind".to_owned(), json!("none"));
            map.remove("press_action");
        }
        _ => {
            // Bogus/null/non-string/blank/absent: no explicit kind,
            // so each key type keeps its own default press (cycle,
            // next style, nothing) and no stored action can fire.
            map.remove("press_kind");
            map.remove("press_action");
        }
    }
    match turn_kind.as_deref() {
        Some("game") => {
            map.insert("turn_kind".to_owned(), json!("game"));
            keep_action(map, "turn_right_action");
            keep_action(map, "turn_left_action");
        }
        _ => {
            // "keys", "none", bogus, null, non-string, blank and
            // absent all mean the dial's default turn; the stored
            // turn actions beside them are legacy residue.
            map.remove("turn_kind");
            map.remove("turn_right_action");
            map.remove("turn_left_action");
        }
    }
}

/// Strip legacy keyboard settings from every edit in an edits
/// document (profile -> page -> slot -> edit.settings), in place.
/// Returns whether anything changed, so the caller can persist
/// the healed document instead of leaving poison on disk to be
/// re-persisted raw by the next unrelated edit.
fn heal_edits(edits: &mut Value) -> bool {
    let before = edits.clone();
    if let Some(by_profile) = edits.as_object_mut() {
        for pages in by_profile.values_mut() {
            if let Some(by_page) = pages.as_object_mut() {
                for slots in by_page.values_mut() {
                    if let Some(by_slot) = slots.as_object_mut() {
                        for edit in by_slot.values_mut() {
                            if let Some(settings) = edit.get_mut("settings") {
                                strip_legacy_keyboard(settings);
                            }
                        }
                    }
                }
            }
        }
    }
    *edits != before
}

fn healed_settings(uuid: &str, settings: &Value) -> Value {
    let mut healed = if settings.is_object() { settings.clone() } else { json!({}) };
    strip_legacy_keyboard(&mut healed);
    for (key, value) in default_settings(uuid).as_object().into_iter().flatten() {
        let missing = healed.get(key).and_then(Value::as_str).is_none_or(|text| text.trim().is_empty());
        if missing {
            healed[key] = value.clone();
        }
    }
    healed
}

/// The refusal answering one inspector save, bound to that save: it
/// carries the sequence the inspector sent (when it sent one) and
/// the settings it refused, so a stale refusal arriving after a
/// newer save cannot cancel the newer save's acknowledgement
/// tracking in the panel or the shell.
fn settings_refused(message: &Value, why: &str) -> Value {
    json!({
        "event": "voidglassSettingsRefused",
        "payload": {
            "why": why,
            "settings": message["payload"].clone(),
            "context": message["context"].clone(),
            "kind": "settings",
            "save_seq": message["voidglass_save_seq"].clone(),
            "save_id": message["voidglass_save_id"].clone(),
        },
    })
}

/// A globals payload with the passphrase removed wherever it sits:
/// no ack, refusal or replay record may echo it back, even to the
/// panel that sent it (the oversize refusal used to return the
/// whole refused payload, passphrase included).
fn redacted_globals_payload(payload: &Value) -> Value {
    match payload {
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| key.as_str() != "passphrase")
                .map(|(key, value)| (key.clone(), redacted_globals_payload(value)))
                .collect(),
        ),
        Value::Array(items) => {
            Value::Array(items.iter().map(redacted_globals_payload).collect())
        }
        other => other.clone(),
    }
}

fn is_hex_colour(value: &Value) -> bool {
    // The plugin's Rgb::parse trims, so a stored " #123456 " is a
    // colour on the keys; every other surface must read it the same.
    value.as_str().is_some_and(|text| {
        let hex = text.trim().strip_prefix('#').unwrap_or_default();
        (hex.len() == 3 || hex.len() == 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
    })
}

/// A stored colour as the plugin reads it: trimmed, or `None`.
fn trimmed_colour(value: &Value) -> Option<Value> {
    is_hex_colour(value)
        .then(|| json!(value.as_str().unwrap_or_default().trim()))
}

/// The Appearance theme as a LAN deck may see it: an exact-key
/// allowlist with validated values, never every `theme_*` key that
/// happens to sit in the globals (a crafted `theme_passphrase`, or a
/// secret nested inside `theme_custom`, must not ride to a paired
/// tablet just for sharing the prefix). Invalid values are omitted,
/// which the shell and plugin both read as their defaults.
fn lan_theme_globals(globals: &Value) -> Value {
    let mut theme = json!({});
    let Some(map) = globals.as_object() else {
        return theme;
    };
    if let Some(source) = map.get("theme_source").and_then(Value::as_str) {
        // Trimmed like the plugin's ThemeSource::parse: " pinned "
        // is pinned on the keys, so it is pinned on a LAN surround.
        if matches!(source.trim(), "default" | "auto" | "pinned" | "custom") {
            theme["theme_source"] = json!(source.trim());
        }
    }
    if let Some(pinned) = map.get("theme_pinned").and_then(Value::as_str) {
        if THEME_MAKERS.contains(&pinned.trim()) {
            theme["theme_pinned"] = json!(pinned.trim());
        }
    }
    for key in THEME_ROLE_KEYS {
        if let Some(value) = map.get(key).and_then(trimmed_colour) {
            theme[key] = value;
        }
    }
    if let Some(custom) = map.get("theme_custom").and_then(Value::as_object) {
        let mut tweaks = json!({});
        for (id, slots) in custom {
            if id != "default" && id != "custom" && !THEME_MAKERS.contains(&id.as_str()) {
                continue;
            }
            let Some(slots) = slots.as_object() else {
                continue;
            };
            let mut kept = json!({});
            for slot in THEME_SLOTS {
                if let Some(value) = slots.get(slot).and_then(trimmed_colour) {
                    kept[slot] = value;
                }
            }
            if kept.as_object().is_some_and(|kept| !kept.is_empty()) {
                tweaks[id] = kept;
            }
        }
        if tweaks.as_object().is_some_and(|tweaks| !tweaks.is_empty()) {
            theme["theme_custom"] = tweaks;
        }
    }
    theme
}

/// The plugin's resolved-theme report, reduced to what the shell
/// surround needs and validated before it is broadcast to LAN decks:
/// `{source, id, name, manufacturer}` or `None` for anything else.
/// The role colours are not forwarded; the shell derives them from
/// the globals and its own palette table.
fn sanitized_shell_theme(payload: &Value) -> Option<Value> {
    let theme = payload.get("theme")?;
    let source = theme.get("source")?.as_str()?;
    if !matches!(source, "default" | "auto" | "pinned" | "custom") {
        return None;
    }
    let id = theme.get("id")?.as_str()?;
    if id != "default" && id != "custom" && !THEME_MAKERS.contains(&id) {
        return None;
    }
    let name = theme
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| name.len() <= 64)
        .unwrap_or(id);
    // Truncate rather than reject an over-long maker string:
    // rejecting would leave the previous ship's theme on the shell.
    let manufacturer = match theme.get("manufacturer") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::String(maker)) => json!(maker.chars().take(128).collect::<String>()),
        Some(_) => return None,
    };
    Some(json!({
        "source": source, "id": id, "name": name, "manufacturer": manufacturer,
    }))
}

/// The global twin of settings_refused, bound to its save and
/// passphrase-redacted. `current` is the authoritative globals the
/// deck still holds (inspector-redacted), echoed so the panel can
/// revert its local copy to the truth: without it the panel kept
/// showing the refused change (a pinned theme the disk refused)
/// and the next unrelated global save persisted it for real.
/// `None` for an inspector that is not admitted — a revoked or
/// stale panel is owed the refusal, never the globals.
fn globals_refused(message: &Value, why: &str, current: Option<Value>) -> Value {
    json!({
        "event": "voidglassGlobalsRefused",
        "payload": {
            "why": why,
            "settings": redacted_globals_payload(&message["payload"]),
            "current": current.unwrap_or(Value::Null),
            "context": message["context"].clone(),
            "kind": "globals",
            "save_seq": message["voidglass_save_seq"].clone(),
            "save_id": message["voidglass_save_id"].clone(),
        },
    })
}

/// The bound refusal answering a save from an inspector that is not
/// admitted (stale context after an assign, cap, revoked session):
/// the panel is waiting to learn whether it saved, so neither a
/// settings nor a global save may be silently dropped. Non-saves
/// stay unanswered.
fn unadmitted_save_refusal(message: &Value) -> Option<Value> {
    let why = "this inspector is no longer connected to that slot — reopen it and change the option again";
    match message["event"].as_str() {
        Some("setSettings") => Some(settings_refused(message, why)),
        Some("setGlobalSettings") => Some(globals_refused(message, why, None)),
        _ => None,
    }
}

/// Where plugin-wide (global) settings persist: beside the edits
/// file, named after it (`edits.json` -> `edits.globals.json`), so a
/// custom --edits path keeps its globals with it and two decks
/// sharing a directory never share globals. The Elgato app persists
/// global settings for a plugin; with no app, this shell is that
/// authority — without this file every global save (key_intro,
/// theme, the telemetry passphrase, the demo selector) acked
/// "Saved" and then vanished on restart (25 Dec 2026 audit).
fn globals_path_for(edits_path: &Path) -> PathBuf {
    let stem = edits_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "edits".to_owned());
    edits_path.with_file_name(format!("{stem}.globals.json"))
}

/// Load persisted globals at startup, returning the effective
/// globals, the persisted demo_mode, and any warning. Precedence
/// for the effective demo_mode: an explicit --demo wins for this
/// launch only (M6: it is never persisted — the returned
/// persisted_demo is the saved mode, or the first-run default
/// "off", and set_globals writes that back to disk however the
/// effective mode was overridden), then the saved mode, then
/// "off" (the packaged deck starts on the real game;
/// deckview.sh passes --demo data for development).
/// A missing file is a first run, not an error. A corrupt or
/// oversize file is quarantined beside itself (never printed — it
/// may hold the passphrase) and defaults are used, so the next save
/// starts clean without destroying the only copy. An unreadable
/// file (locked, permissions) is left in place and defaults are
/// used; saves then refuse truthfully until it is writable.
fn load_globals(edits_path: &Path, demo_override: Option<&str>) -> (Value, String, Option<String>) {
    let path = globals_path_for(edits_path);
    let defaults = || json!({ "demo_mode": demo_override.unwrap_or("off") });
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return (defaults(), "off".to_owned(), None);
        }
        Err(error) => {
            return (defaults(), "off".to_owned(), Some(format!(
                "cannot read the plugin-wide settings file {} ({error}); \
                 starting with defaults and leaving the file untouched",
                path.display()
            )));
        }
    };
    let parsed = (text.len() <= 1_048_576)
        .then(|| serde_json::from_str::<Value>(&text).ok())
        .flatten()
        .filter(Value::is_object);
    let Some(mut globals) = parsed else {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let quarantine = PathBuf::from(format!(
            "{}.corrupt-{}-{nanos}",
            path.display(),
            std::process::id()
        ));
        let kept = match std::fs::rename(&path, &quarantine) {
            Ok(()) => {
                // It may hold the passphrase: tighten to owner-only
                // where the platform has modes, whatever it was.
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(
                        &quarantine, std::fs::Permissions::from_mode(0o600));
                }
                format!("kept as {}", quarantine.display())
            }
            Err(_) => "left in place".to_owned(),
        };
        return (defaults(), "off".to_owned(), Some(format!(
            "the plugin-wide settings file {} was corrupt; {kept} and \
             defaults are in use — plugin-wide settings (including any \
             saved passphrase) need setting again",
            path.display()
        )));
    };
    if let Some(map) = globals.as_object_mut() {
        // Derived, never stored truth; a non-string passphrase is
        // not one the plugin could use either.
        map.remove("passphrase_set");
        map.remove("voidglass_globals_generation");
        if map.get("passphrase").is_some_and(|value| !value.is_string()) {
            map.remove("passphrase");
        }
    }
    let persisted_demo = globals["demo_mode"].as_str()
        .filter(|mode| matches!(*mode, "data" | "deaths" | "off"))
        .map(str::to_owned)
        .unwrap_or_else(|| "off".to_owned());
    globals["demo_mode"] = json!(demo_override
        .map(str::to_owned)
        .unwrap_or_else(|| persisted_demo.clone()));
    (globals, persisted_demo, None)
}

/// The globals generation persisted beside the globals (M01):
/// monotonic across coordinator restarts, so a panel that
/// stayed open across a restart never sees the generation go
/// backwards and never stamps a save with a stale-high value
/// the restarted deck would strip as stale. Missing/corrupt
/// reads as 0 (defaults are in use then anyway).
fn persisted_globals_generation(edits_path: &Path) -> u64 {
    std::fs::read_to_string(globals_path_for(edits_path))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|globals| {
            globals["voidglass_globals_generation"].as_u64()
        })
        .unwrap_or(0)
}

/// One atomic JSON write: unique temp file in the same directory,
/// fsync, rename over the destination, so a crash mid-write never
/// leaves a torn file and two processes sharing a path can never
/// truncate each other's write. `private` files (globals, which
/// may hold the telemetry passphrase in plain text — the same
/// at-rest form the Elgato app uses for global settings) are
/// created owner-only on Unix; on Windows they inherit the
/// per-user %LOCALAPPDATA% folder's ACL. The value is never logged.
fn write_json_atomic(path: &Path, value: &Value, private: bool) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        if !dir.as_os_str().is_empty() {
            std::fs::create_dir_all(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
    }
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp = PathBuf::from(format!(
        "{}.tmp-{}-{nanos}-{}",
        path.display(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::SeqCst),
    ));
    let write = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        // Rename within one directory is atomic and replaces the
        // destination on both Windows and Unix.
        std::fs::rename(&temp, path)
    })();
    if let Err(error) = write {
        let _ = std::fs::remove_file(&temp);
        return Err(format!("{}: {error}", path.display()));
    }
    // Best-effort directory fsync so the rename itself is durable;
    // the file is already persisted, so a failure here must not
    // turn a landed save into a refusal.
    #[cfg(unix)]
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        if let Ok(dir) = std::fs::File::open(dir) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

/// Identity of a passphrase value for replay comparison, without
/// retaining the value itself in the replay history.
fn passphrase_fingerprint(payload: &Value) -> Option<u64> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    payload.get("passphrase").map(|value| {
        let mut hasher = DefaultHasher::new();
        value.to_string().hash(&mut hasher);
        hasher.finish()
    })
}

/// Globals as replay comparison sees them: passphrase removed (its
/// fingerprint is compared separately) and the redacted surfaces'
/// passphrase_set flag dropped, so the sent, persisted and
/// passphrase-omitted retry forms of one save compare equal.
fn comparable_globals(payload: &Value) -> Value {
    let mut comparable = redacted_globals_payload(payload);
    if let Some(map) = comparable.as_object_mut() {
        map.remove("passphrase_set");
        map.remove("voidglass_globals_generation");
    }
    comparable
}

#[derive(Clone)]
struct View {
    profile: usize,
    page: String,
    parents: Vec<String>,
}

enum Event {
    FromPlugin(u64, String),
    PluginUp(u64, mpsc::UnboundedSender<String>),
    PluginDown(u64, String),
    FromBrowser(u64, String, bool, Value),
    BrowserJoined(u64, String, bool, oneshot::Sender<String>, mpsc::UnboundedSender<String>),
    BrowserLeft(u64),
    PluginChanged,
    InspectorUp(u64, String, bool, Option<String>, mpsc::UnboundedSender<String>),
    FromInspector(u64, String, bool, Option<String>, Value, mpsc::UnboundedSender<String>),
    InspectorDown(u64, bool),
}

/// Coalesce a drained batch of coordinator events.
///
/// The plugin repaints animated faces ~13×/s per slot (demo telemetry:
/// ~140 slot messages/s, ~1.6 MB/s of composited images). Every queue
/// here is FIFO, so an inspector save — or its shell update — used to
/// wait behind hundreds of superseded face frames: measured 0.5–1.0 s
/// to persist and 1.1–3.1 s for the shell to show it, while the shell
/// still displayed the previous save's "Saved ✓" (25 Dec 2026).
///
/// Within a run of consecutive plugin face events (setImage/setTitle/
/// setFeedback) only the latest per context+type+state can ever be
/// seen, so earlier ones are dropped; setFeedback payloads merge
/// (later keys win, as applying both would). Any other event is a
/// barrier: nothing is dropped or reordered across it, so control
/// events keep their exact position relative to everything else —
/// they just no longer queue behind dead frames.
fn coalesce_events(batch: Vec<Event>) -> Vec<Event> {
    fn face(text: &str) -> Option<(String, String, String, Value)> {
        // Cheap pre-check: most plugin traffic is faces, but parsing
        // every message twice (here and in on_plugin) under flood
        // wastes the coordinator the save is waiting for.
        if !text.contains("\"setImage\"") && !text.contains("\"setTitle\"")
            && !text.contains("\"setFeedback\"")
        {
            return None;
        }
        let value: Value = serde_json::from_str(text).ok()?;
        let event = value["event"].as_str()?;
        if !matches!(event, "setImage" | "setTitle" | "setFeedback") {
            return None;
        }
        let context = value["context"].as_str()?.to_owned();
        let state = value["payload"]["state"].to_string();
        Some((context, event.to_owned(), state, value))
    }
    let mut out: Vec<Option<Event>> = Vec::with_capacity(batch.len());
    let mut last: HashMap<(u64, String, String, String), usize> = HashMap::new();
    for event in batch {
        let key = match &event {
            Event::FromPlugin(boot, text) => face(text)
                .map(|(context, kind, state, _)| (*boot, context, kind, state)),
            _ => None,
        };
        match key {
            Some(key) if key.2 == "setFeedback" => {
                if let Some(&pos) = last.get(&key) {
                    // Merge into the earlier feedback event in place:
                    // applying the merged payload equals applying both.
                    if let (Some(Event::FromPlugin(_, earlier)), Event::FromPlugin(_, text)) =
                        (&mut out[pos], &event)
                    {
                        if let (Ok(mut merged), Ok(later)) = (
                            serde_json::from_str::<Value>(earlier),
                            serde_json::from_str::<Value>(text),
                        ) {
                            if let (Some(dst), Some(src)) = (
                                merged["payload"].as_object_mut(),
                                later["payload"].as_object(),
                            ) {
                                for (k, v) in src {
                                    dst.insert(k.clone(), v.clone());
                                }
                                *earlier = merged.to_string();
                                continue;
                            }
                        }
                    }
                }
                last.insert(key, out.len());
                out.push(Some(event));
            }
            Some(key) => {
                if let Some(pos) = last.insert(key, out.len()) {
                    out[pos] = None; // superseded frame: never visible
                }
                out.push(Some(event));
            }
            None => {
                last.clear();
                out.push(Some(event));
            }
        }
    }
    out.into_iter().flatten().collect()
}

/// The same coalescing for one browser deck's reply queue: only the
/// latest slot message per key can be seen, and a snapshot supersedes
/// every slot message queued before it. Everything else (generation,
/// refused, flash, log, plugin, globals) keeps its exact position, so
/// a settings-bearing slot update reaches the shell after at most one
/// frame per key instead of hundreds of dead ones.
fn coalesce_replies(batch: Vec<String>) -> Vec<String> {
    let mut out: Vec<Option<String>> = Vec::with_capacity(batch.len());
    let mut last_slot: HashMap<String, usize> = HashMap::new();
    for text in batch {
        let parsed: Option<Value> = serde_json::from_str(&text).ok();
        match parsed.as_ref().and_then(|v| v["t"].as_str()) {
            Some("slot") => {
                let key = parsed
                    .as_ref()
                    .and_then(|v| v["slot"]["key"].as_str())
                    .unwrap_or_default()
                    .to_owned();
                if let Some(pos) = last_slot.insert(key, out.len()) {
                    out[pos] = None;
                }
                out.push(Some(text));
            }
            Some("snapshot") => {
                for pos in last_slot.values() {
                    out[*pos] = None;
                }
                last_slot.clear();
                out.push(Some(text));
            }
            _ => out.push(Some(text)),
        }
    }
    out.into_iter().flatten().collect()
}

/// Most virtual decks one plugin process will host at once. Past this a
/// new connection is refused gracefully instead of spawning unbounded
/// devices, contexts and willAppear storms into the plugin.
const MAX_DECKS: usize = 16;
const MAX_INSPECTORS: usize = 16;

/// One browser connection = one virtual Stream Deck device. Everything
/// that used to be the single shared view lives here, per connection:
/// profile/page/parents, generation, slots, held keys and
/// the rotate budget. Nothing in a deck is shared with or
/// broadcast to another deck; replies go only down its own socket.
/// One touchscreen gesture currently down on a deck, bound to
/// the slot revision and mode revision it went down under, with
/// the last positive still-down evidence for that gesture (B04).
struct Held {
    gesture: String,
    context: String,
    input_rev: u64,
    mode_rev: u64,
    last_evidence: Instant,
    /// When the coordinator received the down, to sanity-bound
    /// the shell's generation evidence (B3).
    down_at: Instant,
    /// Last accepted beat sequence / generation held time.
    last_seq: u64,
    last_held_ms: u64,
}

/// How long a touchscreen hold may go without positive
/// still-down evidence before the coordinator cancels it.
/// Matches the plugin's STILL_DOWN_MAX_AGE.
const STILL_DOWN_MAX_AGE: Duration = Duration::from_millis(650);

struct Deck {
    session: String,
    admin: bool,
    view: View,
    slots: BTreeMap<String, Slot>,
    /// Bumped whenever this deck's displayed page/profile changes; a
    /// press must carry the generation this connection actually saw.
    generation: u64,
    /// (device id, model) currently registered with the plugin. The id
    /// is derived from the connection and the model, so two decks on
    /// the same model are still two distinct plugin devices, and a
    /// model change re-registers as a different device.
    device: (String, String),
    direct: mpsc::UnboundedSender<String>,
    /// Keys/dials currently held down on this connection, so a
    /// cancellation (H2) can name exactly the presses in flight.
    held: HashMap<String, Held>,
    /// Gestures already completed or cancelled on this deck:
    /// delayed/replayed traffic naming one can never revive it.
    finished_gestures: VecDeque<String>,
    rotate_window: (Instant, u32),
    /// Client-reported Edit-layout mode for this connection. While
    /// true the coordinator refuses every game send from this deck
    /// (key/rotate/dial/tap, globals, restart) — defence in depth
    /// behind the client's own send() guard, so a wheel/keyboard
    /// path that slips past the UI still cannot fire in game.
    /// Edit operations (assign/settings/swap/view) stay allowed.
    editing: bool,
}

/// One admitted Property Inspector: the socket that registered it, the
/// session it paired with, and its reply channel. Admission is per
/// socket+context: a cap-refused, duplicate-context or unknown-context
/// registration is never inserted, so its later messages have zero
/// effect, and closing a socket removes every context it admitted.
struct Inspector {
    sock: u64,
    session: Option<String>,
    sender: mpsc::UnboundedSender<String>,
}

struct App {
    bundle: PathBuf,
    plugin_path: PathBuf,
    log_level: String,
    manifest: Value,
    profiles: Vec<Profile>,
    /// Where a fresh connection starts before the client reapplies the
    /// profile/page it persisted for itself.
    default_view: View,
    decks: HashMap<u64, Deck>,
    /// Effective globals (what the plugin and decks see). Under an
    /// explicit --demo launch its demo_mode is the override, which
    /// is session-only and never persisted (M6).
    globals: Value,
    /// The demo_mode on disk: what set_globals writes back while a
    /// --demo override is in force, so an incidental save (theme,
    /// passphrase, installed decks) cannot clobber the saved mode
    /// with the override. An explicit demo change away from the
    /// override supersedes it and becomes the persisted mode.
    persisted_demo: String,
    /// The explicit --demo override for this launch, while it is
    /// still in force. Cleared when the user explicitly changes
    /// the demo mode to something else.
    demo_override: Option<String>,
    /// Bumped on every globals change. Inspector global saves name
    /// the generation their snapshot was built against; a save
    /// built against an older generation is stale, and its
    /// demo_mode/passphrase are stripped rather than applied over
    /// the newer truth (a queued panel save flushing on reconnect
    /// must not flip Demo off or resurrect a passphrase).
    globals_generation: u64,
    /// Mode revision (B02): advances on every effective demo-mode
    /// change, including a return to a mode used before. Inputs
    /// bind to it, so a gesture begun in Demo can never emit
    /// live-eligible traffic after the switch, and vice versa.
    mode_revision: u64,
    /// Source of per-slot input revisions (B01); never reused.
    next_input_rev: u64,
    /// The plugin's last resolved-theme report (sanitized), or null
    /// while the plugin has not reported / is not running. Carried in
    /// snapshots and broadcast on change so every shell surround —
    /// admin and LAN — follows Auto's ship manufacturer.
    shell_theme: Value,
    plugin: Option<mpsc::UnboundedSender<String>>,
    plugin_status: String,
    /// Identity of the current plugin process generation. Events tagged
    /// with any other boot id are stale (a previous process draining its
    /// socket after a restart) and are ignored.
    plugin_boot: u64,
    stop_plugin: Option<oneshot::Sender<()>>,
    events: mpsc::UnboundedSender<Event>,
    log: VecDeque<String>,
    next_context: u64,
    inspectors: HashMap<String, Inspector>,
    /// Inspector context aliases from settings rebinds, oldest
    /// first: (previous context, current context). A rebind
    /// rotates the slot's plugin context so a late frame for
    /// the old settings is ignored, but the open Property
    /// Inspector panel keeps its identity across the rotation:
    /// its entry and save histories migrate to the new context
    /// and it is told to adopt it, while a save it sent under
    /// the old context crossing the rotation notice (or a
    /// reconnect still naming the old context after missing
    /// the notice) routes through the alias instead of being
    /// dropped. Aliases name inspector routing only — plugin
    /// frames resolve by exact slot context (`by_context`),
    /// never through here, so a late old-context frame stays
    /// dead. Admission still requires local-admin and a live
    /// session, exactly as registering the new context would.
    /// Bounded FIFO; contexts are never reused, so an evicted
    /// or dead alias can only refuse, never misroute.
    inspector_context_aliases: VecDeque<(String, String)>,
    /// Inspector saves persisted, oldest first: (context, save id,
    /// settings as sent, settings as persisted). A reconnect replay
    /// of a save already here (its acknowledgement was lost with the
    /// socket) is answered from here instead of applied again — no
    /// second generation bump, held cancellation or plugin
    /// context rotation for one user change, and a stale replay
    /// arriving after a newer save can never overwrite it. Bounded
    /// per context and overall by evicting the oldest entries, never
    /// by clearing wholesale (which would resurrect every replay).
    inspector_save_history: VecDeque<(String, String, Value, Value)>,
    /// The global twin: (context, save id, globals as sent redacted,
    /// globals as persisted for the inspector, passphrase
    /// fingerprint). Globals had no history, so a stale replay after
    /// a newer global re-applied the old globals over it. The
    /// passphrase value itself is never retained here.
    inspector_global_save_history:
        VecDeque<(String, String, Value, Value, Option<u64>)>,
    /// Slots whose face changed but whose update has not been sent to
    /// their deck yet, in first-dirtied order. Face updates are
    /// rate-limited (see slot_changed); settings updates bypass this
    /// queue entirely (slot_changed_now).
    dirty_slots: VecDeque<(u64, String)>,
    /// Pairing authority, shared with the HTTP layer. The coordinator
    /// re-checks session validity on every browser/inspector message,
    /// so a press queued in the inbox before a revoke/expiry dies here
    /// instead of firing after it. None only in unit tests that do not
    /// exercise auth.
    auth: Option<Arc<Auth>>,
    edits_path: PathBuf,
    edits: Value,
}

/// A device id unique to this connection on this model. The plugin
/// routes `switchToProfile` by device, so the id must name exactly one
/// deck; the model is folded in so a model change is a new device,
/// exactly as plugging in a different physical deck would be.
fn device_id(conn: u64, model: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325u128;
    for byte in conn.to_be_bytes().iter().chain(model.bytes().collect::<Vec<_>>().iter()) {
        hash = (hash ^ u128::from(*byte)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:032x}")
}

impl App {
    #[allow(clippy::too_many_arguments)]
    fn new(
        bundle: PathBuf,
        plugin_path: PathBuf,
        log_level: String,
        manifest: Value,
        profiles: Vec<Profile>,
        default_view: View,
        edits_path: PathBuf,
        edits: Value,
        globals: Value,
        persisted_demo: String,
        demo_override: Option<String>,
        events: mpsc::UnboundedSender<Event>,
    ) -> Self {
        let mut app = App {
            bundle,
            plugin_path,
            log_level,
            manifest,
            profiles,
            default_view,
            decks: HashMap::new(),
            globals,
            persisted_demo,
            demo_override,
            globals_generation: 0,
            mode_revision: 1,
            next_input_rev: 0,
            shell_theme: Value::Null,
            plugin: None,
            plugin_status: "stopped".to_owned(),
            plugin_boot: 0,
            stop_plugin: None,
            events,
            log: VecDeque::new(),
            next_context: 0,
            inspectors: HashMap::new(),
            inspector_context_aliases: VecDeque::new(),
            inspector_save_history: VecDeque::new(),
            inspector_global_save_history: VecDeque::new(),
            dirty_slots: VecDeque::new(),
            auth: None,
            edits_path,
            edits,
        };
        // Poisoned legacy edits are healed in memory AND on disk
        // at load: leaving the raw document in self.edits meant
        // the next unrelated edit re-persisted the poison verbatim.
        app.heal_and_persist_edits();
        app.apply_edits();
        app
    }

    /// Heal legacy keyboard settings out of the whole edits
    /// document and persist the healed document when it changed.
    /// A failed write keeps the healed copy in memory (poison
    /// still never reaches a plugin) and is logged; the next
    /// successful edit write persists the healed document whole.
    fn heal_and_persist_edits(&mut self) {
        if heal_edits(&mut self.edits) {
            if let Err(error) = self.write_edits(&self.edits.clone()) {
                self.push_log(format!(
                    "[voidglass-touch] could not persist healed edits: {error}"
                ));
            }
        }
    }

    /// Attach the pairing authority. The telemetry passphrase is
    /// write-only (M1): it lives in globals for the plugin and on
    /// disk, and is never mirrored into auth or any reveal surface.
    fn set_auth(&mut self, auth: Arc<Auth>) {
        self.auth = Some(auth);
    }

    fn deck_ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.decks.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    fn fresh_input_rev(&mut self) -> u64 {
        self.next_input_rev += 1;
        self.next_input_rev
    }

    /// The effective demo mode, normalised: only data/deaths are
    /// demo; anything else is live (off), as the plugin reads it.
    fn demo_mode(&self) -> &'static str {
        match self.globals["demo_mode"].as_str() {
            Some("data") => "data",
            Some("deaths") => "deaths",
            _ => "off",
        }
    }

    fn tombstone_gesture(&mut self, conn: u64, gesture: &str) {
        if gesture.is_empty() {
            return;
        }
        if let Some(deck) = self.decks.get_mut(&conn) {
            if !deck.finished_gestures.iter().any(|g| g == gesture) {
                deck.finished_gestures.push_back(gesture.to_owned());
                while deck.finished_gestures.len() > 128 {
                    deck.finished_gestures.pop_front();
                }
            }
        }
    }

    fn gesture_finished(&self, conn: u64, gesture: &str) -> bool {
        self.decks
            .get(&conn)
            .is_some_and(|deck| deck.finished_gestures.iter().any(|g| g == gesture))
    }

    /// (model, columns, rows, dials, device type) for a profile.
    fn shape(&self, profile: usize) -> (String, u32, u32, u32, u32) {
        let model = self.profiles[profile].model.clone();
        let (columns, rows, dials, device_type) =
            deck_of(&model).unwrap_or_else(|| self.measured(profile));
        (model, columns, rows, dials, device_type)
    }

    fn measured(&self, profile: usize) -> (u32, u32, u32, u32) {
        let profile = &self.profiles[profile];
        let mut size = (1, 1, 0);
        for page in profile.page_map.values() {
            for action in &page.actions {
                if action.controller == "Encoder" {
                    let grid = dial_grid(&profile.model);
                    size.2 = size.2.max(action.row * grid + action.column + 1);
                } else {
                    size.0 = size.0.max(action.column + 1);
                    size.1 = size.1.max(action.row + 1);
                }
            }
        }
        (size.0, size.1, size.2, 0)
    }

    fn manifest_action(&self, uuid: &str) -> Option<&Value> {
        self.manifest["Actions"]
            .as_array()?
            .iter()
            .find(|action| action["UUID"].as_str() == Some(uuid))
    }

    fn is_plugin_action(&self, uuid: &str) -> bool {
        self.manifest_action(uuid).is_some()
    }

    /// Is this slot inside the profile's deck shape? Assign/settings/
    /// swap all gate on it, so an out-of-bounds key can never create
    /// a phantom action the deck cannot show.
    fn slot_in_bounds(&self, profile: usize, controller: &str, column: u32, row: u32) -> bool {
        let (_, columns, rows, dials, _) = self.shape(profile);
        let grid = dial_grid(&self.profiles[profile].model);
        if controller == "Encoder" {
            if grid > 0 { column < grid && row * grid + column < dials }
            else { row == 0 && column < dials }
        } else {
            column < columns && row < rows
        }
    }

    /// Nothing is sent to a plugin that has not registered yet: the
    /// register handler re-registers every deck and re-appears every
    /// slot and inspector, so a press or appear during start-up is
    /// honestly dropped (the UI shows "starting"), never queued into
    /// a process that does not know the device yet.
    fn send_plugin(&self, message: &Value) {
        if self.plugin_status != "running" {
            return;
        }
        if let Some(plugin) = &self.plugin {
            let _ = plugin.send(message.to_string());
        }
    }

    /// Direct reply down one connection's socket. There is no shared
    /// broadcast channel: a snapshot, slot, flash or plugin status
    /// reaches a deck only by being sent to that deck.
    fn reply(&self, conn: u64, message: &Value) {
        if let Some(deck) = self.decks.get(&conn) {
            let _ = deck.direct.send(message.to_string());
        }
    }

    fn reply_admins(&self, message: &Value) {
        for conn in self.deck_ids() {
            if self.decks[&conn].admin {
                self.reply(conn, message);
            }
        }
    }

    fn reply_all(&self, message: &Value) {
        for conn in self.deck_ids() {
            self.reply(conn, message);
        }
    }

    fn push_log(&mut self, line: String) {
        if self.log.len() >= LOG_LINES {
            self.log.pop_front();
        }
        self.reply_admins(&json!({ "t": "log", "line": line }));
        self.log.push_back(line);
    }

    fn page_actions(&self, view: &View) -> Vec<Action> {
        self.profiles[view.profile]
            .page_map
            .get(&view.page)
            .map(|page| page.actions.clone())
            .unwrap_or_default()
    }

    fn appear(&mut self, conn: u64) {
        let Some(deck) = self.decks.get(&conn) else { return };
        let view = deck.view.clone();
        let grid = dial_grid(&self.profiles[view.profile].model);
        let mut slots = BTreeMap::new();
        for action in self.page_actions(&view) {
            self.next_context += 1;
            let input_rev = self.fresh_input_rev();
            let render_rev = if self.is_plugin_action(&action.uuid) { 0 } else { input_rev };
            let slot = Slot {
                context: format!("{:032X}", self.next_context),
                input_rev,
                render_rev,
                state: 0,
                images: HashMap::new(),
                titles: HashMap::new(),
                feedback: Map::new(),
                layout: None,
                action,
            };
            slots.insert(slot.key(grid), slot);
        }
        if let Some(deck) = self.decks.get_mut(&conn) {
            deck.slots = slots;
        }
        let keys: Vec<String> = self.decks[&conn].slots.keys().cloned().collect();
        for key in keys {
            self.will_appear(conn, &key);
        }
    }

    fn will_appear(&self, conn: u64, key: &str) {
        let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(key)) else {
            return;
        };
        if self.is_plugin_action(&slot.action.uuid) {
            self.send_plugin(&self.action_event(conn, "willAppear", slot, json!({})));
        }
    }

    fn disappear(&mut self, conn: u64) {
        let Some(deck) = self.decks.get_mut(&conn) else { return };
        let slots = std::mem::take(&mut deck.slots);
        for slot in slots.values() {
            if self.is_plugin_action(&slot.action.uuid) {
                self.send_plugin(&self.action_event(conn, "willDisappear", slot, json!({})));
            }
        }
    }

    fn action_event(&self, conn: u64, event: &str, slot: &Slot, extra: Value) -> Value {
        let device = self
            .decks
            .get(&conn)
            .map(|deck| deck.device.0.clone())
            .unwrap_or_default();
        // Dangerous actions are hold-to-confirm, always: the plugin's
        // 1.5 s hold (with its closing ring) is the single gate, as on
        // a Stream Deck. A profile/inspector setting of
        // hold_to_confirm=false must never turn eject/self-destruct
        // into a tap, so the settings the plugin sees force it true.
        let mut settings = slot.action.settings.clone();
        // Last boundary before the plugin: no legacy keyboard
        // binding ever crosses, whatever profile/edit it came from.
        strip_legacy_keyboard(&mut settings);
        if Self::dangerous(slot).is_some() {
            if !settings.is_object() { settings = json!({}); }
            settings["hold_to_confirm"] = json!(true);
        }
        let mut payload = json!({
            "settings": settings,
            "coordinates": { "column": slot.action.column, "row": slot.action.row },
            "controller": slot.action.controller,
            "state": slot.state,
            "isInMultiAction": false,
        });
        if let (Some(payload), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                payload.insert(key.clone(), value.clone());
            }
        }
        json!({
            "event": event,
            "action": slot.action.uuid,
            "context": slot.context,
            "device": device,
            "payload": payload,
        })
    }

    /// Show a new view on one deck only. Cancels only that connection's
    /// held keys; every other deck keeps its page,
    /// generation and holds untouched.
    fn show(&mut self, conn: u64, view: View) {
        if !self.decks.contains_key(&conn) {
            return;
        }
        self.cancel_held(conn);
        if let Some(deck) = self.decks.get_mut(&conn) {
            deck.generation += 1;
        }
        let old_device = self.decks[&conn].device.clone();
        self.disappear(conn);
        if let Some(deck) = self.decks.get_mut(&conn) {
            deck.view = view;
        }
        let (model, columns, rows, ..) = self.shape(self.decks[&conn].view.profile);
        let id = device_id(conn, &model);
        if old_device.0 != id {
            self.send_plugin(&json!({ "event": "deviceDidDisconnect", "device": old_device.0 }));
            if let Some(deck) = self.decks.get_mut(&conn) {
                deck.device = (id, model);
            }
            self.send_plugin(&self.device_did_connect(conn, columns, rows));
        }
        self.appear(conn);
        let snapshot = self.snapshot(conn);
        self.reply(conn, &snapshot);
    }

    fn device_did_connect(&self, conn: u64, columns: u32, rows: u32) -> Value {
        let deck = &self.decks[&conn];
        let (.., device_type) = self.shape(deck.view.profile);
        json!({
            "event": "deviceDidConnect",
            "device": deck.device.0,
            "deviceInfo": {
                "name": format!("Voidglass Touch {}", deck.device.1),
                "size": { "columns": columns, "rows": rows },
                "type": device_type,
            }
        })
    }

    fn connect_device(&self, conn: u64) {
        let (_, columns, rows, ..) = self.shape(self.decks[&conn].view.profile);
        self.send_plugin(&self.device_did_connect(conn, columns, rows));
    }

    fn registration_info(&self) -> Value {
        let devices: Vec<Value> = self
            .deck_ids()
            .iter()
            .map(|conn| {
                let deck = &self.decks[conn];
                let (_, columns, rows, _, device_type) = self.shape(deck.view.profile);
                json!({
                    "id": deck.device.0,
                    "name": format!("Voidglass Touch {}", deck.device.1),
                    "size": { "columns": columns, "rows": rows },
                    "type": device_type,
                })
            })
            .collect();
        json!({
            "application": { "platform": "windows", "version": "6.9.0", "language": "en" },
            "plugin": {
                "uuid": self.manifest["UUID"].as_str().unwrap_or("com.cloudimperiumgames.stardeck"),
                "version": self.manifest["Version"],
            },
            "devicePixelRatio": 2,
            "colors": {},
            "devices": devices,
        })
    }

    fn snapshot(&self, conn: u64) -> Value {
        let deck = &self.decks[&conn];
        let admin = deck.admin;
        let (model, columns, rows, dials, device_type) = self.shape(deck.view.profile);
        let profile = &self.profiles[deck.view.profile];
        let actions: Vec<Value> = self.manifest["Actions"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|action| {
                // Icon + plain description for the grouped action
                // picker, straight from the manifest (22 action types;
                // the exact game action is chosen in the inspector).
                let icon = action["Icon"].as_str().map(|icon| {
                    let path = if icon.contains('.') { icon.to_owned() } else { format!("{icon}.png") };
                    asset_url(&path)
                });
                json!({
                    "uuid": action["UUID"],
                    "name": action["Name"],
                    "controllers": action.get("Controllers").cloned().unwrap_or(json!(["Keypad"])),
                    "icon": icon,
                    "description": action["Tooltip"].as_str()
                        .or_else(|| action["Description"].as_str()).unwrap_or_default(),
                })
            })
            .collect();
        json!({
            "t": "snapshot",
            "name": "Voidglass Touch",
            "device": deck.device.0,
            "generation": deck.generation,
            "mode_rev": self.mode_revision,
            "profiles": self.profiles.iter().enumerate().map(|(i, p)| {
                // Deck shape per profile, so the picker can show size,
                // key/dial counts and a preview without guessing from
                // the model string client-side.
                let (_, columns, rows, dials, _) = self.shape(i);
                json!({
                "name": p.name,
                "model": p.model,
                "columns": columns, "rows": rows, "dials": dials,
                "pages": p.pages.iter().map(|id| json!({
                    "id": id,
                    "name": p.page_map.get(id).map(|page| page.name.as_str()).unwrap_or(""),
                })).collect::<Vec<_>>(),
                })
            }).collect::<Vec<_>>(),
            "view": {
                "profile": deck.view.profile,
                "page": deck.view.page,
                "folder": deck.view.parents.len(),
                "pageName": profile.page_map.get(&deck.view.page).map(|p| p.name.clone()),
            },
            "deck": {
                "model": model, "columns": columns, "rows": rows, "dials": dials, "type": device_type,
                "dialGrid": dial_grid(&model),
            },
            "actions": actions,
            "slots": deck.slots.values().map(|slot| self.slot_json(conn, slot)).collect::<Vec<_>>(),
            "globals": self.browser_globals(admin),
            "theme": self.shell_theme,
            "plugin": self.plugin_status,
            "pluginPath": if admin { self.plugin_path.display().to_string() } else { String::new() },
            // M1: admin join/reconnect revalidation for an open
            // QR panel that missed a retirement while its socket
            // was down. Epoch+revision only — never the code.
            "pair_code": if admin {
                self.auth.as_ref().map(|auth| {
                    let (epoch, revision) = auth.code_epoch_revision();
                    json!({ "epoch": epoch, "revision": revision })
                })
            } else { None },
            "info": if admin { self.registration_info() } else { json!({}) },
            "log": if admin { json!(self.log) } else { json!([]) },
        })
    }

    fn slot_json(&self, conn: u64, slot: &Slot) -> Value {
        let deck = &self.decks[&conn];
        let admin = deck.admin;
        let manifest = self.manifest_action(&slot.action.uuid);
        let profile = &self.profiles[deck.view.profile];
        let page_dir = profile
            .page_map
            .get(&deck.view.page)
            .map(|page| page.dir.as_str())
            .unwrap_or("");
        let state = slot.state;
        let profile_state = slot.action.states.get(state as usize);
        let manifest_state = manifest.and_then(|m| m["States"].get(state as usize));

        let image = slot
            .images
            .get(&state)
            .map(|image| asset_url(image))
            .or_else(|| {
                profile_state
                    .and_then(|s| s["Image"].as_str())
                    .filter(|path| !path.is_empty())
                    .map(|path| format!("/profile/{}/{page_dir}/{path}", deck.view.profile))
            })
            .or_else(|| {
                manifest_state
                    .and_then(|s| s["Image"].as_str())
                    .map(asset_url)
            });
        let show_title = profile_state
            .and_then(|s| s["ShowTitle"].as_bool())
            .or_else(|| manifest_state.and_then(|s| s["ShowTitle"].as_bool()))
            .unwrap_or(true);
        let title = slot.titles.get(&state).cloned().or_else(|| {
            profile_state
                .and_then(|s| s["Title"].as_str())
                .map(str::to_owned)
        });
        let encoder = manifest.map(|m| &m["Encoder"]);
        let layout = slot
            .layout
            .clone()
            .or_else(|| {
                encoder
                    .and_then(|e| e["layout"].as_str())
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "$X1".to_owned());
        // The binding identity, safe for LAN decks (settings are
        // withheld there): the fallback face names exactly what a
        // press would fire, so a rebind is never presented as the
        // old action while its image decodes (B01).
        let binding = binding_identity(&slot.action.settings);
        json!({
            "key": slot.key(dial_grid(&profile.model)),
            "context": slot.context,
            "input_rev": slot.input_rev,
            "render_rev": slot.render_rev,
            "binding": binding,
            "uuid": slot.action.uuid,
            "name": manifest.and_then(|m| m["Name"].as_str()).unwrap_or(&slot.action.name),
            "plugin": manifest.is_some(),
            "controller": slot.action.controller,
            "column": slot.action.column,
            "row": slot.action.row,
            "settings": if admin { slot.action.settings.clone() } else { json!({}) },
            "state": state,
            "image": image,
            "title": if show_title { title } else { None },
            "feedback": slot.feedback,
            "layout": if layout.starts_with('$') { layout } else { asset_url(&layout) },
            "icon": encoder.and_then(|e| e["Icon"].as_str()).map(asset_url),
        })
    }

    /// A slot's face changed on one deck: queue its update for that
    /// deck, and no other. Faces are rate-limited, not sent one by
    /// one: animated slots repaint ~13×/s each (~140 messages/s,
    /// ~1.6 MB/s of composited images in demo telemetry), and that
    /// flood saturated the browser and delayed inspector saves and
    /// their confirmations by seconds (25 Dec 2026). The coordinator
    /// flushes a few dirty slots every 50 ms, latest state only, so
    /// animation stays smooth (~6 fps per animated slot under full
    /// flood, immediate when quiet) while control traffic is never
    /// stuck behind dead frames.
    fn slot_changed(&mut self, conn: u64, key: &str) {
        let entry = (conn, key.to_owned());
        if !self.dirty_slots.contains(&entry) {
            self.dirty_slots.push_back(entry);
        }
    }

    /// A slot's settings changed: tell its deck now, bypassing the
    /// face rate limit, and drop any queued face update for it (this
    /// message already carries the current face).
    fn slot_changed_now(&mut self, conn: u64, key: &str) {
        self.dirty_slots.retain(|(c, k)| !(*c == conn && k == key));
        if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(key)) {
            let message = json!({
                "t": "slot",
                "generation": self.decks[&conn].generation,
                "mode_rev": self.mode_revision,
                "slot": self.slot_json(conn, slot),
            });
            self.reply(conn, &message);
        }
    }

    /// Send up to `budget` queued face updates, oldest first. A key
    /// dirtied again while queued keeps its place and sends its
    /// latest state; one dirtied after sending queues at the back, so
    /// no animated slot starves another.
    fn flush_dirty_slots(&mut self, budget: usize) {
        for _ in 0..budget {
            let Some((conn, key)) = self.dirty_slots.pop_front() else { break };
            if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                let message = json!({
                "t": "slot",
                "generation": self.decks[&conn].generation,
                "mode_rev": self.mode_revision,
                "slot": self.slot_json(conn, slot),
            });
                self.reply(conn, &message);
            }
        }
    }

    /// Which deck owns a plugin context, and at which slot key.
    /// Contexts are globally unique, so plugin and inspector messages
    /// route to exactly one deck.
    fn by_context(&self, context: &str) -> Option<(u64, String)> {
        self.decks.iter().find_map(|(conn, deck)| {
            deck.slots
                .iter()
                .find(|(_, slot)| slot.context == context)
                .map(|(key, _)| (*conn, key.clone()))
        })
    }

    fn send_inspector(&self, context: &str, message: &Value) {
        if let Some(inspector) = self.inspectors.get(context) {
            let _ = inspector.sender.send(message.to_string());
        }
    }

    /// The current inspector context for a context a panel
    /// names: itself while it is a live slot context, else
    /// the target of its rebind alias chain. Inspector routing
    /// only — plugin frames never resolve through here.
    fn resolve_inspector_context(&self, context: &str) -> String {
        let mut current = context.to_owned();
        for _ in 0..16 {
            if self.by_context(&current).is_some() {
                break;
            }
            match self.inspector_context_aliases.iter()
                .rev()
                .find(|(previous, _)| previous == &current)
            {
                Some((_, next)) if next != &current => current = next.clone(),
                _ => break,
            }
        }
        current
    }

    /// A settings rebind rotated one slot's plugin context
    /// from `previous` to `current` (round3 B1): migrate the
    /// open inspector — its admission entry and both save
    /// histories — so the panel, its replay dedupe and its
    /// in-flight save survive the rotation, record the alias
    /// for saves crossing the notice, and tell the panel to
    /// adopt the new context. The notice goes out before any
    /// acknowledgement for the save that caused the rotation
    /// (the caller acks after apply_settings returns), and
    /// acks name the current context, so the panel binds them
    /// against the identity it has just adopted. Returns
    /// whether an inspector was open on the slot.
    fn migrate_inspector_context(&mut self, previous: &str, current: &str) -> bool {
        for (context, _, _, _) in self.inspector_save_history.iter_mut() {
            if context == previous {
                *context = current.to_owned();
            }
        }
        for (context, _, _, _, _) in self.inspector_global_save_history.iter_mut() {
            if context == previous {
                *context = current.to_owned();
            }
        }
        for (_, target) in self.inspector_context_aliases.iter_mut() {
            if target == previous {
                *target = current.to_owned();
            }
        }
        self.inspector_context_aliases
            .push_back((previous.to_owned(), current.to_owned()));
        while self.inspector_context_aliases.len() > 256 {
            self.inspector_context_aliases.pop_front();
        }
        match self.inspectors.remove(previous) {
            Some(inspector) => {
                let _ = inspector.sender.send(json!({
                    "event": "voidglassContextRotated",
                    "payload": {
                        "context": current,
                        "previous_context": previous,
                    },
                }).to_string());
                self.inspectors.insert(current.to_owned(), inspector);
                true
            }
            None => false,
        }
    }

    /// True when there is no auth authority (unit tests) or the session
    /// still exists and has not expired/revoked.
    fn session_live(&self, session: Option<&str>) -> bool {
        match &self.auth {
            None => true,
            Some(auth) => session.is_some_and(|token| auth.session_valid(token)),
        }
    }

    fn settings_to_inspector(&self, conn: u64, key: &str) {
        if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(key)) {
            let message = self.action_event(conn, "didReceiveSettings", slot, json!({}));
            self.send_inspector(&slot.context.clone(), &message);
        }
    }

    /// Globals as a browser deck may see them. The telemetry
    /// passphrase never goes to a browser deck (admin or LAN): the
    /// deck UI does not need it, and a snapshot must not leak it into
    /// logs, screenshots or a paired tablet. No surface carries
    /// it back out: the inspector field is write-only (M1) and
    /// only ever learns whether one is set (passphrase_set).
    fn browser_globals(&self, admin: bool) -> Value {
        if !admin {
            // LAN decks get the demo mode and the Appearance theme
            // (colours are not secret, and the tablet surround follows
            // the deck theme); nothing else, never the passphrase. The
            // theme is an exact-key allowlist with validated values,
            // not a `theme_` prefix sweep.
            let mut globals = json!({ "demo_mode": self.globals["demo_mode"] });
            if let (Some(into), Some(theme)) = (
                globals.as_object_mut(),
                lan_theme_globals(&self.globals).as_object().cloned(),
            ) {
                into.extend(theme);
            }
            return globals;
        }
        // Recursive: a passphrase nested anywhere in the globals
        // (crafted theme_custom, say) must not reach a browser deck.
        // Unknown `theme_*` keys go too: only the exact Appearance
        // keys are theme settings, anything else sharing the prefix
        // (theme_passphrase) is not the shell's or panel's business.
        let mut globals = redacted_globals_payload(&self.globals);
        if let Some(map) = globals.as_object_mut() {
            map.remove("voidglass_globals_generation");
            map.retain(|key, _| {
                !key.starts_with("theme_")
                    || matches!(key.as_str(), "theme_source" | "theme_pinned" | "theme_custom")
                    || THEME_ROLE_KEYS.contains(&key.as_str())
            });
        }
        globals
    }

    /// Record the plugin's resolved-theme report and tell every deck
    /// (admin and LAN) when it actually changed, so shell surrounds
    /// follow Auto's ship. Null clears it (plugin gone/restarting):
    /// the shell falls back to what the globals alone resolve.
    fn set_shell_theme(&mut self, theme: Value) {
        if self.shell_theme == theme {
            return;
        }
        self.shell_theme = theme;
        self.reply_all(&json!({ "t": "theme", "theme": self.shell_theme }));
    }

    fn inspector_globals(&self) -> Value {
        let mut settings = self.browser_globals(true);
        let set = self.globals["passphrase"].as_str().is_some_and(|v| !v.is_empty());
        settings["passphrase_set"] = json!(set);
        // The generation this snapshot is truth at: the panel
        // names it on its next save so a stale queued snapshot
        // cannot apply its demo_mode/passphrase over newer truth.
        settings["voidglass_globals_generation"] = json!(self.globals_generation);
        settings
    }

    fn globals_to_inspectors(&self) {
        self.globals_to_inspectors_except(None);
    }

    /// As `globals_to_inspectors`, optionally sparing the panel that
    /// just saved: it gets its bound ack, and an echo adopting over
    /// a newer local change would briefly revert it. Every other
    /// open panel must hear the save, or it keeps a stale snapshot
    /// indefinitely and its next theme_custom-touching save wipes
    /// (or resurrects) tweaks it never saw (26 Dec 2026 audit).
    fn globals_to_inspectors_except(&self, except: Option<&str>) {
        // Redacted like browser globals, plus a set/not-set flag so
        // the inspector can show truthful masked state. Write-only
        // (M1): there is no reveal path, for admins either.
        let message = json!({ "event": "didReceiveGlobalSettings", "payload": { "settings": self.inspector_globals() } });
        for (context, inspector) in &self.inspectors {
            if except == Some(context.as_str()) {
                continue;
            }
            let _ = inspector.sender.send(message.to_string());
        }
    }

    /// The plugin's resolved-theme report is gone (it died, or is
    /// restarting): tell every open inspector, so its Current label
    /// stops naming the last ship under Auto instead of waiting
    /// truthfully for a fresh report. The shell surround is cleared
    /// the same way by set_shell_theme; the panel had no such notice
    /// and kept the stale ship indefinitely.
    fn clear_inspector_theme(&self) {
        for context in self.inspectors.keys() {
            self.send_inspector(context, &json!({
                "event": "voidglassThemeCleared", "context": context, "payload": {},
            }));
        }
    }

    /// Admins get full globals; LAN decks get demo_mode and the theme,
    /// so their (disabled) Telemetry selector shows the true mode and
    /// their surround follows the Appearance theme, and nothing else.
    fn globals_to_admins(&self) {
        for conn in self.deck_ids() {
            let globals = self.browser_globals(self.decks[&conn].admin);
            self.reply(conn, &json!({
                "t": "globals", "globals": globals, "mode_rev": self.mode_revision,
            }));
        }
    }

    /// Replace globals, persisting them beside the edits file
    /// BEFORE applying or acknowledging anything: a "Saved" ack
    /// must mean the globals survive restarting, and a failed
    /// write changes nothing in memory, tells nobody, and is
    /// refused to whoever asked. Cancels every in-flight hold on a
    /// real change: a hold begun against the old globals must
    /// never complete against the new.
    fn set_globals(&mut self, mut globals: Value) -> Result<(), String> {
        if !globals.is_object() {
            return Err("plugin-wide settings must be a JSON object".to_owned());
        }
        // Redacted surfaces omit the passphrase; omitting it must
        // never wipe the stored one. An explicit empty string clears.
        // demo_mode is shell-owned the same way: the plugin's own
        // installed-decks write is built from what it last received,
        // and must never wipe the selector's mode by omission.
        for key in ["passphrase", "demo_mode"] {
            if globals.get(key).is_none() {
                if let Some(existing) = self.globals.get(key).cloned() {
                    globals[key] = existing;
                }
            }
        }
        // Custom theme tweaks likewise survive omission: a snapshot
        // built by a panel that had not received them (or a mode
        // switch racing a Customize pick) must not wipe them. The
        // panel's reset sends an explicit null to delete them.
        match globals.get("theme_custom") {
            None => {
                if let Some(existing) = self.globals.get("theme_custom").cloned() {
                    globals["theme_custom"] = existing;
                }
            }
            Some(Value::Null) => {
                if let Some(map) = globals.as_object_mut() {
                    map.remove("theme_custom");
                }
            }
            Some(_) => {}
        }
        if let Some(map) = globals.as_object_mut() {
            map.remove("passphrase_set");
            map.remove("voidglass_globals_generation");
        }
        if serde_json::to_string(&globals).map_or(true, |text| text.len() > 65_536) {
            return Err("plugin-wide settings are too large".to_owned());
        }
        // M6: an explicit --demo override is session-only. While it
        // is in force, a save that merely echoes the effective
        // (overridden) demo_mode — every incidental save does —
        // persists the saved mode instead, via a clone, so the
        // override never reaches disk. A save carrying a different
        // valid demo_mode is an explicit change (the selector
        // showed the override, so choosing anything else is a real
        // choice): it supersedes the override and is persisted.
        // With no override, the incoming mode is the persisted one.
        // Same-mode limit: explicitly choosing the mode the
        // override already shows is indistinguishable from an
        // incidental echo (the selector is a no-op for it), so the
        // saved mode stays; to save the override's mode, choose a
        // different mode first, then choose it again.
        let incoming_demo = globals["demo_mode"].as_str()
            .filter(|mode| matches!(*mode, "data" | "deaths" | "off"))
            .map(str::to_owned);
        let (persisted_demo, demo_override) = match (&self.demo_override, &incoming_demo) {
            (Some(overridden), Some(incoming)) if incoming == overridden => {
                (self.persisted_demo.clone(), self.demo_override.clone())
            }
            (_, Some(incoming)) => (incoming.clone(), None),
            // No valid incoming mode (omitted and none effective, or
            // bogus): keep the persisted truth and any override.
            _ => (self.persisted_demo.clone(), self.demo_override.clone()),
        };
        // A bogus demo_mode (present but not data/deaths/off,
        // including non-strings) is never the truth and never
        // reaches disk or memory: it heals to the mode actually
        // in force — the override if one is, else the persisted
        // mode — while the rest of the save still applies.
        let bogus_demo = globals.get("demo_mode").is_some() && incoming_demo.is_none();
        if bogus_demo {
            globals["demo_mode"] = json!(demo_override
                .clone()
                .unwrap_or_else(|| persisted_demo.clone()));
        }
        let mut on_disk = globals.clone();
        if demo_override.is_some() || bogus_demo {
            on_disk["demo_mode"] = json!(persisted_demo);
        }
        // Persist the generation this save lands at (M01), so it
        // is monotonic across restarts; stripped from every
        // surface except the inspector stamp and this file.
        let next_generation = if globals == self.globals {
            self.globals_generation
        } else {
            self.globals_generation.wrapping_add(1)
        };
        on_disk["voidglass_globals_generation"] = json!(next_generation);
        // Persist even an unchanged save: the ack claims survival,
        // and a first-run default may not be on disk yet. The
        // demo bookkeeping commits only after the write lands, so
        // a failed write changes nothing in memory either.
        write_json_atomic(&globals_path_for(&self.edits_path), &on_disk, true)?;
        self.persisted_demo = persisted_demo;
        self.demo_override = demo_override;
        if globals == self.globals {
            return Ok(());
        }
        self.globals_generation = next_generation;
        let mode_before = self.demo_mode();
        self.globals = globals;
        if self.demo_mode() != mode_before {
            // Every effective source change advances the mode
            // revision, including returning to a mode used before:
            // inputs bound to the old revision die here (B02).
            self.mode_revision = self.mode_revision.wrapping_add(1);
        }
        // A hold begun against the old globals (e.g. demo) must never
        // complete against the new ones (the real game): cancel every
        // held key/dial (H2: a cancellation, never a synthesised
        // release that could fire a charged action).
        self.cancel_all_held();
        Ok(())
    }

    fn plugin_running(&self) -> bool {
        self.plugin.is_some() && self.plugin_status == "running"
    }

    fn on_inspector_up(
        &mut self,
        sock: u64,
        context: String,
        admin: bool,
        session: Option<String>,
        sender: mpsc::UnboundedSender<String>,
    ) {
        // Admission, all required: local-admin, a live session, a context
        // a deck is actually showing, not already admitted under a
        // different session, and under the cap. Anything else is refused
        // outright and never inserted, so its messages have zero effect.
        if !admin || !self.session_live(session.as_deref()) {
            return;
        }
        // A panel reconnecting under the context it had before
        // a settings rebind rotated it (it missed the rotation
        // notice while its socket was down) is admitted to the
        // slot's current context through the alias, and told
        // the current context below so it adopts it. Admission
        // is otherwise unchanged: local-admin, live session,
        // a context a deck is actually showing.
        let named = context;
        let context = self.resolve_inspector_context(&named);
        let rotated = context != named;
        let Some((conn, key)) = self.by_context(&context) else {
            self.push_log(format!(
                "[voidglass-touch] refused inspector for unknown context {named}"
            ));
            return;
        };
        let tell_rotation = |sender: &mpsc::UnboundedSender<String>| {
            if rotated {
                let _ = sender.send(json!({
                    "event": "voidglassContextRotated",
                    "payload": {
                        "context": context,
                        "previous_context": named,
                    },
                }).to_string());
            }
        };
        match self.inspectors.get(&context) {
            Some(existing) if existing.sock != sock
                && !(session.is_some() && existing.session == session) => {
                self.push_log(format!(
                    "[voidglass-touch] refused inspector: context {context} already has one"
                ));
                return;
            }
            Some(_) => {
                // The same socket re-registering, or the same session
                // reconnecting after its socket dropped (the inspector
                // footer said "Disconnected" and every edit silently
                // went nowhere, the tester 24 Dec): the new socket takes over
                // the context. The old socket's later close removes
                // only contexts still admitted on it, so it cannot
                // evict its replacement. No second appear, no extra
                // cap consumption.
                tell_rotation(&sender);
                self.inspectors.insert(context, Inspector { sock, session, sender });
                return;
            }
            None => {}
        }
        if self.inspectors.len() >= MAX_INSPECTORS {
            self.push_log(format!(
                "[voidglass-touch] refused inspector: {MAX_INSPECTORS} inspectors already connected"
            ));
            return;
        }
        tell_rotation(&sender);
        self.inspectors.insert(context.clone(), Inspector { sock, session, sender });
        let slot = &self.decks[&conn].slots[&key];
        self.send_plugin(&json!({
            "event": "propertyInspectorDidAppear",
            "action": slot.action.uuid, "context": context, "device": self.decks[&conn].device.0,
        }));
    }

    /// Remember a persisted inspector save for replay dedupe,
    /// bounded: at most 16 per context and 128 overall, evicting the
    /// oldest entries first. Never a wholesale clear — that would
    /// forget every recent save at once and let their replays land
    /// again over newer settings.
    fn record_inspector_save(&mut self, context: &str, id: &str, sent: Value, persisted: Value) {
        const PER_CONTEXT: usize = 16;
        const TOTAL: usize = 128;
        self.inspector_save_history.push_back(
            (context.to_owned(), id.to_owned(), sent, persisted));
        while self.inspector_save_history.iter()
            .filter(|(ctx, _, _, _)| ctx == context).count() > PER_CONTEXT
        {
            if let Some(pos) = self.inspector_save_history.iter()
                .position(|(ctx, _, _, _)| ctx == context)
            {
                self.inspector_save_history.remove(pos);
            } else {
                break;
            }
        }
        while self.inspector_save_history.len() > TOTAL {
            self.inspector_save_history.pop_front();
        }
    }

    /// Remember a persisted inspector global save for replay dedupe,
    /// with the settings history's bounds and eviction: at most 16
    /// per context and 128 overall, oldest first, never wholesale.
    fn record_inspector_global_save(
        &mut self,
        context: &str,
        id: &str,
        sent: Value,
        persisted: Value,
        passphrase: Option<u64>,
    ) {
        const PER_CONTEXT: usize = 16;
        const TOTAL: usize = 128;
        self.inspector_global_save_history.push_back((
            context.to_owned(),
            id.to_owned(),
            sent,
            persisted,
            passphrase,
        ));
        while self.inspector_global_save_history.iter()
            .filter(|(ctx, _, _, _, _)| ctx == context).count() > PER_CONTEXT
        {
            if let Some(pos) = self.inspector_global_save_history.iter()
                .position(|(ctx, _, _, _, _)| ctx == context)
            {
                self.inspector_global_save_history.remove(pos);
            } else {
                break;
            }
        }
        while self.inspector_global_save_history.len() > TOTAL {
            self.inspector_global_save_history.pop_front();
        }
    }

    /// A socket closes: every context it admitted goes with it, however
    /// many it registered. (Removing only the last-registered context
    /// leaked the rest against the cap forever.)
    fn on_inspector_down(&mut self, sock: u64, admin: bool) {
        if !admin { return; }
        let contexts: Vec<String> = self.inspectors.iter()
            .filter(|(_, inspector)| inspector.sock == sock)
            .map(|(context, _)| context.clone())
            .collect();
        for context in contexts {
            self.inspectors.remove(&context);
            if let Some((conn, key)) = self.by_context(&context) {
                let slot = &self.decks[&conn].slots[&key];
                self.send_plugin(&json!({
                    "event": "propertyInspectorDidDisappear",
                    "action": slot.action.uuid, "context": context, "device": self.decks[&conn].device.0,
                }));
            }
        }
    }

    fn on_inspector(&mut self, sock: u64, context: &str, admin: bool, session: Option<&str>, message: &Value) -> bool {
        if !admin { return false; }
        // A save sent under the context the panel had before a
        // settings rebind rotated it, crossing the rotation
        // notice, routes to the slot's current context through
        // the alias instead of being dropped; everything below
        // (admission, replay history, acknowledgements) names
        // the current context, which the panel adopts from the
        // notice queued ahead of any ack on its socket.
        let resolved = self.resolve_inspector_context(context);
        let context: &str = &resolved;
        let rewritten;
        let message = if message["context"].as_str() != Some(context) {
            rewritten = {
                let mut message = message.clone();
                message["context"] = json!(context);
                message
            };
            &rewritten
        } else {
            message
        };
        // Only an admitted context, on the socket that admitted it, with
        // the session it admitted under, still live. A cap-refused,
        // duplicate, unknown or revoked inspector has zero effect.
        let admitted = self.inspectors.get(context).is_some_and(|inspector| {
            inspector.sock == sock && inspector.session.as_deref() == session
        });
        if !admitted || !self.session_live(session) {
            return false;
        }
        let owner = self.by_context(context);
        let payload = &message["payload"];
        match message["event"].as_str().unwrap_or_default() {
            "setSettings" => {
                // Acknowledge every inspector save, saved or refused:
                // the panel may only say "Saved" once the settings are
                // persisted and applied, and a refusal must reach the
                // panel the user is looking at, not vanish. (Under the
                // demo telemetry flood a save once took seconds to land
                // while the shell still showed the previous "Saved ✓"
                // — a silent save lie, 25 Dec 2026.)
                // Replay of a save already persisted for this context
                // (same instance-bound id, same settings as sent or as
                // healed): acknowledge it again, apply it once only —
                // even if a newer save has landed since, so a stale
                // replay can never overwrite the newer settings. The
                // same id carrying different settings is not a replay
                // of anything persisted: refuse it bound to that save
                // rather than applying it over whatever is current.
                let save_id = message["voidglass_save_id"].as_str().map(str::to_owned);
                let replay = save_id.as_ref().and_then(|id| {
                    self.inspector_save_history.iter()
                        .find(|(ctx, save, _, _)| ctx == context && save == id)
                        .map(|(_, _, sent, persisted)| {
                            (payload == sent || payload == persisted)
                                .then(|| persisted.clone())
                        })
                });
                let saved = match replay {
                    Some(Some(persisted)) => Some(persisted),
                    Some(None) => None,
                    None => {
                        let applied = owner.clone().and_then(|(conn, key)| {
                            self.apply_settings(conn, &key, payload.clone(), true)
                        });
                        if let (Some(id), Some(persisted)) = (&save_id, &applied) {
                            // Recorded under the slot's current
                            // context: applying the save rotated
                            // it, and a replay names the context
                            // the panel adopted from the rotation
                            // notice (or resolves through the
                            // alias to it).
                            let current = owner.as_ref()
                                .and_then(|(conn, key)| self.decks.get(conn)
                                    .and_then(|deck| deck.slots.get(key)))
                                .map(|slot| slot.context.clone())
                                .unwrap_or_else(|| context.to_owned());
                            self.record_inspector_save(
                                &current, id, payload.clone(), persisted.clone());
                        }
                        applied
                    }
                };
                // The ack goes to the inspector entry as migrated
                // by the rotation this save caused, and names the
                // current context the panel adopted from the
                // rotation notice queued ahead of it.
                let current_context = owner.as_ref()
                    .and_then(|(conn, key)| self.decks.get(conn)
                        .and_then(|deck| deck.slots.get(key)))
                    .map(|slot| slot.context.clone())
                    .unwrap_or_else(|| context.to_owned());
                match saved {
                    // Bound to the save it answers: `settings` is as
                    // persisted (a missing binding healed to its
                    // default, so it may differ from what was sent),
                    // `sent` and `save_seq` name the save itself.
                    Some(settings) => self.send_inspector(&current_context, &json!({
                        "event": "voidglassSettingsSaved",
                        "payload": {
                            "settings": settings,
                            "sent": payload.clone(),
                            "context": current_context,
                            "kind": "settings",
                            "save_seq": message["voidglass_save_seq"].clone(),
                            "save_id": message["voidglass_save_id"].clone(),
                        },
                    })),
                    None => self.send_inspector(&current_context,
                        &settings_refused(message, "the deck could not save those settings")),
                }
            }
            "getSettings" => {
                if let Some((conn, key)) = owner {
                    self.settings_to_inspector(conn, &key);
                }
            }
            "getGlobalSettings" => self.send_inspector(
                context,
                &json!({ "event": "didReceiveGlobalSettings", "payload": { "settings": self.inspector_globals() } }),
            ),
            "setGlobalSettings" => {
                // Acknowledge every inspector global save like a
                // settings save, bound to its sequence: globals were
                // untracked, so a queued key_intro change was
                // destroyed silently by Done and a debounced colour
                // left the shell header at "Saving…" forever (25 Dec
                // 2026 re-audit). A malformed/oversize payload is
                // refused out loud, redacted, and changes nothing.
                // Replay dedupe mirrors setSettings: a save already
                // persisted for this context (same instance-bound id,
                // same globals — the passphrase-omitted retry form
                // included) is acked from history, never reapplied
                // or rebroadcast, so a stale replay arriving after a
                // newer global cannot overwrite it; the same id
                // carrying different globals, a passphrase-only
                // difference included, is refused bound instead.
                let save_id = message["voidglass_save_id"].as_str().map(str::to_owned);
                let replay = save_id.as_ref().and_then(|id| {
                    self.inspector_global_save_history.iter()
                        .find(|(ctx, save, _, _, _)| ctx == context && save == id)
                        .map(|(_, _, sent, persisted, passphrase)| {
                            let comparable = comparable_globals(payload);
                            let same_globals = comparable == comparable_globals(sent)
                                || comparable == comparable_globals(persisted);
                            // Omitting the passphrase is the retry
                            // form of a save that carried one; a
                            // passphrase present must be the same
                            // one, by fingerprint.
                            let same_passphrase = match passphrase_fingerprint(payload) {
                                None => true,
                                Some(fingerprint) => *passphrase == Some(fingerprint),
                            };
                            (same_globals && same_passphrase)
                                .then(|| persisted.clone())
                        })
                });
                match replay {
                    Some(Some(persisted)) => self.send_inspector(context, &json!({
                        "event": "voidglassGlobalsSaved",
                        "payload": {
                            "settings": persisted,
                            "sent": redacted_globals_payload(payload),
                            "context": message["context"].clone(),
                            "kind": "globals",
                            "save_seq": message["voidglass_save_seq"].clone(),
                            "save_id": message["voidglass_save_id"].clone(),
                        },
                    })),
                    Some(None) => self.send_inspector(context,
                        &globals_refused(message,
                            "the deck could not save those plugin-wide settings",
                            Some(self.inspector_globals()))),
                    None if payload.is_object()
                        && serde_json::to_string(payload)
                            .map_or(false, |text| text.len() <= 65_536) =>
                    {
                        // Generation binding: a snapshot built
                        // against an older globals generation (a
                        // queued save flushing on reconnect after
                        // Demo or the passphrase changed elsewhere)
                        // must not apply its demo_mode/passphrase
                        // over the newer truth. Strip those two and
                        // apply the rest; set_globals merge-preserves
                        // the current values, and the ack carries
                        // them back so the panel adopts the truth.
                        // No generation named (an older panel) keeps
                        // the previous behaviour.
                        let mut effective = payload.clone();
                        let mut stripped = false;
                        // M2: a stale-stamped passphrase whose
                        // fingerprint already matches the stored
                        // one is the panel's own sent write that
                        // landed (ack lost, incidental save after
                        // it), not an external rotation it would
                        // overwrite. It is removed as a no-op but
                        // not flagged stripped, so the ack can
                        // truthfully say Saved; a fingerprint
                        // mismatch is the external rotation and
                        // stays stripped/Not saved. The value
                        // itself never echoes anywhere.
                        let own_passphrase_landed =
                            passphrase_fingerprint(payload).is_some()
                                && passphrase_fingerprint(payload)
                                    == passphrase_fingerprint(&json!({
                                        "passphrase": self.globals
                                            .get("passphrase")
                                            .cloned()
                                            .unwrap_or(Value::Null),
                                    }));
                        if message["voidglass_globals_generation"].as_u64()
                            .is_some_and(|generation| generation != self.globals_generation)
                        {
                            if let Some(map) = effective.as_object_mut() {
                                let demo_stripped =
                                    map.remove("demo_mode").is_some();
                                let passphrase_stripped =
                                    map.remove("passphrase").is_some()
                                        && !own_passphrase_landed;
                                stripped = demo_stripped || passphrase_stripped;
                            }
                        }
                        // Persisted before acked: set_globals writes
                        // the globals file first, so a failed write
                        // is a bound refusal, never a Saved lie.
                        if let Err(error) = self.set_globals(effective.clone()) {
                            self.push_log(format!(
                                "[voidglass-touch] could not persist plugin-wide settings: {error}"
                            ));
                            self.send_inspector(context,
                                &globals_refused(message,
                                    "the deck could not save those plugin-wide settings",
                                    Some(self.inspector_globals())));
                            return true;
                        }
                        self.send_plugin(&json!({
                            "event": "didReceiveGlobalSettings", "payload": { "settings": self.globals },
                        }));
                        self.globals_to_admins();
                        self.globals_to_inspectors_except(Some(context));
                        // `sent` names the save, redacted like every
                        // other inspector surface: the passphrase never
                        // echoes back, even to the panel that sent it.
                        let sent = redacted_globals_payload(&effective);
                        let persisted = self.inspector_globals();
                        if let Some(id) = &save_id {
                            self.record_inspector_global_save(
                                context,
                                id,
                                sent.clone(),
                                persisted.clone(),
                                // Record the sent fingerprint when
                                // it was not stripped (own-landed
                                // no-op included), so an exact
                                // replay after a lost ack acks from
                                // history instead of refusing; a
                                // stripped external rotation records
                                // none, so its replay refuses.
                                if stripped && !own_passphrase_landed {
                                    passphrase_fingerprint(&effective)
                                } else {
                                    passphrase_fingerprint(payload)
                                        .or_else(|| passphrase_fingerprint(&effective))
                                },
                            );
                        }
                        self.send_inspector(context, &json!({
                            "event": "voidglassGlobalsSaved",
                            "payload": {
                                "settings": persisted,
                                "sent": sent,
                                "context": message["context"].clone(),
                                "kind": "globals",
                                "save_seq": message["voidglass_save_seq"].clone(),
                                "save_id": message["voidglass_save_id"].clone(),
                                // The panel must not claim Saved for
                                // a demo/passphrase change stripped
                                // as stale (generation binding).
                                "voidglass_stripped": stripped,
                            },
                        }));
                    }
                    None => self.send_inspector(context,
                        &globals_refused(message,
                            "the deck could not save those plugin-wide settings",
                            Some(self.inspector_globals()))),
                }
            }
            "sendToPlugin" => {
                let action = owner
                    .and_then(|(conn, key)| self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)))
                    .map(|slot| slot.action.uuid.clone())
                    .unwrap_or_default();
                self.send_plugin(&json!({
                    "event": "sendToPlugin", "action": action, "context": context, "payload": payload,
                }));
            }
            "logMessage" => {
                let line = payload["message"].as_str().unwrap_or_default().to_owned();
                self.push_log(format!("[inspector] {line}"));
            }
            "openUrl" => {
                let url = payload["url"].as_str().unwrap_or_default().to_owned();
                self.push_log(format!("[voidglass-touch] the inspector asked to open {url}"));
            }
            _ => {}
        }
        true
    }

    /// Cancel every held key/dial on one deck so a hold can never
    /// stick across its page change, disconnect or a plugin restart.
    /// Cancellation is distinct from a genuine release (H2): it
    /// sends the plugin a sendToPlugin cancel_press, never a
    /// synthesised keyUp/dialUp — a keyUp is the user's finger
    /// lifting and fires charged WhileHeld actions, so synthesising
    /// one here would fire the very action being cancelled. Only
    /// the genuine browser key/dial release sends keyUp/dialUp.
    fn cancel_held(&mut self, conn: u64) {
        // Clone, not drain: cancel_one removes each key as it sends,
        // so a key is only ever cancelled once.
        let keys: Vec<String> = match self.decks.get(&conn) {
            Some(deck) => deck.held.keys().cloned().collect(),
            None => return,
        };
        for key in keys {
            self.cancel_one(conn, &key);
        }
    }

    /// Cancel one held key/dial (settings/assign/swap under a hold,
    /// or one of cancel_held's keys): sendToPlugin cancel_press
    /// naming the slot's context, per the plugin's H2 contract.
    fn cancel_one(&mut self, conn: u64, key: &str) {
        let held = self
            .decks
            .get_mut(&conn)
            .and_then(|deck| deck.held.remove(key));
        let Some(held) = held else {
            return;
        };
        self.tombstone_gesture(conn, &held.gesture);
        if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(key)) {
            self.send_plugin(&json!({
                "event": "sendToPlugin",
                "action": slot.action.uuid,
                "context": slot.context,
                "payload": { "cancel_press": slot.context, "gesture": held.gesture },
            }));
        }
    }

    /// B04: cancel touchscreen holds whose still-down evidence
    /// has stopped, well before any hold threshold. Called on
    /// the coordinator tick; cancellation is distinct from a
    /// release and the gesture is tombstoned, so delayed or
    /// replayed traffic after a silent Wi-Fi loss revives nothing.
    fn expire_held(&mut self, now: Instant) {
        // Session loss (revoke/expiry) cancels every held press
        // on that deck promptly (H2): cancellation only, never
        // an ordinary release that could fire a charged action,
        // and before any queued release can be drained as one.
        let dead: Vec<u64> = self
            .decks
            .iter()
            .filter(|(_, deck)| {
                !deck.held.is_empty() && !self.session_live(Some(&deck.session))
            })
            .map(|(conn, _)| *conn)
            .collect();
        for conn in dead {
            self.cancel_held(conn);
        }
        let expired: Vec<(u64, String)> = self
            .decks
            .iter()
            .flat_map(|(conn, deck)| {
                deck.held
                    .iter()
                    .filter(move |(_, held)| {
                        now.duration_since(held.last_evidence) > STILL_DOWN_MAX_AGE
                    })
                    .map(move |(key, _)| (*conn, key.clone()))
            })
            .collect();
        for (conn, key) in expired {
            self.cancel_one(conn, &key);
        }
    }

    /// Cancel every held key/dial on every deck (globals change,
    /// plugin restart): one sendToPlugin cancel_all_presses, which
    /// the plugin treats as cancelling all in-flight holds without
    /// firing any. Sent only when something is actually held, with
    /// a held slot as the envelope; the shell's held bookkeeping is
    /// cleared either way, so a later physical release sends no
    /// second message for a press already cancelled.
    fn cancel_all_held(&mut self) {
        let mut envelope = None;
        for conn in self.deck_ids() {
            let gestures: Vec<String> = match self.decks.get_mut(&conn) {
                Some(deck) => {
                    if envelope.is_none() {
                        envelope = deck.held.keys().next()
                            .and_then(|key| deck.slots.get(key))
                            .map(|slot| (slot.action.uuid.clone(), slot.context.clone()));
                    }
                    deck.held.drain().map(|(_, held)| held.gesture).collect()
                }
                None => Vec::new(),
            };
            for gesture in gestures {
                self.tombstone_gesture(conn, &gesture);
            }
        }
        if let Some((action, context)) = envelope {
            self.send_plugin(&json!({
                "event": "sendToPlugin",
                "action": action,
                "context": context,
                "payload": { "cancel_all_presses": true },
            }));
        }
    }

    /// Decks currently showing this exact profile page and slot key.
    fn decks_showing(&self, profile: usize, page: &str, key: &str) -> Vec<u64> {
        self.deck_ids()
            .into_iter()
            .filter(|conn| {
                let deck = &self.decks[conn];
                deck.view.profile == profile && deck.view.page == page && deck.slots.contains_key(key)
            })
            .collect()
    }

    /// New settings for a slot, from whichever deck, inspector or the
    /// plugin itself named it. Stored once against the profile page,
    /// then propagated to every deck showing that same slot: its copy
    /// updates, its plugin instance is told, its inspector is told,
    /// and any hold on that slot is cancelled — the thing being held
    /// no longer exists as shown.
    /// `notify_origin` is false when the plugin itself set them, so
    /// its own instance is not echoed back at itself.
    fn apply_settings(&mut self, origin: u64, key: &str, settings: Value, notify_origin: bool) -> Option<Value> {
        self.apply_settings_bound(origin, key, settings, notify_origin, None)
    }

    fn apply_settings_bound(
        &mut self,
        origin: u64,
        key: &str,
        settings: Value,
        notify_origin: bool,
        op: Option<&Value>,
    ) -> Option<Value> {
        // Malformed settings (non-object, or absurdly large) are
        // refused whoever sent them — browser, inspector or plugin —
        // never recorded into the edits file or handed to the plugin.
        if !settings.is_object()
            || serde_json::to_string(&settings).map_or(true, |text| text.len() > 65_536)
        {
            match op {
                Some(message) => self.refuse_op(origin, message,
                    "settings must be a JSON object of at most 64 KiB — not changed"),
                None => self.reply(origin, &json!({ "t": "refused",
                    "why": "settings must be a JSON object of at most 64 KiB — not changed" })),
            }
            return None;
        }
        let Some(deck) = self.decks.get(&origin) else { return None };
        let Some(slot) = deck.slots.get(key) else { return None };
        let (profile, page) = (deck.view.profile, deck.view.page.clone());
        let (controller, column, row, uuid) = (
            slot.action.controller.clone(),
            slot.action.column,
            slot.action.row,
            slot.action.uuid.clone(),
        );
        // A save that arrives without the required binding (an edit
        // made before seeding, a JSON-tab edit) heals to the default
        // instead of persisting a permanently blank/Unknown face.
        let healed = healed_settings(&uuid, &settings);
        let was_healed = healed != settings;
        let settings = healed;
        let mut edit = json!({ "uuid": uuid, "settings": settings });
        if let Some(slot) = self.decks.get(&origin).and_then(|deck| deck.slots.get(key)) {
            edit["name"] = json!(slot.action.name);
            edit["states"] = json!(slot.action.states);
        }
        // Persist first: if the edits file cannot be written, nothing
        // in memory changes either, and the origin is told — never a
        // settings change that silently evaporates on restart.
        if let Err(error) = self.record_many(profile, &page, &[(key, edit)]) {
            match op {
                Some(message) => self.refuse_op(origin, message,
                    &format!("could not save edits — settings not changed ({error})")),
                None => self.reply(origin, &json!({ "t": "refused",
                    "why": format!("could not save edits — settings not changed ({error})") })),
            }
            self.push_log(format!("[voidglass-touch] cannot save edits: {error}"));
            return None;
        }
        if let Some(page) = self.profiles[profile].page_map.get_mut(&page) {
            if let Some(action) = page.actions.iter_mut().find(|a| {
                a.controller == controller && a.column == column && a.row == row
            }) {
                action.settings = settings.clone();
                action.uuid = uuid;
            }
        }
        for conn in self.decks_showing(profile, &page, key) {
            // Identical settings are not a rebind: the face the
            // plugin rendered is bound to these very settings,
            // so nothing rotates, clears or bumps — only a
            // healed binding the panel has not seen echoes.
            let unchanged = self.decks.get(&conn)
                .and_then(|deck| deck.slots.get(key))
                .is_some_and(|slot| slot.action.settings == settings);
            if unchanged {
                if was_healed {
                    self.settings_to_inspector(conn, key);
                }
                continue;
            }
            // A held key is cancelled under its old settings first, as on
            // assign/view-change: the hold must not ride across onto
            // settings the user never pressed.
            self.cancel_one(conn, key);
            let input_rev = self.fresh_input_rev();
            if let Some(deck) = self.decks.get_mut(&conn) {
                // The displayed binding changed under this deck:
                // bump its generation and the slot's input
                // revision. No generation message goes out ahead
                // of the slot (B01): the slot message below
                // publishes generation, mode revision, input
                // revision, binding and face together, and the
                // client withholds presses until that face is
                // presented.
                deck.generation += 1;
            }
            // Rotate the plugin context (round3 B1): the old
            // instance disappears and a fresh one appears with
            // the new settings, so a frame the plugin rendered
            // for the old settings — generated before the
            // rebind, delivered after it — names the old
            // context, finds no slot, and is ignored instead of
            // being stamped with the new input_rev and presented
            // as the new binding's face (a late Lights frame
            // over an Eject fallback). didReceiveSettings on
            // the same context could never prove which settings
            // a crossing frame was rendered for. The open
            // inspector migrates to the new context (entry,
            // histories, alias, rotation notice) so the panel
            // and its in-flight save survive; the plugin is
            // told the inspector is present on the new instance
            // after willAppear, as on a fresh placement.
            let old = self.decks.get_mut(&conn)
                .and_then(|deck| deck.slots.remove(key));
            if let Some(mut slot) = old {
                let plugin_action = self.is_plugin_action(&slot.action.uuid);
                let previous_context = slot.context.clone();
                if plugin_action {
                    self.send_plugin(&self.action_event(
                        conn, "willDisappear", &slot, json!({})));
                }
                slot.action.settings = settings.clone();
                slot.input_rev = input_rev;
                // The retained face is the old binding's
                // (round3 B1): clear it until the plugin
                // re-renders for the new context, and keep
                // render_rev at the revision that face was
                // rendered for, so the slot message below can
                // never present the old image/title/feedback
                // as the new binding's face.
                slot.images.clear();
                slot.titles.clear();
                slot.feedback.clear();
                slot.layout = None;
                slot.state = 0;
                if plugin_action {
                    self.next_context += 1;
                    slot.context = format!("{:032X}", self.next_context);
                } else {
                    // Host-rendered: the fallback is the face,
                    // rendered for this revision by definition.
                    slot.render_rev = input_rev;
                }
                let current_context = slot.context.clone();
                let uuid = slot.action.uuid.clone();
                if let Some(deck) = self.decks.get_mut(&conn) {
                    deck.slots.insert(key.to_owned(), slot);
                }
                if plugin_action {
                    let inspector_open = self.migrate_inspector_context(
                        &previous_context, &current_context);
                    // willAppear carries the new settings even
                    // when the plugin itself originated the
                    // change: its old instance is gone, so the
                    // new one must be told what it now is.
                    self.will_appear(conn, key);
                    if inspector_open {
                        self.send_plugin(&json!({
                            "event": "propertyInspectorDidAppear",
                            "action": uuid, "context": current_context,
                            "device": self.decks[&conn].device.0,
                        }));
                    }
                }
            }
            // No echo back to the inspector that just saved, as in
            // the Elgato app: it already shows what it sent, and the
            // echo of an earlier save arriving after a newer change
            // reverted that change in the panel (and then on disk).
            // Other decks' inspectors, plugin-originated settings,
            // and a healed binding the panel has not seen do echo.
            if conn != origin || !notify_origin || was_healed {
                self.settings_to_inspector(conn, key);
            }
            self.slot_changed_now(conn, key);
        }
        Some(settings)
    }

    #[cfg(test)]
    fn on_plugin(&mut self, text: &str) {
        let boot = self.plugin_boot;
        self.on_plugin_boot(boot, text);
    }

    fn on_plugin_boot(&mut self, boot: u64, text: &str) {
        if boot != self.plugin_boot {
            return; // stale process: its register/down/messages lie about now
        }
        let Ok(message) = serde_json::from_str::<Value>(text) else {
            self.push_log(format!("[voidglass-touch] unreadable message from the plugin: {text}"));
            return;
        };
        let event = message["event"].as_str().unwrap_or_default();
        let context = message["context"].as_str().unwrap_or_default();
        let payload = &message["payload"];
        let owner = self.by_context(context);
        match event {
            "registerPlugin" => {
                self.plugin_status = "running".to_owned();
                self.reply_all(&json!({ "t": "plugin", "status": self.plugin_status }));
                // A fresh plugin process knows no devices: re-register
                // every deck and re-appear every slot it is showing.
                for conn in self.deck_ids() {
                    self.connect_device(conn);
                    let keys: Vec<String> = self.decks[&conn].slots.keys().cloned().collect();
                    for key in keys {
                        self.will_appear(conn, &key);
                    }
                }
                let inspectors: Vec<String> = self.inspectors.keys().cloned().collect();
                for context in inspectors {
                    if let Some((conn, key)) = self.by_context(&context) {
                        let slot = &self.decks[&conn].slots[&key];
                        self.send_plugin(&json!({
                            "event": "propertyInspectorDidAppear",
                            "action": slot.action.uuid, "context": context,
                            "device": self.decks[&conn].device.0,
                        }));
                    }
                }
                // The previous process's theme report is stale until
                // this one reports; then register the virtual
                // inspector whose payloads carry the resolved theme
                // to the shell surround (Auto's manufacturer is only
                // known to the plugin, and it only reports it there).
                self.set_shell_theme(Value::Null);
                self.clear_inspector_theme();
                let action = self.manifest["Actions"][0]["UUID"]
                    .as_str()
                    .unwrap_or("com.cloudimperiumgames.stardeck.trigger")
                    .to_owned();
                let device = self
                    .deck_ids()
                    .first()
                    .map(|conn| self.decks[conn].device.0.clone())
                    .unwrap_or_default();
                self.send_plugin(&json!({
                    "event": "propertyInspectorDidAppear",
                    "action": action, "context": SHELL_THEME_CONTEXT,
                    "device": device,
                }));
            }
            "setImage" | "setTitle" => {
                let Some((conn, key)) = owner else { return };
                let Some(slot) = self.decks.get_mut(&conn).and_then(|deck| deck.slots.get_mut(&key)) else { return };
                let state = payload["state"]
                    .as_u64()
                    .map_or(slot.state, |s| s as u32);
                let field = if event == "setImage" { "image" } else { "title" };
                let map = if event == "setImage" {
                    &mut slot.images
                } else {
                    &mut slot.titles
                };
                match payload[field].as_str().filter(|v| !v.is_empty() || field == "title") {
                    Some(value) => {
                        map.insert(state, value.to_owned());
                    }
                    None => {
                        map.remove(&state);
                    }
                }
                slot.render_rev = slot.input_rev;
                self.slot_changed(conn, &key);
            }
            "setState" => {
                let Some((conn, key)) = owner else { return };
                if let Some(slot) = self.decks.get_mut(&conn).and_then(|deck| deck.slots.get_mut(&key)) {
                    slot.state = payload["state"].as_u64().unwrap_or(0) as u32;
                    slot.render_rev = slot.input_rev;
                }
                self.slot_changed(conn, &key);
            }
            "setFeedback" => {
                let Some((conn, key)) = owner else { return };
                if let (Some(slot), Some(values)) = (
                    self.decks.get_mut(&conn).and_then(|deck| deck.slots.get_mut(&key)),
                    payload.as_object(),
                ) {
                    for (item, value) in values {
                        slot.feedback.insert(item.clone(), value.clone());
                    }
                    slot.render_rev = slot.input_rev;
                }
                self.slot_changed(conn, &key);
            }
            "setFeedbackLayout" => {
                let Some((conn, key)) = owner else { return };
                if let Some(slot) = self.decks.get_mut(&conn).and_then(|deck| deck.slots.get_mut(&key)) {
                    slot.layout = payload["layout"].as_str().map(str::to_owned);
                    slot.feedback.clear();
                    slot.render_rev = slot.input_rev;
                }
                self.slot_changed(conn, &key);
            }
            "showOk" | "showAlert" => {
                if let Some((conn, key)) = owner {
                    self.reply(conn, &json!({
                        "t": "flash", "key": key, "kind": if event == "showOk" { "ok" } else { "alert" },
                    }));
                }
            }
            "setSettings" => {
                let Some((conn, key)) = owner else { return };
                let _ = self.apply_settings(conn, &key, payload.clone(), false);
            }
            "sendToPropertyInspector" => {
                // Every inspector payload carries the resolved theme;
                // keep the shell surround on it (admin and LAN), then
                // forward to the real inspector it was addressed to.
                // The virtual shell-theme inspector has no real panel,
                // so its payloads go no further than the theme.
                if let Some(theme) = sanitized_shell_theme(payload) {
                    self.set_shell_theme(theme);
                }
                if context != SHELL_THEME_CONTEXT {
                    let action = message["action"].clone();
                    self.send_inspector(context, &json!({
                        "event": "sendToPropertyInspector", "action": action, "context": context, "payload": payload,
                    }));
                }
            }
            "getSettings" => {
                if let Some((conn, key)) = owner {
                    if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                        self.send_plugin(&self.action_event(conn, "didReceiveSettings", slot, json!({})));
                    }
                }
            }
            "setGlobalSettings" => {
                // The plugin's own write (installed_decks): persist
                // like every other global change. On failure keep
                // the old globals everywhere and log it — echoing
                // the old globals back would make the plugin
                // re-record and retry in a loop while the disk is
                // unwritable.
                // Merge over current globals: the plugin only ever
                // adds installed_decks to what it last received, so
                // a write built before it received the full globals
                // must not wipe key_intro/theme by omission. The
                // inspector and shell send full snapshots, where an
                // omitted key is a deletion; the plugin does not.
                let merged = match payload.as_object() {
                    Some(changes) => {
                        let mut globals = self.globals.clone();
                        for (name, value) in changes {
                            // demo_mode and the passphrase are
                            // shell-owned: the plugin's write carries
                            // the full globals it last saw, so a
                            // write built before a selector change
                            // must not overwrite the mode now in
                            // force (shell says Demo, plugin live —
                            // the 26 Dec 2026 leak class). The
                            // plugin only ever adds installed_decks.
                            if matches!(name.as_str(), "demo_mode" | "passphrase") {
                                continue;
                            }
                            globals[name] = value.clone();
                        }
                        globals
                    }
                    None => payload.clone(),
                };
                match self.set_globals(merged) {
                    Ok(()) => {
                        self.globals_to_inspectors();
                        self.globals_to_admins();
                    }
                    Err(error) => self.push_log(format!(
                        "[voidglass-touch] could not persist plugin-wide settings from the plugin: {error}"
                    )),
                }
            }
            "getGlobalSettings" => {
                self.send_plugin(&json!({
                    "event": "didReceiveGlobalSettings",
                    "payload": { "settings": self.globals },
                }));
            }
            "logMessage" => {
                let line = payload["message"].as_str().unwrap_or_default().to_owned();
                self.push_log(line);
            }
            "switchToProfile" => {
                // The outbound message names its device (verified in
                // sd-protocol): only that deck switches. An unknown
                // device is ignored, never applied to everyone.
                let device = message["device"].as_str().unwrap_or_default();
                let wanted = payload["profile"].as_str().unwrap_or_default();
                let wanted = wanted.trim_start_matches("profiles/");
                let page = payload["page"].as_u64().unwrap_or(0) as usize;
                let Some(conn) = self
                    .deck_ids()
                    .into_iter()
                    .find(|conn| self.decks[conn].device.0 == device)
                else {
                    self.push_log(format!(
                        "[voidglass-touch] the plugin switched unknown device `{device}` to `{wanted}`; ignored"
                    ));
                    return;
                };
                self.push_log(format!(
                    "[voidglass-touch] the plugin switched deck {conn} to `{wanted}`, page {page}"
                ));
                match self.profiles.iter().position(|p| p.name == wanted) {
                    Some(index) => match self.profiles[index].pages.get(page).cloned() {
                        Some(id) => self.show(conn, View {
                            profile: index,
                            page: id,
                            parents: Vec::new(),
                        }),
                        None => {
                            self.reply(conn, &json!({
                                "t": "refused",
                                "why": format!("the plugin asked for page {page} of `{wanted}`, which does not exist — not switching"),
                            }));
                            self.push_log(format!(
                                "[voidglass-touch] unknown page {page} of `{wanted}` for deck {conn}; not switching"
                            ));
                        }
                    },
                    None => {
                        self.reply(conn, &json!({
                            "t": "refused",
                            "why": format!("the plugin asked for unknown profile `{wanted}` — not switching"),
                        }));
                        self.push_log(format!(
                            "[voidglass-touch] unknown profile `{wanted}` for deck {conn}; not switching"
                        ));
                    }
                }
            }
            "openUrl" => {
                let url = payload["url"].as_str().unwrap_or_default().to_owned();
                self.push_log(format!("[voidglass-touch] the plugin asked to open {url}"));
            }
            _ => {}
        }
    }

    fn dangerous(slot: &Slot) -> Option<&'static str> {
        let settings = slot.action.settings.to_string();
        DANGEROUS.iter().copied().find(|id| settings.contains(id))
    }

    /// The resulting binding at one slot, for a bound operation
    /// receipt (H03): key, uuid, binding identity, settings and
    /// input revision as persisted/shown after the operation.
    fn binding_json(&self, conn: u64, key: &str) -> Value {
        match self.decks.get(&conn).and_then(|deck| deck.slots.get(key)) {
            Some(slot) => {
                let binding = binding_identity(&slot.action.settings);
                json!({
                "key": key,
                "uuid": slot.action.uuid,
                "binding": binding,
                "settings": slot.action.settings,
                "input_rev": slot.input_rev,
                "context": slot.context,
                })
            }
            None => json!({
                "key": key, "uuid": "", "binding": "",
                "settings": {}, "input_rev": Value::Null, "context": "",
            }),
        }
    }

    /// A refusal bound to the edit operation that caused it
    /// (H03): the client settles exactly that save, and no other.
    fn refuse_op(&self, conn: u64, message: &Value, why: &str) {
        let mut refused = json!({ "t": "refused", "why": why });
        if let Some(op_id) = message["op_id"].as_str().filter(|id| !id.is_empty()) {
            refused["op_id"] = json!(op_id);
            refused["kind"] = message["t"].clone();
            if message["view"].is_object() {
                refused["view"] = message["view"].clone();
            }
        }
        self.reply(conn, &refused);
    }

    fn on_browser(&mut self, conn: u64, session: &str, _admin: bool, message: &Value) {
        // The deck is the authority for this connection: it must exist,
        // belong to this session, and its admin flag (minted at join
        // from the pairing) decides what it may do.
        let Some(deck) = self.decks.get(&conn) else {
            return;
        };
        if deck.session != session {
            return;
        }
        let admin = deck.admin;
        let generation = deck.generation;
        let kind = message["t"].as_str().unwrap_or_default();
        let key = message["key"].as_str().unwrap_or_default().to_owned();
        let gesture = message["gesture"].as_str().unwrap_or_default().to_owned();
        // A genuine release names the exact gesture that went
        // down; anything else is not a release of that hold.
        let is_release = matches!(kind, "key" | "dial")
            && !message["down"].as_bool().unwrap_or(false)
            && deck.held.get(&key).is_some_and(|held| held.gesture == gesture);
        // Distinct cancellation (H01): blur/hide/capture loss/
        // swipe/edit/page/modal retirements arrive as their own
        // message and route to cancel_one — never an ordinary
        // release, which would fire a charged action. Undoing is
        // allowed even if the session just died. The gesture is
        // tombstoned either way, so a delayed down naming it can
        // never revive the press.
        if kind == "cancel" {
            let held_matches = self.decks.get(&conn)
                .and_then(|deck| deck.held.get(&key))
                .is_some_and(|held| held.gesture == gesture);
            if held_matches {
                self.cancel_one(conn, &key);
            } else {
                self.tombstone_gesture(conn, &gesture);
            }
            return;
        }
        // Coordinator-side session re-check: a message queued in
        // the inbox before a revoke/expiry must die here, not
        // fire after it (H2). Session authority is removed
        // before the revoke is acknowledged, so nothing queued
        // behind it retains dispatch authority. In particular a
        // queued ordinary release is NOT undoing: it can fire a
        // charged action, so session loss converts it to the
        // distinct cancellation and it never reaches the plugin
        // as keyUp/dialUp.
        if !self.session_live(Some(session)) {
            if is_release {
                self.cancel_one(conn, &key);
            }
            return;
        }
        if kind == "ping" {
            // Heartbeat carrying fresh mode state, so a deck whose
            // mode is unknown (timeout/lost reply) can recover on
            // matching truth instead of guessing (B02).
            self.reply(conn, &json!({
                "t": "pong",
                "demo_mode": self.demo_mode(),
                "mode_rev": self.mode_revision,
                "generation": generation,
            }));
            return;
        }
        // Positive still-down evidence for the exact held
        // gesture (B3/B04), forwarded to the plugin as defence
        // in depth.
        //
        // Shell protocol (for the shell builder): while a
        // gesture is continuously down, send about every
        // 200 ms
        //   {t:"still", key, gesture, seq, held_ms}
        // where seq is a per-gesture strictly increasing
        // integer starting at 1 and held_ms is the shell's
        // monotonic milliseconds from sending the down to
        // generating this beat. Once the gesture has been
        // continuously held past the hold interval (first beat
        // tick with held_ms >= 1600 is a good choice; the
        // plugin threshold is 1500), send exactly one distinct
        // final contact decision
        //   {t:"still_final", key, gesture, seq, held_ms}
        // generated only if the finger is still down at that
        // moment, then keep sending ordinary beats with
        // continuing seq if the gesture stays down (charged
        // holds still need evidence). Stop all beats on lift
        // or cancellation; never generate a beat or final
        // after the lift. A legacy {t:"still", key, gesture}
        // without seq/held_ms still refreshes evidence but can
        // never complete a destructive hold.
        //
        // The host validates the generation evidence (strictly
        // sequenced, monotonic held_ms, no generation or
        // arrival gap past expiry, held_ms not impossibly in
        // the future) and forwards it to the plugin, which
        // completes a hold only on a decision generated after
        // the interval. A delayed beat generated before the
        // threshold therefore cannot complete an early lift,
        // and a duplicate final is consumed once.
        if kind == "still" || kind == "still_final" {
            let final_decision = kind == "still_final";
            let seq = message["seq"].as_u64();
            let held_ms = message["held_ms"].as_u64();
            // Generation evidence is both numbers or neither;
            // a final decision without it is not a decision.
            if seq.is_some() != held_ms.is_some()
                || (final_decision && seq.is_none())
                || seq == Some(0)
            {
                return;
            }
            let slot_rev = self.decks.get(&conn)
                .and_then(|deck| deck.slots.get(&key))
                .map(|slot| slot.input_rev);
            let now = Instant::now();
            let expired = self.decks.get(&conn)
                .and_then(|deck| deck.held.get(&key))
                .is_some_and(|held| held.gesture == gesture
                    && now.duration_since(held.last_evidence) > STILL_DOWN_MAX_AGE);
            if expired {
                self.cancel_one(conn, &key);
                return;
            }
            // Duplicate, replayed, regressed or impossibly
            // future generation evidence is ignored entirely:
            // no refresh, no forward, no completion.
            if let (Some(seq), Some(held_ms)) = (seq, held_ms) {
                let invalid = self.decks.get(&conn)
                    .and_then(|deck| deck.held.get(&key))
                    .is_some_and(|held| held.gesture == gesture
                        && (seq <= held.last_seq
                            || held_ms < held.last_held_ms
                            || held_ms
                                > now.duration_since(held.down_at).as_millis() as u64
                                    + 2_000));
                if invalid {
                    return;
                }
                // Generation gap past expiry: contact evidence
                // stopped in shell time; cancel, never complete.
                let generation_gap = self.decks.get(&conn)
                    .and_then(|deck| deck.held.get(&key))
                    .is_some_and(|held| held.gesture == gesture
                        && held.last_held_ms > 0
                        && held_ms - held.last_held_ms
                            > STILL_DOWN_MAX_AGE.as_millis() as u64);
                if generation_gap {
                    self.cancel_one(conn, &key);
                    return;
                }
            }
            let context = match self.decks.get_mut(&conn)
                .and_then(|deck| deck.held.get_mut(&key))
            {
                Some(held) if held.gesture == gesture
                    && held.mode_rev == self.mode_revision
                    && slot_rev == Some(held.input_rev) => {
                    held.last_evidence = now;
                    if let (Some(seq), Some(held_ms)) = (seq, held_ms) {
                        held.last_seq = seq;
                        held.last_held_ms = held_ms;
                    }
                    Some(held.context.clone())
                }
                _ => None,
            };
            if let Some(context) = context {
                if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                    let mut payload = json!({
                        "still_down": context, "gesture": gesture,
                        "final": final_decision,
                    });
                    if let (Some(seq), Some(held_ms)) = (seq, held_ms) {
                        payload["seq"] = json!(seq);
                        payload["held_ms"] = json!(held_ms);
                    }
                    self.send_plugin(&json!({
                        "event": "sendToPlugin",
                        "action": slot.action.uuid,
                        "context": slot.context,
                        "payload": payload,
                    }));
                }
            }
            return;
        }
        // Assign/settings are generation-bound exactly like presses
        // and swap: an edit aimed at a page the admin no longer sees
        // (stale tab, queued message) must not land on the new page.
        if matches!(kind, "key" | "rotate" | "dial" | "tap" | "swap" | "assign" | "settings")
            && !is_release
            && message["gen"].as_u64() != Some(generation)
        {
            self.refuse_op(conn, message, "stale page — press ignored");
            return;
        }
        // Input revision + mode revision + gesture binding
        // (B01/B02): a press, turn or tap must name the exact
        // slot revision whose face was presented, under the
        // current mode revision, as a gesture that has not
        // already finished. Old-revision traffic — a press behind
        // a rebind, a demo gesture crossing into live, a replay
        // after cancellation — is refused with zero plugin sends.
        let is_input = matches!(kind, "rotate" | "tap")
            || (matches!(kind, "key" | "dial")
                && message["down"].as_bool().unwrap_or(false));
        if is_input {
            let slot_rev = self.decks.get(&conn)
                .and_then(|deck| deck.slots.get(&key))
                .map(|slot| slot.input_rev);
            let bound = !gesture.is_empty()
                && !self.gesture_finished(conn, &gesture)
                && message["mode_rev"].as_u64() == Some(self.mode_revision)
                && slot_rev.is_some()
                && message["input_rev"].as_u64() == slot_rev;
            if !bound {
                self.reply(conn, &json!({ "t": "refused",
                    "why": "stale input — press ignored" }));
                return;
            }
        }
        // Settings, assignment and lifecycle are local-admin only; a paired
        // LAN touchscreen may press keys and change its own pages, nothing more.
        if matches!(kind, "settings" | "assign" | "swap" | "globals" | "restart" | "reset" | "edit") && !admin {
            self.refuse_op(conn, message, "settings are local-only");
            self.push_log("[voidglass-touch] refused a settings change from a LAN device".to_owned());
            return;
        }
        // Edit mode sends nothing in game, enforced here as well as in
        // the client: while this deck is editing, every game send and
        // lifecycle change from it is refused (releasing a held key —
        // undoing — still passes). Assign/settings/swap/view/ping are
        // the edit operations themselves and stay allowed.
        let editing = self.decks.get(&conn).is_some_and(|deck| deck.editing);
        // Demo-mode-only globals apply safely while editing (data
        // source change, no game press); blocking them desynced the
        // dropdown from the actual mode. Any other globals change
        // still waits for Done editing.
        let demo_only_globals = kind == "globals"
            && message["globals"].as_object().is_some_and(|changes| {
                changes.len() == 1
                    && matches!(changes.get("demo_mode").and_then(Value::as_str),
                        Some("data" | "deaths" | "off"))
            });
        if editing && !is_release && !demo_only_globals
            && matches!(kind, "key" | "rotate" | "dial" | "tap" | "globals" | "restart")
        {
            self.reply(conn, &json!({ "t": "refused",
                "why": "editing — nothing is pressed in game; tap Done editing to fly" }));
            return;
        }
        // Demo isolation at the shell boundary (tester, 26 Dec 2026:
        // Master/Operator still acted on the live game in Demo).
        // The shell owns demo_mode, so it never forwards a game
        // press to the plugin in demo at all — the plugin's own
        // gate is defence in depth, not the only line, and any
        // shell/plugin demo desync (dropped globals send, stale
        // plugin globals write, restart race, an older plugin
        // copy) then cannot leak a live action. Releases pass
        // (undoing is not a press; a demo press inserted no hold,
        // so its release forwards nothing), and the local-only
        // keys keep working: Page, Navigation, a Status key that
        // only cycles its view, and the Navigation dial's turn/tap.
        // The Navigation dial is NOT unconditionally local: with
        // navd_push "qt" its push fires the quantum-mode game
        // action in the plugin, so a dial-down in demo must not
        // cross (audit H1) — turn and tap only move its local
        // LOC/QT view and stay allowed. A Status key set to
        // reconnect is likewise not forwarded in demo: reconnecting
        // to the live game is not a demo action (it flashes ok and
        // does nothing; cycling Status keys still cycle). Kinds
        // are read trimmed, exactly as the plugin reads them.
        let demo_press = matches!(kind, "key" | "rotate" | "dial" | "tap")
            && !is_release
            && !(matches!(kind, "key" | "dial")
                && !message["down"].as_bool().unwrap_or(false))
            && matches!(self.globals["demo_mode"].as_str(), Some("data" | "deaths"));
        if demo_press {
            if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                let suffix = slot.action.uuid.rsplit('.').next().unwrap_or_default();
                let settings = &slot.action.settings;
                let local_only = !self.is_plugin_action(&slot.action.uuid)
                    || (suffix == "page-nav" && kind == "key")
                    || (suffix == "navigation" && matches!(kind, "key" | "tap"))
                    || (suffix == "encoder-navigation"
                        && (matches!(kind, "rotate" | "tap")
                            || (kind == "dial"
                                && trimmed_setting(settings, "navd_push") != Some("qt"))))
                    || (suffix == "status"
                        && kind == "key"
                        && !matches!(
                            trimmed_setting(settings, "press_kind"),
                            Some("game" | "reconnect")
                        )
                        && settings["press_action"].as_str()
                            .is_none_or(|action| action.trim().is_empty()));
                if !local_only {
                    if kind != "rotate" {
                        self.reply(conn, &json!({ "t": "flash", "key": key, "kind": "ok" }));
                    }
                    return;
                }
            }
        }
        // Bound edit operations (H03): when the client names an
        // operation and its originating view, the view must be
        // the page this deck still shows; the receipt/refusal
        // carries the operation id back.
        if matches!(kind, "settings" | "assign" | "swap")
            && message["op_id"].as_str().is_some_and(|id| !id.is_empty())
            && message["view"].is_object()
        {
            let deck = &self.decks[&conn];
            let view_ok = message["view"]["profile"].as_u64() == Some(deck.view.profile as u64)
                && message["view"]["page"].as_str() == Some(deck.view.page.as_str());
            if !view_ok {
                self.refuse_op(conn, message, "that page is no longer showing — not changed");
                return;
            }
        }
        match kind {
            "edit" => {
                let on = message["on"].as_bool().unwrap_or(false);
                if on {
                    // A hold begun before editing must not ride across.
                    self.cancel_held(conn);
                }
                if let Some(deck) = self.decks.get_mut(&conn) {
                    deck.editing = on;
                }
            }
            "key" => {
                let down = message["down"].as_bool().unwrap_or(false);
                let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) else { return };
                if down && self.is_plugin_action(&slot.action.uuid) && !self.plugin_running() {
                    // Refuse honestly, insert no hold: a later release must
                    // not send a keyUp for a keyDown that never went out.
                    self.reply(conn, &json!({ "t": "refused", "why": "plugin is not running yet — press ignored" }));
                    return;
                }
                if down && self.decks[&conn].held.contains_key(&key) {
                    return; // already held: a repeat down must not re-arm
                }
                let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) else { return };
                if !down && !is_release {
                    return; // release only the exact down that was sent
                }
                if !self.is_plugin_action(&slot.action.uuid) {
                    if down {
                        self.tombstone_gesture(conn, &gesture);
                        self.navigate(conn, &key);
                    }
                    return;
                }
                let (context, input_rev) = (slot.context.clone(), slot.input_rev);
                let event = if down { "keyDown" } else { "keyUp" };
                self.send_plugin(&self.action_event(conn, event, slot, json!({
                    "voidglass_gesture": gesture,
                    "voidglass_require_still_down": true,
                })));
                if down {
                    if let Some(deck) = self.decks.get_mut(&conn) {
                        deck.held.insert(key.clone(), Held {
                            gesture: gesture.clone(),
                            context,
                            input_rev,
                            mode_rev: self.mode_revision,
                            last_evidence: Instant::now(),
                            down_at: Instant::now(),
                            last_seq: 0,
                            last_held_ms: 0,
                        });
                    }
                } else {
                    if let Some(deck) = self.decks.get_mut(&conn) {
                        deck.held.remove(&key);
                    }
                    self.tombstone_gesture(conn, &gesture);
                }
            }
            "rotate" => {
                let ticks = message["ticks"].as_i64().unwrap_or(0).clamp(-10, 10);
                if ticks == 0 { return; }
                if self.decks.get(&conn).and_then(|deck| deck.slots.get(&key))
                    .is_some_and(|slot| self.is_plugin_action(&slot.action.uuid)) && !self.plugin_running() {
                    self.reply(conn, &json!({ "t": "refused", "why": "plugin is not running yet — turn ignored" }));
                    return;
                }
                if self.decks.get(&conn).and_then(|deck| deck.slots.get(&key))
                    .is_some_and(|slot| Self::dangerous(slot).is_some()) {
                    self.reply(conn, &json!({ "t": "refused", "why": "dangerous action: press and hold the key until the ring closes" }));
                    return;
                }
                let now = Instant::now();
                if let Some(deck) = self.decks.get_mut(&conn) {
                    if now.duration_since(deck.rotate_window.0) > Duration::from_secs(1) {
                        deck.rotate_window = (now, 0);
                    }
                    deck.rotate_window.1 += ticks.unsigned_abs() as u32;
                    if deck.rotate_window.1 > 60 { return; }
                }
                if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                    let pressed = message["pressed"].as_bool().unwrap_or(false);
                    self.send_plugin(&self.action_event(
                        conn,
                        "dialRotate",
                        slot,
                        json!({ "ticks": ticks, "pressed": pressed }),
                    ));
                }
            }
            "dial" => {
                let down = message["down"].as_bool().unwrap_or(false);
                if down && self.decks.get(&conn).and_then(|deck| deck.slots.get(&key))
                    .is_some_and(|slot| self.is_plugin_action(&slot.action.uuid)) && !self.plugin_running() {
                    self.reply(conn, &json!({ "t": "refused", "why": "plugin is not running yet — press ignored" }));
                    return;
                }
                if down && self.decks.get(&conn).is_some_and(|d| d.held.contains_key(&key)) {
                    return;
                }
                if !down && !is_release {
                    return; // release only the exact down that was sent
                }
                if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                    let (context, input_rev) = (slot.context.clone(), slot.input_rev);
                    let event = if down { "dialDown" } else { "dialUp" };
                    self.send_plugin(&self.action_event(conn, event, slot, json!({
                        "voidglass_gesture": gesture,
                        "voidglass_require_still_down": true,
                    })));
                    if down {
                        if let Some(deck) = self.decks.get_mut(&conn) {
                            deck.held.insert(key.clone(), Held {
                                gesture: gesture.clone(),
                                context,
                                input_rev,
                                mode_rev: self.mode_revision,
                                last_evidence: Instant::now(),
                                down_at: Instant::now(),
                                last_seq: 0,
                                last_held_ms: 0,
                            });
                        }
                    } else {
                        if let Some(deck) = self.decks.get_mut(&conn) {
                            deck.held.remove(&key);
                        }
                        self.tombstone_gesture(conn, &gesture);
                    }
                }
            }
            "tap" => {
                if self.decks.get(&conn).and_then(|deck| deck.slots.get(&key))
                    .is_some_and(|slot| self.is_plugin_action(&slot.action.uuid)) && !self.plugin_running() {
                    self.reply(conn, &json!({ "t": "refused", "why": "plugin is not running yet — tap ignored" }));
                    return;
                }
                if self.decks.get(&conn).and_then(|deck| deck.slots.get(&key))
                    .is_some_and(|slot| Self::dangerous(slot).is_some()) {
                    // A tap has no duration to gate on. Dangerous
                    // actions fire only from a held press.
                    self.reply(conn, &json!({ "t": "refused",
                        "why": "dangerous action: press and hold the key until the ring closes" }));
                    return;
                }
                // One tap per gesture: a replayed tap is refused
                // by the finished-gesture gate above.
                self.tombstone_gesture(conn, &gesture);
                let hold = message["hold"].as_bool().unwrap_or(false);
                let position = json!([message["x"].as_u64().unwrap_or(100), message["y"].as_u64().unwrap_or(50)]);
                if let Some(slot) = self.decks.get(&conn).and_then(|deck| deck.slots.get(&key)) {
                    self.send_plugin(&self.action_event(
                        conn,
                        "touchTap",
                        slot,
                        json!({ "tapPos": position, "hold": hold }),
                    ));
                }
            }
            "settings" => {
                let settings = message["settings"].clone();
                if !settings.is_object() {
                    self.reply(conn, &json!({ "t": "refused",
                        "why": "settings must be a JSON object — not changed" }));
                    return;
                }
                // The named slot must exist on the page this deck
                // shows, in bounds: settings for a phantom slot are
                // refused, not silently dropped or recorded.
                let (profile, grid) = {
                    let deck = &self.decks[&conn];
                    (deck.view.profile, dial_grid(&self.profiles[deck.view.profile].model))
                };
                let slot_ok = parse_slot_key(&key, grid).is_some_and(|(controller, column, row)| {
                    self.slot_in_bounds(profile, controller, column, row)
                }) && self.decks[&conn].slots.contains_key(&key);
                if !slot_ok {
                    self.refuse_op(conn, message, "no such slot on this page — settings not changed");
                    return;
                }
                match self.apply_settings_bound(conn, &key, settings, true, Some(message)) {
                    Some(_) => {
                        if let Some(op_id) = message["op_id"].as_str().filter(|id| !id.is_empty()) {
                            self.reply(conn, &json!({
                                "t": "edit_receipt",
                                "op_id": op_id,
                                "kind": "settings",
                                "view": message["view"],
                                "generation": self.decks[&conn].generation,
                                "mode_rev": self.mode_revision,
                                "bindings": { "to": self.binding_json(conn, &key) },
                            }));
                        }
                    }
                    None => {} // bound refusal already sent
                }
            }
            "assign" => {
                // A non-string uuid is malformed, not a clear-slot.
                match message["uuid"].as_str() {
                    Some(uuid) => {
                        let uuid = uuid.to_owned();
                        self.assign(conn, &key, &uuid, message);
                    }
                    None => self.refuse_op(conn, message,
                        "assign needs an action uuid (or empty to clear)"),
                }
            }
            "swap" => self.swap(conn, &key, message["to"].as_str().unwrap_or_default(), message),
            "view" => {
                let profile = message["profile"].as_u64().unwrap_or(0) as usize;
                if profile >= self.profiles.len() {
                    return;
                }
                let page = message["page"]
                    .as_str()
                    .map(str::to_owned)
                    .filter(|page| self.profiles[profile].page_map.contains_key(page))
                    .or_else(|| self.profiles[profile].pages.first().cloned())
                    .unwrap_or_default();
                self.show(conn, View {
                    profile,
                    page,
                    parents: Vec::new(),
                });
            }
            "globals" => {
                if let Some(changes) = message["globals"].as_object() {
                    let mut globals = if self.globals.is_object() {
                        self.globals.clone()
                    } else {
                        json!({})
                    };
                    for (name, value) in changes {
                        globals[name] = value.clone();
                    }
                    // Cancels in-flight holds (demo->game included).
                    // Persisted before applied: a failed write
                    // refuses out loud and the echo below reverts
                    // the selector to the mode actually in force.
                    if let Err(error) = self.set_globals(globals) {
                        self.push_log(format!(
                            "[voidglass-touch] could not persist plugin-wide settings: {error}"
                        ));
                        // Bound refusal: a demo-only change carries
                        // its requested mode so the shell can clear
                        // exactly that telemetry pending (M3) — an
                        // unrelated refusal must never resume input.
                        // The echo below then reverts the selector
                        // to the mode still in force.
                        let mut refused = json!({ "t": "refused",
                            "why": "plugin-wide settings could not be saved — not changed" });
                        if changes.len() == 1 {
                            if let Some(mode) = changes.get("demo_mode")
                                .and_then(Value::as_str)
                                .filter(|mode| matches!(*mode, "data" | "deaths" | "off"))
                            {
                                refused["demo_mode"] = json!(mode);
                            }
                        }
                        self.reply(conn, &refused);
                        self.globals_to_admins();
                        return;
                    }
                }
                self.send_plugin(&json!({
                    "event": "didReceiveGlobalSettings",
                    "payload": { "settings": self.globals },
                }));
                self.globals_to_inspectors();
                self.globals_to_admins();
            }
            "restart" => self.restart_plugin(),
            "reset" => self.reset_edits(conn),
            _ => {}
        }
    }

    /// Assign (or clear) the action at a slot. Stored against the
    /// profile page, then every deck showing that same slot is
    /// re-appeared with the new action: old instance disappears, held
    /// state for that key is cancelled,
    /// and each affected deck gets its own fresh snapshot. Decks on
    /// other pages/profiles are untouched.
    fn assign(&mut self, conn: u64, key: &str, uuid: &str, message: &Value) {
        let Some(deck) = self.decks.get(&conn) else { return };
        let (profile, page) = (deck.view.profile, deck.view.page.clone());
        let grid = dial_grid(&self.profiles[profile].model);
        let Some((controller, column, row)) = parse_slot_key(key, grid) else {
            self.refuse_op(conn, message, "no such slot — not assigned");
            return;
        };
        if !self.slot_in_bounds(profile, controller, column, row) {
            self.refuse_op(conn, message, "that slot is outside this deck — not assigned");
            return;
        }
        // Only a real manifest action, on a controller it supports:
        // an unknown uuid or a key action on a dial (or the reverse)
        // is refused, never recorded. Empty uuid clears the slot.
        if !uuid.is_empty() {
            let supported = self.manifest_action(uuid).is_some_and(|action| {
                action.get("Controllers")
                    .and_then(Value::as_array)
                    .map_or(controller == "Keypad", |controllers| {
                        controllers.iter().any(|c| c.as_str() == Some(controller))
                    })
            });
            if !supported {
                self.refuse_op(conn, message, "that action does not exist for this kind of slot — not assigned");
                return;
            }
        }
        // Seed the binding a placed action starts with (see
        // default_settings): a new Trigger/Toggle/Gauge/Annunciator
        // renders its face immediately and the inspector shows the
        // value that is actually stored, as in the Elgato app.
        let action = (!uuid.is_empty()).then(|| Action {
            controller: controller.to_owned(),
            column,
            row,
            uuid: uuid.to_owned(),
            name: String::new(),
            settings: default_settings(uuid),
            states: Vec::new(),
        });
        let edit = match &action {
            Some(action) => json!({ "uuid": uuid, "settings": action.settings }),
            None => Value::Null,
        };
        // Persist first (see apply_settings): a failed write changes
        // nothing in memory and is surfaced, never half-applied.
        if let Err(error) = self.record_many(profile, &page, &[(key, edit)]) {
            self.refuse_op(conn, message,
                &format!("could not save edits — not assigned ({error})"));
            self.push_log(format!("[voidglass-touch] cannot save edits: {error}"));
            return;
        }
        if let Some(page) = self.profiles[profile].page_map.get_mut(&page) {
            page.actions
                .retain(|a| !(a.controller == controller && a.column == column && a.row == row));
            page.actions.extend(action.clone());
        }
        // Every deck on this page, slot present or not: an assign can
        // also fill a previously empty position on another deck.
        let affected: Vec<u64> = self
            .deck_ids()
            .into_iter()
            .filter(|other| {
                let deck = &self.decks[other];
                deck.view.profile == profile && deck.view.page == page
            })
            .collect();
        for other in affected {
            self.cancel_one(other, key);
            if let Some(deck) = self.decks.get_mut(&other) {
                // The action under this deck changed: old-generation
                // presses (aimed at the old action) are refused. The
                // snapshot below carries the new generation.
                deck.generation += 1;
            }
            if let Some(old) = self.decks.get_mut(&other).and_then(|deck| deck.slots.remove(key)) {
                if self.is_plugin_action(&old.action.uuid) {
                    self.send_plugin(&self.action_event(other, "willDisappear", &old, json!({})));
                }
                self.inspectors.remove(&old.context);
            }
            if let Some(action) = &action {
                self.next_context += 1;
                let input_rev = self.fresh_input_rev();
                let render_rev = if self.is_plugin_action(&action.uuid) { 0 } else { input_rev };
                let slot = Slot {
                    context: format!("{:032X}", self.next_context),
                    input_rev,
                    render_rev,
                    action: action.clone(),
                    state: 0,
                    images: HashMap::new(),
                    titles: HashMap::new(),
                    feedback: Map::new(),
                    layout: None,
                };
                if let Some(deck) = self.decks.get_mut(&other) {
                    deck.slots.insert(key.to_owned(), slot);
                }
                self.will_appear(other, key);
            }
            let snapshot = self.snapshot(other);
            self.reply(other, &snapshot);
        }
        // Bound receipt after persistence and propagation (H03):
        // only this, naming the operation, originating view and
        // resulting binding, may certify the save.
        if let Some(op_id) = message["op_id"].as_str().filter(|id| !id.is_empty()) {
            self.reply(conn, &json!({
                "t": "edit_receipt",
                "op_id": op_id,
                "kind": "assign",
                "view": message["view"],
                "generation": self.decks[&conn].generation,
                "mode_rev": self.mode_revision,
                "bindings": { "to": self.binding_json(conn, key) },
            }));
        }
    }

    /// Swap (or move, onto an empty slot) two tiles on the page this
    /// deck shows: drag-and-drop in Edit layout. The whole action moves
    /// — uuid, settings (dangerous hold identity included), name and
    /// profile states — and both slots are recorded in the edits file,
    /// so the swap survives restart exactly as an assign does.
    /// Local-admin and generation gates are enforced by the caller;
    /// here: same controller type only, in-bounds only, source must
    /// hold an action. Every deck showing this profile/page is
    /// re-appeared with a bumped generation; other profiles/pages and
    /// other devices' views are untouched.
    fn swap(&mut self, conn: u64, from: &str, to: &str, message: &Value) {
        // Every refusal answers `refused`: a silent return leaves the
        // admin dragging a tile that quietly never moved.
        if from == to {
            self.refuse_op(conn, message, "that tile is already there — not swapped");
            return;
        }
        let Some(deck) = self.decks.get(&conn) else { return };
        let (profile, page) = (deck.view.profile, deck.view.page.clone());
        let grid = dial_grid(&self.profiles[profile].model);
        let (Some((from_controller, from_column, from_row)), Some((to_controller, to_column, to_row))) =
            (parse_slot_key(from, grid), parse_slot_key(to, grid))
        else {
            self.refuse_op(conn, message, "no such slot — not swapped");
            return;
        };
        if from_controller != to_controller {
            // a key never lands on a dial, or the reverse
            self.refuse_op(conn, message, "a key cannot swap with a dial — not swapped");
            return;
        }
        if !self.slot_in_bounds(profile, from_controller, from_column, from_row)
            || !self.slot_in_bounds(profile, to_controller, to_column, to_row)
        {
            self.refuse_op(conn, message, "that slot is outside this deck — not swapped");
            return;
        }
        let find = |actions: &[Action], controller: &str, column: u32, row: u32| {
            actions
                .iter()
                .find(|a| a.controller == controller && a.column == column && a.row == row)
                .cloned()
        };
        let Some(page_actions) = self.profiles[profile].page_map.get(&page).map(|p| p.actions.clone())
        else {
            self.refuse_op(conn, message, "no such page — not swapped");
            return;
        };
        let Some(mut from_action) = find(&page_actions, from_controller, from_column, from_row)
        else {
            // dragging an empty slot moves nothing
            self.refuse_op(conn, message, "that slot is empty — nothing to swap");
            return;
        };
        let mut to_action = find(&page_actions, to_controller, to_column, to_row);
        // A swap records both tiles' settings into the edits file
        // and re-appears them: strip legacy keyboard residue from
        // both first, or the swap itself re-persists the poison.
        strip_legacy_keyboard(&mut from_action.settings);
        if let Some(action) = &mut to_action {
            strip_legacy_keyboard(&mut action.settings);
        }
        // Each action takes the other slot's coordinates; everything
        // else about it (settings, states, name) moves with the tile.
        from_action.column = to_column;
        from_action.row = to_row;
        let to_action = to_action.map(|mut action| {
            action.column = from_column;
            action.row = from_row;
            action
        });
        let edit_of = |action: &Option<Action>| match action {
            Some(action) => json!({
                "uuid": action.uuid, "settings": action.settings,
                "name": action.name, "states": action.states,
            }),
            None => Value::Null,
        };
        // One atomic edits write for both slots, before anything in
        // memory moves: a failed write leaves the layout, the edits
        // and every generation exactly as they were (no half-swap),
        // and the admin is told instead of the swap silently
        // evaporating on restart.
        if let Err(error) = self.record_many(profile, &page, &[
            (from, edit_of(&to_action)),
            (to, edit_of(&Some(from_action.clone()))),
        ]) {
            self.refuse_op(conn, message,
                &format!("could not save edits — swap not made ({error})"));
            self.push_log(format!("[voidglass-touch] cannot save edits: {error}"));
            return;
        }
        if let Some(page) = self.profiles[profile].page_map.get_mut(&page) {
            page.actions.retain(|a| {
                !(a.controller == from_controller
                    && ((a.column == from_column && a.row == from_row)
                        || (a.column == to_column && a.row == to_row)))
            });
            page.actions.push(from_action.clone());
            if let Some(action) = &to_action {
                page.actions.push(action.clone());
            }
        }
        // Re-appear both slots on every deck showing this page, as
        // assign does for one: held cancelled, generation bumped so a
        // press aimed at the pre-swap tile is refused, fresh snapshot.
        let affected: Vec<u64> = self
            .deck_ids()
            .into_iter()
            .filter(|other| {
                let deck = &self.decks[other];
                deck.view.profile == profile && deck.view.page == page
            })
            .collect();
        for other in affected {
            for key in [from, to] {
                self.cancel_one(other, key);
                if let Some(old) = self.decks.get_mut(&other).and_then(|deck| deck.slots.remove(key)) {
                    if self.is_plugin_action(&old.action.uuid) {
                        self.send_plugin(&self.action_event(other, "willDisappear", &old, json!({})));
                    }
                    self.inspectors.remove(&old.context);
                }
            }
            if let Some(deck) = self.decks.get_mut(&other) {
                deck.generation += 1;
            }
            for (key, action) in [(to, Some(&from_action)), (from, to_action.as_ref())] {
                if let Some(action) = action {
                    self.next_context += 1;
                    let input_rev = self.fresh_input_rev();
                    let render_rev = if self.is_plugin_action(&action.uuid) { 0 } else { input_rev };
                    let slot = Slot {
                        context: format!("{:032X}", self.next_context),
                        input_rev,
                        render_rev,
                        action: action.clone(),
                        state: 0,
                        images: HashMap::new(),
                        titles: HashMap::new(),
                        feedback: Map::new(),
                        layout: None,
                    };
                    if let Some(deck) = self.decks.get_mut(&other) {
                        deck.slots.insert(key.to_owned(), slot);
                    }
                    self.will_appear(other, key);
                }
            }
            let snapshot = self.snapshot(other);
            self.reply(other, &snapshot);
        }
        if let Some(op_id) = message["op_id"].as_str().filter(|id| !id.is_empty()) {
            self.reply(conn, &json!({
                "t": "edit_receipt",
                "op_id": op_id,
                "kind": "swap",
                "view": message["view"],
                "generation": self.decks[&conn].generation,
                "mode_rev": self.mode_revision,
                "bindings": {
                    "from": self.binding_json(conn, from),
                    "to": self.binding_json(conn, to),
                },
            }));
        }
    }

    /// Record edit entries and persist them in ONE atomic write
    /// (temp file in the same directory, then rename over the edits
    /// file, so a crash mid-write never leaves a torn file). The
    /// in-memory edits change only after the write succeeds; on
    /// failure the caller rolls its own change back by not having
    /// made it yet, and surfaces the error.
    fn record_many(&mut self, profile: usize, page: &str, entries: &[(&str, Value)])
        -> Result<(), String>
    {
        let profile = self.profiles[profile].name.clone();
        let mut edits = if self.edits.is_object() { self.edits.clone() } else { json!({}) };
        let pages = edits.as_object_mut().expect("an object").entry(profile).or_insert(json!({}));
        if !pages.is_object() {
            *pages = json!({});
        }
        let slots = pages.as_object_mut().expect("an object")
            .entry(page.to_owned()).or_insert(json!({}));
        if !slots.is_object() {
            *slots = json!({});
        }
        if let Value::Object(slots) = slots {
            for (key, edit) in entries {
                slots.insert(key.to_string(), edit.clone());
            }
        }
        // The whole document heals on every write, not just the
        // slots being recorded: a raw poisoned edit elsewhere must
        // never be re-persisted by an unrelated save.
        heal_edits(&mut edits);
        self.write_edits(&edits)?;
        self.edits = edits;
        Ok(())
    }

    fn write_edits(&self, edits: &Value) -> Result<(), String> {
        write_json_atomic(&self.edits_path, edits, false)
    }

    fn apply_edits(&mut self) {
        let Some(by_profile) = self.edits.as_object() else { return };
        for profile in &mut self.profiles {
            let Some(by_page) = by_profile.get(&profile.name).and_then(Value::as_object) else {
                continue;
            };
            for (page_id, slots) in by_page {
                let Some(page) = profile.page_map.get_mut(page_id) else { continue };
                for (key, edit) in slots.as_object().into_iter().flatten() {
                    let Some((controller, column, row)) = parse_slot_key(key, dial_grid(&profile.model)) else {
                        continue;
                    };
                    page.actions.retain(|a| {
                        !(a.controller == controller && a.column == column && a.row == row)
                    });
                    if let Some(uuid) = edit["uuid"].as_str() {
                        page.actions.push(Action {
                            controller: controller.to_owned(),
                            column,
                            row,
                            uuid: uuid.to_owned(),
                            name: edit["name"].as_str().unwrap_or_default().to_owned(),
                            // Edits saved before binding seeding heal on
                            // load, so a blank/Unknown slot from an old
                            // edit renders its default face again; the
                            // next inspector save persists the healed
                            // settings in full.
                            settings: healed_settings(uuid, &edit["settings"]),
                            states: edit["states"].as_array().cloned().unwrap_or_default(),
                        });
                    }
                }
            }
        }
    }

    fn reset_edits(&mut self, conn: u64) {
        // Persist first, like every other edit: the file goes before
        // anything in memory does. A failed removal (locked file,
        // read-only directory) must not leave the deck claiming the
        // edits are gone while they resurrect on the next restart —
        // refuse, change nothing, and say so. No file at all is
        // already reset, so that is success, not an error. The
        // shipped profiles load first too (read-only): a bundle
        // that yields none refuses before anything is deleted,
        // rather than resetting into an empty deck.
        let shipped = profile::load_all(&self.bundle);
        if shipped.is_empty() {
            self.reply(conn, &json!({ "t": "refused",
                "why": "could not reload the shipped profiles — edits not reset" }));
            self.push_log(format!(
                "[voidglass-touch] reset refused: no profiles load from {}",
                self.bundle.display()
            ));
            return;
        }
        match std::fs::remove_file(&self.edits_path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                self.reply(conn, &json!({ "t": "refused",
                    "why": format!("could not delete the edits file — edits not reset ({error})") }));
                self.push_log(format!(
                    "[voidglass-touch] cannot delete edits file {}: {error}",
                    self.edits_path.display()
                ));
                return;
            }
        }
        self.edits = json!({});
        self.profiles = shipped;
        // Each deck re-shows its own view against the shipped profiles.
        for conn in self.deck_ids() {
            let mut view = self.decks[&conn].view.clone();
            if view.profile >= self.profiles.len() {
                view = self.default_view.clone();
            }
            self.show(conn, view);
        }
        self.push_log("[voidglass-touch] edits cleared; profiles are as the bundle ships them".to_owned());
    }

    fn navigate(&mut self, conn: u64, key: &str) {
        let Some(deck) = self.decks.get(&conn) else { return };
        let Some(slot) = deck.slots.get(key) else { return };
        let uuid = slot.action.uuid.clone();
        let settings = slot.action.settings.clone();
        let profile = &self.profiles[deck.view.profile];
        let mut view = deck.view.clone();
        let index = profile.pages.iter().position(|p| *p == view.page);
        match uuid.as_str() {
            "com.elgato.streamdeck.page.next" | "com.elgato.streamdeck.page.previous" => {
                let Some(index) = index else { return };
                let count = profile.pages.len();
                let next = if uuid.ends_with("next") {
                    (index + 1) % count
                } else {
                    (index + count - 1) % count
                };
                view.page = profile.pages[next].clone();
            }
            "com.elgato.streamdeck.profile.openchild" => {
                let Some(child) = settings["ProfileUUID"].as_str().map(str::to_lowercase) else {
                    return;
                };
                if !profile.page_map.contains_key(&child) {
                    return;
                }
                view.parents.push(view.page.clone());
                view.page = child;
            }
            "com.elgato.streamdeck.profile.backtoparent" => {
                let Some(parent) = view.parents.pop() else { return };
                view.page = parent;
            }
            _ => return,
        }
        self.show(conn, view);
    }

    /// A browser connection joins as its own deck, or is refused
    /// gracefully at the cap: a `full` reply, no deck, no device, no
    /// willAppear storm, and its later messages name no deck and are
    /// ignored.
    fn join(
        &mut self,
        conn: u64,
        session: String,
        admin: bool,
        reply: oneshot::Sender<String>,
        direct: mpsc::UnboundedSender<String>,
    ) {
        if !self.session_live(Some(&session)) {
            let _ = reply.send(
                json!({ "t": "full", "why": "session revoked or expired — pair again" }).to_string(),
            );
            return;
        }
        if self.decks.contains_key(&conn) {
            self.leave(conn);
        }
        if self.decks.len() >= MAX_DECKS {
            let _ = reply.send(
                json!({
                    "t": "full",
                    "why": format!("{MAX_DECKS} decks are already connected — close another one first"),
                })
                .to_string(),
            );
            self.push_log(format!(
                "[voidglass-touch] refused deck {conn}: {MAX_DECKS} decks already connected"
            ));
            return;
        }
        let view = self.default_view.clone();
        let (model, ..) = self.shape(view.profile);
        self.decks.insert(conn, Deck {
            session,
            admin,
            view,
            slots: BTreeMap::new(),
            generation: 1,
            device: (device_id(conn, &model), model),
            direct,
            held: HashMap::new(),
            finished_gestures: VecDeque::new(),
            rotate_window: (Instant::now(), 0),
            editing: false,
        });
        if self.plugin.is_some() {
            self.connect_device(conn);
        }
        self.appear(conn);
        let snapshot = self.snapshot(conn);
        let _ = reply.send(snapshot.to_string());
    }

    /// A connection goes away: cancel its holds, disappear its slots,
    /// disconnect its device, drop its inspectors with
    /// it. Other decks are untouched and keep working.
    fn leave(&mut self, conn: u64) {
        if !self.decks.contains_key(&conn) {
            return;
        }
        self.cancel_held(conn);
        let contexts: Vec<String> = self.decks[&conn]
            .slots
            .values()
            .map(|slot| slot.context.clone())
            .collect();
        for context in contexts {
            if self.inspectors.remove(&context).is_some() {
                if let Some((owner, key)) = self.by_context(&context) {
                    let slot = &self.decks[&owner].slots[&key];
                    self.send_plugin(&json!({
                        "event": "propertyInspectorDidDisappear",
                        "action": slot.action.uuid, "context": context,
                        "device": self.decks[&owner].device.0,
                    }));
                }
            }
        }
        self.disappear(conn);
        let device = self.decks[&conn].device.0.clone();
        self.send_plugin(&json!({ "event": "deviceDidDisconnect", "device": device }));
        self.decks.remove(&conn);
    }

    #[cfg(test)]
    fn plugin_down(&mut self, why: String) {
        let boot = self.plugin_boot;
        self.plugin_down_boot(boot, why);
    }

    fn plugin_down_boot(&mut self, boot: u64, why: String) {
        if boot != self.plugin_boot {
            return; // a previous process exiting must not mark the new one stopped
        }
        for conn in self.deck_ids() {
            let gestures: Vec<String> = match self.decks.get_mut(&conn) {
                Some(deck) => deck.held.drain().map(|(_, held)| held.gesture).collect(),
                None => Vec::new(),
            };
            for gesture in gestures {
                self.tombstone_gesture(conn, &gesture);
            }
        }
        self.plugin = None;
        self.plugin_status = format!("stopped: {why}");
        self.reply_all(&json!({ "t": "plugin", "status": self.plugin_status }));
        // No plugin, no resolved theme: the surround falls back to
        // what the globals alone resolve instead of the last ship.
        self.set_shell_theme(Value::Null);
        self.clear_inspector_theme();
        self.push_log(format!("[voidglass-touch] {why}"));
    }

    fn start_plugin(&mut self) {
        self.plugin_boot += 1;
        let boot = self.plugin_boot;
        let (stop, stopped) = oneshot::channel();
        self.stop_plugin = Some(stop);
        self.plugin_status = "starting".to_owned();
        self.reply_all(&json!({ "t": "plugin", "status": self.plugin_status }));
        self.set_shell_theme(Value::Null);
        self.clear_inspector_theme();
        tokio::spawn(run_plugin(
            boot,
            self.plugin_path.clone(),
            self.bundle.clone(),
            self.log_level.clone(),
            self.registration_info(),
            self.events.clone(),
            stopped,
        ));
    }

    fn restart_plugin(&mut self) {
        // Cancel every hold before the old process goes: a hold must
        // never complete against the new process (H2 cancellation,
        // not a synthesised release).
        self.cancel_all_held();
        for conn in self.deck_ids() {
            let revs: Vec<(String, u64)> = self.decks[&conn]
                .slots
                .keys()
                .cloned()
                .collect::<Vec<_>>()
                .into_iter()
                .map(|key| {
                    let rev = self.fresh_input_rev();
                    (key, rev)
                })
                .collect();
            if let Some(deck) = self.decks.get_mut(&conn) {
                deck.generation += 1;
                for (key, rev) in revs {
                    if let Some(slot) = deck.slots.get_mut(&key) {
                        slot.input_rev = rev;
                    }
                }
                for slot in deck.slots.values_mut() {
                    slot.images.clear();
                    slot.titles.clear();
                    slot.feedback.clear();
                    slot.layout = None;
                    slot.state = 0;
                }
            }
        }
        if let Some(stop) = self.stop_plugin.take() {
            let _ = stop.send(());
        }
        self.plugin = None;
        self.start_plugin();
        for conn in self.deck_ids() {
            let snapshot = self.snapshot(conn);
            self.reply(conn, &snapshot);
        }
    }
}

fn parse_slot_key(key: &str, grid: u32) -> Option<(&'static str, u32, u32)> {
    let parsed = match key.split_once(':')? {
        ("e", index) => {
            let index: u32 = index.parse().ok()?;
            if grid > 0 { ("Encoder", index % grid, index / grid) } else { ("Encoder", index, 0) }
        }
        ("k", position) => {
            let (column, row) = position.split_once(',')?;
            ("Keypad", column.parse().ok()?, row.parse().ok()?)
        }
        _ => return None,
    };
    // Canonical form only: `k:00,0`, `k:+0,0` and `e:01` parse to a
    // real slot but are not its key. Accepting an alias would record
    // a second edits entry for one slot, insert a duplicate slot
    // beside the canonical one, and miss the canonical key when
    // releasing a hold by name — so the key must be exactly what
    // slot_key would have minted for the parsed coordinates. Every
    // caller (assign/settings/swap/apply_edits) inherits this; legit
    // keys all come from slot_key or the UI's `k:${c},${r}`/`e:${i}`.
    (slot_key(parsed.0, parsed.1, parsed.2, grid) == key).then_some(parsed)
}

fn asset_url(image: &str) -> String {
    if image.starts_with("data:") {
        image.to_owned()
    } else {
        format!("/bundle/{}", image.trim_start_matches('/'))
    }
}

async fn run_plugin(
    boot: u64,
    exe: PathBuf,
    bundle: PathBuf,
    log_level: String,
    info: Value,
    events: mpsc::UnboundedSender<Event>,
    stop: oneshot::Receiver<()>,
) {
    let down = |why: String| {
        let _ = events.send(Event::PluginDown(boot, why));
    };
    let listener = match tokio::net::TcpListener::bind("127.0.0.1:0").await {
        Ok(listener) => listener,
        Err(error) => return down(format!("cannot listen for the plugin: {error}")),
    };
    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let child = tokio::process::Command::new(&exe)
        .args(["-port", &port.to_string()])
        .args(["-pluginUUID", "DECKVIEWPLUGINUUID"])
        .args(["-registerEvent", "registerPlugin"])
        .args(["-info", &info.to_string()])
        .env(PLUGIN_DIR_ENV, &bundle)
        .env("SC_STREAMDECK_LOG", &log_level)
        .current_dir(&bundle)
        .kill_on_drop(true)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            return down(format!(
                "cannot start {}: {error} — build it with `cargo build -p sc-streamdeck`",
                exe.display()
            ))
        }
    };

    let accepted = tokio::time::timeout(Duration::from_secs(15), listener.accept()).await;
    let Ok(Ok((stream, _))) = accepted else {
        let _ = child.kill().await;
        return down("the plugin never connected".to_owned());
    };
    let Ok(socket) = tokio_tungstenite::accept_async(stream).await else {
        let _ = child.kill().await;
        return down("the plugin's WebSocket handshake failed".to_owned());
    };
    let (mut sink, mut stream) = socket.split();
    let (outgoing, mut queue) = mpsc::unbounded_channel::<String>();
    let _ = events.send(Event::PluginUp(boot, outgoing));

    let writer = tokio::spawn(async move {
        while let Some(text) = queue.recv().await {
            if sink.send(PluginMessage::text(text)).await.is_err() {
                break;
            }
        }
    });

    let reason = tokio::select! {
        _ = stop => {
            let _ = child.kill().await;
            None
        }
        status = child.wait() => Some(format!("the plugin exited ({})", status.map(|s| s.to_string()).unwrap_or_default())),
        reason = async {
            while let Some(message) = stream.next().await {
                match message {
                    Ok(PluginMessage::Text(text)) => {
                        let _ = events.send(Event::FromPlugin(boot, text.to_string()));
                    }
                    Ok(PluginMessage::Close(_)) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            "the plugin closed its socket".to_owned()
        } => {
            let _ = child.kill().await;
            Some(reason)
        }
    };
    writer.abort();
    if let Some(reason) = reason {
        down(reason);
    }
}

async fn watch_binary(path: PathBuf, events: mpsc::UnboundedSender<Event>) {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    let mut last: Option<SystemTime> = modified(&path);
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let now = modified(&path);
        if now.is_some() && now != last {
            // Let the linker finish writing it.
            tokio::time::sleep(Duration::from_millis(700)).await;
            last = modified(&path);
            if events.send(Event::PluginChanged).is_err() {
                return;
            }
        }
    }
}

/// OS CSPRNG on every platform (getrandom: BCryptGenRandom on Windows,
/// getrandom(2) on Linux). Fail closed: pairing codes and session tokens must never fall back to anything predictable, so an
/// unavailable OS RNG is a fatal error, not a weaker token.
fn os_random(bytes: usize) -> Vec<u8> {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).unwrap_or_else(|error| {
        eprintln!("voidglass-touch: operating system random source unavailable ({error}); refusing to mint predictable tokens");
        std::process::exit(1)
    });
    buf
}

fn new_token() -> String {
    os_random(16).iter().map(|b| format!("{b:02x}")).collect()
}

fn new_pair_code() -> String {
    let b = os_random(4);
    format!("{:06}", u32::from_be_bytes([b[0], b[1], b[2], b[3]]) % 1_000_000)
}

/// Console pairing block. The printed link carries the code in its
/// fragment exactly like the QR code, so clicking/copying it pairs
/// with nothing to type; the plain address plus manual code stays as
/// the fallback. Console and local-admin page only: the code is a
/// one-time, 10-minute bearer credential and is never logged or sent
/// to unpaired devices.
fn pairing_announcement(
    context: &str,
    code: &str,
    candidates: Option<&[pairing::Candidate]>,
    port: u16,
) -> String {
    let mut out = format!("{context}: {code} (one use, 10 minutes)\n");
    out.push_str(&format!("This PC: http://localhost:{port}/#pair={code}\n"));
    let Some(candidates) = candidates else { return out };
    match pairing::recommended(candidates) {
        Some(best) => {
            let url = pairing::pairing_url(best, port, code);
            out.push_str(&format!("Device: {url}\n"));
            if let Some(qr) = pairing::qr_console(&url) {
                out.push_str(&qr);
            }
            out.push_str(&format!("Manual: {} (type the code above)\n", best.url(port)));
            let others: Vec<&pairing::Candidate> = candidates
                .iter()
                .filter(|c| c.qr_eligible() && c.ip != best.ip)
                .collect();
            if !others.is_empty() {
                out.push_str("Other addresses (use Ethernet/Wi-Fi on the device's network):\n");
                for other in others {
                    out.push_str(&format!(
                        "  {}  {}\n",
                        pairing::pairing_url(other, port, code),
                        other.label()
                    ));
                }
            }
        }
        None => {
            out.push_str("Device: no reachable network address found; check the home network, then restart.\n");
        }
    }
    out
}

/// Pairing authority: a one-time, expiring code shown on the gaming PC
/// mints a session; unpaired devices read and send nothing. Sessions
/// minted from loopback are local-admin (settings); LAN sessions may
/// only press keys and change pages.
struct Auth {
    /// (code, expiry, revision). The revision advances on every
    /// mint — rotate, use, expiry, revoke — so an open QR panel
    /// can tell its displayed code has been retired (M02).
    code: Mutex<(String, Instant, u64)>,
    code_tx: broadcast::Sender<u64>,
    /// Per-process epoch (M1): the revision restarts at 1 on a
    /// server restart, so revision alone cannot tell a panel its
    /// remembered latest is from a dead process — it would
    /// discard every fresh fetch as stale. Epoch+revision is
    /// the restart-safe identity; a new epoch resets the panel.
    epoch: String,
    sessions: Mutex<HashMap<String, (bool, Instant)>>, // token -> (admin, expiry)
    attempts: Mutex<HashMap<std::net::IpAddr, (Instant, u32)>>,
    revoke_tx: broadcast::Sender<()>,
    /// Where tablets reach this PC, set once the listener is bound.
    /// The pairing code/QR are printed on this console only.
    display: Mutex<Option<(Vec<pairing::Candidate>, u16)>>,
}

impl Auth {
    fn new(fixed: Option<String>) -> Self {
        let code = fixed.unwrap_or_else(new_pair_code);
        let (revoke_tx, _) = broadcast::channel(4);
        let (code_tx, _) = broadcast::channel(16);
        Auth {
            code: Mutex::new((code, Instant::now() + Duration::from_secs(600), 1)),
            code_tx,
            epoch: new_token(),
            sessions: Mutex::new(HashMap::new()),
            attempts: Mutex::new(HashMap::new()),
            revoke_tx,
            display: Mutex::new(None),
        }
    }

    /// Record the reachable addresses and print the full pairing block.
    fn set_display(&self, candidates: Vec<pairing::Candidate>, port: u16) {
        *self.display.lock().expect("auth") = Some((candidates, port));
        let code = self.code.lock().expect("auth").0.clone();
        self.announce("Pairing code", &code);
    }

    /// Print the pairing code with the tablet URL and QR code. This
    /// console (and the local-admin page) are the only places the code
    /// or QR ever appear; neither is logged or sent to unpaired devices.
    fn announce(&self, context: &str, code: &str) {
        let display = self.display.lock().expect("auth");
        let (candidates, port) = match display.as_ref() {
            Some((c, p)) => (Some(c.as_slice()), *p),
            None => (None, 8642),
        };
        print!("{}", pairing_announcement(context, code, candidates, port));
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }

    /// Mint a fresh code under the lock, advancing the revision
    /// and notifying open panels that the old code is retired.
    fn mint_locked(&self, code: &mut (String, Instant, u64)) -> String {
        code.0 = new_pair_code();
        code.1 = Instant::now() + Duration::from_secs(600);
        code.2 = code.2.wrapping_add(1);
        let _ = self.code_tx.send(code.2);
        code.0.clone()
    }

    /// The current code for the local-admin QR panel, refreshing first
    /// if it has expired. Never rotates a live code just for viewing.
    fn current_code(&self) -> String {
        self.current_code_info().0
    }

    /// (code, revision, remaining lifetime) for the QR panel.
    fn current_code_info(&self) -> (String, u64, Duration) {
        self.refresh_expired_code();
        let code = self.code.lock().expect("auth");
        (
            code.0.clone(),
            code.2,
            code.1.saturating_duration_since(Instant::now()),
        )
    }

    /// (epoch, revision) as they stand, without refreshing an
    /// expired code: the admin join snapshot revalidates an open
    /// QR panel against this after a socket close/reconnect
    /// missed the retirement notice (M1).
    fn code_epoch_revision(&self) -> (String, u64) {
        (self.epoch.clone(), self.code.lock().expect("auth").2)
    }

    /// Mint a fresh code, retiring the old one (e.g. the QR was seen
    /// by someone it should not have been). Sessions are untouched.
    fn rotate_code(&self) {
        let fresh = {
            let mut code = self.code.lock().expect("auth");
            self.mint_locked(&mut code)
        };
        self.announce("New pairing code", &fresh);
    }

    fn pair(&self, offered: &str, admin: bool, ip: std::net::IpAddr) -> Option<String> {
        {
            let mut attempts = self.attempts.lock().expect("auth");
            let entry = attempts.entry(ip).or_insert((Instant::now(), 0));
            if entry.0.elapsed() > Duration::from_secs(60) {
                *entry = (Instant::now(), 0);
            }
            entry.1 += 1;
            if entry.1 > 10 {
                return None;
            }
        }
        let mut code = self.code.lock().expect("auth");
        if Instant::now() > code.1 {
            // Expired codes regenerate immediately (and on a timer in
            // main), so the PC always shows a code that can pair.
            let fresh = self.mint_locked(&mut code); drop(code); self.announce("Code expired - new code", &fresh);
            return None;
        }
        if offered.trim() != code.0 {
            return None;
        }
        let token = new_token();
        self.sessions.lock().expect("auth").insert(
            token.clone(), (admin, Instant::now() + Duration::from_secs(12 * 3600)));
        // One use always, fixed code included: rotate and show the next
        // code on the gaming PC only.
        let fresh = self.mint_locked(&mut code); drop(code); self.announce("Paired - next code", &fresh);
        Some(token)
    }

    /// Regenerate an expired pairing code and print the new one.
    fn refresh_expired_code(&self) -> bool {
        let mut code = self.code.lock().expect("auth");
        if Instant::now() <= code.1 {
            return false;
        }
        let fresh = self.mint_locked(&mut code); drop(code); self.announce("Code expired - new code", &fresh);
        true
    }

    fn session_valid(&self, token: &str) -> bool {
        self.sessions.lock().expect("auth").get(token)
            .is_some_and(|(_, expiry)| *expiry >= Instant::now())
    }

    fn session(&self, headers: &HeaderMap) -> Option<(String, bool)> {
        self.session_info(headers).map(|(token, admin, _)| (token, admin))
    }

    fn session_info(&self, headers: &HeaderMap) -> Option<(String, bool, Instant)> {
        let cookie = headers.get(header::COOKIE)?.to_str().ok()?;
        let token = cookie.split(';').map(str::trim).find_map(|part| {
            part.strip_prefix(SESSION_COOKIE)?.strip_prefix('=')
        })?;
        let sessions = self.sessions.lock().expect("auth");
        let (admin, expiry) = sessions.get(token)?;
        if *expiry < Instant::now() {
            return None;
        }
        Some((token.to_owned(), *admin, *expiry))
    }

    fn revoke_all(&self) {
        // Lock order matches pair() (code, then sessions): a pair
        // racing this revoke either completes before the clear (and
        // is cleared) or blocks on the code lock and then sees the
        // rotated code. A session minted mid-revoke must not survive.
        let mut code = self.code.lock().expect("auth");
        self.sessions.lock().expect("auth").clear();
        let fresh = self.mint_locked(&mut code); drop(code); self.announce("All devices revoked - new code", &fresh);
        // Live sockets select on this and close immediately.
        let _ = self.revoke_tx.send(());
    }
}

#[derive(Clone)]
struct Shared {
    bundle: Arc<PathBuf>,
    files: Arc<Vec<HashMap<String, Vec<u8>>>>,
    events: mpsc::UnboundedSender<Event>,
    /// Each browser connection gets its own id, and with it its own
    /// virtual deck/device in the app. Never reused within a run.
    next_conn: Arc<AtomicU64>,
    auth: Arc<Auth>,
}

async fn pair(
    State(shared): State<Shared>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<Value>,
) -> Response {
    let admin = addr.ip().is_loopback();
    match body["code"].as_str().and_then(|code| shared.auth.pair(code, admin, addr.ip())) {
        Some(token) => (
            [(
                header::SET_COOKIE,
                format!("{SESSION_COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=43200"),
            )],
            Json(json!({ "paired": true, "admin": admin })),
        )
            .into_response(),
        None => (StatusCode::UNAUTHORIZED, Json(json!({ "paired": false }))).into_response(),
    }
}

async fn whoami(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    match shared.auth.session(&headers) {
        Some((_, admin)) => Json(json!({ "paired": true, "admin": admin })).into_response(),
        None => Json(json!({ "paired": false, "admin": false })).into_response(),
    }
}

async fn revoke(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    match shared.auth.session(&headers) {
        Some((_, true)) => {
            shared.auth.revoke_all();
            Json(json!({ "revoked": true })).into_response()
        }
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

/// Admin pairing panel payload. `url` and every candidate link carry
/// the code in the fragment, same as the QR code, so copying a link
/// pairs with nothing to type; `plain_url` plus `code` is the manual
/// fallback. Local-admin only, never cached (see `pair_qr`).
fn pair_qr_json(
    candidates: &[pairing::Candidate],
    port: u16,
    code: &str,
    revision: u64,
    epoch: &str,
    expires_in: Duration,
) -> Value {
    let best = pairing::recommended(candidates);
    let url = best.map(|c| pairing::pairing_url(c, port, code));
    let qr = url.as_deref().and_then(pairing::qr_rows);
    json!({
        "code": code,
        "revision": revision,
        "epoch": epoch,
        "expires_in_ms": expires_in.as_millis() as u64,
        "url": url,
        "plain_url": best.map(|c| c.url(port)),
        "qr": qr,
        "candidates": candidates.iter().filter(|c| c.qr_eligible()).map(|c| json!({
            "url": pairing::pairing_url(c, port, code),
            "label": c.label(),
            "recommended": best.is_some_and(|b| b.ip == c.ip),
        })).collect::<Vec<_>>(),
    })
}

/// Pairing QR for the local-admin page only. The code is a bearer
/// credential for 10 minutes: unpaired and LAN (non-admin) sessions get
/// nothing, and the response is never cached.
async fn pair_qr(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    match shared.auth.session(&headers) {
        Some((_, true)) => {
            let (code, revision, expires_in) = shared.auth.current_code_info();
            let display = shared.auth.display.lock().expect("auth");
            let (candidates, port) = match display.as_ref() {
                Some((c, p)) => (c.clone(), *p),
                None => (Vec::new(), 8642),
            };
            drop(display);
            (
                [(header::CACHE_CONTROL, "no-store")],
                Json(pair_qr_json(&candidates, port, &code, revision,
                    &shared.auth.epoch, expires_in)),
            )
                .into_response()
        }
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

async fn pair_qr_rotate(State(shared): State<Shared>, headers: HeaderMap) -> Response {
    match shared.auth.session(&headers) {
        Some((_, true)) => {
            shared.auth.rotate_code();
            pair_qr(State(shared), headers).await
        }
        _ => StatusCode::FORBIDDEN.into_response(),
    }
}

// M1: there is deliberately no endpoint that reveals the
// telemetry passphrase. It is write-only: no HTTP surface returns
// it, to admins either; the inspector only learns whether one
// is set (passphrase_set).

const MANIFEST: &str = r##"{
  "name": "Voidglass Touch",
  "short_name": "Voidglass",
  "description": "Unofficial touchscreen MFD for Star Citizen",
  "start_url": "/",
  "display": "fullscreen",
  "background_color": "#0d1116",
  "theme_color": "#0d1116",
  "icons": [
    { "src": "/icon-256.png", "sizes": "256x256", "type": "image/png", "purpose": "any" },
    { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png", "purpose": "any maskable" }
  ]
}"##;
/// Original Voidglass mark (tools/brand/voidglass_mark.svg, rendered
/// into the bundle art by xtask brand-art). No CIG branding.
const ICON_256: &[u8] = include_bytes!("../../com.cloudimperiumgames.stardeck.sdPlugin/imgs/plugin.png");
const ICON_512: &[u8] = include_bytes!("../../com.cloudimperiumgames.stardeck.sdPlugin/imgs/plugin@2x.png");

async fn web_manifest() -> Response {
    ([(header::CONTENT_TYPE, "application/manifest+json")], MANIFEST).into_response()
}
async fn icon_256() -> Response {
    ([(header::CONTENT_TYPE, "image/png")], ICON_256).into_response()
}
async fn icon_512() -> Response {
    ([(header::CONTENT_TYPE, "image/png")], ICON_512).into_response()
}

async fn page(
    State(shared): State<Shared>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    match upgrade {
        Ok(upgrade) => {
            // Subscribe to revoke BEFORE checking the session, so a revoke
            // landing between check and join cannot be missed.
            let revoked = shared.auth.revoke_tx.subscribe();
            let (admin, session, expiry) = match shared.auth.session_info(&headers) {
                Some((token, admin, expiry)) => (admin, Some(token), Some(expiry)),
                None => (false, None, None),
            };
            upgrade.on_upgrade(move |socket| inspector(socket, shared, admin, session, expiry, revoked))
        }
        Err(_) => Html(UI).into_response(),
    }
}

async fn inspector(
    socket: WebSocket,
    shared: Shared,
    admin: bool,
    session: Option<String>,
    expiry: Option<Instant>,
    mut revoked: broadcast::Receiver<()>,
) {
    let (mut sink, mut stream) = socket.split();
    // One id per socket: admission and cleanup are per socket, however
    // many contexts it registers.
    let sock = shared.next_conn.fetch_add(1, Ordering::SeqCst) + 1;
    let mut context = None;
    let (outgoing, mut queue) = mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(text) = queue.recv().await {
            if sink.send(BrowserMessage::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    // Live sockets enforce the 12h session expiry and re-check the
    // session still exists, not just at connect time.
    let deadline = expiry.unwrap_or_else(|| Instant::now() + Duration::from_secs(12 * 3600));
    let mut recheck = tokio::time::interval(Duration::from_secs(30));
    loop {
        let message = tokio::select! {
            _ = revoked.recv() => break,
            _ = tokio::time::sleep_until(deadline.into()) => break,
            _ = recheck.tick() => {
                if session.as_deref().is_some_and(|token| !shared.auth.session_valid(token)) {
                    break;
                }
                continue;
            }
            message = stream.next() => match message {
                Some(Ok(message)) => message,
                _ => break,
            },
        };
        let BrowserMessage::Text(text) = message else { continue };
        let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else { continue };
        if value["event"] == "registerPropertyInspector" {
            let uuid = value["uuid"].as_str().unwrap_or_default().to_owned();
            let _ = shared.events.send(Event::InspectorUp(
                sock, uuid.clone(), admin, session.clone(), outgoing.clone()));
            context = Some(uuid);
        } else if let Some(context) = &context {
            let _ = shared.events.send(Event::FromInspector(
                sock, context.clone(), admin, session.clone(), value, outgoing.clone()));
        }
    }
    // All contexts this socket admitted are cleaned up, not just the last.
    let _ = shared.events.send(Event::InspectorDown(sock, admin));
    writer.abort();
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "json" => "application/json",
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript",
        "css" => "text/css",
        _ => "application/octet-stream",
    }
}

fn file_response(path: &str, bytes: Vec<u8>, if_none_match: Option<&str>) -> Response {
    // Bundle files are re-requested constantly (the inspector panel
    // reloads on every assign; slot art on every snapshot), and
    // serving them uncacheable made the panel take seconds to appear
    // under load, competing with everything else. Images cache for a
    // day; code/markup revalidate by ETag, so an updated bundle is
    // never served stale but an unchanged one costs a 304.
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    let etag = format!("\"{:x}-{}\"", hasher.finish(), bytes.len());
    let cache = match path.rsplit('.').next().unwrap_or_default() {
        "png" | "svg" | "gif" | "jpg" | "jpeg" => "private, max-age=86400",
        _ => "no-cache",
    };
    if if_none_match == Some(etag.as_str()) {
        return (
            StatusCode::NOT_MODIFIED,
            [(header::ETAG, etag), (header::CACHE_CONTROL, cache.to_owned())],
        )
            .into_response();
    }
    (
        [
            (header::CONTENT_TYPE, content_type(path).to_owned()),
            (header::CACHE_CONTROL, cache.to_owned()),
            (header::ETAG, etag),
        ],
        bytes,
    )
        .into_response()
}

async fn bundle_file(State(shared): State<Shared>, headers: HeaderMap, UrlPath(path): UrlPath<String>) -> Response {
    if !is_inside_the_bundle(&path) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    for suffix in ["", ".png", ".svg", ".gif", ".jpg", "@2x.png"] {
        let candidate = format!("{path}{suffix}");
        if let Ok(bytes) = tokio::fs::read(shared.bundle.join(&candidate)).await {
            let inm = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok());
            return file_response(&candidate, bytes, inm);
        }
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn profile_file(
    State(shared): State<Shared>,
    headers: HeaderMap,
    UrlPath((index, path)): UrlPath<(usize, String)>,
) -> Response {
    match shared.files.get(index).and_then(|files| files.get(&path)) {
        Some(bytes) => {
            let inm = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok());
            file_response(&path, bytes.clone(), inm)
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn settle(UrlPath(ms): UrlPath<u64>) -> Response {
    tokio::time::sleep(Duration::from_millis(ms.min(30_000))).await;
    file_response("settle.json", b"{}".to_vec(), None)
}

/// Joined onto the bundle directory, so it must stay a plain relative path on every platform.
fn is_inside_the_bundle(path: &str) -> bool {
    !path.is_empty()
        && !path.contains(['\\', ':'])
        && Path::new(path)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

/// The `Host` values a request may carry; empty when deckview listens on every interface.
fn trusted_hosts(host: &str, port: u16) -> Vec<String> {
    match host {
        "127.0.0.1" | "localhost" | "::1" | "[::1]" => ["127.0.0.1", "localhost", "[::1]"]
            .iter()
            .map(|name| format!("{name}:{port}"))
            .collect(),
        "0.0.0.0" | "::" | "[::]" => Vec::new(),
        named => vec![format!("{named}:{port}")],
    }
}

/// A page from another site can reach a local port; only this page may drive the deck.
fn is_trusted(headers: &HeaderMap, hosts: &[String]) -> bool {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    if !hosts.is_empty() && !hosts.iter().any(|trusted| trusted == host) {
        return false;
    }
    headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .is_none_or(|origin| origin == format!("http://{host}"))
}

async fn socket(State(shared): State<Shared>, headers: HeaderMap, upgrade: WebSocketUpgrade) -> Response {
    // Subscribe to revoke BEFORE the session check and before the deck
    // joins, so no revoke can slip between check, join snapshot and the
    // live loop.
    let revoked = shared.auth.revoke_tx.subscribe();
    let Some((session, admin, expiry)) = shared.auth.session_info(&headers) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    upgrade.on_upgrade(move |socket| browser(socket, shared, session, admin, expiry, revoked))
}

async fn browser(
    socket: WebSocket,
    shared: Shared,
    session: String,
    admin: bool,
    expiry: Instant,
    mut revoked: broadcast::Receiver<()>,
) {
    let conn = shared.next_conn.fetch_add(1, Ordering::SeqCst) + 1;
    let (mut sink, mut stream) = socket.split();
    let (direct_tx, mut direct_rx) = mpsc::unbounded_channel::<String>();
    if admin {
        // Pairing-code retirement notices (M02): an open QR panel
        // blanks its code the moment it is used, rotated, expired
        // or revoked, instead of advertising a dead code.
        let mut code_rx = shared.auth.code_tx.subscribe();
        let notice_tx = direct_tx.clone();
        let auth = shared.auth.clone();
        tokio::spawn(async move {
            loop {
                let revision = match code_rx.recv().await {
                    Ok(revision) => revision,
                    // Broadcast lag (M02): notices were dropped,
                    // so this panel may be advertising a retired
                    // code and would hear nothing more. Revalidate
                    // with the current revision instead of dying:
                    // the panel blanks unless it already shows
                    // exactly this revision, and later notices
                    // keep flowing.
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        auth.current_code_info().1
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                };
                if notice_tx
                    .send(json!({ "t": "pair_code", "revision": revision,
                                  "epoch": auth.epoch }).to_string())
                    .is_err()
                {
                    break;
                }
            }
        });
    }
    let (reply, snapshot) = oneshot::channel();
    if shared.events.send(Event::BrowserJoined(conn, session.clone(), admin, reply, direct_tx)).is_err() {
        return;
    }
    let Ok(snapshot) = snapshot.await else { return };
    if sink.send(BrowserMessage::Text(snapshot.into())).await.is_err() {
        let _ = shared.events.send(Event::BrowserLeft(conn));
        return;
    }
    // Only this connection's direct replies are forwarded; there is no
    // shared broadcast another deck's snapshot/slot/flash could leak on.
    let forward = tokio::spawn(async move {
        // Drain whatever is queued and coalesce superseded slot
        // frames, so a settings update is never stuck behind hundreds
        // of dead telemetry repaints on this socket.
        'forward: while let Some(first) = direct_rx.recv().await {
            let mut batch = vec![first];
            while batch.len() < 4096 {
                match direct_rx.try_recv() {
                    Ok(text) => batch.push(text),
                    Err(_) => break,
                }
            }
            for text in coalesce_replies(batch) {
                if sink.send(BrowserMessage::Text(text.into())).await.is_err() {
                    break 'forward;
                }
            }
        }
    });
    let mut recheck = tokio::time::interval(Duration::from_secs(30));
    loop {
        let message = tokio::select! {
            _ = revoked.recv() => break,
            _ = tokio::time::sleep_until(expiry.into()) => break,
            _ = recheck.tick() => {
                if !shared.auth.session_valid(&session) {
                    break;
                }
                continue;
            }
            message = stream.next() => match message {
                Some(Ok(message)) => message,
                _ => break,
            },
        };
        if let BrowserMessage::Text(text) = message {
            if let Ok(value) = serde_json::from_str(text.as_str()) {
                let _ = shared.events.send(Event::FromBrowser(conn, session.clone(), admin, value));
            }
        }
    }
    let _ = shared.events.send(Event::BrowserLeft(conn));
    forward.abort();
}

#[tokio::main]
async fn main() {
    let args = args();
    if args.open && !args.packaged {
        // The .bat launcher path: it sets the title itself; the
        // AppUserModelID is best-effort identity only and does not
        // rebrand the terminal host's taskbar button.
        set_console_identity();
    }
    if args.packaged {
        println!("Voidglass Touch - unofficial touchscreen MFD for Star Citizen");
        println!("Keep this window open while you play. Press Ctrl+C here to stop.");
        println!("Private network only: never port-forward it or allow Public firewall access.");
        println!("Do not share screenshots of pairing codes, links or QR codes.");
        println!();
    }
    let manifest: Value = std::fs::read_to_string(args.bundle.join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str(text.trim_start_matches('\u{feff}')).ok())
        .unwrap_or_else(|| {
            eprintln!(
                "voidglass-touch: {} has no readable manifest.json — run `cargo xtask generate`",
                args.bundle.display()
            );
            pause_before_exit(args.packaged);
            std::process::exit(1)
        });
    let profiles = profile::load_all(&args.bundle);
    if profiles.is_empty() {
        eprintln!("voidglass-touch: no profiles in {}/profiles — run `cargo xtask generate`", args.bundle.display());
        pause_before_exit(args.packaged);
        std::process::exit(1);
    }
    let start = args
        .profile
        .as_deref()
        .and_then(|wanted| profiles.iter().position(|p| p.name == wanted))
        .or_else(|| profiles.iter().position(|p| p.name.contains("Plus")))
        .unwrap_or(0);
    let first_page = profiles[start].pages.first().cloned().unwrap_or_default();
    let files = Arc::new(profiles.iter().map(|p| p.files.clone()).collect::<Vec<_>>());

    let edits_path = args.edits.clone().unwrap_or_else(|| {
        args.bundle
            .parent()
            .unwrap_or(Path::new("."))
            .join("target/deckview/edits.json")
    });
    let (events, mut inbox) = mpsc::unbounded_channel();
    let edits = std::fs::read_to_string(&edits_path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!({}));
    // Plugin-wide settings persist beside the edits file; an
    // explicit --demo overrides the saved demo_mode for this launch
    // only and is never persisted (M6).
    let (globals, persisted_demo, globals_warning) =
        load_globals(&edits_path, args.demo.as_deref());
    let globals_generation = persisted_globals_generation(&edits_path);
    let mut app = App::new(
        args.bundle.clone(),
        args.plugin.clone(),
        args.log_level.clone(),
        manifest,
        profiles,
        View {
            profile: start,
            page: first_page,
            parents: Vec::new(),
        },
        edits_path,
        edits,
        globals,
        persisted_demo,
        args.demo.clone(),
        events.clone(),
    );
    app.globals_generation = globals_generation;
    if let Some(warning) = globals_warning {
        eprintln!("voidglass-touch: {warning}");
        app.push_log(format!("[voidglass-touch] {warning}"));
    }
    app.start_plugin();
    tokio::spawn(watch_binary(args.plugin.clone(), events.clone()));

    let auth = Arc::new(Auth::new(args.pair_code.clone()));
    app.set_auth(Arc::clone(&auth));
    {
        let auth = Arc::clone(&auth);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                auth.refresh_expired_code();
            }
        });
    }
    let shared = Shared {
        bundle: Arc::new(args.bundle.clone()),
        files,
        events: events.clone(),
        next_conn: Arc::new(AtomicU64::new(0)),
        auth: Arc::clone(&auth),
    };
    let router = Router::new()
        .route("/", get(page))
        .route("/pair", post(pair))
        .route("/whoami", get(whoami))
        .route("/revoke", post(revoke))
        .route("/pair-qr", get(pair_qr))
        .route("/pair-qr/rotate", post(pair_qr_rotate))
        .route("/manifest.webmanifest", get(web_manifest))
        .route("/icon-256.png", get(icon_256))
        .route("/icon-512.png", get(icon_512))
        .route("/ws", get(socket))
        .route("/bundle/{*path}", get(bundle_file))
        .route("/profile/{index}/{*path}", get(profile_file))
        .route("/settle/{ms}", get(settle))
        .with_state(shared)
        .layer(middleware::from_fn({
            let hosts = Arc::new(trusted_hosts(&args.host, args.port));
            let auth = Arc::clone(&auth);
            move |request: Request, next: Next| {
                let hosts = Arc::clone(&hosts);
                let auth = Arc::clone(&auth);
                async move {
                    if !is_trusted(request.headers(), &hosts) {
                        return StatusCode::FORBIDDEN.into_response();
                    }
                    // The page shell, pairing and whoami are public; every
                    // data route and socket needs a paired session.
                    let path = request.uri().path();
                    let upgrade = request.headers().contains_key(header::UPGRADE);
                    let public = matches!(path, "/pair" | "/whoami" | "/manifest.webmanifest" | "/icon-256.png" | "/icon-512.png") || (path == "/" && !upgrade);
                    if public || auth.session(request.headers()).is_some() {
                        next.run(request).await
                    } else {
                        StatusCode::UNAUTHORIZED.into_response()
                    }
                }
            }
        }));
    let address = format!("{}:{}", args.host, args.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .unwrap_or_else(|error| {
            eprintln!("voidglass-touch: cannot listen on {address}: {error}");
            eprintln!("Common causes: the port already in use by another copy, or the folder was moved or partly deleted. See README-FIRST.txt.");
            pause_before_exit(args.packaged);
            std::process::exit(1)
        });
    auth.set_display(pairing::candidates_for(&args.host, args.port), args.port);
    // Serve before opening the browser: if the shell handler wedges,
    // the printed This PC link and tablet QR must still work during
    // the opener timeout instead of queueing behind it.
    tokio::spawn(async move {
        let _ = axum::serve(listener, router.into_make_service_with_connect_info::<SocketAddr>()).await;
    });

    if args.log_level == "debug" {
        println!("Debug: plugin {}", args.plugin.display());
        println!("Debug: bundle {}", args.bundle.display());
    }
    if args.open {
        // Code built in, same as every printed link. A valid link
        // consumes its one-use code even for an already paired
        // browser. Use the newest link for the next device. Pairing
        // here prints the next code/QR for the tablet. The code rides
        // in the opener/browser launch argument on this PC only
        // (same-user boundary; one-use, 10 minutes, usually burned
        // seconds after launch).
        let url = format!("http://localhost:{}/#pair={}", args.port, auth.current_code());
        match pairing::open_browser(&url) {
            Ok(()) => println!("Opening browser..."),
            Err(error) => println!(
                "Could not open browser ({error}); use the This PC link above."),
        }
    }
    // A persistent interval, not a fresh sleep per iteration: under
    // a continuous flood the inbox is never quiet for 50 ms, and a
    // recreated sleep would starve the flush forever.
    let mut face_tick = tokio::time::interval(Duration::from_millis(50));
    loop {
        // Face updates flush on a 50 ms tick, a few at a time, so the
        // telemetry flood is capped no matter how fast the plugin
        // repaints; everything else is dispatched as it arrives.
        let first = tokio::select! {
            first = inbox.recv() => match first {
                Some(first) => first,
                None => break,
            },
            _ = face_tick.tick() =>
            {
                // Touchscreen holds without still-down evidence
                // expire here (B04), even when no face is dirty.
                app.expire_held(Instant::now());
                // While anyone is editing, faces yield to the
                // inspector: half the rate keeps the preview
                // live without saturating the browser the save and
                // its confirmation travel through.
                let editing = app.decks.values().any(|deck| deck.editing);
                app.flush_dirty_slots(if editing { 2 } else { 4 });
                continue;
            }
        };
        // Drain the queue and drop superseded plugin face frames
        // before dispatching, so an inspector save queued behind a
        // telemetry flood is applied (and acknowledged) promptly
        // instead of seconds later. Barriers keep control events in
        // their exact relative order; see coalesce_events.
        let mut batch = vec![first];
        while batch.len() < 4096 {
            match inbox.try_recv() {
                Ok(event) => batch.push(event),
                Err(_) => break,
            }
        }
        for event in coalesce_events(batch) {
        match event {
            Event::FromPlugin(boot, text) => app.on_plugin_boot(boot, &text),
            Event::PluginUp(boot, sender) => {
                if boot == app.plugin_boot {
                    app.plugin = Some(sender);
                    app.push_log("[voidglass-touch] plugin connected".to_owned());
                }
            }
            Event::PluginDown(boot, why) => app.plugin_down_boot(boot, why),
            Event::FromBrowser(conn, session, admin, message) => {
                app.on_browser(conn, &session, admin, &message)
            }
            Event::BrowserJoined(conn, session, admin, reply, direct) => {
                app.join(conn, session, admin, reply, direct)
            }
            Event::BrowserLeft(conn) => app.leave(conn),
            Event::InspectorUp(sock, context, admin, session, sender) => {
                app.on_inspector_up(sock, context, admin, session, sender)
            }
            Event::FromInspector(sock, context, admin, session, message, reply_to) => {
                // A save from an inspector that is not admitted (stale
                // context after an assign, cap, revoked session) must
                // still be answered refused, never silently dropped:
                // the panel is waiting to learn whether it saved.
                // Globals get the same bound refusal as settings.
                let handled = app.on_inspector(sock, &context, admin, session.as_deref(), &message);
                if !handled {
                    if let Some(refused) = unadmitted_save_refusal(&message) {
                        let _ = reply_to.send(refused.to_string());
                    }
                }
            }
            Event::InspectorDown(sock, admin) => app.on_inspector_down(sock, admin),
            Event::PluginChanged => {
                app.push_log("[voidglass-touch] the plugin binary changed; restarting it".to_owned());
                app.restart_plugin();
            }
        }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle_path_that_leaves_the_bundle_is_refused() {
        for escape in [
            "../secrets.png",
            "imgs/../../secrets.png",
            "..\\..\\Windows\\win.ini",
            "C:\\Windows\\win.ini",
            "C:/Windows/win.ini",
            "/etc/passwd",
            "\\\\host\\share\\art.png",
            "",
        ] {
            assert!(!is_inside_the_bundle(escape), "{escape} should be refused");
        }
        for inside in [
            "imgs/plugin.png",
            "propertyinspector/pi.html",
            "profiles/a b.png",
        ] {
            assert!(is_inside_the_bundle(inside), "{inside} should be served");
        }
    }

    fn headers(host: Option<&str>, origin: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(host) = host {
            headers.insert(header::HOST, host.parse().expect("header value"));
        }
        if let Some(origin) = origin {
            headers.insert(header::ORIGIN, origin.parse().expect("header value"));
        }
        headers
    }

    #[test]
    fn pairing_is_one_use_and_sessions_gate_access() {
        let auth = Auth::new(Some("123456".to_owned()));
        assert!(auth.pair("000000", false, "127.0.0.1".parse().unwrap()).is_none());
        let token = auth.pair("123456", false, "127.0.0.1".parse().unwrap()).expect("pairs");
        assert!(auth.pair("123456", false, "127.0.0.1".parse().unwrap()).is_none(), "fixed code is one use");
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, format!("{SESSION_COOKIE}={token}").parse().unwrap());
        assert_eq!(auth.session(&headers), Some((token, false)));
        assert!(auth.session(&HeaderMap::new()).is_none());
        auth.revoke_all();
        assert!(auth.session(&headers).is_none());
    }

    #[test]
    fn dangerous_actions_are_recognised_by_game_action_id() {
        let slot = |settings: Value| Slot {
            context: "c".to_owned(),
            input_rev: 1,
            render_rev: 1,
            action: Action {
                controller: "Keypad".to_owned(), column: 0, row: 0,
                uuid: "x.trigger".to_owned(), name: String::new(),
                settings, states: Vec::new(),
            },
            state: 0, images: HashMap::new(), titles: HashMap::new(),
            feedback: Map::new(), layout: None,
        };
        for action in DANGEROUS {
            assert_eq!(App::dangerous(&slot(json!({ "action": action }))), Some(action));
        }
        assert_eq!(App::dangerous(&slot(json!({ "action": "v_lights" }))), None);
    }

    #[test]
    fn only_this_page_on_this_machine_may_drive_the_deck() {
        let local = trusted_hosts("127.0.0.1", 8642);
        for host in ["127.0.0.1:8642", "localhost:8642", "[::1]:8642"] {
            assert!(is_trusted(&headers(Some(host), None), &local), "{host}");
            let origin = format!("http://{host}");
            assert!(
                is_trusted(&headers(Some(host), Some(&origin)), &local),
                "{host}"
            );
        }
        for (host, origin) in [
            (Some("127.0.0.1:8642"), Some("https://evil.example")),
            (Some("127.0.0.1:8642"), Some("http://localhost:8642")),
            (Some("evil.example:8642"), Some("http://evil.example:8642")),
            (Some("evil.example:8642"), None),
            (None, None),
        ] {
            assert!(
                !is_trusted(&headers(host, origin), &local),
                "{host:?} {origin:?}"
            );
        }

        let everywhere = trusted_hosts("0.0.0.0", 8642);
        assert!(is_trusted(
            &headers(Some("10.0.0.5:8642"), Some("http://10.0.0.5:8642")),
            &everywhere
        ));
        assert!(!is_trusted(
            &headers(Some("10.0.0.5:8642"), Some("http://evil.example")),
            &everywhere
        ));
    }

    // --- per-device decks -------------------------------------------------
    // A recording plugin channel counts exactly what would be sent, so
    // routing claims are proved by counts and contexts, not by prose.

    const TRIGGER: &str = "com.cloudimperiumgames.stardeck.trigger";

    fn test_action(column: u32, game_action: &str) -> Action {
        Action {
            controller: "Keypad".to_owned(),
            column,
            row: 0,
            uuid: TRIGGER.to_owned(),
            name: String::new(),
            settings: json!({ "action": game_action }),
            states: Vec::new(),
        }
    }

    fn test_profile(name: &str, model: &str, pages: Vec<(&str, Vec<Action>)>) -> Profile {
        Profile {
            name: name.to_owned(),
            model: model.to_owned(),
            pages: pages.iter().map(|(id, _)| id.to_string()).collect(),
            page_map: pages
                .into_iter()
                .map(|(id, actions)| {
                    (
                        id.to_owned(),
                        profile::Page { dir: id.to_owned(), name: id.to_owned(), actions },
                    )
                })
                .collect(),
            files: HashMap::new(),
        }
    }

    fn test_app() -> (App, mpsc::UnboundedReceiver<String>) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        // Live by default: press/hold mechanics are live-game
        // behaviour, and demo now forwards no game press at all.
        // Tests about demo set the mode explicitly.
        test_app_at(
            std::env::temp_dir().join(format!("voidglass-touch-test-{}-{n}.json", std::process::id())),
            json!({ "demo_mode": "off" }),
        )
    }

    /// A test deck on a named edits file with named globals, so a
    /// restart test can rebuild the app from the real files on disk
    /// exactly as main does.
    fn test_app_at(edits_path: PathBuf, globals: Value)
        -> (App, mpsc::UnboundedReceiver<String>)
    {
        let (events, _inbox) = mpsc::unbounded_channel();
        let (plugin_tx, plugin_rx) = mpsc::unbounded_channel();
        let mut app = App::new(
            PathBuf::from("/nonexistent-bundle"),
            PathBuf::from("/nonexistent-plugin"),
            "info".to_owned(),
            json!({
                "UUID": "com.cloudimperiumgames.stardeck", "Version": "0",
                "Actions": [{ "UUID": TRIGGER, "Name": "Trigger",
                              "Controllers": ["Keypad", "Encoder"], "States": [{}],
                              "Icon": "imgs/actions/trigger",
                              "Tooltip": "Fire a Star Citizen action." },
                            { "UUID": "com.cloudimperiumgames.stardeck.page-nav",
                              "Name": "Page", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.gauge",
                              "Name": "Gauge", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.master-mode",
                              "Name": "Master Mode", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.operator-mode",
                              "Name": "Operator Mode", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.status",
                              "Name": "Status", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.navigation",
                              "Name": "Navigation", "Controllers": ["Keypad"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.encoder-master-mode",
                              "Name": "Master Mode Dial", "Controllers": ["Encoder"], "States": [{}] },
                            { "UUID": "com.cloudimperiumgames.stardeck.encoder-navigation",
                              "Name": "Navigation Dial", "Controllers": ["Encoder"], "States": [{}] }],
            }),
            vec![
                test_profile("Alpha", "20GBD9901", vec![
                    ("a1", vec![test_action(0, "v_lights"), test_action(1, "v_eject")]),
                    ("a2", vec![test_action(0, "v_lights")]),
                ]),
                test_profile("Beta", "20GAT9901", vec![
                    ("b1", vec![test_action(0, "v_lights"), test_action(1, "v_eject")]),
                ]),
            ],
            View { profile: 0, page: "a1".to_owned(), parents: Vec::new() },
            edits_path,
            json!({}),
            globals.clone(),
            globals["demo_mode"].as_str().unwrap_or("off").to_owned(),
            None,
            events,
        );
        app.plugin = Some(plugin_tx);
        app.plugin_status = "running".to_owned();
        (app, plugin_rx)
    }

    fn join_deck(app: &mut App, conn: u64, session: &str, admin: bool)
        -> (Value, mpsc::UnboundedReceiver<String>)
    {
        let (reply_tx, mut reply_rx) = oneshot::channel();
        let (direct_tx, direct_rx) = mpsc::unbounded_channel();
        app.join(conn, session.to_owned(), admin, reply_tx, direct_tx);
        let snapshot = serde_json::from_str(&reply_rx.try_recv().expect("join replies")).unwrap();
        (snapshot, direct_rx)
    }

    fn drain(rx: &mut mpsc::UnboundedReceiver<String>) -> Vec<Value> {
        let mut out = Vec::new();
        while let Ok(text) = rx.try_recv() {
            out.push(serde_json::from_str(&text).unwrap());
        }
        out
    }

    fn count(messages: &[Value], event: &str) -> usize {
        messages.iter().filter(|m| m["event"] == event).count()
    }

    /// H2 cancellations: sendToPlugin messages carrying
    /// cancel_press (one context) or cancel_all_presses (every
    /// hold). A cancellation must never arrive as keyUp/dialUp.
    fn cancels(messages: &[Value]) -> Vec<&Value> {
        messages.iter().filter(|m| m["event"] == "sendToPlugin"
            && (m["payload"].get("cancel_press").is_some()
                || m["payload"]["cancel_all_presses"] == true)).collect()
    }

    fn press(app: &mut App, conn: u64, session: &str, key: &str, down: bool) {
        static NEXT_GESTURE: AtomicU64 = AtomicU64::new(1);
        let gen = app.decks[&conn].generation;
        let mode_rev = app.mode_revision;
        let input_rev = app.decks[&conn].slots.get(key).map(|s| s.input_rev);
        let gesture = if down {
            format!("test-gesture-{}", NEXT_GESTURE.fetch_add(1, Ordering::SeqCst))
        } else {
            app.decks[&conn].held.get(key).map(|h| h.gesture.clone())
                .unwrap_or_else(|| "test-gesture-none".to_owned())
        };
        app.on_browser(conn, session, false,
            &json!({ "t": "key", "key": key, "down": down, "gen": gen,
                     "mode_rev": mode_rev, "input_rev": input_rev,
                     "gesture": gesture }));
    }

    /// Stamp a direct browser input with the deck's current
    /// generation/mode/input revisions and a fresh gesture, as the
    /// shell does.
    fn stamped(app: &App, conn: u64, key: &str, mut message: Value) -> Value {
        static NEXT_GESTURE: AtomicU64 = AtomicU64::new(100_000);
        message["gen"] = json!(app.decks[&conn].generation);
        message["mode_rev"] = json!(app.mode_revision);
        message["input_rev"] = json!(app.decks[&conn].slots.get(key).map(|s| s.input_rev));
        if message.get("gesture").is_none() {
            message["gesture"] = json!(format!("test-gesture-{}",
                NEXT_GESTURE.fetch_add(1, Ordering::SeqCst)));
        }
        message
    }

    fn view(app: &mut App, conn: u64, session: &str, profile: usize, page: &str) {
        app.on_browser(conn, session, false,
            &json!({ "t": "view", "profile": profile, "page": page }));
    }

    fn context_of(app: &App, conn: u64, key: &str) -> String {
        app.decks[&conn].slots[key].context.clone()
    }

    #[test]
    fn device_ids_are_unique_per_connection_and_model() {
        assert_ne!(device_id(1, "20GBD9901"), device_id(2, "20GBD9901"));
        assert_ne!(device_id(1, "20GBD9901"), device_id(1, "20GAT9901"));
        assert_eq!(device_id(1, "20GBD9901"), device_id(1, "20GBD9901"));
    }

    #[test]
    fn placed_actions_seed_and_heal_their_binding() {
        // The four types that render blank/Unknown unbound seed the
        // binding the inspector shows; the rest render from {}.
        assert_eq!(default_settings(TRIGGER), json!({ "action_name": "v_lights" }));
        assert_eq!(default_settings("com.cloudimperiumgames.stardeck.state-toggle"),
            json!({ "field_id": "gear" }));
        assert_eq!(default_settings("com.cloudimperiumgames.stardeck.gauge"),
            json!({ "field_id": "shields" }));
        assert_eq!(default_settings("com.cloudimperiumgames.stardeck.annunciator"),
            json!({ "field_id": "ann_pwr" }));
        assert_eq!(default_settings("com.cloudimperiumgames.stardeck.boost"), json!({}));
        // Healing preserves every other setting (the tester's Test label,
        // glyph style, danger colour, glow border) and a real choice.
        let broken = json!({ "icon_style": "glyph_label", "label_text": "Test",
            "label_size": "xl", "border": "glow" });
        let healed = healed_settings(TRIGGER, &broken);
        assert_eq!(healed["action_name"], "v_lights");
        assert_eq!(healed["label_text"], "Test");
        assert_eq!(healed["border"], "glow");
        let chosen = json!({ "action_name": "v_gear" });
        assert_eq!(healed_settings(TRIGGER, &chosen), chosen);
        let blank = json!({ "field_id": "  " });
        assert_eq!(healed_settings("com.cloudimperiumgames.stardeck.state-toggle", &blank)["field_id"], "gear");

        // Assign seeds, and a settings save without the binding heals
        // before it persists or reaches the plugin.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:2,0",
            "uuid": TRIGGER, "gen": gen }));
        assert_eq!(app.decks[&1].slots["k:2,0"].action.settings["action_name"], "v_lights",
            "a newly placed Trigger is bound from the first moment");
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:2,0", "gen": gen,
            "settings": { "label_text": "Test", "icon_style": "glyph_label" } }));
        assert_eq!(app.decks[&1].slots["k:2,0"].action.settings["action_name"], "v_lights",
            "a save missing the binding heals instead of blanking the face");
        assert_eq!(app.decks[&1].slots["k:2,0"].action.settings["label_text"], "Test");
        let sent = drain(&mut plugin);
        // The rebind rotates the context (B1): the plugin is
        // told the healed settings on the new instance's
        // willAppear, never a same-context didReceiveSettings.
        let did = sent.iter().filter(|m| m["event"] == "willAppear").last().expect("plugin told");
        assert_eq!(did["payload"]["settings"]["action_name"], "v_lights");
    }

    #[test]
    fn a_reconnected_inspector_takes_over_only_under_the_same_session() {
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx1, _rx1) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx1);
        assert_eq!(app.inspectors[&ctx].sock, 100);
        // A different session cannot steal the context.
        let (tx2, _rx2) = mpsc::unbounded_channel();
        app.on_inspector_up(101, ctx.clone(), true, Some("sB".to_owned()), tx2);
        assert_eq!(app.inspectors[&ctx].sock, 100, "different session refused");
        // The same session reconnecting (socket dropped, panel still
        // open) takes over, and the old socket closing afterwards
        // does not evict its replacement.
        let (tx3, mut rx3) = mpsc::unbounded_channel();
        app.on_inspector_up(102, ctx.clone(), true, Some("sA".to_owned()), tx3);
        assert_eq!(app.inspectors[&ctx].sock, 102, "same session reconnects");
        app.on_inspector_down(100, true);
        assert_eq!(app.inspectors[&ctx].sock, 102, "old socket close evicts nobody");
        app.on_inspector(102, &ctx, true, Some("sA"), &json!({ "event": "getSettings" }));
        assert_eq!(drain(&mut rx3).len(), 1, "reconnected inspector actually works");
    }

    #[test]
    fn face_flood_coalescing_never_delays_or_reorders_control() {
        // 300 superseded face frames, an inspector save, 300 more:
        // only the latest frame per context survives each run, and
        // the save keeps its exact position between the runs.
        let face = |ctx: &str, n: u32| Event::FromPlugin(1, json!({
            "event": "setImage", "context": ctx,
            "payload": { "image": format!("data:{n}") },
        }).to_string());
        let mut batch: Vec<Event> = (0..300).map(|n| face(if n % 2 == 0 { "A" } else { "B" }, n)).collect();
        let (reply_tx, _reply_rx) = mpsc::unbounded_channel();
        batch.push(Event::FromInspector(7, "A".to_owned(), true, None,
            json!({ "event": "setSettings", "payload": { "field_id": "pwr_engines" } }), reply_tx));
        batch.extend((300..600).map(|n| face(if n % 2 == 0 { "A" } else { "B" }, n)));
        let out = coalesce_events(batch);
        assert_eq!(out.len(), 5, "latest A + latest B, the save, latest A + latest B");
        let kinds: Vec<String> = out.iter().map(|e| match e {
            Event::FromPlugin(_, text) => {
                let v: Value = serde_json::from_str(text).unwrap();
                format!("{}:{}", v["context"].as_str().unwrap(), v["payload"]["image"].as_str().unwrap())
            }
            Event::FromInspector(_, _, _, _, m, _) => format!("inspector:{}", m["payload"]["field_id"].as_str().unwrap()),
            _ => "other".to_owned(),
        }).collect();
        assert_eq!(kinds, ["A:data:298", "B:data:299", "inspector:pwr_engines", "A:data:598", "B:data:599"]);

        // setFeedback merges (later keys win); setState/setFeedbackLayout
        // and non-face plugin events are barriers nothing crosses.
        let fb = |payload: Value| Event::FromPlugin(1, json!({
            "event": "setFeedback", "context": "E", "payload": payload,
        }).to_string());
        let out = coalesce_events(vec![
            fb(json!({ "a": 1, "b": 1 })),
            fb(json!({ "b": 2 })),
            Event::FromPlugin(1, json!({ "event": "setState", "context": "E",
                "payload": { "state": 1 } }).to_string()),
            fb(json!({ "a": 3 })),
        ]);
        assert_eq!(out.len(), 3);
        match &out[0] {
            Event::FromPlugin(_, text) => {
                let v: Value = serde_json::from_str(text).unwrap();
                assert_eq!(v["payload"], json!({ "a": 1, "b": 2 }), "feedback merged");
            }
            _ => panic!("feedback first"),
        }

        // Reply queue: latest slot per key, snapshot supersedes queued
        // slots, control replies keep position.
        let slot = |key: &str, field: &str| json!({ "t": "slot",
            "slot": { "key": key, "settings": { "field_id": field } } }).to_string();
        let out = coalesce_replies(vec![
            slot("k:8,2", "gear"), slot("k:0,0", "x"), slot("k:8,2", "gear"),
            json!({ "t": "generation", "generation": 9 }).to_string(),
            slot("k:8,2", "pwr_engines"),
            json!({ "t": "snapshot" }).to_string(),
            slot("k:8,2", "doors_open"),
        ]);
        let kinds: Vec<String> = out.iter().map(|text| {
            let v: Value = serde_json::from_str(text).unwrap();
            match v["t"].as_str().unwrap() {
                "slot" => format!("slot:{}", v["slot"]["settings"]["field_id"].as_str().unwrap()),
                other => other.to_owned(),
            }
        }).collect();
        assert_eq!(kinds, ["generation", "snapshot", "slot:doors_open"],
            "pre-snapshot slots superseded; control order kept");
    }

    #[test]
    fn face_updates_are_rate_limited_but_settings_bypass() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        // A flood of face frames for two slots queues one entry each.
        for n in 0..100 {
            app.slot_changed(1, "k:0,0");
            app.slot_changed(1, "k:1,0");
            let _ = n;
        }
        assert_eq!(app.dirty_slots.len(), 2, "one queued update per slot");
        assert!(drain(&mut direct).is_empty(), "nothing sent until the tick");
        app.flush_dirty_slots(1);
        assert_eq!(drain(&mut direct).len(), 1, "budget honoured");
        // A settings change sends immediately and drops the queued
        // face update for that slot.
        let saved = app.apply_settings(1, "k:1,0", json!({ "field_id": "gear" }), true);
        assert!(saved.is_some());
        let sent = drain(&mut direct);
        assert!(sent.iter().any(|m| m["t"] == "slot"
            && m["slot"]["settings"]["field_id"] == "gear"),
            "settings update bypasses the face queue: {sent:?}");
        assert!(app.dirty_slots.is_empty(), "queued face superseded by settings update");
    }

    #[test]
    fn inspector_saves_are_acknowledged_saved_or_refused() {
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        // A good save acks with the persisted settings.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "payload": { "field_id": "pwr_engines" },
        }));
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassSettingsSaved")
            .expect("saved ack sent");
        assert_eq!(ack["payload"]["settings"]["field_id"], "pwr_engines");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["field_id"], "pwr_engines");
        // A malformed save acks refused and changes nothing: the panel
        // can never be left believing it saved.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "payload": "not an object",
        }));
        let replies = drain(&mut rx);
        assert!(replies.iter().any(|m| m["event"] == "voidglassSettingsRefused"),
            "refused ack sent: {replies:?}");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["field_id"], "pwr_engines",
            "refused save changed nothing");
    }

    #[test]
    fn inspector_global_saves_are_acknowledged_and_persist() {
        // Fix round 3: global saves (key_intro, theme, …) were
        // untracked — no ack, so the shell could not wait for a
        // queued global and Done destroyed it silently. The deck now
        // acks every inspector global save bound to its sequence,
        // like setSettings, and refuses a malformed one out loud.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "key_intro": "scan",
                         "key_intro_color": "#ff0000",
                         "theme_source": "pinned", "theme_pinned": "drake",
                         "theme_custom": { "drake": { "accent": "#123456" } } },
        }));
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassGlobalsSaved")
            .expect("globals saved ack sent");
        assert_eq!(ack["payload"]["save_seq"], 3, "ack bound to its save: {ack}");
        assert_eq!(ack["payload"]["settings"]["key_intro"], "scan");
        assert_eq!(app.globals["key_intro"], "scan", "global persisted on the deck");
        assert_eq!(app.globals["key_intro_color"], "#ff0000");
        assert_eq!(ack["payload"]["settings"]["theme_source"], "pinned");
        assert_eq!(app.globals["theme_custom"]["drake"]["accent"], "#123456",
            "nested theme tweaks persist through the ack");
        // The plugin and the shell both hear the new globals.
        let to_plugin = drain(&mut plugin);
        assert!(to_plugin.iter().any(|m| m["event"] == "didReceiveGlobalSettings"
            && m["payload"]["settings"]["key_intro"] == "scan"),
            "plugin told: {to_plugin:?}");
        let to_shell = drain(&mut direct);
        assert!(to_shell.iter().any(|m| m["t"] == "globals"
            && m["globals"]["key_intro"] == "scan"),
            "shell echo carries the persisted global: {to_shell:?}");
        // A replay of the same save (ack lost, panel resent) acks
        // again and changes nothing.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "key_intro": "scan",
                         "key_intro_color": "#ff0000",
                         "theme_source": "pinned", "theme_pinned": "drake",
                         "theme_custom": { "drake": { "accent": "#123456" } } },
        }));
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassGlobalsSaved"), 1, "replay acked");
        assert_eq!(app.globals["key_intro"], "scan");
        // A malformed global save refuses bound, changes nothing.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 4,
            "payload": "not an object",
        }));
        let replies = drain(&mut rx);
        let refused = replies.iter().find(|m| m["event"] == "voidglassGlobalsRefused")
            .expect("globals refused ack sent");
        assert_eq!(refused["payload"]["save_seq"], 4, "refusal bound: {refused}");
        assert_eq!(app.globals["key_intro"], "scan", "refused save changed nothing");
        // The refusal echoes the authoritative globals so the panel
        // reverts to them instead of resurrecting the refused change
        // on its next unrelated save.
        assert_eq!(refused["payload"]["current"]["key_intro"], "scan",
            "refusal echoes the globals still in force: {refused}");
        assert_eq!(refused["payload"]["current"]["theme_source"], "pinned");
    }

    #[test]
    fn an_inspector_global_save_reaches_every_other_inspector() {
        // A second panel opened before a tweak must not keep a
        // stale snapshot indefinitely: its next theme save would
        // wipe tweaks it never saw. The sender gets its ack, not
        // an echo over any newer local change.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        let other_ctx = context_of(&app, 1, "k:1,0");
        app.on_inspector_up(101, other_ctx, true, Some("sA".to_owned()), tx2);
        drain(&mut rx); drain(&mut rx2);
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "theme_source": "custom",
                         "theme_custom": { "custom": { "accent": "#ff69b4" } } },
        }));
        let sender = drain(&mut rx);
        assert_eq!(count(&sender, "voidglassGlobalsSaved"), 1, "sender acked");
        assert_eq!(count(&sender, "didReceiveGlobalSettings"), 0,
            "sender not echoed over itself: {sender:?}");
        let other = drain(&mut rx2);
        assert!(other.iter().any(|m| m["event"] == "didReceiveGlobalSettings"
            && m["payload"]["settings"]["theme_custom"]["custom"]["accent"] == "#ff69b4"),
            "other panel told the new globals: {other:?}");
    }

    #[test]
    fn custom_theme_tweaks_survive_omission_and_delete_only_on_explicit_null() {
        // A snapshot from a panel that had not received the tweaks
        // (or a mode switch racing a Customize pick) omits
        // theme_custom: that must not wipe custom themes. The
        // panel's reset sends an explicit null, which deletes.
        let (mut app, _plugin) = test_app();
        app.set_globals(json!({
            "demo_mode": "off", "theme_source": "custom",
            "theme_custom": { "custom": { "accent": "#ff69b4" } },
        })).expect("globals save");
        app.set_globals(json!({
            "demo_mode": "off", "theme_source": "default",
        })).expect("mode switch save");
        assert_eq!(app.globals["theme_custom"]["custom"]["accent"], "#ff69b4",
            "omission preserved the custom tweak");
        app.set_globals(json!({
            "demo_mode": "off", "theme_source": "custom",
        })).expect("back to custom");
        assert_eq!(app.globals["theme_custom"]["custom"]["accent"], "#ff69b4");
        app.set_globals(json!({
            "demo_mode": "off", "theme_source": "custom", "theme_custom": null,
        })).expect("reset save");
        assert!(app.globals.get("theme_custom").is_none(),
            "explicit null deleted the tweaks: {}", app.globals);
    }

    #[test]
    fn global_settings_survive_a_restart_via_the_globals_file() {
        // Medium (25 Dec 2026 audit): globals acked "Saved" but
        // lived only in memory — key_intro and the passphrase were
        // gone after a restart while per-key edits survived. The
        // ack must now mean the globals file beside the edits file
        // holds them, and a fresh app built from that file (as
        // main builds it) must come up with them.
        let (mut app, mut plugin) = test_app();
        let edits_path = app.edits_path.clone();
        let globals_file = globals_path_for(&edits_path);
        let _ = std::fs::remove_file(&globals_file);
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        let (_, mut direct_lan) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin); drain(&mut direct); drain(&mut direct_lan);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "key_intro": "wipe",
                         "theme_source": "pinned", "theme_pinned": "anvil",
                         "passphrase": "restart-secret" },
        }));
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassGlobalsSaved"), 1,
            "global save acked: {replies:?}");
        assert!(!format!("{replies:?}").contains("restart-secret"),
            "ack carries no passphrase");
        let shell = drain(&mut direct);
        let lan = drain(&mut direct_lan);
        assert!(shell.iter().any(|m| m["globals"]["key_intro"] == "wipe"),
            "shell echo carries key_intro: {shell:?}");
        assert!(!format!("{shell:?}{lan:?}").contains("restart-secret"),
            "no shell/LAN surface carries the passphrase");
        assert!(lan.iter().all(|m| m["globals"].get("key_intro").is_none()),
            "LAN decks get no key_intro: {lan:?}");
        assert!(lan.iter().any(|m| m["globals"]["theme_pinned"] == "anvil"),
            "LAN decks do get the Appearance theme: {lan:?}");
        assert!(!app.log.iter().any(|line| line.contains("restart-secret")),
            "log carries no passphrase");
        drain(&mut plugin);
        // On disk before the ack could mean anything: the globals
        // file holds key_intro, the passphrase (deliberately, at
        // rest, local only) and the demo mode.
        let on_disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&globals_file).expect("globals file written")).unwrap();
        assert_eq!(on_disk["key_intro"], "wipe");
        assert_eq!(on_disk["passphrase"], "restart-secret");
        assert_eq!(on_disk["demo_mode"], "off");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&globals_file).unwrap()
                .permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "globals file is owner-only");
        }
        // The Telemetry selector persists too, and the plugin's
        // installed-decks write merges without wiping anything.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "deaths" } }));
        drain(&mut plugin); drain(&mut direct); drain(&mut direct_lan);
        app.on_plugin(&json!({ "event": "setGlobalSettings",
            "payload": { "installed_decks": ["20GBD9901"] } }).to_string());
        drain(&mut direct); drain(&mut direct_lan);
        assert_eq!(app.globals["key_intro"], "wipe",
            "plugin write did not wipe key_intro by omission");
        assert_eq!(app.globals["passphrase"], "restart-secret");
        assert_eq!(app.globals["demo_mode"], "deaths");
        // Reset edits clears layout edits only: plugin-wide
        // settings (passphrase included) are kept, as the UI and
        // README now say.
        app.bundle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(BUNDLE_NAME);
        app.on_browser(1, "sA", true, &json!({ "t": "reset" }));
        drain(&mut direct); drain(&mut direct_lan); drain(&mut plugin);
        assert!(globals_file.is_file(), "reset edits kept the globals file");
        assert_eq!(app.globals["key_intro"], "wipe", "reset edits kept globals");
        drop(app);
        // Restart: rebuild from the real files exactly as main does.
        let (globals, persisted_demo, warning) = load_globals(&edits_path, None);
        assert!(warning.is_none(), "clean load: {warning:?}");
        assert_eq!(persisted_demo, "deaths", "no override: persisted is effective");
        let (mut fresh, _plugin) = test_app_at(edits_path.clone(), globals);
        let (snap, _direct) = join_deck(&mut fresh, 1, "sA", true);
        assert_eq!(snap["globals"]["key_intro"], "wipe",
            "key_intro survived the restart");
        assert_eq!(snap["globals"]["demo_mode"], "deaths",
            "the selector's demo mode survived the restart");
        assert!(snap["globals"].get("passphrase").is_none(),
            "snapshot still carries no passphrase");
        let (snap_lan, _direct_lan) = join_deck(&mut fresh, 2, "sB", false);
        assert_eq!(snap_lan["globals"], json!({
                "demo_mode": "deaths", "theme_source": "pinned", "theme_pinned": "anvil" }),
            "LAN snapshot is demo_mode plus theme after restart");
        let inspector = fresh.inspector_globals();
        assert_eq!(inspector["key_intro"], "wipe");
        assert_eq!(inspector["passphrase_set"], true,
            "passphrase_set survived the restart");
        assert!(inspector.get("passphrase").is_none(),
            "inspector surface carries no passphrase value");
        assert_eq!(fresh.globals["passphrase"], "restart-secret",
            "the passphrase itself is loaded for the plugin");
        assert!(!fresh.log.iter().any(|line| line.contains("restart-secret")));
        // An explicit --demo wins for that launch without touching
        // the saved mode or the other globals.
        let (overridden, persisted_demo, warning) = load_globals(&edits_path, Some("off"));
        assert!(warning.is_none());
        assert_eq!(overridden["demo_mode"], "off", "explicit --demo wins");
        assert_eq!(persisted_demo, "deaths",
            "the persisted mode is reported separately from the override (M6)");
        assert_eq!(overridden["key_intro"], "wipe");
        let on_disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&globals_file).unwrap()).unwrap();
        assert_eq!(on_disk["demo_mode"], "deaths",
            "the override did not rewrite the saved mode");
        let _ = std::fs::remove_file(&globals_file);
        let _ = std::fs::remove_file(&edits_path);
    }

    #[test]
    fn a_failed_globals_write_refuses_instead_of_acking_saved() {
        // Ack only after persisted: with the globals path blocked
        // (a directory where the file belongs, so the atomic
        // rename must fail even as root), an inspector save and a
        // selector change both refuse, change nothing, tell the
        // plugin nothing, and leak no passphrase.
        let (mut app, mut plugin) = test_app();
        let globals_file = globals_path_for(&app.edits_path);
        let _ = std::fs::remove_file(&globals_file);
        std::fs::create_dir(&globals_file).unwrap();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx); drain(&mut plugin);
        let save = json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "demo_mode": "off", "key_intro": "wipe",
                         "passphrase": "blocked-secret" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &save);
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassGlobalsSaved"), 0,
            "no Saved ack for an unpersisted save: {replies:?}");
        let refused = replies.iter()
            .find(|m| m["event"] == "voidglassGlobalsRefused")
            .expect("bound refusal sent");
        assert_eq!(refused["payload"]["save_seq"], 1, "refusal bound");
        assert_eq!(refused["payload"]["current"],
            json!({ "demo_mode": "off", "passphrase_set": false,
                    "voidglass_globals_generation": 0 }),
            "disk-full refusal echoes the authoritative globals, redacted: {refused}");
        assert!(!format!("{replies:?}").contains("blocked-secret"),
            "refusal carries no passphrase");
        assert_eq!(app.globals, json!({ "demo_mode": "off" }),
            "failed write changed nothing in memory");
        assert!(drain(&mut plugin).is_empty(), "plugin told nothing");
        assert!(!format!("{:?}", drain(&mut direct)).contains("wipe"),
            "shell echo claimed no new globals");
        assert!(!app.log.iter().any(|line| line.contains("blocked-secret")),
            "log carries no passphrase");
        // The selector refuses the same way and reverts by echo.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "data" } }));
        let reply = drain(&mut direct);
        assert!(reply.iter().any(|m| m["t"] == "refused"
            && m["demo_mode"] == "data"),
            "refusal bound to the requested mode (M3): {reply:?}");
        assert!(reply.iter().any(|m| m["t"] == "globals"
            && m["globals"]["demo_mode"] == "off"),
            "echo reverts the selector to the mode in force: {reply:?}");
        assert_eq!(app.globals["demo_mode"], "off");
        assert!(drain(&mut plugin).is_empty(), "plugin told nothing");
        // Unblocked, the same save (same id) lands and acks: the
        // refusal recorded no history entry to dedupe against.
        std::fs::remove_dir(&globals_file).unwrap();
        app.on_inspector(100, &ctx, true, Some("sA"), &save);
        assert_eq!(count(&drain(&mut rx), "voidglassGlobalsSaved"), 1,
            "retry after refusal saves");
        assert_eq!(app.globals["key_intro"], "wipe");
        assert!(globals_file.is_file(), "retry persisted");
        let _ = std::fs::remove_file(&globals_file);
    }

    #[test]
    fn missing_and_corrupt_globals_files_fall_back_safely() {
        let (app, _plugin) = test_app();
        let edits_path = app.edits_path.clone();
        let globals_file = globals_path_for(&edits_path);
        let _ = std::fs::remove_file(&globals_file);
        // Missing is a first run: demo off by default, explicit
        // --demo honoured, no warning either way.
        let (globals, persisted_demo, warning) = load_globals(&edits_path, None);
        assert_eq!(globals, json!({ "demo_mode": "off" }));
        assert_eq!(persisted_demo, "off");
        assert!(warning.is_none());
        let (globals, persisted_demo, warning) = load_globals(&edits_path, Some("data"));
        assert_eq!(globals, json!({ "demo_mode": "data" }),
            "explicit --demo honoured for the launch");
        assert_eq!(persisted_demo, "off",
            "but the persisted mode stays the first-run default (M6)");
        assert!(warning.is_none());
        // Corrupt: defaults, a warning that never quotes the file,
        // and the file quarantined intact for manual recovery
        // instead of being overwritten by the next save.
        std::fs::write(&globals_file, "{broken \"passphrase\": \"corrupt-secret\"").unwrap();
        let (globals, persisted_demo, warning) = load_globals(&edits_path, None);
        assert_eq!(globals, json!({ "demo_mode": "off" }));
        assert_eq!(persisted_demo, "off", "corrupt file: persisted falls back too");
        let warning = warning.expect("corrupt file warns");
        assert!(warning.contains("corrupt"), "{warning}");
        assert!(!warning.contains("corrupt-secret"),
            "warning never quotes the file: {warning}");
        assert!(!globals_file.exists(), "corrupt file moved aside");
        let prefix = format!("{}.corrupt-",
            globals_file.file_name().unwrap().to_string_lossy());
        let quarantined: Vec<PathBuf> = std::fs::read_dir(globals_file.parent().unwrap())
            .unwrap().filter_map(|entry| entry.ok()).map(|entry| entry.path())
            .filter(|path| path.file_name().unwrap().to_string_lossy()
                .starts_with(&prefix))
            .collect();
        assert_eq!(quarantined.len(), 1, "exactly one quarantine file");
        assert!(std::fs::read_to_string(&quarantined[0]).unwrap()
            .contains("corrupt-secret"), "quarantine kept the original");
        let _ = std::fs::remove_file(&quarantined[0]);
        // A non-object file is corrupt too, and a saved file with a
        // bogus demo_mode or passphrase_set heals to the truth.
        std::fs::write(&globals_file, "[1, 2]").unwrap();
        let (globals, persisted_demo, warning) = load_globals(&edits_path, None);
        assert_eq!(globals, json!({ "demo_mode": "off" }));
        assert_eq!(persisted_demo, "off");
        assert!(warning.is_some());
        for entry in std::fs::read_dir(globals_file.parent().unwrap()).unwrap()
            .filter_map(|entry| entry.ok()) {
            if entry.file_name().to_string_lossy().starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        std::fs::write(&globals_file,
            r#"{"demo_mode":"bogus","key_intro":"scan","passphrase_set":true}"#).unwrap();
        let (globals, persisted_demo, warning) = load_globals(&edits_path, None);
        assert!(warning.is_none());
        assert_eq!(globals["demo_mode"], "off", "bogus saved mode defaults off");
        assert_eq!(persisted_demo, "off", "bogus saved mode is not the persisted truth");
        assert_eq!(globals["key_intro"], "scan", "other globals kept");
        assert!(globals.get("passphrase_set").is_none(),
            "derived flag never loaded as truth");
        let _ = std::fs::remove_file(&globals_file);
    }

    #[test]
    fn a_demo_override_is_never_persisted_by_an_incidental_save() {
        // M6: saved demo_mode is "deaths"; this launch overrides it
        // to "off" via --demo. Incidental globals saves (theme,
        // passphrase, the plugin's installed-decks write) echo the
        // effective "off" — none of them may write "off" over the
        // saved "deaths". Only an explicit demo change persists,
        // and it supersedes the override.
        let (mut app, mut plugin) = test_app();
        let globals_file = globals_path_for(&app.edits_path);
        let _ = std::fs::remove_file(&globals_file);
        app.globals = json!({ "demo_mode": "off", "key_intro": "scan" });
        app.persisted_demo = "deaths".to_owned();
        app.demo_override = Some("off".to_owned());
        let on_disk = |file: &PathBuf| -> Value {
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
        };

        // Incidental save echoing the override: effective stays
        // "off", disk keeps "deaths", override stays in force.
        app.set_globals(json!({ "demo_mode": "off", "key_intro": "wipe" })).unwrap();
        assert_eq!(app.globals["demo_mode"], "off", "override still effective");
        assert_eq!(app.persisted_demo, "deaths");
        assert_eq!(app.demo_override.as_deref(), Some("off"));
        assert_eq!(on_disk(&globals_file)["demo_mode"], "deaths",
            "incidental save did not persist the override");
        assert_eq!(on_disk(&globals_file)["key_intro"], "wipe",
            "the rest of the save did persist");

        // A save omitting demo_mode entirely (redacted/plugin
        // shape) is the same echo, not a change.
        app.set_globals(json!({ "key_intro": "power" })).unwrap();
        assert_eq!(app.globals["demo_mode"], "off");
        assert_eq!(on_disk(&globals_file)["demo_mode"], "deaths");
        assert_eq!(app.demo_override.as_deref(), Some("off"));

        // Explicit change away from the override: persisted, and
        // the override is superseded for the rest of the launch.
        app.set_globals(json!({ "demo_mode": "data", "key_intro": "power" })).unwrap();
        assert_eq!(app.globals["demo_mode"], "data");
        assert_eq!(app.persisted_demo, "data");
        assert_eq!(app.demo_override, None, "explicit change supersedes the override");
        assert_eq!(on_disk(&globals_file)["demo_mode"], "data",
            "explicit demo change is persisted");

        // From here saves behave as a normal launch: the incoming
        // mode is the persisted mode.
        app.set_globals(json!({ "demo_mode": "off", "key_intro": "power" })).unwrap();
        assert_eq!(on_disk(&globals_file)["demo_mode"], "off");
        assert_eq!(app.persisted_demo, "off");
        drain(&mut plugin);
        let _ = std::fs::remove_file(&globals_file);
    }

    #[test]
    fn a_bogus_demo_mode_is_never_persisted() {
        // M6 Low: a present-but-invalid demo_mode must heal to the
        // mode in force in memory and on disk — with no override,
        // under an override, and as a non-string — while the rest
        // of the save still applies.
        let (mut app, mut plugin) = test_app();
        let globals_file = globals_path_for(&app.edits_path);
        let _ = std::fs::remove_file(&globals_file);
        let on_disk = |file: &PathBuf| -> Value {
            serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap()
        };
        app.globals = json!({ "demo_mode": "data", "key_intro": "scan" });
        app.persisted_demo = "data".to_owned();
        app.demo_override = None;
        app.set_globals(json!({ "demo_mode": "bogus", "key_intro": "wipe" })).unwrap();
        assert_eq!(app.globals["demo_mode"], "data", "bogus heals in memory");
        assert_eq!(on_disk(&globals_file)["demo_mode"], "data",
            "bogus never reaches disk");
        assert_eq!(on_disk(&globals_file)["key_intro"], "wipe",
            "the rest of the save still applies");
        assert_eq!(app.persisted_demo, "data");

        // Non-string bogus under an override: effective stays the
        // override, disk keeps the saved mode, override survives.
        app.globals = json!({ "demo_mode": "off", "key_intro": "wipe" });
        app.persisted_demo = "deaths".to_owned();
        app.demo_override = Some("off".to_owned());
        app.set_globals(json!({ "demo_mode": 42, "key_intro": "power" })).unwrap();
        assert_eq!(app.globals["demo_mode"], "off", "override still effective");
        assert_eq!(on_disk(&globals_file)["demo_mode"], "deaths",
            "bogus under override persists neither bogus nor override");
        assert_eq!(app.persisted_demo, "deaths");
        assert_eq!(app.demo_override.as_deref(), Some("off"));
        drain(&mut plugin);
        let _ = std::fs::remove_file(&globals_file);
    }

    #[test]
    fn a_failed_write_under_a_demo_override_commits_nothing() {
        // M6 failure path: with the globals path blocked, an
        // explicit demo change refuses and neither the effective
        // mode, the persisted mode nor the override moves.
        let (mut app, _plugin) = test_app();
        let globals_file = globals_path_for(&app.edits_path);
        let _ = std::fs::remove_file(&globals_file);
        std::fs::create_dir(&globals_file).unwrap();
        app.globals = json!({ "demo_mode": "off" });
        app.persisted_demo = "deaths".to_owned();
        app.demo_override = Some("off".to_owned());
        assert!(app.set_globals(json!({ "demo_mode": "data" })).is_err());
        assert_eq!(app.globals["demo_mode"], "off", "effective mode unchanged");
        assert_eq!(app.persisted_demo, "deaths", "persisted mode unchanged");
        assert_eq!(app.demo_override.as_deref(), Some("off"), "override still in force");
        std::fs::remove_dir(&globals_file).unwrap();
    }

    #[test]
    fn a_stale_global_replay_never_overwrites_a_newer_global() {
        // Low 1 (fix round 4): globals had no replay history, so a
        // stale replay of save A after save B landed re-applied A
        // over B (set_globals is only idempotent for the same save).
        // Mirror the settings history: exact replay acked, not
        // reapplied or rebroadcast; same id with a different payload
        // — including a passphrase-only difference — refused bound.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        let save_a = json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "demo_mode": "off", "key_intro": "scan",
                         "passphrase": "first-secret" },
        });
        let save_b = json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 2,
            "voidglass_save_id": "inst:2",
            "payload": { "demo_mode": "off", "key_intro": "wipe",
                         "passphrase": "second-secret" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &save_a);
        drain(&mut rx); drain(&mut plugin); drain(&mut direct);
        app.on_inspector(100, &ctx, true, Some("sA"), &save_b);
        drain(&mut rx); drain(&mut plugin); drain(&mut direct);
        assert_eq!(app.globals["key_intro"], "wipe");
        // Exact stale replay, and the passphrase-omitted retry form:
        // acked from history, applied/broadcast never.
        for replay in [save_a.clone(), json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "demo_mode": "off", "key_intro": "scan" },
        })] {
            app.on_inspector(100, &ctx, true, Some("sA"), &replay);
            let replies = drain(&mut rx);
            assert_eq!(count(&replies, "voidglassGlobalsSaved"), 1,
                "stale global replay acked: {replies:?}");
            assert_eq!(app.globals["key_intro"], "wipe",
                "stale replay must not overwrite the newer global");
            assert_eq!(app.globals["passphrase"], "second-secret",
                "stale replay must not restore the old passphrase");
            assert!(drain(&mut plugin).is_empty(),
                "stale replay sent nothing to the plugin");
            assert!(drain(&mut direct).is_empty(),
                "stale replay rebroadcast no globals echo");
            assert!(!format!("{replies:?}").contains("secret"),
                "replay ack carries no passphrase: {replies:?}");
        }
        // Same id, different payload: refused bound, redacted.
        for forged in [
            json!({ "demo_mode": "off", "key_intro": "power",
                    "passphrase": "first-secret" }),
            json!({ "demo_mode": "off", "key_intro": "scan",
                    "passphrase": "forged-secret" }),
        ] {
            app.on_inspector(100, &ctx, true, Some("sA"), &json!({
                "event": "setGlobalSettings", "voidglass_save_seq": 1,
                "voidglass_save_id": "inst:1", "payload": forged,
            }));
            let replies = drain(&mut rx);
            let refused = replies.iter()
                .find(|m| m["event"] == "voidglassGlobalsRefused")
                .expect("same-id different-payload global replay refused");
            assert_eq!(refused["payload"]["save_seq"], 1, "refusal bound");
            assert!(refused["payload"]["settings"].get("passphrase").is_none(),
                "refusal settings redacted: {refused}");
            assert!(!format!("{replies:?}").contains("secret"),
                "refusal carries no passphrase: {replies:?}");
            assert_eq!(app.globals["key_intro"], "wipe");
            assert_eq!(app.globals["passphrase"], "second-secret");
        }
        // A genuinely new global save still applies.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "key_intro": "power" },
        }));
        assert_eq!(count(&drain(&mut rx), "voidglassGlobalsSaved"), 1);
        assert_eq!(app.globals["key_intro"], "power");
        assert_eq!(app.globals["passphrase"], "second-secret",
            "omitting the passphrase still merge-preserves it");
    }

    #[test]
    fn inspector_global_save_history_is_bounded_without_wholesale_clear() {
        // Low 1 mirror: same eviction contract as the settings
        // history — oldest first, per context and overall.
        let (mut app, _plugin) = test_app();
        for n in 0..200 {
            app.record_inspector_global_save(
                &format!("ctx-{n}"), &format!("inst:{n}"),
                json!({ "key_intro": n }), json!({ "key_intro": n }), None);
        }
        assert!(app.inspector_global_save_history.len() <= 128,
            "overall bound holds");
        let has = |app: &App, ctx: &str| app.inspector_global_save_history.iter()
            .any(|(c, _, _, _, _)| c == ctx);
        assert!(!has(&app, "ctx-0"), "oldest evicted first");
        assert!(has(&app, "ctx-100"), "no wholesale clear");
        assert!(has(&app, "ctx-199"), "newest remains");
        for n in 0..20 {
            app.record_inspector_global_save(
                "ctx-hot", &format!("hot:{n}"),
                json!({ "key_intro": n }), json!({ "key_intro": n }), None);
        }
        let hot: Vec<&str> = app.inspector_global_save_history.iter()
            .filter(|(c, _, _, _, _)| c == "ctx-hot")
            .map(|(_, id, _, _, _)| id.as_str()).collect();
        assert_eq!(hot.len(), 16, "per-context bound holds");
        assert_eq!(hot.first().copied(), Some("hot:4"));
        assert!(has(&app, "ctx-199"), "other contexts not cleared");
    }

    #[test]
    fn an_oversize_global_refusal_redacts_the_passphrase() {
        // Low 3 (fix round 4): the oversize/malformed refusal echoed
        // the whole refused payload back, passphrase included.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        let before = app.globals.clone();
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 5,
            "voidglass_save_id": "inst:5",
            "payload": { "key_intro": "scan", "passphrase": "oversize-secret",
                         "padding": "x".repeat(70_000) },
        }));
        let replies = drain(&mut rx);
        let refused = replies.iter()
            .find(|m| m["event"] == "voidglassGlobalsRefused")
            .expect("oversize global refused");
        assert_eq!(refused["payload"]["save_seq"], 5, "refusal bound");
        assert!(refused["payload"]["settings"].get("passphrase").is_none(),
            "refusal settings redacted");
        assert!(!format!("{replies:?}").contains("oversize-secret"),
            "no passphrase anywhere in the refusal");
        assert_eq!(app.globals, before, "oversize save changed nothing");
    }

    #[test]
    fn a_non_admitted_global_save_is_refused_bound_and_redacted() {
        // Low 2 (fix round 4): a global save from a non-admitted
        // inspector (stale context, cap, revoked session) was
        // silently dropped — the panel waited for an ack that never
        // came, exactly the setSettings hole fixed earlier.
        let refused = unadmitted_save_refusal(&json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 9,
            "voidglass_save_id": "inst:9",
            "payload": { "key_intro": "scan", "passphrase": "stale-secret" },
        })).expect("non-admitted global save answered");
        assert_eq!(refused["event"], "voidglassGlobalsRefused");
        assert_eq!(refused["payload"]["save_seq"], 9, "refusal bound to its save");
        assert!(refused["payload"]["settings"].get("passphrase").is_none(),
            "refusal settings redacted: {refused}");
        assert!(refused["payload"]["current"].is_null(),
            "a non-admitted inspector is owed no authoritative globals: {refused}");
        assert!(!refused.to_string().contains("stale-secret"),
            "no passphrase anywhere in the refusal");
        // The settings twin keeps working through the same door.
        let refused = unadmitted_save_refusal(&json!({
            "event": "setSettings", "voidglass_save_seq": 10,
            "payload": { "field_id": "gear" },
        })).expect("non-admitted settings save answered");
        assert_eq!(refused["event"], "voidglassSettingsRefused");
        assert_eq!(refused["payload"]["save_seq"], 10);
        // Non-saves stay unanswered.
        assert!(unadmitted_save_refusal(
            &json!({ "event": "getGlobalSettings" })).is_none());
    }

    #[test]
    fn inspector_acknowledgements_are_bound_to_their_save() {
        // M1: a save missing its binding heals before persisting, so
        // the ack's settings differ from what was sent — the ack must
        // still name its save (sequence + sent settings) or the panel
        // can never match it and falsely reports "Not saved".
        // M2: a refusal likewise names the save it refused, so a
        // stale refusal cannot cancel a newer save's tracking.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 7,
            "payload": { "label_text": "Healed" },
        }));
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassSettingsSaved")
            .expect("saved ack sent");
        assert_eq!(ack["payload"]["save_seq"], 7, "ack bound to its save: {ack}");
        assert_eq!(ack["payload"]["sent"], json!({ "label_text": "Healed" }),
            "ack echoes what was sent: {ack}");
        assert_eq!(ack["payload"]["settings"]["label_text"], "Healed");
        assert!(ack["payload"]["settings"].get("field_id").is_some()
            || ack["payload"]["settings"].get("action_name").is_some(),
            "persisted settings carry the healed binding: {ack}");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings, ack["payload"]["settings"],
            "acked settings are the persisted settings");
        // A refused save names itself the same way.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 8, "payload": "not an object",
        }));
        let replies = drain(&mut rx);
        let refused = replies.iter().find(|m| m["event"] == "voidglassSettingsRefused")
            .expect("refused ack sent");
        assert_eq!(refused["payload"]["save_seq"], 8, "refusal bound to its save: {refused}");
        assert_eq!(refused["payload"]["settings"], "not an object");
        // The not-admitted refusal (stale inspector) is bound too.
        let refused = settings_refused(&json!({
            "event": "setSettings", "voidglass_save_seq": 9,
            "payload": { "field_id": "gear" },
        }), "gone");
        assert_eq!(refused["payload"]["save_seq"], 9);
        assert_eq!(refused["payload"]["settings"]["field_id"], "gear");
    }

    #[test]
    fn a_replayed_inspector_save_is_acknowledged_not_reapplied() {
        // Ack lost with a dropped socket: the panel reconnects and
        // resends the same save (same instance-bound id). It must be
        // acknowledged from the persisted truth exactly once — no
        // second generation bump or plugin re-appear.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx); drain(&mut plugin);
        let save = json!({
            "event": "setSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "field_id": "pwr_engines", "label_text": "Once" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &save);
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassSettingsSaved"), 1);
        let generation = app.decks[&1].generation;
        let plugin_after_first = drain(&mut plugin);
        assert_eq!(count(&plugin_after_first, "willAppear"), 1,
            "first save applied once (one rotated instance): {plugin_after_first:?}");
        assert_eq!(count(&plugin_after_first, "didReceiveSettings"), 0,
            "no same-context didReceiveSettings: {plugin_after_first:?}");
        // Exact replay, and healed-form replay: acked, not reapplied.
        for replay in [save.clone(), json!({
            "event": "setSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "field_id": "pwr_engines", "label_text": "Once" },
        })] {
            app.on_inspector(100, &ctx, true, Some("sA"), &replay);
            let replies = drain(&mut rx);
            assert_eq!(count(&replies, "voidglassSettingsSaved"), 1, "replay acked");
            assert_eq!(app.decks[&1].generation, generation, "replay bumped no generation");
            assert!(drain(&mut plugin).is_empty(), "replay sent nothing to the plugin");
        }
        // A genuinely new save (new id) still applies.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 2,
            "voidglass_save_id": "inst:2",
            "payload": { "field_id": "doors_open", "label_text": "Twice" },
        }));
        assert_eq!(count(&drain(&mut rx), "voidglassSettingsSaved"), 1);
        assert!(app.decks[&1].generation > generation, "new save applied");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["field_id"], "doors_open");
    }

    #[test]
    fn a_stale_replay_after_a_newer_save_never_overwrites_it() {
        // M2 (25 Dec audit): dedupe remembered only the last save per
        // context, so replaying save A after save B landed re-applied
        // A over B. The history must answer A from dedupe (acked, not
        // applied), and a same-id replay carrying different settings
        // must be refused, never applied over the newer save.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx); drain(&mut plugin);
        let save_a = json!({
            "event": "setSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "field_id": "pwr_engines", "label_text": "Once" },
        });
        let save_b = json!({
            "event": "setSettings", "voidglass_save_seq": 2,
            "voidglass_save_id": "inst:2",
            "payload": { "field_id": "doors_open", "label_text": "Twice" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &save_a);
        drain(&mut rx);
        app.on_inspector(100, &ctx, true, Some("sA"), &save_b);
        drain(&mut rx); drain(&mut plugin);
        let generation = app.decks[&1].generation;
        // Exact replay of the superseded save A: acked, not reapplied.
        app.on_inspector(100, &ctx, true, Some("sA"), &save_a);
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassSettingsSaved"), 1, "stale replay acked");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["label_text"], "Twice",
            "stale replay must not overwrite the newer save");
        assert_eq!(app.decks[&1].generation, generation, "stale replay bumped no generation");
        assert!(drain(&mut plugin).is_empty(), "stale replay sent nothing to the plugin");
        // Same id as A, different settings: refused bound to that save.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 1,
            "voidglass_save_id": "inst:1",
            "payload": { "field_id": "gear", "label_text": "Forged" },
        }));
        let replies = drain(&mut rx);
        let refused = replies.iter().find(|m| m["event"] == "voidglassSettingsRefused")
            .expect("same-id different-payload replay refused");
        assert_eq!(refused["payload"]["save_seq"], 1, "refusal bound to its save");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["label_text"], "Twice");
        assert_eq!(app.decks[&1].generation, generation);
        // Same id as the latest save B, different settings: also refused.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 2,
            "voidglass_save_id": "inst:2",
            "payload": { "field_id": "gear", "label_text": "Forged" },
        }));
        let replies = drain(&mut rx);
        assert_eq!(count(&replies, "voidglassSettingsRefused"), 1,
            "latest-id different-payload replay refused: {replies:?}");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["label_text"], "Twice");
        assert_eq!(app.decks[&1].generation, generation);
        // A genuinely new save still applies after all of that.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "voidglass_save_seq": 3,
            "voidglass_save_id": "inst:3",
            "payload": { "field_id": "gear", "label_text": "Thrice" },
        }));
        assert_eq!(count(&drain(&mut rx), "voidglassSettingsSaved"), 1);
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["label_text"], "Thrice");
    }

    #[test]
    fn inspector_save_history_is_bounded_without_wholesale_clear() {
        // M2: the old dedupe cleared every context at 256 entries, so
        // one save could resurrect all recent replays. Eviction is
        // oldest-first, per context and overall; recent saves — not
        // just the very last — stay deduped.
        let (mut app, _plugin) = test_app();
        for n in 0..200 {
            app.record_inspector_save(
                &format!("ctx-{n}"), &format!("inst:{n}"),
                json!({ "label_text": n }), json!({ "label_text": n }));
        }
        assert!(app.inspector_save_history.len() <= 128, "overall bound holds");
        let has = |app: &App, ctx: &str| app.inspector_save_history.iter()
            .any(|(c, _, _, _)| c == ctx);
        assert!(!has(&app, "ctx-0"), "oldest evicted first");
        assert!(has(&app, "ctx-100"), "no wholesale clear: older recent saves remain");
        assert!(has(&app, "ctx-199"), "newest remains");
        // Per-context bound: 20 saves on one context keep the last 16,
        // and do not evict other contexts wholesale.
        for n in 0..20 {
            app.record_inspector_save(
                "ctx-hot", &format!("hot:{n}"),
                json!({ "label_text": n }), json!({ "label_text": n }));
        }
        let hot: Vec<&str> = app.inspector_save_history.iter()
            .filter(|(c, _, _, _)| c == "ctx-hot")
            .map(|(_, id, _, _)| id.as_str()).collect();
        assert_eq!(hot.len(), 16, "per-context bound holds");
        assert_eq!(hot.first().copied(), Some("hot:4"), "oldest of the context evicted");
        assert_eq!(hot.last().copied(), Some("hot:19"));
        assert!(has(&app, "ctx-199"), "other contexts not cleared");
    }

    fn run_shell_node_test(file: &str, label: &str) {
        let Ok(probe) = std::process::Command::new("node").arg("--version").output() else {
            eprintln!("SKIPPED: `node` is not on PATH, so tests/{file} did not run");
            return;
        };
        assert!(probe.status.success(), "`node --version` failed");
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join(file);
        let output = std::process::Command::new("node").arg(&script).output()
            .unwrap_or_else(|_| panic!("running the shell {label} tests"));
        assert!(output.status.success(),
            "shell {label} tests failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn shell_save_state_binds_confirmations_to_their_save() {
        // tests/save_state.js drives the real save-state block from
        // ui.html: healed saves confirm, stale refusals do not
        // settle a newer save.
        run_shell_node_test("save_state.js", "save-state");
    }

    #[test]
    fn shell_banner_and_telemetry_selector_stay_truthful_and_clear() {
        // tests/banner_telemetry.js checks the shipped ui.html/pi.html:
        // the demo banner is an in-flow strip that cannot cover the
        // header controls, and the Telemetry selector lists Live game
        // data first with a truthful unknown placeholder.
        run_shell_node_test("banner_telemetry.js", "banner/telemetry");
    }

    #[test]
    fn packaged_double_click_launch_defaults() {
        // No arguments + bundle beside exe = packaged defaults;
        // the console host owns the taskbar button. Any argument
        // keeps the old behaviour exactly.
        assert!(packaged_launch(0, true));
        assert!(!packaged_launch(1, true));
        assert!(!packaged_launch(0, false));
        // Expected paths built with join: separators differ by host.
        let expected = PathBuf::from(r"C:\Users\ExampleUser\AppData\Local")
            .join("VoidglassTouch")
            .join("edits.json");
        assert_eq!(
            packaged_edits_path(Some(r"C:\Users\ExampleUser\AppData\Local"), None),
            Some(expected)
        );
        assert_eq!(
            packaged_edits_path(None, Some(r"C:\Users\ExampleUser")),
            Some(
                PathBuf::from(r"C:\Users\ExampleUser")
                    .join("AppData")
                    .join("Local")
                    .join("VoidglassTouch")
                    .join("edits.json")
            )
        );
        // Console identity: title is the product name (never the exe
        // path Windows Terminal defaults to). No shortcut ships in the
        // package: a relative-path .lnk did nothing in Explorer (tester,
        // 26 Dec 2026), so the exe is the only launcher to document.
        assert_eq!(CONSOLE_TITLE, "Voidglass Touch");
        assert_eq!(APP_USER_MODEL_ID, "Voidglass.Touch");
        assert_eq!(packaged_edits_path(None, None), None);
        assert_eq!(packaged_edits_path(Some(""), Some("")), None);
    }

    #[test]
    fn shell_script_boots_end_to_end() {
        // tests/shell_boot.js executes the whole ui.html script
        // against DOM stubs: a load-order throw (the 26 Dec 2026
        // TDZ blank-deck failure) fails here, where block-extraction
        // tests cannot see it.
        run_shell_node_test("shell_boot.js", "shell-boot");
    }

    #[test]
    fn shell_round2_audit_regressions() {
        // tests/round2.js: B01 rebind, B02 demo/unknown, H01/H02
        // distinct cancellation, M01/M02/M03 truthful claims.
        run_shell_node_test("round2.js", "round2");
    }

    #[test]
    fn shell_round3_audit_regressions() {
        // tests/round3.js: B1 retained face/render_rev, B2 dial
        // buttons bind at pointerdown, B3 still/still_final
        // beats, M2 QR revalidation, L2 save hint.
        run_shell_node_test("round3.js", "round3");
    }

    #[test]
    fn round3_render_rev_tracks_the_face_and_rebind_clears_it() {
        // B1: every snapshot/slot carries render_rev (integer);
        // a plugin render advances it to the current input_rev;
        // a rebind retains the old render_rev and clears the
        // retained image/title/feedback until re-render.
        let (mut app, mut plugin) = test_app();
        let (snapshot, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let slot0 = snapshot["slots"].as_array().unwrap().iter()
            .find(|s| s["key"] == "k:0,0").expect("slot in snapshot").clone();
        assert!(slot0["render_rev"].is_u64(),
            "snapshot slot carries integer render_rev: {slot0}");
        assert_eq!(slot0["render_rev"], 0, "nothing rendered yet");
        let ctx = context_of(&app, 1, "k:0,0");
        let rev0 = app.decks[&1].slots["k:0,0"].input_rev;
        app.on_plugin(&json!({ "event": "setImage", "context": ctx,
            "payload": { "image": "data:LIGHTS" } }).to_string());
        app.on_plugin(&json!({ "event": "setTitle", "context": ctx,
            "payload": { "title": "Lights" } }).to_string());
        assert_eq!(app.decks[&1].slots["k:0,0"].render_rev, rev0,
            "plugin render advances render_rev to the current binding");
        // Rebind Lights -> Eject: the plugin context rotates
        // (willDisappear old, willAppear new carrying the new
        // settings), the face clears, old render_rev retained,
        // and the slot message says so — fallback only.
        drain(&mut direct);
        drain(&mut plugin);
        app.on_browser(1, "sA", true, &json!({ "t": "settings",
            "key": "k:0,0", "gen": app.decks[&1].generation,
            "settings": { "action_name": "v_eject" } }));
        let slot = &app.decks[&1].slots["k:0,0"];
        assert!(slot.input_rev > rev0, "rebind bumps input_rev");
        assert_eq!(slot.render_rev, rev0, "render_rev retained at rebind");
        assert!(slot.images.is_empty() && slot.titles.is_empty()
            && slot.feedback.is_empty(), "retained face cleared at rebind");
        let rev1 = slot.input_rev;
        let ctx1 = slot.context.clone();
        assert_ne!(ctx1, ctx, "rebind rotates the plugin context");
        let sent = drain(&mut plugin);
        let disappear = sent.iter().position(|m| m["event"] == "willDisappear"
            && m["context"] == ctx).expect("willDisappear for the old context");
        let appear = sent.iter().position(|m| m["event"] == "willAppear"
            && m["context"] == ctx1).expect("willAppear for the new context");
        assert!(disappear < appear, "old instance disappears before the new appears");
        assert_eq!(sent[appear]["payload"]["settings"]["action_name"], "v_eject",
            "willAppear carries the new settings");
        assert_eq!(count(&sent, "didReceiveSettings"), 0,
            "no same-context didReceiveSettings to launder a crossing frame");
        let messages = drain(&mut direct);
        let update = messages.iter().find(|m| m["t"] == "slot")
            .expect("slot update sent");
        assert_eq!(update["slot"]["context"], ctx1);
        assert_eq!(update["slot"]["render_rev"], rev0);
        assert_eq!(update["slot"]["input_rev"], rev1);
        assert!(update["slot"]["image"].is_null()
            && update["slot"]["title"].is_null(),
            "no retained face in the rebind slot message: {update}");
        // The late pre-rebind Lights frame arrives now, naming
        // the old context: zero stale face, render_rev does not
        // advance, and no slot update carries it to the shell.
        app.on_plugin(&json!({ "event": "setImage", "context": ctx,
            "payload": { "image": "data:LIGHTS" } }).to_string());
        app.on_plugin(&json!({ "event": "setTitle", "context": ctx,
            "payload": { "title": "Lights" } }).to_string());
        app.on_plugin(&json!({ "event": "setFeedback", "context": ctx,
            "payload": { "title": "Lights" } }).to_string());
        app.on_plugin(&json!({ "event": "setState", "context": ctx,
            "payload": { "state": 1 } }).to_string());
        let slot = &app.decks[&1].slots["k:0,0"];
        assert!(slot.images.is_empty() && slot.titles.is_empty()
            && slot.feedback.is_empty() && slot.state == 0,
            "late old-context frame leaves zero stale face");
        assert_eq!(slot.render_rev, rev0,
            "late frame is not stamped with the new input_rev");
        app.flush_dirty_slots(16);
        assert!(drain(&mut direct).iter().all(|m| m["t"] != "slot"),
            "late frame sends no slot update to the shell");
        // Positive control: the plugin renders for the new
        // context/binding and only that advances render_rev.
        app.on_plugin(&json!({ "event": "setImage", "context": ctx1,
            "payload": { "image": "data:EJECT" } }).to_string());
        assert_eq!(app.decks[&1].slots["k:0,0"].render_rev, rev1,
            "render for the current binding advances render_rev");
    }

    #[test]
    fn round3_rebind_migrates_the_open_inspector() {
        // B1 rotation must not break the inspector/edit flow:
        // the panel that saved is told the new context before
        // its ack (which names the new context), its entry and
        // replay history migrate, a save sent under the old
        // context crossing the notice still lands, and the
        // plugin hears propertyInspectorDidAppear on the new
        // instance after willAppear.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        drain(&mut plugin);
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx,
            "voidglass_save_seq": 1, "voidglass_save_id": "inst:1",
            "payload": { "action_name": "v_eject" },
        }));
        let ctx1 = context_of(&app, 1, "k:0,0");
        assert_ne!(ctx1, ctx, "the save rotated the context");
        let panel = drain(&mut rx);
        let rotation = panel.iter().position(|m| m["event"] == "voidglassContextRotated")
            .expect("rotation notice sent to the open panel");
        assert_eq!(panel[rotation]["payload"]["context"], ctx1);
        assert_eq!(panel[rotation]["payload"]["previous_context"], ctx);
        let ack = panel.iter().position(|m| m["event"] == "voidglassSettingsSaved")
            .expect("save acked");
        assert!(rotation < ack, "rotation notice precedes the ack on the panel socket");
        assert_eq!(panel[ack]["payload"]["context"], ctx1,
            "ack names the context the panel adopted");
        assert!(app.inspectors.contains_key(&ctx1)
            && !app.inspectors.contains_key(&ctx),
            "inspector entry migrated, not duplicated");
        let sent = drain(&mut plugin);
        let appear = sent.iter().position(|m| m["event"] == "willAppear"
            && m["context"] == ctx1).expect("willAppear new context");
        let pi_appear = sent.iter().position(|m|
            m["event"] == "propertyInspectorDidAppear" && m["context"] == ctx1)
            .expect("inspector re-appears on the new instance");
        assert!(appear < pi_appear, "inspector appears after the action instance");
        // A save the panel sent under the old context, crossing
        // the rotation notice, lands through the alias and acks
        // under the current context.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx,
            "voidglass_save_seq": 2, "voidglass_save_id": "inst:2",
            "payload": { "action_name": "v_doors" },
        }));
        let ctx2 = context_of(&app, 1, "k:0,0");
        assert_ne!(ctx2, ctx1, "crossing save landed and rotated again");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action_name"],
            "v_doors");
        let panel = drain(&mut rx);
        let ack = panel.iter().find(|m| m["event"] == "voidglassSettingsSaved")
            .expect("crossing save acked, not dropped");
        assert_eq!(ack["payload"]["context"], ctx2);
        // Replay of the first save under the current context is
        // answered from migrated history, never reapplied over
        // the newer settings.
        app.on_inspector(100, &ctx2, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx2,
            "voidglass_save_seq": 1, "voidglass_save_id": "inst:1",
            "payload": { "action_name": "v_eject" },
        }));
        let panel = drain(&mut rx);
        assert!(panel.iter().any(|m| m["event"] == "voidglassSettingsSaved"),
            "replay acked from history");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action_name"],
            "v_doors", "stale replay does not overwrite newer settings");
        assert_eq!(context_of(&app, 1, "k:0,0"), ctx2,
            "replay causes no rotation");
        // Identical settings are not a rebind: no rotation, no
        // willDisappear storm, ack still bound and sent.
        drain(&mut plugin);
        app.on_inspector(100, &ctx2, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx2,
            "voidglass_save_seq": 3, "voidglass_save_id": "inst:3",
            "payload": { "action_name": "v_doors" },
        }));
        assert_eq!(context_of(&app, 1, "k:0,0"), ctx2,
            "identical settings do not rotate");
        assert_eq!(count(&drain(&mut plugin), "willDisappear"), 0);
        let panel = drain(&mut rx);
        assert!(panel.iter().any(|m| m["event"] == "voidglassSettingsSaved"
            && m["payload"]["context"] == ctx2),
            "identical save still acks bound to the current context");
        // The panel socket drops and reconnects still naming
        // the pre-rotation context (it missed a notice while
        // down): admitted through the alias to the current
        // context and told to adopt it, not refused as unknown.
        app.on_inspector_down(100, true);
        assert!(!app.inspectors.contains_key(&ctx2));
        drain(&mut plugin);
        let (tx2, mut rx2) = mpsc::unbounded_channel();
        app.on_inspector_up(101, ctx.clone(), true, Some("sA".to_owned()), tx2);
        assert_eq!(app.inspectors[&ctx2].sock, 101,
            "reconnect under the old context admitted to the current one");
        let panel = drain(&mut rx2);
        assert!(panel.iter().any(|m| m["event"] == "voidglassContextRotated"
            && m["payload"]["context"] == ctx2
            && m["payload"]["previous_context"] == ctx),
            "reconnected panel told the current context: {panel:?}");
        assert_eq!(count(&drain(&mut plugin), "propertyInspectorDidAppear"), 1,
            "plugin told the inspector is present again");
    }

    #[test]
    fn round3_save_outcomes_name_context_and_kind() {
        // M1/L3: all five save-outcome sites (settings/globals
        // saved, replayed and refused) carry context + kind so
        // the panel and shell can bind them exactly.
        let (mut app, mut plugin) = test_app();
        let (_, _direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        let outcome = |rx: &mut mpsc::UnboundedReceiver<String>, event: &str| {
            drain(rx).into_iter().find(|m| m["event"] == event)
                .unwrap_or_else(|| panic!("{event} sent"))
        };
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx,
            "voidglass_save_seq": 1, "voidglass_save_id": "inst:1",
            "payload": { "action_name": "v_lights" },
        }));
        // Applying the save rotated the context (B1); the ack
        // names the current context the panel adopted from the
        // rotation notice, and later saves name it too.
        let ctx = context_of(&app, 1, "k:0,0");
        let ack = outcome(&mut rx, "voidglassSettingsSaved");
        assert_eq!(ack["payload"]["context"], ctx);
        assert_eq!(ack["payload"]["kind"], "settings");
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setSettings", "context": ctx,
            "voidglass_save_seq": 2, "voidglass_save_id": "inst:2",
            "payload": "not an object",
        }));
        let refused = outcome(&mut rx, "voidglassSettingsRefused");
        assert_eq!(refused["payload"]["context"], ctx);
        assert_eq!(refused["payload"]["kind"], "settings");
        let global_save = json!({
            "event": "setGlobalSettings", "context": ctx,
            "voidglass_save_seq": 3, "voidglass_save_id": "inst:3",
            "payload": { "demo_mode": "off", "key_intro": "scan" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &global_save);
        let ack = outcome(&mut rx, "voidglassGlobalsSaved");
        assert_eq!(ack["payload"]["context"], ctx);
        assert_eq!(ack["payload"]["kind"], "globals");
        // Replay of the same save: acked from history, same binding.
        app.on_inspector(100, &ctx, true, Some("sA"), &global_save);
        let replay = outcome(&mut rx, "voidglassGlobalsSaved");
        assert_eq!(replay["payload"]["context"], ctx);
        assert_eq!(replay["payload"]["kind"], "globals");
        let refused = unadmitted_save_refusal(&json!({
            "event": "setGlobalSettings", "context": ctx,
            "voidglass_save_seq": 4, "voidglass_save_id": "inst:4",
            "payload": { "key_intro": "wipe" },
        })).expect("global refusal");
        assert_eq!(refused["payload"]["context"], ctx);
        assert_eq!(refused["payload"]["kind"], "globals");
    }

    #[test]
    fn round2_coordinator_rejects_old_revisions_and_binds_receipts() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", true);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin); drain(&mut direct_a); drain(&mut direct_b);

        // B01: a press stamped with a superseded input revision
        // (old face behind a same-context rebind) is refused on
        // both decks; the current revision presses exactly once.
        let old_rev = app.decks[&1].slots["k:0,0"].input_rev;
        app.on_browser(1, "sA", true, &json!({ "t": "settings",
            "key": "k:0,0", "gen": app.decks[&1].generation,
            "settings": { "action_name": "v_eject" } }));
        drain(&mut plugin); drain(&mut direct_a); drain(&mut direct_b);
        for (conn, session) in [(1, "sA"), (2, "sB")] {
            let mut stale = stamped(&app, conn, "k:0,0",
                json!({ "t": "key", "key": "k:0,0", "down": true }));
            stale["input_rev"] = json!(old_rev);
            app.on_browser(conn, session, conn == 1, &stale);
        }
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0,
            "B01: old input revision sends zero keyDown on either deck");
        press(&mut app, 2, "sB", "k:0,0", true);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1,
            "B01: deliberate press on the new binding lands once");

        // H01: distinct cancel reaches the plugin as cancel_press,
        // never keyUp; replaying the gesture sends nothing.
        let gesture = app.decks[&2].held["k:0,0"].gesture.clone();
        app.on_browser(2, "sB", false, &json!({ "t": "cancel",
            "key": "k:0,0", "gesture": gesture }));
        let sent = drain(&mut plugin);
        assert_eq!(cancels(&sent).len(), 1, "H01: one distinct cancel");
        assert_eq!(count(&sent, "keyUp"), 0, "H01: cancel is not a release");
        let mut replay = stamped(&app, 2, "k:0,0",
            json!({ "t": "key", "key": "k:0,0", "down": true }));
        replay["gesture"] = json!(gesture);
        app.on_browser(2, "sB", false, &replay);
        assert!(drain(&mut plugin).is_empty(),
            "B04/H01: replayed finished gesture revives nothing");

        // B02: mode revision advances on every change including
        // the return to live; old-revision presses are refused.
        let live_rev = app.mode_revision;
        app.on_browser(1, "sA", true, &json!({ "t": "globals",
            "globals": { "demo_mode": "data" } }));
        app.on_browser(1, "sA", true, &json!({ "t": "globals",
            "globals": { "demo_mode": "off" } }));
        assert!(app.mode_revision > live_rev + 1,
            "B02: return to live advances the mode revision again");
        drain(&mut plugin); drain(&mut direct_a); drain(&mut direct_b);
        let mut stale_mode = stamped(&app, 1, "k:1,0",
            json!({ "t": "key", "key": "k:1,0", "down": true }));
        stale_mode["mode_rev"] = json!(live_rev);
        app.on_browser(1, "sA", true, &stale_mode);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0,
            "B02: pre-change mode revision sends zero keyDown");
        press(&mut app, 1, "sA", "k:1,0", true);
        press(&mut app, 1, "sA", "k:1,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1,
            "B02: fresh live press is the positive control");

        // H03: swap receipt is bound to the operation, originating
        // view and both resulting bindings; a swap from a stale
        // view is bound-refused and changes nothing.
        drain(&mut direct_a);
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "swap",
            "key": "k:0,0", "to": "k:1,0", "gen": gen,
            "op_id": "op-swap-1",
            "view": { "profile": 0, "page": "a1" } }));
        let replies = drain(&mut direct_a);
        let receipt = replies.iter()
            .find(|m| m["t"] == "edit_receipt").expect("bound receipt");
        assert_eq!(receipt["op_id"], "op-swap-1");
        assert_eq!(receipt["kind"], "swap");
        assert_eq!(receipt["view"]["page"], "a1");
        assert!(receipt["bindings"]["from"]["binding"].is_string());
        assert!(receipt["bindings"]["to"]["binding"].is_string());
        assert_ne!(receipt["bindings"]["from"]["binding"],
                   receipt["bindings"]["to"]["binding"],
                   "H03: receipt carries both resulting bindings");
        drain(&mut plugin); drain(&mut direct_b);
        let before = app.decks[&1].slots["k:0,0"].action.settings.clone();
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "swap",
            "key": "k:0,0", "to": "k:1,0", "gen": gen,
            "op_id": "op-swap-2",
            "view": { "profile": 0, "page": "a2" } }));
        let replies = drain(&mut direct_a);
        let refusal = replies.iter()
            .find(|m| m["t"] == "refused").expect("bound refusal");
        assert_eq!(refusal["op_id"], "op-swap-2");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings, before,
            "H03: stale-view swap changes nothing");

        // M02: pairing revision advances on rotate and on use, so
        // an open panel can blank a retired code.
        let auth = Auth::new(Some("123456".to_owned()));
        let (_, rev1, _) = auth.current_code_info();
        auth.rotate_code();
        let (code2, rev2, _) = auth.current_code_info();
        assert!(rev2 > rev1, "M02: rotation advances code revision");
        let token = auth.pair(&code2, false,
            "127.0.0.1".parse().unwrap()).expect("pairs");
        assert!(!token.is_empty());
        let (_, rev3, _) = auth.current_code_info();
        assert!(rev3 > rev2, "M02: use advances code revision");
    }

    #[test]
    fn pair_code_epoch_is_restart_safe_and_admin_join_revalidates() {
        // M1: revision restarts at 1 per process, so epoch is
        // what makes it restart-safe; the admin join snapshot
        // carries epoch+revision (never the code), LAN gets null.
        let first = Auth::new(Some("123456".to_owned()));
        let second = Auth::new(Some("123456".to_owned()));
        assert_ne!(first.epoch, second.epoch,
            "M1: each process mints its own epoch");
        assert_eq!(first.code_epoch_revision().1, 1);
        assert_eq!(second.code_epoch_revision().1, 1,
            "M1: revision alone would collide across restart");
        let (mut app, mut plugin) = test_app();
        app.set_auth(Arc::new(Auth::new(Some("654321".to_owned()))));
        let epoch = app.auth.as_ref().unwrap().epoch.clone();
        let admin_token = app.auth.as_ref().unwrap()
            .pair("654321", true, "127.0.0.1".parse().unwrap())
            .expect("admin pairs");
        let (snap_admin, _direct) = join_deck(&mut app, 1, &admin_token, true);
        assert_eq!(snap_admin["pair_code"]["epoch"], epoch,
            "M1: admin join carries the epoch");
        assert_eq!(snap_admin["pair_code"]["revision"],
            app.auth.as_ref().unwrap().code_epoch_revision().1);
        assert!(!format!("{snap_admin}").contains("654321"),
            "M1: join snapshot never carries the code");
        let lan_code = app.auth.as_ref().unwrap().current_code();
        let lan_token = app.auth.as_ref().unwrap()
            .pair(&lan_code, false, "192.168.1.50".parse().unwrap())
            .expect("lan pairs");
        let (snap_lan, _direct) = join_deck(&mut app, 2, &lan_token, false);
        assert!(snap_lan["pair_code"].is_null(),
            "M1: LAN join gets no pairing revalidation");
        drain(&mut plugin);
        // Rotation moves the join revision for the next reconnect.
        app.auth.as_ref().unwrap().rotate_code();
        let (snap_admin, _direct) = join_deck(&mut app, 3, &admin_token, true);
        // Pairing the LAN deck and rotating each advanced it.
        assert_eq!(snap_admin["pair_code"]["revision"],
            app.auth.as_ref().unwrap().code_epoch_revision().1,
            "M1: reconnect snapshot names the current revision");
        assert_eq!(snap_admin["pair_code"]["epoch"], epoch);
    }

    #[test]
    fn binding_identity_names_every_effect_field() {
        // B01 press families: no effect change hides behind
        // another field's unchanged name.
        assert_eq!(binding_identity(&json!({ "action_name": "v_eject" })),
            "v_eject", "single-field face reads as the action");
        assert_eq!(binding_identity(&json!({})), "",
            "unnamed: shell withholds until decode");
        // Status: press_kind flip behind the same field_id.
        let game = binding_identity(&json!({
            "field_id": "health", "press_kind": "game",
            "press_action": "v_lights" }));
        let reconnect = binding_identity(&json!({
            "field_id": "health", "press_kind": "reconnect" }));
        assert!(game.contains("press_kind=game"), "{game}");
        assert!(game.contains("press_action=v_lights"), "{game}");
        assert_ne!(game, reconnect,
            "B01: Status press_kind flip changes the identity");
        // Encoder: turn_kind flip behind the same press_action.
        let turn_game = binding_identity(&json!({
            "press_kind": "game", "press_action": "v_lights",
            "turn_kind": "game", "turn_right_action": "v_doors",
            "turn_left_action": "v_gear" }));
        let turn_none = binding_identity(&json!({
            "press_kind": "game", "press_action": "v_lights",
            "turn_kind": "none" }));
        assert!(turn_game.contains("turn_kind=game"), "{turn_game}");
        assert!(turn_game.contains("turn_right_action=v_doors"), "{turn_game}");
        assert_ne!(turn_game, turn_none,
            "B01: encoder turn_kind flip changes the identity");
        // Every other family picker is named too.
        for (settings, needle) in [
            (json!({ "mm_press": "cycle" }), "cycle"),
            (json!({ "om_press": "forward" }), "forward"),
            (json!({ "qt_press": "none" }), "none"),
            (json!({ "ms_press": "v_x" }), "v_x"),
            (json!({ "fi_press": "v_y" }), "v_y"),
            (json!({ "pl_press": "v_z" }), "v_z"),
            (json!({ "ss_press": "v_w" }), "v_w"),
            (json!({ "nav_kind": "tab", "nav_page": 2 }), "nav_page=2"),
            (json!({ "navd_push": "qt" }), "qt"),
            (json!({ "action_name": "v_lights", "hold_to_confirm": true }),
                "hold_to_confirm=true"),
            (json!({ "action_name": "v_ping", "press_hold": "held" }),
                "press_hold=held"),
            (json!({ "gk_view": "fps", "press_kind": "reconnect" }),
                "gk_view=fps"),
        ] {
            let identity = binding_identity(&settings);
            assert!(identity.contains(needle),
                "B01: {settings} identity {identity:?} names {needle}");
        }
        // Visual-only settings never enter the identity.
        assert_eq!(binding_identity(&json!({
            "action_name": "v_lights", "accent": "#ff0000",
            "label": "Lights" })), "v_lights");
    }

    #[test]
    fn globals_generation_persists_monotonically() {
        // M01: the generation survives a coordinator restart
        // (persisted beside the globals), so a panel left open
        // never sees it go backwards.
        let (mut app, _plugin) = test_app();
        let edits_path = app.edits_path.clone();
        app.set_globals(json!({ "demo_mode": "off", "key_intro": "scan" }))
            .expect("first save");
        let first = app.globals_generation;
        assert!(first > 0);
        assert_eq!(persisted_globals_generation(&edits_path), first,
            "generation persisted with the globals");
        // The stamp never rides in memory or to surfaces.
        assert!(app.globals.get("voidglass_globals_generation").is_none());
        assert_eq!(app.inspector_globals()["voidglass_globals_generation"],
            json!(first));
        app.set_globals(json!({ "demo_mode": "off", "key_intro": "power" }))
            .expect("second save");
        assert_eq!(app.globals_generation, first + 1);
        assert_eq!(persisted_globals_generation(&edits_path), first + 1);
        // Restart: load + seed exactly as main does.
        let (globals, _persisted_demo, _warning) =
            load_globals(&edits_path, None);
        assert!(globals.get("voidglass_globals_generation").is_none(),
            "stamp stripped from loaded globals");
        assert_eq!(persisted_globals_generation(&edits_path), first + 1,
            "restart seeds the persisted generation, never 0");
    }

    #[test]
    fn shell_surround_follows_the_appearance_theme() {
        // tests/shell_theme.js drives the real theme block from ui.html.
        run_shell_node_test("shell_theme.js", "shell-theme");
    }

    #[test]
    fn the_plugin_resolved_theme_reaches_every_shell_surround() {
        let (mut app, mut plugin) = test_app();
        let (_, mut admin) = join_deck(&mut app, 1, "sA", true);
        let (_, mut lan) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin); drain(&mut admin); drain(&mut lan);

        // Registering registers the virtual shell-theme inspector,
        // so the plugin reports the resolved theme even with no
        // Property Inspector open.
        app.on_plugin(&json!({ "event": "registerPlugin" }).to_string());
        let sent = drain(&mut plugin);
        assert!(sent.iter().any(|m| m["event"] == "propertyInspectorDidAppear"
            && m["context"] == SHELL_THEME_CONTEXT),
            "virtual inspector registered: {sent:?}");
        drain(&mut admin); drain(&mut lan);

        // Its payload (Auto in an Aegis ship) broadcasts to admin
        // and LAN alike, reduced to the sanitized report.
        let payload = json!({ "source": "none", "theme": {
            "source": "auto", "id": "aegis", "name": "Aegis Dynamics",
            "manufacturer": "Aegis Dynamics",
            "roles": { "accent": "#5cbbd9" } } });
        app.on_plugin(&json!({ "event": "sendToPropertyInspector", "action": TRIGGER,
            "context": SHELL_THEME_CONTEXT, "payload": payload }).to_string());
        for (label, rx) in [("admin", &mut admin), ("lan", &mut lan)] {
            let got = drain(rx);
            assert!(got.iter().any(|m| m["t"] == "theme"
                && m["theme"]["id"] == "aegis"
                && m["theme"]["manufacturer"] == "Aegis Dynamics"
                && m["theme"].get("roles").is_none()),
                "{label} surround hears the resolved theme: {got:?}");
        }
        // A fresh snapshot carries it too, LAN included.
        let (snap_lan, _direct) = join_deck(&mut app, 3, "sC", false);
        assert_eq!(snap_lan["theme"]["id"], "aegis");

        // The same report again is not rebroadcast; a bogus one is
        // ignored rather than broadcast.
        app.on_plugin(&json!({ "event": "sendToPropertyInspector", "action": TRIGGER,
            "context": SHELL_THEME_CONTEXT, "payload": payload }).to_string());
        app.on_plugin(&json!({ "event": "sendToPropertyInspector", "action": TRIGGER,
            "context": SHELL_THEME_CONTEXT,
            "payload": { "theme": { "source": "auto", "id": "vanduul",
                "name": "Vanduul", "manufacturer": "Vanduul" } } }).to_string());
        assert!(drain(&mut lan).iter().all(|m| m["t"] != "theme"),
            "no duplicate or bogus theme broadcast");
        assert_eq!(app.shell_theme["id"], "aegis");

        // Plugin down clears it everywhere: no stale ship surround,
        // and no stale ship in an open inspector's Current label.
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut inspector_rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx, true, Some("sA".to_owned()), tx);
        drain(&mut inspector_rx);
        app.plugin_down("the plugin exited".to_owned());
        assert!(drain(&mut lan).iter().any(|m| m["t"] == "theme" && m["theme"].is_null()),
            "LAN surround cleared with the plugin");
        assert!(app.shell_theme.is_null());
        assert!(drain(&mut inspector_rx).iter()
            .any(|m| m["event"] == "voidglassThemeCleared"),
            "inspector told to clear its theme label with the plugin");
    }

    #[test]
    fn lan_theme_globals_are_an_exact_allowlist() {
        // Crafted globals: prefix-sharing secrets and nested
        // passphrase-shaped values must never ride to a LAN deck.
        let globals = json!({
            "demo_mode": "data",
            "passphrase": "top-secret",
            "theme_source": "auto",
            "theme_pinned": "drake",
            "theme_accent": "#112233",
            "theme_danger": "not-a-colour",
            "theme_passphrase": "prefix-secret",
            "theme_evil": "evil",
            "theme_custom": {
                "drake": { "accent": "#123456", "passphrase": "nested-secret",
                           "bright": "also-not-a-colour" },
                "vanduul": { "accent": "#654321" },
                "custom": { "panel": "#010203" },
            },
            "key_intro": "scan",
        });
        let lan = lan_theme_globals(&globals);
        assert_eq!(lan, json!({
            "theme_source": "auto",
            "theme_pinned": "drake",
            "theme_accent": "#112233",
            "theme_custom": {
                "drake": { "accent": "#123456" },
                "custom": { "panel": "#010203" },
            },
        }));
        // Whitespace-stored values normalize as the plugin reads
        // them (trimmed), so a LAN surround follows the keys.
        let lan = lan_theme_globals(&json!({
            "theme_source": " pinned ", "theme_pinned": " anvil ",
            "theme_accent": " #112233 ",
            "theme_custom": { "anvil": { "accent": " #123456 " } },
        }));
        assert_eq!(lan, json!({
            "theme_source": "pinned", "theme_pinned": "anvil",
            "theme_accent": "#112233",
            "theme_custom": { "anvil": { "accent": "#123456" } },
        }), "LAN theme trims like the plugin");
        // Through the real surface, and admin redaction is recursive.
        let (mut app, _plugin) = test_app();
        app.globals = globals;
        let lan = app.browser_globals(false);
        assert!(!format!("{lan:?}").contains("secret"), "LAN leak: {lan:?}");
        assert_eq!(lan["demo_mode"], "data");
        let admin = app.browser_globals(true);
        assert!(!format!("{admin:?}").contains("secret"),
            "nested passphrase reached an admin browser deck: {admin:?}");
    }

    #[test]
    fn theme_makers_match_the_shell_table() {
        let start = UI.find("const SHELL_THEMES = ").expect("SHELL_THEMES in ui.html")
            + "const SHELL_THEMES = ".len();
        let end = start + UI[start..].find(';').expect("SHELL_THEMES ends");
        let table: Value = serde_json::from_str(&UI[start..end]).expect("SHELL_THEMES is JSON");
        let mut ids: Vec<&str> = table.as_object().expect("object").keys()
            .map(String::as_str).collect();
        ids.sort_unstable();
        let mut makers: Vec<&str> = THEME_MAKERS.to_vec();
        makers.sort_unstable();
        assert_eq!(ids, makers);
    }

    #[test]
    fn snapshot_profiles_carry_deck_shape_for_the_picker() {
        // Alpha is a Plus (4x2 + 4 dials), Beta an XL (8x4, no dials):
        // the picker renders size/counts/preview from these fields.
        let (mut app, _plugin) = test_app();
        let (snapshot, _direct) = join_deck(&mut app, 1, "sA", false);
        let profiles = snapshot["profiles"].as_array().expect("profiles");
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0]["columns"], 4);
        assert_eq!(profiles[0]["rows"], 2);
        assert_eq!(profiles[0]["dials"], 4);
        assert_eq!(profiles[1]["columns"], 8);
        assert_eq!(profiles[1]["rows"], 4);
        assert_eq!(profiles[1]["dials"], 0);
        let actions = snapshot["actions"].as_array().expect("actions");
        assert_eq!(actions[0]["icon"], "/bundle/imgs/actions/trigger.png");
        assert_eq!(actions[0]["description"], "Fire a Star Citizen action.");
    }

    #[test]
    fn swap_moves_the_whole_tile_and_only_admin_current_generation_may() {
        // Alpha a1: k:0,0 = v_lights, k:1,0 = v_eject (dangerous).
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", true);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        view(&mut app, 2, "sB", 1, "b1"); // B on another profile
        drain(&mut plugin); drain(&mut direct_a); drain(&mut direct_b);
        let gen = app.decks[&1].generation;
        let swap = |app: &mut App, conn: u64, session: &str, from: &str, to: &str, gen: u64| {
            app.on_browser(conn, session, false,
                &json!({ "t": "swap", "key": from, "to": to, "gen": gen }));
        };
        // LAN deck (non-admin, even on the right generation): refused.
        let gen_b = app.decks[&2].generation;
        swap(&mut app, 2, "sB", "k:0,0", "k:1,0", gen_b);
        // Stale generation from the admin: refused.
        swap(&mut app, 1, "sA", "k:0,0", "k:1,0", gen + 99);
        // Key onto dial / out of bounds / empty source: refused.
        swap(&mut app, 1, "sA", "k:0,0", "e:0", gen);
        swap(&mut app, 1, "sA", "k:0,0", "k:9,9", gen);
        swap(&mut app, 1, "sA", "k:3,1", "k:0,0", gen);
        let actions = &app.profiles[0].page_map["a1"].actions;
        assert_eq!(actions.iter().find(|a| a.column == 0).unwrap().settings["action"], "v_lights",
            "no refused swap moved anything");
        drain(&mut direct_a); drain(&mut direct_b); drain(&mut plugin);

        // The real swap: eject (with its settings) moves to k:0,0.
        swap(&mut app, 1, "sA", "k:1,0", "k:0,0", gen);
        let actions = &app.profiles[0].page_map["a1"].actions;
        let at = |column: u32| actions.iter().find(|a| a.column == column && a.row == 0).unwrap();
        assert_eq!(at(0).settings["action"], "v_eject");
        assert_eq!(at(1).settings["action"], "v_lights");
        assert!(app.decks[&1].generation > gen, "generation bumped");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_eject");
        assert!(drain(&mut direct_b).is_empty(), "other profile deck untouched");
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "willDisappear"), 2);
        assert_eq!(count(&sent, "willAppear"), 2);
        assert_eq!(count(&sent, "keyDown"), 0, "editing sends no presses");

        // Persisted: both slots recorded with identity + settings, and
        // a fresh app applying those edits reproduces the swap.
        let edits = app.edits.clone();
        assert_eq!(edits["Alpha"]["a1"]["k:0,0"]["settings"]["action"], "v_eject");
        assert_eq!(edits["Alpha"]["a1"]["k:1,0"]["settings"]["action"], "v_lights");
        let (mut fresh, _plugin) = test_app();
        fresh.edits = edits;
        fresh.apply_edits();
        let actions = &fresh.profiles[0].page_map["a1"].actions;
        assert_eq!(actions.iter().find(|a| a.column == 0).unwrap().settings["action"], "v_eject",
            "swap survives restart via the edits file");

        // Move onto an empty slot: source becomes empty, recorded null.
        let gen = app.decks[&1].generation;
        swap(&mut app, 1, "sA", "k:0,0", "k:3,1", gen);
        assert!(!app.decks[&1].slots.contains_key("k:0,0"));
        assert_eq!(app.decks[&1].slots["k:3,1"].action.settings["action"], "v_eject");
        assert_eq!(app.edits["Alpha"]["a1"]["k:0,0"], Value::Null);
    }

    #[test]
    fn two_decks_have_independent_views_and_no_broadcast_leakage() {
        let (mut app, mut plugin) = test_app();
        let (snap_a, mut direct_a) = join_deck(&mut app, 1, "sA", true);
        let (snap_b, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        assert_ne!(snap_a["device"], snap_b["device"], "distinct plugin devices");
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "deviceDidConnect"), 2);
        assert_eq!(count(&sent, "willAppear"), 4);
        let contexts: std::collections::HashSet<&str> = sent.iter()
            .filter(|m| m["event"] == "willAppear")
            .map(|m| m["context"].as_str().unwrap()).collect();
        assert_eq!(contexts.len(), 4, "every slot instance has its own context");
        for message in sent.iter().filter(|m| m["event"] == "willAppear") {
            let owner = if message["device"] == snap_a["device"] { 1 } else { 2 };
            assert!(app.decks[&owner].slots.values().any(|s| s.context == message["context"]),
                "willAppear device names the deck that owns the context");
        }

        // B (LAN, non-admin) moves to another profile/page; A is untouched
        // and receives nothing at all.
        let gen_a = app.decks[&1].generation;
        view(&mut app, 2, "sB", 1, "b1");
        let to_b = drain(&mut direct_b);
        assert_eq!(to_b.len(), 1);
        assert_eq!(to_b[0]["t"], "snapshot");
        assert_eq!(to_b[0]["view"]["profile"], 1);
        assert!(drain(&mut direct_a).is_empty(), "no snapshot leaks to the other deck");
        assert_eq!(app.decks[&1].view.page, "a1");
        assert_eq!(app.decks[&1].generation, gen_a);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "deviceDidDisconnect"), 1, "only B's old model disconnects");
        assert_eq!(sent.iter().find(|m| m["event"] == "deviceDidDisconnect").unwrap()["device"],
                   snap_b["device"]);
        assert_eq!(count(&sent, "willDisappear"), 2);
        assert_eq!(count(&sent, "willAppear"), 2);

        // A turns its own page; B stays where it was.
        view(&mut app, 1, "sA", 0, "a2");
        assert_eq!(app.decks[&2].view.page, "b1");
        assert!(drain(&mut direct_b).is_empty());
    }

    #[test]
    fn plugin_messages_route_by_context_and_device_only() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", false);
        let (snap_b, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin);

        let ctx_a = context_of(&app, 1, "k:0,0");
        app.on_plugin(&json!({ "event": "setTitle", "context": ctx_a,
            "payload": { "title": "hello", "state": 0 } }).to_string());
        assert!(drain(&mut direct_a).is_empty(),
            "face updates are rate-limited, not sent one by one");
        app.flush_dirty_slots(4);
        let to_a = drain(&mut direct_a);
        assert_eq!(to_a.len(), 1);
        assert_eq!(to_a[0]["t"], "slot");
        assert!(drain(&mut direct_b).is_empty(), "slot update reaches its owner only");

        let ctx_b = context_of(&app, 2, "k:0,0");
        app.on_plugin(&json!({ "event": "showOk", "context": ctx_b }).to_string());
        assert_eq!(drain(&mut direct_b)[0]["t"], "flash");
        assert!(drain(&mut direct_a).is_empty(), "flash reaches its owner only");

        // switchToProfile names B's device: only B switches.
        app.on_plugin(&json!({ "event": "switchToProfile", "device": snap_b["device"],
            "payload": { "profile": "Beta", "page": 0 } }).to_string());
        assert_eq!(app.decks[&2].view.page, "b1");
        assert_eq!(app.decks[&1].view.page, "a1");
        assert!(drain(&mut direct_a).is_empty());

        // An unknown device switches nobody.
        app.on_plugin(&json!({ "event": "switchToProfile", "device": "no-such-device",
            "payload": { "profile": "Beta", "page": 0 } }).to_string());
        assert_eq!(app.decks[&1].view.page, "a1");
        assert_eq!(app.decks[&2].view.page, "b1");
    }

    #[test]
    fn dangerous_press_is_a_physical_hold_with_hold_to_confirm_forced() {
        // Regression (tester, real game): the old adapter confirm dialog
        // sent keyDown+keyUp instantly, cancelling the plugin's 1.5 s
        // hold-to-confirm, so self-destruct/EXT SEAT never fired. Now
        // the press is a physical hold and the plugin ring is the gate.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", false);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin);
        press(&mut app, 1, "sA", "k:1,0", true); // v_eject, held
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyDown"), 1);
        assert_eq!(count(&sent, "keyUp"), 0, "no instant release cancelling the hold");
        assert_eq!(sent[0]["payload"]["settings"]["hold_to_confirm"], true,
            "plugin always sees hold-to-confirm for dangerous actions");
        assert!(drain(&mut direct_a).is_empty(), "no confirm dialog");
        // Duplicate down while held does not re-arm/re-send.
        press(&mut app, 1, "sA", "k:1,0", true);
        assert!(drain(&mut plugin).is_empty());
        // Page change cancels the hold before threshold (H2: a
        // cancel_press, never a synthesised keyUp that could fire
        // a charged action).
        let ctx_a = context_of(&app, 1, "k:1,0");
        view(&mut app, 1, "sA", 0, "a2");
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "cancellation is not a release");
        assert_eq!(cancels(&sent).len(), 1);
        assert_eq!(cancels(&sent)[0]["payload"]["cancel_press"], ctx_a);
        assert!(app.decks[&1].held.is_empty());
        // B's hold is independent; release sends exactly one keyUp.
        press(&mut app, 2, "sB", "k:1,0", true);
        press(&mut app, 2, "sB", "k:1,0", false);
        press(&mut app, 2, "sB", "k:1,0", false);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyDown"), 1);
        assert_eq!(count(&sent, "keyUp"), 1);
        assert!(drain(&mut direct_b).is_empty());
        // Tap/rotate on a dangerous slot refuse, send nothing.
        let gen = app.decks[&2].generation;
        for message in [
            json!({ "t": "tap", "key": "k:1,0", "hold": true, "x": 1, "y": 1, "gen": gen }),
            json!({ "t": "rotate", "key": "k:1,0", "ticks": 1, "pressed": false, "gen": gen }),
        ] {
            app.on_browser(2, "sB", false, &message);
            assert_eq!(drain(&mut direct_b)[0]["t"], "refused");
        }
        assert!(drain(&mut plugin).is_empty());
    }

    #[test]
    fn disconnecting_one_deck_cancels_and_disappears_only_it() {
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", false);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        let device_a = app.decks[&1].device.0.clone();
        press(&mut app, 1, "sA", "k:0,0", true); // held down when it vanishes
        drain(&mut plugin);

        app.leave(1);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "disconnect cancels, never releases (H2)");
        assert_eq!(cancels(&sent).len(), 1, "held key cancelled");
        assert_eq!(count(&sent, "willDisappear"), 2);
        assert_eq!(count(&sent, "deviceDidDisconnect"), 1);
        assert_eq!(sent.iter().find(|m| m["event"] == "deviceDidDisconnect").unwrap()["device"],
                   device_a);
        assert!(!app.decks.contains_key(&1));

        // B still works end to end.
        press(&mut app, 2, "sB", "k:0,0", true);
        press(&mut app, 2, "sB", "k:0,0", false);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyDown"), 1);
        assert_eq!(count(&sent, "keyUp"), 1);
        assert_eq!(sent[0]["context"], context_of(&app, 2, "k:0,0"));
        assert!(drain(&mut direct_b).is_empty());
    }

    #[test]
    fn held_cancellation_on_view_change_is_per_deck() {
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", false);
        join_deck(&mut app, 2, "sB", false);
        press(&mut app, 1, "sA", "k:0,0", true);
        press(&mut app, 2, "sB", "k:0,0", true);
        let ctx_a = context_of(&app, 1, "k:0,0");
        drain(&mut plugin);

        view(&mut app, 1, "sA", 0, "a2");
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "cancellation is not a release (H2)");
        let cancelled = cancels(&sent);
        assert_eq!(cancelled.len(), 1, "only A's hold is cancelled");
        assert_eq!(cancelled[0]["context"], ctx_a);
        assert_eq!(cancelled[0]["payload"]["cancel_press"], ctx_a);
        assert!(app.decks[&2].held.contains_key("k:0,0"), "B is still holding");

        press(&mut app, 2, "sB", "k:0,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyUp"), 1);
    }

    #[test]
    fn connections_are_capped_and_refused_gracefully() {
        let (mut app, mut plugin) = test_app();
        for conn in 1..=MAX_DECKS as u64 {
            let (snapshot, _direct) = join_deck(&mut app, conn, "s", false);
            assert_eq!(snapshot["t"], "snapshot");
        }
        let (refused, _direct) = join_deck(&mut app, 99, "s", false);
        assert_eq!(refused["t"], "full");
        assert_eq!(app.decks.len(), MAX_DECKS);
        assert_eq!(count(&drain(&mut plugin), "deviceDidConnect"), MAX_DECKS,
            "the refused connection registers no device");

        // Its messages name no deck and send nothing.
        app.on_browser(99, "s", false, &json!({ "t": "key", "key": "k:0,0", "down": true, "gen": 1 }));
        assert!(drain(&mut plugin).is_empty());
    }

    #[test]
    fn settings_and_assign_propagate_to_decks_showing_the_same_slot() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", true);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin);

        // B is physically holding the eject slot...
        press(&mut app, 2, "sB", "k:1,0", true);
        drain(&mut plugin);

        // ...and the admin changes that slot's settings on A. B's copy
        // updates, both plugin instances are told, B's hold is cancelled
        // (any arming hold-to-confirm dies with it).
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:1,0",
            "gen": app.decks[&1].generation,
            "settings": { "action": "v_lights" } }));
        assert_eq!(app.decks[&2].slots["k:1,0"].action.settings["action"], "v_lights");
        let to_b = drain(&mut direct_b);
        assert_eq!(to_b.len(), 1, "B01: one atomic slot message, no generation first");
        assert_eq!(to_b[0]["t"], "slot");
        assert_eq!(to_b[0]["generation"], app.decks[&2].generation);
        assert!(to_b[0]["slot"]["input_rev"].is_number());
        assert_eq!(to_b[0]["slot"]["binding"], "v_lights");
        drain(&mut direct_a);
        let sent = drain(&mut plugin);
        // Both decks' instances rotate (B1): willDisappear old
        // + willAppear new per deck, no didReceiveSettings.
        assert_eq!(count(&sent, "willDisappear"), 2);
        assert_eq!(count(&sent, "willAppear"), 2);
        assert_eq!(count(&sent, "didReceiveSettings"), 0);
        assert_eq!(count(&sent, "keyUp"), 0, "settings change cancels, never releases (H2)");
        assert_eq!(cancels(&sent).len(), 1, "settings change cancels the hold");
        assert!(app.decks[&2].held.is_empty());

        // A LAN deck still may not change settings itself.
        app.on_browser(2, "sB", false, &json!({ "t": "settings", "key": "k:0,0",
            "gen": app.decks[&2].generation,
            "settings": { "action": "v_eject" } }));
        assert_eq!(drain(&mut direct_b)[0]["t"], "refused");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights");
        drain(&mut direct_a); // the refusal is logged to admins

        // Assign clears the slot on every deck showing the page, then
        // re-appears it with fresh, distinct contexts on both.
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:0,0", "uuid": "",
            "gen": app.decks[&1].generation }));
        assert!(!app.decks[&1].slots.contains_key("k:0,0"));
        assert!(!app.decks[&2].slots.contains_key("k:0,0"));
        assert_eq!(count(&drain(&mut plugin), "willDisappear"), 2);
        assert_eq!(drain(&mut direct_a)[0]["t"], "snapshot");
        assert_eq!(drain(&mut direct_b)[0]["t"], "snapshot");

        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:0,0", "uuid": TRIGGER,
            "gen": app.decks[&1].generation }));
        assert_ne!(context_of(&app, 1, "k:0,0"), context_of(&app, 2, "k:0,0"));
        assert_eq!(count(&drain(&mut plugin), "willAppear"), 2);
    }

    #[test]
    fn plugin_restart_reregisters_every_deck() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", false);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        press(&mut app, 1, "sA", "k:1,0", true); // dangerous hold on A
        drain(&mut direct_a);
        drain(&mut plugin);

        app.plugin_down("the plugin exited".to_owned());
        assert_eq!(drain(&mut direct_a)[0]["t"], "plugin");
        assert_eq!(drain(&mut direct_b)[0]["t"], "plugin");
        assert!(app.decks[&1].held.is_empty(), "holds die with the plugin");

        // The new process registers: every deck reconnects and re-appears.
        let (plugin_tx, mut plugin2) = mpsc::unbounded_channel();
        app.plugin = Some(plugin_tx);
        assert_eq!(app.registration_info()["devices"].as_array().unwrap().len(), 2);
        app.on_plugin(&json!({ "event": "registerPlugin" }).to_string());
        let sent = drain(&mut plugin2);
        assert_eq!(count(&sent, "deviceDidConnect"), 2);
        assert_eq!(count(&sent, "willAppear"), 4);
        assert_eq!(drain(&mut direct_a)[0]["status"], "running");
        assert_eq!(drain(&mut direct_b)[0]["status"], "running");
        let _ = &mut plugin;
    }

    #[test]
    fn inspector_messages_route_to_the_owning_deck() {
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", true);
        join_deck(&mut app, 2, "sB", true);
        drain(&mut plugin);
        let ctx_b = context_of(&app, 2, "k:0,0");
        let device_b = app.decks[&2].device.0.clone();

        let (inspector_tx, mut inspector_rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx_b.clone(), true, None, inspector_tx);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "propertyInspectorDidAppear"), 1);
        assert_eq!(sent[0]["device"], device_b, "inspector appears on B's device");

        app.on_plugin(&json!({ "event": "sendToPropertyInspector", "action": TRIGGER,
            "context": ctx_b, "payload": { "x": 1 } }).to_string());
        assert_eq!(drain(&mut inspector_rx).len(), 1);

        app.on_inspector(100, &ctx_b, true, None, &json!({ "event": "getSettings" }));
        let reply = drain(&mut inspector_rx);
        assert_eq!(reply.len(), 1);
        assert_eq!(reply[0]["device"], device_b);
        // Same context on another socket: not admitted, zero effect.
        app.on_inspector(101, &ctx_b, true, None,
            &json!({ "event": "setGlobalSettings", "payload": { "demo_mode": "data" } }));
        assert_eq!(app.globals["demo_mode"], "off");
        assert!(drain(&mut plugin).is_empty());
        assert!(drain(&mut inspector_rx).is_empty());
    }
    #[test]
    fn tokens_and_pair_codes_come_from_the_os_csprng() {
        // getrandom on every platform (BCryptGenRandom on Windows); there
        // is no time-based fallback to regress to.
        let a = os_random(16);
        let b = os_random(16);
        assert_eq!(a.len(), 16);
        assert_ne!(a, b);
        let (t1, t2) = (new_token(), new_token());
        assert_eq!(t1.len(), 32);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(t1, t2);
        let code = new_pair_code();
        assert_eq!(code.len(), 6);
        assert!(code.chars().all(|c| c.is_ascii_digit()));
    }

    #[test]
    fn expired_pair_code_regenerates_and_expired_session_is_dead() {
        let auth = Auth::new(Some("123456".to_owned()));
        // Expire the code: an attempt with the old code fails AND a fresh
        // code is minted, so the PC never shows a dead code.
        auth.code.lock().unwrap().1 = Instant::now() - Duration::from_secs(1);
        assert!(auth.pair("123456", false, "127.0.0.1".parse().unwrap()).is_none());
        let fresh = auth.code.lock().unwrap().0.clone();
        assert!(auth.code.lock().unwrap().1 > Instant::now());
        // Timer path: expire again, refresh mints another.
        auth.code.lock().unwrap().1 = Instant::now() - Duration::from_secs(1);
        assert!(auth.refresh_expired_code());
        assert!(!auth.refresh_expired_code(), "fresh code is left alone");
        let _ = fresh;
        // A revoke subscriber registered before the revoke (the
        // subscribe-before-join order) always sees it.
        let mut revoked = auth.revoke_tx.subscribe();
        let token = {
            let code = auth.code.lock().unwrap().0.clone();
            auth.pair(&code, false, "127.0.0.1".parse().unwrap()).expect("pairs")
        };
        assert!(auth.session_valid(&token));
        auth.sessions.lock().unwrap().get_mut(&token).unwrap().1 =
            Instant::now() - Duration::from_secs(1);
        assert!(!auth.session_valid(&token), "12h expiry is enforced, not just at connect");
        auth.revoke_all();
        assert!(revoked.try_recv().is_ok(), "pre-registered subscriber sees the revoke");
    }

    #[test]
    fn a_globals_change_cancels_every_in_flight_hold() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct_a) = join_deck(&mut app, 1, "sA", true);
        let (snap_b, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        assert_eq!(snap_b["globals"], json!({ "demo_mode": "off" }));
        drain(&mut plugin);
        press(&mut app, 2, "sB", "k:1,0", true); // dangerous hold begun live
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1);
        // Admin switches demo on mid-hold: the hold is cancelled, so it
        // can never complete against either world.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "data" } }));
        drain(&mut direct_a);
        let to_b = drain(&mut direct_b);
        assert_eq!(to_b[0]["globals"], json!({ "demo_mode": "data" }));
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "globals change cancels, never releases (H2)");
        assert_eq!(cancels(&sent).len(), 1, "hold cancelled");
        assert_eq!(cancels(&sent)[0]["payload"]["cancel_all_presses"], true,
            "a globals change cancels every deck's holds at once");
        assert!(app.decks[&2].held.is_empty());
        // A globals change via the plugin's own setGlobalSettings
        // cancels too — but its demo_mode is shell-owned and ignored:
        // a stale plugin write cannot move the selector.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "off" } }));
        drain(&mut plugin); drain(&mut direct_a); drain(&mut direct_b);
        press(&mut app, 2, "sB", "k:1,0", true);
        drain(&mut plugin);
        app.on_plugin(&json!({ "event": "setGlobalSettings",
            "payload": { "demo_mode": "data", "key_intro": "wipe" } }).to_string());
        assert_eq!(app.globals["demo_mode"], "off",
            "plugin write cannot move the demo selector");
        drain(&mut direct_a); drain(&mut direct_b);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0);
        assert_eq!(cancels(&sent).len(), 1);
        assert_eq!(cancels(&sent)[0]["payload"]["cancel_all_presses"], true);
        assert!(app.decks[&2].held.is_empty());
    }

    #[test]
    fn demo_mode_never_forwards_a_game_press_to_the_plugin() {
        // tester, 26 Dec 2026, packaged build: in Demo mode, Master
        // Mode and Operator Mode still acted on the live game. The
        // plugin-side recording test passed because it drove the
        // plugin directly with demo globals already applied; the
        // shipped path is shell -> plugin, and the shell forwarded
        // every press in demo, trusting the plugin's demo state to
        // match the selector. Any desync (a dropped globals send, a
        // stale plugin globals write overwriting the selector, a
        // restart race) then leaked live. The shell is the demo
        // authority, so it must not forward a game press at all in
        // demo — whatever the plugin currently believes.
        let (mut app, mut plugin) = test_app(); // live; demo selected below
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        // Shipped-profile slots: Master (mm_press nav_scm), Operator
        // (no settings), a Master dial, plus the local-only Status
        // and Page keys that must keep working in demo.
        for (key, uuid) in [
            ("k:2,0", "com.cloudimperiumgames.stardeck.master-mode"),
            ("k:3,0", "com.cloudimperiumgames.stardeck.operator-mode"),
            ("k:0,1", "com.cloudimperiumgames.stardeck.status"),
            ("k:1,1", "com.cloudimperiumgames.stardeck.page-nav"),
            ("e:0", "com.cloudimperiumgames.stardeck.encoder-master-mode"),
        ] {
            let gen = app.decks[&1].generation;
            app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": key,
                "uuid": uuid, "gen": gen }));
        }
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:2,0",
            "gen": gen, "settings": { "mm_press": "nav_scm" } }));
        drain(&mut plugin); drain(&mut direct);

        // Positive control: live, the Master press is forwarded.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "off" } }));
        drain(&mut plugin); drain(&mut direct);
        press(&mut app, 1, "sA", "k:2,0", true);
        press(&mut app, 1, "sA", "k:2,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1,
            "live Master press reaches the plugin (recorder is live)");

        // Telemetry selection path: the selector switches to demo.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "data" } }));
        let sent = drain(&mut plugin);
        assert!(sent.iter().any(|m| m["event"] == "didReceiveGlobalSettings"
            && m["payload"]["settings"]["demo_mode"] == "data"),
            "plugin told demo is on: {sent:?}");
        drain(&mut direct);

        // A stale plugin globals write (its installed-decks record
        // carries the full globals it last saw) must not overwrite
        // the selector's demo mode in the shell.
        app.on_plugin(&json!({ "event": "setGlobalSettings",
            "payload": { "demo_mode": "off", "installed_decks": ["x"] } }).to_string());
        assert_eq!(app.globals["demo_mode"], "data",
            "plugin write cannot move the demo selector");
        drain(&mut plugin); drain(&mut direct);

        // Every game press shape in demo: key down/up (Master,
        // Operator, Trigger), dial push, rotate and tap. None may
        // reach the plugin; the deck still flashes ok.
        for key in ["k:2,0", "k:3,0", "k:0,0"] {
            press(&mut app, 1, "sA", key, true);
            press(&mut app, 1, "sA", key, false);
        }
        let gen = app.decks[&1].generation;
        for message in [
            json!({ "t": "dial", "key": "e:0", "down": true, "gen": gen }),
            json!({ "t": "dial", "key": "e:0", "down": false, "gen": gen }),
            json!({ "t": "rotate", "key": "e:0", "ticks": 3, "pressed": false, "gen": gen }),
            json!({ "t": "rotate", "key": "e:0", "ticks": -3, "pressed": true, "gen": gen }),
            json!({ "t": "tap", "key": "e:0", "hold": false, "gen": gen }),
            json!({ "t": "tap", "key": "e:0", "hold": true, "gen": gen }),
        ] {
            app.on_browser(1, "sA", true, &message);
        }
        let sent = drain(&mut plugin);
        for event in ["keyDown", "keyUp", "dialDown", "dialUp", "dialRotate", "touchTap"] {
            assert_eq!(count(&sent, event), 0,
                "demo forwarded {event} to the plugin: {sent:?}");
        }
        assert!(app.decks[&1].held.is_empty(), "demo press inserts no hold");
        let replies = drain(&mut direct);
        assert!(replies.iter().any(|m| m["t"] == "flash" && m["kind"] == "ok"),
            "demo press still flashes ok: {replies:?}");

        // Local-only keys keep working in demo: Status cycles its
        // view and Page navigates, both inside the plugin.
        press(&mut app, 1, "sA", "k:0,1", true);
        press(&mut app, 1, "sA", "k:0,1", false);
        press(&mut app, 1, "sA", "k:1,1", true);
        press(&mut app, 1, "sA", "k:1,1", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 2,
            "Status and Page still reach the plugin in demo");

        // Leaving demo re-opens dispatch.
        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "off" } }));
        drain(&mut plugin); drain(&mut direct);
        press(&mut app, 1, "sA", "k:3,0", true);
        press(&mut app, 1, "sA", "k:3,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1,
            "live Operator press reaches the plugin again");
    }


    #[test]
    fn demo_navigation_dial_qt_push_and_status_reconnect_never_forward() {
        // Audit H1: the Navigation dial was exempted from the demo
        // gate unconditionally, but navd_push "qt" makes its push
        // fire the quantum-mode game action in the plugin. Under
        // shell/plugin demo desync a demo dial-down fired live.
        // Turn/tap only move the dial's local view and stay local;
        // a Status key set to reconnect is likewise not forwarded
        // in demo, while a cycling Status key still cycles.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        for (key, uuid) in [
            ("e:0", "com.cloudimperiumgames.stardeck.encoder-navigation"),
            ("k:0,1", "com.cloudimperiumgames.stardeck.status"),
        ] {
            let gen = app.decks[&1].generation;
            app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": key,
                "uuid": uuid, "gen": gen }));
        }
        // Poisoned/desynced settings straight into the slots: the
        // gate must read them trimmed, exactly as the plugin does.
        app.decks.get_mut(&1).unwrap().slots.get_mut("e:0").unwrap()
            .action.settings = json!({ "navd_push": " qt " });
        app.decks.get_mut(&1).unwrap().slots.get_mut("k:0,1").unwrap()
            .action.settings = json!({ "press_kind": " reconnect ",
                                       "press_action": "v_lights" });
        drain(&mut plugin); drain(&mut direct);
        let dial = |app: &mut App, down: bool| {
            let mut message = json!({ "t": "dial", "key": "e:0", "down": down });
            if !down {
                if let Some(held) = app.decks[&1].held.get("e:0") {
                    message["gesture"] = json!(held.gesture);
                }
            }
            let message = stamped(app, 1, "e:0", message);
            app.on_browser(1, "sA", true, &message);
        };
        // Positive control: live, the qt dial push forwards.
        dial(&mut app, true);
        dial(&mut app, false);
        assert_eq!(count(&drain(&mut plugin), "dialDown"), 1,
            "live qt dial push reaches the plugin (recorder is live)");

        app.on_browser(1, "sA", true,
            &json!({ "t": "globals", "globals": { "demo_mode": "data" } }));
        drain(&mut plugin); drain(&mut direct);
        dial(&mut app, true);
        dial(&mut app, false);
        press(&mut app, 1, "sA", "k:0,1", true);
        press(&mut app, 1, "sA", "k:0,1", false);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "dialDown"), 0,
            "demo qt dial-down forwarded: {sent:?}");
        assert_eq!(count(&sent, "dialUp"), 0, "demo qt dial-up forwarded");
        assert_eq!(count(&sent, "keyDown"), 0,
            "demo status reconnect forwarded: {sent:?}");
        assert!(app.decks[&1].held.is_empty(), "demo press inserts no hold");

        // Local view moves still work in demo: turn and tap.
        let rotate = stamped(&app, 1, "e:0",
            json!({ "t": "rotate", "key": "e:0", "ticks": 3, "pressed": false }));
        app.on_browser(1, "sA", true, &rotate);
        let tap = stamped(&app, 1, "e:0",
            json!({ "t": "tap", "key": "e:0", "hold": false }));
        app.on_browser(1, "sA", true, &tap);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "dialRotate"), 1,
            "demo navigation turn still local-forwards: {sent:?}");
        assert_eq!(count(&sent, "touchTap"), 1,
            "demo navigation tap still local-forwards: {sent:?}");

        // A swap/none navigation push is local and forwards; a
        // cycling Status key cycles; a trimmed game Status press
        // does not forward.
        app.decks.get_mut(&1).unwrap().slots.get_mut("e:0").unwrap()
            .action.settings = json!({ "navd_push": "swap" });
        app.decks.get_mut(&1).unwrap().slots.get_mut("k:0,1").unwrap()
            .action.settings = json!({});
        dial(&mut app, true);
        dial(&mut app, false);
        press(&mut app, 1, "sA", "k:0,1", true);
        press(&mut app, 1, "sA", "k:0,1", false);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "dialDown"), 1,
            "demo swap navigation push still forwards: {sent:?}");
        assert_eq!(count(&sent, "keyDown"), 1,
            "demo cycling Status still forwards: {sent:?}");
        app.decks.get_mut(&1).unwrap().slots.get_mut("k:0,1").unwrap()
            .action.settings = json!({ "press_kind": " game ",
                                       "press_action": "v_lights" });
        press(&mut app, 1, "sA", "k:0,1", true);
        press(&mut app, 1, "sA", "k:0,1", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0,
            "demo trimmed game Status press forwarded");
    }

    #[test]
    fn stale_generation_inspector_save_cannot_flip_demo_or_passphrase() {
        // Audit H2, deck side: a global save built against an
        // older globals generation (queued in a panel while Demo
        // or the passphrase changed elsewhere) has its
        // demo_mode/passphrase stripped, the rest applies, and the
        // ack says so. A current-generation save applies in full.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        app.set_globals(json!({ "demo_mode": "data",
                                "passphrase": "current-secret" }))
            .expect("seed globals");
        let generation = app.globals_generation;
        assert!(generation > 0, "globals change bumps the generation");
        assert_eq!(app.inspector_globals()["voidglass_globals_generation"],
            generation, "inspector snapshot carries its generation");
        assert!(app.browser_globals(true)
            .get("voidglass_globals_generation").is_none(),
            "browser globals never carry the generation");
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        // Stale snapshot: demo off + an old passphrase + a real
        // unrelated change. Only the unrelated change may land.
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 7,
            "voidglass_save_id": "inst:7",
            "voidglass_globals_generation": generation - 1,
            "payload": { "demo_mode": "off", "passphrase": "stale-secret",
                         "key_intro": "scan" },
        }));
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassGlobalsSaved")
            .expect("stale save acked for its other fields");
        assert_eq!(ack["payload"]["voidglass_stripped"], true,
            "ack names the strip: {ack}");
        assert_eq!(ack["payload"]["settings"]["demo_mode"], "data",
            "ack carries the demo truth back: {ack}");
        assert_eq!(app.globals["demo_mode"], "data",
            "stale snapshot did not flip Demo off");
        assert_eq!(app.globals["passphrase"], "current-secret",
            "stale snapshot did not resurrect its passphrase");
        assert_eq!(app.globals["key_intro"], "scan",
            "unrelated field of the stale save still applied");
        // Current generation: an intentional demo change applies.
        let generation = app.globals_generation;
        app.on_inspector(100, &ctx, true, Some("sA"), &json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 8,
            "voidglass_save_id": "inst:8",
            "voidglass_globals_generation": generation,
            "payload": { "demo_mode": "off", "key_intro": "scan" },
        }));
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassGlobalsSaved")
            .expect("current save acked");
        assert_eq!(ack["payload"]["voidglass_stripped"], false);
        assert_eq!(app.globals["demo_mode"], "off",
            "current-generation demo change applied");
        assert_eq!(app.globals["passphrase"], "current-secret",
            "omitted passphrase merge-preserved");
        // The generation stamp itself never persists into globals.
        assert!(app.globals.get("voidglass_globals_generation").is_none());
    }

    #[test]
    fn incidental_save_after_sent_passphrase_distinguishes_own_landed() {
        // M2 exact permutations, deck side. The panel's sent
        // passphrase write landed (generation moved, ack lost);
        // its incidental save carries the value again stamped
        // with the base generation. Fingerprint equal to the
        // stored passphrase = own landed: ack not stripped,
        // incidental applies, exact replay acks from history.
        // Fingerprint different = external rotation: stripped,
        // stored passphrase untouched, incidental still applies,
        // exact replay refuses bound.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        app.set_globals(json!({ "passphrase": "own-secret",
                                "key_intro": "power" }))
            .expect("seed own landed write");
        let base = app.globals_generation - 1;
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(100, ctx.clone(), true, Some("sA".to_owned()), tx);
        drain(&mut rx);
        let incidental = json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 11,
            "voidglass_save_id": "inst:11",
            "voidglass_globals_generation": base,
            "payload": { "passphrase": "own-secret",
                         "key_intro": "scan" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &incidental);
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassGlobalsSaved")
            .expect("own-landed incidental acked");
        assert_eq!(ack["payload"]["voidglass_stripped"], false,
            "M2: own landed is not stripped: {ack}");
        assert_eq!(app.globals["key_intro"], "scan",
            "M2: incidental change applied");
        assert_eq!(app.globals["passphrase"], "own-secret");
        assert!(!format!("{ack}").contains("own-secret"),
            "M2: ack never echoes the passphrase");
        // Ack lost, exact replay: history acks Saved again.
        app.on_inspector(100, &ctx, true, Some("sA"), &incidental);
        let replies = drain(&mut rx);
        assert!(replies.iter().any(|m| m["event"] == "voidglassGlobalsSaved"),
            "M2: own-landed replay acks, not refuses: {replies:?}");
        // External rotation landed instead: same shape, other value.
        app.set_globals(json!({ "passphrase": "rotated-secret",
                                "key_intro": "scan" }))
            .expect("seed external rotation");
        let stale = json!({
            "event": "setGlobalSettings", "voidglass_save_seq": 12,
            "voidglass_save_id": "inst:12",
            "voidglass_globals_generation": base,
            "payload": { "passphrase": "own-secret",
                         "key_intro": "wipe" },
        });
        app.on_inspector(100, &ctx, true, Some("sA"), &stale);
        let replies = drain(&mut rx);
        let ack = replies.iter().find(|m| m["event"] == "voidglassGlobalsSaved")
            .expect("external incidental acked for its other fields");
        assert_eq!(ack["payload"]["voidglass_stripped"], true,
            "M2: external rotation strips the carried value: {ack}");
        assert_eq!(app.globals["passphrase"], "rotated-secret",
            "M2: external passphrase never overwritten");
        assert_eq!(app.globals["key_intro"], "wipe",
            "M2: incidental change still applied");
        app.on_inspector(100, &ctx, true, Some("sA"), &stale);
        let replies = drain(&mut rx);
        assert!(replies.iter().any(|m| m["event"] == "voidglassGlobalsRefused"),
            "M2: stripped replay refuses bound: {replies:?}");
        assert_eq!(app.globals["passphrase"], "rotated-secret");
    }

    #[test]
    fn poisoned_legacy_edits_are_stripped_on_load_and_never_reach_the_plugin() {
        // tester, 26 Dec 2026: Health on a paired mobile deck typed
        // lowercase v into Notepad. The shipped Mobile profile's
        // Health gauge carries no press settings and the packaged
        // plugin exe imports no USER32 at all, so the binding lived
        // in saved edits from an older build. Every legacy shape
        // must be neutralised on load, before any willAppear hands
        // settings to whatever plugin copy is running.
        let (mut app, mut plugin) = test_app();
        app.edits = json!({ "Alpha": { "a1": {
            "k:0,0": { "uuid": "com.cloudimperiumgames.stardeck.gauge",
                "settings": { "field_id": "health", "press_kind": "keys",
                              "press_keys": "v", "press_action": "v" } },
            "k:1,0": { "uuid": "com.cloudimperiumgames.stardeck.gauge",
                "settings": { "field_id": "health", "press_action": "v" } },
            "k:2,0": { "uuid": "com.cloudimperiumgames.stardeck.gauge",
                "settings": { "field_id": "health", "press_keys": "v" } },
            "e:0": { "uuid": TRIGGER,
                "settings": { "action_name": "v_lights", "turn_kind": "keys",
                              "turn_right_keys": "v", "turn_left_keys": "b",
                              "turn_right_action": "v", "turn_left_action": "b" } },
        } } });
        app.apply_edits();
        let actions = &app.profiles[0].page_map["a1"].actions;
        let settings_of = |column: u32, row: u32| actions.iter()
            .find(|a| a.controller == "Keypad" && a.column == column && a.row == row)
            .map(|a| a.settings.clone()).expect("slot present");
        for (column, row) in [(0, 0), (1, 0), (2, 0)] {
            let settings = settings_of(column, row);
            assert!(settings.get("press_keys").is_none(), "{settings}");
            assert!(settings.get("press_action").is_none(), "{settings}");
            assert_ne!(settings["press_kind"], "keys", "{settings}");
            assert_eq!(settings["field_id"], "health", "binding preserved");
        }
        let turn = actions.iter().find(|a| a.controller == "Encoder")
            .map(|a| a.settings.clone()).expect("dial present");
        for key in ["turn_kind", "turn_right_keys", "turn_left_keys",
                    "turn_right_action", "turn_left_action"] {
            assert!(turn.get(key).is_none(), "{key} survived: {turn}");
        }
        // And the boundary itself: even a slot whose in-memory
        // settings are poisoned after load sends clean settings.
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        if let Some(slot) = app.decks.get_mut(&1).and_then(|d| d.slots.get_mut("k:0,0")) {
            slot.action.settings = json!({ "field_id": "health",
                "press_kind": "keys", "press_keys": "v", "press_action": "v" });
        }
        app.will_appear(1, "k:0,0");
        let sent = drain(&mut plugin);
        let appear = sent.iter().find(|m| m["event"] == "willAppear")
            .expect("willAppear sent");
        let settings = &appear["payload"]["settings"];
        assert!(settings.get("press_keys").is_none(), "{settings}");
        assert!(settings.get("press_action").is_none(), "{settings}");
        assert_eq!(settings["press_kind"], "none", "{settings}");
        // A deliberate game press survives stripping untouched.
        let mut chosen = json!({ "field_id": "g_current",
            "press_kind": "game", "press_action": "v_ifcs_reset_gmeter_max" });
        strip_legacy_keyboard(&mut chosen);
        assert_eq!(chosen["press_action"], "v_ifcs_reset_gmeter_max");
    }


    #[test]
    fn legacy_strip_covers_every_poisoned_shape_and_persists_healed() {
        // Audit M1: the strip retained press_action beside bogus /
        // null / non-string / "keys " / "KEYS" / reconnect kinds
        // and turn actions beside bogus/none/non-string turn kinds;
        // healing was in-memory only, so self.edits re-persisted
        // the poison raw and a swap recorded it unstripped.
        for (settings, want_kind) in [
            (json!({ "press_kind": "bogus", "press_action": "v" }), None),
            (json!({ "press_kind": null, "press_action": "v" }), None),
            (json!({ "press_kind": 7, "press_action": "v" }), None),
            (json!({ "press_kind": { "x": 1 }, "press_action": "v" }), None),
            (json!({ "press_kind": "  ", "press_action": "v" }), None),
            (json!({ "press_action": "v" }), None),
            (json!({ "press_kind": "keys ", "press_action": "v",
                     "press_keys": "v" }), Some("none")),
            (json!({ "press_kind": "KEYS", "press_action": "v" }), None),
            (json!({ "press_kind": "none", "press_action": "v" }), Some("none")),
            (json!({ "press_kind": " reconnect ", "press_action": "v" }),
             Some("reconnect")),
        ] {
            let mut settings = settings;
            strip_legacy_keyboard(&mut settings);
            assert!(settings.get("press_action").is_none(),
                "press_action survived: {settings}");
            assert!(settings.get("press_keys").is_none(), "{settings}");
            assert_eq!(settings.get("press_kind").and_then(Value::as_str),
                want_kind, "{settings}");
        }
        // Deliberate game press, trimmed like the plugin reads it.
        let mut chosen = json!({ "press_kind": " game ",
                                 "press_action": " v_lights " });
        strip_legacy_keyboard(&mut chosen);
        assert_eq!(chosen, json!({ "press_kind": "game",
                                   "press_action": "v_lights" }));
        // A game kind with a non-string/blank action keeps no action.
        for action in [json!(7), json!("  "), json!(null)] {
            let mut settings = json!({ "press_kind": "game",
                                       "press_action": action });
            strip_legacy_keyboard(&mut settings);
            assert!(settings.get("press_action").is_none(), "{settings}");
        }
        for turn_kind in [json!("bogus"), json!("none"), json!(null),
                          json!(7), json!("keys "), json!("  ")] {
            let mut settings = json!({ "turn_kind": turn_kind,
                "turn_right_action": "v", "turn_left_action": "b",
                "turn_right_keys": "v", "turn_left_keys": "b" });
            strip_legacy_keyboard(&mut settings);
            for key in ["turn_kind", "turn_right_action", "turn_left_action",
                        "turn_right_keys", "turn_left_keys"] {
                assert!(settings.get(key).is_none(), "{key} survived: {settings}");
            }
        }
        let mut lone_turn = json!({ "turn_right_action": "v" });
        strip_legacy_keyboard(&mut lone_turn);
        assert!(lone_turn.get("turn_right_action").is_none(), "{lone_turn}");
        let mut chosen_turn = json!({ "turn_kind": " game ",
            "turn_right_action": " v_lights ", "turn_left_action": "v_gear" });
        strip_legacy_keyboard(&mut chosen_turn);
        assert_eq!(chosen_turn, json!({ "turn_kind": "game",
            "turn_right_action": "v_lights", "turn_left_action": "v_gear" }));

        // Healed edits persist on load: a poisoned edits document
        // is clean in memory AND in the file after construction,
        // and an unrelated later record cannot re-persist poison.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        app.edits = json!({ "Alpha": { "a1": {
            "k:0,0": { "uuid": TRIGGER,
                "settings": { "action_name": "v_lights",
                              "press_kind": "bogus", "press_action": "v",
                              "turn_kind": "none",
                              "turn_right_action": "v" } },
            "k:1,0": { "uuid": TRIGGER,
                "settings": { "action_name": "v_eject",
                              "press_kind": "game",
                              "press_action": "v_lights" } },
        } } });
        app.heal_and_persist_edits();
        let on_disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&app.edits_path).expect("edits file written"))
            .expect("edits file is json");
        let poisoned = &on_disk["Alpha"]["a1"]["k:0,0"]["settings"];
        assert!(poisoned.get("press_action").is_none(),
            "file persisted clean: {poisoned}");
        assert!(poisoned.get("turn_right_action").is_none(), "{poisoned}");
        assert_eq!(on_disk["Alpha"]["a1"]["k:1,0"]["settings"]["press_action"],
            "v_lights", "deliberate game press persisted: {on_disk}");
        assert_eq!(app.edits, on_disk, "in-memory edits healed too");

        // A swap records both tiles stripped: poison one profile
        // action directly, swap it, and the edits file and the
        // moved tile carry no legacy residue, while the deliberate
        // game press on the other tile survives the swap.
        app.apply_edits();
        for action in &mut app.profiles[0].page_map.get_mut("a1").unwrap().actions {
            if action.column == 0 && action.row == 0 {
                action.settings = json!({ "action_name": "v_lights",
                    "press_kind": "KEYS", "press_action": "v",
                    "press_keys": "v" });
            }
        }
        let gen = app.decks[&1].generation;
        app.on_browser(1, "sA", true,
            &json!({ "t": "swap", "key": "k:0,0", "to": "k:1,0", "gen": gen }));
        let on_disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&app.edits_path).expect("edits file written"))
            .expect("edits file is json");
        let text = on_disk.to_string();
        assert!(!text.contains("press_keys"), "swap re-persisted poison: {text}");
        assert!(!text.contains("\"KEYS\""), "swap re-persisted poison: {text}");
        assert_eq!(on_disk["Alpha"]["a1"]["k:0,0"]["settings"]["press_action"],
            "v_lights", "deliberate game press survives swap: {on_disk}");
        assert!(on_disk["Alpha"]["a1"]["k:1,0"]["settings"]
            .get("press_action").is_none(),
            "swapped poison stripped in file: {on_disk}");
    }

    #[test]
    fn settings_and_assign_bump_generation_and_old_presses_are_refused() {
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", true);
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin);
        let gen_before = app.decks[&2].generation;
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:0,0",
            "gen": app.decks[&1].generation,
            "settings": { "action": "v_gear" } }));
        assert!(app.decks[&2].generation > gen_before, "settings bump B's generation");
        drain(&mut direct_b); drain(&mut plugin);
        // A press carrying the pre-settings generation is refused.
        app.on_browser(2, "sB", false, &json!({ "t": "key", "key": "k:0,0",
            "down": true, "gen": gen_before }));
        assert_eq!(drain(&mut direct_b)[0]["t"], "refused");
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0);
        press(&mut app, 2, "sB", "k:0,0", true);
        press(&mut app, 2, "sB", "k:0,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1, "new generation presses fine");

        let gen_before = app.decks[&2].generation;
        app.on_browser(1, "sA", true,
            &json!({ "t": "assign", "key": "k:0,0", "uuid": TRIGGER,
                      "gen": app.decks[&1].generation }));
        assert!(app.decks[&2].generation > gen_before, "assign bumps B's generation");
        let snap = drain(&mut direct_b).into_iter().find(|m| m["t"] == "snapshot").unwrap();
        assert_eq!(snap["generation"], app.decks[&2].generation,
            "snapshot carries the new generation");
        drain(&mut plugin);
        app.on_browser(2, "sB", false, &json!({ "t": "key", "key": "k:0,0",
            "down": true, "gen": gen_before }));
        assert_eq!(drain(&mut direct_b)[0]["t"], "refused");
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0,
            "old-generation press on the newly assigned action sends nothing");
    }

    #[test]
    fn presses_while_the_plugin_is_not_registered_are_refused_not_held() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", false);
        drain(&mut plugin);
        app.plugin_status = "starting".to_owned();
        for message in [
            json!({ "t": "key", "key": "k:0,0", "down": true }),
            json!({ "t": "key", "key": "k:1,0", "down": true }), // dangerous
            json!({ "t": "dial", "key": "k:0,0", "down": true }),
            json!({ "t": "tap", "key": "k:0,0", "hold": false, "x": 1, "y": 1 }),
            json!({ "t": "rotate", "key": "k:0,0", "ticks": 1, "pressed": false }),
        ] {
            let mut message = message;
            message["gen"] = json!(app.decks[&1].generation);
            app.on_browser(1, "sA", false, &message);
            assert_eq!(drain(&mut direct)[0]["t"], "refused", "{message}");
        }
        assert!(app.decks[&1].held.is_empty(), "no hold inserted for a press never sent");
        assert!(drain(&mut plugin).is_empty());
        // Release of a down that never went out sends nothing, even once running.
        app.plugin_status = "running".to_owned();
        press(&mut app, 1, "sA", "k:0,0", false);
        assert!(drain(&mut plugin).is_empty(), "no free keyUp");
    }

    #[test]
    fn stale_plugin_boot_events_are_ignored() {
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", false);
        drain(&mut plugin);
        app.plugin_boot = 2;
        app.plugin_status = "starting".to_owned();
        // Previous process registering / dying late must not lie about now.
        app.on_plugin_boot(1, &json!({ "event": "registerPlugin" }).to_string());
        assert_eq!(app.plugin_status, "starting");
        assert!(drain(&mut direct).is_empty());
        app.plugin_down_boot(1, "old process exited".to_owned());
        assert_eq!(app.plugin_status, "starting");
        assert!(app.plugin.is_some());
        // Current boot works.
        app.on_plugin_boot(2, &json!({ "event": "registerPlugin" }).to_string());
        assert_eq!(app.plugin_status, "running");
        app.plugin_down_boot(2, "exited".to_owned());
        assert!(app.plugin_status.starts_with("stopped"));
    }

    #[test]
    fn unknown_switch_notifies_the_deck_and_inspectors_are_capped() {
        let (mut app, mut plugin) = test_app();
        let (snap, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        app.on_plugin(&json!({ "event": "switchToProfile", "device": snap["device"],
            "payload": { "profile": "Nope", "page": 0 } }).to_string());
        let to_deck = drain(&mut direct);
        assert!(to_deck.iter().any(|m| m["t"] == "refused"),
            "deck is told, not silently left: {to_deck:?}");
        assert_eq!(app.decks[&1].view.page, "a1");
        app.on_plugin(&json!({ "event": "switchToProfile", "device": snap["device"],
            "payload": { "profile": "Alpha", "page": 99 } }).to_string());
        assert!(drain(&mut direct).iter().any(|m| m["t"] == "refused"));
        assert_eq!(app.decks[&1].view.page, "a1", "unknown page does not fall back silently");

    }

    #[test]
    fn inspector_cap_refusal_has_zero_effect_and_socket_close_frees_every_context() {
        let (mut app, mut plugin) = test_app();
        // 9 decks x 2 slots = 18 real contexts.
        for conn in 1..=9u64 {
            join_deck(&mut app, conn, "s", true);
        }
        drain(&mut plugin);
        let contexts: Vec<String> = (1..=9u64)
            .flat_map(|conn| ["k:0,0", "k:1,0"].map(|key| context_of(&app, conn, key)))
            .collect();
        // One socket registers 16 contexts: all admitted.
        for context in &contexts[..MAX_INSPECTORS] {
            let (tx, _rx) = mpsc::unbounded_channel();
            app.on_inspector_up(200, context.clone(), true, None, tx);
        }
        assert_eq!(app.inspectors.len(), MAX_INSPECTORS);
        assert_eq!(count(&drain(&mut plugin), "propertyInspectorDidAppear"), MAX_INSPECTORS);
        // The 17th is cap-refused: not admitted, and its messages do
        // nothing at all (the live bypass: setGlobalSettings worked).
        let refused_ctx = contexts[MAX_INSPECTORS].clone();
        let (tx, _rx) = mpsc::unbounded_channel();
        app.on_inspector_up(201, refused_ctx.clone(), true, None, tx);
        assert_eq!(app.inspectors.len(), MAX_INSPECTORS, "inspector cap holds");
        app.on_inspector(201, &refused_ctx, true, None,
            &json!({ "event": "setGlobalSettings", "payload": { "demo_mode": "data" } }));
        app.on_inspector(201, &refused_ctx, true, None,
            &json!({ "event": "sendToPlugin", "payload": { "x": 1 } }));
        assert_eq!(app.globals["demo_mode"], "off", "refused inspector changed no globals");
        assert!(drain(&mut plugin).is_empty(), "refused inspector sent nothing to the plugin");
        // Duplicate context on a second socket is refused too, and that
        // socket closing must not evict the admitted inspector.
        let (tx, _rx) = mpsc::unbounded_channel();
        app.on_inspector_up(202, contexts[0].clone(), true, None, tx);
        app.on_inspector_down(202, true);
        assert_eq!(app.inspectors.len(), MAX_INSPECTORS, "duplicate socket evicted nobody");
        assert!(drain(&mut plugin).is_empty());
        // Unknown context: refused, zero effect.
        let (tx, _rx) = mpsc::unbounded_channel();
        app.on_inspector_up(203, "no-such-context".to_owned(), true, None, tx);
        app.on_inspector(203, "no-such-context", true, None,
            &json!({ "event": "setGlobalSettings", "payload": { "demo_mode": "data" } }));
        assert_eq!(app.globals["demo_mode"], "off");
        assert!(drain(&mut plugin).is_empty());
        // Closing the 16-context socket frees all 16 (the leak), then a
        // new inspector is admitted and works.
        app.on_inspector_down(200, true);
        assert_eq!(app.inspectors.len(), 0, "socket close frees every context it admitted");
        assert_eq!(count(&drain(&mut plugin), "propertyInspectorDidDisappear"), MAX_INSPECTORS);
        let (tx, mut rx) = mpsc::unbounded_channel();
        app.on_inspector_up(204, refused_ctx.clone(), true, None, tx);
        assert_eq!(app.inspectors.len(), 1, "new inspector admitted after the leak fix");
        assert_eq!(count(&drain(&mut plugin), "propertyInspectorDidAppear"), 1);
        app.on_inspector(204, &refused_ctx, true, None, &json!({ "event": "getSettings" }));
        assert_eq!(drain(&mut rx).len(), 1, "new inspector actually works");
    }

    #[test]
    fn queued_presses_and_inspector_messages_die_on_revoke_and_expiry() {
        let (mut app, mut plugin) = test_app();
        let auth = Arc::new(Auth::new(Some("123456".to_owned())));
        app.auth = Some(Arc::clone(&auth));
        let token = auth.pair("123456", true, "127.0.0.1".parse().unwrap()).expect("pairs");
        let (_, mut direct) = join_deck(&mut app, 1, &token, true);
        drain(&mut plugin);
        // Inspector admitted under the same session.
        let ctx = context_of(&app, 1, "k:0,0");
        let (tx, _rx) = mpsc::unbounded_channel();
        app.on_inspector_up(300, ctx.clone(), true, Some(token.clone()), tx);
        drain(&mut plugin);
        // Queue presses + inspector globals change, then revoke
        // BEFORE the coordinator processes them: all must die, 0 sends.
        let gen = app.decks[&1].generation;
        let queued_press = json!({ "t": "key", "key": "k:0,0", "down": true, "gen": gen });
        let queued_dangerous = json!({ "t": "key", "key": "k:1,0", "down": true, "gen": gen });
        auth.revoke_all();
        app.on_browser(1, &token, true, &queued_press);
        app.on_browser(1, &token, true, &queued_dangerous);
        app.on_inspector(300, &ctx, true, Some(&token),
            &json!({ "event": "setGlobalSettings", "payload": { "demo_mode": "data" } }));
        assert!(drain(&mut plugin).is_empty(), "0 plugin sends after revoke");
        assert!(drain(&mut direct).is_empty(), "no dialog/reply after revoke");
        assert_eq!(app.globals["demo_mode"], "off");
        assert!(app.decks[&1].held.is_empty());
        // A join queued before the revoke is refused too.
        let (snap, _direct) = join_deck(&mut app, 2, &token, true);
        assert_eq!(snap["t"], "full");
        assert!(!app.decks.contains_key(&2));

        // Expiry, same shape: pair again, expire the session, press dies.
        let code = auth.code.lock().unwrap().0.clone();
        let token2 = auth.pair(&code, false, "127.0.0.1".parse().unwrap()).expect("pairs again");
        join_deck(&mut app, 3, &token2, false);
        drain(&mut plugin);
        auth.sessions.lock().unwrap().get_mut(&token2).unwrap().1 =
            Instant::now() - Duration::from_secs(1);
        press(&mut app, 3, &token2, "k:0,0", true);
        assert!(drain(&mut plugin).is_empty(), "0 plugin sends after expiry");
        assert!(app.decks[&3].held.is_empty());
    }

    #[test]
    fn round3_queued_release_after_revoke_or_expiry_cancels_only() {
        // H2: an ordinary keyUp/dialUp queued before a revoke or
        // expiry must never reach the plugin as a release (it can
        // fire a charged action); session loss converts it to the
        // distinct cancellation. A fresh session's deliberate
        // release still works exactly once.
        for expire in [false, true] {
            let (mut app, mut plugin) = test_app();
            let auth = Arc::new(Auth::new(Some("123456".to_owned())));
            app.auth = Some(Arc::clone(&auth));
            let token = auth.pair("123456", true, "127.0.0.1".parse().unwrap()).expect("pairs");
            join_deck(&mut app, 1, &token, true);
            drain(&mut plugin);
            press(&mut app, 1, &token, "k:0,0", true);
            let sent = drain(&mut plugin);
            assert_eq!(count(&sent, "keyDown"), 1, "held before loss (expire={expire})");
            // Queue the ordinary release, then lose the session
            // before the coordinator drains it.
            let gesture = app.decks[&1].held["k:0,0"].gesture.clone();
            let queued_up = json!({ "t": "key", "key": "k:0,0", "down": false,
                "gen": app.decks[&1].generation, "gesture": gesture });
            if expire {
                auth.sessions.lock().unwrap().get_mut(&token).unwrap().1 =
                    Instant::now() - Duration::from_secs(1);
            } else {
                auth.revoke_all();
            }
            app.on_browser(1, &token, true, &queued_up);
            let sent = drain(&mut plugin);
            assert_eq!(count(&sent, "keyUp"), 0,
                "H2: queued release after session loss is not a release (expire={expire})");
            assert_eq!(cancels(&sent).len(), 1,
                "H2: session loss sends cancellation only (expire={expire})");
            assert!(app.decks[&1].held.is_empty());
            // Recovery with a new session: deliberate press and
            // release still work exactly once.
            let code = auth.code.lock().unwrap().0.clone();
            let token2 = auth.pair(&code, true, "127.0.0.1".parse().unwrap())
                .expect("pairs again");
            join_deck(&mut app, 2, &token2, true);
            drain(&mut plugin);
            press(&mut app, 2, &token2, "k:0,0", true);
            press(&mut app, 2, &token2, "k:0,0", false);
            let sent = drain(&mut plugin);
            assert_eq!(count(&sent, "keyDown"), 1, "fresh control down");
            assert_eq!(count(&sent, "keyUp"), 1, "fresh control release fires once");
        }
    }

    #[test]
    fn round3_still_final_protocol_is_validated_and_forwarded_once() {
        // B3 host protocol: generation-bound beats and the
        // distinct still_final are validated (sequence,
        // monotonic held_ms, gaps) and forwarded with their
        // evidence; duplicates, unbound finals and generation
        // gaps never reach the plugin as completion evidence.
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin);
        press(&mut app, 1, "sA", "k:1,0", true); // dangerous hold
        drain(&mut plugin);
        let gesture = app.decks[&1].held["k:1,0"].gesture.clone();
        let beat = |app: &mut App, kind: &str, seq: Option<u64>, held_ms: Option<u64>| {
            let mut message = json!({ "t": kind, "key": "k:1,0", "gesture": gesture });
            if let Some(seq) = seq { message["seq"] = json!(seq); }
            if let Some(held_ms) = held_ms { message["held_ms"] = json!(held_ms); }
            app.on_browser(1, "sA", true, &message);
        };
        let stills = |sent: &[Value]| sent.iter()
            .filter(|m| m["payload"].get("still_down").is_some())
            .cloned().collect::<Vec<_>>();

        beat(&mut app, "still", Some(1), Some(200));
        let sent = stills(&drain(&mut plugin));
        assert_eq!(sent.len(), 1, "bound beat forwarded");
        assert_eq!(sent[0]["payload"]["seq"], 1);
        assert_eq!(sent[0]["payload"]["held_ms"], 200);
        assert_eq!(sent[0]["payload"]["final"], false);

        beat(&mut app, "still", Some(1), Some(200));
        assert!(stills(&drain(&mut plugin)).is_empty(),
            "B3: duplicate beat not forwarded");
        beat(&mut app, "still_final", None, None);
        assert!(stills(&drain(&mut plugin)).is_empty(),
            "B3: unbound final is not a decision");
        beat(&mut app, "still", Some(2), Some(100));
        assert!(stills(&drain(&mut plugin)).is_empty(),
            "B3: regressed held_ms not forwarded");

        for seq in 2..=7u64 {
            beat(&mut app, "still", Some(seq), Some(seq * 200));
        }
        drain(&mut plugin);
        beat(&mut app, "still_final", Some(8), Some(1_600));
        let sent = stills(&drain(&mut plugin));
        assert_eq!(sent.len(), 1, "final forwarded");
        assert_eq!(sent[0]["payload"]["final"], true);
        assert_eq!(sent[0]["payload"]["held_ms"], 1_600);
        beat(&mut app, "still_final", Some(8), Some(1_600));
        assert!(stills(&drain(&mut plugin)).is_empty(),
            "B3: duplicate final consumed once");

        // Legacy beat still refreshes (forwarded without
        // generation evidence; the plugin cannot complete on it).
        beat(&mut app, "still", None, None);
        let sent = stills(&drain(&mut plugin));
        assert_eq!(sent.len(), 1, "legacy beat forwarded as refresh");
        assert!(sent[0]["payload"].get("seq").is_none());

        // Generation gap past expiry cancels instead of
        // forwarding: contact evidence stopped in shell time.
        press(&mut app, 1, "sA", "k:1,0", false);
        drain(&mut plugin);
        press(&mut app, 1, "sA", "k:0,0", true);
        drain(&mut plugin);
        let gesture2 = app.decks[&1].held["k:0,0"].gesture.clone();
        for (seq, held_ms) in [(1u64, 200u64), (2, 1_000)] {
            app.on_browser(1, "sA", true, &json!({ "t": "still", "key": "k:0,0",
                "gesture": gesture2, "seq": seq, "held_ms": held_ms }));
        }
        let sent = drain(&mut plugin);
        assert_eq!(cancels(&sent).len(), 1,
            "B3: generation gap cancels the held press");
        assert!(app.decks[&1].held.is_empty());
    }

    #[test]
    fn round3_queued_dial_release_after_revoke_cancels_only() {
        // H2 dial twin: queued dialUp after revoke converts to
        // cancellation; a live increment already sent is not
        // retracted, but no release effect follows it.
        let (mut app, mut plugin) = test_app();
        let auth = Arc::new(Auth::new(Some("123456".to_owned())));
        app.auth = Some(Arc::clone(&auth));
        let token = auth.pair("123456", true, "127.0.0.1".parse().unwrap()).expect("pairs");
        join_deck(&mut app, 1, &token, true);
        drain(&mut plugin);
        let gen = app.decks[&1].generation;
        app.on_browser(1, &token, true, &json!({ "t": "assign", "key": "e:0",
            "uuid": "com.cloudimperiumgames.stardeck.encoder-navigation",
            "gen": gen }));
        drain(&mut plugin);
        let down = stamped(&app, 1, "e:0",
            json!({ "t": "dial", "key": "e:0", "down": true }));
        let gesture = down["gesture"].as_str().unwrap().to_owned();
        app.on_browser(1, &token, true, &down);
        assert_eq!(count(&drain(&mut plugin), "dialDown"), 1, "dial held");
        let queued_up = json!({ "t": "dial", "key": "e:0", "down": false,
            "gen": app.decks[&1].generation, "gesture": gesture });
        auth.revoke_all();
        app.on_browser(1, &token, true, &queued_up);
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "dialUp"), 0,
            "H2: queued dialUp after revoke is not a release");
        assert_eq!(cancels(&sent).len(), 1, "H2: cancellation only");
        assert!(app.decks[&1].held.is_empty());
    }

    #[test]
    fn settings_change_cancels_a_held_key_under_its_old_settings() {
        let (mut app, mut plugin) = test_app();
        join_deck(&mut app, 1, "sA", true);
        join_deck(&mut app, 2, "sB", false);
        press(&mut app, 2, "sB", "k:0,0", true); // B holds lights
        let ctx_b = context_of(&app, 2, "k:0,0");
        drain(&mut plugin);
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:0,0",
            "gen": app.decks[&1].generation,
            "settings": { "action": "v_gear" } }));
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "cancellation is not a release (H2)");
        let cancelled = cancels(&sent);
        assert_eq!(cancelled.len(), 1, "held key cancelled on settings change, as on assign");
        assert_eq!(cancelled[0]["context"], ctx_b);
        assert_eq!(cancelled[0]["payload"]["cancel_press"], ctx_b,
            "the cancel names exactly the press it kills");
        assert!(cancelled[0]["payload"]["gesture"].is_string(),
            "the cancel is bound to the held gesture");
        assert!(app.decks[&2].held.is_empty());
        // B's later physical release sends no second message at all.
        press(&mut app, 2, "sB", "k:0,0", false);
        assert!(drain(&mut plugin).is_empty(), "no keyUp or second cancel after cancellation");
    }


    #[test]
    fn an_editing_deck_sends_nothing_in_game_but_can_still_edit() {
        // Server-side defence for M1: even if a client path (wheel,
        // Space on a dial button) sends while Edit layout is on, the
        // coordinator refuses every game send from that deck.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        // Positive control: outside edit mode the same sends land.
        press(&mut app, 1, "sA", "k:0,0", true);
        press(&mut app, 1, "sA", "k:0,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1, "positive control");

        app.on_browser(1, "sA", true, &json!({ "t": "edit", "on": true }));
        let gen = app.decks[&1].generation;
        for message in [
            json!({ "t": "key", "key": "k:0,0", "down": true, "gen": gen }),
            json!({ "t": "rotate", "key": "k:0,0", "ticks": 1, "pressed": false, "gen": gen }),
            json!({ "t": "dial", "key": "k:0,0", "down": true, "gen": gen }),
            json!({ "t": "tap", "key": "k:0,0", "hold": false, "x": 1, "y": 1, "gen": gen }),
            json!({ "t": "globals", "globals": { "demo_mode": "off", "other": 1 } }),
            json!({ "t": "restart" }),
        ] {
            app.on_browser(1, "sA", true, &message);
            assert_eq!(drain(&mut direct)[0]["t"], "refused", "{message}");
        }
        assert!(drain(&mut plugin).is_empty(), "zero plugin sends while editing");
        assert_eq!(app.globals["demo_mode"], "off", "non-demo globals untouched");
        // Demo-mode-only globals DO apply while editing, both ways,
        // so the dropdown never lies about the actual mode.
        for mode in ["off", "data", "deaths", "off"] {
            app.on_browser(1, "sA", true, &json!({ "t": "globals", "globals": { "demo_mode": mode } }));
            assert_eq!(app.globals["demo_mode"], mode, "demo {mode} while editing");
            drain(&mut direct);
        }
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0, "demo change presses nothing");
        assert_eq!(app.plugin_status, "running", "no restart while editing");
        assert!(app.decks[&1].held.is_empty());

        // The edit operations themselves still work while editing:
        // swap, picker assign, settings, and a view change.
        app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": "k:0,0", "to": "k:1,0",
            "gen": app.decks[&1].generation }));
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_eject");
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:0,0",
            "gen": app.decks[&1].generation, "settings": { "action": "v_gear" } }));
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_gear");
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:3,1", "uuid": TRIGGER,
            "gen": app.decks[&1].generation }));
        assert!(app.decks[&1].slots.contains_key("k:3,1"), "picker assign while editing");
        drain(&mut plugin); drain(&mut direct);
        view(&mut app, 1, "sA", 0, "a2");
        assert_eq!(app.decks[&1].view.page, "a2", "view change allowed, no game send");
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 0);
        drain(&mut direct);

        // Done editing: presses land again.
        app.on_browser(1, "sA", true, &json!({ "t": "edit", "on": false }));
        press(&mut app, 1, "sA", "k:0,0", true);
        press(&mut app, 1, "sA", "k:0,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1, "presses resume after editing");

        // A LAN deck cannot enter edit mode (and keeps flying).
        let (_, mut direct_b) = join_deck(&mut app, 2, "sB", false);
        drain(&mut plugin); drain(&mut direct_b);
        app.on_browser(2, "sB", false, &json!({ "t": "edit", "on": true }));
        assert_eq!(drain(&mut direct_b)[0]["t"], "refused");
        assert!(!app.decks[&2].editing);
        press(&mut app, 2, "sB", "k:0,0", true);
        press(&mut app, 2, "sB", "k:0,0", false);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1, "LAN deck unaffected");
    }

    #[test]
    fn assign_and_settings_are_generation_bound_and_validated() {
        // M2: stale generation, out-of-bounds, wrong controller,
        // unknown uuid and malformed settings are all refused with
        // nothing recorded; legitimate assign/clear/settings pass.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let gen = app.decks[&1].generation;
        let refused = |app: &mut App, direct: &mut mpsc::UnboundedReceiver<String>,
                       message: Value| {
            app.on_browser(1, "sA", true, &message);
            assert_eq!(drain(direct)[0]["t"], "refused", "{message}");
        };
        // Stale / missing generation.
        refused(&mut app, &mut direct, json!({ "t": "assign", "key": "k:0,0",
            "uuid": "", "gen": gen + 99 }));
        refused(&mut app, &mut direct, json!({ "t": "assign", "key": "k:0,0", "uuid": "" }));
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:0,0",
            "gen": gen + 99, "settings": { "action": "v_gear" } }));
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:0,0",
            "settings": { "action": "v_gear" } }));
        // Out of bounds (Alpha is 4x2 keys, 4 dials), malformed key.
        for key in ["k:9,9", "k:4,0", "e:99", "e:4", "x:0", "k:0"] {
            refused(&mut app, &mut direct, json!({ "t": "assign", "key": key,
                "uuid": TRIGGER, "gen": gen }));
        }
        // Unknown uuid, wrong controller (page-nav is Keypad-only),
        // non-string uuid.
        refused(&mut app, &mut direct, json!({ "t": "assign", "key": "k:3,1",
            "uuid": "com.example.not-a-real-action", "gen": gen }));
        refused(&mut app, &mut direct, json!({ "t": "assign", "key": "e:0",
            "uuid": "com.cloudimperiumgames.stardeck.page-nav", "gen": gen }));
        refused(&mut app, &mut direct, json!({ "t": "assign", "key": "k:0,0",
            "uuid": 42, "gen": gen }));
        // Malformed settings: non-object, oversized, phantom/empty slot.
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:0,0",
            "gen": gen, "settings": ["not", "an", "object"] }));
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:0,0",
            "gen": gen, "settings": { "blob": "x".repeat(70_000) } }));
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:9,9",
            "gen": gen, "settings": { "action": "v_gear" } }));
        refused(&mut app, &mut direct, json!({ "t": "settings", "key": "k:3,1",
            "gen": gen, "settings": { "action": "v_gear" } }));
        // Nothing moved, nothing recorded, nothing sent.
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights");
        assert_eq!(app.edits, json!({}), "no refused edit was recorded");
        assert!(drain(&mut plugin).is_empty(), "zero plugin sends from refused edits");

        // Legitimate paths still work: assign to a dial, settings,
        // clear a slot (each with the then-current generation).
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "e:0",
            "uuid": TRIGGER, "gen": app.decks[&1].generation }));
        assert!(app.decks[&1].slots.contains_key("e:0"), "dial assign");
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "e:0",
            "gen": app.decks[&1].generation, "settings": { "action": "v_gear" } }));
        assert_eq!(app.decks[&1].slots["e:0"].action.settings["action"], "v_gear");
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "e:0",
            "uuid": "", "gen": app.decks[&1].generation }));
        assert!(!app.decks[&1].slots.contains_key("e:0"), "clear slot");
    }

    #[test]
    fn a_failed_edits_write_rolls_back_swap_assign_and_settings() {
        // M3: the edits path is a directory, so the atomic rename
        // must fail. Swap/assign/settings then change nothing in
        // memory, bump no generation, send nothing to the plugin,
        // and surface a refusal — never a half-swap.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let blocked = std::env::temp_dir()
            .join(format!("voidglass-touch-blocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&blocked);
        std::fs::create_dir_all(&blocked).unwrap();
        app.edits_path = blocked.clone();
        let gen = app.decks[&1].generation;

        app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": "k:0,0", "to": "k:1,0",
            "gen": gen }));
        let reply = drain(&mut direct);
        assert_eq!(reply[0]["t"], "refused");
        assert!(reply[0]["why"].as_str().unwrap().contains("swap not made"), "{reply:?}");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights",
            "no half-swap in the deck");
        let actions = &app.profiles[0].page_map["a1"].actions;
        assert_eq!(actions.iter().find(|a| a.column == 0).unwrap().settings["action"],
            "v_lights", "no half-swap in the profile");
        assert_eq!(app.edits, json!({}), "edits unchanged");
        assert_eq!(app.decks[&1].generation, gen, "generation untouched");
        assert!(drain(&mut plugin).is_empty(), "zero plugin sends on failed swap");

        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:0,0", "uuid": "",
            "gen": gen }));
        assert_eq!(drain(&mut direct)[0]["t"], "refused");
        assert!(app.decks[&1].slots.contains_key("k:0,0"), "assign rolled back");

        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:0,0",
            "gen": gen, "settings": { "action": "v_gear" } }));
        assert_eq!(drain(&mut direct)[0]["t"], "refused");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights",
            "settings rolled back");
        assert!(drain(&mut plugin).is_empty());

        // Unblocked: the same swap lands in one write, both slots in
        // the file, no temp file left behind.
        let good = blocked.with_extension("json");
        let _ = std::fs::remove_file(&good);
        app.edits_path = good.clone();
        app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": "k:0,0", "to": "k:1,0",
            "gen": app.decks[&1].generation }));
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_eject");
        let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(&good).unwrap())
            .unwrap();
        assert_eq!(on_disk["Alpha"]["a1"]["k:0,0"]["settings"]["action"], "v_eject");
        assert_eq!(on_disk["Alpha"]["a1"]["k:1,0"]["settings"]["action"], "v_lights",
            "both slots in the single persisted write");
        // Unique temp name per write, renamed away: nothing matching
        // this edits file's temp prefix is left behind.
        let temp_prefix = format!("{}.tmp", good.file_name().unwrap().to_string_lossy());
        let leftovers: Vec<String> = std::fs::read_dir(good.parent().unwrap()).unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&temp_prefix))
            .collect();
        assert!(leftovers.is_empty(), "no temp file left behind: {leftovers:?}");
        let _ = std::fs::remove_file(&good);
        let _ = std::fs::remove_dir_all(&blocked);
    }

    #[test]
    fn non_canonical_slot_keys_are_refused_and_record_nothing() {
        // M-A: `k:00,0` / `k:+0,0` / `e:01` parse to a real slot but
        // are not its key. Accepted, an alias duplicates the slot,
        // persists a second edits entry for it, and misses the
        // canonical key when releasing a hold by name.
        for (key, grid, parsed) in [
            ("k:0,0", 0, Some(("Keypad", 0, 0))),
            ("k:10,3", 0, Some(("Keypad", 10, 3))),
            ("e:0", 0, Some(("Encoder", 0, 0))),
            ("e:3", 2, Some(("Encoder", 1, 1))),
            ("k:00,0", 0, None),
            ("k:+0,0", 0, None),
            ("k:0,00", 0, None),
            ("k:0,+0", 0, None),
            ("e:01", 0, None),
            ("e:+1", 0, None),
            ("e:03", 2, None),
        ] {
            assert_eq!(parse_slot_key(key, grid), parsed, "{key} grid {grid}");
        }

        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        let gen = app.decks[&1].generation;
        let refused_once = |direct: &mut mpsc::UnboundedReceiver<String>| {
            let reply = drain(direct);
            assert_eq!(reply.len(), 1, "{reply:?}");
            assert_eq!(reply[0]["t"], "refused", "{reply:?}");
        };
        // Assign/settings/swap by alias: refused, zero recorded,
        // zero sent, no duplicate slot, generation untouched.
        for alias in ["k:00,0", "k:+0,0", "e:01"] {
            app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": alias,
                "uuid": TRIGGER, "gen": gen }));
            refused_once(&mut direct);
        }
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:00,0",
            "gen": gen, "settings": { "action": "v_gear" } }));
        refused_once(&mut direct);
        for (from, to) in [("k:00,0", "k:1,0"), ("k:0,0", "k:01,0"), ("e:01", "e:0")] {
            app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": from, "to": to,
                "gen": gen }));
            refused_once(&mut direct);
        }
        // Swap's other raw refusals answer too, never silently.
        for (from, to) in [("k:0,0", "k:0,0"), ("k:0,0", "e:0"),
                           ("k:0,0", "k:9,9"), ("k:3,1", "k:0,0")] {
            app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": from, "to": to,
                "gen": gen }));
            refused_once(&mut direct);
        }
        assert_eq!(app.edits, json!({}), "no alias recorded");
        assert!(drain(&mut plugin).is_empty(), "zero plugin sends");
        assert_eq!(app.decks[&1].generation, gen);
        let keys: Vec<&String> = app.decks[&1].slots.keys().collect();
        assert_eq!(keys, ["k:0,0", "k:1,0"], "no duplicate alias slot");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights");
        assert_eq!(app.profiles[0].page_map["a1"].actions.len(), 2);

        // A persisted alias entry (written before the fix, or by
        // hand) is ignored on load and cannot override the
        // canonical entry for the same slot.
        let (mut fresh, _plugin) = test_app();
        fresh.edits = json!({ "Alpha": { "a1": {
            "k:0,0": { "uuid": TRIGGER, "settings": { "action": "v_gear" } },
            "k:00,0": { "uuid": TRIGGER, "settings": { "action": "v_eject" } },
            "e:01": { "uuid": TRIGGER, "settings": { "action": "v_eject" } },
        } } });
        fresh.apply_edits();
        let actions = &fresh.profiles[0].page_map["a1"].actions;
        assert_eq!(actions.len(), 2, "alias entries created no actions");
        assert_eq!(actions.iter().find(|a| a.column == 0).unwrap().settings["action"],
            "v_gear", "canonical entry wins; alias ignored");

        // Canonical keys still work end to end: assign, settings, swap.
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:2,0",
            "uuid": TRIGGER, "gen": app.decks[&1].generation }));
        assert!(app.decks[&1].slots.contains_key("k:2,0"), "canonical assign");
        assert_eq!(app.edits["Alpha"]["a1"]["k:2,0"]["uuid"], TRIGGER);
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "settings", "key": "k:0,0",
            "gen": app.decks[&1].generation, "settings": { "action": "v_gear" } }));
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_gear",
            "canonical settings");
        drain(&mut plugin); drain(&mut direct);
        app.on_browser(1, "sA", true, &json!({ "t": "swap", "key": "k:0,0", "to": "k:1,0",
            "gen": app.decks[&1].generation }));
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_eject",
            "canonical swap");
        assert_eq!(app.decks[&1].slots["k:1,0"].action.settings["action"], "v_gear");
    }

    #[test]
    fn an_alias_assign_cannot_ride_a_held_slot() {
        // The hold is recorded under the canonical key; an alias
        // assign must neither cancel it by the wrong name nor
        // replace the slot under it. The canonical assign still
        // cancels the hold first, exactly once.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        press(&mut app, 1, "sA", "k:0,0", true);
        assert_eq!(count(&drain(&mut plugin), "keyDown"), 1);
        assert!(app.decks[&1].held.contains_key("k:0,0"));
        let gen = app.decks[&1].generation;

        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:00,0",
            "uuid": "", "gen": gen }));
        let reply = drain(&mut direct);
        assert_eq!(reply.len(), 1, "{reply:?}");
        assert_eq!(reply[0]["t"], "refused");
        assert!(drain(&mut plugin).is_empty(),
            "no cancel/willDisappear for the alias assign");
        assert!(app.decks[&1].held.contains_key("k:0,0"), "hold untouched");
        assert_eq!(app.decks[&1].slots["k:0,0"].action.settings["action"], "v_lights",
            "held slot not replaced");
        assert_eq!(app.decks[&1].slots.len(), 2, "no alias duplicate");
        assert_eq!(app.edits, json!({}), "nothing recorded");
        assert_eq!(app.decks[&1].generation, gen);

        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:0,0",
            "uuid": "", "gen": gen }));
        let sent = drain(&mut plugin);
        assert_eq!(count(&sent, "keyUp"), 0, "assign cancels, never releases (H2)");
        assert_eq!(cancels(&sent).len(), 1, "canonical assign cancels the hold");
        assert!(app.decks[&1].held.is_empty());
        assert!(!app.decks[&1].slots.contains_key("k:0,0"), "slot cleared");
    }

    #[test]
    fn a_failed_reset_refuses_and_changes_nothing_then_success_resets() {
        // M-B: reset used to clear memory first and swallow the
        // file-removal error, claiming edits were gone while they
        // resurrected on restart. Removal now happens first; a
        // failure refuses and changes nothing.
        let (mut app, mut plugin) = test_app();
        let (_, mut direct) = join_deck(&mut app, 1, "sA", true);
        drain(&mut plugin); drain(&mut direct);
        // A real edit, persisted: k:0,0 cleared.
        app.on_browser(1, "sA", true, &json!({ "t": "assign", "key": "k:0,0",
            "uuid": "", "gen": app.decks[&1].generation }));
        drain(&mut plugin); drain(&mut direct);
        let edits_file = app.edits_path.clone();
        assert!(edits_file.is_file(), "edit persisted");
        assert!(!app.decks[&1].slots.contains_key("k:0,0"));
        let edits_before = app.edits.clone();
        let gen = app.decks[&1].generation;

        // Failure injection: the edits path is a directory, so
        // remove_file must fail (also as root, unlike permissions).
        // Point the bundle at the shipped profiles first, so the
        // removal is the only thing that can refuse.
        app.bundle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(BUNDLE_NAME);
        let blocked = edits_file.with_extension("blocked-dir");
        let _ = std::fs::remove_dir_all(&blocked);
        std::fs::create_dir_all(&blocked).unwrap();
        app.edits_path = blocked.clone();
        app.on_browser(1, "sA", true, &json!({ "t": "reset" }));
        let reply = drain(&mut direct);
        let refused: Vec<&Value> = reply.iter().filter(|m| m["t"] == "refused").collect();
        assert_eq!(refused.len(), 1, "{reply:?}");
        assert!(refused[0]["why"].as_str().unwrap().contains("edits not reset"),
            "{reply:?}");
        assert!(reply.iter().all(|m| m["t"] != "snapshot"),
            "no reset snapshot claimed: {reply:?}");
        assert!(drain(&mut plugin).is_empty(), "zero plugin sends on failed reset");
        assert_eq!(app.edits, edits_before, "edits unchanged");
        assert_eq!(app.decks[&1].generation, gen, "generation untouched");
        assert!(!app.decks[&1].slots.contains_key("k:0,0"), "deck unchanged");
        assert_eq!(app.decks[&1].slots["k:1,0"].action.settings["action"], "v_eject");
        assert_eq!(app.profiles[0].name, "Alpha", "profiles not reloaded");
        assert_eq!(app.profiles[0].page_map["a1"].actions.len(), 1,
            "profile edit still applied");
        // No false claim either way: the on-disk edits still say
        // what memory says, so a restart resurrecting them is the
        // honest, already-told outcome — not a surprise.
        let on_disk: Value = serde_json::from_str(
            &std::fs::read_to_string(&edits_file).unwrap()).unwrap();
        assert_eq!(on_disk, edits_before);
        let (mut fresh, _plugin) = test_app();
        fresh.edits = on_disk;
        fresh.apply_edits();
        assert!(fresh.profiles[0].page_map["a1"].actions.iter()
            .all(|a| a.column != 0), "restart would reproduce the un-reset edit");

        // A bundle that yields no shipped profiles refuses before
        // deleting anything, rather than resetting into emptiness.
        app.bundle = PathBuf::from("/nonexistent-bundle");
        app.edits_path = edits_file.clone();
        app.on_browser(1, "sA", true, &json!({ "t": "reset" }));
        let reply = drain(&mut direct);
        assert!(reply.iter().any(|m| m["t"] == "refused"
            && m["why"].as_str().unwrap().contains("shipped profiles")), "{reply:?}");
        assert!(edits_file.is_file(), "nothing deleted");
        assert_eq!(app.edits, edits_before, "edits unchanged");
        assert!(drain(&mut plugin).is_empty());

        // Success: removal first, then memory.
        app.bundle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join(BUNDLE_NAME);
        app.on_browser(1, "sA", true, &json!({ "t": "reset" }));
        let reply = drain(&mut direct);
        assert!(reply.iter().any(|m| m["t"] == "snapshot"), "{reply:?}");
        assert!(reply.iter().all(|m| m["t"] != "refused"), "{reply:?}");
        assert!(!edits_file.exists(), "edits file deleted");
        assert_eq!(app.edits, json!({}), "edits cleared");
        assert!(!app.profiles.is_empty(), "shipped profiles reloaded");
        assert!(app.profiles.iter().all(|p| p.name != "Alpha"));

        // Missing file is already reset: success again, no refusal.
        app.on_browser(1, "sA", true, &json!({ "t": "reset" }));
        let reply = drain(&mut direct);
        assert!(reply.iter().any(|m| m["t"] == "snapshot"), "{reply:?}");
        assert!(reply.iter().all(|m| m["t"] != "refused"), "{reply:?}");
        assert_eq!(app.edits, json!({}));
        let _ = std::fs::remove_dir_all(&blocked);
    }

    fn pair_candidate(ip: &str, iface: &str) -> pairing::Candidate {
        pairing::Candidate {
            ip: ip.parse().unwrap(),
            interface: iface.to_owned(),
            point_to_point: false,
            configured: false,
        }
    }

    #[test]
    fn printed_pairing_link_carries_the_code_like_the_qr() {
        let candidates = vec![
            pair_candidate("203.0.113.41", "Ethernet"),
            pair_candidate("10.0.0.5", "Wi-Fi"),
        ];
        let text = pairing_announcement("Pairing code", "123456", Some(&candidates), 8642);
        // Clickable/copyable link pairs with nothing to type.
        assert!(text.contains("http://203.0.113.41:8642/#pair=123456"), "{text}");
        // Plain address + manual code fallback stays clear.
        assert!(text.contains("Manual: http://203.0.113.41:8642/ (type the code above)"), "{text}");
        // Other candidate addresses carry the code too.
        assert!(text.contains("http://10.0.0.5:8642/#pair=123456"), "{text}");
        // Desktop localhost link carries the code too (mouse click).
        assert!(text.contains("http://localhost:8642/#pair=123456"), "{text}");
        // Decluttered: one heading, no repeated prefix/duplicate code line.
        assert!(text.starts_with("Pairing code: 123456 (one use, 10 minutes)\nThis PC: "), "{text}");
        assert_eq!(text.matches("Pairing code:").count(), 1, "{text}");
        assert!(!text.contains("voidglass-touch:"), "{text}");
        let paired = pairing_announcement("Paired - next code", "123456", Some(&candidates), 8642);
        assert!(paired.starts_with("Paired - next code: 123456"), "{paired}");
        assert!(paired.contains("Device: http://203.0.113.41:8642/#pair=123456"), "{paired}");
        // No display yet: code + localhost link only, no invented LAN address.
        let bare = pairing_announcement("Pairing code", "123456", None, 8642);
        assert!(bare.contains("http://localhost:8642/#pair=123456"), "{bare}");
        assert!(!bare.contains("192.168"), "{bare}");
    }

    #[test]
    fn admin_pair_panel_links_carry_the_code() {
        let candidates = vec![
            pair_candidate("203.0.113.41", "Ethernet"),
            pair_candidate("10.0.0.5", "Wi-Fi"),
        ];
        let data = pair_qr_json(&candidates, 8642, "123456", 7, "epoch-1", Duration::from_secs(600));
        assert_eq!(data["url"], "http://203.0.113.41:8642/#pair=123456");
        assert_eq!(data["plain_url"], "http://203.0.113.41:8642/");
        assert_eq!(data["code"], "123456");
        let urls: Vec<&str> = data["candidates"].as_array().unwrap().iter()
            .map(|c| c["url"].as_str().unwrap()).collect();
        assert!(urls.iter().all(|u| u.ends_with("#pair=123456")), "{urls:?}");
        assert!(data["qr"].is_array(), "QR rows still present");
        let empty = pair_qr_json(&[], 8642, "123456", 7, "epoch-1", Duration::from_secs(600));
        assert!(empty["url"].is_null() && empty["plain_url"].is_null());
        assert_eq!(empty["candidates"].as_array().unwrap().len(), 0);
    }
}
