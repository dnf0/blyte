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
fn waiting_surfaces_filters_and_orders() {
    let harness = r#"
const assert = require("node:assert");

const input = [
  null,
  undefined,
  "not-an-object",
  42,
  ["array"],
  { name: "self-approval", state: "approval", current: true },
  { name: "self-replied", state: "replied", current: true },
  { name: "idle-one", state: "idle", current: false },
  { name: "working-one", state: "working", current: false },
  { name: "unknown-state", state: "other", current: false },
  { name: "b", state: "replied", current: false },
  { name: "c", state: "approval", current: false },
  { name: "a", state: "replied", current: false },
];

const result = waitingSurfaces(input);
assert.deepStrictEqual(
  result.map(s => s.name),
  ["c", "a", "b"]
);
assert.deepStrictEqual(waitingSurfaces(null), []);
assert.deepStrictEqual(waitingSurfaces(undefined), []);
"#;
    run_surface_script(harness);
}

#[test]
fn format_waiting_alert_empty_single_and_multiple() {
    let harness = r#"
const assert = require("node:assert");

assert.strictEqual(formatWaitingAlert([]), "");
assert.strictEqual(
  formatWaitingAlert([{ name: "alpha", state: "approval" }]),
  "alpha needs your approval"
);
assert.strictEqual(
  formatWaitingAlert([{ name: "alpha", state: "replied" }]),
  "alpha replied"
);
assert.strictEqual(
  formatWaitingAlert([
    { name: "alpha", state: "approval" },
    { name: "notes", state: "replied" },
  ]),
  "2 waiting: alpha (approval), notes (replied)"
);
assert.strictEqual(
  formatWaitingAlert([{ name: "other", state: "working" }]),
  ""
);
"#;
    run_surface_script(harness);
}

#[test]
fn waiting_alert_target_handles_single_missing_and_multiple() {
    let harness = r#"
const assert = require("node:assert");

assert.strictEqual(
  waitingAlertTarget([
    { name: "alpha", state: "approval", url: "http://127.0.0.1:1/#token=x" },
  ]),
  "http://127.0.0.1:1/#token=x"
);
assert.strictEqual(
  waitingAlertTarget([
    { name: "alpha", state: "approval", url: null },
  ]),
  null
);
assert.strictEqual(
  waitingAlertTarget([
    { name: "alpha", state: "approval", url: "" },
  ]),
  null
);
assert.strictEqual(
  waitingAlertTarget([
    { name: "alpha", state: "approval", url: "http://127.0.0.1:1/#token=x" },
    { name: "notes", state: "replied", url: "http://127.0.0.1:2/#token=y" },
  ]),
  null
);
assert.strictEqual(waitingAlertTarget([]), null);
"#;
    run_surface_script(harness);
}

#[test]
fn update_switcher_waiting_alert_and_click_behavior() {
    let harness = r#"
const assert = require("node:assert");

updateSwitcherWaitingAlert([{ name: "alpha", state: "approval", current: false, url: "http://127.0.0.1:1/#token=x" }]);

const alertEl = {
  id: "surface-waiting-alert",
  textContent: "",
  title: "",
  hidden: true,
};
const switcherBtn = {
  id: "surface-switcher",
  attrs: {},
  setAttribute(k, v) { this.attrs[k] = String(v); },
  getAttribute(k) { return this.attrs[k]; },
};
const switcherList = {
  id: "surface-switcher-list",
  innerHTML: "",
  hidden: true,
};

global.document = {
  getElementById(id) {
    if (id === "surface-waiting-alert") return alertEl;
    if (id === "surface-switcher") return switcherBtn;
    if (id === "surface-switcher-list") return switcherList;
    return null;
  },
};

updateSwitcherWaitingAlert([
  { name: "alpha", state: "approval", current: false, url: "http://127.0.0.1:1/#token=x" },
]);
assert.strictEqual(alertEl.textContent, "alpha needs your approval");
assert.strictEqual(alertEl.title, "alpha needs your approval");
assert.strictEqual(alertEl.hidden, false);

let assignedUrl = null;
global.window = {
  location: {
    assign(url) { assignedUrl = url; },
  },
};
handleWaitingAlertClick();
assert.strictEqual(assignedUrl, "http://127.0.0.1:1/#token=x");
assert.strictEqual(switcherList.hidden, true);

assignedUrl = null;
global.fetch = () => new Promise(() => {});
updateSwitcherWaitingAlert([
  { name: "alpha", state: "approval", current: false, url: null },
]);
handleWaitingAlertClick();
assert.strictEqual(assignedUrl, null);
assert.strictEqual(switcherList.hidden, false);
assert.strictEqual(switcherBtn.getAttribute("aria-expanded"), "true");
closeSurfaceSwitcher();
assert.strictEqual(switcherList.hidden, true);

updateSwitcherWaitingAlert([
  { name: "self", state: "approval", current: true, url: "http://127.0.0.1:9/#token=z" },
]);
assert.strictEqual(alertEl.hidden, true);
assert.strictEqual(alertEl.textContent, "");
assert.strictEqual(alertEl.title, "");
"#;
    run_surface_script(harness);
}

#[test]
fn page_html_places_waiting_alert_immediately_after_switcher_button() {
    let html = load_surface_html();
    let switcher_start = html
        .find(r#"<button id="surface-switcher""#)
        .expect("surface page must contain #surface-switcher button");
    let after_switcher = &html[switcher_start..];
    let switcher_close_offset = after_switcher
        .find("</button>")
        .expect("#surface-switcher button must have a closing tag");
    let after_close = after_switcher[switcher_close_offset + "</button>".len()..].trim_start();
    assert!(
        after_close.starts_with(
            r#"<button id="surface-waiting-alert" class="surface-waiting-alert" type="button" hidden></button>"#
        ),
        "expected #surface-waiting-alert button immediately after #surface-switcher closing tag, found: {:?}",
        &after_close[..after_close.len().min(120)]
    );
}
