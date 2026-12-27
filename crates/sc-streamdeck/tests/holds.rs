mod common;

use std::time::Duration;

use common::{FakeApp, TRIGGER};
use sc_telemetry_mock::MockServer;
use sc_telemetry_proto::v1::TriggerGameActionStatus;
use serde_json::json;

const KEY: &str = "CONTEXT000000000000000000000001";

async fn game() -> MockServer {
    MockServer::builder()
        .actions([
            ("v_eject", "seat_general"),
            ("v_invoke_ping", "spaceship_radar"),
        ])
        .trigger_status(TriggerGameActionStatus::Ok)
        .hang()
        .start()
        .await
}

async fn ready(game: &MockServer, settings: serde_json::Value) -> FakeApp {
    let mut app = FakeApp::start().await;
    app.send_global_settings(&game.addr().to_string(), "debug")
        .await;
    app.will_appear(TRIGGER, KEY, settings).await;
    game.wait_for_list_actions_calls(1, Duration::from_secs(5))
        .await;
    app
}

#[tokio::test]
async fn a_tap_on_a_destructive_action_never_reaches_the_game() {
    let game = game().await;
    let settings = json!({ "action_name": "v_eject" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(300)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(2000)).await;

    assert!(
        game.counters().trigger_calls.is_empty(),
        "a tap ejected: {:?}",
        game.counters().trigger_calls
    );
    app.shutdown().await;
}

#[tokio::test]
async fn holding_a_destructive_action_through_the_gate_fires_it_once() {
    let game = game().await;
    let settings = json!({ "action_name": "v_eject" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(2000)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(300)).await;

    assert_eq!(game.counters().trigger_calls, vec!["v_eject".to_owned()]);
    app.shutdown().await;
}

#[tokio::test]
async fn a_charged_press_holds_for_its_set_time() {
    let game = game().await;
    let settings =
        json!({ "action_name": "v_invoke_ping", "press_hold": "2000", "press_effect": "check" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings).await;
    app.wait_for(|command| command["event"] == "showOk").await;
    assert_eq!(game.counters().trigger_holds, vec![Some(2000)]);
    app.shutdown().await;
}

#[tokio::test]
async fn a_charge_while_held_is_sent_on_release_with_the_time_held() {
    let game = game().await;
    let settings =
        json!({ "action_name": "v_invoke_ping", "press_hold": "held", "press_effect": "check" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(700)).await;
    assert!(
        game.counters().trigger_calls.is_empty(),
        "nothing until release"
    );
    app.key_up(TRIGGER, KEY, settings).await;
    app.wait_for(|command| command["event"] == "showOk").await;

    let holds = game.counters().trigger_holds;
    let held = holds[0].expect("a hold");
    assert!((600..=1500).contains(&held), "held for {held} ms");
    app.shutdown().await;
}

#[tokio::test]
async fn a_hold_setting_on_an_action_that_cannot_be_held_is_a_tap() {
    let game = game().await;
    let settings = json!({ "action_name": "v_lights", "press_hold": "2000" });
    let mut app = FakeApp::start().await;
    app.send_global_settings(&game.addr().to_string(), "debug")
        .await;
    app.will_appear(TRIGGER, KEY, settings.clone()).await;
    game.wait_for_list_actions_calls(1, Duration::from_secs(5))
        .await;

    app.key_down(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(500)).await;
    assert_eq!(game.counters().trigger_holds, vec![None]);
    app.shutdown().await;
}

#[tokio::test]
async fn a_gauge_given_a_holdable_action_holds_it_too() {
    let game = game().await;
    let settings = json!({
        "field_id": "alt",
        "press_kind": "game",
        "press_action": "v_invoke_ping",
        "press_hold": "3000",
        "press_effect": "check",
    });
    let mut app = FakeApp::start().await;
    app.send_global_settings(&game.addr().to_string(), "debug")
        .await;
    app.will_appear(sc_streamdeck::keys::GAUGE, KEY, settings.clone())
        .await;
    game.wait_for_list_actions_calls(1, Duration::from_secs(5))
        .await;

    app.key_down(sc_streamdeck::keys::GAUGE, KEY, settings)
        .await;
    app.wait_for(|command| command["event"] == "showOk").await;
    assert_eq!(game.counters().trigger_holds, vec![Some(3000)]);
    app.shutdown().await;
}

#[tokio::test]
async fn a_gauge_press_effect_is_drawn_over_the_gauge_instead_of_the_check_mark() {
    let game = game().await;
    let settings = json!({
        "field_id": "alt",
        "press_kind": "game",
        "press_action": "v_eject",
        "press_effect": "ripple",
    });
    let mut app = FakeApp::start().await;
    app.send_global_settings_json(json!({
        "host": "127.0.0.1",
        "port": game.addr().port(),
        "key_intro": "off",
    }))
    .await;
    app.will_appear(sc_streamdeck::keys::GAUGE, KEY, settings.clone())
        .await;
    game.wait_for_list_actions_calls(1, Duration::from_secs(5))
        .await;
    app.collect_for(Duration::from_millis(500)).await;

    app.key_down(sc_streamdeck::keys::GAUGE, KEY, settings)
        .await;
    let seen = app.collect_for(Duration::from_millis(1200)).await;
    let frames = seen
        .iter()
        .filter(|command| command["event"] == "setImage" && command["context"] == KEY)
        .count();
    assert!(
        frames >= 4,
        "the ripple plays over the gauge: {frames} frames"
    );
    assert!(
        !seen.iter().any(|command| command["event"] == "showOk"),
        "a drawn effect replaces the ✓"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn a_dangerous_action_cannot_be_opted_out_or_charge_bypassed() {
    // L1: stored hold_to_confirm:false and press_hold charge
    // settings must not turn a tap into an eject.
    let game = game().await;
    for settings in [
        json!({ "action_name": "v_eject", "hold_to_confirm": false }),
        json!({ "action_name": "v_eject", "press_hold": "held" }),
        json!({ "action_name": "v_eject", "press_hold": "2000" }),
    ] {
        let mut app = ready(&game, settings.clone()).await;
        app.key_down(TRIGGER, KEY, settings.clone()).await;
        app.collect_for(Duration::from_millis(300)).await;
        app.key_up(TRIGGER, KEY, settings).await;
        app.collect_for(Duration::from_millis(400)).await;
        assert!(
            game.counters().trigger_calls.is_empty(),
            "a tap ejected: {:?}",
            game.counters().trigger_calls
        );
        app.shutdown().await;
    }
}

#[tokio::test]
async fn shell_cancellation_is_distinct_from_a_release_for_charged_holds() {
    // H2: cancel_press (not a synthesised keyUp) drops a charged
    // WhileHeld press; the later genuine keyUp fires nothing.
    let game = game().await;
    let settings = json!({ "action_name": "v_invoke_ping", "press_hold": "held" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(500)).await;
    app.send(json!({
        "event": "sendToPlugin",
        "action": TRIGGER,
        "context": KEY,
        "payload": { "cancel_press": KEY },
    }))
    .await;
    app.collect_for(Duration::from_millis(200)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(600)).await;

    assert!(
        game.counters().trigger_calls.is_empty(),
        "a cancelled charged hold fired: {:?}",
        game.counters().trigger_calls
    );
    app.shutdown().await;
}

#[tokio::test]
async fn turning_demo_on_mid_hold_cancels_it() {
    // H1: a hold armed against the real game never completes once
    // demo turns on, nor after demo turns back off.
    let game = game().await;
    let settings = json!({ "action_name": "v_eject" });
    let mut app = ready(&game, settings.clone()).await;
    let globals = |demo: &str| {
        json!({
            "host": "127.0.0.1",
            "port": game.addr().port(),
            "log_level": "debug",
            "demo_mode": demo,
        })
    };

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(500)).await;
    app.send_global_settings_json(globals("data")).await;
    app.collect_for(Duration::from_millis(1800)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.send_global_settings_json(globals("off")).await;
    app.collect_for(Duration::from_millis(800)).await;

    assert!(
        game.counters().trigger_calls.is_empty(),
        "a hold cancelled by demo fired: {:?}",
        game.counters().trigger_calls
    );
    app.shutdown().await;
}

#[tokio::test]
async fn device_disconnect_mid_charged_hold_cancels_it() {
    // H1/H2: disconnect is cancellation, not a release.
    let game = game().await;
    let settings = json!({ "action_name": "v_invoke_ping", "press_hold": "held" });
    let mut app = ready(&game, settings.clone()).await;

    app.key_down(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(500)).await;
    app.device_did_disconnect(common::DEVICE).await;
    app.collect_for(Duration::from_millis(200)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(600)).await;

    assert!(
        game.counters().trigger_calls.is_empty(),
        "a charged hold fired after disconnect: {:?}",
        game.counters().trigger_calls
    );
    app.shutdown().await;
}

#[tokio::test]
async fn touchscreen_live_increments_are_evidence_driven() {
    // B04: live speed-limiter increments from a touchscreen
    // hold send only on still-down beats, never on the render
    // tick with merely-recent evidence. Silence sends zero
    // further increments and expiry cancels the charged hold,
    // so the eventual release fires no remainder either.
    let game = MockServer::builder()
        .actions([("v_ifcs_speed_limiter_up", "spaceship_movement")])
        .trigger_status(TriggerGameActionStatus::Ok)
        .hang()
        .start()
        .await;
    let settings = json!({
        "action_name": "v_ifcs_speed_limiter_up", "press_hold": "held",
    });
    let mut app = ready(&game, settings.clone()).await;

    // Touchscreen down, then silence: no beats, no increments.
    app.send(json!({
        "event": "keyDown", "action": TRIGGER, "context": KEY,
        "device": common::DEVICE,
        "payload": {
            "coordinates": { "column": 0, "row": 0 },
            "isInMultiAction": false,
            "settings": settings,
            "voidglass_gesture": "g-live",
            "voidglass_require_still_down": true,
        },
    }))
    .await;
    // 400 ms: past one 250 ms tick step, inside the 650 ms
    // evidence expiry, so the beats below still count.
    app.collect_for(Duration::from_millis(400)).await;
    assert!(
        game.counters().trigger_calls.is_empty(),
        "B04: increments without evidence: {:?}",
        game.counters().trigger_calls
    );

    // Continuous beats: increments flow, bounded by the hold.
    for _ in 0..5 {
        app.send(json!({
            "event": "sendToPlugin", "action": TRIGGER, "context": KEY,
            "payload": { "still_down": KEY, "gesture": "g-live" },
        }))
        .await;
        app.collect_for(Duration::from_millis(200)).await;
    }
    let during = game.counters().trigger_calls.len();
    assert!(during >= 1, "B04: beats drive live increments");
    assert!(during <= 6, "increments bounded, got {during}");

    // Silence again: no further increments, expiry cancels,
    // and the late release fires no charged remainder.
    app.collect_for(Duration::from_millis(1200)).await;
    assert_eq!(
        game.counters().trigger_calls.len(),
        during,
        "B04: silence sends no further increments"
    );
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(600)).await;
    assert_eq!(
        game.counters().trigger_calls.len(),
        during,
        "B04: release after expiry fires no remainder"
    );
    app.shutdown().await;
}

#[tokio::test]
async fn round3_delayed_beat_and_early_lift_sends_zero_continuous_sends_one() {
    // B3 recording-backend regression. Beats carry their
    // generation evidence (seq + held_ms measured by the shell
    // while the finger was down). A beat generated at 1,200 ms
    // but delivered at ~1,510 ms, with the finger already up,
    // must send zero; a continuous hold whose final decision is
    // generated after the interval sends exactly one.
    let game = game().await;
    let settings = json!({ "action_name": "v_eject" });
    let mut app = ready(&game, settings.clone()).await;
    let down = |gesture: &str| json!({
        "event": "keyDown", "action": TRIGGER, "context": KEY,
        "device": common::DEVICE,
        "payload": {
            "coordinates": { "column": 0, "row": 0 },
            "isInMultiAction": false,
            "settings": settings,
            "voidglass_gesture": gesture,
            "voidglass_require_still_down": true,
        },
    });
    let beat = |gesture: &str, seq: u64, held_ms: u64, fin: bool| json!({
        "event": "sendToPlugin", "action": TRIGGER, "context": KEY,
        "payload": { "still_down": KEY, "gesture": gesture,
                     "seq": seq, "held_ms": held_ms, "final": fin },
    });

    // Early lift: beats generated to 1,000 ms arrive on time;
    // the 1,200 ms beat is delayed until after the threshold.
    app.send(down("g-early")).await;
    for seq in 1..=5u64 {
        app.collect_for(Duration::from_millis(200)).await;
        app.send(beat("g-early", seq, seq * 200, false)).await;
    }
    app.collect_for(Duration::from_millis(510)).await;
    app.send(beat("g-early", 6, 1_200, false)).await;
    app.collect_for(Duration::from_millis(50)).await;
    app.key_up(TRIGGER, KEY, settings.clone()).await;
    app.collect_for(Duration::from_millis(600)).await;
    assert!(
        game.counters().trigger_calls.is_empty(),
        "B3: delayed pre-threshold beat completed an early lift: {:?}",
        game.counters().trigger_calls
    );

    // Positive control: continuous contact, final decision
    // generated at 1,600 ms held, delivered promptly: one call.
    // A duplicate final (same seq) adds nothing.
    app.send(down("g-full")).await;
    for seq in 1..=7u64 {
        app.collect_for(Duration::from_millis(200)).await;
        app.send(beat("g-full", seq, seq * 200, false)).await;
    }
    app.collect_for(Duration::from_millis(200)).await;
    app.send(beat("g-full", 8, 1_600, true)).await;
    app.collect_for(Duration::from_millis(300)).await;
    app.send(beat("g-full", 8, 1_600, true)).await;
    app.key_up(TRIGGER, KEY, settings).await;
    app.collect_for(Duration::from_millis(600)).await;
    assert_eq!(
        game.counters().trigger_calls,
        vec!["v_eject".to_owned()],
        "B3: continuous hold fires exactly once"
    );
    app.shutdown().await;
}
