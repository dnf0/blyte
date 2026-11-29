fn load_surface_html() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/assets/surface/index.html");
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("failed to read {path}: {e}"))
}

fn extract_inline_script(html: &str) -> &str {
    let start = html
        .find("<script>")
        .expect("surface page must contain <script>")
        + "<script>".len();
    let end = html[start..]
        .find("</script>")
        .expect("surface page must contain </script>")
        + start;
    &html[start..end]
}

fn run_surface_script(harness: &str) {
    let html = load_surface_html();
    let script = extract_inline_script(&html);
    let combined = format!("{script}\n{harness}\n");
    use std::io::Write;
    let mut child = std::process::Command::new("node")
        .arg("-")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("node must be available to run surface script tests");
    let mut stdin = child.stdin.take().expect("node stdin");
    let writer = std::thread::spawn(move || stdin.write_all(combined.as_bytes()));
    let output = child.wait_with_output().expect("wait for node");
    writer
        .join()
        .expect("stdin writer thread")
        .expect("write the script to node");
    assert!(
        output.status.success(),
        "node test failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn page_defines_state_badge_label_and_runs_working_strings() {
    let html = load_surface_html();
    assert!(
        html.contains("function stateBadgeLabel"),
        "surface page must define stateBadgeLabel"
    );
    assert!(
        html.contains("run working"),
        "surface page must contain 'run working'"
    );
    assert!(
        html.contains("runs working"),
        "surface page must contain 'runs working'"
    );
}

#[test]
fn state_badge_label_and_header_indicator_reflect_running_runs() {
    let harness = r#"
const assert = require("node:assert");

assert.strictEqual(stateBadgeLabel("idle", 0), "");
assert.strictEqual(stateBadgeLabel("idle", 1), "1 run working");
assert.strictEqual(stateBadgeLabel("idle", 2), "2 runs working");
assert.strictEqual(stateBadgeLabel("idle", 5), "5 runs working");
assert.strictEqual(stateBadgeLabel("working", 0), "working");
assert.strictEqual(stateBadgeLabel("working", 2), "working");
assert.strictEqual(stateBadgeLabel("approval", 2), "");
assert.strictEqual(stateBadgeLabel("replied", 2), "");

const workingEl = {
  id: "working-indicator",
  className: "working-pill",
  textContent: "working",
  hidden: true,
};
const sendBtn = {
  id: "conversation-send",
  textContent: "Send",
};
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) {
    if (id === "working-indicator") return workingEl;
    if (id === "conversation-send") return sendBtn;
    return null;
  },
};

sessionBusy = false;
waitingReplyUnseen = false;
pendingApprovalFromSession = false;
liveRuns = { generated_at: 1, repo: "demo", running: [], runs: [], skipped: [] };
updateWorkingState();
assert.strictEqual(workingEl.hidden, true);
assert.strictEqual(workingEl.className, "working-pill");

liveRuns = { generated_at: 2, repo: "demo", running: [{ id: "R1" }], runs: [], skipped: [] };
updateWorkingState();
assert.strictEqual(workingEl.hidden, false);
assert.strictEqual(workingEl.textContent, "1 run working");
assert.strictEqual(workingEl.className, "working-pill");

liveRuns = { generated_at: 3, repo: "demo", running: [{ id: "R1" }, { id: "R2" }], runs: [], skipped: [] };
updateWorkingState();
assert.strictEqual(workingEl.hidden, false);
assert.strictEqual(workingEl.textContent, "2 runs working");
assert.strictEqual(workingEl.className, "working-pill");

sessionBusy = true;
updateWorkingState();
assert.strictEqual(workingEl.hidden, false);
assert.strictEqual(workingEl.textContent, "working");

sessionBusy = false;
liveRuns = { generated_at: 4, repo: "demo", running: [], runs: [], skipped: [] };
updateWorkingState();
assert.strictEqual(workingEl.hidden, true);
"#;
    run_surface_script(harness);
}
