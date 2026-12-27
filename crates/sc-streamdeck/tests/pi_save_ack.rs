use std::path::{Path, PathBuf};
use std::process::Command;

fn property_inspector_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(sc_streamdeck::BUNDLE_DIR)
        .join("propertyinspector")
}

#[test]
fn save_acknowledgements_are_bound_to_their_save() {
    let Ok(probe) = Command::new("node").arg("--version").output() else {
        eprintln!("SKIPPED: `node` is not on PATH, so tests/pi/save_ack.js did not run");
        return;
    };
    assert!(probe.status.success(), "`node --version` failed");

    let harness = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pi/save_ack.js");
    let output = Command::new("node")
        .arg(harness)
        .arg(property_inspector_dir())
        .output()
        .expect("running the save-ack harness");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the save-ack harness failed:\n{stdout}\n{stderr}"
    );
    print!("{stdout}");
}
