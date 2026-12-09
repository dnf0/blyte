fn load_surface_html() -> String {
    blyte_cli::serve::surface_page_html().to_string()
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
fn top_bar_omits_duplicate_waiting_alert_pill_and_keeps_switcher_dot() {
    let html = load_surface_html();
    assert!(
        !html.contains(r#"id="surface-waiting-alert""#),
        "duplicate #surface-waiting-alert pill must be removed from top bar"
    );
    assert!(
        !html.contains(".surface-waiting-alert {"),
        "removed .surface-waiting-alert CSS must not remain"
    );
    assert!(
        html.contains(r#"id="surface-switcher-dot""#),
        "#surface-switcher-dot must remain inside #surface-switcher"
    );
}

#[test]
fn switcher_waiting_dot_reflects_other_waiting_surfaces() {
    let harness = r#"
const assert = require("node:assert");

const dotEl = {
  id: "surface-switcher-dot",
  attrs: {},
  hidden: true,
  setAttribute(k, v) { this.attrs[k] = String(v); },
  getAttribute(k) { return this.attrs[k]; },
};

global.document = {
  getElementById(id) {
    if (id === "surface-switcher-dot") return dotEl;
    return null;
  },
};

updateSwitcherWaitingDot([
  { id: "self", name: "self", state: "replied", current: true },
  { id: "other", name: "other", state: "idle", current: false },
]);
assert.strictEqual(dotEl.hidden, true);
assert.strictEqual(dotEl.getAttribute("data-attention-count"), "0");

updateSwitcherWaitingDot([
  { id: "self", name: "self", state: "idle", current: true },
  { id: "alpha", name: "alpha", state: "approval", current: false },
  { id: "beta", name: "beta", state: "replied", current: false },
]);
assert.strictEqual(dotEl.hidden, false);
assert.strictEqual(dotEl.getAttribute("data-attention-count"), "2");
"#;
    run_surface_script(harness);
}
