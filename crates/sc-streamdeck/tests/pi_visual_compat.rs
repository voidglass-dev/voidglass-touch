use std::path::{Path, PathBuf};
use std::process::Command;

fn property_inspector_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(sc_streamdeck::BUNDLE_DIR)
        .join("propertyinspector")
}

#[test]
fn visual_options_match_the_reading() {
    let Ok(probe) = Command::new("node").arg("--version").output() else {
        eprintln!("SKIPPED: `node` is not on PATH, so tests/pi/visual_compat.js did not run");
        return;
    };
    assert!(probe.status.success(), "`node --version` failed");

    let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pi/visual_compat.js");
    let output = Command::new("node")
        .arg(harness)
        .arg(property_inspector_dir())
        .output()
        .expect("running the visual-compat harness");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the visual-compat harness failed:\n{stdout}\n{stderr}"
    );
    print!("{stdout}");
}

#[test]
fn the_availability_list_matches_the_catalog() {
    // pi.js keeps fraction visuals for Availability fields by id; if the
    // catalog gains or loses one, the inspector list must follow.
    let js = std::fs::read_to_string(property_inspector_dir().join("pi.js"))
        .expect("reading pi.js");
    let start = js.find("const AVAILABILITY_FIELDS").expect("list present");
    let block = &js[start..js[start..].find("]);").expect("list ends") + start];
    let mut listed: Vec<&str> = block
        .split('\'')
        .filter(|part| part.starts_with("ifcs_"))
        .collect();
    listed.sort_unstable();
    let mut actual: Vec<&str> = sc_field_catalog::FIELDS
        .iter()
        .filter(|def| matches!(def.shape, sc_field_catalog::Shape::Availability))
        .map(|def| def.id)
        .collect();
    actual.sort_unstable();
    assert_eq!(listed, actual);
    let html = std::fs::read_to_string(property_inspector_dir().join("pi.html"))
        .expect("reading pi.html");
    assert!(html.contains("id=\"gauge-visual-hint\""), "fallback note element");
}
