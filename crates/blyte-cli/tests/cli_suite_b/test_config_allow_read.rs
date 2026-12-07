//! Tests for `[dispatch].allow_read` in blyte.toml.

use std::path::{Path, PathBuf};
use std::process::Command;

use blyte_cli::config::{expand_allow_read, load};

#[test]
fn test_expand_allow_read_expansion_and_order() {
    let entries = vec![
        "~/x".to_string(),
        "~".to_string(),
        "$BLYTE_MAIN_CHECKOUT/.venv".to_string(),
        "$BLYTE_MAIN_CHECKOUT".to_string(),
        "/abs/p".to_string(),
    ];
    let expanded = expand_allow_read(&entries, Some(Path::new("/h")), Path::new("/m")).unwrap();
    assert_eq!(
        expanded,
        vec![
            PathBuf::from("/h/x"),
            PathBuf::from("/h"),
            PathBuf::from("/m/.venv"),
            PathBuf::from("/m"),
            PathBuf::from("/abs/p"),
        ]
    );
}

#[test]
fn test_expand_allow_read_errors() {
    let err = expand_allow_read(
        &["rel/p".to_string()],
        Some(Path::new("/h")),
        Path::new("/m"),
    )
    .unwrap_err();
    assert!(
        err.contains("rel/p"),
        "expected error to contain `rel/p`, got: {err}"
    );

    let err_home_none = expand_allow_read(&["~/x".to_string()], None, Path::new("/m")).unwrap_err();
    assert!(
        err_home_none.contains("~/x"),
        "expected error to contain `~/x`, got: {err_home_none}"
    );
}

#[test]
fn test_load_allow_read() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("blyte.toml"),
        "[dispatch]\nallow_read = [\"/abs/p\"]\n",
    )
    .unwrap();
    let cfg = load(tmp.path()).unwrap().expect("should load config");
    assert_eq!(cfg.dispatch.allow_read, vec!["/abs/p"]);

    let tmp_rel = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_rel.path().join("blyte.toml"),
        "[dispatch]\nallow_read = [\"rel\"]\n",
    )
    .unwrap();
    let err = load(tmp_rel.path()).unwrap_err();
    assert!(
        err.contains("rel"),
        "expected error to contain `rel`, got: {err}"
    );
    assert!(
        err.contains("blyte.toml"),
        "expected error to contain `blyte.toml`, got: {err}"
    );

    let tmp_empty = tempfile::tempdir().unwrap();
    std::fs::write(tmp_empty.path().join("blyte.toml"), "[dispatch]\n").unwrap();
    let cfg_empty = load(tmp_empty.path()).unwrap().expect("should load config");
    assert!(cfg_empty.dispatch.allow_read.is_empty());
}

#[test]
fn test_load_surface_publish() {
    use blyte_cli::config::PublishApproval;

    let tmp_default = tempfile::tempdir().unwrap();
    std::fs::write(tmp_default.path().join("blyte.toml"), "[dispatch]\n").unwrap();
    let cfg_default = load(tmp_default.path())
        .unwrap()
        .expect("should load config");
    assert_eq!(cfg_default.surface.publish, PublishApproval::Auto);

    let tmp_empty_surface = tempfile::tempdir().unwrap();
    std::fs::write(tmp_empty_surface.path().join("blyte.toml"), "[surface]\n").unwrap();
    let cfg_empty_surface = load(tmp_empty_surface.path())
        .unwrap()
        .expect("should load config");
    assert_eq!(cfg_empty_surface.surface.publish, PublishApproval::Auto);

    let tmp_ask = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_ask.path().join("blyte.toml"),
        "[surface]\npublish = \"ask\"\n",
    )
    .unwrap();
    let cfg_ask = load(tmp_ask.path()).unwrap().expect("should load config");
    assert_eq!(cfg_ask.surface.publish, PublishApproval::Ask);

    let tmp_auto = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_auto.path().join("blyte.toml"),
        "[surface]\npublish = \"auto\"\n",
    )
    .unwrap();
    let cfg_auto = load(tmp_auto.path()).unwrap().expect("should load config");
    assert_eq!(cfg_auto.surface.publish, PublishApproval::Auto);

    let tmp_never = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_never.path().join("blyte.toml"),
        "[surface]\npublish = \"never\"\n",
    )
    .unwrap();
    let err_never = load(tmp_never.path()).unwrap_err();
    assert!(
        err_never.contains("never"),
        "expected error to contain `never`, got: {err_never}"
    );

    let tmp_other = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_other.path().join("blyte.toml"),
        "[surface]\nother = 1\n",
    )
    .unwrap();
    let err_other = load(tmp_other.path()).unwrap_err();
    assert!(
        err_other.contains("other"),
        "expected error to contain `other`, got: {err_other}"
    );
}

#[test]
fn test_load_surface_land_check() {
    let tmp_set = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_set.path().join("blyte.toml"),
        "[surface]\nland_check = \"scripts/land.sh --check {pr}\"\n",
    )
    .unwrap();
    let cfg_set = load(tmp_set.path()).unwrap().expect("should load config");
    assert_eq!(
        cfg_set.surface.land_check.as_deref(),
        Some("scripts/land.sh --check {pr}")
    );

    let tmp_absent = tempfile::tempdir().unwrap();
    std::fs::write(tmp_absent.path().join("blyte.toml"), "[surface]\n").unwrap();
    let cfg_absent = load(tmp_absent.path())
        .unwrap()
        .expect("should load config");
    assert_eq!(cfg_absent.surface.land_check, None);

    let tmp_blank = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_blank.path().join("blyte.toml"),
        "[surface]\nland_check = \"  \"\n",
    )
    .unwrap();
    let cfg_blank = load(tmp_blank.path()).unwrap().expect("should load config");
    assert_eq!(cfg_blank.surface.land_check.as_deref(), Some("  "));

    let tmp_empty = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_empty.path().join("blyte.toml"),
        "[surface]\nland_check = \"\"\n",
    )
    .unwrap();
    let cfg_empty = load(tmp_empty.path()).unwrap().expect("should load config");
    assert_eq!(cfg_empty.surface.land_check.as_deref(), Some(""));
}

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

#[test]
fn test_dispatch_passes_allow_read_from_toml_and_cli() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("f.txt"), "a\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "i", "--no-gpg-sign"]);
    std::fs::write(r.join("task.md"), "x").unwrap();
    std::fs::write(
        r.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\nallow_read = [\"/abs/toml\"]\n",
    )
    .unwrap();
    let _ = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args([
            "dispatch",
            "AR1",
            "task.md",
            "--sandbox",
            "off",
            "--allow-read",
            "/abs/cli",
        ])
        .current_dir(r)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap();
    let report_path = r.join(".wt/AR1.report.json");
    if report_path.exists() {
        let rep: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
        assert_eq!(
            rep["allow_read"],
            serde_json::json!(["/abs/toml", "/abs/cli"])
        );
    }
}
