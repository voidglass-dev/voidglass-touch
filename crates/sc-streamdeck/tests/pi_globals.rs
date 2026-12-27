use std::path::{Path, PathBuf};
use std::process::Command;

fn property_inspector_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(sc_streamdeck::BUNDLE_DIR)
        .join("propertyinspector")
}

fn read(name: &str) -> String {
    let path = property_inspector_dir().join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("reading {}: {error}", path.display()))
}

/// The controls `tests/pi/globals.js` builds, spelled as `pi.html` must spell them.
const CONTROLS: &[&str] = &[
    r#"id="global-auto-profile" data-global="auto_profile_switch""#,
    r#"id="global-flight-page" data-global="profile_flight_page" data-pages="" data-default="Flight""#,
    r#"id="global-space-page" data-global="profile_space_page" data-pages="Same as pilot seat" data-default="same""#,
    r#"id="global-crew-page" data-global="profile_crew_page" data-pages="Same as pilot seat" data-default="Ship""#,
    r#"id="global-gunner-page" data-global="profile_gunner_page" data-pages="Same as crew seat" data-default="Ship Weapons""#,
    r#"id="global-on-foot-page" data-global="profile_on_foot_page" data-pages="" data-default="On Foot""#,
    r#"id="global-eva-page" data-global="profile_eva_page" data-pages="Same as on foot" data-default="same""#,
    r#"id="global-mining-page" data-global="profile_mining_page" data-pages="" data-default="Mining""#,
    r#"id="global-salvage-page" data-global="profile_salvage_page" data-pages="" data-default="Salvage""#,
    r#"id="global-scanning-page" data-global="profile_scanning_page" data-pages="" data-default="Scanning""#,
    r#"id="global-submodes-crew" data-global="profile_submodes_from_crew" data-type="bool""#,
    r#"id="global-switch-delay" data-global="profile_switch_delay" data-type="number" min="0" max="5" step="0.1""#,
    r#"id="global-altitude-delay" data-global="profile_altitude_delay" data-type="number" min="0" max="10" step="0.1""#,
    r#"id="global-manual" data-global="profile_manual""#,
    r#"id="global-demo-mode" data-global="demo_mode""#,
    r#"<option value="" disabled selected id="global-demo-unknown">Telemetry unknown</option>"#,
    r#"id="global-manual-return-row" data-global-show-when="profile_manual=return""#,
    r#"id="global-manual-return" data-global="profile_manual_return" data-type="number" min="5" max="600" step="1""#,
    r#"id="global-decks" data-global="profile_decks_off" data-type="decks""#,
    r#"id="global-profiles-reset""#,
    r#"id="global-theme-source" data-global="theme_source""#,
    r#"id="global-theme-pinned-row" data-global-show-when="theme_source=pinned""#,
    r#"id="global-theme-pinned" data-global="theme_pinned""#,
    r#"id="global-theme-current""#,
    r#"id="global-theme-edit""#,
    r#"id="global-theme-custom-accent" data-theme-slot="accent""#,
    r#"id="global-theme-custom-bright" data-theme-slot="bright""#,
    r#"id="global-theme-custom-text" data-theme-slot="text""#,
    r#"id="global-theme-custom-value" data-theme-slot="value""#,
    r#"id="global-theme-custom-panel" data-theme-slot="panel""#,
    r#"id="global-theme-customize-hint""#,
    r#"id="global-theme-reset-one""#,
    r#"id="global-theme-reset-all""#,
    r#"type="password" id="global-passphrase" data-global="passphrase" data-type="passphrase" maxlength="200" autocomplete="new-password" autocapitalize="off" spellcheck="false" data-lpignore="true" data-1p-ignore placeholder="Passphrase hidden""#,
];

#[test]
fn the_globals_harness_models_controls_that_exist() {
    let html = read("pi.html");
    for control in CONTROLS {
        assert!(
            html.contains(control),
            "tests/pi/globals.js builds `{control}`, which pi.html does not spell that way"
        );
    }
}

/// The fixed `<select>`s `tests/pi/globals.js` builds, with the option values it gives each.
const OPTIONS: &[(&str, &[&str])] = &[
    ("global-auto-profile", &["true", "false"]),
    ("global-submodes-crew", &["true", "false"]),
    ("global-manual", &["stay", "return", "hold"]),
    ("global-demo-mode", &["off", "data", "deaths", ""]),
    (
        "global-theme-source",
        &["default", "auto", "pinned", "custom"],
    ),
    (
        "global-theme-pinned",
        &[
            "drake", "anvil", "greys", "cnou", "esperia", "misc", "banu", "gatac", "mirai",
            "origin", "aegis", "crusader", "rsi", "kruger", "argo",
        ],
    ),
    (
        "global-theme-edit",
        &[
            "default", "custom", "drake", "anvil", "greys", "cnou", "esperia", "misc", "banu",
            "gatac", "mirai", "origin", "aegis", "crusader", "rsi", "kruger", "argo",
        ],
    ),
];

#[test]
fn the_globals_harness_models_options_that_exist() {
    let html = read("pi.html");
    for (id, values) in OPTIONS {
        let start = html
            .find(&format!(r#"<select id="{id}""#))
            .unwrap_or_else(|| panic!("pi.html has no <select id=\"{id}\">"));
        let end = start
            + html[start..]
                .find("</select>")
                .unwrap_or_else(|| panic!("#{id} is not closed"));
        let found: Vec<&str> = html[start..end]
            .split(r#"<option value=""#)
            .skip(1)
            .filter_map(|option| option.split('"').next())
            .collect();
        assert_eq!(
            &found, values,
            "tests/pi/globals.js gives #{id} options that pi.html does not"
        );
    }
}

#[test]
fn the_profiles_panel_behaves() {
    let Ok(probe) = Command::new("node").arg("--version").output() else {
        eprintln!("SKIPPED: `node` is not on PATH, so tests/pi/globals.js did not run");
        return;
    };
    assert!(probe.status.success(), "`node --version` failed");

    let output = Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pi/globals.js"))
        .arg(property_inspector_dir())
        .output()
        .expect("running the Profiles panel harness");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the Profiles panel harness failed:\n{stdout}\n{stderr}"
    );
    print!("{stdout}");
}
