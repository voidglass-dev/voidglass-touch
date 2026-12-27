mod common;

use std::time::Duration;

use common::{
    game_faces, is_set_image, is_set_title, log_line, shows_game_face, FakeApp, GameFace, GAUGE,
    STATUS,
};
use serde_json::json;

const STATUS_KEY: &str = "status-key";
const GAUGE_KEY: &str = "gauge-key";

#[tokio::test]
async fn demo_mode_shows_data_and_the_game_key_wears_the_demo_colour() {
    let mut app = FakeApp::start().await;
    app.send_global_settings_json(json!({
        "host": "127.0.0.1",
        "port": 1,
        "log_level": "info",
        "demo_mode": "data",
    }))
    .await;
    app.will_appear(STATUS, STATUS_KEY, json!({})).await;
    app.will_appear(GAUGE, GAUGE_KEY, json!({ "field_id": "h2_fuel" }))
        .await;

    let demo = game_faces(GameFace::InGame, true);
    let title = app
        .wait_for(|command| is_set_title(command, STATUS_KEY))
        .await;
    assert!(
        title["payload"]["title"].is_null(),
        "the DEMO tag is drawn, not titled"
    );
    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &demo))
        .await;

    app.wait_for(|command| is_set_image(command, GAUGE_KEY))
        .await;

    let commands = app.collect_for(Duration::from_secs(4)).await;
    let warnings = commands
        .iter()
        .filter_map(log_line)
        .filter(|line| line.contains("disconnected:"))
        .count();
    assert!(warnings <= 1, "{warnings} identical disconnect warnings");

    app.shutdown().await;
}

/// B2 recording test: with a real (mock) game connected and
/// recording every TriggerGameAction RPC, demo mode must produce
/// zero RPCs from every action type — keypad, dial, charged,
/// live-held, and dangerous hold-to-confirm alike. Positive
/// controls either side prove the recorder was live throughout.
#[tokio::test]
async fn demo_mode_sends_zero_real_rpcs_from_every_action_type() {
    use sc_streamdeck::keys as k;
    use sc_telemetry_mock::MockServer;
    use sc_telemetry_proto::v1::TriggerGameActionStatus;

    let game = MockServer::builder()
        .actions([
            ("v_lights", "spaceship_general"),
            ("v_eject", "seat_general"),
            // The nav dial's navd_push "qt" fire, so a demo leak
            // from it would be recorded, not dropped as unknown.
            ("v_set_quantum_mode", "seat_general"),
        ])
        .trigger_status(TriggerGameActionStatus::Ok)
        .hang()
        .start()
        .await;
    let globals = |demo: &str| {
        json!({
            "host": "127.0.0.1",
            "port": game.addr().port(),
            "log_level": "debug",
            "demo_mode": demo,
        })
    };

    let press_game = json!({ "press_kind": "game", "press_action": "v_lights" });
    // (uuid, settings) for every keypad action type that can fire.
    let keys: Vec<(&str, serde_json::Value)> = vec![
        (k::TRIGGER, json!({ "action_name": "v_lights" })),
        (k::TRIGGER, json!({ "action_name": "v_eject", "hold_to_confirm": false })),
        (k::TRIGGER, json!({ "action_name": "v_invoke_ping", "press_hold": "held" })),
        (k::TRIGGER, json!({ "action_name": "v_ifcs_speed_limiter_up", "press_hold": "held" })),
        (k::STATE_TOGGLE, json!({ "field_id": "gear" })),
        (k::GAUGE, press_game.clone()),
        (k::GAUGE, json!({ "field_id": "health", "press_kind": "keys", "press_keys": "v" })),
        (k::BOOST, press_game.clone()),
        (k::ANNUNCIATOR, press_game.clone()),
        (k::STATUS, press_game.clone()),
        // Shipped-profile settings exactly: Master mm_press
        // nav_scm, Operator with no settings at all.
        (k::MASTER_MODE, json!({ "mm_press": "nav_scm", "see_through": true })),
        (k::OPERATOR_MODE, json!({ "see_through": true })),
        (k::QUANTUM_DRIVE, json!({ "qt_press": "v_lights" })),
        (k::MISSION, json!({ "ms_press": "v_lights" })),
        (k::FLIGHT_INSTRUMENT, json!({ "fi_press": "v_lights" })),
        (k::PILOT, json!({ "pl_press": "v_lights" })),
        (k::SHIP_STATUS, json!({ "ss_press": "v_lights" })),
    ];
    let dials: Vec<(&str, serde_json::Value)> = vec![
        (k::ENCODER_MASTER_MODE, press_game.clone()),
        (k::ENCODER_INSTRUMENTS, json!({
            "press_kind": "game", "press_action": "v_lights",
            "turn_kind": "game", "turn_right_action": "v_lights", "turn_left_action": "v_lights",
        })),
        (k::ENCODER_NAVIGATION, press_game.clone()),
        // navd_push "qt": its push fires v_set_quantum_mode in
        // game, unlike the swap/nothing pushes — the demo gate
        // must cover this dial shape too (re-audit L1).
        (k::ENCODER_NAVIGATION, json!({ "navd_push": "qt" })),
        (k::ENCODER_MISSION, press_game.clone()),
        (k::ENCODER_PILOT, press_game.clone()),
        (k::ENCODER_GAME, press_game.clone()),
        (k::ENCODER_SHIP, press_game.clone()),
    ];

    let mut app = FakeApp::start().await;
    app.send_global_settings_json(globals("off")).await;
    for (index, (uuid, settings)) in keys.iter().enumerate() {
        app.will_appear(uuid, &format!("key-{index}"), settings.clone())
            .await;
    }
    for (index, (uuid, settings)) in dials.iter().enumerate() {
        app.encoder_will_appear(uuid, &format!("dial-{index}"), settings.clone())
            .await;
    }
    game.wait_for_list_actions_calls(1, Duration::from_secs(5))
        .await;

    // Positive control: the recorder sees a real press.
    app.key_down(k::TRIGGER, "key-0", keys[0].1.clone()).await;
    app.key_up(k::TRIGGER, "key-0", keys[0].1.clone()).await;
    game.wait_for_trigger_calls(1, Duration::from_secs(5)).await;
    assert_eq!(game.counters().trigger_calls, vec!["v_lights".to_owned()]);

    app.send_global_settings_json(globals("data")).await;
    app.collect_for(Duration::from_millis(400)).await;

    for (index, (uuid, settings)) in keys.iter().enumerate() {
        let context = format!("key-{index}");
        app.key_down(uuid, &context, settings.clone()).await;
        // Held long enough for live increments; the dangerous key
        // (index 1) is held past its 1.5 s gate below.
        app.collect_for(Duration::from_millis(120)).await;
        if index != 1 {
            app.key_up(uuid, &context, settings.clone()).await;
        }
    }
    for (index, (uuid, _)) in dials.iter().enumerate() {
        let context = format!("dial-{index}");
        app.dial_rotate(uuid, &context, 3).await;
        app.dial_rotate(uuid, &context, -3).await;
        app.dial_down(uuid, &context).await;
        app.collect_for(Duration::from_millis(120)).await;
        app.dial_up(uuid, &context).await;
        app.touch_tap(uuid, &context, false).await;
        app.touch_tap(uuid, &context, true).await;
    }
    // The dangerous key has now been down well past 1.5 s in demo.
    app.collect_for(Duration::from_millis(800)).await;
    app.key_up(k::TRIGGER, "key-1", keys[1].1.clone()).await;
    app.collect_for(Duration::from_millis(600)).await;

    assert_eq!(
        game.counters().trigger_calls,
        vec!["v_lights".to_owned()],
        "demo mode leaked a real RPC: {:?}",
        game.counters().trigger_calls
    );

    // Positive control again: leaving demo re-opens the gate.
    app.send_global_settings_json(globals("off")).await;
    app.collect_for(Duration::from_millis(400)).await;
    app.key_down(k::TRIGGER, "key-0", keys[0].1.clone()).await;
    app.key_up(k::TRIGGER, "key-0", keys[0].1.clone()).await;
    game.wait_for_trigger_calls(2, Duration::from_secs(5)).await;
    // And the navd_push "qt" dial (dial-3) really fires live, so
    // its silence in demo above was the gate, not a dead shape.
    app.dial_down(k::ENCODER_NAVIGATION, "dial-3").await;
    app.dial_up(k::ENCODER_NAVIGATION, "dial-3").await;
    game.wait_for_trigger_calls(3, Duration::from_secs(5)).await;
    assert_eq!(
        game.counters().trigger_calls,
        vec![
            "v_lights".to_owned(),
            "v_lights".to_owned(),
            "v_set_quantum_mode".to_owned(),
        ]
    );

    app.shutdown().await;
    game.shutdown().await;
}

/// Shipped-path sequence the matrix above did not cover: demo is
/// already on when the keys appear (persisted selector / restart),
/// with the exact shipped Master/Operator settings, and a Health
/// gauge carrying every legacy keyboard shape from saved edits.
/// Zero RPCs in demo; zero RPCs from the poisoned Health press
/// even live (no keyboard dispatch exists to reach Notepad);
/// positive controls prove the recorder was live.
#[tokio::test]
async fn demo_from_startup_and_poisoned_health_send_zero_rpcs() {
    use sc_streamdeck::keys as k;
    use sc_telemetry_mock::MockServer;
    use sc_telemetry_proto::v1::TriggerGameActionStatus;

    let game = MockServer::builder()
        .actions([("v_lights", "spaceship_general")])
        .trigger_status(TriggerGameActionStatus::Ok)
        .hang()
        .start()
        .await;
    let globals = |demo: &str| {
        json!({
            "host": "127.0.0.1",
            "port": game.addr().port(),
            "log_level": "debug",
            "demo_mode": demo,
        })
    };
    let master = json!({ "mm_press": "nav_scm", "see_through": true });
    let operator = json!({ "see_through": true });
    let health_shapes = [
        json!({ "field_id": "health", "press_kind": "keys", "press_keys": "v", "press_action": "v" }),
        json!({ "field_id": "health", "press_action": "v" }),
        json!({ "field_id": "health", "press_keys": "v" }),
        json!({ "field_id": "health", "press_kind": "none", "press_action": "v_lights" }),
    ];

    let mut app = FakeApp::start().await;
    // Demo on before any key appears.
    app.send_global_settings_json(globals("data")).await;
    app.will_appear(k::MASTER_MODE, "master", master.clone()).await;
    app.will_appear(k::OPERATOR_MODE, "operator", operator.clone()).await;
    app.will_appear(k::TRIGGER, "lights", json!({ "action_name": "v_lights" })).await;
    for (index, settings) in health_shapes.iter().enumerate() {
        app.will_appear(k::GAUGE, &format!("health-{index}"), settings.clone()).await;
    }
    game.wait_for_list_actions_calls(1, Duration::from_secs(5)).await;

    for (action, context, settings) in [
        (k::MASTER_MODE, "master", master.clone()),
        (k::OPERATOR_MODE, "operator", operator.clone()),
        (k::TRIGGER, "lights", json!({ "action_name": "v_lights" })),
    ] {
        app.key_down(action, context, settings.clone()).await;
        app.key_up(action, context, settings).await;
    }
    for (index, settings) in health_shapes.iter().enumerate() {
        let context = format!("health-{index}");
        app.key_down(k::GAUGE, &context, settings.clone()).await;
        app.key_up(k::GAUGE, &context, settings.clone()).await;
    }
    app.collect_for(Duration::from_millis(600)).await;
    assert!(
        game.counters().trigger_calls.is_empty(),
        "demo-from-startup leaked: {:?}",
        game.counters().trigger_calls
    );

    // Live: poisoned Health shapes still fire nothing; a real
    // trigger proves the recorder sees live presses.
    app.send_global_settings_json(globals("off")).await;
    app.collect_for(Duration::from_millis(400)).await;
    for (index, settings) in health_shapes.iter().enumerate() {
        let context = format!("health-{index}");
        app.key_down(k::GAUGE, &context, settings.clone()).await;
        app.key_up(k::GAUGE, &context, settings.clone()).await;
    }
    app.collect_for(Duration::from_millis(600)).await;
    assert!(
        game.counters().trigger_calls.is_empty(),
        "legacy keyboard settings fired live: {:?}",
        game.counters().trigger_calls
    );
    app.key_down(k::TRIGGER, "lights", json!({ "action_name": "v_lights" })).await;
    app.key_up(k::TRIGGER, "lights", json!({ "action_name": "v_lights" })).await;
    game.wait_for_trigger_calls(1, Duration::from_secs(5)).await;
    assert_eq!(game.counters().trigger_calls, vec!["v_lights".to_owned()]);

    app.shutdown().await;
    game.shutdown().await;
}
