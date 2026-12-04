use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use blyte_agent::shell::HARNESS_ENV;

const WAIT: Duration = Duration::from_secs(30);

struct ChildGuard(Option<Child>);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn blyte_command() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    for &name in HARNESS_ENV {
        cmd.env_remove(name);
    }
    cmd
}

fn isolated_blyte(home: &Path, cwd: &Path) -> Command {
    let mut cmd = blyte_command();
    cmd.current_dir(cwd)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("BLYTE_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_USAGE_LOG", "off");
    cmd
}

fn init_git_repo(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "--no-gpg-sign", "-q", "-m", "init"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
}

fn listed_surface_names(home: &Path, cwd: &Path) -> Vec<String> {
    let out = isolated_blyte(home, cwd)
        .args(["surfaces", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "blyte surfaces --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    val.as_array()
        .unwrap()
        .iter()
        .filter_map(|entry| {
            entry
                .get("name")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .collect()
}

#[test]
fn terminal_flag_exits_zero_and_prints_surface_address() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo");
    init_git_repo(&repo);
    let home = tempfile::tempdir().unwrap();

    let mut child = isolated_blyte(home.path(), &repo)
        .arg("--terminal")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"/exit\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(
        output.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("http://127.0.0.1:") && stdout.contains("#token="),
        "expected surface address in stdout, got: {stdout}"
    );
}

#[test]
fn terminal_surface_is_listed_while_running_and_removed_after_exit() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo");
    init_git_repo(&repo);
    let home = tempfile::tempdir().unwrap();

    let mut child = isolated_blyte(home.path(), &repo)
        .args(["--terminal", "--name", "t1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut guard = ChildGuard(Some(child));

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });

    let (tx, rx) = mpsc::channel::<String>();
    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let deadline = Instant::now() + WAIT;
    let mut seen_address = false;
    let mut seen_stdout = Vec::new();
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(line) => {
                if line.contains("http://127.0.0.1:") && line.contains("#token=") {
                    seen_address = true;
                }
                seen_stdout.push(line);
                if seen_address {
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    assert!(
        seen_address,
        "surface never printed its address; stdout: {seen_stdout:?}"
    );

    let list_deadline = Instant::now() + WAIT;
    let mut listed = false;
    while Instant::now() < list_deadline {
        if listed_surface_names(home.path(), &repo)
            .iter()
            .any(|name| name == "t1")
        {
            listed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        listed,
        "expected blyte surfaces --json to list t1, got: {:?}",
        listed_surface_names(home.path(), &repo)
    );

    stdin.write_all(b"/exit\n").unwrap();
    stdin.flush().unwrap();
    drop(stdin);

    let status = guard.0.take().unwrap().wait().unwrap();
    let _ = stdout_handle.join();
    let stderr_text = stderr_handle.join().unwrap_or_default();
    assert!(
        status.success(),
        "expected exit 0 after /exit, got {status:?}; stderr: {stderr_text}"
    );

    let names_after = listed_surface_names(home.path(), &repo);
    assert!(
        !names_after.iter().any(|name| name == "t1"),
        "expected t1 to be removed after exit, got: {names_after:?}"
    );
}

#[test]
fn terminal_with_open_in_exits_two() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo");
    init_git_repo(&repo);
    let home = tempfile::tempdir().unwrap();

    let output = isolated_blyte(home.path(), &repo)
        .args(["--terminal", "--open-in", "browser"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("--open-in cannot be used with --terminal"),
        "expected conflict error, got: {stderr}"
    );
}

#[test]
fn terminal_accepts_port_and_days() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo");
    init_git_repo(&repo);
    let home = tempfile::tempdir().unwrap();

    let mut child = isolated_blyte(home.path(), &repo)
        .args(["--terminal", "--port", "0", "--days", "3"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"/exit\n").unwrap();
    let output = child.wait_with_output().unwrap();

    assert!(
        output.status.success(),
        "expected exit 0, stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
