mod common;

use std::time::Duration;

use common::{
    expected_image, game_faces, image_of, is_set_image, is_set_title, log_line, shows_game_face,
    FakeApp, GameFace, GAUGE, STATUS,
};
use sc_telemetry_mock::{sample_frames, MockServer};
use serde_json::json;

const STATUS_KEY: &str = "status-key";
const GAUGE_KEY: &str = "gauge-key";

const TOO_SOON: Duration = Duration::from_secs(4);

#[tokio::test]
async fn a_frozen_frame_goes_stale_after_five_seconds_and_not_before() {
    let mock = MockServer::builder()
        .frames(sample_frames(5))
        .interval(Duration::from_millis(50))
        .freeze()
        .actions([("v_lights", "vehicle")])
        .start()
        .await;

    let in_game = game_faces(GameFace::InGame, false);
    let stale_faces = game_faces(GameFace::Stale, false);
    let mut app = FakeApp::start().await;
    app.send_global_settings(&mock.addr().to_string(), "info")
        .await;
    app.will_appear(STATUS, STATUS_KEY, json!({})).await;
    app.will_appear(GAUGE, GAUGE_KEY, json!({ "field_id": "heart_rate" }))
        .await;

    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &in_game))
        .await;

    let frozen = sample_frames(5).last().expect("five frames").clone();
    let settled = expected_image("heart_rate", &frozen);
    app.wait_for(|command| is_set_image(command, GAUGE_KEY) && image_of(command) == settled)
        .await;

    let early = app.collect_for(TOO_SOON).await;
    assert!(
        !early
            .iter()
            .any(|command| shows_game_face(command, STATUS_KEY, &stale_faces)),
        "the status key went stale inside {TOO_SOON:?}"
    );

    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &stale_faces))
        .await;

    let after = app.collect_quietly().await;
    let gauge: Vec<_> = after
        .iter()
        .filter(|command| is_set_image(command, GAUGE_KEY) || is_set_title(command, GAUGE_KEY))
        .collect();
    assert!(
        gauge.len() <= 1,
        "a stale gauge is marked once, not rewritten per tick: {gauge:?}"
    );
    assert!(
        gauge.iter().all(|command| is_set_image(command, GAUGE_KEY)),
        "and never blanked with a title: {gauge:?}"
    );

    app.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
async fn a_stream_that_keeps_moving_never_goes_stale() {
    let mock = MockServer::builder()
        .frames(sample_frames(400))
        .interval(Duration::from_millis(15))
        .freeze()
        .actions([("v_lights", "vehicle")])
        .start()
        .await;

    let in_game = game_faces(GameFace::InGame, false);
    let stale_faces = game_faces(GameFace::Stale, false);
    let mut app = FakeApp::start().await;
    app.send_global_settings(&mock.addr().to_string(), "info")
        .await;
    app.will_appear(STATUS, STATUS_KEY, json!({})).await;

    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &in_game))
        .await;

    let seen = app.collect_for(Duration::from_secs(5)).await;
    assert!(
        !seen
            .iter()
            .any(|command| shows_game_face(command, STATUS_KEY, &stale_faces)),
        "a moving stream was reported stale"
    );

    app.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
async fn switching_from_live_to_demo_never_goes_stale() {
    use sc_telemetry_proto::v1::{FrameHeader, GameFrame, GameState};

    // A real game stream numbers its frames far past zero. The demo
    // restarts its own sequence near zero, so the stale detector must
    // forget the live stream's high-water mark when demo turns on:
    // otherwise every demo frame reads as a replay and the deck greys
    // out STALE five seconds after switching.
    let frames: Vec<_> = sample_frames(400)
        .into_iter()
        .enumerate()
        .map(|(index, mut frame)| {
            frame.header = Some(FrameHeader {
                sequence: 1_000_000 + index as u64,
                game_time_unix_ms: 0,
            });
            frame.game = Some(GameFrame {
                state: GameState::InGame as i32,
                menu_open: false,
                ..GameFrame::default()
            });
            frame
        })
        .collect();
    let mock = MockServer::builder()
        .frames(frames)
        .interval(Duration::from_millis(15))
        .freeze()
        .actions([("v_lights", "vehicle")])
        .start()
        .await;

    let in_game = game_faces(GameFace::InGame, false);
    let demo_faces = game_faces(GameFace::InGame, true);
    let stale_demo_faces = game_faces(GameFace::Stale, true);
    let mut app = FakeApp::start().await;
    let addr = mock.addr().to_string();
    let (host, port) = addr.rsplit_once(':').expect("host:port");
    let settings = |demo_mode: &str| {
        json!({
            "host": host,
            "port": port.parse::<u16>().expect("a port"),
            "log_level": "info",
            "demo_mode": demo_mode,
        })
    };
    app.send_global_settings_json(settings("off")).await;
    app.will_appear(STATUS, STATUS_KEY, json!({})).await;
    app.will_appear(GAUGE, GAUGE_KEY, json!({ "field_id": "heart_rate" }))
        .await;
    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &in_game))
        .await;

    app.send_global_settings_json(settings("data")).await;
    app.wait_for(|command| shows_game_face(command, STATUS_KEY, &demo_faces))
        .await;

    let seen = app.collect_for(Duration::from_millis(6_500)).await;
    assert!(
        !seen
            .iter()
            .any(|command| shows_game_face(command, STATUS_KEY, &stale_demo_faces)),
        "demo went STALE after switching from a numbered live stream"
    );

    app.shutdown().await;
    mock.shutdown().await;
}

#[tokio::test]
async fn a_disconnected_plugin_reports_offline_rather_than_stale() {
    let mock = MockServer::builder()
        .frames(sample_frames(3))
        .interval(Duration::from_millis(20))
        .end_stream()
        .actions([("v_lights", "vehicle")])
        .start()
        .await;

    let stale_faces = game_faces(GameFace::Stale, false);
    let mut app = FakeApp::start().await;
    app.send_global_settings(&mock.addr().to_string(), "info")
        .await;
    app.will_appear(STATUS, STATUS_KEY, json!({})).await;

    app.wait_for(|command| {
        log_line(command).is_some_and(|line| line.contains("connected to the game"))
    })
    .await;
    mock.shutdown().await;

    let seen = app.collect_for(Duration::from_secs(6)).await;
    assert!(
        !seen
            .iter()
            .any(|command| shows_game_face(command, STATUS_KEY, &stale_faces)),
        "a dead session must read OFFLINE, never STALE"
    );

    app.shutdown().await;
}
