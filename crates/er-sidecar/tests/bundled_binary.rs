//! Verifies the bundled sidecar binary that scripts/fetch_easytier.sh installs.
//!
//! The test skips itself when the binary is absent so a fresh checkout does not
//! fail; the packaging step (`scripts/fetch_easytier.sh`) is what puts it there.

use er_sidecar::{locate_binary, SidecarConfig, SidecarError};
use std::path::{Path, PathBuf};

fn bundle_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../bundle/sidecar")
        .canonicalize()
        .unwrap_or_else(|_| PathBuf::from("bundle/sidecar"))
}

#[test]
fn bundled_core_reports_its_version() {
    let dir = bundle_path();
    let binary = dir.join(if cfg!(windows) { "easytier-core.exe" } else { "easytier-core" });
    if !binary.exists() {
        eprintln!(
            "skipping: {} not present; run scripts/fetch_easytier.sh to bundle it",
            binary.display()
        );
        return;
    }
    let output = std::process::Command::new(&binary)
        .arg("--version")
        .output()
        .expect("run the bundled core");
    assert!(output.status.success(), "binary exited with {:?}", output.status);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        text.to_lowercase().contains("easytier"),
        "unexpected version output: {text}"
    );
}

#[test]
fn discovery_finds_the_bundled_core_when_pointed_at_it() {
    let dir = bundle_path();
    let binary = dir.join(if cfg!(windows) { "easytier-core.exe" } else { "easytier-core" });
    if !binary.exists() {
        eprintln!("skipping: bundled core not present");
        return;
    }
    let found = locate_binary(Some(&binary)).expect("explicit path is honoured");
    assert_eq!(found, binary);
}

#[test]
fn arguments_are_accepted_by_the_real_binary() {
    let dir = bundle_path();
    let binary = dir.join(if cfg!(windows) { "easytier-core.exe" } else { "easytier-core" });
    if !binary.exists() {
        eprintln!("skipping: bundled core not present");
        return;
    }
    // `--help` parses the whole option set, so this proves our argv names exist
    // in the version we ship. It never joins a network.
    let config = SidecarConfig {
        network_secret: "bundled-check-secret".into(),
        ..Default::default()
    };
    config.validate().expect("config is valid");
    let args = config.arguments();
    let mut command = std::process::Command::new(&binary);
    command.arg("--help");
    let help = command.output().expect("run --help");
    let help_text = format!(
        "{}{}",
        String::from_utf8_lossy(&help.stdout),
        String::from_utf8_lossy(&help.stderr)
    );
    for flag in ["--network-name", "--network-secret", "--listeners", "--rpc-portal"] {
        assert!(args.iter().any(|a| a == flag), "argv is missing {flag}");
        assert!(help_text.contains(flag), "the shipped binary does not know {flag}");
    }
}

#[test]
fn a_missing_binary_is_a_typed_error() {
    let err = locate_binary(Some(Path::new("/definitely/not/here/easytier-core"))).unwrap_err();
    assert!(matches!(err, SidecarError::BinaryNotFound(_)));
}
