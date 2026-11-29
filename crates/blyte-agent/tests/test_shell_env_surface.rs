use std::ffi::OsStr;
use std::process::Command;

use blyte_agent::shell::{scrub_harness, KEPT_BLYTE_ENV};

#[test]
fn kept_blyte_env_lists_session_and_surface_vars() {
    assert_eq!(
        KEPT_BLYTE_ENV,
        &["BLYTE_SESSION", "BLYTE_SURFACE_ID", "BLYTE_SURFACE_NAME"]
    );
}

#[test]
fn scrub_harness_keeps_surface_vars_and_removes_other_blyte_vars() {
    let prev_id = std::env::var_os("BLYTE_SURFACE_ID");
    let prev_name = std::env::var_os("BLYTE_SURFACE_NAME");
    let prev_other = std::env::var_os("BLYTE_OTHER_THING");

    std::env::set_var("BLYTE_SURFACE_ID", "s1");
    std::env::set_var("BLYTE_SURFACE_NAME", "alpha");
    std::env::set_var("BLYTE_OTHER_THING", "secret");

    let mut cmd = Command::new("true");
    scrub_harness(&mut cmd);

    let envs: Vec<_> = cmd
        .get_envs()
        .map(|(k, v)| (k.to_os_string(), v.map(|val| val.to_os_string())))
        .collect();

    match prev_id {
        Some(v) => std::env::set_var("BLYTE_SURFACE_ID", v),
        None => std::env::remove_var("BLYTE_SURFACE_ID"),
    }
    match prev_name {
        Some(v) => std::env::set_var("BLYTE_SURFACE_NAME", v),
        None => std::env::remove_var("BLYTE_SURFACE_NAME"),
    }
    match prev_other {
        Some(v) => std::env::set_var("BLYTE_OTHER_THING", v),
        None => std::env::remove_var("BLYTE_OTHER_THING"),
    }

    assert!(
        envs.iter()
            .any(|(k, v)| k == OsStr::new("BLYTE_OTHER_THING") && v.is_none()),
        "expected BLYTE_OTHER_THING to be explicitly removed: {envs:?}"
    );
    assert!(
        !envs
            .iter()
            .any(|(k, _)| k == OsStr::new("BLYTE_SURFACE_ID")),
        "expected BLYTE_SURFACE_ID not to be removed: {envs:?}"
    );
    assert!(
        !envs
            .iter()
            .any(|(k, _)| k == OsStr::new("BLYTE_SURFACE_NAME")),
        "expected BLYTE_SURFACE_NAME not to be removed: {envs:?}"
    );
}
