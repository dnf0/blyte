//! The lean session protocol: exact bytes in and out, robust to what the model's own shell state
//! (set -e, LC_ALL) and output look like.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use blyte_agent::fs::{Fs, SessionFs};
use blyte_agent::shell::{CancelHandle, LocalShell, Output, PersistentShell, Shell};

const T: Duration = Duration::from_secs(30);

fn setup() -> (tempfile::TempDir, PathBuf, PersistentShell) {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let p = PersistentShell::local(root.clone());
    (d, root, p)
}

#[test]
fn awkward_commands_and_large_outputs_are_exact() {
    let (_d, root, p) = setup();
    let cases = [
        (
            "printf '%s\\n' '__BLYTE_CMD_0_0__' \"a'b\" '$HOME' '`x`'",
            Output {
                stdout: "__BLYTE_CMD_0_0__\na'b\n$HOME\n`x`\n".into(),
                stderr: String::new(),
                exit_code: 0,
            },
        ),
        (
            "head -c 1000000 /dev/zero | tr '\\0' a",
            Output {
                stdout: "a".repeat(1_000_000),
                stderr: String::new(),
                exit_code: 0,
            },
        ),
        (
            "printf 'tail without newline'; printf 'err without newline' >&2",
            Output {
                stdout: "tail without newline".into(),
                stderr: "err without newline".into(),
                exit_code: 0,
            },
        ),
        (
            "cat <<'EOF'\nline one\n  indented $NOT_EXPANDED\nEOF",
            Output {
                stdout: "line one\n  indented $NOT_EXPANDED\n".into(),
                stderr: String::new(),
                exit_code: 0,
            },
        ),
        (
            "true",
            Output {
                stdout: String::new(),
                stderr: String::new(),
                exit_code: 0,
            },
        ),
    ];
    let (execs, users) = std::thread::scope(|s| {
        let exec_handle = s.spawn(|| {
            cases
                .iter()
                .map(|(cmd, _)| p.exec(cmd, &root, T).unwrap())
                .collect::<Vec<_>>()
        });
        let user_handle = s.spawn(|| {
            cases
                .iter()
                .map(|(cmd, _)| p.exec_user(cmd, &root, T).unwrap())
                .collect::<Vec<_>>()
        });
        (exec_handle.join().unwrap(), user_handle.join().unwrap())
    });
    for ((cmd, expected), (ex, us)) in cases.iter().zip(execs.into_iter().zip(users)) {
        assert_eq!(&ex, expected, "exec: {cmd}");
        assert_eq!(&us, expected, "exec_user: {cmd}");
    }
}

#[test]
fn the_models_set_e_does_not_break_the_session() {
    let (_d, root, p) = setup();
    p.exec_user("set -e", &root, T).unwrap();
    assert_eq!(
        p.exec_user("echo alive", &root, T).unwrap().stdout,
        "alive\n"
    );
    assert_eq!(
        p.exec_user("echo again", &root, T).unwrap().stdout,
        "again\n"
    );
}

#[test]
fn the_models_locale_is_restored_after_each_command() {
    let (_d, root, p) = setup();
    p.exec_user("export LC_ALL=POSIX", &root, T).unwrap();
    assert_eq!(
        p.exec_user("echo $LC_ALL", &root, T).unwrap().stdout,
        "POSIX\n"
    );
    p.exec_user("unset LC_ALL", &root, T).unwrap();
    assert_eq!(
        p.exec_user("echo ${LC_ALL-unset}", &root, T)
            .unwrap()
            .stdout,
        "unset\n"
    );
}

#[test]
fn container_style_writes_are_exact_for_awkward_content() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let cases = [
        "",
        "ends with newline\n",
        "no trailing newline",
        "__BLYTE_CONTENT_0__\nlooks like a delimiter\n",
        "two trailing newlines\n\n",
        "quotes ' \" ` $ \\ and ✓",
    ];
    std::thread::scope(|s| {
        for (chunk_idx, chunk) in cases.chunks(3).enumerate() {
            let root = &root;
            s.spawn(move || {
                let fs = SessionFs::local(root.clone());
                for (offset, content) in chunk.iter().enumerate() {
                    let i = chunk_idx * 3 + offset;
                    let path = root.join(format!("w{i}.txt"));
                    fs.write(&path, content).unwrap();
                    assert_eq!(
                        std::fs::read_to_string(&path).unwrap(),
                        *content,
                        "case {i}"
                    );
                    assert_eq!(fs.read(&path).unwrap(), *content, "case {i}");
                }
            });
        }
    });
}

#[test]
fn set_e_survives_failing_commands_and_preserves_option_state() {
    let (_d, root, p) = setup();
    assert_eq!(p.exec_user("set -e", &root, T).unwrap().exit_code, 0);

    let failing = p.exec_user("false", &root, T).unwrap();
    assert_eq!(failing.exit_code, 1);

    let flags = p.exec_user("printf '%s' \"$-\"", &root, T).unwrap();
    assert_eq!(flags.exit_code, 0);
    assert!(
        flags.stdout.contains('e'),
        "errexit should stay enabled after failing command: {:?}",
        flags.stdout
    );

    assert_eq!(p.exec_user("set +e", &root, T).unwrap().exit_code, 0);
    let flags_after = p.exec_user("printf '%s' \"$-\"", &root, T).unwrap();
    assert!(
        !flags_after.stdout.contains('e'),
        "set +e should disable errexit: {:?}",
        flags_after.stdout
    );
}

#[test]
fn nul_bytes_in_stdout_and_stderr_are_not_truncated() {
    let (_d, root, p) = setup();
    let out = p
        .exec_user("printf 'pre\\0post'; printf 'err1\\0err2' >&2", &root, T)
        .unwrap();
    assert_eq!(out.exit_code, 0);
    assert_eq!(out.stdout, "pre\0post");
    assert_eq!(out.stderr, "err1\0err2");
}

#[test]
fn per_command_temp_files_and_timeout_tmpdir_are_cleaned_up() {
    let (_d, root, p) = setup();
    let tmp_dir = PathBuf::from(
        p.exec_user("printf '%s' \"$__blyte_t\"", &root, T)
            .unwrap()
            .stdout,
    );
    assert!(tmp_dir.is_dir(), "expected session tmp dir at {tmp_dir:?}");

    for i in 0..3 {
        let out = p
            .exec_user(&format!("echo run-{i}; echo err-{i} >&2"), &root, T)
            .unwrap();
        assert_eq!(out.exit_code, 0);
    }

    let leftover: Vec<_> = std::fs::read_dir(&tmp_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(
        leftover.is_empty(),
        "per-command temp files were not removed: {leftover:?}"
    );

    let timed_out = p
        .exec_user("echo partial; sleep 10", &root, Duration::from_secs(1))
        .unwrap();
    assert_eq!(timed_out.exit_code, 124);
    assert_eq!(timed_out.stdout, "partial\n");
    assert!(
        !tmp_dir.exists(),
        "session tmp dir {tmp_dir:?} was not cleaned up on timeout"
    );
}

#[test]
fn persistent_shell_cancellation_kills_session_and_cleans_tmpdir() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let cancel = Arc::new(CancelHandle::new());
    let shell = Arc::new(PersistentShell::local(root.clone()).with_cancel(Arc::clone(&cancel)));

    let tmp_dir = PathBuf::from(
        shell
            .exec_user("printf '%s' \"$__blyte_t\"", &root, T)
            .unwrap()
            .stdout,
    );
    assert!(tmp_dir.is_dir());

    let cancel_thread = Arc::clone(&cancel);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        cancel_thread.cancel();
    });

    let start = Instant::now();
    let err = shell
        .exec_user("sleep 30", &root, Duration::from_secs(30))
        .unwrap_err();
    assert_eq!(err, "command cancelled");
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "cancellation took too long: {:?}",
        start.elapsed()
    );
    assert!(
        !tmp_dir.exists(),
        "session tmp dir {tmp_dir:?} was not cleaned up on cancel"
    );
}

#[test]
fn local_shell_handles_non_utf8_stdout_and_stderr_without_truncating() {
    let d = tempfile::tempdir().unwrap();
    let out = LocalShell
        .exec(
            "printf 'head\\377\\376tail\\n'; printf 'ehead\\200etail\\n' >&2",
            d.path(),
            T,
        )
        .unwrap();
    assert_eq!(out.exit_code, 0);
    assert!(out.stdout.starts_with("head"), "{:?}", out.stdout);
    assert!(out.stdout.ends_with("tail\n"), "{:?}", out.stdout);
    assert!(out.stdout.contains('\u{FFFD}'), "{:?}", out.stdout);
    assert!(out.stderr.starts_with("ehead"), "{:?}", out.stderr);
    assert!(out.stderr.ends_with("etail\n"), "{:?}", out.stderr);
    assert!(out.stderr.contains('\u{FFFD}'), "{:?}", out.stderr);

    let large = LocalShell
        .exec(
            "python3 -c 'import sys; sys.stdout.buffer.write(b\"\\xff\" * 200000 + b\"END\")'",
            d.path(),
            T,
        )
        .unwrap();
    assert_eq!(large.exit_code, 0, "stderr: {}", large.stderr);
    assert!(
        large.stdout.ends_with("END"),
        "tail lost on large non-UTF-8 output"
    );
}
