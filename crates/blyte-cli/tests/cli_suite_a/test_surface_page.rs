fn load_surface_html() -> String {
    blyte_cli::serve::surface_page_html().to_string()
}

#[test]
fn page_links_the_blyte_symbol_as_its_tab_icon() {
    let html = load_surface_html();
    assert!(
        html.contains("<link rel=\"icon\" type=\"image/svg+xml\" href=\"/favicon.svg\">"),
        "surface page must link /favicon.svg as its icon"
    );
}

#[test]
fn page_has_its_parts() {
    let html = load_surface_html();
    for id in [
        "conversation",
        "conversation-form",
        "model-select",
        "effort-select",
        "running-pill",
        "inspector-toggle",
        "map-pane",
        "tab-map",
        "map-view-switch",
        "queue",
        "map",
        "report-reader",
        "attached-reports",
        "lost-server",
        "missing-token",
        "active-requests-strip",
        "requests",
    ] {
        let needle = format!("id=\"{id}\"");
        assert!(
            html.contains(&needle),
            "surface page must contain element with {needle}"
        );
    }
    assert!(
        !html.contains("id=\"review-pill\""),
        "duplicate #review-pill must be removed from top bar"
    );
    assert!(
        !html.contains("id=\"surface-waiting-alert\""),
        "duplicate #surface-waiting-alert pill must be removed from top bar"
    );
    assert!(
        !html.contains("id=\"wip\""),
        "obsolete #wip pill must be removed from top bar"
    );
    assert!(
        !html.contains("id=\"waiting\""),
        "obsolete #waiting pill must be removed from top bar"
    );
    assert!(
        !html.contains("id=\"map-tab-requests\""),
        "standalone Requests tab button must be removed from #map-tabs"
    );
}

#[test]
fn page_calls_every_route() {
    let html = load_surface_html();
    for route in [
        "/api/session",
        "/api/session/events",
        "/api/session/stream",
        "/api/session/messages",
        "/api/session/queue/",
        "/api/shell",
        "/api/session/approvals/",
        "/api/models",
        "/api/session/model",
        "/api/session/effort",
        "/api/runs",
        "/decision",
        "/diff",
        "/api/map",
        "/api/requests",
        "/push",
        "/pull-request",
    ] {
        assert!(html.contains(route), "surface page must call route {route}");
    }
}

#[test]
fn page_handles_every_entry_kind() {
    let html = load_surface_html();
    for kind in [
        "user_message",
        "peer_message",
        "turn",
        "tool_started",
        "tool_finished",
        "retry",
        "error",
        "idle",
        "model_changed",
        "effort_changed",
        "decision",
        "approval_requested",
        "approval_answered",
        "shell_command",
        "queued_cancelled",
    ] {
        let double_quoted = format!("\"{kind}\"");
        let single_quoted = format!("'{kind}'");
        assert!(
            html.contains(&double_quoted) || html.contains(&single_quoted),
            "surface page must handle entry kind {kind} as a quoted string"
        );
    }
    assert!(
        html.contains("unknown entry kind"),
        "surface page must handle unknown entry kinds explicitly"
    );
}

#[test]
fn mock_only_parts_are_gone() {
    let html = load_surface_html();
    for forbidden in [
        "/api/replay",
        "guide-close",
        "checkin-skip",
        "Save record",
        "Next arrival",
    ] {
        assert!(
            !html.contains(forbidden),
            "surface page must not contain mock-only string {forbidden}"
        );
    }
}

#[test]
fn no_external_resources() {
    let html = load_surface_html();
    let lower = html.to_ascii_lowercase();
    for attr in [
        "src=\"http://",
        "src='http://",
        "src=\"https://",
        "src='https://",
        "href=\"http://",
        "href='http://",
        "href=\"https://",
        "href='https://",
    ] {
        assert!(
            !lower.contains(attr),
            "surface page must not reference external resources via {attr}"
        );
    }
    assert!(
        !lower.contains("@import"),
        "surface page must not use @import"
    );
    for forbidden in ["window.prompt(", "alert(", "confirm("] {
        assert!(
            !html.contains(forbidden),
            "surface page must not call {forbidden}"
        );
    }
}

#[test]
fn no_raw_html_from_the_server() {
    let html = load_surface_html();
    assert!(
        html.contains("function escapeHtml"),
        "surface page must define function escapeHtml"
    );
    let start = html
        .find("function renderTurn(")
        .expect("surface page must define function renderTurn");
    let rest = &html[start..];
    let end = rest[1..]
        .find("\n    function ")
        .map(|i| i + 1)
        .unwrap_or(rest.len());
    let render_turn_body = &rest[..end];
    assert!(
        render_turn_body.contains("renderReportMarkdown("),
        "renderTurn must call renderReportMarkdown("
    );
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
    // The script goes in on stdin: as an argument it is longer than Linux allows for one argument.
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
fn blyte_tool_formatting_and_wait_exit_2_behaviour() {
    let harness = r#"
const assert = require("assert");

assert.strictEqual(
  formatToolInput('{"args":["wait","--any","IS1"]}', "blyte"),
  "blyte wait --any IS1"
);
assert.strictEqual(
  formatToolInput({ args: ["wait", "--any", "IS1"] }, "blyte"),
  "blyte wait --any IS1"
);
assert.strictEqual(
  formatToolInput('{"args":["dispatch","T1","task.md"],"background":true}', "blyte"),
  "blyte dispatch T1 task.md (background)"
);
assert.strictEqual(
  formatToolInput('{"args":["dispatch","T1","task.md"],"background":false}', "blyte"),
  "blyte dispatch T1 task.md"
);
assert.strictEqual(
  formatToolInput('{"args":["dispatch","T1","task.md"]}', "blyte"),
  "blyte dispatch T1 task.md"
);
assert.strictEqual(
  formatToolInput('{"args":["dispatch","T1","my task.md",""]}', "blyte"),
  'blyte dispatch T1 "my task.md" ""'
);
assert.strictEqual(
  formatToolInput("blyte wait --any IS1", "blyte"),
  "blyte wait --any IS1"
);
assert.strictEqual(
  formatToolInput('{"args":["wait","--any","IS1"]}', "bash"),
  '{"args":["wait","--any","IS1"]}'
);

const ts = "2026-01-01T00:00:00Z";

const renderedWaitExit2 = renderEntry(
  { seq: 1, ts, kind: "tool_started", name: "blyte", input: '{"args":["wait","--any","IS1"]}' },
  { matchedFinish: { seq: 2, ts, kind: "tool_finished", name: "blyte", summary: "exit 2", is_error: true } }
);
assert.ok(renderedWaitExit2.includes('<span class="tool-input-first">blyte wait --any IS1</span>'), renderedWaitExit2);
assert.ok(renderedWaitExit2.includes('<pre class="tool-input-full">blyte wait --any IS1</pre>'), renderedWaitExit2);
assert.ok(renderedWaitExit2.includes('<span class="tool-status tool-waiting">still waiting</span>'), renderedWaitExit2);
assert.ok(!renderedWaitExit2.includes("tool-error"), renderedWaitExit2);
assert.ok(!renderedWaitExit2.includes("exit 2"), renderedWaitExit2);

const renderedWaitStillWaiting = renderEntry(
  { seq: 3, ts, kind: "tool_started", name: "blyte", input: "blyte wait --any IS1" },
  { matchedFinish: { seq: 4, ts, kind: "tool_finished", name: "blyte", summary: "still waiting", is_error: false } }
);
assert.ok(renderedWaitStillWaiting.includes('<span class="tool-status tool-waiting">still waiting</span>'), renderedWaitStillWaiting);
assert.ok(!renderedWaitStillWaiting.includes("tool-error"), renderedWaitStillWaiting);

const renderedWaitExit1 = renderEntry(
  { seq: 5, ts, kind: "tool_started", name: "blyte", input: '{"args":["wait","--any","IS1"]}' },
  { matchedFinish: { seq: 6, ts, kind: "tool_finished", name: "blyte", summary: "exit 1", is_error: true } }
);
assert.ok(renderedWaitExit1.includes('<span class="tool-status tool-error">exit 1</span>'), renderedWaitExit1);

const renderedStatusExit2 = renderEntry(
  { seq: 7, ts, kind: "tool_started", name: "blyte", input: '{"args":["status","IS1"]}' },
  { matchedFinish: { seq: 8, ts, kind: "tool_finished", name: "blyte", summary: "exit 2", is_error: true } }
);
assert.ok(renderedStatusExit2.includes('<span class="tool-input-first">blyte status IS1</span>'), renderedStatusExit2);
assert.ok(renderedStatusExit2.includes('<span class="tool-status tool-error">exit 2</span>'), renderedStatusExit2);

const renderedBashExit2 = renderEntry(
  { seq: 9, ts, kind: "tool_started", name: "bash", input: "blyte wait --any IS1" },
  { matchedFinish: { seq: 10, ts, kind: "tool_finished", name: "bash", summary: "exit 2", is_error: true } }
);
assert.ok(renderedBashExit2.includes('<span class="tool-status tool-error">exit 2</span>'), renderedBashExit2);

const renderedBgDispatch = renderEntry(
  { seq: 11, ts, kind: "tool_started", name: "blyte", input: '{"args":["dispatch","T1","task.md"],"background":true}' },
  { matchedFinish: { seq: 12, ts, kind: "tool_finished", name: "blyte", summary: "started T1 in the background", is_error: false } }
);
assert.ok(renderedBgDispatch.includes('<span class="tool-input-first">blyte dispatch T1 task.md (background)</span>'), renderedBgDispatch);
assert.ok(renderedBgDispatch.includes('<pre class="tool-input-full">blyte dispatch T1 task.md (background)</pre>'), renderedBgDispatch);
assert.ok(renderedBgDispatch.includes('<span class="tool-status tool-done">started T1 in the background</span>'), renderedBgDispatch);

function makeNode(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const statusMatch = html.match(/<span class="([^"]*tool-status[^"]*)">([^<]*)<\/span>/);
  const statusEl = statusMatch ? { className: statusMatch[1], textContent: statusMatch[2] } : null;
  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    statusEl,
    hasAttribute(name) { return name === "data-seq" && this.seq !== null; },
    getAttribute(name) { return name === "data-seq" ? this.seq : null; },
    querySelector(sel) { return sel === ".tool-status" ? this.statusEl : null; },
  };
}

function makeContainer() {
  return {
    children: [],
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      if (sel === ".thread-empty") return null;
      const m = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (m) return this.children.find(c => c.seq === m[1]) || null;
      return null;
    },
  };
}

const threadEl = makeContainer();
const activityEl = makeContainer();

global.document = {
  getElementById(id) {
    if (id === "conversation-thread") return threadEl;
    if (id === "activity") return activityEl;
    return null;
  },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeNode(this._inner) }; },
      };
    }
    return {};
  },
};

applyLogEntries([
  { seq: 101, ts, kind: "tool_started", name: "blyte", input: '{"args":["wait","--any","IS1"]}' },
]);
applyLogEntries([
  { seq: 102, ts, kind: "tool_finished", name: "blyte", summary: "exit 2", is_error: true },
]);
const liveWait = activityEl.querySelector('[data-seq="101"]');
assert.strictEqual(liveWait.statusEl.className, "tool-status tool-waiting");
assert.strictEqual(liveWait.statusEl.textContent, "still waiting");

applyLogEntries([
  { seq: 103, ts, kind: "tool_started", name: "blyte", input: '{"args":["wait","--any","IS2"]}' },
  { seq: 104, ts, kind: "tool_finished", name: "blyte", summary: "exit 1", is_error: true },
  { seq: 105, ts, kind: "tool_started", name: "blyte", input: '{"args":["status","IS2"]}' },
  { seq: 106, ts, kind: "tool_finished", name: "blyte", summary: "exit 2", is_error: true },
  { seq: 107, ts, kind: "tool_started", name: "bash", input: "blyte wait --any IS2" },
  { seq: 108, ts, kind: "tool_finished", name: "bash", summary: "exit 2", is_error: true },
  { seq: 109, ts, kind: "tool_started", name: "blyte", input: "blyte wait --any IS3" },
  { seq: 110, ts, kind: "tool_finished", name: "blyte", summary: "still waiting", is_error: false },
]);
assert.strictEqual(activityEl.querySelector('[data-seq="103"]').statusEl.className, "tool-status tool-error");
assert.strictEqual(activityEl.querySelector('[data-seq="103"]').statusEl.textContent, "exit 1");
assert.strictEqual(activityEl.querySelector('[data-seq="105"]').statusEl.className, "tool-status tool-error");
assert.strictEqual(activityEl.querySelector('[data-seq="105"]').statusEl.textContent, "exit 2");
assert.strictEqual(activityEl.querySelector('[data-seq="107"]').statusEl.className, "tool-status tool-error");
assert.strictEqual(activityEl.querySelector('[data-seq="107"]').statusEl.textContent, "exit 2");
assert.strictEqual(activityEl.querySelector('[data-seq="109"]').statusEl.className, "tool-status tool-waiting");
assert.strictEqual(activityEl.querySelector('[data-seq="109"]').statusEl.textContent, "still waiting");
assert.strictEqual(threadEl.children.filter(c => c.html.includes("entry-tool")).length, 0);
"#;
    run_surface_script(harness);
}

#[test]
fn page_carries_surface_token_handling() {
    let html = load_surface_html();
    assert!(
        html.contains("Cannot send until this page is opened from the URL blyte printed."),
        "missing missing-token banner text"
    );
    assert!(
        html.contains("X-Blyte-Token"),
        "missing surface token request header name"
    );
    assert!(
        html.contains("sessionStorage") && html.contains("replaceState"),
        "missing fragment token persistence and address-bar cleanup"
    );
}

#[test]
fn page_renders_approvals_as_escaped_text_without_approve_all() {
    let html = load_surface_html();
    let start = html
        .find("case \"approval_requested\":")
        .expect("surface page must render approval_requested entries");
    let rest = &html[start..];
    let end = rest
        .find("default:")
        .expect("approval cases must precede default case");
    let body = &rest[..end];
    assert!(
        body.contains("escapeHtml(entry.command)"),
        "approval rendering must escape entry.command"
    );
    assert!(
        body.contains("escapeHtml(entry.reason)"),
        "approval rendering must escape entry.reason"
    );
    assert!(
        body.contains("data-approval-answer=\"yes\"")
            && body.contains("data-approval-answer=\"no\""),
        "approval rendering must provide approve and refuse buttons"
    );
    let lower = body.to_ascii_lowercase();
    assert!(
        !lower.contains("approve all") && !lower.contains("remember"),
        "approval rendering must not offer approve-all or remembered answers"
    );
}

#[test]
fn requests_panel_renders_all_six_states_and_missing_field_errors() {
    let harness = r#"
const assert = require("assert");

const waitingHtml = renderRequestCard({
  request: "req-wait",
  runs: ["T1", "T2"],
  state: "waiting",
  waiting_reasons: ["T1 is still running", "T2 failed check"],
  started_by: null,
});
assert.ok(waitingHtml.includes("req-wait"), waitingHtml);
assert.ok(waitingHtml.includes("T1") && waitingHtml.includes("T2"), waitingHtml);
assert.ok(waitingHtml.includes("T1 is still running"), waitingHtml);
assert.ok(waitingHtml.includes("T2 failed check"), waitingHtml);
assert.ok(waitingHtml.includes('<div class="request-reason">T1 is still running</div>'), waitingHtml);
assert.ok(waitingHtml.includes('<div class="request-reason">T2 failed check</div>'), waitingHtml);

const combiningHtml = renderRequestCard({
  request: "req-comb",
  runs: ["T3"],
  state: "combining",
  started_by: null,
});
assert.ok(combiningHtml.includes("req-comb"), combiningHtml);
assert.ok(combiningHtml.includes("T3"), combiningHtml);
assert.ok(combiningHtml.toLowerCase().includes("combining"), combiningHtml);

const combinedHtml = renderRequestCard({
  request: "req-done",
  runs: ["T4", "T5"],
  state: "combined",
  branch: "blyte/req-done",
  base: "main",
  commits: [
    { sha: "abcdef1234567890", subject: "feat: first commit" },
    { sha: "9876543210fedcba", subject: "fix: second commit" },
  ],
  suggested_title: "feat: first commit",
  suggested_body: "feat: first commit\nfix: second commit",
  pushed: false,
  pull_request_url: null,
  started_by: null,
});
assert.ok(combinedHtml.includes("req-done"), combinedHtml);
assert.ok(combinedHtml.includes("T4") && combinedHtml.includes("T5"), combinedHtml);
assert.ok(combinedHtml.includes("blyte/req-done"), combinedHtml);
assert.ok(combinedHtml.includes("abcdef1"), combinedHtml);
assert.ok(!combinedHtml.includes("abcdef1234567890"), combinedHtml);
assert.ok(combinedHtml.includes("feat: first commit"), combinedHtml);
assert.ok(combinedHtml.includes("9876543"), combinedHtml);
assert.ok(combinedHtml.includes("fix: second commit"), combinedHtml);
assert.ok(combinedHtml.includes("check passed"), combinedHtml);

const conflictHtml = renderRequestCard({
  request: "req-conf",
  runs: ["T6", "T7"],
  state: "conflict",
  conflicting_run: "T7",
  conflicting_files: ["src/main.rs", "src/lib.rs"],
  started_by: null,
});
assert.ok(conflictHtml.includes("req-conf"), conflictHtml);
assert.ok(conflictHtml.includes("T6") && conflictHtml.includes("T7"), conflictHtml);
assert.ok(conflictHtml.includes("src/main.rs"), conflictHtml);
assert.ok(conflictHtml.includes("src/lib.rs"), conflictHtml);

const checkFailedHtml = renderRequestCard({
  request: "req-fail",
  runs: ["T8"],
  state: "check_failed",
  failing_step: "cargo test",
  output_tail: "test foo ... FAILED\nassertion failed",
  started_by: null,
});
assert.ok(checkFailedHtml.includes("req-fail"), checkFailedHtml);
assert.ok(checkFailedHtml.includes("T8"), checkFailedHtml);
assert.ok(checkFailedHtml.includes("cargo test"), checkFailedHtml);
assert.ok(
  checkFailedHtml.includes('<pre class="details-pre request-output-tail">test foo ... FAILED\nassertion failed</pre>'),
  checkFailedHtml
);

const errorHtml = renderRequestCard({
  request: "req-err",
  runs: ["T9"],
  state: "error",
  error: "git cherry-pick exited 128",
  started_by: null,
});
assert.ok(errorHtml.includes("req-err"), errorHtml);
assert.ok(errorHtml.includes("T9"), errorHtml);
assert.ok(errorHtml.includes("git cherry-pick exited 128"), errorHtml);

const missingBranchHtml = renderRequestCard({
  request: "req-bad-branch",
  runs: ["T10"],
  state: "combined",
  commits: [],
  pushed: false,
  pull_request_url: null,
  started_by: null,
});
assert.ok(missingBranchHtml.includes("branch"), missingBranchHtml);
assert.ok(missingBranchHtml.includes("request-validation-error"), missingBranchHtml);

const missingStepHtml = renderRequestCard({
  request: "req-bad-step",
  runs: ["T11"],
  state: "check_failed",
  output_tail: "boom",
  started_by: null,
});
assert.ok(missingStepHtml.includes("failing_step"), missingStepHtml);
assert.ok(missingStepHtml.includes("request-validation-error"), missingStepHtml);

const missingErrorHtml = renderRequestCard({
  request: "req-bad-err",
  runs: ["T12"],
  state: "error",
  started_by: null,
});
assert.ok(missingErrorHtml.includes("error"), missingErrorHtml);
assert.ok(missingErrorHtml.includes("request-validation-error"), missingErrorHtml);

const failedFetchHtml = renderRequestsList([], { error: "/api/requests failed with HTTP 500" });
assert.ok(failedFetchHtml.includes("/api/requests failed with HTTP 500"), failedFetchHtml);
assert.ok(!failedFetchHtml.includes("No requests"), failedFetchHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn requests_panel_combined_buttons_pr_form_and_escaping() {
    let harness = r#"
const assert = require("assert");

const baseCombined = {
  request: "req-1",
  runs: ["T1"],
  state: "combined",
  branch: "blyte/req-1",
  base: "main",
  commits: [{ sha: "1234567890abcdef", subject: "add <script>alert(1)</script> safely" }],
  suggested_title: "Suggested PR Title",
  suggested_body: "Suggested PR Body",
  pushed: false,
  pull_request_url: null,
  started_by: null,
};

const notPushedHtml = renderRequestCard(baseCombined);
assert.ok(
  notPushedHtml.includes('data-request-push="req-1">Push branch</button>'),
  notPushedHtml
);
assert.ok(
  notPushedHtml.includes('data-request-open-pr="req-1" disabled>Open pull request</button>'),
  notPushedHtml
);
assert.ok(!notPushedHtml.includes("<script>"), notPushedHtml);
assert.ok(notPushedHtml.includes("&lt;script&gt;alert(1)&lt;/script&gt;"), notPushedHtml);

const pushInFlightHtml = renderRequestCard(baseCombined, { pushInFlight: true });
assert.ok(
  pushInFlightHtml.includes('data-request-push="req-1" disabled>Push branch</button>'),
  pushInFlightHtml
);

const pushedNoUrlHtml = renderRequestCard(Object.assign({}, baseCombined, { pushed: true }));
assert.ok(
  pushedNoUrlHtml.includes('data-request-push="req-1" disabled>Pushed</button>'),
  pushedNoUrlHtml
);
assert.ok(
  pushedNoUrlHtml.includes('data-request-open-pr="req-1">Open pull request</button>'),
  pushedNoUrlHtml
);

const prFormOpenHtml = renderRequestCard(
  Object.assign({}, baseCombined, { pushed: true }),
  { prFormOpen: true }
);
assert.ok(prFormOpenHtml.includes('value="Suggested PR Title"'), prFormOpenHtml);
assert.ok(prFormOpenHtml.includes('>Suggested PR Body</textarea>'), prFormOpenHtml);
assert.ok(
  prFormOpenHtml.includes('data-request-pr-submit="req-1">Submit pull request</button>'),
  prFormOpenHtml
);

const emptyTitleFormHtml = renderRequestCard(
  Object.assign({}, baseCombined, { pushed: true }),
  { prFormOpen: true, prDraft: { title: "   ", body: "User body" } }
);
assert.ok(
  emptyTitleFormHtml.includes('data-request-pr-submit="req-1" disabled>Submit pull request</button>'),
  emptyTitleFormHtml
);
assert.ok(emptyTitleFormHtml.includes('>User body</textarea>'), emptyTitleFormHtml);

const preservedDraftHtml = renderRequestCard(
  Object.assign({}, baseCombined, { pushed: true }),
  { prFormOpen: true, prDraft: { title: "Edited title", body: "Edited body" } }
);
assert.ok(preservedDraftHtml.includes('value="Edited title"'), preservedDraftHtml);
assert.ok(preservedDraftHtml.includes('>Edited body</textarea>'), preservedDraftHtml);
assert.ok(!preservedDraftHtml.includes("Suggested PR Title"), preservedDraftHtml);

const withHttpsUrlHtml = renderRequestCard(
  Object.assign({}, baseCombined, {
    pushed: true,
    pull_request_url: "https://github.com/example/repo/pull/42",
  })
);
assert.ok(
  withHttpsUrlHtml.includes('<a class="request-pr-link" href="https://github.com/example/repo/pull/42"'),
  withHttpsUrlHtml
);
assert.ok(!withHttpsUrlHtml.includes("data-request-open-pr"), withHttpsUrlHtml);
assert.ok(!withHttpsUrlHtml.includes("Open pull request"), withHttpsUrlHtml);

const withNonHttpsUrlHtml = renderRequestCard(
  Object.assign({}, baseCombined, {
    pushed: true,
    pull_request_url: "javascript:alert(1)",
  })
);
assert.ok(!withNonHttpsUrlHtml.includes("<a "), withNonHttpsUrlHtml);
assert.ok(
  withNonHttpsUrlHtml.includes('<span class="request-pr-url-text">javascript:alert(1)</span>'),
  withNonHttpsUrlHtml
);

const withHttpUrlHtml = renderRequestCard(
  Object.assign({}, baseCombined, {
    pushed: true,
    pull_request_url: "http://example.com/pr/1",
  })
);
assert.ok(!withHttpUrlHtml.includes("<a "), withHttpUrlHtml);
assert.ok(
  withHttpUrlHtml.includes('<span class="request-pr-url-text">http://example.com/pr/1</span>'),
  withHttpUrlHtml
);

const boldErrHtml = renderRequestCard({
  request: "req-err-html",
  runs: ["T2"],
  state: "error",
  error: "failed <b>badly</b>",
  started_by: null,
});
assert.ok(!boldErrHtml.includes("<b>"), boldErrHtml);
assert.ok(boldErrHtml.includes("failed &lt;b&gt;badly&lt;/b&gt;"), boldErrHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn requests_post_helpers_send_secret_header_handle_errors_and_refetch() {
    let harness = r#"
const assert = require("assert");

(async () => {
  surfaceToken = "secret-token-123";
  const calls = [];
  global.fetch = async (url, options) => {
    calls.push({ url, options });
    if (url === "/api/requests/req-1/push") {
      return {
        ok: true,
        status: 200,
        async json() { return { pushed: true }; },
      };
    }
    if (url === "/api/requests/req-1/pull-request") {
      return {
        ok: true,
        status: 200,
        async json() { return { url: "https://github.com/org/repo/pull/7" }; },
      };
    }
    if (url === "/api/requests/req-fail/push") {
      return {
        ok: false,
        status: 409,
        async json() { return { error: "branch already diverged" }; },
      };
    }
    if (url === "/api/requests/req-fail-pr/pull-request") {
      return {
        ok: false,
        status: 500,
        async json() { return { error: "gh pr create failed" }; },
      };
    }
    if (url === "/api/requests") {
      return {
        ok: true,
        status: 200,
        async json() { return []; },
      };
    }
    throw new Error("unexpected fetch url: " + url);
  };

  let inFlightObservedPush = false;
  const origFetch = global.fetch;
  global.fetch = async (url, options) => {
    if (url === "/api/requests/req-1/push") {
      inFlightObservedPush = requestPushInFlight.has("req-1");
    }
    return origFetch(url, options);
  };

  const pushOk = await postRequestPush("req-1");
  assert.strictEqual(pushOk, true);
  assert.strictEqual(inFlightObservedPush, true);
  assert.strictEqual(calls.length, 2);
  assert.strictEqual(calls[0].url, "/api/requests/req-1/push");
  assert.strictEqual(calls[0].options.method, "POST");
  assert.strictEqual(calls[0].options.headers["X-Blyte-Token"], "secret-token-123");
  assert.strictEqual(calls[1].url, "/api/requests");
  assert.strictEqual(requestPushInFlight.has("req-1"), false);

  calls.length = 0;
  let inFlightObservedPr = false;
  global.fetch = async (url, options) => {
    if (url === "/api/requests/req-1/pull-request") {
      inFlightObservedPr = requestPrInFlight.has("req-1");
    }
    return origFetch(url, options);
  };
  requestPrFormOpen.add("req-1");
  requestPrDrafts.set("req-1", { title: "Add feature", body: "Details here" });
  const prOk = await postRequestPullRequest("req-1", "Add feature", "Details here");
  assert.strictEqual(prOk, true);
  assert.strictEqual(inFlightObservedPr, true);
  assert.strictEqual(calls.length, 2);
  assert.strictEqual(calls[0].url, "/api/requests/req-1/pull-request");
  assert.strictEqual(calls[0].options.method, "POST");
  assert.strictEqual(calls[0].options.headers["X-Blyte-Token"], "secret-token-123");
  assert.strictEqual(calls[0].options.headers["Content-Type"], "application/json");
  assert.deepStrictEqual(JSON.parse(calls[0].options.body), {
    title: "Add feature",
    body: "Details here",
  });
  assert.strictEqual(calls[1].url, "/api/requests");
  assert.strictEqual(requestPrInFlight.has("req-1"), false);
  assert.strictEqual(requestPrFormOpen.has("req-1"), false);

  calls.length = 0;
  const pushErr = await postRequestPush("req-fail");
  assert.strictEqual(pushErr, false);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(requestPushInFlight.has("req-fail"), false);
  assert.strictEqual(requestCardErrors.get("req-fail"), "branch already diverged");

  calls.length = 0;
  requestPrFormOpen.add("req-fail-pr");
  requestPrDrafts.set("req-fail-pr", { title: "Keep me", body: "Keep body" });
  const prErr = await postRequestPullRequest("req-fail-pr", "Keep me", "Keep body");
  assert.strictEqual(prErr, false);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(requestPrInFlight.has("req-fail-pr"), false);
  assert.strictEqual(requestCardErrors.get("req-fail-pr"), "gh pr create failed");
  assert.strictEqual(requestPrFormOpen.has("req-fail-pr"), true);
  assert.deepStrictEqual(requestPrDrafts.get("req-fail-pr"), { title: "Keep me", body: "Keep body" });

  global.fetch = async (url) => {
    if (url === "/api/requests") {
      return {
        ok: false,
        status: 503,
        async json() { return { error: "requests unavailable" }; },
      };
    }
    throw new Error("unexpected fetch url: " + url);
  };
  await fetchRequests();
  assert.strictEqual(requestsError, "requests unavailable");
  const errPanelHtml = renderRequestsList(liveRequests, { error: requestsError });
  assert.ok(errPanelHtml.includes("requests unavailable"), errPanelHtml);
  assert.ok(!errPanelHtml.includes("No requests"), errPanelHtml);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn get_requests_send_the_token_and_a_403_stops_polling() {
    let harness = r#"
const assert = require("node:assert");
(async () => {
  const missingTokenBar = { hidden: true };
  const lostServerBar = { hidden: true };
  const elements = {
    "missing-token": missingTokenBar,
    "lost-server": lostServerBar,
  };
  global.document = {
    getElementById(id) { return elements[id] || null; },
    querySelectorAll() { return []; },
  };
  const clearedIntervals = [];
  let nextTimerId = 100;
  global.setInterval = () => {
    nextTimerId += 1;
    return nextTimerId;
  };
  global.clearInterval = (id) => {
    clearedIntervals.push(id);
  };

  surfaceToken = "tok-abc-999";
  updateMissingTokenUI();
  assert.strictEqual(missingTokenBar.hidden, true);

  const seen = [];
  global.fetch = async (url, options) => {
    seen.push({ url, options });
    return {
      ok: true,
      status: 200,
      async json() { return {}; },
    };
  };

  for (const url of [
    "/api/session",
    "/api/runs",
    "/api/requests",
    "/api/map",
    "/api/models",
    "/api/runs/T1/diff",
  ]) {
    const res = await fetchWithRetry(url);
    assert.strictEqual(res.status, 200);
  }
  assert.strictEqual(seen.length, 6);
  for (const call of seen) {
    assert.ok(call.options && call.options.headers, "missing headers for " + call.url);
    assert.strictEqual(
      call.options.headers["X-Blyte-Token"],
      "tok-abc-999",
      "wrong token header on GET " + call.url
    );
  }

  runsPollTimer = setInterval(fetchRuns, RUNS_POLL_MS);
  requestsPollTimer = setInterval(fetchRequests, RUNS_POLL_MS);
  const runsTimerId = runsPollTimer;
  const reqsTimerId = requestsPollTimer;

  const pollCalls = [];
  let timeoutCalls = 0;
  const origSetTimeout = global.setTimeout;
  global.setTimeout = (fn, ms) => {
    timeoutCalls += 1;
    return origSetTimeout(fn, ms);
  };
  global.fetch = async (url, options) => {
    pollCalls.push({ url, options });
    return {
      ok: false,
      status: 403,
      async json() { return { error: "missing or invalid surface token" }; },
    };
  };

  await pollEvents();

  assert.strictEqual(pollCalls.length, 1);
  assert.ok(pollCalls[0].url.startsWith("/api/session/events?"));
  assert.strictEqual(pollCalls[0].options.headers["X-Blyte-Token"], "tok-abc-999");
  assert.strictEqual(timeoutCalls, 0);
  assert.strictEqual(pollingStopped, true);
  assert.strictEqual(runsPollTimer, null);
  assert.strictEqual(requestsPollTimer, null);
  assert.ok(clearedIntervals.includes(runsTimerId));
  assert.ok(clearedIntervals.includes(reqsTimerId));
  assert.strictEqual(surfaceToken, null);
  assert.strictEqual(missingTokenBar.hidden, false);

  await fetchRuns();
  await fetchRequests();
  assert.strictEqual(pollCalls.length, 1);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn polling_restarts_when_a_token_arrives_after_a_403() {
    let harness = r##"
const assert = require("node:assert");
(async () => {
  const elements = {};
  function makeStubElement(id) {
    const attrs = new Map();
    const classes = new Set();
    const metricVal = { textContent: "" };
    return {
      id,
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      placeholder: "",
      value: "",
      checked: false,
      dataset: {},
      style: {},
      scrollHeight: 0,
      scrollTop: 0,
      clientHeight: 100,
      children: [],
      get title() { return attrs.get("title") || ""; },
      set title(v) {
        if (v === undefined || v === null) attrs.delete("title");
        else attrs.set("title", String(v));
      },
      classList: {
        toggle(name, force) {
          if (force === undefined) {
            if (classes.has(name)) classes.delete(name);
            else classes.add(name);
          } else if (force) {
            classes.add(name);
          } else {
            classes.delete(name);
          }
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
        contains(name) { return classes.has(name); },
      },
      addEventListener() {},
      setAttribute(name, val) { attrs.set(name, String(val)); },
      getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
      hasAttribute(name) { return attrs.has(name); },
      removeAttribute(name) { attrs.delete(name); },
      querySelector(sel) { return sel === ".metric-val" ? metricVal : null; },
      querySelectorAll() { return []; },
      appendChild(node) { this.children.push(node); },
      insertBefore(node, ref) {
        const idx = this.children.indexOf(ref);
        if (idx === -1) this.children.push(node);
        else this.children.splice(idx, 0, node);
      },
    };
  }
  global.document = {
    getElementById(id) {
      if (!elements[id]) elements[id] = makeStubElement(id);
      return elements[id];
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
    createElement() {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeStubElement("tpl") }; },
      };
    },
  };

  const windowListeners = {};
  const storage = new Map();
  global.window = {
    location: { pathname: "/", search: "", hash: "" },
    sessionStorage: {
      getItem(k) { return storage.has(k) ? storage.get(k) : null; },
      setItem(k, v) { storage.set(k, String(v)); },
      removeItem(k) { storage.delete(k); },
    },
    history: {
      replaceState(_state, _title, nextUrl) {
        const idx = nextUrl.indexOf("#");
        global.window.location.hash = idx === -1 ? "" : nextUrl.slice(idx);
      },
    },
    addEventListener(type, fn) {
      if (!windowListeners[type]) windowListeners[type] = [];
      windowListeners[type].push(fn);
    },
  };

  let nextTimerId = 100;
  global.setInterval = () => {
    nextTimerId += 1;
    return nextTimerId;
  };
  global.clearInterval = () => {};

  function makeUndecidedRun(id) {
    return {
      key: id,
      id,
      repo: "demo",
      title: "Task " + id,
      task: "Do " + id,
      outcome: "verified",
      research: false,
      checks_recorded: true,
      started_at: 1000,
      finished_at: 1010,
      turns: 1,
      plan_file: null,
      plan_task: null,
      final_message: "done",
      group: "core",
      verdict: null,
      verdict_notes: null,
      report: null,
      cost_usd: 0.01,
      verdict_ts: null,
      card: "clean",
      flags: [],
      changed_files: ["src/lib.rs"],
      commits: [{ sha: "1234567890abcdef", subject: "feat: " + id }],
      hold: null,
      combined: false,
    };
  }

  let allowRuns = false;
  let runsFetches = 0;
  let pendingEventResolve = null;
  global.fetch = async (url) => {
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "s1",
            repo: "demo",
            model: "m1",
            started_at: 1000,
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: 0,
          };
        },
      };
    }
    if (url === "/api/models") {
      return {
        ok: true,
        status: 200,
        async json() { return { models: [{ id: "m1", effort_supported: false }] }; },
      };
    }
    if (url === "/api/requests") {
      return {
        ok: true,
        status: 200,
        async json() { return []; },
      };
    }
    if (url === "/api/runs") {
      runsFetches += 1;
      if (!allowRuns) {
        return {
          ok: false,
          status: 403,
          async json() { return { error: "missing or invalid surface token" }; },
        };
      }
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            generated_at: 1020,
            repo: "demo",
            running: [],
            runs: [makeUndecidedRun("T1")],
            skipped: [],
          };
        },
      };
    }
    if (url.startsWith("/api/session/events?")) {
      if (!allowRuns) {
        return {
          ok: false,
          status: 403,
          async json() { return { error: "missing or invalid surface token" }; },
        };
      }
      return await new Promise(resolve => {
        pendingEventResolve = resolve;
      });
    }
    throw new Error("unexpected fetch url: " + url);
  };

  async function flush() {
    for (let i = 0; i < 10; i++) {
      await Promise.resolve();
    }
  }

  await init();
  await flush();

  assert.strictEqual(runsPollTimer, null);
  assert.strictEqual(pollingStopped, true);
  assert.strictEqual(runsFetches, 1);

  allowRuns = true;
  global.window.location.hash = "#token=fresh-surface-token";
  assert.ok(windowListeners.hashchange && windowListeners.hashchange.length === 1);
  for (const fn of windowListeners.hashchange) {
    fn();
  }
  await flush();

  assert.notStrictEqual(runsPollTimer, null);
  assert.strictEqual(pollingStopped, false);
  assert.strictEqual(runsFetches, 2);
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");

  stopAllPolling();
  if (pendingEventResolve) {
    pendingEventResolve({
      ok: true,
      status: 200,
      async json() { return { entries: [], last_seq: 0 }; },
    });
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn starting_polling_twice_leaves_one_timer() {
    let harness = r#"
const assert = require("node:assert");
(async () => {
  const elements = {};
  function makeStubElement(id) {
    const attrs = new Map();
    const classes = new Set();
    const metricVal = { textContent: "" };
    return {
      id,
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      dataset: {},
      style: {},
      scrollHeight: 0,
      scrollTop: 0,
      clientHeight: 100,
      children: [],
      get title() { return attrs.get("title") || ""; },
      set title(v) {
        if (v === undefined || v === null) attrs.delete("title");
        else attrs.set("title", String(v));
      },
      classList: {
        toggle(name, force) {
          if (force === undefined) {
            if (classes.has(name)) classes.delete(name);
            else classes.add(name);
          } else if (force) {
            classes.add(name);
          } else {
            classes.delete(name);
          }
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
      },
      setAttribute(name, val) { attrs.set(name, String(val)); },
      getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
      hasAttribute(name) { return attrs.has(name); },
      removeAttribute(name) { attrs.delete(name); },
      querySelector(sel) { return sel === ".metric-val" ? metricVal : null; },
      querySelectorAll() { return []; },
    };
  }
  global.document = {
    getElementById(id) {
      if (!elements[id]) elements[id] = makeStubElement(id);
      return elements[id];
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const intervalCalls = [];
  let nextTimerId = 500;
  global.setInterval = (fn, ms) => {
    nextTimerId += 1;
    intervalCalls.push({ id: nextTimerId, fn, ms });
    return nextTimerId;
  };
  global.clearInterval = () => {};

  let eventFetches = 0;
  const eventResolvers = [];
  global.fetch = async (url) => {
    if (url === "/api/runs") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { generated_at: 1, repo: "demo", running: [], runs: [], skipped: [] };
        },
      };
    }
    if (url === "/api/requests") {
      return {
        ok: true,
        status: 200,
        async json() { return []; },
      };
    }
    if (url.startsWith("/api/session/events?")) {
      eventFetches += 1;
      return await new Promise(resolve => {
        eventResolvers.push(resolve);
      });
    }
    throw new Error("unexpected fetch url: " + url);
  };

  startPolling();
  startPolling();

  for (let i = 0; i < 10; i++) {
    await Promise.resolve();
  }

  const runsTimers = intervalCalls.filter(c => c.fn === pollRunsIfVisible);
  const requestsTimers = intervalCalls.filter(c => c.fn === pollRequestsIfVisible);
  const surfacesTimers = intervalCalls.filter(c => c.fn === refreshSurfacesInBackground);
  assert.strictEqual(runsTimers.length, 1);
  assert.strictEqual(requestsTimers.length, 1);
  assert.strictEqual(surfacesTimers.length, 1);
  assert.strictEqual(surfacesTimers[0].ms, 15000);
  assert.strictEqual(intervalCalls.length, 3);
  assert.strictEqual(eventFetches, 1);

  eventResolvers.shift()({
    ok: true,
    status: 200,
    async json() { return { entries: [], last_seq: 0 }; },
  });
  for (let i = 0; i < 10; i++) {
    await Promise.resolve();
  }
  assert.strictEqual(eventFetches, 2);

  stopAllPolling();
  while (eventResolvers.length > 0) {
    eventResolvers.shift()({
      ok: true,
      status: 200,
      async json() { return { entries: [], last_seq: 0 }; },
    });
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn a_failed_runs_fetch_marks_the_review_count() {
    let harness = r#"
const assert = require("node:assert");
(async () => {
  const elements = {};
  function makeStubElement(id) {
    const attrs = new Map();
    const classes = new Set();
    const metricVal = { textContent: "" };
    return {
      id,
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      dataset: {},
      style: {},
      children: [],
      get title() { return attrs.get("title") || ""; },
      set title(v) {
        if (v === undefined || v === null) attrs.delete("title");
        else attrs.set("title", String(v));
      },
      classList: {
        toggle(name, force) {
          if (force === undefined) {
            if (classes.has(name)) classes.delete(name);
            else classes.add(name);
          } else if (force) {
            classes.add(name);
          } else {
            classes.delete(name);
          }
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
      },
      setAttribute(name, val) { attrs.set(name, String(val)); },
      getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
      hasAttribute(name) { return attrs.has(name); },
      removeAttribute(name) { attrs.delete(name); },
      querySelector(sel) { return sel === ".metric-val" ? metricVal : null; },
      querySelectorAll() { return []; },
    };
  }
  global.document = {
    getElementById(id) {
      if (!elements[id]) elements[id] = makeStubElement(id);
      return elements[id];
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  function makeUndecidedRun(id) {
    return {
      key: id,
      id,
      repo: "demo",
      title: "Task " + id,
      task: "Do " + id,
      outcome: "verified",
      research: false,
      checks_recorded: true,
      started_at: 1000,
      finished_at: 1010,
      turns: 1,
      plan_file: null,
      plan_task: null,
      final_message: "done",
      group: "core",
      verdict: null,
      verdict_notes: null,
      report: null,
      cost_usd: 0.01,
      verdict_ts: null,
      card: "clean",
      flags: [],
      changed_files: ["src/lib.rs"],
      commits: [{ sha: "1234567890abcdef", subject: "feat: " + id }],
      hold: null,
      combined: false,
    };
  }

  let failRuns = false;
  global.fetch = async (url) => {
    if (url !== "/api/runs") {
      throw new Error("unexpected fetch url: " + url);
    }
    if (failRuns) {
      return {
        ok: false,
        status: 500,
        async text() { return "runs index exploded"; },
        async json() { throw new SyntaxError("Unexpected token"); },
      };
    }
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          generated_at: 1020,
          repo: "demo",
          running: [],
          runs: [makeUndecidedRun("T1"), makeUndecidedRun("T2")],
          skipped: [],
        };
      },
    };
  };

  const reviewTab = document.getElementById("mode-review");
  const queueError = document.getElementById("queue-error");

  await fetchRuns();
  assert.strictEqual(reviewTab.textContent, "Review (2)");
  assert.strictEqual(reviewTab.title, "");
  assert.strictEqual(reviewTab.hasAttribute("title"), false);
  assert.strictEqual(queueError.hidden, true);

  failRuns = true;
  await fetchRuns();
  assert.strictEqual(reviewTab.textContent, "Review (2) !");
  assert.ok(reviewTab.title.includes("runs index exploded"), reviewTab.title);
  assert.strictEqual(reviewTab.hasAttribute("title"), true);
  assert.strictEqual(queueError.hidden, false);
  assert.ok(queueError.textContent.includes("runs index exploded"), queueError.textContent);

  renderAll(true);
  assert.strictEqual(reviewTab.textContent, "Review (2) !");
  assert.ok(reviewTab.title.includes("runs index exploded"), reviewTab.title);

  failRuns = false;
  await fetchRuns();
  assert.strictEqual(reviewTab.textContent, "Review (2)");
  assert.strictEqual(reviewTab.title, "");
  assert.strictEqual(reviewTab.hasAttribute("title"), false);
  assert.strictEqual(queueError.hidden, true);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn decision_response_requires_conversation_message() {
    let harness = r#"
const assert = require("node:assert");

assert.strictEqual(
  validateDecisionResponse({
    seq: 1,
    decision: {
      run: "T1",
      action: "send_back",
      note: "fix edge case",
      conversation_message: "Send back T1",
    },
  }),
  null
);
assert.strictEqual(
  validateDecisionResponse({
    seq: 2,
    decision: {
      run: "T1",
      action: "accept",
      note: null,
      conversation_message: null,
    },
  }),
  null
);
const missingErr = validateDecisionResponse({
  seq: 3,
  decision: {
    run: "T1",
    action: "accept",
    note: null,
  },
});
assert.strictEqual(
  missingErr,
  "decision response missing field decision.conversation_message"
);
"#;
    run_surface_script(harness);
}

fn review_queue_test_prelude() -> &'static str {
    r#"
const assert = require("node:assert");
const elements = {};
function makeStubElement(id) {
  const attrs = new Map();
  const classes = new Set();
  const metricVal = { textContent: "" };
  return {
    id,
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    scrollTop: 0,
    dataset: {},
    style: {},
    children: [],
    get title() { return attrs.get("title") || ""; },
    set title(v) {
      if (v === undefined || v === null) attrs.delete("title");
      else attrs.set("title", String(v));
    },
    classList: {
      toggle(name, force) {
        if (force === undefined) {
          if (classes.has(name)) classes.delete(name);
          else classes.add(name);
        } else if (force) {
          classes.add(name);
        } else {
          classes.delete(name);
        }
      },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    setAttribute(name, val) { attrs.set(name, String(val)); },
    getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
    hasAttribute(name) { return attrs.has(name); },
    removeAttribute(name) { attrs.delete(name); },
    querySelector(sel) { return sel === ".metric-val" ? metricVal : null; },
    querySelectorAll() { return []; },
  };
}
global.document = {
  getElementById(id) {
    if (!elements[id]) elements[id] = makeStubElement(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};
function makeRun(id, overrides) {
  return Object.assign({
    key: id,
    id,
    repo: "demo",
    title: "Task " + id,
    task: "Do " + id,
    outcome: "verified",
    research: false,
    checks_recorded: true,
    combined: false,
    started_at: 1000,
    finished_at: 1010,
    turns: 1,
    plan_file: null,
    plan_task: null,
    final_message: "done",
    group: "core",
    verdict: null,
    verdict_notes: null,
    report: null,
    cost_usd: 0.01,
    verdict_ts: null,
    card: "clean",
    flags: [],
    changed_files: ["src/lib.rs"],
    commits: [{ sha: "1234567890abcdef", subject: "feat: " + id }],
    hold: null,
  }, overrides || {});
}
function stubRunsFetch(runsPayload) {
  global.fetch = async (url) => {
    if (url !== "/api/runs") {
      throw new Error("unexpected fetch url: " + url);
    }
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          generated_at: 1020,
          repo: "demo",
          running: [],
          runs: runsPayload,
          skipped: [],
        };
      },
    };
  };
}
"#
}

#[test]
fn a_clean_combined_run_is_not_in_the_review_count_or_list() {
    let script = format!(
        r#"{}
(async () => {{
  stubRunsFetch([
    makeRun("C1", {{ combined: true, card: "clean", hold: null, verdict: null }}),
    makeRun("U1", {{ combined: false, card: "clean", hold: null, verdict: null }}),
  ]);
  await fetchRuns();
  switchMode("review");
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(queueHtml.includes("Task U1"), queueHtml);
  assert.ok(!queueHtml.includes("Task C1"), queueHtml);
  assert.ok(!queueHtml.includes('data-run-key="C1"'), queueHtml);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"#,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn a_flagged_combined_run_stays_in_review() {
    let script = format!(
        r#"{}
(async () => {{
  stubRunsFetch([
    makeRun("F1", {{ combined: true, card: "exception", flags: ["lint warning"], hold: null, verdict: null }}),
  ]);
  await fetchRuns();
  switchMode("review");
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(queueHtml.includes("Task F1"), queueHtml);
  assert.ok(queueHtml.includes("lint warning"), queueHtml);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"#,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn a_held_combined_run_stays_in_review() {
    let script = format!(
        r#"{}
(async () => {{
  stubRunsFetch([
    makeRun("H1", {{
      combined: true,
      card: "clean",
      hold: {{ note: "wait for reviewer", ts: 1015 }},
      verdict: null,
    }}),
  ]);
  await fetchRuns();
  switchMode("review");
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");
  const queueHtml = document.getElementById("queue").innerHTML;
  const heldHeadingIdx = queueHtml.indexOf('<div class="held-heading">Held</div>');
  const cardIdx = queueHtml.indexOf("Task H1");
  assert.ok(heldHeadingIdx !== -1, queueHtml);
  assert.ok(cardIdx > heldHeadingIdx, queueHtml);
  assert.ok(queueHtml.includes("wait for reviewer"), queueHtml);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"#,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn marking_report_read_closes_immediately_and_reconciles_errors() {
    let script = format!(
        r##"{}
const listenersByEl = new Map();
function ensureListeners(el) {{
  if (!listenersByEl.has(el.id)) listenersByEl.set(el.id, new Map());
  return listenersByEl.get(el.id);
}}
const baseGetElementById = global.document.getElementById;
global.document.getElementById = (id) => {{
  const el = baseGetElementById(id);
  if (!el.addEventListener) {{
    el.addEventListener = (type, fn) => {{
      const map = ensureListeners(el);
      if (!map.has(type)) map.set(type, []);
      map.get(type).push(fn);
    }};
  }}
  return el;
}};
global.document.addEventListener = () => {{}};
global.window = {{
  addEventListener() {{}},
  location: {{ origin: "http://127.0.0.1:0", href: "http://127.0.0.1:0/" }},
}};

function clickMarkReadInReader(runKey) {{
  const readerEl = document.getElementById("report-reader");
  const handlers = ensureListeners(readerEl).get("click") || [];
  assert.ok(handlers.length > 0, "report-reader must have click listener");
  const fakeTarget = {{
    closest(sel) {{
      if (sel === "[data-action][data-run-key]") {{
        return {{ dataset: {{ action: "mark_read", runKey }} }};
      }}
      return null;
    }},
  }};
  for (const h of handlers) {{
    h({{ target: fakeTarget }});
  }}
}}

(async () => {{
  surfaceToken = "test-token";
  document.getElementById("header-error").hidden = true;
  bindEvents();

  let serverRuns = [
    makeRun("R1", {{
      research: true,
      card: "research",
      group: null,
      report: "# Findings\nAll checks passed.",
      verdict: null,
      hold: null,
    }}),
  ];

  let decisionCalls = [];
  let runsFetchCount = 0;
  let resolveDecision = null;

  global.fetch = (url, options) => {{
    if (url === "/api/runs") {{
      runsFetchCount += 1;
      const snapshot = JSON.parse(JSON.stringify(serverRuns));
      return Promise.resolve({{
        ok: true,
        status: 200,
        async json() {{
          return {{
            generated_at: 1020 + runsFetchCount,
            repo: "demo",
            running: [],
            runs: snapshot,
            skipped: [],
          }};
        }},
      }});
    }}
    if (url.endsWith("/decision")) {{
      decisionCalls.push({{ url, options }});
      return new Promise((resolve) => {{
        resolveDecision = resolve;
      }});
    }}
    throw new Error("unexpected fetch url: " + url);
  }};

  await fetchRuns();
  switchMode("review");
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");
  assert.ok(document.getElementById("queue").innerHTML.includes("Task R1"));

  openReport("R1");
  assert.strictEqual(openReportKey, "R1");
  const readerEl = document.getElementById("report-reader");
  assert.strictEqual(readerEl.hidden, false);
  assert.ok(readerEl.innerHTML.includes('data-action="mark_read"'), readerEl.innerHTML);

  clickMarkReadInReader("R1");

  assert.strictEqual(openReportKey, null, "report must close synchronously before fetch resolves");
  assert.strictEqual(readerEl.hidden, true, "report-reader must be hidden immediately");
  assert.strictEqual(readerEl.innerHTML, "", "report-reader content must be cleared immediately");
  assert.strictEqual(document.getElementById("map").hidden, false, "map must reappear immediately");
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (0)");
  assert.ok(!document.getElementById("queue").innerHTML.includes("Task R1"));
  assert.strictEqual(decisionCalls.length, 1, "mark_read request must still be sent");
  assert.strictEqual(decisionCalls[0].url, "/api/runs/R1/decision");
  assert.strictEqual(decisionCalls[0].options.method, "POST");
  assert.deepStrictEqual(JSON.parse(decisionCalls[0].options.body), {{
    action: "mark_read",
    note: "",
  }});

  await fetchRuns();
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (0)");

  serverRuns[0].verdict = "accepted";
  serverRuns[0].verdict_notes = "read";
  resolveDecision({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        seq: 1,
        decision: {{
          run: "R1",
          action: "mark_read",
          note: null,
          conversation_message: null,
        }},
      }};
    }},
  }});
  await new Promise((r) => setTimeout(r, 20));

  assert.strictEqual(openReportKey, null);
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (0)");
  assert.strictEqual(document.getElementById("header-error").hidden, true);

  serverRuns = [
    makeRun("R2", {{
      research: true,
      card: "research",
      group: null,
      report: "# Report Two\nNeeds attention.",
      verdict: null,
      hold: null,
    }}),
  ];
  await fetchRuns();
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");

  openReport("R2");
  assert.strictEqual(openReportKey, "R2");
  assert.strictEqual(readerEl.hidden, false);

  const runsFetchesBeforeFail = runsFetchCount;
  clickMarkReadInReader("R2");

  assert.strictEqual(openReportKey, null);
  assert.strictEqual(readerEl.hidden, true);
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (0)");
  assert.strictEqual(decisionCalls.length, 2);
  assert.strictEqual(decisionCalls[1].url, "/api/runs/R2/decision");

  resolveDecision({{
    ok: false,
    status: 500,
    async text() {{
      return JSON.stringify({{ error: "failed to persist verdict" }});
    }},
  }});
  await new Promise((r) => setTimeout(r, 20));

  assert.ok(
    runsFetchCount > runsFetchesBeforeFail,
    "failure must reconcile read state via /api/runs"
  );
  const headerErr = document.getElementById("header-error");
  assert.strictEqual(headerErr.hidden, false, "header error indicator must be shown on failure");
  assert.ok(
    headerErr.textContent.includes("failed to persist verdict"),
    headerErr.textContent
  );
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (1)",
    "failed mark_read must restore unread count"
  );
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(queueHtml.includes("Task R2"), queueHtml);
  assert.ok(
    queueHtml.includes("failed to persist verdict"),
    queueHtml
  );

  openReport("R2");
  clickMarkReadInReader("R2");
  assert.strictEqual(openReportKey, null);
  assert.strictEqual(headerErr.hidden, true, "retrying mark_read must clear previous mark_read header error");
  assert.strictEqual(headerErr.textContent, "");
  serverRuns[0].verdict = "accepted";
  serverRuns[0].verdict_notes = "read";
  resolveDecision({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        seq: 2,
        decision: {{
          run: "R2",
          action: "mark_read",
          note: null,
          conversation_message: null,
        }},
      }};
    }},
  }});
  await new Promise((r) => setTimeout(r, 20));
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (0)");
  assert.strictEqual(headerErr.hidden, true);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn a_runs_payload_without_combined_is_an_error() {
    let script = format!(
        r#"{}
(async () => {{
  const missingCombined = makeRun("M1");
  delete missingCombined.combined;
  stubRunsFetch([missingCombined]);
  await fetchRuns();
  const queueError = document.getElementById("queue-error");
  assert.strictEqual(queueError.hidden, false);
  assert.ok(queueError.textContent.includes("combined"), queueError.textContent);
  const reviewTab = document.getElementById("mode-review");
  assert.ok(reviewTab.title.includes("combined"), reviewTab.title);

  const nonBoolCombined = makeRun("B1", {{ combined: "yes" }});
  const err = validateRuns({{
    generated_at: 1020,
    repo: "demo",
    running: [],
    runs: [nonBoolCombined],
    skipped: [],
  }});
  assert.ok(err && err.includes("combined"), String(err));
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"#,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn a_conflict_card_without_files_is_a_validation_error() {
    let harness = r#"
const assert = require("assert");

const html = renderRequestCard({
  request: "req-empty-conf",
  runs: ["T1"],
  state: "conflict",
  conflicting_run: "T1",
  conflicting_files: [],
  started_by: null,
});
assert.ok(html.includes("request-validation-error"), html);
assert.ok(html.includes("conflicting_files"), html);
assert.ok(!html.includes("No conflicting files listed."), html);
"#;
    run_surface_script(harness);
}

#[test]
fn a_check_failed_card_without_output_is_a_validation_error() {
    let harness = r#"
const assert = require("assert");

const emptyHtml = renderRequestCard({
  request: "req-empty-out",
  runs: ["T1"],
  state: "check_failed",
  failing_step: "cargo test",
  output_tail: "",
  started_by: null,
});
assert.ok(emptyHtml.includes("request-validation-error"), emptyHtml);
assert.ok(emptyHtml.includes("output_tail"), emptyHtml);

const missingHtml = renderRequestCard({
  request: "req-missing-out",
  runs: ["T1"],
  state: "check_failed",
  failing_step: "cargo test",
  started_by: null,
});
assert.ok(missingHtml.includes("request-validation-error"), missingHtml);
assert.ok(missingHtml.includes("output_tail"), missingHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn a_user_message_keeps_its_line_breaks() {
    let html = load_surface_html();
    let start = html
        .find(".msg-line.user {")
        .expect("surface page must define .msg-line.user CSS rule");
    let rest = &html[start..];
    let end = rest
        .find('}')
        .expect(".msg-line.user CSS rule must close with }");
    let rule = &rest[..=end];
    assert!(
        rule.contains("white-space: pre-wrap"),
        ".msg-line.user rule must contain white-space: pre-wrap:\n{rule}"
    );
}

#[test]
fn a_done_request_renders_done_without_actions_after_waiting_and_bogus_is_rejected() {
    let harness = r#"
const assert = require("assert");

const doneReq = {
  request: "req-done",
  runs: ["D1"],
  state: "done",
  branch: "blyte/req-done",
  commits: [{ sha: "abcdef1234567", subject: "feat: merged work" }],
  pushed: true,
  pull_request_url: null,
  started_by: null,
};

const waitingReq = {
  request: "req-waiting",
  runs: ["W1"],
  state: "waiting",
  waiting_reasons: ["W1: needs review"],
  started_by: null,
};

const doneHtml = renderRequestCard(doneReq);
assert.ok(doneHtml.includes(">Done</span>"), doneHtml);
assert.ok(doneHtml.includes("request-state-done"), doneHtml);
assert.ok(!doneHtml.includes("request-state-error"), doneHtml);
assert.ok(!doneHtml.includes("request-validation-error"), doneHtml);
assert.ok(!doneHtml.includes("failed"), doneHtml);
assert.ok(!doneHtml.includes("<button"), doneHtml);
assert.ok(!doneHtml.includes("data-request-push"), doneHtml);
assert.ok(!doneHtml.includes("data-request-open-pr"), doneHtml);

const listHtml = renderRequestsList([doneReq, waitingReq], {});
const waitingPos = listHtml.indexOf('data-request-id="req-waiting"');
const donePos = listHtml.indexOf('data-request-id="req-done"');
assert.ok(waitingPos !== -1, listHtml);
assert.ok(donePos !== -1, listHtml);
assert.ok(waitingPos < donePos, "expected waiting before done: " + listHtml);

const bogusHtml = renderRequestCard({
  request: "req-bogus",
  runs: ["B1"],
  state: "bogus",
  started_by: null,
});
assert.ok(bogusHtml.includes("request-validation-error"), bogusHtml);
assert.ok(bogusHtml.includes("unknown state: bogus"), bogusHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn page_sets_document_title_from_surface_name() {
    let html = blyte_cli::serve::surface_page_html();
    assert!(
        html.contains("data.surface_name") && html.contains("document.title"),
        "expected page source to set document.title from surface_name"
    );
    let harness = r#"
const assert = require("assert");
const elements = Object.create(null);
global.document = {
  title: "blyte",
  getElementById(id) {
    if (!elements[id]) {
      elements[id] = {
        textContent: "",
        innerHTML: "",
        disabled: false,
        style: {},
        classList: { toggle() {}, add() {}, remove() {} },
        setAttribute() {},
      };
    }
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};
applySessionState({
  session_id: "s1",
  surface_name: "demo-2",
  repo: "demo",
  started_at: 1000,
  model: "m1",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
}, false);
assert.strictEqual(document.title, "demo-2 - blyte");
"#;
    run_surface_script(harness);
}

#[test]
fn peer_message_shows_sender_and_text() {
    let html = load_surface_html();
    let start = html
        .find(".msg-line.peer {")
        .expect("surface page must define .msg-line.peer CSS rule");
    let rest = &html[start..];
    let end = rest
        .find('}')
        .expect(".msg-line.peer CSS rule must close with }");
    let rule = &rest[..=end];
    assert!(
        rule.contains("white-space: pre-wrap"),
        ".msg-line.peer rule must contain white-space: pre-wrap:\n{rule}"
    );

    let harness = r#"
const assert = require("assert");

const html = renderEntry({
  seq: 10,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "please expose **v2**\nwith line breaks",
  queued: false,
  held: false,
});
assert.ok(html.includes("msg-line peer"), html);
assert.ok(!html.includes("msg-line user"), html);
assert.ok(!html.includes("msg-line assistant"), html);
assert.ok(html.includes("from surface api (shop)"), html);
assert.ok(html.includes("please expose **v2**\nwith line breaks"), html);
assert.ok(!html.includes("<strong>"), html);
assert.ok(!html.includes("msg-queued-badge"), html);
assert.ok(!html.includes("msg-held-note"), html);
"#;
    run_surface_script(harness);
}

#[test]
fn peer_message_text_and_names_are_escaped() {
    let harness = r#"
const assert = require("assert");

const html = renderEntry({
  seq: 11,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "<script>bad</script>",
  from_repository: "<b>",
  text: "<img src=x onerror=1>",
  queued: false,
  held: false,
});
assert.ok(!html.includes("<img"), html);
assert.ok(!html.includes("<b>"), html);
assert.ok(!html.includes("<script>"), html);
assert.ok(html.includes("&lt;img src=x onerror=1&gt;"), html);
assert.ok(html.includes("&lt;b&gt;"), html);
assert.ok(html.includes("&lt;script&gt;bad&lt;/script&gt;"), html);
"#;
    run_surface_script(harness);
}

#[test]
fn held_peer_message_says_why() {
    let harness = r#"
const assert = require("assert");

const html = renderEntry({
  seq: 12,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "waiting for user",
  queued: false,
  held: true,
});
assert.ok(
  html.includes(
    "held: this surface has run five turns from other surfaces since you last wrote. It runs after your next message."
  ),
  html
);
"#;
    run_surface_script(harness);
}

#[test]
fn queued_peer_message_shows_waiting() {
    let harness = r#"
const assert = require("assert");

const queuedUser = renderEntry({
  seq: 13,
  ts: "2026-01-01T00:00:00Z",
  kind: "user_message",
  text: "user text",
  reports: [],
  queued: true,
});
const queuedPeer = renderEntry({
  seq: 14,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "peer text",
  queued: true,
  held: false,
});
assert.ok(queuedUser.includes('<span class="msg-queued-badge">queued</span>'), queuedUser);
assert.ok(queuedPeer.includes('<span class="msg-queued-badge">queued</span>'), queuedPeer);

const clearedPeer = renderEntry(
  {
    seq: 14,
    ts: "2026-01-01T00:00:00Z",
    kind: "peer_message",
    from_name: "api",
    from_repository: "shop",
    text: "peer text",
    queued: true,
    held: false,
  },
  { stillQueued: false }
);
assert.ok(!clearedPeer.includes("msg-queued-badge"), clearedPeer);
"#;
    run_surface_script(harness);
}

#[test]
fn malformed_peer_message_is_reported() {
    let harness = r#"
const assert = require("assert");

const missingFromName = renderEntry({
  seq: 15,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_repository: "shop",
  text: "hello",
  queued: false,
  held: false,
});
assert.ok(missingFromName.includes("entry-error"), missingFromName);
assert.ok(missingFromName.includes("from_name"), missingFromName);

const badFromRepo = renderEntry({
  seq: 16,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: 42,
  text: "hello",
  queued: false,
  held: false,
});
assert.ok(badFromRepo.includes("entry-error"), badFromRepo);
assert.ok(badFromRepo.includes("from_repository"), badFromRepo);

const badText = renderEntry({
  seq: 17,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: null,
  queued: false,
  held: false,
});
assert.ok(badText.includes("entry-error"), badText);
assert.ok(badText.includes("text"), badText);

const badQueued = renderEntry({
  seq: 18,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "hello",
  queued: "no",
  held: false,
});
assert.ok(badQueued.includes("entry-error"), badQueued);
assert.ok(badQueued.includes("queued"), badQueued);

const missingHeld = renderEntry({
  seq: 19,
  ts: "2026-01-01T00:00:00Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "hello",
  queued: false,
});
assert.ok(missingHeld.includes("entry-error"), missingHeld);
assert.ok(missingHeld.includes("held"), missingHeld);
"#;
    run_surface_script(harness);
}

#[test]
fn request_card_shows_started_by() {
    let harness = r#"
const assert = require("assert");

const html = renderRequestCard({
  request: "req-peer",
  runs: ["T1"],
  state: "combining",
  started_by: "api",
});
assert.ok(!html.includes("request-validation-error"), html);
assert.ok(html.includes("started by surface api"), html);
"#;
    run_surface_script(harness);
}

#[test]
fn request_card_started_by_is_escaped() {
    let harness = r#"
const assert = require("assert");

const html = renderRequestCard({
  request: "req-xss",
  runs: ["T1"],
  state: "combining",
  started_by: "<img src=x onerror=1>",
});
assert.ok(!html.includes("request-validation-error"), html);
assert.ok(!html.includes("<img"), html);
assert.ok(html.includes("started by surface &lt;img src=x onerror=1&gt;"), html);
"#;
    run_surface_script(harness);
}

#[test]
fn request_card_without_started_by_shows_nothing() {
    let harness = r#"
const assert = require("assert");

const html = renderRequestCard({
  request: "req-local",
  runs: ["T1"],
  state: "combining",
  started_by: null,
});
assert.ok(!html.includes("request-validation-error"), html);
assert.ok(!html.includes("started by surface"), html);
assert.ok(!html.includes("request-started-by"), html);
"#;
    run_surface_script(harness);
}

#[test]
fn request_card_rejects_a_bad_started_by() {
    let harness = r#"
const assert = require("assert");

const withNumber = {
  request: "req-num",
  runs: ["T1"],
  state: "combining",
  started_by: 42,
};
const numberErrors = validateRequestCard(withNumber);
assert.ok(numberErrors.some(e => e.includes("started_by")), JSON.stringify(numberErrors));
const numberHtml = renderRequestCard(withNumber);
assert.ok(numberHtml.includes("request-validation-error"), numberHtml);
assert.ok(numberHtml.includes("started_by"), numberHtml);
assert.ok(!numberHtml.includes("started by surface"), numberHtml);

const withEmpty = {
  request: "req-empty",
  runs: ["T1"],
  state: "combining",
  started_by: "",
};
const emptyErrors = validateRequestCard(withEmpty);
assert.ok(emptyErrors.some(e => e.includes("started_by")), JSON.stringify(emptyErrors));
const emptyHtml = renderRequestCard(withEmpty);
assert.ok(emptyHtml.includes("request-validation-error"), emptyHtml);
assert.ok(emptyHtml.includes("started_by"), emptyHtml);
assert.ok(!emptyHtml.includes("started by surface"), emptyHtml);

const withMissing = {
  request: "req-missing",
  runs: ["T1"],
  state: "combining",
};
const missingErrors = validateRequestCard(withMissing);
assert.ok(missingErrors.some(e => e.includes("started_by")), JSON.stringify(missingErrors));
const missingHtml = renderRequestCard(withMissing);
assert.ok(missingHtml.includes("request-validation-error"), missingHtml);
assert.ok(missingHtml.includes("started_by"), missingHtml);
assert.ok(!missingHtml.includes("started by surface"), missingHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn publish_approval_card_renders_details_and_escapes_script_as_text() {
    let harness = r#"
const assert = require("assert");

const html = renderEntry({
  seq: 42,
  ts: "2026-01-01T00:00:00Z",
  kind: "approval_requested",
  id: "approval-pub-1",
  command: "publish req-42",
  reason: "Ship <script>alert(1)</script>",
  publish: {
    request: "req-42",
    remote_url: "https://github.com/example/repo.git",
    branch: "blyte/req-42",
    base: "main",
    commit: "abcdef1234567890abcdef1234567890abcdef12",
    commits: ["First <b>commit</b>", "Second commit"],
    title: "Ship <script>alert(1)</script>",
    body: "Body with <script>alert('xss')</script> and\nmultiple lines"
  }
});

assert.ok(html.includes("entry-approval-publish"), html);
assert.ok(html.includes("Publish request req-42?"), html);
assert.ok(!html.includes("Command outside the sandbox"), html);
assert.ok(html.includes("https://github.com/example/repo.git"), html);
assert.ok(html.includes("blyte/req-42"), html);
assert.ok(html.includes("main"), html);
assert.ok(html.includes("abcdef1"), html);
assert.ok(!html.includes("abcdef1234567890"), html);
assert.ok(html.includes("First &lt;b&gt;commit&lt;/b&gt;"), html);
assert.ok(html.includes("Second commit"), html);
assert.ok(html.includes("Ship &lt;script&gt;alert(1)&lt;/script&gt;"), html);
assert.ok(html.includes('<pre class="approval-publish-body">Body with &lt;script&gt;alert(&#39;xss&#39;)&lt;/script&gt; and\nmultiple lines</pre>'), html);
assert.ok(!html.includes("<script>"), html);
assert.ok(!html.includes("<b>"), html);
assert.ok(html.includes('data-approval-answer="yes"'), html);
assert.ok(html.includes('data-approval-answer="no"'), html);

const plainHtml = renderEntry({
  seq: 43,
  ts: "2026-01-01T00:00:00Z",
  kind: "approval_requested",
  id: "approval-cmd-1",
  command: "npm install",
  reason: "install deps"
});
assert.ok(plainHtml.includes("Command outside the sandbox"), plainHtml);
assert.ok(!plainHtml.includes("Publish request"), plainHtml);
"#;
    run_surface_script(harness);
}

#[test]
fn land_approval_card_renders_details_and_escapes_script_as_text() {
    let harness = r#"
const assert = require("assert");

const html = renderEntry({
  seq: 44,
  ts: "2026-01-01T00:00:00Z",
  kind: "approval_requested",
  id: "approval-land-1",
  command: "land req-44",
  reason: "Land <script>alert(1)</script>",
  land: {
    request: "req-44",
    pull_request_url: "https://github.com/example/repo/pull/44",
    number: 44,
    title: "Land <script>alert(1)</script>",
    branch: "blyte/req-44",
    base: "main",
    commit: "abcdef1234567890abcdef1234567890abcdef12",
    check_command: "scripts/land.sh --check 44 && <b>ok</b>"
  }
});

assert.ok(html.includes("entry-approval-land"), html);
assert.ok(html.includes("Merge pull request #44"), html);
assert.ok(!html.includes("Command outside the sandbox"), html);
assert.ok(html.includes("Land &lt;script&gt;alert(1)&lt;/script&gt;"), html);
assert.ok(html.includes("https://github.com/example/repo/pull/44"), html);
assert.ok(html.includes("blyte/req-44 → main"), html);
assert.ok(html.includes("abcdef123456"), html);
assert.ok(!html.includes("abcdef1234567"), html);
assert.ok(html.includes("Landing check passed: scripts/land.sh --check 44 &amp;&amp; &lt;b&gt;ok&lt;/b&gt;"), html);
assert.ok(!html.includes("<script>"), html);
assert.ok(!html.includes("<b>"), html);
assert.ok(html.includes('data-approval-answer="yes"'), html);
assert.ok(html.includes('data-approval-answer="no"'), html);
"#;
    run_surface_script(harness);
}

#[test]
fn header_shows_not_a_git_repository_when_session_repository_is_false() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"no-repo-badge\""),
        "surface page must include the no-repo badge element next to repo-name"
    );
    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r#"
assert.strictEqual(
  renderNoRepoNotice(false),
  "not a git repository: runs edit this folder in place; combining and publishing are off"
);
assert.strictEqual(renderNoRepoNotice(true), "");
assert.strictEqual(renderNoRepoNotice(undefined), "");

applySessionState({
  session_id: "surface-1",
  surface_name: "notes",
  repo: "notes",
  repository: false,
  started_at: 1700000000,
  model: "gemini-4-neon",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
}, true);
assert.strictEqual(elements["surface-switcher"].textContent, "notes");
assert.strictEqual(
  elements["no-repo-badge"].innerHTML,
  "not a git repository: runs edit this folder in place; combining and publishing are off"
);
assert.strictEqual(elements["no-repo-badge"].hidden, false);

applySessionState({
  session_id: "surface-1",
  surface_name: "notes",
  repo: "notes",
  repository: true,
  started_at: 1700000000,
  model: "gemini-4-neon",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
}, true);
assert.strictEqual(elements["no-repo-badge"].innerHTML, "");
assert.strictEqual(elements["no-repo-badge"].hidden, true);
"#
    );
    run_surface_script(&harness);
}

#[test]
fn surface_page_has_an_activity_tab() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"mode-activity\""),
        "surface page must contain id=\"mode-activity\""
    );
    assert!(
        html.contains("id=\"activity\""),
        "surface page must contain id=\"activity\""
    );

    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r#"
const tabIds = ["mode-design", "mode-review", "mode-activity"];
const paneIds = ["conversation", "review-wrap", "activity"];

for (const id of tabIds) {
  const el = document.getElementById(id);
  const tracked = new Set();
  el.classList = {
    toggle(name, force) {
      if (force) tracked.add(name);
      else tracked.delete(name);
    },
    add(name) { tracked.add(name); },
    remove(name) { tracked.delete(name); },
    contains(name) { return tracked.has(name); },
  };
}

function assertOnlyActive(expectedTab, expectedPane) {
  for (const id of tabIds) {
    const el = document.getElementById(id);
    const isExpected = id === expectedTab;
    assert.strictEqual(el.classList.contains("active"), isExpected, id + " active class");
    assert.strictEqual(el.getAttribute("aria-selected"), isExpected ? "true" : "false", id + " aria-selected");
  }
  for (const id of paneIds) {
    const el = document.getElementById(id);
    assert.strictEqual(el.hidden, id !== expectedPane, id + " hidden");
  }
}

renderModeChrome();
assertOnlyActive("mode-design", "conversation");

switchMode("review");
assertOnlyActive("mode-review", "review-wrap");

switchMode("activity");
assertOnlyActive("mode-activity", "activity");

switchMode("design");
assertOnlyActive("mode-design", "conversation");
"#
    );
    run_surface_script(&harness);
}

#[test]
fn surface_page_summarises_activity_in_the_chat() {
    let html = load_surface_html();
    assert!(
        html.contains("activity-summary"),
        "surface page must contain activity-summary"
    );
    assert!(
        html.contains("function activitySummaryText("),
        "surface page must define activitySummaryText"
    );

    let harness = r#"
const assert = require("assert");
const ts = "2026-01-01T00:00:00Z";

assert.strictEqual(
  activitySummaryText([
    { seq: 1, ts, kind: "tool_started", name: "bash", input: "ls" },
    { seq: 2, ts, kind: "tool_finished", name: "bash", summary: "exit 0", is_error: false },
    { seq: 3, ts, kind: "tool_started", name: "bash", input: "cargo test" },
    { seq: 4, ts, kind: "tool_finished", name: "bash", summary: "exit 1", is_error: true },
    { seq: 5, ts, kind: "tool_started", name: "read", input: "src/lib.rs" },
    { seq: 6, ts, kind: "tool_finished", name: "read", summary: "ok", is_error: false },
  ]),
  "2 commands · 1 file read · 1 failed"
);

assert.strictEqual(
  activitySummaryText([
    { seq: 1, ts, kind: "tool_started", name: "bash", input: "echo hi" },
    { seq: 2, ts, kind: "tool_finished", name: "bash", summary: "exit 0", is_error: false },
    { seq: 3, ts, kind: "tool_started", name: "write", input: "a.rs" },
    { seq: 4, ts, kind: "tool_finished", name: "write", summary: "ok", is_error: false },
    { seq: 5, ts, kind: "tool_started", name: "edit", input: "b.rs" },
    { seq: 6, ts, kind: "tool_finished", name: "edit", summary: "ok", is_error: false },
    { seq: 7, ts, kind: "tool_started", name: "blyte", input: '{"args":["wait","--any","T1"]}' },
    { seq: 8, ts, kind: "tool_finished", name: "blyte", summary: "exit 2", is_error: true },
    { seq: 9, ts, kind: "tool_started", name: "blyte", input: '{"args":["status"]}' },
    { seq: 10, ts, kind: "tool_finished", name: "blyte", summary: "exit 0", is_error: false },
    { seq: 11, ts, kind: "tool_started", name: "custom_probe", input: "x" },
    { seq: 12, ts, kind: "tool_finished", name: "custom_probe", summary: "ok", is_error: false },
  ]),
  "1 command · 2 files changed · 2 blyte · 1 custom_probe"
);

assert.strictEqual(activitySummaryText([]), "");
"#;
    run_surface_script(harness);
}

#[test]
fn activity_tab_groups_model_work_and_chat_shows_live_and_final_summary() {
    let harness = r#"
const assert = require("assert");
const ts = "2026-01-01T12:34:56Z";

function makeNode(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const replyMatch = html.match(/data-activity-reply="([^"]*)"/);
  const statusMatch = html.match(/<span class="([^"]*tool-status[^"]*)">([^<]*)<\/span>/);
  const statusEl = statusMatch ? { className: statusMatch[1], textContent: statusMatch[2] } : null;
  const textMatch = html.match(/^<[^>]+>([^<]*)<\/[^>]+>$/);
  const classes = new Set();
  const classMatch = html.match(/class="([^"]*)"/);
  if (classMatch) {
    for (const c of classMatch[1].split(/\s+/)) {
      if (c) classes.add(c);
    }
  }
  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    replyId: replyMatch ? replyMatch[1] : null,
    textContent: textMatch ? textMatch[1] : "",
    statusEl,
    scrolled: false,
    classList: {
      toggle(name, force) {
        if (force) classes.add(name);
        else classes.delete(name);
      },
      contains(name) { return classes.has(name); },
    },
    hasAttribute(name) {
      if (name === "data-seq") return this.seq !== null;
      if (name === "data-activity-reply") return this.replyId !== null;
      return false;
    },
    getAttribute(name) {
      if (name === "data-seq") return this.seq;
      if (name === "data-activity-reply") return this.replyId;
      return null;
    },
    querySelector(sel) {
      if (sel === ".tool-status") return this.statusEl;
      return null;
    },
    scrollIntoView() { this.scrolled = true; },
  };
}

function makePane(id) {
  const attrs = new Map();
  const classes = new Set();
  return {
    id,
    children: [],
    hidden: false,
    innerHTML: "",
    textContent: "",
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    style: {},
    dataset: {},
    classList: {
      toggle(name, force) {
        if (force) classes.add(name);
        else classes.delete(name);
      },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    setAttribute(name, val) { attrs.set(name, String(val)); },
    getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      if (sel === ".thread-empty") return null;
      if (sel === ".metric-val") return { textContent: "" };
      const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (seqM) return this.children.find(c => c.seq === seqM[1]) || null;
      const replyM = sel.match(/^\[data-activity-reply="([^"]+)"\]$/);
      if (replyM) return this.children.find(c => c.replyId === replyM[1]) || null;
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const elements = {};
global.document = {
  getElementById(id) {
    if (!elements[id]) elements[id] = makePane(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeNode(this._inner) }; },
      };
    }
    return makePane(tag);
  },
};

const threadEl = document.getElementById("conversation-thread");
const activityEl = document.getElementById("activity");

const longPrompt = "Investigate why the parser rejects nested brackets when running integration tests across every crate in the workspace";

applyLogEntries([
  { seq: 1, ts, kind: "user_message", text: longPrompt, reports: [], queued: false },
  { seq: 2, ts, kind: "turn", n: 1, text: "", input_tokens: 10, output_tokens: 5, cost_usd: 0.01 },
  { seq: 3, ts, kind: "tool_started", name: "bash", input: "cargo test -p parser" },
]);

const summaryBtn = threadEl.children.find(c => c.classList.contains("activity-summary"));
assert.ok(summaryBtn, "chat must show activity-summary button while running");
assert.strictEqual(summaryBtn.textContent, "working · bash cargo test -p parser");
assert.ok(summaryBtn.classList.contains("activity-summary-running"));

applyLogEntries([
  { seq: 4, ts, kind: "tool_finished", name: "bash", summary: "exit 1", is_error: true },
  { seq: 5, ts, kind: "tool_started", name: "read", input: "src/parser.rs" },
  { seq: 6, ts, kind: "tool_finished", name: "read", summary: "120 lines", is_error: false },
  { seq: 7, ts, kind: "tool_started", name: "bash", input: "cargo test" },
]);

assert.strictEqual(summaryBtn.textContent, "working · bash cargo test");

applyLogEntries([
  { seq: 8, ts, kind: "tool_finished", name: "bash", summary: "exit 0", is_error: false },
  { seq: 9, ts, kind: "retry", attempt: 1, max: 3, wait_ms: 1000, reason: "overloaded" },
  { seq: 10, ts, kind: "turn", n: 2, text: "Found and explained the issue.", input_tokens: 20, output_tokens: 15, cost_usd: 0.02 },
  { seq: 11, ts, kind: "idle", turns: 2, cost_usd: 0.03, seconds: 2.5 },
  { seq: 12, ts, kind: "model_changed", model: "claude-opus" },
  { seq: 13, ts, kind: "effort_changed", effort: "high" },
  { seq: 14, ts, kind: "decision", run: "T1", action: "accept", note: null },
]);

assert.strictEqual(summaryBtn.textContent, "2 commands · 1 file read · 1 failed");
assert.ok(!summaryBtn.classList.contains("activity-summary-running"));

const summaryIdx = threadEl.children.indexOf(summaryBtn);
const replyIdx = threadEl.children.findIndex(c => c.html.includes("Found and explained the issue."));
assert.ok(summaryIdx > 0 && replyIdx > summaryIdx, "activity-summary must appear before the reply text");

assert.ok(!threadEl.children.some(c => c.html.includes("entry-tool")));
assert.ok(!threadEl.children.some(c => c.html.includes("entry-retry")));
assert.ok(!threadEl.children.some(c => c.html.includes("conversation model · turn")));
assert.ok(!threadEl.children.some(c => c.html.includes("model changed to")));
assert.ok(!threadEl.children.some(c => c.html.includes("effort changed to")));
assert.ok(!threadEl.children.some(c => c.html.includes("decision on T1")));
assert.ok(threadEl.children.some(c => c.html.includes("2 turns · USD 0.03 · 2.5 s")));

const heading = activityEl.children.find(c => c.classList.contains("activity-heading"));
assert.ok(heading, "activity pane must group entries under a heading");
assert.ok(heading.html.includes(longPrompt.slice(0, 80)), heading.html);
assert.ok(heading.html.includes("activity-heading-time"), heading.html);
assert.ok(activityEl.children.some(c => c.html.includes("conversation model · turn 1")));
assert.ok(activityEl.children.some(c => c.html.includes("conversation model · turn 2")));
assert.ok(activityEl.children.some(c => c.html.includes("entry-tool")));
assert.ok(activityEl.children.some(c => c.html.includes("entry-retry")));
assert.ok(activityEl.children.some(c => c.html.includes("model changed to claude-opus")));
assert.ok(activityEl.children.some(c => c.html.includes("effort changed to high")));
assert.ok(activityEl.children.some(c => c.html.includes("decision on T1: accept")));

switchMode("activity", summaryBtn.replyId);
assert.strictEqual(elements["activity"].hidden, false);
assert.strictEqual(elements["conversation"].hidden, true);
assert.strictEqual(heading.scrolled, true);

applyLogEntries([
  { seq: 20, ts, kind: "user_message", text: "Thanks!", reports: [], queued: false },
  { seq: 21, ts, kind: "turn", n: 1, text: "You are welcome.", input_tokens: 5, output_tokens: 5, cost_usd: 0.0 },
  { seq: 22, ts, kind: "idle", turns: 1, cost_usd: 0.0, seconds: 0.4 },
]);
  assert.strictEqual(
  threadEl.children.filter(c => c.classList.contains("activity-summary")).length,
  1
);
"#;
    run_surface_script(harness);
}

#[test]
fn activity_feed_orders_most_recent_at_top_on_initial_load_and_live_updates() {
    let harness = r#"
const assert = require("assert");
const ts = 1700000000;

function makeNode(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const replyMatch = html.match(/data-activity-reply="([^"]*)"/);
  const clsMatch = html.match(/class="([^"]*)"/);
  const classes = new Set(clsMatch ? clsMatch[1].split(/\s+/).filter(Boolean) : []);
  const statusMatch = html.match(/<span class="([^"]*tool-status[^"]*)">([^<]*)<\/span>/);
  const statusEl = statusMatch ? { className: statusMatch[1], textContent: statusMatch[2] } : null;
  const textMatch = html.match(/>([^<]*)<\/button>$/);
  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    replyId: replyMatch ? replyMatch[1] : null,
    statusEl,
    textContent: textMatch ? textMatch[1] : "",
    scrolled: false,
    classList: {
      toggle(name, force) {
        if (force) classes.add(name);
        else classes.delete(name);
      },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    hasAttribute(name) {
      if (name === "data-seq") return this.seq !== null;
      if (name === "data-activity-reply") return this.replyId !== null;
      return false;
    },
    getAttribute(name) {
      if (name === "data-seq") return this.seq;
      if (name === "data-activity-reply") return this.replyId;
      return null;
    },
    querySelector(sel) {
      if (sel === ".tool-status") return this.statusEl;
      return null;
    },
    scrollIntoView() { this.scrolled = true; },
  };
}

function makePane(id) {
  const classes = new Set();
  const attrs = new Map();
  return {
    id,
    hidden: id === "activity",
    children: [],
    scrollHeight: 600,
    scrollTop: 0,
    clientHeight: 100,
    style: {},
    dataset: {},
    classList: {
      toggle(name, force) {
        if (force) classes.add(name);
        else classes.delete(name);
      },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    setAttribute(name, val) { attrs.set(name, String(val)); },
    getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      if (sel === ".thread-empty") return null;
      if (sel === ".metric-val") return { textContent: "" };
      const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (seqM) return this.children.find(c => c.seq === seqM[1]) || null;
      const replyM = sel.match(/^\[data-activity-reply="([^"]+)"\]$/);
      if (replyM) return this.children.find(c => c.replyId === replyM[1]) || null;
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const elements = {};
global.document = {
  getElementById(id) {
    if (!elements[id]) elements[id] = makePane(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeNode(this._inner) }; },
      };
    }
    return makePane(tag);
  },
};

const activityEl = document.getElementById("activity");

function visibleActivityNodes() {
  return activityEl.children.filter(c => !c.classList.contains("entry-tool-matched"));
}

function visibleNonHeadingSeqs() {
  return visibleActivityNodes()
    .filter(c => !c.classList.contains("activity-heading"))
    .map(c => Number(c.seq));
}

applyLogEntries([
  { seq: 1, ts, kind: "user_message", text: "First prompt", reports: [], queued: false },
  { seq: 2, ts, kind: "turn", n: 1, text: "", input_tokens: 10, output_tokens: 5, cost_usd: 0.01 },
  { seq: 3, ts, kind: "tool_started", name: "bash", input: "echo first" },
  { seq: 4, ts, kind: "tool_finished", name: "bash", summary: "ok", is_error: false },
  { seq: 5, ts, kind: "tool_started", name: "read", input: "src/first.rs" },
  { seq: 6, ts, kind: "tool_finished", name: "read", summary: "10 lines", is_error: false },
  { seq: 7, ts, kind: "turn", n: 2, text: "First answer", input_tokens: 12, output_tokens: 8, cost_usd: 0.01 },
  { seq: 8, ts, kind: "idle", turns: 2, cost_usd: 0.02, seconds: 1.0 },
  { seq: 9, ts, kind: "model_changed", model: "claude-opus" },
  { seq: 10, ts, kind: "decision", run: "T1", action: "accept", note: null },
  { seq: 11, ts, kind: "user_message", text: "Second prompt", reports: [], queued: false },
  { seq: 12, ts, kind: "turn", n: 1, text: "", input_tokens: 15, output_tokens: 5, cost_usd: 0.01 },
  { seq: 13, ts, kind: "tool_started", name: "bash", input: "cargo test" },
  { seq: 14, ts, kind: "tool_finished", name: "bash", summary: "passed", is_error: false },
  { seq: 15, ts, kind: "idle", turns: 1, cost_usd: 0.01, seconds: 0.8 },
], { isReplay: true });

assert.strictEqual(activityEl.scrollTop, 0, "initial activity load must stay at top, not scroll to bottom");

const initialVisible = visibleActivityNodes();
assert.ok(initialVisible[0].classList.contains("activity-heading"));
assert.ok(initialVisible[0].html.includes("Second prompt"), initialVisible[0].html);
assert.strictEqual(initialVisible[1].seq, "13");
assert.ok(initialVisible[1].html.includes("cargo test"));
assert.strictEqual(initialVisible[1].statusEl.textContent, "passed");
assert.strictEqual(initialVisible[2].seq, "12");
assert.strictEqual(initialVisible[3].seq, "10");
assert.ok(initialVisible[3].html.includes("decision on T1: accept"));
assert.strictEqual(initialVisible[4].seq, "9");
assert.ok(initialVisible[4].html.includes("model changed to claude-opus"));
assert.ok(initialVisible[5].classList.contains("activity-heading"));
assert.ok(initialVisible[5].html.includes("First prompt"), initialVisible[5].html);
assert.strictEqual(initialVisible[6].seq, "7");
assert.strictEqual(initialVisible[7].seq, "5");
assert.strictEqual(initialVisible[8].seq, "3");
assert.strictEqual(initialVisible[9].seq, "2");
assert.deepStrictEqual(visibleNonHeadingSeqs(), [13, 12, 10, 9, 7, 5, 3, 2]);

activityEl.scrollTop = 20;
activityEl.scrollHeight = 800;
applyLogEntries([
  { seq: 16, ts, kind: "effort_changed", effort: "high" },
]);
assert.strictEqual(activityEl.scrollTop, 0, "near-top activity view should snap to top on live arrival");
assert.strictEqual(visibleActivityNodes()[0].seq, "16");
assert.ok(visibleActivityNodes()[0].html.includes("effort changed to high"));

activityEl.scrollTop = 240;
activityEl.scrollHeight = 900;
applyLogEntries([
  { seq: 17, ts, kind: "user_message", text: "Third prompt", reports: [], queued: false },
  { seq: 18, ts, kind: "turn", n: 1, text: "", input_tokens: 10, output_tokens: 4, cost_usd: 0.01 },
  { seq: 19, ts, kind: "tool_started", name: "bash", input: "git status" },
]);
assert.strictEqual(activityEl.scrollTop, 240, "scrolled-down activity view must not force-scroll on live arrival");

const afterThirdStart = visibleActivityNodes();
assert.ok(afterThirdStart[0].classList.contains("activity-heading"));
assert.ok(afterThirdStart[0].html.includes("Third prompt"), afterThirdStart[0].html);
assert.strictEqual(afterThirdStart[1].seq, "19");
assert.ok(afterThirdStart[1].html.includes("git status"));
assert.strictEqual(afterThirdStart[2].seq, "18");
assert.strictEqual(afterThirdStart[3].seq, "16");

applyLogEntries([
  { seq: 20, ts, kind: "tool_finished", name: "bash", summary: "clean", is_error: false },
  { seq: 21, ts, kind: "decision", run: "T2", action: "reject", note: null },
  { seq: 22, ts, kind: "tool_started", name: "read", input: "README.md" },
]);

const afterMoreLive = visibleActivityNodes();
assert.ok(afterMoreLive[0].classList.contains("activity-heading"));
assert.ok(afterMoreLive[0].html.includes("Third prompt"));
assert.strictEqual(afterMoreLive[1].seq, "22");
assert.ok(afterMoreLive[1].html.includes("README.md"));
assert.strictEqual(afterMoreLive[2].seq, "21");
assert.ok(afterMoreLive[2].html.includes("decision on T2: reject"));
assert.strictEqual(afterMoreLive[3].seq, "19");
assert.strictEqual(afterMoreLive[3].statusEl.textContent, "clean");
assert.deepStrictEqual(visibleNonHeadingSeqs(), [22, 21, 19, 18, 16, 13, 12, 10, 9, 7, 5, 3, 2]);
"#;
    run_surface_script(harness);
}

#[test]
fn undo_button_renders_only_for_finished_not_undone_in_place_run_with_changed_files() {
    let html = load_surface_html();
    assert!(
        !html.contains("window.confirm("),
        "undo confirmation must happen in the page, not via a browser dialog"
    );
    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r##"
function baseRun(overrides) {
  return Object.assign({
    key: "notes/T1",
    id: "T1",
    repo: "notes",
    title: "Edit notes",
    task: "edit notes",
    outcome: "finished",
    research: false,
    checks_recorded: true,
    combined: false,
    started_at: 1700000000,
    finished_at: 1700000060,
    turns: 2,
    cost_usd: 0.01,
    plan_file: null,
    plan_task: null,
    final_message: "done",
    group: null,
    verdict: null,
    verdict_notes: null,
    verdict_ts: null,
    report: null,
    card: "clean",
    flags: [],
    changed_files: ["notes.txt"],
    commits: [],
    hold: null,
  }, overrides);
}

const inPlaceClean = baseRun({ key: "notes/T1", id: "T1", in_place: true, undone: false });
const inPlaceException = baseRun({
  key: "notes/T2",
  id: "T2",
  card: "exception",
  outcome: "failed",
  flags: ["outcome failed: review in depth"],
  in_place: true,
  undone: false,
});
const inPlaceUndone = baseRun({ key: "notes/T3", id: "T3", in_place: true, undone: true });
const inPlaceNoChanges = baseRun({ key: "notes/T4", id: "T4", in_place: true, undone: false, changed_files: [] });
const inPlaceResearch = baseRun({
  key: "notes/R1",
  id: "R1",
  research: true,
  card: "research",
  report: "# Report",
  in_place: true,
  undone: false,
  changed_files: ["notes.txt"],
});
const repoRun = baseRun({ key: "repo/T5", id: "T5", changed_files: ["README.md"] });

const payloadErr = validateRuns({
  generated_at: 1700000100,
  repo: "notes",
  running: [],
  runs: [inPlaceClean, inPlaceException, inPlaceUndone, inPlaceNoChanges, inPlaceResearch, repoRun],
  skipped: [],
});
assert.strictEqual(payloadErr, null, "validateRuns should accept in_place and undone flags");

assert.ok(renderRunCard(inPlaceClean).includes('data-undo-run="notes/T1"'), "clean in-place run with changes gets Undo button");
assert.ok(renderRunCard(inPlaceException).includes('data-undo-run="notes/T2"'), "exception in-place run with changes gets Undo button");
assert.ok(!renderRunCard(inPlaceUndone).includes("data-undo-run"), "undone in-place run has no Undo button");
assert.ok(!renderRunCard(inPlaceNoChanges).includes("data-undo-run"), "in-place run without changed files has no Undo button");
assert.ok(!renderRunCard(inPlaceResearch).includes("data-undo-run"), "research run has no Undo button");
assert.ok(!renderRunCard(repoRun).includes("data-undo-run"), "repository run has no Undo button");

pendingUndoConfirm.add(inPlaceClean.key);
const confirmHtml = renderRunCard(inPlaceClean);
assert.ok(confirmHtml.includes('data-undo-confirm="notes/T1"'), "in-page undo confirmation should render");
assert.ok(confirmHtml.includes('data-confirm-undo="notes/T1"'), "confirm button should render");
assert.ok(confirmHtml.includes('data-cancel-undo="notes/T1"'), "cancel button should render");
pendingUndoConfirm.delete(inPlaceClean.key);

undoResults.set(inPlaceClean.key, { ok: true, message: "restored notes.txt" });
assert.ok(renderRunCard(inPlaceClean).includes("restored notes.txt"), "undo result lines should render");
undoResults.set(inPlaceClean.key, { ok: false, message: "changed since run T1 ended: notes.txt" });
assert.ok(renderRunCard(inPlaceClean).includes("changed since run T1 ended: notes.txt"), "undo refusal should render");
"##
    );
    run_surface_script(&harness);
}

#[test]
fn post_undo_records_error_and_closes_confirm_on_network_failure() {
    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r##"
(async () => {
  const inPlaceClean = {
    key: "notes/T1",
    id: "T1",
    repo: "notes",
    title: "Edit notes",
    task: "edit notes",
    outcome: "finished",
    research: false,
    checks_recorded: true,
    combined: false,
    started_at: 1700000000,
    finished_at: 1700000060,
    turns: 2,
    cost_usd: 0.01,
    plan_file: null,
    plan_task: null,
    final_message: "done",
    group: null,
    verdict: null,
    verdict_notes: null,
    verdict_ts: null,
    report: null,
    card: "clean",
    flags: [],
    changed_files: ["notes.txt"],
    commits: [],
    hold: null,
    in_place: true,
    undone: false,
  };
  liveRuns = {
    generated_at: 1700000100,
    repo: "notes",
    running: [],
    runs: [inPlaceClean],
    skipped: [],
  };
  surfaceToken = "test-token";
  pendingUndoConfirm.add(inPlaceClean.key);
  fetchWithRetry = async () => {
    throw new Error("network down");
  };
  const ok = await postUndo(inPlaceClean.key);
  assert.strictEqual(ok, false);
  assert.strictEqual(pendingUndoConfirm.has(inPlaceClean.key), false);
  assert.strictEqual(undoInFlight.has(inPlaceClean.key), false);
  const result = undoResults.get(inPlaceClean.key);
  assert.ok(result && result.ok === false, "undoResults should record error");
  assert.ok(result.message.includes("network down"), "message=" + result.message);
  assert.ok(renderRunCard(inPlaceClean).includes("network down"));
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##
    );
    run_surface_script(&harness);
}

#[test]
fn page_supports_attachments_and_paste_markers() {
    let html = load_surface_html();
    for needle in [
        "/api/session/attachments",
        "function pasteMarker(",
        "function needsPasteMarker(",
        "function imageMarker(",
        "addEventListener(\"drop\"",
        "addEventListener(\"paste\"",
    ] {
        assert!(html.contains(needle), "surface page must contain {needle}");
    }
}

#[test]
fn paste_and_image_marker_functions_follow_contract() {
    let harness = r#"
const assert = require("node:assert");

const fourLinesOfTen = "1234567890\n1234567890\n1234567890\n1234567890";
assert.strictEqual(needsPasteMarker(fourLinesOfTen), false);
assert.strictEqual(needsPasteMarker("a\nb\nc\nd\ne"), true);
assert.strictEqual(needsPasteMarker("a".repeat(800)), false);
assert.strictEqual(needsPasteMarker("a".repeat(801)), true);
assert.strictEqual(pasteMarker(1, "a\nb\nc\nd\ne"), "[Pasted text #1 +5 lines]");
assert.strictEqual(imageMarker(1), "[Image #1]");
assert.strictEqual(imageMarker(2), "[Image #2]");
"#;
    run_surface_script(harness);
}

#[test]
fn drop_paste_upload_chips_and_submit_flow() {
    let harness = r#"
const assert = require("node:assert");

(async () => {
  const elements = {};
  const listeners = new Map();
  function makeStub(id) {
    const classes = new Set();
    const el = {
      id,
      value: "",
      selectionStart: 0,
      selectionEnd: 0,
      style: {},
      scrollHeight: 0,
      hidden: false,
      disabled: false,
      innerHTML: "",
      textContent: "",
      classList: {
        toggle(name, force) {
          if (force) classes.add(name);
          else classes.delete(name);
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
        contains(name) { return classes.has(name); },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      addEventListener(type, fn) {
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return el;
  }

  const docListeners = new Map();
  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    getElementById(id) {
      if (!elements[id]) elements[id] = makeStub(id);
      return elements[id];
    },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const calls = [];
  global.fetch = async (url, options) => {
    calls.push({ url, options });
    if (url.startsWith("/api/session/attachments?name=huge.png")) {
      return {
        ok: false,
        status: 413,
        async text() { return "huge.png is larger than the 10 MiB limit for one file"; },
      };
    }
    if (url.startsWith("/api/session/attachments?name=shot.png")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return { id: "a1", name: "shot.png", mime_type: "image/png", size: 2048, image: true };
        },
      };
    }
    if (url.startsWith("/api/session/attachments?name=notes.txt")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return { id: "a2", name: "notes.txt", mime_type: "application/octet-stream", size: 512, image: false };
        },
      };
    }
    if (url === "/api/session/messages") {
      return {
        ok: true,
        status: 200,
        async json() { return { seq: 11 }; },
      };
    }
    throw new Error("unexpected url: " + url);
  };

  surfaceToken = "secret-token";
  bindEvents();

  const conv = document.getElementById("conversation");
  const dragEnterHandlers = docListeners.get("dragenter") || [];
  assert.ok(dragEnterHandlers.length > 0);
  let dragPrevented = false;
  dragEnterHandlers[0]({
    dataTransfer: { types: ["Files"] },
    preventDefault() { dragPrevented = true; },
  });
  assert.strictEqual(dragPrevented, true);
  assert.strictEqual(conv.classList.contains("drop-active"), true);

  const dropHandlers = docListeners.get("drop") || [];
  assert.ok(dropHandlers.length > 0);
  let dropPrevented = false;
  dropHandlers[0]({
    dataTransfer: {
      files: [
        { name: "shot.png", type: "image/png" },
        { name: "huge.png", type: "image/png" },
        { name: "notes.txt", type: "text/plain" },
      ],
    },
    preventDefault() { dropPrevented = true; },
  });
  assert.strictEqual(dropPrevented, true);
  assert.strictEqual(conv.classList.contains("drop-active"), false);
  await new Promise(resolve => setTimeout(resolve, 20));

  assert.strictEqual(calls[0].options.headers["X-Blyte-Token"], "secret-token");
  const chipsEl = document.getElementById("attached-reports");
  assert.strictEqual(chipsEl.hidden, false);
  assert.ok(chipsEl.innerHTML.includes("[Image #1]"), chipsEl.innerHTML);
  assert.ok(chipsEl.innerHTML.includes("[File notes.txt]"), chipsEl.innerHTML);
  assert.ok(!chipsEl.innerHTML.includes("huge.png"), chipsEl.innerHTML);

  const errEl = document.getElementById("composer-error");
  assert.strictEqual(errEl.hidden, false);
  assert.ok(errEl.textContent.includes("10 MiB limit"), errEl.textContent);

  const input = document.getElementById("conversation-input");
  input.value = "";
  await submitMessage();

  const msgCall1 = calls.find(c => c.url === "/api/session/messages");
  assert.ok(msgCall1, "empty text with attachments must send");
  const body1 = JSON.parse(msgCall1.options.body);
  assert.strictEqual(body1.text, "[Image #1]\n[File notes.txt]");
  assert.deepStrictEqual(body1.attachments, ["a1", "a2"]);
  assert.deepStrictEqual(body1.pastes, []);
  assert.strictEqual(pendingAttachments.length, 0);
  assert.strictEqual(chipsEl.hidden, true);

  const pasteHandlers = listeners.get("conversation-input:paste") || [];
  assert.ok(pasteHandlers.length > 0);

  let shortPrevented = false;
  pasteHandlers[0]({
    clipboardData: {
      files: [],
      items: [],
      getData() { return "short text"; },
    },
    preventDefault() { shortPrevented = true; },
  });
  assert.strictEqual(shortPrevented, false);
  assert.strictEqual(pendingPastes.size, 0);

  input.value = "Check ";
  input.selectionStart = 6;
  input.selectionEnd = 6;
  const fiveLines = "a\nb\nc\nd\ne";
  let longPrevented = false;
  pasteHandlers[0]({
    clipboardData: {
      files: [],
      items: [],
      getData() { return fiveLines; },
    },
    preventDefault() { longPrevented = true; },
  });
  assert.strictEqual(longPrevented, true);
  assert.strictEqual(input.value, "Check [Pasted text #1 +5 lines]");
  assert.strictEqual(pendingPastes.size, 1);

  input.value = "Check ";
  const inputHandlers = listeners.get("conversation-input:input") || [];
  assert.ok(inputHandlers.length > 0);
  inputHandlers[0]();
  assert.strictEqual(pendingPastes.size, 0);

  input.selectionStart = 6;
  input.selectionEnd = 6;
  pasteHandlers[0]({
    clipboardData: {
      files: [],
      items: [],
      getData() { return fiveLines; },
    },
    preventDefault() {},
  });
  assert.strictEqual(input.value, "Check [Pasted text #2 +5 lines]");

  await uploadAttachmentFiles([{ name: "shot.png", type: "image/png" }]);
  input.value = "See [Image #1] and [Pasted text #2 +5 lines]";
  calls.length = 0;
  await submitMessage();

  const msgCall2 = calls.find(c => c.url === "/api/session/messages");
  assert.ok(msgCall2);
  const body2 = JSON.parse(msgCall2.options.body);
  assert.strictEqual(body2.text, "See [Image #1] and [Pasted text #2 +5 lines]");
  assert.deepStrictEqual(body2.attachments, ["a1"]);
  assert.deepStrictEqual(body2.pastes, [{ n: 2, text: fiveLines }]);
  assert.strictEqual(pendingPastes.size, 0);
  assert.strictEqual(pendingAttachments.length, 0);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn conversation_renders_and_toggles_user_message_markers() {
    let harness = r#"
const assert = require("node:assert");

(async () => {
  const oldHtml = renderEntry({
    seq: 1,
    ts: 1000,
    kind: "user_message",
    text: "plain hello",
    reports: [],
    queued: false,
  });
  assert.ok(oldHtml.includes("plain hello"), oldHtml);
  assert.ok(!oldHtml.includes("msg-marker-btn"), oldHtml);
  assert.ok(!oldHtml.includes("msg-attachment-preview"), oldHtml);

  const badAttHtml = renderEntry({
    seq: 2,
    ts: 1000,
    kind: "user_message",
    text: "bad",
    reports: [],
    queued: false,
    attachments: [{ id: 123 }],
  });
  assert.ok(badAttHtml.includes("invalid field attachments"), badAttHtml);

  const badPasteHtml = renderEntry({
    seq: 3,
    ts: 1000,
    kind: "user_message",
    text: "bad",
    reports: [],
    queued: false,
    pastes: [{ n: 0, text: "nope" }],
  });
  assert.ok(badPasteHtml.includes("invalid field pastes"), badPasteHtml);

  const fullPasteText = "line1\nline2\nline3\nline4\nline5";
  const newHtml = renderEntry({
    seq: 10,
    ts: 1000,
    kind: "user_message",
    text: "Look [Pasted text #1 +5 lines]\n[Image #1]\n[Image #2]\n[File notes.txt]",
    reports: [],
    queued: false,
    attachments: [
      { id: "a1", name: "one.png", mime_type: "image/png", size: 1024, image: true },
      { id: "a2", name: "two.png", mime_type: "image/png", size: 2048, image: true },
      { id: "a3", name: "notes.txt", mime_type: "application/octet-stream", size: 512, image: false },
    ],
    pastes: [{ n: 1, text: fullPasteText }],
  });
  assert.ok(newHtml.includes('data-marker-kind="paste"'), newHtml);
  assert.ok(newHtml.includes('data-marker-kind="image"'), newHtml);
  assert.ok(newHtml.includes('data-attachment-id="a1"'), newHtml);
  assert.ok(newHtml.includes('data-attachment-id="a2"'), newHtml);
  assert.ok(newHtml.includes('data-marker-kind="file"'), newHtml);
  assert.ok(newHtml.includes("[Pasted text #1 +5 lines]"), newHtml);
  assert.ok(newHtml.includes("[Image #1]"), newHtml);
  assert.ok(newHtml.includes("[Image #2]"), newHtml);
  assert.ok(newHtml.includes("[File notes.txt]"), newHtml);

  function makeDomEl(tag) {
    const attrs = new Map();
    const classes = new Set();
    const el = {
      tagName: tag.toUpperCase(),
      children: [],
      parentNode: null,
      hidden: false,
      src: "",
      alt: "",
      dataset: {},
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      get className() { return Array.from(classes).join(" "); },
      set className(v) {
        classes.clear();
        for (const c of String(v).split(/\s+/).filter(Boolean)) classes.add(c);
      },
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      appendChild(child) {
        child.parentNode = this;
        this.children.push(child);
        return child;
      },
      remove() {
        if (!this.parentNode) return;
        const idx = this.parentNode.children.indexOf(this);
        if (idx !== -1) this.parentNode.children.splice(idx, 1);
        this.parentNode = null;
      },
      get nextElementSibling() {
        if (!this.parentNode) return null;
        const idx = this.parentNode.children.indexOf(this);
        return idx >= 0 && idx + 1 < this.parentNode.children.length
          ? this.parentNode.children[idx + 1]
          : null;
      },
      insertAdjacentElement(pos, node) {
        if (pos === "afterend" && this.parentNode) {
          const idx = this.parentNode.children.indexOf(this);
          node.parentNode = this.parentNode;
          this.parentNode.children.splice(idx + 1, 0, node);
        }
      },
    };
    return el;
  }

  global.document = {
    createElement(tag) { return makeDomEl(tag); },
    getElementById() { return null; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const createdUrls = [];
  const revokedUrls = [];
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  URL.createObjectURL = (blob) => {
    const u = "blob:test-" + (createdUrls.length + 1) + "-" + blob.tag;
    createdUrls.push(u);
    return u;
  };
  URL.revokeObjectURL = (u) => {
    revokedUrls.push(u);
  };

  const fetched = [];
  global.fetch = async (url, opts) => {
    fetched.push({ url, opts });
    return {
      ok: true,
      status: 200,
      async blob() { return { tag: url.split("/").pop() }; },
    };
  };

  try {
    surfaceToken = "tok-xyz";
    const entryEl = makeDomEl("div");
    entryEl.className = "entry msg-line user";
    const textWrap = makeDomEl("div");
    const pasteBtn = makeDomEl("button");
    pasteBtn.className = "msg-marker-btn msg-marker-paste";
    pasteBtn.dataset = { msgSeq: "10", markerKind: "paste", pasteN: "1" };
    pasteBtn.setAttribute("aria-expanded", "false");
    textWrap.appendChild(pasteBtn);

    const imgBtn1 = makeDomEl("button");
    imgBtn1.className = "msg-marker-btn msg-marker-image";
    imgBtn1.dataset = { msgSeq: "10", markerKind: "image", attachmentId: "a1", imageN: "1" };
    imgBtn1.setAttribute("aria-expanded", "false");
    textWrap.appendChild(imgBtn1);

    const imgBtn2 = makeDomEl("button");
    imgBtn2.className = "msg-marker-btn msg-marker-image";
    imgBtn2.dataset = { msgSeq: "10", markerKind: "image", attachmentId: "a2", imageN: "2" };
    imgBtn2.setAttribute("aria-expanded", "false");
    textWrap.appendChild(imgBtn2);

    const fileBtn = makeDomEl("button");
    fileBtn.className = "msg-marker-btn msg-marker-file";
    fileBtn.dataset = { msgSeq: "10", markerKind: "file", attachmentId: "a3" };
    fileBtn.setAttribute("aria-expanded", "false");
    textWrap.appendChild(fileBtn);

    const previewEl = makeDomEl("div");
    previewEl.className = "msg-attachment-preview";
    previewEl.hidden = true;

    entryEl.appendChild(textWrap);
    entryEl.appendChild(previewEl);
    entryEl.querySelector = (sel) => sel === ".msg-attachment-preview" ? previewEl : null;
    entryEl.querySelectorAll = () => [imgBtn1, imgBtn2, fileBtn];
    for (const b of [pasteBtn, imgBtn1, imgBtn2, fileBtn]) {
      b.closest = (sel) => sel === ".entry.msg-line.user" ? entryEl : null;
    }

    await handleMessageMarkerClick(pasteBtn);
    assert.strictEqual(pasteBtn.getAttribute("aria-expanded"), "true");
    assert.ok(pasteBtn.nextElementSibling, "expanded paste pre must follow paste button");
    assert.strictEqual(pasteBtn.nextElementSibling.textContent, fullPasteText);

    await handleMessageMarkerClick(pasteBtn);
    assert.strictEqual(pasteBtn.getAttribute("aria-expanded"), "false");
    assert.strictEqual(pasteBtn.nextElementSibling, imgBtn1);

    await handleMessageMarkerClick(imgBtn1);
    assert.strictEqual(fetched.length, 1);
    assert.strictEqual(fetched[0].url, "/api/session/attachments/a1");
    assert.strictEqual(fetched[0].opts.headers["X-Blyte-Token"], "tok-xyz");
    assert.strictEqual(previewEl.hidden, false);
    assert.strictEqual(previewEl.children[0].tagName, "IMG");
    assert.strictEqual(previewEl.children[0].src, "blob:test-1-a1");
    assert.deepStrictEqual(revokedUrls, []);

    await handleMessageMarkerClick(imgBtn2);
    assert.strictEqual(fetched.length, 2);
    assert.strictEqual(fetched[1].url, "/api/session/attachments/a2");
    assert.deepStrictEqual(revokedUrls, ["blob:test-1-a1"]);
    assert.strictEqual(previewEl.children[0].src, "blob:test-2-a2");

    await handleMessageMarkerClick(fileBtn);
    assert.deepStrictEqual(revokedUrls, ["blob:test-1-a1", "blob:test-2-a2"]);
    assert.strictEqual(previewEl.hidden, false);
    assert.strictEqual(previewEl.children[0].textContent, "notes.txt (512 B)");
  } finally {
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_renders_list_escapes_values_and_formats_title() {
    let html = load_surface_html();
    assert!(
        html.contains(
            r#"<button id="surface-switcher" class="repo-name" type="button" aria-haspopup="listbox" aria-expanded="false">"#
        ),
        "surface page must render #surface-switcher button with listbox aria attributes"
    );

    let harness = r#"
const assert = require("node:assert");

function makeDomEl(tag) {
  const attrs = new Map();
  const listeners = new Map();
  return {
    tagName: tag.toUpperCase(),
    className: "",
    type: "",
    disabled: false,
    dataset: {},
    children: [],
    _text: "",
    get textContent() { return this._text; },
    set textContent(v) {
      this._text = String(v);
      if (this._text === "") this.children = [];
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    appendChild(child) { this.children.push(child); return child; },
    addEventListener(ev, fn) {
      if (!listeners.has(ev)) listeners.set(ev, []);
      listeners.get(ev).push(fn);
    },
    listeners,
  };
}

function collectNodes(root, out = []) {
  for (const child of root.children) {
    out.push(child);
    collectNodes(child, out);
  }
  return out;
}

global.document = {
  createElement(tag) { return makeDomEl(tag); },
};

assert.strictEqual(formatSurfaceTitle("x", true), "x: working - blyte");
assert.strictEqual(formatSurfaceTitle("x", false), "x - blyte");

const multiContainer = makeDomEl("div");
renderSurfaceList(multiContainer, [
  {
    id: "s1",
    name: "alpha",
    root: "/tmp/alpha",
    branch: "main",
    doing: "idle",
    current: true,
    url: "http://127.0.0.1:4100/#token=t1",
    error: null,
  },
  {
    id: "s2",
    name: "beta<script>alert(1)</script>",
    root: "/tmp/beta",
    branch: null,
    doing: "fixing tests",
    current: false,
    url: "http://127.0.0.1:4101/#token=t2",
    error: null,
  },
  {
    id: "s3",
    name: "gamma",
    root: "/tmp/gamma",
    branch: "feat/x",
    doing: "working",
    current: false,
    url: null,
    error: "surface gamma has no usable token at /tmp/tok",
  },
], []);

const runningRows = multiContainer.children.filter(c => c.className.includes("surface-switcher-row"));
assert.strictEqual(runningRows.length, 3);
const [row1, row2, row3] = runningRows;
assert.ok(row1.className.includes("surface-switcher-current"));
assert.strictEqual(row1.getAttribute("aria-current"), "true");
assert.strictEqual(row1.getAttribute("data-surface-url"), null);

assert.strictEqual(row2.getAttribute("data-surface-url"), "http://127.0.0.1:4101/#token=t2");
const multiNodes = collectNodes(multiContainer);
assert.ok(!multiNodes.some(n => n.tagName === "SCRIPT"));
assert.ok(
  multiNodes.some(n => n.className.includes("surface-switcher-name") && n.textContent === "beta<script>alert(1)</script>")
);

assert.ok(row3.className.includes("surface-switcher-disabled"));
assert.strictEqual(row3.disabled, true);
assert.ok(
  multiNodes.some(n => n.className.includes("surface-switcher-row-error") && n.textContent === "surface gamma has no usable token at /tmp/tok")
);
assert.ok(!multiNodes.some(n => n.textContent.includes("No other surfaces are running.")));

const singleContainer = makeDomEl("div");
renderSurfaceList(singleContainer, [
  {
    id: "s1",
    name: "solo",
    root: "/tmp/solo",
    branch: "main",
    doing: "idle",
    current: true,
    url: "http://127.0.0.1:4100/#token=t1",
    error: null,
  },
], []);
const singleNodes = collectNodes(singleContainer);
assert.ok(
  singleNodes.some(n => n.textContent === "No other surfaces are running.")
);
assert.ok(singleContainer.children[0].className.includes("surface-switcher-current"));
"#;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_fetch_errors_navigation_and_working_title_updates() {
    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r#"
(async () => {
  applySessionState({
    session_id: "sess-1",
    surface_name: "demo",
    repo: "demo",
    repository: true,
    started_at: 1700000000,
    model: "gemini-4-neon",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
  }, true);
  assert.strictEqual(document.title, "demo - blyte");
  assert.strictEqual(elements["surface-switcher"].textContent, "demo");

  sessionBusy = true;
  updateWorkingState();
  assert.strictEqual(document.title, "demo: working - blyte");

  sessionBusy = false;
  updateWorkingState();
  assert.strictEqual(document.title, "demo - blyte");

  surfaceToken = "tok-current";
  const calls = [];
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    return {
      ok: false,
      status: 500,
      async json() { return { error: "registry unreadable" }; },
      async text() { return '{"error":"registry unreadable"}'; },
    };
  };

  await openSurfaceSwitcher();
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/surfaces");
  assert.strictEqual(calls[0].opts.headers["X-Blyte-Token"], "tok-current");
  assert.strictEqual(elements["surface-switcher"].getAttribute("aria-expanded"), "true");
  assert.strictEqual(elements["surface-switcher-list"].hidden, false);
  assert.ok(
    elements["surface-switcher-list"].innerHTML.includes("registry unreadable"),
    elements["surface-switcher-list"].innerHTML
  );

  let reloaded = 0;
  global.window = {
    location: {
      origin: "http://127.0.0.1:4100",
      href: "http://127.0.0.1:4100/",
      reload() { reloaded += 1; },
    },
  };
  navigateToSurface("http://127.0.0.1:4101/#token=other");
  assert.strictEqual(window.location.href, "http://127.0.0.1:4101/#token=other");
  assert.strictEqual(reloaded, 0);
  assert.strictEqual(elements["surface-switcher"].getAttribute("aria-expanded"), "false");
  assert.strictEqual(elements["surface-switcher-list"].hidden, true);

  window.location.href = "http://127.0.0.1:4100/";
  navigateToSurface("http://127.0.0.1:4100/#token=same-origin");
  assert.strictEqual(window.location.href, "http://127.0.0.1:4100/#token=same-origin");
  assert.strictEqual(reloaded, 1);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#
    );
    run_surface_script(&harness);
}

#[test]
fn composer_uses_textarea_and_multiline_styles() {
    let html = load_surface_html();
    assert!(
        html.contains("<textarea id=\"conversation-input\""),
        "surface page must use <textarea id=\"conversation-input\""
    );
    assert!(
        !html.contains("<input type=\"text\" id=\"conversation-input\""),
        "surface page must not use <input type=\"text\" id=\"conversation-input\""
    );
    assert!(
        html.contains(".composer textarea {"),
        "surface page must define .composer textarea CSS rule"
    );
    let focus_start = html
        .find(".composer textarea:focus,")
        .expect("surface page must define .composer textarea:focus CSS rule");
    let focus_rest = &html[focus_start..];
    let focus_end = focus_rest
        .find('}')
        .expect(".composer textarea:focus CSS rule must close");
    let focus_rule = &focus_rest[..focus_end];
    assert!(
        focus_rule.contains(".composer textarea:focus-visible"),
        ".composer textarea focus rule must also cover :focus-visible: {focus_rule}"
    );
    assert!(
        focus_rule.contains("outline: none;"),
        ".composer textarea focus rule must suppress browser/global outline: {focus_rule}"
    );
    assert!(
        focus_rule.contains("border-color: var(--focus-ring);"),
        ".composer textarea focus rule must style accent border-color: {focus_rule}"
    );
    assert!(
        focus_rule.contains("box-shadow:"),
        ".composer textarea focus rule must include a subtle focus box-shadow: {focus_rule}"
    );
    assert!(
        !html.contains(".composer input[type=\"text\"]"),
        "surface page must replace .composer input[type=\"text\"] CSS rule"
    );
    let composer_start = html
        .find(".composer {")
        .expect("surface page must define .composer CSS rule");
    let composer_rest = &html[composer_start..];
    let composer_end = composer_rest
        .find('}')
        .expect(".composer CSS rule must close");
    let composer_rule = &composer_rest[..composer_end];
    assert!(
        composer_rule.contains("align-items: flex-end;"),
        ".composer rule must align items to flex-end: {composer_rule}"
    );
    let user_msg_start = html
        .find(".msg-line.user {")
        .expect("surface page must define .msg-line.user CSS rule");
    let user_msg_rest = &html[user_msg_start..];
    let user_msg_end = user_msg_rest
        .find('}')
        .expect(".msg-line.user CSS rule must close");
    let user_msg_rule = &user_msg_rest[..user_msg_end];
    assert!(
        user_msg_rule.contains("white-space: pre-wrap;"),
        ".msg-line.user rule must preserve newlines with white-space: pre-wrap: {user_msg_rule}"
    );
}

#[test]
fn composer_keydown_submit_resize_and_multiline_user_message() {
    let harness = r#"
const assert = require("node:assert");

(async () => {
  let requestSubmitCalls = 0;
  const heightHistory = [];
  const styleObj = {
    _height: "",
    overflowY: "",
    get height() { return this._height; },
    set height(v) {
      this._height = v;
      heightHistory.push(v);
    },
  };
  const elements = {
    "conversation-form": {
      requestSubmit() { requestSubmitCalls += 1; },
      addEventListener() {},
    },
    "conversation-input": {
      value: "",
      style: styleObj,
      scrollHeight: 100,
      addEventListener() {},
    },
    "conversation-send": { disabled: false },
    "composer-error": { textContent: "", hidden: true },
    "attached-reports": { hidden: true, innerHTML: "" },
  };

  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    getElementById(id) { return elements[id] || null; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  function fireKeydown(eventProps) {
    let prevented = false;
    const beforeSubmit = requestSubmitCalls;
    handleComposerKeydown(Object.assign(
      { preventDefault() { prevented = true; } },
      eventProps
    ));
    return {
      prevented,
      submits: requestSubmitCalls - beforeSubmit,
    };
  }

  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", shiftKey: false }),
    { prevented: true, submits: 1 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", shiftKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", isComposing: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", keyCode: 229 }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", metaKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", ctrlKey: true, shiftKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", ctrlKey: true, metaKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", ctrlKey: true, altKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", ctrlKey: true, isComposing: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", ctrlKey: true, keyCode: 229 }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "Enter", altKey: true }),
    { prevented: false, submits: 0 }
  );
  assert.deepStrictEqual(
    fireKeydown({ key: "a" }),
    { prevented: false, submits: 0 }
  );

  heightHistory.length = 0;
  elements["conversation-input"].scrollHeight = 100;
  global.window.innerHeight = 1000;
  resizeComposer();
  assert.strictEqual(elements["conversation-input"].style.height, "100px");
  assert.strictEqual(elements["conversation-input"].style.overflowY, "hidden");
  assert.deepStrictEqual(heightHistory, ["auto", "100px"]);

  heightHistory.length = 0;
  elements["conversation-input"].scrollHeight = 900;
  global.window.innerHeight = 1000;
  resizeComposer();
  assert.strictEqual(elements["conversation-input"].style.height, "400px");
  assert.strictEqual(elements["conversation-input"].style.overflowY, "auto");
  assert.deepStrictEqual(heightHistory, ["auto", "400px"]);

  const calls = [];
  global.fetch = async (url, options) => {
    calls.push({ url, options });
    return {
      ok: true,
      status: 200,
      async json() { return { seq: 1 }; },
    };
  };
  surfaceToken = "test-token";

  elements["conversation-input"].value = "line one\nline two";
  elements["conversation-input"].scrollHeight = 80;
  heightHistory.length = 0;
  await submitMessage();
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/session/messages");
  assert.strictEqual(JSON.parse(calls[0].options.body).text, "line one\nline two");
  assert.strictEqual(elements["conversation-input"].value, "");
  assert.deepStrictEqual(heightHistory, ["auto", "80px"]);

  calls.length = 0;
  elements["conversation-input"].value = "\n \n";
  await submitMessage();
  assert.strictEqual(calls.length, 0);

  const renderedUser = renderEntry({
    seq: 42,
    ts: 1000,
    kind: "user_message",
    text: "a\nb",
    reports: [],
    queued: false,
  });
  assert.ok(renderedUser.includes('class="entry msg-line user"'), renderedUser);
  assert.ok(renderedUser.includes("<div>a\nb</div>"), renderedUser);

  delete elements["conversation-form"];
  assert.throws(
    () => fireKeydown({ key: "Enter", shiftKey: false }),
    /missing #conversation-form/
  );

  delete elements["conversation-input"];
  assert.throws(
    () => resizeComposer(),
    /missing #conversation-input/
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn composer_ctrl_enter_submits_with_interrupt_and_plain_enter_defaults() {
    let harness = r#"
const assert = require("node:assert");

(async () => {
  const elements = {};
  function makeStub(id) {
    const classes = new Set();
    return {
      id,
      value: "",
      textContent: "",
      disabled: false,
      scrollHeight: 40,
      style: { height: "", overflowY: "" },
      classList: {
        add(...xs) { xs.forEach(x => classes.add(x)); },
        remove(...xs) { xs.forEach(x => classes.delete(x)); },
        toggle(x, f) { if (f === undefined) { classes.has(x) ? classes.delete(x) : classes.add(x); } else if (f) { classes.add(x); } else { classes.delete(x); } },
        contains(x) { return classes.has(x); },
      },
      focus() {},
      requestSubmit() {
        submitMessage();
      },
    };
  }
  for (const id of [
    "conversation-input",
    "conversation-form",
    "conversation-send",
    "composer-error",
    "composer-shell-hint",
    "conversation-attachments",
  ]) {
    elements[id] = makeStub(id);
  }
  global.document = {
    getElementById(id) { return elements[id] || null; },
    querySelectorAll() { return []; },
  };
  global.window = { innerHeight: 900 };

  const calls = [];
  global.fetch = async (url, options) => {
    calls.push({ url, options });
    return {
      ok: true,
      status: 200,
      async json() { return { seq: 1 }; },
    };
  };
  surfaceToken = "test-token";

  function fireKeydown(event) {
    let prevented = false;
    handleComposerKeydown({
      shiftKey: false,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      isComposing: false,
      keyCode: 13,
      preventDefault() { prevented = true; },
      ...event,
    });
    return prevented;
  }

  elements["conversation-input"].value = "interrupt now";
  const ctrlPrevented = fireKeydown({ key: "Enter", ctrlKey: true });
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(ctrlPrevented, true);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/session/messages");
  assert.strictEqual(calls[0].options.method, "POST");
  const ctrlBody = JSON.parse(calls[0].options.body);
  assert.strictEqual(ctrlBody.text, "interrupt now");
  assert.strictEqual(ctrlBody.interrupt, true);
  assert.strictEqual(elements["conversation-input"].value, "");
  assert.strictEqual(composerHistoryIndex, -1);
  assert.deepStrictEqual(composerHistory, ["interrupt now"]);

  const arrowUpPrevented = fireKeydown({ key: "ArrowUp" });
  assert.strictEqual(arrowUpPrevented, true);
  assert.strictEqual(elements["conversation-input"].value, "interrupt now");
  assert.strictEqual(composerHistoryIndex, 0);

  calls.length = 0;
  elements["conversation-input"].value = "interrupt again";
  const ctrlAgainPrevented = fireKeydown({ key: "Enter", ctrlKey: true });
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(ctrlAgainPrevented, true);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(JSON.parse(calls[0].options.body).interrupt, true);
  assert.strictEqual(composerHistoryIndex, -1);
  assert.deepStrictEqual(composerHistory, ["interrupt now", "interrupt again"]);

  calls.length = 0;
  elements["conversation-input"].value = "normal send";
  const enterPrevented = fireKeydown({ key: "Enter" });
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(enterPrevented, true);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/session/messages");
  const enterBody = JSON.parse(calls[0].options.body);
  assert.strictEqual(enterBody.text, "normal send");
  assert.notStrictEqual(enterBody.interrupt, true);

  calls.length = 0;
  elements["conversation-input"].value = "keep newline";
  const shiftPrevented = fireKeydown({ key: "Enter", shiftKey: true });
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(shiftPrevented, false);
  assert.strictEqual(calls.length, 0);

  calls.length = 0;
  elements["conversation-input"].value = "! echo hi";
  const shellPrevented = fireKeydown({ key: "Enter", ctrlKey: true });
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(shellPrevented, true);
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/shell");
  assert.strictEqual(JSON.parse(calls[0].options.body).command, "echo hi");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn composer_bind_events_wires_keydown_input_paste_and_window_resize() {
    let harness = r#"
const assert = require("node:assert");

(async () => {
  const elements = {};
  function makeStub(id) {
    const classes = new Set();
    const listeners = new Map();
    return {
      id,
      value: "",
      selectionStart: 0,
      selectionEnd: 0,
      style: {},
      scrollHeight: 90,
      hidden: false,
      disabled: false,
      innerHTML: "",
      textContent: "",
      requestSubmitCalls: 0,
      requestSubmit() { this.requestSubmitCalls += 1; },
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
          } else if (force) classes.add(c); else classes.delete(c);
        },
      },
      listeners,
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      closest() { return null; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const windowListeners = new Map();
  global.window = {
    innerHeight: 1000,
    addEventListener(type, fn) {
      if (!windowListeners.has(type)) windowListeners.set(type, []);
      windowListeners.get(type).push(fn);
    },
  };
  global.document = {
    getElementById(id) {
      if (!elements[id]) elements[id] = makeStub(id);
      return elements[id];
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  bindEvents();

  const input = elements["conversation-input"];
  const form = elements["conversation-form"];

  const keydownHandlers = input.listeners.get("keydown") || [];
  assert.strictEqual(keydownHandlers.length, 1);
  let prevented = false;
  keydownHandlers[0]({
    key: "Enter",
    shiftKey: false,
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, true);
  assert.strictEqual(form.requestSubmitCalls, 1);

  input.scrollHeight = 140;
  const inputHandlers = input.listeners.get("input") || [];
  assert.strictEqual(inputHandlers.length, 1);
  inputHandlers[0]();
  assert.strictEqual(input.style.height, "140px");
  assert.strictEqual(input.style.overflowY, "hidden");

  input.scrollHeight = 220;
  const pasteHandlers = input.listeners.get("paste") || [];
  assert.strictEqual(pasteHandlers.length, 1);
  pasteHandlers[0]({
    preventDefault() {},
    clipboardData: {
      items: [],
      files: [],
      getData(t) { return t === "text/plain" ? "1\n2\n3\n4\n5" : ""; },
    },
  });
  assert.strictEqual(input.style.height, "220px");

  input.scrollHeight = 500;
  global.window.innerHeight = 800;
  const resizeHandlers = windowListeners.get("resize") || [];
  assert.strictEqual(resizeHandlers.length, 1);
  resizeHandlers[0]();
  assert.strictEqual(input.style.height, "320px");
  assert.strictEqual(input.style.overflowY, "auto");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_validates_and_renders_stopped_surfaces() {
    let harness = r#"
const assert = require("node:assert");

const runningSurface = {
  id: "s1",
  name: "active-one",
  root: "/tmp/repo",
  branch: "main",
  doing: "idle",
  state: "idle",
  current: true,
  url: "http://127.0.0.1:4100/#token=t1",
  error: null,
};

assert.strictEqual(
  validateSurfaces({
    surfaces: [runningSurface],
    stopped: [
      {
        id: "s0",
        name: "amber-fox",
        last_used: 1700000000,
        last_message: "fix login bug",
      },
      {
        id: "s2",
        name: "quiet-owl",
        last_used: 1699999000,
        last_message: null,
      },
    ],
    folders: ["/tmp/a"],
  }),
  null
);

assert.strictEqual(
  validateSurfaces({
    surfaces: [runningSurface],
    stopped: [],
    folders: [],
  }),
  null
);

const missingNameErr = validateSurfaces({
  surfaces: [runningSurface],
  stopped: [
    {
      id: "s0",
      last_used: 1700000000,
      last_message: "fix login bug",
    },
  ],
  folders: [],
});
assert.strictEqual(typeof missingNameErr, "string");
assert.ok(missingNameErr.includes("name"), missingNameErr);

const missingStoppedErr = validateSurfaces({
  surfaces: [runningSurface],
  folders: [],
});
assert.strictEqual(typeof missingStoppedErr, "string");
assert.ok(missingStoppedErr.includes("stopped"), missingStoppedErr);

const badLastUsedErr = validateSurfaces({
  surfaces: [runningSurface],
  stopped: [
    {
      id: "s0",
      name: "amber-fox",
      last_used: "1700000000",
      last_message: null,
    },
  ],
  folders: [],
});
assert.strictEqual(typeof badLastUsedErr, "string");
assert.ok(badLastUsedErr.includes("last_used"), badLastUsedErr);

const badLastMessageErr = validateSurfaces({
  surfaces: [runningSurface],
  stopped: [
    {
      id: "s0",
      name: "amber-fox",
      last_used: 1700000000,
      last_message: 42,
    },
  ],
  folders: [],
});
assert.strictEqual(typeof badLastMessageErr, "string");
assert.ok(badLastMessageErr.includes("last_message"), badLastMessageErr);

function makeDomEl(tag) {
  const attrs = new Map();
  const listeners = new Map();
  return {
    tagName: tag.toUpperCase(),
    className: "",
    type: "",
    disabled: false,
    dataset: {},
    children: [],
    _text: "",
    get textContent() { return this._text; },
    set textContent(v) {
      this._text = String(v);
      if (this._text === "") this.children = [];
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    appendChild(child) { this.children.push(child); return child; },
    addEventListener(ev, fn) {
      if (!listeners.has(ev)) listeners.set(ev, []);
      listeners.get(ev).push(fn);
    },
    listeners,
  };
}

function collectNodes(root, out = []) {
  for (const child of root.children) {
    out.push(child);
    collectNodes(child, out);
  }
  return out;
}

global.document = {
  createElement(tag) { return makeDomEl(tag); },
};

const copied = [];
Object.defineProperty(globalThis, "navigator", {
  configurable: true,
  value: {
    clipboard: {
      writeText(text) {
        copied.push(text);
        return Promise.resolve();
      },
    },
  },
});

const withStopped = makeDomEl("div");
renderSurfaceList(
  withStopped,
  [runningSurface],
  [
    {
      id: "s0",
      name: "amber-fox",
      last_used: 1700000000,
      last_message: "fix login bug",
    },
  ]
);

const withStoppedNodes = collectNodes(withStopped);
assert.ok(
  withStoppedNodes.some(n => n.textContent === "Stopped in this folder"),
  "expected Stopped in this folder heading"
);
const stoppedRow = withStopped.children.find(n => n.className.includes("surface-switcher-stopped"));
assert.ok(stoppedRow, "expected stopped surface row");
assert.strictEqual(stoppedRow.tagName, "DIV");
assert.strictEqual(stoppedRow.getAttribute("data-surface-url"), null);

const stoppedRowNodes = collectNodes(stoppedRow);
assert.ok(!stoppedRowNodes.some(n => n.tagName === "A"));
assert.ok(stoppedRowNodes.some(n => n.textContent === "amber-fox"));
assert.ok(stoppedRowNodes.some(n => n.textContent === new Date(1700000000 * 1000).toLocaleString()));
assert.ok(stoppedRowNodes.some(n => n.textContent === "fix login bug"));

const codeEl = stoppedRowNodes.find(n => n.tagName === "CODE");
assert.ok(codeEl, "expected code element for resume command");
assert.strictEqual(codeEl.textContent, "blyte --resume amber-fox");

const copyBtn = stoppedRowNodes.find(n => n.tagName === "BUTTON" && n.textContent === "Copy");
assert.ok(copyBtn, "expected Copy button");
const clickHandlers = copyBtn.listeners.get("click") || [];
assert.strictEqual(clickHandlers.length, 1);
clickHandlers[0]();
assert.deepStrictEqual(copied, ["blyte --resume amber-fox"]);

const withoutStopped = makeDomEl("div");
renderSurfaceList(withoutStopped, [runningSurface], []);
const withoutStoppedNodes = collectNodes(withoutStopped);
assert.ok(
  !withoutStoppedNodes.some(n => n.textContent === "Stopped in this folder"),
  "heading must not render when there are no stopped surfaces"
);
"#;
    run_surface_script(harness);
}

#[test]
fn surface_waiting_title_badges_sort_dot_seen_and_validation() {
    let html = load_surface_html();
    assert!(
        html.contains(r#"id="surface-switcher-dot""#)
            && html.contains(r#"aria-label="another surface is waiting on you""#),
        "expected #surface-switcher-dot with waiting aria-label"
    );

    let harness = format!(
        "{}\n{}",
        review_queue_test_prelude(),
        r#"
(async () => {
  assert.strictEqual(formatSurfaceTitle("demo", false, false), "demo - blyte");
  assert.strictEqual(formatSurfaceTitle("demo", true, false), "demo: working - blyte");
  assert.strictEqual(formatSurfaceTitle("demo", true, true), "demo: waiting on you - blyte");
  assert.strictEqual(formatSurfaceTitle("demo", false, true), "demo: waiting on you - blyte");

  for (const st of ["idle", "working", "approval", "replied"]) {
    assert.strictEqual(
      validateSurfaces({
        surfaces: [{
          id: "s1",
          name: "alpha",
          root: "/tmp/a",
          branch: "main",
          doing: "idle",
          state: st,
          current: true,
          url: "http://127.0.0.1:4100/#token=t1",
          error: null,
        }],
        stopped: [],
        folders: [],
      }),
      null
    );
  }

  const missingStateErr = validateSurfaces({
    surfaces: [{
      id: "s1",
      name: "alpha",
      root: "/tmp/a",
      branch: "main",
      doing: "idle",
      current: true,
      url: "http://127.0.0.1:4100/#token=t1",
      error: null,
    }],
    stopped: [],
    folders: [],
  });
  assert.strictEqual(typeof missingStateErr, "string");
  assert.ok(missingStateErr.includes("state"), missingStateErr);

  const badStateErr = validateSurfaces({
    surfaces: [{
      id: "s1",
      name: "alpha",
      root: "/tmp/a",
      branch: "main",
      doing: "idle",
      state: "x",
      current: true,
      url: "http://127.0.0.1:4100/#token=t1",
      error: null,
    }],
    stopped: [],
    folders: [],
  });
  assert.strictEqual(typeof badStateErr, "string");
  assert.ok(badStateErr.includes("state"), badStateErr);

  function makeDomEl(tag) {
    const attrs = new Map();
    const listeners = new Map();
    return {
      tagName: tag.toUpperCase(),
      className: "",
      type: "",
      disabled: false,
      dataset: {},
      children: [],
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      appendChild(child) { this.children.push(child); return child; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
  }

  function collectNodes(root, out = []) {
    for (const child of root.children) {
      out.push(child);
      collectNodes(child, out);
    }
    return out;
  }

  document.createElement = (tag) => {
    if (tag === "template") {
      return {
        content: { firstElementChild: null },
        set innerHTML(h) {
          this.content.firstElementChild = {
            html: h,
            querySelector() { return null; },
            querySelectorAll() { return []; },
          };
        },
      };
    }
    return makeDomEl(tag);
  };

  const listEl = makeDomEl("div");
  renderSurfaceList(listEl, [
    {
      id: "s-idle",
      name: "alpha",
      root: "/tmp/a",
      branch: "main",
      doing: "idle",
      state: "idle",
      current: false,
      url: "http://127.0.0.1:4101/#token=t1",
      error: null,
    },
    {
      id: "s-replied",
      name: "beta",
      root: "/tmp/b",
      branch: "main",
      doing: "idle",
      state: "replied",
      current: false,
      url: "http://127.0.0.1:4102/#token=t2",
      error: null,
    },
    {
      id: "s-working",
      name: "gamma",
      root: "/tmp/c",
      branch: "main",
      doing: "running tests",
      state: "working",
      current: true,
      url: "http://127.0.0.1:4103/#token=t3",
      error: null,
    },
    {
      id: "s-approval",
      name: "delta",
      root: "/tmp/d",
      branch: "main",
      doing: "deploy",
      state: "approval",
      current: false,
      url: "http://127.0.0.1:4104/#token=t4",
      error: null,
    },
  ], []);

  const orderedIds = listEl.children
    .map(r => r.getAttribute("data-surface-id"))
    .filter(Boolean);
  assert.deepStrictEqual(orderedIds, ["s-replied", "s-approval", "s-idle", "s-working"]);

  const repliedTexts = collectNodes(listEl.children[0]).map(n => n.textContent);
  assert.ok(repliedTexts.includes("waiting on you"), repliedTexts.join("|"));
  assert.ok(repliedTexts.includes("replied"), repliedTexts.join("|"));

  const approvalTexts = collectNodes(listEl.children[1]).map(n => n.textContent);
  assert.ok(approvalTexts.includes("waiting on you"), approvalTexts.join("|"));
  assert.ok(approvalTexts.includes("needs your approval"), approvalTexts.join("|"));

  const idleTexts = collectNodes(listEl.children[2]).filter(
    n => n.className && n.className.includes("surface-switcher-state")
  );
  assert.strictEqual(idleTexts.length, 0);

  const workingTexts = collectNodes(listEl.children[3]).filter(
    n => n.className && n.className.includes("surface-switcher-state")
  ).map(n => n.textContent);
  assert.deepStrictEqual(workingTexts, ["working"]);

  updateSwitcherWaitingDot([
    { id: "s1", current: true, state: "approval" },
    { id: "s2", current: false, state: "idle" },
    { id: "s3", current: false, state: "working" },
  ]);
  assert.strictEqual(elements["surface-switcher-dot"].hidden, true);
  assert.strictEqual(
    elements["surface-switcher-dot"].getAttribute("aria-label"),
    "another surface is waiting on you"
  );

  updateSwitcherWaitingDot([
    { id: "s1", current: true, state: "idle" },
    { id: "s2", current: false, state: "replied" },
  ]);
  assert.strictEqual(elements["surface-switcher-dot"].hidden, false);

  updateSwitcherWaitingDot([
    { id: "s1", current: true, state: "idle" },
    { id: "s2", current: false, state: "approval" },
  ]);
  assert.strictEqual(elements["surface-switcher-dot"].hidden, false);

  updateSwitcherWaitingDot([
    { id: "s1", current: true, state: "replied" },
    { id: "s2", current: false, state: "working" },
  ]);
  assert.strictEqual(elements["surface-switcher-dot"].hidden, true);

  surfaceToken = "tok-seen-test";
  const seenCalls = [];
  let sessionPayload = {
    session_id: "sess-1",
    surface_name: "demo",
    repo: "demo",
    repository: true,
    started_at: 1700000000,
    model: "gemini-4-neon",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
    state: "replied",
  };
  global.fetch = async (url, opts) => {
    if (url === "/api/session/seen") {
      seenCalls.push({ url, method: opts && opts.method, headers: opts && opts.headers });
      return { ok: true, status: 204 };
    }
    if (url === "/api/session") {
      return { ok: true, status: 200, async json() { return sessionPayload; } };
    }
    if (url === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces: [], stopped: [], folders: [] }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  document.visibilityState = "hidden";
  await loadInitialSession();
  assert.strictEqual(seenCalls.length, 0);
  assert.strictEqual(document.title, "demo: waiting on you - blyte");

  document.visibilityState = "visible";
  handleVisibilityChange();
  assert.strictEqual(seenCalls.length, 1);
  assert.strictEqual(seenCalls[0].method, "POST");
  assert.strictEqual(seenCalls[0].headers["X-Blyte-Token"], "tok-seen-test");
  assert.strictEqual(document.title, "demo - blyte");

  await loadInitialSession();
  assert.strictEqual(seenCalls.length, 2);

  sessionPayload = Object.assign({}, sessionPayload, { busy: true, state: "working" });
  await loadInitialSession();
  assert.strictEqual(seenCalls.length, 2);
  assert.strictEqual(document.title, "demo: working - blyte");

  handleVisibilityChange();
  assert.strictEqual(seenCalls.length, 2);

  const thread = document.getElementById("conversation-thread");
  thread.insertAdjacentHTML = () => {};
  thread.appendChild = () => {};
  const activity = document.getElementById("activity-list");
  activity.appendChild = () => {};
  const ts = 1700000100;
  applyLogEntries([
    { seq: 1, ts, kind: "approval_requested", id: "approval-1", command: "deploy", reason: "prod" },
  ]);
  assert.strictEqual(document.title, "demo: waiting on you - blyte");

  applyLogEntries([
    { seq: 2, ts, kind: "approval_answered", id: "approval-1", command: "deploy", answer: "yes" },
  ]);
  assert.strictEqual(document.title, "demo: working - blyte");

  document.visibilityState = "hidden";
  applyLogEntries([
    { seq: 3, ts, kind: "idle", turns: 1, cost_usd: 0.0, seconds: 0.5 },
  ]);
  assert.strictEqual(seenCalls.length, 2);
  assert.strictEqual(document.title, "● demo: waiting on you - blyte");

  document.visibilityState = "visible";
  handleVisibilityChange();
  assert.strictEqual(seenCalls.length, 3);
  assert.strictEqual(document.title, "demo - blyte");

  applyLogEntries([
    { seq: 4, ts, kind: "user_message", text: "second", reports: [], queued: false, attachments: [], pastes: [] },
  ]);
  assert.strictEqual(document.title, "demo: working - blyte");

  applyLogEntries([
    { seq: 5, ts, kind: "idle", turns: 1, cost_usd: 0.0, seconds: 0.5 },
  ]);
  assert.strictEqual(seenCalls.length, 4);
  assert.strictEqual(document.title, "demo - blyte");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#
    );
    run_surface_script(&harness);
}

#[test]
fn surface_switcher_start_folder_and_two_click_stop() {
    let harness = r#"
const assert = require("assert");
(async () => {
  const runningSurface = {
    id: "s1",
    name: "alpha-demo",
    root: "/tmp/alpha",
    branch: "main",
    doing: "idle",
    state: "idle",
    current: true,
    url: "http://127.0.0.1:4100/#open=c1",
    error: null,
  };

  const missingFoldersErr = validateSurfaces({
    surfaces: [runningSurface],
    stopped: [],
  });
  assert.strictEqual(typeof missingFoldersErr, "string");
  assert.ok(missingFoldersErr.includes("folders"), missingFoldersErr);

  const badFoldersErr = validateSurfaces({
    surfaces: [runningSurface],
    stopped: [],
    folders: ["/tmp/ok", 42],
  });
  assert.strictEqual(typeof badFoldersErr, "string");
  assert.ok(badFoldersErr.includes("folders"), badFoldersErr);

  assert.strictEqual(
    validateSurfaces({
      surfaces: [runningSurface],
      stopped: [],
      folders: ["/tmp/alpha", "/tmp/beta"],
    }),
    null
  );

  function makeDomEl(tag) {
    const attrs = new Map();
    const listeners = new Map();
    let htmlSet = false;
    return {
      tagName: tag.toUpperCase(),
      id: "",
      className: "",
      type: "",
      value: "",
      hidden: false,
      disabled: false,
      dataset: {},
      children: [],
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      get innerHTML() { return ""; },
      set innerHTML(_) { htmlSet = true; },
      get _htmlSet() { return htmlSet; },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      appendChild(child) { this.children.push(child); return child; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
  }

  function collectNodes(root, out = []) {
    for (const child of root.children) {
      out.push(child);
      collectNodes(child, out);
    }
    return out;
  }

  const pageElements = {
    "surface-switcher": makeDomEl("button"),
    "surface-switcher-list": makeDomEl("div"),
    "lost-server": makeDomEl("div"),
    "surface-stopped": makeDomEl("div"),
  };
  pageElements["surface-stopped"].hidden = true;
  pageElements["lost-server"].hidden = true;

  global.document = {
    createElement(tag) { return makeDomEl(tag); },
    getElementById(id) { return pageElements[id] || null; },
  };
  let confirmCalls = 0;
  global.window = {
    location: {
      origin: "http://127.0.0.1:4100",
      href: "http://127.0.0.1:4100/",
      reload() {},
    },
    confirm() { confirmCalls += 1; return true; },
    alert() { confirmCalls += 1; },
  };

  surfaceToken = "tok-page-test";
  surfaceSwitcherOpen = true;
  const container = pageElements["surface-switcher-list"];
  renderSurfaceList(container, [runningSurface], [], ["/tmp/alpha", "/tmp/beta"]);
  const nodes = collectNodes(container);

  const datalist = nodes.find(n => n.tagName === "DATALIST");
  assert.ok(datalist, "expected <datalist>");
  assert.deepStrictEqual(
    datalist.children.map(o => o.value),
    ["/tmp/alpha", "/tmp/beta"]
  );

  const folderInput = nodes.find(n => n.id === "surface-start-folder");
  const startBtn = nodes.find(n => n.className.includes("surface-switcher-start-btn"));
  const startErr = nodes.find(n => n.className.includes("surface-switcher-start-error"));
  assert.ok(folderInput && startBtn && startErr);
  assert.strictEqual(folderInput.getAttribute("list"), datalist.id);

  let resolveStart;
  const startFetchCalls = [];
  global.fetch = (url, opts) => {
    startFetchCalls.push({ url, opts });
    return new Promise(resolve => { resolveStart = resolve; });
  };

  folderInput.value = "/tmp/beta";
  const clickStart = startBtn.listeners.get("click")[0];
  clickStart({ stopPropagation() {} });
  assert.strictEqual(startBtn.disabled, true);
  assert.strictEqual(startBtn.textContent, "Starting\u2026");
  assert.strictEqual(startFetchCalls.length, 1);
  assert.strictEqual(startFetchCalls[0].url, "/api/surfaces/start");
  assert.strictEqual(startFetchCalls[0].opts.method, "POST");
  assert.strictEqual(startFetchCalls[0].opts.headers["X-Blyte-Token"], "tok-page-test");
  assert.deepStrictEqual(JSON.parse(startFetchCalls[0].opts.body), { folder: "/tmp/beta" });

  resolveStart({
    ok: true,
    status: 200,
    async json() {
      return { name: "beta", url: "http://127.0.0.1:4222/#open=code123" };
    },
  });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(window.location.href, "http://127.0.0.1:4222/#open=code123");

  renderSurfaceList(container, [runningSurface], [], ["/tmp/alpha", "/tmp/beta"]);
  const failNodes = collectNodes(container);
  const failInput = failNodes.find(n => n.id === "surface-start-folder");
  const failBtn = failNodes.find(n => n.className.includes("surface-switcher-start-btn"));
  const failErr = failNodes.find(n => n.className.includes("surface-switcher-start-error"));

  const xssMsg = '<img src=x onerror="alert(1)"> not a directory';
  global.fetch = async () => ({
    ok: false,
    status: 400,
    async text() { return JSON.stringify({ error: xssMsg }); },
    async json() { return { error: xssMsg }; },
  });
  failInput.value = "/tmp/not-a-dir";
  failBtn.listeners.get("click")[0]({ stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(failBtn.disabled, false);
  assert.strictEqual(failBtn.textContent, "Start");
  assert.strictEqual(failErr.hidden, false);
  assert.strictEqual(failErr.textContent, xssMsg);
  assert.strictEqual(failErr._htmlSet, false);

  let resolveReopenFail;
  global.fetch = (url) => {
    if (url === "/api/surfaces/start") {
      return new Promise(resolve => { resolveReopenFail = resolve; });
    }
    if (url === "/api/surfaces") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() {
          return {
            surfaces: [runningSurface],
            stopped: [],
            folders: ["/tmp/alpha", "/tmp/beta"],
          };
        },
      });
    }
    throw new Error("unexpected fetch: " + url);
  };

  renderSurfaceList(container, [runningSurface], [], ["/tmp/alpha", "/tmp/beta"]);
  const beforeReopenNodes = collectNodes(container);
  const beforeInput = beforeReopenNodes.find(n => n.id === "surface-start-folder");
  const beforeBtn = beforeReopenNodes.find(n => n.className.includes("surface-switcher-start-btn"));
  beforeInput.value = "/tmp/reopen-fail";
  beforeBtn.listeners.get("click")[0]({ stopPropagation() {} });
  assert.strictEqual(surfaceStarting, true);
  assert.strictEqual(beforeBtn.disabled, true);
  assert.strictEqual(beforeBtn.textContent, "Starting\u2026");

  closeSurfaceSwitcher();
  await openSurfaceSwitcher();
  const afterReopenNodes = collectNodes(container);
  const afterInput = afterReopenNodes.find(n => n.id === "surface-start-folder");
  const afterBtn = afterReopenNodes.find(n => n.className.includes("surface-switcher-start-btn"));
  const afterErr = afterReopenNodes.find(n => n.className.includes("surface-switcher-start-error"));
  assert.notStrictEqual(afterBtn, beforeBtn);
  assert.strictEqual(afterInput.value, "/tmp/reopen-fail");
  assert.strictEqual(afterInput.disabled, true);
  assert.strictEqual(afterBtn.disabled, true);
  assert.strictEqual(afterBtn.textContent, "Starting\u2026");

  resolveReopenFail({
    ok: false,
    status: 500,
    async text() { return JSON.stringify({ error: "child exited early" }); },
    async json() { return { error: "child exited early" }; },
  });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(surfaceStarting, false);
  assert.strictEqual(afterInput.disabled, false);
  assert.strictEqual(afterBtn.disabled, false);
  assert.strictEqual(afterBtn.textContent, "Start");
  assert.strictEqual(afterErr.hidden, false);
  assert.strictEqual(afterErr.textContent, "child exited early");
  assert.strictEqual(afterErr._htmlSet, false);

  const stopCalls = [];
  global.fetch = async (url, opts) => {
    stopCalls.push({ url, opts });
    return { ok: true, status: 202, async json() { return { stopping: true }; } };
  };
  const stopBtn = afterReopenNodes.find(n => n.className.includes("surface-switcher-stop-btn"));
  assert.ok(stopBtn, "expected close button on current surface row");
  assert.strictEqual(stopBtn.textContent, "Close");
  assert.strictEqual(stopBtn.getAttribute("title"), "Close surface (chat history stays saved)");
  const clickStop = stopBtn.listeners.get("click")[0];

  clickStop({ stopPropagation() {} });
  assert.strictEqual(stopCalls.length, 0);
  assert.strictEqual(confirmCalls, 0);
  assert.strictEqual(stopBtn.textContent, "Close this surface?");

  clickStop({ stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(stopCalls.length, 1);
  assert.strictEqual(stopCalls[0].url, "/api/stop");
  assert.strictEqual(stopCalls[0].opts.method, "POST");
  assert.strictEqual(stopCalls[0].opts.headers["X-Blyte-Token"], "tok-page-test");
  assert.strictEqual(confirmCalls, 0);
  assert.strictEqual(pageElements["surface-stopped"].hidden, false);
  assert.strictEqual(
    pageElements["surface-stopped"].textContent,
    "This surface has stopped. Resume it with: blyte --resume alpha-demo"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn page_exchanges_open_code_on_load_and_handles_refusal_without_retrying() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeStub(id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const metricVal = { textContent: "" };
    return {
      id,
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: true,
      disabled: false,
      placeholder: "",
      style: {},
      scrollHeight: 60,
      dataset: {},
      children: [],
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, f) {
          if (f === undefined) {
            if (classes.has(c)) classes.delete(c);
            else classes.add(c);
          } else if (f) classes.add(c);
          else classes.delete(c);
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      querySelector(sel) { return sel === ".metric-val" ? metricVal : null; },
      querySelectorAll() { return []; },
      appendChild(c) { this.children.push(c); return c; },
      replaceChildren(...nodes) { this.children = nodes; },
    };
  }

  function setupEnv(hash) {
    const elements = {};
    const storage = new Map();
    const replacedUrls = [];
    global.window = {
      innerHeight: 800,
      location: {
        pathname: "/",
        search: "",
        hash,
      },
      history: {
        replaceState(_state, _title, url) {
          replacedUrls.push(url);
          const idx = url.indexOf("#");
          global.window.location.hash = idx === -1 ? "" : url.slice(idx);
        },
      },
      sessionStorage: {
        getItem(k) { return storage.has(k) ? storage.get(k) : null; },
        setItem(k, v) { storage.set(k, String(v)); },
        removeItem(k) { storage.delete(k); },
      },
      addEventListener() {},
    };
    global.document = {
      title: "",
      getElementById(id) {
        if (!elements[id]) elements[id] = makeStub(id);
        return elements[id];
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      addEventListener() {},
      createElement(tag) { return makeStub(tag); },
    };
    return { elements, storage, replacedUrls };
  }

  const origStartPolling = startPolling;
  let startPollingCalls = 0;
  startPolling = () => { startPollingCalls += 1; };

  try {
    {
      const { elements, storage, replacedUrls } = setupEnv("#open=abc");
      const calls = [];
      global.fetch = async (url, opts) => {
        calls.push({ url, opts });
        if (url === "/api/open") {
          return {
            ok: true,
            status: 200,
            async json() { return { token: "tok-from-open-code" }; },
          };
        }
        if (url === "/api/session") {
          return {
            ok: true,
            status: 200,
            async json() {
              return {
                session_id: "s1",
                surface_name: "demo",
                repo: "demo",
                repository: true,
                started_at: 1700000000,
                model: "m1",
                effort: null,
                effort_supported: false,
                busy: false,
                queued: 0,
                last_seq: 0,
              };
            },
          };
        }
        if (url === "/api/models") {
          return {
            ok: true,
            status: 200,
            async json() { return { models: [] }; },
          };
        }
        throw new Error("unexpected fetch: " + url);
      };

      surfaceToken = null;
      openCodeRefused = false;
      pollingStopped = false;
      startPollingCalls = 0;

      await init();

      assert.strictEqual(calls[0].url, "/api/open");
      assert.strictEqual(calls[0].opts.method, "POST");
      assert.deepStrictEqual(JSON.parse(calls[0].opts.body), { code: "abc" });
      assert.strictEqual(surfaceToken, "tok-from-open-code");
      assert.strictEqual(storage.get(TOKEN_STORAGE_KEY), "tok-from-open-code");
      assert.deepStrictEqual(replacedUrls, ["/"]);
      assert.strictEqual(global.window.location.hash, "");
      assert.strictEqual(elements["missing-token"].hidden, true);
      assert.strictEqual(elements["conversation-input"].disabled, false);

      const sessionCall = calls.find(c => c.url === "/api/session");
      assert.ok(sessionCall, "expected /api/session call after open-code exchange");
      assert.strictEqual(sessionCall.opts.headers["X-Blyte-Token"], "tok-from-open-code");
      assert.strictEqual(startPollingCalls, 1);
    }

    {
      const { elements, storage, replacedUrls } = setupEnv("#open=badcode");
      const calls = [];
      global.fetch = async (url, opts) => {
        calls.push({ url, opts });
        return {
          ok: false,
          status: 403,
          async json() { return {}; },
          async text() { return ""; },
        };
      };

      surfaceToken = null;
      openCodeRefused = false;
      pollingStopped = false;
      startPollingCalls = 0;

      await init();

      assert.strictEqual(calls.length, 1, "refused open code must make exactly one request");
      assert.strictEqual(calls[0].url, "/api/open");
      assert.strictEqual(calls[0].opts.method, "POST");
      assert.deepStrictEqual(JSON.parse(calls[0].opts.body), { code: "badcode" });
      assert.strictEqual(surfaceToken, null);
      assert.strictEqual(storage.has(TOKEN_STORAGE_KEY), false);
      assert.deepStrictEqual(replacedUrls, ["/"]);
      assert.strictEqual(elements["missing-token"].hidden, false);
      assert.strictEqual(
        elements["missing-token"].textContent,
        "This link has been used or has expired. Run blyte open <name> to open this surface."
      );
      assert.strictEqual(elements["conversation-input"].disabled, true);
      assert.strictEqual(startPollingCalls, 0);
    }

    {
      const { elements, storage, replacedUrls } = setupEnv("#token=direct-tok");
      const calls = [];
      global.fetch = async (url, opts) => {
        calls.push({ url, opts });
        if (url === "/api/session") {
          return {
            ok: true,
            status: 200,
            async json() {
              return {
                session_id: "s1",
                surface_name: "demo",
                repo: "demo",
                repository: true,
                started_at: 1700000000,
                model: "m1",
                effort: null,
                effort_supported: false,
                busy: false,
                queued: 0,
                last_seq: 0,
              };
            },
          };
        }
        if (url === "/api/models") {
          return { ok: true, status: 200, async json() { return { models: [] }; } };
        }
        throw new Error("unexpected fetch: " + url);
      };

      surfaceToken = null;
      openCodeRefused = false;
      pollingStopped = false;
      startPollingCalls = 0;

      await init();

      assert.strictEqual(surfaceToken, "direct-tok");
      assert.strictEqual(storage.get(TOKEN_STORAGE_KEY), "direct-tok");
      assert.deepStrictEqual(replacedUrls, ["/"]);
      assert.strictEqual(calls[0].url, "/api/session");
      assert.strictEqual(calls[0].opts.headers["X-Blyte-Token"], "direct-tok");
      assert.strictEqual(elements["missing-token"].hidden, true);
      assert.strictEqual(startPollingCalls, 1);
    }
  } finally {
    startPolling = origStartPolling;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn activity_summary_keeps_its_height_in_a_full_thread() {
    let html = load_surface_html();
    let rule_start = html
        .find("    .activity-summary {")
        .expect("surface page must style .activity-summary");
    let rule = &html[rule_start..];
    let rule = &rule[..rule.find('}').expect("rule must close")];
    assert!(
        rule.contains("flex-shrink: 0;"),
        "the summary hides its overflow, so it must not shrink in the thread column: {rule}"
    );
}

#[test]
fn chat_selection_auto_copies_on_mouseup_and_skips_empty_or_editable_selections() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"copy-indicator\""),
        "surface page must include #copy-indicator"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  const elements = {};
  const docListeners = new Map();

  function makeNode(id, tagName, parentNode) {
    const classes = new Set();
    const attrs = new Map();
    const el = {
      id,
      tagName: tagName || "DIV",
      parentNode: parentNode || null,
      textContent: "",
      innerHTML: "",
      value: "",
      hidden: id === "copy-indicator",
      disabled: false,
      dataset: {},
      style: {},
      children: [],
      contains(target) {
        let cur = target;
        while (cur) {
          if (cur === el) return true;
          cur = cur.parentNode || cur.parentElement || null;
        }
        return false;
      },
      closest(sel) {
        let cur = el;
        while (cur) {
          const t = (cur.tagName || "").toLowerCase();
          if (sel.includes("textarea") && t === "textarea") return cur;
          if (sel.includes("input") && t === "input") return cur;
          if (sel.includes("#conversation-form") && cur.id === "conversation-form") return cur;
          if (sel.includes("[contenteditable]") && cur.isContentEditable) return cur;
          cur = cur.parentNode || null;
        }
        return null;
      },
      classList: {
        toggle(name, force) {
          if (force) classes.add(name);
          else classes.delete(name);
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
        contains(name) { return classes.has(name); },
      },
      setAttribute(name, val) { attrs.set(name, String(val)); },
      getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
      removeAttribute(name) { attrs.delete(name); },
      addEventListener() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return el;
  }

  let currentSelection = null;
  global.window = {
    innerHeight: 900,
    addEventListener() {},
    getSelection() { return currentSelection; },
  };
  global.document = {
    getElementById(id) {
      if (!elements[id]) {
        const tag = id === "conversation-input" ? "TEXTAREA" : id === "conversation-form" ? "FORM" : "DIV";
        elements[id] = makeNode(id, tag, null);
      }
      return elements[id];
    },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const copied = [];
  let shouldReject = false;
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        writeText(text) {
          if (shouldReject) {
            return Promise.reject(new Error("clipboard denied"));
          }
          copied.push(text);
          return Promise.resolve();
        },
      },
    },
  });

  bindEvents();

  const handlers = docListeners.get("mouseup") || [];
  assert.ok(handlers.length > 0, "expected mouseup handler on document");
  const fireMouseup = (target) => {
    for (const fn of handlers) fn({ target });
  };

  const thread = document.getElementById("conversation-thread");
  const msgNode = makeNode("msg-1", "P", thread);
  const textNode = { nodeType: 3, parentNode: msgNode };
  const indicator = document.getElementById("copy-indicator");

  currentSelection = {
    isCollapsed: false,
    anchorNode: textNode,
    focusNode: textNode,
    toString() { return "selected transcript line"; },
  };
  fireMouseup(msgNode);
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["selected transcript line"]);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(indicator.textContent, "Copied");

  indicator.hidden = true;
  currentSelection = {
    isCollapsed: true,
    anchorNode: textNode,
    focusNode: textNode,
    toString() { return ""; },
  };
  fireMouseup(msgNode);
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["selected transcript line"]);
  assert.strictEqual(indicator.hidden, true);

  currentSelection = {
    isCollapsed: false,
    anchorNode: textNode,
    focusNode: textNode,
    toString() { return "   "; },
  };
  fireMouseup(msgNode);
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["selected transcript line"]);
  assert.strictEqual(indicator.hidden, true);

  const form = document.getElementById("conversation-form");
  const textarea = document.getElementById("conversation-input");
  textarea.parentNode = form;
  currentSelection = {
    isCollapsed: false,
    anchorNode: textarea,
    focusNode: textarea,
    toString() { return "draft composer text"; },
  };
  fireMouseup(textarea);
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["selected transcript line"]);
  assert.strictEqual(indicator.hidden, true);

  const inlineInput = makeNode("inline-input", "INPUT", thread);
  currentSelection = {
    isCollapsed: false,
    anchorNode: inlineInput,
    focusNode: inlineInput,
    toString() { return "input text"; },
  };
  fireMouseup(inlineInput);
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["selected transcript line"]);
  assert.strictEqual(indicator.hidden, true);

  shouldReject = true;
  let unhandled = false;
  process.on("unhandledRejection", () => { unhandled = true; });
  currentSelection = {
    isCollapsed: false,
    anchorNode: textNode,
    focusNode: textNode,
    toString() { return "rejected copy"; },
  };
  fireMouseup(msgNode);
  await new Promise(r => setTimeout(r, 20));
  assert.strictEqual(unhandled, false);
  assert.strictEqual(indicator.hidden, true);

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {},
  });
  fireMouseup(msgNode);
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(indicator.hidden, true);

  if (copyIndicatorTimer !== null) {
    clearTimeout(copyIndicatorTimer);
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn redone_request_renders_redone_badge_and_is_excluded_from_tab_count() {
    let harness = r#"
const assert = require("assert");
const elements = Object.create(null);
global.document = {
  getElementById(id) {
    if (!elements[id]) {
      elements[id] = { textContent: "", innerHTML: "", hidden: false, setAttribute() {} };
    }
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};

const redoneReq = {
  request: "req-redone",
  runs: ["R1", "R2"],
  left_out: ["R1", "R2"],
  state: "redone",
  waiting_reasons: [],
  landed: false,
  started_by: null,
};

const waitingReq = {
  request: "req-waiting",
  runs: ["W1"],
  state: "waiting",
  waiting_reasons: ["W1: needs review"],
  started_by: null,
};

assert.deepStrictEqual(validateRequestCard(redoneReq), []);
const redoneHtml = renderRequestCard(redoneReq);
assert.ok(redoneHtml.includes(">redone</span>"), redoneHtml);
assert.ok(redoneHtml.includes("request-state-redone"), redoneHtml);
assert.ok(redoneHtml.includes("request-redone"), redoneHtml);
assert.ok(!redoneHtml.includes(">waiting</span>"), redoneHtml);
assert.ok(!redoneHtml.includes("request-waiting"), redoneHtml);
assert.ok(!redoneHtml.includes("request-validation-error"), redoneHtml);
assert.ok(!redoneHtml.includes("<button"), redoneHtml);

const listHtml = renderRequestsList([redoneReq, waitingReq], {});
const waitingPos = listHtml.indexOf('data-request-id="req-waiting"');
const redonePos = listHtml.indexOf('data-request-id="req-redone"');
assert.ok(waitingPos !== -1 && redonePos !== -1 && waitingPos < redonePos, listHtml);

liveRequests = [redoneReq];
renderRequestsPanel(true);
assert.strictEqual(isActiveRequest(redoneReq), false);
assert.strictEqual(document.getElementById("active-requests-strip").hidden, true);

liveRequests = [redoneReq, waitingReq];
renderRequestsPanel(true);
assert.strictEqual(isActiveRequest(waitingReq), false);
assert.strictEqual(document.getElementById("active-requests-strip").hidden, true);
"#;
    run_surface_script(harness);
}

#[test]
fn landed_request_renders_landed_keeps_pr_link_and_is_excluded_from_tab_count() {
    let harness = r#"
const assert = require("assert");
const elements = Object.create(null);
global.document = {
  getElementById(id) {
    if (!elements[id]) {
      elements[id] = { textContent: "", innerHTML: "", hidden: false, setAttribute() {} };
    }
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};

const landedReq = {
  request: "req-landed",
  runs: ["L1"],
  state: "landed",
  branch: "blyte/req-landed",
  commits: [{ sha: "abcdef1234567", subject: "feat: landed" }],
  pushed: true,
  landed: true,
  pull_request_url: "https://github.com/example/repo/pull/99",
  started_by: null,
};

const combinedReq = {
  request: "req-open",
  runs: ["O1"],
  state: "combined",
  branch: "blyte/req-open",
  commits: [{ sha: "1234567890abc", subject: "feat: open" }],
  check: "ran",
  pushed: false,
  landed: false,
  pull_request_url: null,
  started_by: null,
};

assert.deepStrictEqual(validateRequestCard(landedReq), []);
const landedHtml = renderRequestCard(landedReq);
assert.ok(landedHtml.includes(">landed</span>"), landedHtml);
assert.ok(landedHtml.includes("request-state-landed"), landedHtml);
assert.ok(landedHtml.includes("request-landed"), landedHtml);
assert.ok(landedHtml.includes(">Landed</span>"), landedHtml);
assert.ok(landedHtml.includes('href="https://github.com/example/repo/pull/99"'), landedHtml);
assert.ok(!landedHtml.includes(">combined</span>"), landedHtml);
assert.ok(!landedHtml.includes("Pushed"), landedHtml);
assert.ok(!landedHtml.includes("<button"), landedHtml);
assert.ok(!landedHtml.includes("request-validation-error"), landedHtml);

const listHtml = renderRequestsList([landedReq, combinedReq], {});
const openPos = listHtml.indexOf('data-request-id="req-open"');
const landedPos = listHtml.indexOf('data-request-id="req-landed"');
assert.ok(openPos !== -1 && landedPos !== -1 && openPos < landedPos, listHtml);

liveRequests = [landedReq];
renderRequestsPanel(true);
assert.strictEqual(isActiveRequest(landedReq), false);
assert.strictEqual(document.getElementById("active-requests-strip").hidden, true);

liveRequests = [landedReq, combinedReq];
renderRequestsPanel(true);
assert.strictEqual(isActiveRequest(combinedReq), true);
assert.strictEqual(document.getElementById("active-requests-strip").hidden, false);
assert.strictEqual(
  document.getElementById("active-requests-toggle").textContent,
  "Active PRs & Requests (1)"
);
assert.ok(document.getElementById("requests").innerHTML.includes('data-request-id="req-open"'));
assert.ok(!document.getElementById("requests").innerHTML.includes('data-request-id="req-landed"'));
"#;
    run_surface_script(harness);
}

#[test]
fn markdown_ordered_list_with_nested_bullets_preserves_numbering() {
    let harness = r#"
const assert = require("assert");

const md = [
  "1. First step",
  "   - sub item a",
  "   - sub item b",
  "2. Second step",
].join("\n");
const html = renderReportMarkdown(md);
assert.strictEqual(
  html,
  "<ol><li>First step<ul><li>sub item a</li><li>sub item b</li></ul></li><li>Second step</li></ol>"
);
assert.strictEqual((html.match(/<ol\b/g) || []).length, 1, html);

const mdTwoSpace = [
  "1. First step",
  "  - two-space bullet",
  "2. Second step",
].join("\n");
assert.strictEqual(
  renderReportMarkdown(mdTwoSpace),
  "<ol><li>First step<ul><li>two-space bullet</li></ul></li><li>Second step</li></ol>"
);

const mdWithBlankLines = [
  "1. First step",
  "",
  "   - spaced bullet a",
  "   - spaced bullet b",
  "",
  "2. Second step",
].join("\n");
assert.strictEqual(
  renderReportMarkdown(mdWithBlankLines),
  "<ol><li>First step<ul><li>spaced bullet a</li><li>spaced bullet b</li></ul></li><li>Second step</li></ol>"
);

const mdSeparated = [
  "1. First step",
  "",
  "Intervening paragraph.",
  "",
  "2. Second step",
].join("\n");
assert.strictEqual(
  renderReportMarkdown(mdSeparated),
  '<ol><li>First step</li></ol><p>Intervening paragraph.</p><ol start="2"><li>Second step</li></ol>'
);
"#;
    run_surface_script(harness);
}

#[test]
fn surface_reload_button_tracks_stale_status_and_switcher_renders_version_and_stale() {
    let harness = r#"
const assert = require("assert");

function makeEl(tag) {
  const attrs = new Map();
  const classes = new Set();
  const children = [];
  return {
    tagName: (tag || "div").toUpperCase(),
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    value: "",
    className: "",
    children,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      contains(c) { return classes.has(c); },
      toggle(c, force) {
        if (force === undefined) {
          if (classes.has(c)) { classes.delete(c); return false; }
          classes.add(c); return true;
        }
        if (force) classes.add(c); else classes.delete(c);
        return Boolean(force);
      },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) { children.push(child); return child; },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };
}

const elements = {
  "brand": makeEl("span"),
  "surface-version": makeEl("span"),
  "surface-reload": makeEl("button"),
  "surface-switcher": makeEl("button"),
  "surface-switcher-list": makeEl("div"),
  "working-indicator": makeEl("span"),
  "no-repo-badge": makeEl("span"),
  "model-select": makeEl("select"),
  "effort-select": makeEl("select"),
};
elements["surface-version"].hidden = true;
elements["surface-reload"].hidden = true;

global.document = {
  title: "",
  getElementById(id) { return elements[id] || null; },
  createElement(tag) { return makeEl(tag); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};
global.window = {
  location: { reload() {} },
};

surfaceToken = "tok-live-1";

applySessionState({
  session_id: "s1",
  surface_name: "demo",
  repo: "demo",
  repository: true,
  started_at: 1700000000,
  model: "m1",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
  version: "0.83.0",
  boot_id: "boot-1",
  stale: false,
}, false);

assert.strictEqual(elements["brand"].title, "blyte v0.83.0");
assert.strictEqual(elements["surface-version"].hidden, true);
assert.strictEqual(elements["surface-version"].textContent, "v0.83.0");
assert.strictEqual(elements["surface-version"].getAttribute("data-stale"), "false");
assert.strictEqual(elements["surface-reload"].hidden, true);

applySessionState({
  session_id: "s1",
  surface_name: "demo",
  repo: "demo",
  repository: true,
  started_at: 1700000000,
  model: "m1",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
  version: "0.83.0",
  boot_id: "boot-1",
  stale: true,
}, false);

assert.strictEqual(elements["surface-version"].hidden, false);
assert.strictEqual(elements["surface-version"].textContent, "v0.83.0 (stale)");
assert.strictEqual(elements["surface-version"].getAttribute("data-stale"), "true");
assert.strictEqual(elements["surface-reload"].hidden, false);
assert.strictEqual(elements["surface-reload"].disabled, false);
assert.strictEqual(elements["surface-reload"].textContent, "Reload");

applySessionState({
  session_id: "s1",
  surface_name: "demo",
  repo: "demo",
  repository: true,
  started_at: 1700000000,
  model: "m1",
  effort: null,
  effort_supported: false,
  busy: false,
  queued: 0,
  last_seq: 0,
  version: "0.83.0",
  boot_id: "boot-1",
  stale: false,
}, false);

assert.strictEqual(elements["surface-reload"].hidden, true);

const listEl = elements["surface-switcher-list"];
renderSurfaceList(
  listEl,
  [
    {
      id: "s1",
      name: "current-app",
      root: "/tmp/a",
      branch: "main",
      doing: "idle",
      state: "idle",
      current: true,
      url: "http://127.0.0.1:4001/#token=a",
      error: null,
      version: "0.83.0",
      boot_id: "boot-1",
      stale: false,
    },
    {
      id: "s2",
      name: "stale-app",
      root: "/tmp/b",
      branch: "dev",
      doing: "idle",
      state: "idle",
      current: false,
      url: "http://127.0.0.1:4002/#token=b",
      error: null,
      version: "0.82.0",
      boot_id: "boot-2",
      stale: true,
    },
  ],
  [],
  []
);

function collectByClass(node, cls, acc) {
  if (!node) return;
  if (typeof node.className === "string" && node.className.split(/\s+/).includes(cls)) {
    acc.push(node);
  }
  for (const child of node.children || []) {
    collectByClass(child, cls, acc);
  }
}

const versionNodes = [];
const staleNodes = [];
collectByClass(listEl, "surface-switcher-version", versionNodes);
collectByClass(listEl, "surface-switcher-stale-badge", staleNodes);
assert.deepStrictEqual(versionNodes.map(n => n.textContent), ["v0.83.0", "v0.82.0"]);
assert.deepStrictEqual(staleNodes.map(n => n.textContent), ["stale"]);
"#;
    run_surface_script(harness);
}

#[test]
fn fetch_runs_memoizes_unchanged_polls_without_rebuilding_dom() {
    let script = format!(
        r##"{}
global.document.visibilityState = "visible";
global.document.addEventListener = () => {{}};
global.window = {{
  innerHeight: 800,
  addEventListener() {{}},
  location: {{ origin: "http://127.0.0.1:0", href: "http://127.0.0.1:0/", reload() {{}} }},
}};

function trackInnerHtmlWrites(id) {{
  const el = document.getElementById(id);
  let html = el.innerHTML || "";
  let writes = 0;
  Object.defineProperty(el, "innerHTML", {{
    get() {{ return html; }},
    set(v) {{
      html = String(v);
      writes += 1;
    }},
  }});
  return () => writes;
}}

(async () => {{
  surfaceToken = "tok-memo";
  pollingStopped = false;
  mode = "review";
  mapTab = "runs";

  const queueWrites = trackInnerHtmlWrites("queue");
  const mapWrites = trackInnerHtmlWrites("map");

  const run = makeRun("M1");
  let generatedAt = 1000;
  global.fetch = async (url) => {{
    assert.strictEqual(url, "/api/runs");
    generatedAt += 5;
    return {{
      ok: true,
      status: 200,
      async json() {{
        return {{
          generated_at: generatedAt,
          repo: "demo",
          running: [],
          runs: [JSON.parse(JSON.stringify(run))],
          skipped: [],
        }};
      }},
    }};
  }};

  await fetchRuns();
  assert.strictEqual(queueWrites(), 1);
  assert.strictEqual(mapWrites(), 1);

  await fetchRuns();
  await fetchRuns();
  assert.strictEqual(queueWrites(), 1, "unchanged poll must not rebuild queue DOM");
  assert.strictEqual(mapWrites(), 1, "unchanged poll must not rebuild map DOM");
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn optimistic_accept_and_redo_remove_immediately_ignore_stale_polls_and_rollback_on_error() {
    let script = format!(
        r##"{}
global.document.visibilityState = "visible";
global.document.addEventListener = () => {{}};
global.window = {{
  innerHeight: 800,
  addEventListener() {{}},
  location: {{ origin: "http://127.0.0.1:0", href: "http://127.0.0.1:0/", reload() {{}} }},
}};

(async () => {{
  surfaceToken = "tok-opt";
  pollingStopped = false;
  mode = "review";
  document.getElementById("header-error").hidden = true;

  let serverRuns = [makeRun("A1"), makeRun("R1"), makeRun("F1", {{ card: "exception", flags: ["needs review"] }})];
  const decisionResolvers = new Map();
  const decisionCalls = [];
  let runsFetches = 0;

  global.fetch = async (url, opts) => {{
    if (url.endsWith("/decision")) {{
      const body = JSON.parse(opts.body);
      decisionCalls.push({{ url, body }});
      return await new Promise(resolve => {{
        decisionResolvers.set(url, resolve);
      }});
    }}
    if (url === "/api/runs") {{
      runsFetches += 1;
      const snapshot = JSON.parse(JSON.stringify(serverRuns));
      return {{
        ok: true,
        status: 200,
        async json() {{
          return {{
            generated_at: 1000 + runsFetches,
            repo: "demo",
            running: [],
            runs: snapshot,
            skipped: [],
          }};
        }},
      }};
    }}
    if (url === "/api/requests") {{
      return {{ ok: true, status: 200, async json() {{ return []; }} }};
    }}
    throw new Error("unexpected fetch: " + url);
  }};

  await fetchRuns();
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (3)");

  const acceptPromise = postDecision("A1", "accept", "", true);
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (2)",
    "accept must remove card immediately"
  );
  assert.ok(!document.getElementById("queue").innerHTML.includes('data-run-key="A1"'));

  await postDecision("A1", "accept", "", true);
  assert.strictEqual(decisionCalls.length, 1, "double-click while in flight must be ignored");

  await fetchRuns();
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (2)",
    "stale /api/runs poll must not flicker A1 back"
  );
  assert.ok(!document.getElementById("queue").innerHTML.includes('data-run-key="A1"'));

  const redoPromise = postDecision("R1", "redo", "", true);
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (1)",
    "redo must remove card immediately"
  );
  assert.ok(!document.getElementById("queue").innerHTML.includes('data-run-key="R1"'));

  serverRuns = serverRuns.map(r =>
    r.id === "A1" ? Object.assign({{}}, r, {{ verdict: "accepted" }}) : r.id === "R1" ? Object.assign({{}}, r, {{ verdict: "redone" }}) : r
  );
  decisionResolvers.get("/api/runs/A1/decision")({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        seq: 1,
        decision: {{ run: "A1", action: "accept", note: null, conversation_message: null }},
      }};
    }},
  }});
  decisionResolvers.get("/api/runs/R1/decision")({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        seq: 2,
        decision: {{ run: "R1", action: "redo", note: null, conversation_message: null }},
      }};
    }},
  }});
  await Promise.all([acceptPromise, redoPromise]);
  assert.strictEqual(document.getElementById("mode-review").textContent, "Review (1)");
  assert.strictEqual(document.getElementById("header-error").hidden, true);

  const failPromise = postDecision("F1", "accept", "", true);
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (0)",
    "optimistically hidden before failure"
  );
  decisionResolvers.get("/api/runs/F1/decision")({{
    ok: false,
    status: 500,
    async json() {{ return {{ error: "disk full" }}; }},
  }});
  await failPromise;
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (1)",
    "failed accept must roll back card"
  );
  assert.ok(document.getElementById("queue").innerHTML.includes('data-run-key="F1"'));
  assert.strictEqual(document.getElementById("header-error").hidden, false);
  assert.ok(
    document.getElementById("header-error").textContent.includes("disk full"),
    document.getElementById("header-error").textContent
  );
  assert.strictEqual(cardErrors.get("F1"), "disk full");

  pendingNoteAction.set("F1", "send_back");
  noteDrafts.set("F1", "please keep the edge case");
  const failRedoPromise = postDecision("F1", "redo", "please keep the edge case", true);
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (0)",
    "redo optimistically hidden before failure"
  );
  assert.strictEqual(pendingNoteAction.has("F1"), false);
  assert.strictEqual(noteDrafts.has("F1"), false);
  decisionResolvers.get("/api/runs/F1/decision")({{
    ok: false,
    status: 500,
    async json() {{ return {{ error: "write failed" }}; }},
  }});
  await failRedoPromise;
  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (1)",
    "failed redo must roll back card"
  );
  assert.strictEqual(
    pendingNoteAction.get("F1"),
    "send_back",
    "failed redo must restore pendingNoteAction"
  );
  assert.strictEqual(
    noteDrafts.get("F1"),
    "please keep the edge case",
    "failed redo must restore user-typed note draft"
  );
  assert.ok(
    document.getElementById("queue").innerHTML.includes("please keep the edge case"),
    "rolled-back card form must preserve note draft"
  );
  assert.strictEqual(cardErrors.get("F1"), "write failed");

  pendingNoteAction.set("F1", "hold");
  noteDrafts.set("F1", "ship with note");
  const failAcceptNotePromise = postDecision("F1", "accept", "ship with note", true);
  decisionResolvers.get("/api/runs/F1/decision")({{
    ok: false,
    status: 500,
    async json() {{ return {{ error: "accept note failed" }}; }},
  }});
  await failAcceptNotePromise;
  assert.strictEqual(
    pendingNoteAction.get("F1"),
    "hold",
    "failed accept with note must restore pendingNoteAction"
  );
  assert.strictEqual(
    noteDrafts.get("F1"),
    "ship with note",
    "failed accept with note must restore note draft"
  );
  assert.ok(
    document.getElementById("queue").innerHTML.includes("ship with note"),
    "rolled-back card form must preserve accept note draft"
  );
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn visibility_gates_background_polls_and_refreshes_on_visible() {
    let script = format!(
        r##"{}
const origGetEl = global.document.getElementById;
function enrichEl(el) {{
  if (!el.replaceChildren) el.replaceChildren = (...kids) => {{ el.children = kids; }};
  if (!el.appendChild) el.appendChild = (c) => {{ el.children.push(c); return c; }};
  return el;
}}
global.document.getElementById = (id) => enrichEl(origGetEl(id));
global.document.visibilityState = "hidden";
global.document.addEventListener = () => {{}};
global.document.createElement = (tag) => enrichEl(makeStubElement(tag));
global.window = {{
  innerHeight: 800,
  addEventListener() {{}},
  location: {{ origin: "http://127.0.0.1:0", href: "http://127.0.0.1:0/", reload() {{}} }},
}};

(async () => {{
  const intervals = [];
  let nextId = 1;
  global.setInterval = (fn, ms) => {{
    const id = nextId++;
    intervals.push({{ id, fn, ms }});
    return id;
  }};
  global.clearInterval = () => {{}};

  surfaceToken = "tok-vis";
  pollingStopped = false;
  mcpPanelOpen = true;

  const fetched = [];
  global.fetch = async (url) => {{
    fetched.push(url);
    if (url.startsWith("/api/session/events?")) {{
      return await new Promise(() => {{}});
    }}
    if (url === "/api/runs") {{
      return {{ ok: true, status: 200, async json() {{ return {{ generated_at: 1, repo: "r", running: [], runs: [], skipped: [] }}; }} }};
    }}
    if (url === "/api/requests") {{
      return {{ ok: true, status: 200, async json() {{ return []; }} }};
    }}
    if (url === "/api/surfaces") {{
      return {{ ok: true, status: 200, async json() {{ return {{ surfaces: [], stopped: [], folders: [] }}; }} }};
    }}
    if (url === "/api/mcp/servers") {{
      return {{ ok: true, status: 200, async json() {{ return {{ servers: [], presets: [] }}; }} }};
    }}
    throw new Error("unexpected url: " + url);
  }};

  startPolling();
  syncMcpPolling();
  fetched.length = 0;

  for (const timer of intervals) {{
    timer.fn();
  }}
  for (let i = 0; i < 5; i++) await Promise.resolve();
  assert.deepStrictEqual(fetched, [], "hidden tab must skip all background interval fetches");

  document.visibilityState = "visible";
  handleVisibilityChange();
  for (let i = 0; i < 10; i++) await Promise.resolve();

  assert.ok(fetched.includes("/api/runs"), "returning visible must refresh /api/runs");
  assert.ok(fetched.includes("/api/requests"), "returning visible must refresh /api/requests");
  assert.ok(fetched.includes("/api/surfaces"), "returning visible must refresh /api/surfaces");
  assert.ok(fetched.includes("/api/mcp/servers"), "returning visible must refresh /api/mcp/servers when MCP polling is active");

  stopAllPolling();
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn window_resize_throttles_resize_composer_with_animation_frame() {
    let harness = r#"
const assert = require("assert");

function makeEl(id) {
  const listeners = new Map();
  return {
    id,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    style: { height: "" },
    scrollHeight: 60,
    classList: { add() {}, remove() {}, contains() { return false; }, toggle() {} },
    setAttribute() {},
    getAttribute() { return null; },
    removeAttribute() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(ev, fn) {
      if (!listeners.has(ev)) listeners.set(ev, []);
      listeners.get(ev).push(fn);
    },
    closest() { return null; },
  };
}

const elements = {};
const winListeners = new Map();
const rafQueue = [];

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) {
    if (!elements[id]) elements[id] = makeEl(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener() {},
  createElement(tag) { return makeEl(tag); },
};
global.window = {
  innerHeight: 800,
  addEventListener(ev, fn) {
    if (!winListeners.has(ev)) winListeners.set(ev, []);
    winListeners.get(ev).push(fn);
  },
  requestAnimationFrame(cb) {
    rafQueue.push(cb);
    return rafQueue.length;
  },
  location: { reload() {} },
};
global.requestAnimationFrame = global.window.requestAnimationFrame;

let resizeCount = 0;
const origResize = resizeComposer;
resizeComposer = () => { resizeCount += 1; };

try {
  bindEvents();
  const resizeHandlers = winListeners.get("resize") || [];
  assert.strictEqual(resizeHandlers.length, 1);

  resizeHandlers[0]();
  resizeHandlers[0]();
  resizeHandlers[0]();
  assert.strictEqual(resizeCount, 0, "resize must not invoke resizeComposer synchronously");
  assert.strictEqual(rafQueue.length, 1, "burst of resize events must coalesce to one rAF callback");

  const cb = rafQueue.shift();
  cb();
  assert.strictEqual(resizeCount, 1);

  resizeHandlers[0]();
  assert.strictEqual(rafQueue.length, 1, "subsequent resize after frame must schedule next rAF");
  rafQueue.shift()();
  assert.strictEqual(resizeCount, 2);
} finally {
  resizeComposer = origResize;
}
"#;
    run_surface_script(harness);
}

#[test]
fn clicking_surface_reload_posts_with_token_and_reloads_on_new_boot_id() {
    let harness = r#"
const assert = require("assert");

(async () => {
  function makeEl(tag) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    return {
      tagName: (tag || "div").toUpperCase(),
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      value: "",
      style: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, force) {
          if (force) classes.add(c); else classes.delete(c);
          return Boolean(force);
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      click() {
        for (const fn of listeners.get("click") || []) fn({});
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) elements[id] = makeEl(id.includes("btn") || id === "surface-reload" ? "button" : "div");
    return elements[id];
  }

  let reloadCount = 0;
  global.window = {
    addEventListener() {},
    location: {
      reload() { reloadCount += 1; },
    },
  };
  global.document = {
    title: "",
    getElementById(id) { return getEl(id); },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const origSetTimeout = global.setTimeout;
  global.setTimeout = (fn) => {
    fn();
    return 1;
  };

  try {
    bindEvents();
    surfaceToken = "tok-reload-xyz";
    applySessionState({
      session_id: "s1",
      surface_name: "demo",
      repo: "demo",
      repository: true,
      started_at: 1700000000,
      model: "m1",
      effort: null,
      effort_supported: false,
      busy: false,
      queued: 0,
      last_seq: 0,
      version: "0.83.0",
      boot_id: "boot-old",
      stale: true,
    }, false);

    const reloadBtn = getEl("surface-reload");
    assert.strictEqual(reloadBtn.hidden, false);

    const conflictCalls = [];
    global.fetch = async (url, opts) => {
      conflictCalls.push({ url, opts });
      return {
        ok: false,
        status: 409,
        async text() {
          return JSON.stringify({ error: "cannot reload while a model turn is in progress" });
        },
      };
    };

    await handleSurfaceReload();
    assert.strictEqual(conflictCalls.length, 1);
    assert.strictEqual(conflictCalls[0].url, "/api/reload");
    assert.strictEqual(conflictCalls[0].opts.method, "POST");
    assert.strictEqual(conflictCalls[0].opts.headers["X-Blyte-Token"], "tok-reload-xyz");
    assert.strictEqual(reloadCount, 0);
    assert.strictEqual(reloadBtn.disabled, false);
    assert.strictEqual(reloadBtn.textContent, "Reload");
    assert.ok(
      getEl("header-error").textContent.includes("turn is in progress"),
      getEl("header-error").textContent
    );

    const calls = [];
    let sessionPoll = 0;
    let sawReloadingLabel = false;
    global.fetch = async (url, opts) => {
      calls.push({ url, opts });
      if (url === "/api/reload") {
        sawReloadingLabel = reloadBtn.textContent === "Reloading…" && reloadBtn.disabled === true;
        return {
          ok: true,
          status: 200,
          async json() { return { reloading: true }; },
        };
      }
      if (url === "/api/session") {
        sessionPoll += 1;
        if (sessionPoll === 1) {
          throw new Error("connection refused");
        }
        if (sessionPoll === 2) {
          return {
            ok: true,
            status: 200,
            async json() { return { boot_id: "boot-old", version: "0.83.0", stale: true }; },
          };
        }
        return {
          ok: true,
          status: 200,
          async json() { return { boot_id: "boot-new", version: "0.83.0", stale: false }; },
        };
      }
      throw new Error("unexpected fetch: " + url);
    };

    reloadBtn.click();
    for (let i = 0; i < 30; i++) {
      await Promise.resolve();
    }

    assert.strictEqual(sawReloadingLabel, true, "Reload button should show Reloading… while in flight");
    assert.strictEqual(calls[0].url, "/api/reload");
    assert.strictEqual(calls[0].opts.method, "POST");
    assert.strictEqual(calls[0].opts.headers["X-Blyte-Token"], "tok-reload-xyz");
    const sessionCalls = calls.filter(c => c.url === "/api/session");
    assert.strictEqual(sessionCalls.length, 3);
    assert.strictEqual(sessionCalls[0].opts.headers["X-Blyte-Token"], "tok-reload-xyz");
    assert.strictEqual(reloadCount, 1);
  } finally {
    global.setTimeout = origSetTimeout;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn boot_id_change_during_polling_triggers_page_reload() {
    let harness = r#"
const assert = require("assert");

(async () => {
  function makeEl() {
    const attrs = new Map();
    const classes = new Set();
    return {
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      value: "",
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, force) {
          if (force) classes.add(c); else classes.delete(c);
          return Boolean(force);
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) elements[id] = makeEl();
    return elements[id];
  }

  let reloadCount = 0;
  global.window = {
    location: {
      reload() { reloadCount += 1; },
    },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  surfaceToken = "tok-poll-1";
  pollingStopped = false;

  applySessionState({
    session_id: "s1",
    surface_name: "demo",
    repo: "demo",
    repository: true,
    started_at: 1700000000,
    model: "m1",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
    version: "0.83.0",
    boot_id: "boot-initial",
    stale: false,
  }, false);

  assert.strictEqual(reloadCount, 0);

  let currentBoot = "boot-initial";
  let currentStale = true;
  global.fetch = async (url) => {
    assert.strictEqual(url, "/api/surfaces");
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          surfaces: [
            {
              id: "s1",
              name: "demo",
              root: "/tmp/demo",
              branch: "main",
              doing: "idle",
              state: "idle",
              current: true,
              url: "http://127.0.0.1:4001/#token=tok-poll-1",
              error: null,
              version: "0.83.0",
              boot_id: currentBoot,
              stale: currentStale,
            },
          ],
          stopped: [],
          folders: [],
        };
      },
    };
  };

  await refreshSurfacesInBackground();
  assert.strictEqual(reloadCount, 0);
  assert.strictEqual(getEl("surface-reload").hidden, false);

  currentBoot = "boot-reloaded-by-cli";
  currentStale = false;
  await refreshSurfacesInBackground();
  assert.strictEqual(reloadCount, 1);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_stop_handles_409_busy_and_force_stop() {
    let harness = r#"
const assert = require("assert");

(async () => {
  function makeNode(tag) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const children = [];
    return {
      tagName: (tag || "div").toUpperCase(),
      className: "",
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      style: {},
      children,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          if (force) classes.add(c); else classes.delete(c);
          return Boolean(force);
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) { children.push(child); return child; },
      replaceChildren(...nodes) { children.length = 0; children.push(...nodes); },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async triggerClick() {
        for (const fn of listeners.get("click") || []) {
          await fn({ stopPropagation() {}, preventDefault() {} });
        }
        await new Promise((r) => setImmediate(r));
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) elements[id] = makeNode("div");
    return elements[id];
  }
  getEl("surface-stopped").hidden = true;
  getEl("surface-switcher-panel").hidden = false;

  global.document = {
    title: "",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };
  global.window = {
    location: { reload() {} },
  };

  surfaceToken = "tok-stop-ui";
  currentSurfaceName = "busy-app";
  const listEl = getEl("surface-switcher-list");

  const calls = [];
  let attempt = 0;
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    attempt += 1;
    if (attempt === 1) {
      return {
        ok: false,
        status: 409,
        async text() {
          return JSON.stringify({ error: "cannot stop while a model turn is in progress" });
        },
      };
    }
    return {
      ok: true,
      status: 202,
      async json() { return { stopping: true }; },
    };
  };

  renderSurfaceList(
    listEl,
    [
      {
        id: "s-busy",
        name: "busy-app",
        root: "/tmp/busy",
        branch: "main",
        doing: "working",
        state: "working",
        current: true,
        url: "http://127.0.0.1:4101/#token=tok-stop-ui",
        error: null,
        version: "0.83.1",
        boot_id: "boot-1",
        stale: false,
      },
    ],
    [],
    []
  );

  function findStopBtn(node) {
    if (!node) return null;
    if (typeof node.className === "string" && node.className.includes("surface-switcher-stop")) {
      return node;
    }
    for (const child of node.children || []) {
      const found = findStopBtn(child);
      if (found) return found;
    }
    return null;
  }

  const stopBtn = findStopBtn(listEl);
  assert.ok(stopBtn, "surface switcher must render a Close button for the current surface");
  assert.strictEqual(stopBtn.textContent, "Close");

  await stopBtn.triggerClick();
  assert.strictEqual(stopBtn.textContent, "Close this surface?");
  assert.strictEqual(calls.length, 0);

  await stopBtn.triggerClick();
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/stop");
  assert.strictEqual(calls[0].opts.method, "POST");
  assert.strictEqual(calls[0].opts.headers["X-Blyte-Token"], "tok-stop-ui");
  assert.strictEqual(calls[0].opts.body, "{}");
  assert.strictEqual(stopBtn.textContent, "Force close?");
  assert.strictEqual(stopBtn.disabled, false);

  await stopBtn.triggerClick();
  assert.strictEqual(calls.length, 2);
  assert.strictEqual(calls[1].url, "/api/stop");
  assert.strictEqual(calls[1].opts.body, JSON.stringify({ force: true }));
  assert.strictEqual(getEl("surface-stopped").hidden, false);
  assert.strictEqual(
    getEl("surface-stopped").textContent,
    "This surface has stopped. Resume it with: blyte --resume busy-app"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn integrations_panel_topbar_badge_rows_tools_connect_and_trust() {
    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = true;
  getEl("integrations-backdrop").hidden = true;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;
  getEl("mcp-add-http-fields").hidden = false;
  getEl("mcp-add-stdio-fields").hidden = true;

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };
  const openedUrls = [];
  global.window = {
    open(url, target, features) {
      openedUrls.push({ url, target, features });
      return {};
    },
    addEventListener() {},
  };

  let serversState = [
    {
      name: "github",
      transport: "http",
      target: "https://mcp.github.example/mcp",
      source: "user",
      trusted: true,
      enabled: true,
      approval: "read_only",
      status: "connected",
      last_error: null,
      has_oauth_tokens: true,
      tools: [
        { name: "list_issues", description: "List repository issues", read_only: true },
        { name: "create_issue", description: "Create a new issue", read_only: false },
      ],
    },
    {
      name: "notion",
      transport: "http",
      target: "https://mcp.notion.com/mcp",
      source: "user",
      trusted: true,
      enabled: true,
      approval: "read_only",
      status: "needs_auth",
      last_error: "OAuth authentication required",
      has_oauth_tokens: false,
      tools: [],
    },
    {
      name: "repo_db",
      transport: "stdio",
      target: "npx -y @example/db-mcp",
      source: "project",
      trusted: false,
      enabled: true,
      approval: "ask",
      status: "untrusted_project",
      last_error: null,
      has_oauth_tokens: false,
      tools: [],
    },
  ];

  const calls = [];
  global.fetch = async (url, opts) => {
    calls.push({ url, opts: opts || {} });
    if (url === "/api/mcp/servers" && (!opts || !opts.method || opts.method === "GET")) {
      return { ok: true, status: 200, async json() { return { servers: serversState }; } };
    }
    if (url === "/api/mcp/servers/notion/auth" && opts.method === "POST") {
      serversState[1] = Object.assign({}, serversState[1], { status: "auth_in_progress", last_error: null });
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            authorize_url: "https://auth.notion.example/authorize?state=xyz",
            server: serversState[1],
          };
        },
      };
    }
    if (url === "/api/mcp/servers/repo_db/trust" && opts.method === "POST") {
      serversState[2] = Object.assign({}, serversState[2], {
        trusted: true,
        status: "connected",
        tools: [{ name: "query_ro", description: "Run read-only SQL", read_only: true }],
      });
      return {
        ok: true,
        status: 200,
        async json() { return { server: serversState[2] }; },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  function collectAll(node, pred, out) {
    out = out || [];
    if (!node) return out;
    if (pred(node)) out.push(node);
    for (const c of (node.children || [])) collectAll(c, pred, out);
    return out;
  }

  function textOf(node) {
    if (!node) return "";
    let s = node.textContent || "";
    for (const c of (node.children || [])) s += " " + textOf(c);
    return s;
  }

  surfaceToken = "tok-mcp-ui";
  pollingStopped = false;
  bindIntegrationsEvents();

  await fetchMcpServers();
  assert.strictEqual(getEl("integrations-badge").textContent, "1");
  assert.strictEqual(getEl("integrations-alert-dot").hidden, false);
  assert.strictEqual(getEl("integrations-panel").hidden, true);

  await getEl("integrations-btn").trigger("click");
  assert.strictEqual(getEl("integrations-panel").hidden, false);
  assert.strictEqual(getEl("integrations-btn").getAttribute("aria-expanded"), "true");

  const rows = collectAll(getEl("integrations-list"), n => typeof n.className === "string" && n.className.includes("mcp-server-card"));
  assert.strictEqual(rows.length, 3);

  const githubToolsToggle = collectAll(rows[0], n => typeof n.className === "string" && n.className.includes("mcp-tools-toggle"))[0];
  assert.ok(githubToolsToggle, "github row must render Tools toggle");
  assert.strictEqual(githubToolsToggle.textContent, "Tools (2)");
  await githubToolsToggle.trigger("click");

  const expandedRows = collectAll(getEl("integrations-list"), n => typeof n.className === "string" && n.className.includes("mcp-server-card"));
  const githubToolsList = collectAll(expandedRows[0], n => typeof n.className === "string" && n.className.includes("mcp-tools-list"))[0];
  assert.strictEqual(githubToolsList.hidden, false);
  const githubText = textOf(expandedRows[0]);
  assert.ok(githubText.includes("github"));
  assert.ok(githubText.includes("connected"));
  assert.ok(githubText.includes("Tools (2)"));
  assert.ok(githubText.includes("list_issues"));
  assert.ok(githubText.includes("List repository issues"));
  assert.ok(githubText.includes("read-only"));
  assert.ok(githubText.includes("create_issue"));
  assert.ok(githubText.includes("approval required"));

  const githubCheckboxes = collectAll(expandedRows[0], n => n.tagName === "INPUT" && n.type === "checkbox");
  assert.strictEqual(githubCheckboxes.length, 1);
  assert.strictEqual(githubCheckboxes[0].checked, true);
  const githubSelects = collectAll(expandedRows[0], n => n.tagName === "SELECT");
  assert.strictEqual(githubSelects.length, 1);
  assert.strictEqual(githubSelects[0].value, "read_only");

  const notionButtons = collectAll(expandedRows[1], n => n.tagName === "BUTTON");
  const connectBtn = notionButtons.find(b => b.textContent === "Connect");
  assert.ok(connectBtn, "needs_auth server must render a Connect button");

  const trustButtons = collectAll(expandedRows[2], n => n.tagName === "BUTTON");
  const trustBtn = trustButtons.find(b => b.textContent === "Trust & Connect");
  assert.ok(trustBtn, "untrusted_project server must render a Trust & Connect button");
  assert.ok(!trustButtons.some(b => b.textContent === "Remove"), "project server must not render Remove");

  await connectBtn.trigger("click");
  const authCall = calls.find(c => c.url === "/api/mcp/servers/notion/auth");
  assert.ok(authCall, "clicking Connect must call /api/mcp/servers/notion/auth");
  assert.strictEqual(authCall.opts.headers["X-Blyte-Token"], "tok-mcp-ui");
  assert.strictEqual(openedUrls.length, 1);
  assert.strictEqual(openedUrls[0].url, "https://auth.notion.example/authorize?state=xyz");
  assert.ok(mcpPollTimer !== null, "auth_in_progress must keep auto-refresh polling active");

  const updatedRows = collectAll(getEl("integrations-list"), n => typeof n.className === "string" && n.className.includes("mcp-server-card"));
  const updatedTrustBtn = collectAll(updatedRows[2], n => n.tagName === "BUTTON").find(b => b.textContent === "Trust & Connect");
  await updatedTrustBtn.trigger("click");
  const trustCall = calls.find(c => c.url === "/api/mcp/servers/repo_db/trust");
  assert.ok(trustCall, "clicking Trust & Connect must call /api/mcp/servers/repo_db/trust");
  assert.strictEqual(trustCall.opts.headers["X-Blyte-Token"], "tok-mcp-ui");
  assert.strictEqual(getEl("integrations-badge").textContent, "2");

  closeMcpPanel();
  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn integrations_panel_presets_toggle_approval_and_custom_add_call_authenticated_endpoints() {
    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = false;
  getEl("integrations-backdrop").hidden = false;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;
  getEl("mcp-add-transport").value = "http";
  getEl("mcp-add-approval").value = "read_only";
  getEl("mcp-add-http-fields").hidden = false;
  getEl("mcp-add-stdio-fields").hidden = true;

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };
  const openedUrls = [];
  global.window = {
    open(url) { openedUrls.push(url); return {}; },
    addEventListener() {},
  };

  let servers = [];
  const calls = [];
  global.fetch = async (url, opts) => {
    opts = opts || {};
    const method = opts.method || "GET";
    const parsedBody = opts.body ? JSON.parse(opts.body) : null;
    calls.push({ url, method, headers: opts.headers || {}, body: parsedBody });

    if (url === "/api/mcp/servers" && method === "GET") {
      return { ok: true, status: 200, async json() { return { servers }; } };
    }
    if (url === "/api/mcp/servers" && method === "POST") {
      const isPreset = parsedBody.name === "notion" || parsedBody.name === "slack";
      const entry = {
        name: parsedBody.name,
        transport: parsedBody.url ? "http" : "stdio",
        target: parsedBody.url || [parsedBody.command].concat(parsedBody.args || []).join(" "),
        source: "user",
        trusted: true,
        enabled: true,
        approval: parsedBody.approval || "read_only",
        status: isPreset ? "needs_auth" : "connected",
        last_error: null,
        has_oauth_tokens: false,
        tools: isPreset ? [] : [{ name: "ping", description: "Ping tool", read_only: true }],
      };
      servers = servers.filter(s => s.name !== entry.name).concat([entry]);
      return { ok: true, status: 200, async json() { return { server: entry }; } };
    }
    const authMatch = url.match(/^\/api\/mcp\/servers\/([^/]+)\/auth$/);
    if (authMatch && method === "POST") {
      const name = decodeURIComponent(authMatch[1]);
      servers = servers.map(s => s.name === name ? Object.assign({}, s, { status: "auth_in_progress" }) : s);
      const updated = servers.find(s => s.name === name);
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            authorize_url: "https://oauth.example/" + name + "/authorize",
            server: updated,
          };
        },
      };
    }
    const toggleMatch = url.match(/^\/api\/mcp\/servers\/([^/]+)\/toggle$/);
    if (toggleMatch && method === "POST") {
      const name = decodeURIComponent(toggleMatch[1]);
      servers = servers.map(s => s.name === name ? Object.assign({}, s, {
        enabled: parsedBody.enabled,
        status: parsedBody.enabled ? "connected" : "disabled",
      }) : s);
      const updated = servers.find(s => s.name === name);
      return { ok: true, status: 200, async json() { return { server: updated }; } };
    }
    const approvalMatch = url.match(/^\/api\/mcp\/servers\/([^/]+)\/approval$/);
    if (approvalMatch && method === "POST") {
      const name = decodeURIComponent(approvalMatch[1]);
      servers = servers.map(s => s.name === name ? Object.assign({}, s, { approval: parsedBody.approval }) : s);
      const updated = servers.find(s => s.name === name);
      return { ok: true, status: 200, async json() { return { server: updated }; } };
    }
    throw new Error("unexpected fetch: " + method + " " + url);
  };

  function collectAll(node, pred, out) {
    out = out || [];
    if (!node) return out;
    if (pred(node)) out.push(node);
    for (const c of (node.children || [])) collectAll(c, pred, out);
    return out;
  }

  surfaceToken = "tok-presets";
  pollingStopped = false;
  mcpPanelOpen = true;
  bindIntegrationsEvents();

  await getEl("mcp-preset-notion").trigger("click");
  assert.ok(calls.some(c => c.url === "/api/mcp/servers" && c.method === "POST" && c.body.name === "notion" && c.body.url === "https://mcp.notion.com/mcp" && c.headers["X-Blyte-Token"] === "tok-presets"));
  assert.ok(calls.some(c => c.url === "/api/mcp/servers/notion/auth" && c.method === "POST" && c.headers["X-Blyte-Token"] === "tok-presets"));
  assert.ok(openedUrls.includes("https://oauth.example/notion/authorize"));

  await getEl("mcp-preset-slack").trigger("click");
  assert.ok(calls.some(c => c.url === "/api/mcp/servers" && c.method === "POST" && c.body.name === "slack" && c.body.url === "https://mcp.slack.com/mcp" && c.headers["X-Blyte-Token"] === "tok-presets"));
  assert.ok(calls.some(c => c.url === "/api/mcp/servers/slack/auth" && c.method === "POST" && c.headers["X-Blyte-Token"] === "tok-presets"));
  assert.ok(openedUrls.includes("https://oauth.example/slack/authorize"));

  getEl("mcp-add-name").value = "custom_http";
  getEl("mcp-add-transport").value = "http";
  getEl("mcp-add-url").value = "https://mcp.custom.example/mcp";
  getEl("mcp-add-headers").value = "X-Api-Key: secret-123";
  getEl("mcp-add-approval").value = "ask";
  await getEl("mcp-add-form").trigger("submit");

  const addHttpCall = calls.find(c => c.url === "/api/mcp/servers" && c.method === "POST" && c.body.name === "custom_http");
  assert.ok(addHttpCall, "submitting custom HTTP form must POST /api/mcp/servers");
  assert.strictEqual(addHttpCall.headers["X-Blyte-Token"], "tok-presets");
  assert.strictEqual(addHttpCall.body.url, "https://mcp.custom.example/mcp");
  assert.deepStrictEqual(addHttpCall.body.headers, { "X-Api-Key": "secret-123" });
  assert.strictEqual(addHttpCall.body.approval, "ask");
  assert.strictEqual(getEl("integrations-badge").textContent, "1");

  getEl("mcp-add-name").value = "local_cli";
  getEl("mcp-add-transport").value = "stdio";
  await getEl("mcp-add-transport").trigger("change");
  assert.strictEqual(getEl("mcp-add-http-fields").hidden, true);
  assert.strictEqual(getEl("mcp-add-stdio-fields").hidden, false);
  getEl("mcp-add-command").value = "npx";
  getEl("mcp-add-args").value = "-y @example/server";
  getEl("mcp-add-approval").value = "read_only";
  await getEl("mcp-add-form").trigger("submit");

  const addStdioCall = calls.find(c => c.url === "/api/mcp/servers" && c.method === "POST" && c.body.name === "local_cli");
  assert.ok(addStdioCall, "submitting custom stdio form must POST /api/mcp/servers");
  assert.strictEqual(addStdioCall.body.command, "npx");
  assert.deepStrictEqual(addStdioCall.body.args, ["-y", "@example/server"]);
  assert.strictEqual(getEl("integrations-badge").textContent, "2");

  const rows = collectAll(getEl("integrations-list"), n => typeof n.className === "string" && n.className.includes("mcp-server-card"));
  const customRow = rows.find(r => r.children.length > 0 && collectAll(r, n => n.textContent === "custom_http").length > 0);
  assert.ok(customRow, "custom_http row must be rendered");

  const toggleInput = collectAll(customRow, n => n.tagName === "INPUT" && n.type === "checkbox")[0];
  toggleInput.checked = false;
  await toggleInput.trigger("change");
  const toggleCall = calls.find(c => c.url === "/api/mcp/servers/custom_http/toggle");
  assert.ok(toggleCall, "toggling checkbox must POST /api/mcp/servers/custom_http/toggle");
  assert.strictEqual(toggleCall.headers["X-Blyte-Token"], "tok-presets");
  assert.deepStrictEqual(toggleCall.body, { enabled: false });
  assert.strictEqual(getEl("integrations-badge").textContent, "1");

  const refreshedRows = collectAll(getEl("integrations-list"), n => typeof n.className === "string" && n.className.includes("mcp-server-card"));
  const refreshedCustomRow = refreshedRows.find(r => collectAll(r, n => n.textContent === "custom_http").length > 0);
  const approvalSelect = collectAll(refreshedCustomRow, n => n.tagName === "SELECT")[0];
  approvalSelect.value = "auto";
  await approvalSelect.trigger("change");
  const approvalCall = calls.find(c => c.url === "/api/mcp/servers/custom_http/approval");
  assert.ok(approvalCall, "changing approval selector must POST /api/mcp/servers/custom_http/approval");
  assert.strictEqual(approvalCall.headers["X-Blyte-Token"], "tok-presets");
  assert.deepStrictEqual(approvalCall.body, { approval: "auto" });

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn integrations_panel_poll_preserves_dom_popup_fallback_and_mutation_errors() {
    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      href: "",
      target: "",
      rel: "",
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      replaceCount: 0,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.replaceCount += 1; this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = false;
  getEl("integrations-backdrop").hidden = false;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;
  getEl("mcp-add-error").hidden = true;
  getEl("mcp-add-transport").value = "http";
  getEl("mcp-add-approval").value = "read_only";

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let popupReturn = null;
  const openedUrls = [];
  global.window = {
    open(url) { openedUrls.push(url); return popupReturn; },
    addEventListener() {},
  };

  let servers = [
    {
      name: "notion",
      transport: "http",
      target: "https://mcp.notion.com/mcp",
      source: "user",
      trusted: true,
      enabled: true,
      approval: "read_only",
      status: "needs_auth",
      last_error: null,
      has_oauth_tokens: false,
      tools: [],
    },
  ];

  global.fetch = async (url, opts) => {
    opts = opts || {};
    const method = opts.method || "GET";
    if (url === "/api/mcp/servers" && method === "GET") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { servers: JSON.parse(JSON.stringify(servers)) };
        },
      };
    }
    if (url === "/api/mcp/servers/notion/auth" && method === "POST") {
      servers = servers.map(s => Object.assign({}, s, { status: "auth_in_progress" }));
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            authorize_url: "https://oauth.example/notion/authorize?state=abc",
            server: Object.assign({}, servers[0]),
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + method + " " + url);
  };

  function collectAll(node, pred, out) {
    out = out || [];
    if (!node) return out;
    if (pred(node)) out.push(node);
    for (const c of (node.children || [])) collectAll(c, pred, out);
    return out;
  }

  surfaceToken = "tok-review";
  pollingStopped = false;
  mcpPanelOpen = true;

  await fetchMcpServers();
  const listEl = getEl("integrations-list");
  assert.strictEqual(listEl.replaceCount, 1);
  const firstCard = listEl.children[0];
  const firstSelect = collectAll(firstCard, n => n.tagName === "SELECT")[0];
  assert.ok(firstSelect, "approval select must be present");

  await fetchMcpServers();
  assert.strictEqual(listEl.replaceCount, 1, "unchanged poll must not rebuild cards");
  assert.strictEqual(listEl.children[0], firstCard, "card DOM node must be preserved across unchanged poll");
  assert.strictEqual(
    collectAll(listEl.children[0], n => n.tagName === "SELECT")[0],
    firstSelect,
    "select DOM node must be preserved across unchanged poll"
  );

  popupReturn = null;
  await startMcpAuth("notion");
  assert.deepStrictEqual(openedUrls, ["https://oauth.example/notion/authorize?state=abc"]);
  const fallbackLinks = collectAll(listEl, n => n.tagName === "A" && n.getAttribute("data-mcp-auth-link") === "notion");
  assert.strictEqual(fallbackLinks.length, 1, "blocked popup must render clickable fallback link");
  assert.strictEqual(fallbackLinks[0].getAttribute("href"), "https://oauth.example/notion/authorize?state=abc");
  assert.strictEqual(fallbackLinks[0].target, "_blank");
  const fallbackWrap = collectAll(listEl, n => n.getAttribute("data-mcp-auth-fallback") === "notion")[0];
  assert.ok(fallbackWrap && collectAll(fallbackWrap, n => n.textContent.includes("Popup blocked")).length > 0);

  servers = servers.map(s => Object.assign({}, s, {
    status: "connected",
    has_oauth_tokens: true,
    tools: [{ name: "search", description: "Search pages", read_only: true }],
  }));
  await fetchMcpServers();
  const linksAfterConnect = collectAll(listEl, n => n.tagName === "A" && n.getAttribute("data-mcp-auth-link") === "notion");
  assert.strictEqual(linksAfterConnect.length, 0, "fallback link must clear once connected");

  const origFetchWithRetry = fetchWithRetry;
  fetchWithRetry = async () => {
    throw new Error("network disconnected");
  };
  try {
    const actionResult = await postMcpAction("notion", "/api/mcp/servers/notion/reconnect", {});
    assert.strictEqual(actionResult, null);
    assert.strictEqual(mcpBusyServers.has("notion"), false, "busy flag must clear on rejection");
    assert.strictEqual(getEl("integrations-error").hidden, false);
    assert.ok(
      getEl("integrations-error").textContent.includes("network disconnected"),
      "postMcpAction rejection must populate #integrations-error"
    );

    getEl("mcp-add-name").value = "broken_srv";
    getEl("mcp-add-transport").value = "http";
    getEl("mcp-add-url").value = "https://broken.example/mcp";
    await submitAddMcpForm();
    assert.strictEqual(getEl("mcp-add-error").hidden, false);
    assert.ok(
      getEl("mcp-add-error").textContent.includes("network disconnected"),
      "submitAddMcpForm rejection must populate #mcp-add-error"
    );
  } finally {
    fetchWithRetry = origFetchWithRetry;
  }

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn integrations_panel_oauth_config_add_form_and_server_card_update() {
    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      placeholder: "",
      href: "",
      target: "",
      rel: "",
      checked: false,
      disabled: false,
      hidden: false,
      open: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      replaceCount: 0,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.replaceCount += 1; this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = false;
  getEl("integrations-backdrop").hidden = false;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;
  getEl("mcp-add-error").hidden = true;
  getEl("mcp-add-transport").value = "http";
  getEl("mcp-add-approval").value = "read_only";

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  global.window = {
    open() { return null; },
    addEventListener() {},
  };

  let servers = [];
  const recordedRequests = [];

  global.fetch = async (url, opts) => {
    opts = opts || {};
    const method = opts.method || "GET";
    const parsedBody = opts.body ? JSON.parse(opts.body) : null;
    recordedRequests.push({ url, method, headers: opts.headers || {}, body: parsedBody });

    if (url === "/api/mcp/servers" && method === "GET") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { servers: JSON.parse(JSON.stringify(servers)) };
        },
      };
    }

    if (url === "/api/mcp/servers" && method === "POST") {
      const oauthMeta = parsedBody.oauth ? {
        client_id: parsedBody.oauth.client_id || null,
        has_client_secret: !!parsedBody.oauth.client_secret,
        callback_port: parsedBody.oauth.callback_port || null,
        scopes: parsedBody.oauth.scopes || null,
      } : null;
      const created = {
        name: parsedBody.name,
        transport: "http",
        target: parsedBody.url,
        source: "user",
        trusted: true,
        enabled: true,
        approval: parsedBody.approval || "read_only",
        status: "needs_auth",
        last_error: null,
        has_oauth_tokens: false,
        oauth: oauthMeta,
        tools: [],
      };
      servers = [created];
      return {
        ok: true,
        status: 200,
        async json() {
          return { server: JSON.parse(JSON.stringify(created)) };
        },
      };
    }

    if (url === "/api/mcp/servers/slack/oauth" && method === "POST") {
      const existing = servers[0];
      const hasSecret = parsedBody.clear_client_secret
        ? false
        : (parsedBody.client_secret ? true : !!(existing.oauth && existing.oauth.has_client_secret));
      const updatedOauth = {
        client_id: parsedBody.client_id || null,
        has_client_secret: hasSecret,
        callback_port: parsedBody.callback_port || null,
        scopes: parsedBody.scopes || null,
      };
      servers = [Object.assign({}, existing, { oauth: updatedOauth })];
      return {
        ok: true,
        status: 200,
        async json() {
          return { server: JSON.parse(JSON.stringify(servers[0])) };
        },
      };
    }

    throw new Error("unexpected fetch: " + method + " " + url);
  };

  function collectAll(node, pred, out) {
    out = out || [];
    if (!node) return out;
    if (pred(node)) out.push(node);
    for (const c of (node.children || [])) collectAll(c, pred, out);
    return out;
  }

  surfaceToken = "tok-oauth-ui";
  pollingStopped = false;
  mcpPanelOpen = true;

  getEl("mcp-add-name").value = "slack";
  getEl("mcp-add-transport").value = "http";
  getEl("mcp-add-url").value = "https://mcp.slack.com/mcp";
  getEl("mcp-add-oauth-client-id").value = "slack-cid-1";
  getEl("mcp-add-oauth-client-secret").value = "${SLACK_CLIENT_SECRET}";
  getEl("mcp-add-oauth-callback-port").value = "8765";
  getEl("mcp-add-oauth-scopes").value = "channels:read, users:read";

  updateMcpAddOAuthHint();
  assert.ok(
    getEl("mcp-add-oauth-callback-hint").textContent.includes("http://127.0.0.1:8765/callback"),
    "add form callback hint must show fixed loopback callback URL"
  );

  await submitAddMcpForm();
  const addReq = recordedRequests.find(r => r.url === "/api/mcp/servers" && r.method === "POST");
  assert.ok(addReq, "expected POST /api/mcp/servers");
  assert.deepStrictEqual(addReq.body.oauth, {
    client_id: "slack-cid-1",
    client_secret: "${SLACK_CLIENT_SECRET}",
    callback_port: 8765,
    scopes: ["channels:read", "users:read"],
  });

  const listEl = getEl("integrations-list");
  const oauthToggleBtn = collectAll(
    listEl,
    n => n.tagName === "BUTTON" && n.getAttribute("data-mcp-oauth-toggle") === "slack"
  )[0];
  assert.ok(oauthToggleBtn, "HTTP server card in needs_auth must render OAuth config button");

  const oauthPanelBefore = collectAll(
    listEl,
    n => n.getAttribute("data-mcp-oauth-form") === "slack"
  )[0];
  assert.ok(oauthPanelBefore, "OAuth config form must exist on needs_auth HTTP server card");
  assert.strictEqual(oauthPanelBefore.hidden, true, "OAuth config form starts collapsed");

  await oauthToggleBtn.trigger("click");
  const oauthPanel = collectAll(
    listEl,
    n => n.getAttribute("data-mcp-oauth-form") === "slack"
  )[0];
  assert.ok(oauthPanel, "clicking OAuth config must render inline OAuth config form");
  assert.strictEqual(oauthPanel.hidden, false, "clicking OAuth config must reveal form");

  const cidInput = collectAll(oauthPanel, n => n.getAttribute("data-mcp-oauth-client-id") === "slack")[0];
  const secretInput = collectAll(oauthPanel, n => n.getAttribute("data-mcp-oauth-client-secret") === "slack")[0];
  const portInput = collectAll(oauthPanel, n => n.getAttribute("data-mcp-oauth-callback-port") === "slack")[0];
  const scopesInput = collectAll(oauthPanel, n => n.getAttribute("data-mcp-oauth-scopes") === "slack")[0];
  const hintEl = collectAll(oauthPanel, n => n.getAttribute("data-mcp-oauth-hint") === "slack")[0];
  const saveBtn = collectAll(
    oauthPanel,
    n => n.getAttribute("data-mcp-action") === "save-oauth" && n.getAttribute("data-mcp-name") === "slack"
  )[0];

  assert.strictEqual(cidInput.value, "slack-cid-1");
  assert.strictEqual(secretInput.value, "");
  assert.ok(secretInput.placeholder.includes("keep saved secret"));
  assert.strictEqual(portInput.value, "8765");
  assert.strictEqual(scopesInput.value, "channels:read users:read");
  assert.ok(hintEl.textContent.includes("http://127.0.0.1:8765/callback"));

  cidInput.value = "slack-cid-2";
  await cidInput.trigger("input");
  portInput.value = "9090";
  await portInput.trigger("input");
  assert.ok(hintEl.textContent.includes("http://127.0.0.1:9090/callback"));
  scopesInput.value = "search:read, users:read";
  await scopesInput.trigger("input");

  await saveBtn.trigger("click");
  await new Promise(resolve => setImmediate(resolve));
  const updateReq = recordedRequests.find(
    r => r.url === "/api/mcp/servers/slack/oauth" && r.method === "POST"
  );
  assert.ok(updateReq, "expected POST /api/mcp/servers/slack/oauth");
  assert.strictEqual(updateReq.headers["X-Blyte-Token"], "tok-oauth-ui");
  assert.deepStrictEqual(updateReq.body, {
    client_id: "slack-cid-2",
    callback_port: 9090,
    scopes: ["search:read", "users:read"],
  });
  assert.strictEqual(servers[0].oauth.client_id, "slack-cid-2");
  assert.strictEqual(servers[0].oauth.has_client_secret, true);
  assert.strictEqual(servers[0].oauth.callback_port, 9090);

  const oauthPanelAfterFirstSave = collectAll(
    listEl,
    n => n.getAttribute("data-mcp-oauth-form") === "slack"
  )[0];
  const secretInput2 = collectAll(
    oauthPanelAfterFirstSave,
    n => n.getAttribute("data-mcp-oauth-client-secret") === "slack"
  )[0];
  const saveBtn2 = collectAll(
    oauthPanelAfterFirstSave,
    n => n.getAttribute("data-mcp-action") === "save-oauth" && n.getAttribute("data-mcp-name") === "slack"
  )[0];
  secretInput2.value = "fresh-client-secret-999";
  await secretInput2.trigger("input");
  await saveBtn2.trigger("click");
  await new Promise(resolve => setImmediate(resolve));

  const oauthReqsAfterSecret = recordedRequests.filter(
    r => r.url === "/api/mcp/servers/slack/oauth" && r.method === "POST"
  );
  assert.strictEqual(oauthReqsAfterSecret.length, 2);
  assert.strictEqual(oauthReqsAfterSecret[1].body.client_secret, "fresh-client-secret-999");

  const oauthPanelAfterSecretSave = collectAll(
    listEl,
    n => n.getAttribute("data-mcp-oauth-form") === "slack"
  )[0];
  const secretInputReset = collectAll(
    oauthPanelAfterSecretSave,
    n => n.getAttribute("data-mcp-oauth-client-secret") === "slack"
  )[0];
  assert.strictEqual(
    secretInputReset.value,
    "",
    "newly typed client secret input must reset in the DOM after saving"
  );

  const clearSecretCheckbox = collectAll(
    oauthPanelAfterSecretSave,
    n => n.getAttribute("data-mcp-oauth-clear-secret") === "slack"
  )[0];
  assert.ok(clearSecretCheckbox, "clear-secret checkbox must appear when has_client_secret is true");
  clearSecretCheckbox.checked = true;
  await clearSecretCheckbox.trigger("change");
  const saveBtn3 = collectAll(
    oauthPanelAfterSecretSave,
    n => n.getAttribute("data-mcp-action") === "save-oauth" && n.getAttribute("data-mcp-name") === "slack"
  )[0];
  await saveBtn3.trigger("click");
  await new Promise(resolve => setImmediate(resolve));

  const oauthReqsAfterClear = recordedRequests.filter(
    r => r.url === "/api/mcp/servers/slack/oauth" && r.method === "POST"
  );
  assert.strictEqual(oauthReqsAfterClear.length, 3);
  assert.strictEqual(oauthReqsAfterClear[2].body.clear_client_secret, true);
  assert.strictEqual(servers[0].oauth.has_client_secret, false);
  const clearCheckboxAfterClear = collectAll(
    listEl,
    n => n.getAttribute("data-mcp-oauth-clear-secret") === "slack"
  )[0];
  assert.strictEqual(
    clearCheckboxAfterClear,
    undefined,
    "clear-secret checkbox must disappear after clearing saved secret"
  );

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn surface_messages_render_clickable_bare_urls_markdown_and_autolinks() {
    let html = load_surface_html();
    assert!(
        html.contains(".msg-link {"),
        "surface page must define .msg-link CSS rule"
    );
    assert!(
        html.contains(".msg-link:hover"),
        "surface page must define .msg-link:hover CSS rule"
    );

    let harness = r##"
const assert = require("assert");

const bareSimple = renderReportMarkdown("Visit https://api.slack.com/apps or https://github.com/dnf0/blyte/pull/510 now");
assert.strictEqual(
  bareSimple,
  '<p>Visit <a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a> or <a class="msg-link" href="https://github.com/dnf0/blyte/pull/510" target="_blank" rel="noopener noreferrer">https://github.com/dnf0/blyte/pull/510</a> now</p>'
);

const bareTrailing = renderReportMarkdown(
  "Period https://api.slack.com/apps. Comma https://api.slack.com/apps, semi https://api.slack.com/apps; colon https://api.slack.com/apps: bang https://api.slack.com/apps! quest https://api.slack.com/apps? parens (https://api.slack.com/apps) brackets [https://api.slack.com/apps] braces {https://api.slack.com/apps}."
);
assert.ok(bareTrailing.includes('href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a>. Comma '), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>, semi '), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>; colon '), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>: bang '), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>! quest '), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>? parens (<a class="msg-link" href="https://api.slack.com/apps"'), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>) brackets [<a class="msg-link" href="https://api.slack.com/apps"'), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>] braces {<a class="msg-link" href="https://api.slack.com/apps"'), bareTrailing);
assert.ok(bareTrailing.includes('>https://api.slack.com/apps</a>}.</p>'), bareTrailing);

const balancedParens = renderReportMarkdown(
  "See https://en.wikipedia.org/wiki/Rust_(programming_language) and (https://en.wikipedia.org/wiki/Rust_(programming_language))."
);
const wikiHref = 'href="https://en.wikipedia.org/wiki/Rust_(programming_language)" target="_blank" rel="noopener noreferrer">https://en.wikipedia.org/wiki/Rust_(programming_language)</a>';
assert.strictEqual(
  balancedParens,
  '<p>See <a class="msg-link" ' + wikiHref + ' and (<a class="msg-link" ' + wikiHref + ').</p>'
);

const mdLinks = renderReportMarkdown(
  'Check [Slack Apps](https://api.slack.com/apps), [Local](http://localhost:3000/status?a=1&b=2), [Rust](https://en.wikipedia.org/wiki/Rust_(programming_language)), and [**Docs** <v2>](https://example.com/?x="1"&y=2).'
);
assert.ok(
  mdLinks.includes('<a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">Slack Apps</a>'),
  mdLinks
);
assert.ok(
  mdLinks.includes('<a class="msg-link" href="http://localhost:3000/status?a=1&amp;b=2" target="_blank" rel="noopener noreferrer">Local</a>'),
  mdLinks
);
assert.ok(
  mdLinks.includes('<a class="msg-link" href="https://en.wikipedia.org/wiki/Rust_(programming_language)" target="_blank" rel="noopener noreferrer">Rust</a>'),
  mdLinks
);
assert.ok(
  mdLinks.includes('<a class="msg-link" href="https://example.com/?x=&quot;1&quot;&amp;y=2" target="_blank" rel="noopener noreferrer"><strong>Docs</strong> &lt;v2&gt;</a>'),
  mdLinks
);

const noNestedAnchor = renderReportMarkdown("[Visit https://api.slack.com/apps](https://api.slack.com/apps)");
assert.strictEqual((noNestedAnchor.match(/<a\b/g) || []).length, 1, noNestedAnchor);
assert.strictEqual((noNestedAnchor.match(/<\/a>/g) || []).length, 1, noNestedAnchor);

const autoLinks = renderReportMarkdown("Use <https://api.slack.com/apps> and <http://example.com/path?a=1&b=2>.");
assert.strictEqual(
  autoLinks,
  '<p>Use <a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a> and <a class="msg-link" href="http://example.com/path?a=1&amp;b=2" target="_blank" rel="noopener noreferrer">http://example.com/path?a=1&amp;b=2</a>.</p>'
);

const turnHtml = renderEntry({
  seq: 1,
  ts: "2026-01-01T00:00:00Z",
  kind: "turn",
  n: 1,
  text: "Open https://api.slack.com/apps or [PR](https://github.com/dnf0/blyte/pull/510).",
  input_tokens: 10,
  output_tokens: 20,
  cost_usd: 0.01,
});
assert.ok(
  turnHtml.includes('<a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a>'),
  turnHtml
);
assert.ok(
  turnHtml.includes('<a class="msg-link" href="https://github.com/dnf0/blyte/pull/510" target="_blank" rel="noopener noreferrer">PR</a>'),
  turnHtml
);

const userHtml = renderEntry({
  seq: 2,
  ts: "2026-01-01T00:00:01Z",
  kind: "user_message",
  text: "Look at https://api.slack.com/apps.\nAnd [PR](https://github.com/dnf0/blyte/pull/510) and <https://example.com>.",
  reports: [],
  queued: false,
});
assert.ok(
  userHtml.includes('<a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a>.'),
  userHtml
);
assert.ok(
  userHtml.includes('<a class="msg-link" href="https://github.com/dnf0/blyte/pull/510" target="_blank" rel="noopener noreferrer">PR</a>'),
  userHtml
);
assert.ok(
  userHtml.includes('<a class="msg-link" href="https://example.com" target="_blank" rel="noopener noreferrer">https://example.com</a>.'),
  userHtml
);

const userWithMarkerHtml = renderEntry({
  seq: 4,
  ts: "2026-01-01T00:00:03Z",
  kind: "user_message",
  text: "[Image #1] see https://api.slack.com/apps and [PR](https://github.com/dnf0/blyte/pull/510).",
  reports: [],
  queued: false,
  attachments: [{ id: "att-1", name: "shot.png", mime_type: "image/png", size: 123, image: true }],
  pastes: [],
});
assert.ok(userWithMarkerHtml.includes("msg-marker-image"), userWithMarkerHtml);
assert.ok(
  userWithMarkerHtml.includes('<a class="msg-link" href="https://api.slack.com/apps" target="_blank" rel="noopener noreferrer">https://api.slack.com/apps</a>'),
  userWithMarkerHtml
);
assert.ok(
  userWithMarkerHtml.includes('<a class="msg-link" href="https://github.com/dnf0/blyte/pull/510" target="_blank" rel="noopener noreferrer">PR</a>.'),
  userWithMarkerHtml
);

const peerHtml = renderEntry({
  seq: 5,
  ts: "2026-01-01T00:00:04Z",
  kind: "peer_message",
  from_name: "api",
  from_repository: "shop",
  text: "See https://github.com/dnf0/blyte/pull/510.",
  queued: false,
  held: false,
});
assert.ok(
  peerHtml.includes('<a class="msg-link" href="https://github.com/dnf0/blyte/pull/510" target="_blank" rel="noopener noreferrer">https://github.com/dnf0/blyte/pull/510</a>.'),
  peerHtml
);
"##;
    run_surface_script(harness);
}

#[test]
fn surface_messages_do_not_linkify_code_or_unsafe_schemes() {
    let harness = r##"
const assert = require("assert");

const inlineCode = renderReportMarkdown(
  "Run `curl https://api.slack.com/apps` and `[Slack](https://api.slack.com/apps)` and `<https://api.slack.com/apps>` and ``https://example.com``."
);
assert.ok(!inlineCode.includes("<a"), inlineCode);
assert.ok(inlineCode.includes("<code>curl https://api.slack.com/apps</code>"), inlineCode);
assert.ok(inlineCode.includes("<code>[Slack](https://api.slack.com/apps)</code>"), inlineCode);
assert.ok(inlineCode.includes("<code>&lt;https://api.slack.com/apps&gt;</code>"), inlineCode);
assert.ok(inlineCode.includes("<code>https://example.com</code>"), inlineCode);

const fencedCode = renderReportMarkdown([
  "```bash",
  "curl https://api.slack.com/apps",
  "[Slack](https://api.slack.com/apps)",
  "<https://github.com/dnf0/blyte/pull/510>",
  "```",
].join("\n"));
assert.ok(!fencedCode.includes("<a"), fencedCode);
assert.ok(fencedCode.includes('<pre class="report-code"><code>'), fencedCode);
assert.ok(fencedCode.includes("curl https://api.slack.com/apps"), fencedCode);

const unsafeSchemes = renderReportMarkdown(
  "Try [js](javascript:alert(1)), [data](data:text/html,<script>alert(1)</script>), [vb](vbscript:msgbox(1)), <javascript:alert(1)>, <data:text/html,hi>, javascript:alert(1), and data:text/html,hello."
);
assert.ok(!unsafeSchemes.includes("<a"), unsafeSchemes);
assert.ok(!unsafeSchemes.includes("href="), unsafeSchemes);
assert.ok(!unsafeSchemes.includes("<script>"), unsafeSchemes);
assert.ok(unsafeSchemes.includes("&lt;script&gt;"), unsafeSchemes);

const userCodeAndUnsafe = renderEntry({
  seq: 3,
  ts: "2026-01-01T00:00:02Z",
  kind: "user_message",
  text: [
    "Inline `https://api.slack.com/apps`",
    "```",
    "https://github.com/dnf0/blyte/pull/510",
    "```",
    "[bad](javascript:alert(1)) [data](data:text/html,<script>1</script>) <javascript:alert(1)>",
  ].join("\n"),
  reports: [],
  queued: false,
});
assert.ok(!userCodeAndUnsafe.includes("<a"), userCodeAndUnsafe);
assert.ok(!userCodeAndUnsafe.includes("href="), userCodeAndUnsafe);
assert.ok(!userCodeAndUnsafe.includes("<script>"), userCodeAndUnsafe);
"##;
    run_surface_script(harness);
}

#[test]
fn clicking_link_in_chat_does_not_trigger_selection_copy_or_swallow_click() {
    let harness = r##"
const assert = require("assert");

(async () => {
  const elements = {};
  const docListeners = new Map();
  const threadListeners = new Map();

  function makeNode(id, tagName, parentNode) {
    const classes = new Set();
    const attrs = new Map();
    const el = {
      id,
      tagName: tagName || "DIV",
      parentNode: parentNode || null,
      textContent: "",
      innerHTML: "",
      value: "",
      hidden: id === "copy-indicator",
      disabled: false,
      dataset: {},
      style: {},
      children: [],
      contains(target) {
        let cur = target;
        while (cur) {
          if (cur === el) return true;
          cur = cur.parentNode || cur.parentElement || null;
        }
        return false;
      },
      closest(sel) {
        let cur = el;
        while (cur) {
          const t = (cur.tagName || "").toLowerCase();
          if (sel.includes("a[href]") && t === "a" && cur.getAttribute("href")) return cur;
          if (sel.includes("textarea") && t === "textarea") return cur;
          if (sel.includes("input") && t === "input") return cur;
          if (sel.includes("#conversation-form") && cur.id === "conversation-form") return cur;
          if (sel.includes("[contenteditable]") && cur.isContentEditable) return cur;
          cur = cur.parentNode || null;
        }
        return null;
      },
      classList: {
        toggle(name, force) {
          if (force) classes.add(name);
          else classes.delete(name);
        },
        add(name) { classes.add(name); },
        remove(name) { classes.delete(name); },
        contains(name) { return classes.has(name); },
      },
      setAttribute(name, val) { attrs.set(name, String(val)); },
      getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
      removeAttribute(name) { attrs.delete(name); },
      addEventListener(type, fn) {
        if (id === "conversation-thread") {
          if (!threadListeners.has(type)) threadListeners.set(type, []);
          threadListeners.get(type).push(fn);
        }
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return el;
  }

  let currentSelection = null;
  global.window = {
    innerHeight: 900,
    addEventListener() {},
    getSelection() { return currentSelection; },
  };
  global.document = {
    getElementById(id) {
      if (!elements[id]) {
        const tag = id === "conversation-input" ? "TEXTAREA" : id === "conversation-form" ? "FORM" : "DIV";
        elements[id] = makeNode(id, tag, null);
      }
      return elements[id];
    },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  const copied = [];
  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        writeText(text) {
          copied.push(text);
          return Promise.resolve();
        },
      },
    },
  });

  bindEvents();

  const thread = document.getElementById("conversation-thread");
  const msgNode = makeNode("msg-1", "P", thread);
  const linkNode = makeNode("link-1", "A", msgNode);
  linkNode.setAttribute("href", "https://api.slack.com/apps");
  const linkChildNode = makeNode("link-strong", "STRONG", linkNode);
  const msgTextNode = { nodeType: 3, parentNode: msgNode };
  const indicator = document.getElementById("copy-indicator");

  currentSelection = {
    isCollapsed: false,
    anchorNode: msgTextNode,
    focusNode: msgTextNode,
    toString() { return "previously selected text"; },
  };

  const mouseupHandlers = docListeners.get("mouseup") || [];
  for (const fn of mouseupHandlers) fn({ target: linkNode });
  for (const fn of mouseupHandlers) fn({ target: linkChildNode });
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, []);
  assert.strictEqual(indicator.hidden, true);

  let defaultPrevented = false;
  let propagationStopped = false;
  const clickHandlers = threadListeners.get("click") || [];
  assert.ok(clickHandlers.length > 0, "expected click handler on #conversation-thread");
  for (const fn of clickHandlers) {
    fn({
      target: linkChildNode,
      preventDefault() { defaultPrevented = true; },
      stopPropagation() { propagationStopped = true; },
    });
  }
  assert.strictEqual(defaultPrevented, false);
  assert.strictEqual(propagationStopped, false);

  for (const fn of mouseupHandlers) fn({ target: msgNode });
  await new Promise(r => setTimeout(r, 0));
  assert.deepStrictEqual(copied, ["previously selected text"]);
  assert.strictEqual(indicator.hidden, false);

  if (copyIndicatorTimer !== null) {
    clearTimeout(copyIndicatorTimer);
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn turn_footer_renders_timing_cache_retries_and_preserves_legacy_entries() {
    let harness = r##"
const assert = require("assert");

const legacyTurn = {
  seq: 1,
  ts: 1700000001,
  kind: "turn",
  n: 1,
  text: "hi",
  input_tokens: 1000,
  output_tokens: 50,
  cost_usd: 0.01,
};
assert.strictEqual(isValidTurnEntry(legacyTurn), true);
assert.strictEqual(formatTurnFooter(legacyTurn), "conversation model · turn 1");

const timedTurn = {
  seq: 2,
  ts: 1700000002,
  kind: "turn",
  n: 2,
  text: "done",
  input_tokens: 245000,
  output_tokens: 800,
  cost_usd: 0.12,
  cached_tokens: 230000,
  thinking_tokens: 400,
  first_event_ms: 1500,
  first_output_ms: 18200,
  total_ms: 24000,
  retries: 0,
  retry_wait_ms: 0,
};
assert.strictEqual(isValidTurnEntry(timedTurn), true);
assert.strictEqual(
  formatTurnFooter(timedTurn),
  "conversation model · turn 2 · 24 s (first output 18 s) · 245k in, 230k cached"
);

const retriedTurn = Object.assign({}, timedTurn, { n: 3, retries: 2, retry_wait_ms: 3000 });
assert.strictEqual(
  formatTurnFooter(retriedTurn),
  "conversation model · turn 3 · 24 s (first output 18 s) · 2 retries · 245k in, 230k cached"
);
const html = renderTurnActivityLabel(retriedTurn);
assert.ok(html.includes("2 retries"), html);
assert.ok(html.includes("245k in, 230k cached"), html);
"##;
    run_surface_script(harness);
}

#[test]
fn context_ring_covers_empty_known_unknown_thresholds_and_model_switch() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"context-ring\""),
        "missing context-ring element"
    );

    let harness = r##"
const assert = require("assert");

const ringAttrs = new Map();
const fillAttrs = new Map();
const fillEl = {
  setAttribute(k, v) { fillAttrs.set(k, String(v)); },
  getAttribute(k) { return fillAttrs.get(k) || null; },
};
const ringEl = {
  setAttribute(k, v) { ringAttrs.set(k, String(v)); },
  getAttribute(k) { return ringAttrs.get(k) || null; },
  querySelector(sel) { return sel === ".context-ring-fill" ? fillEl : null; },
};

function makeNode(html) {
  const seqMatch = html.match(/data-seq="([^"]+)"/);
  const replyMatch = html.match(/data-activity-reply="([^"]+)"/);
  const classes = new Set();
  const classMatch = html.match(/class="([^"]+)"/);
  if (classMatch) classMatch[1].split(/\s+/).filter(Boolean).forEach(c => classes.add(c));
  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    replyId: replyMatch ? replyMatch[1] : null,
    textContent: "",
    classList: {
      toggle(name, force) { if (force) classes.add(name); else classes.delete(name); },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    hasAttribute(name) {
      if (name === "data-seq") return this.seq !== null;
      if (name === "data-activity-reply") return this.replyId !== null;
      return false;
    },
    getAttribute(name) {
      if (name === "data-seq") return this.seq;
      if (name === "data-activity-reply") return this.replyId;
      return null;
    },
    querySelector() { return null; },
    scrollIntoView() {},
  };
}

function makePane(id) {
  const attrs = new Map();
  const classes = new Set();
  return {
    id,
    children: [],
    hidden: false,
    disabled: false,
    value: "",
    innerHTML: "",
    textContent: "",
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    style: {},
    dataset: {},
    classList: {
      toggle(name, force) { if (force) classes.add(name); else classes.delete(name); },
      add(name) { classes.add(name); },
      remove(name) { classes.delete(name); },
      contains(name) { return classes.has(name); },
    },
    setAttribute(name, val) { attrs.set(name, String(val)); },
    getAttribute(name) { return attrs.has(name) ? attrs.get(name) : null; },
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      if (sel === ".metric-val") return { textContent: "" };
      const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (seqM) return this.children.find(c => c.seq === seqM[1]) || null;
      const replyM = sel.match(/^\[data-activity-reply="([^"]+)"\]$/);
      if (replyM) return this.children.find(c => c.replyId === replyM[1]) || null;
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const elements = {};
global.document = {
  getElementById(id) {
    if (id === "context-ring") return ringEl;
    if (!elements[id]) elements[id] = makePane(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeNode(this._inner) }; },
      };
    }
    return makePane(tag);
  },
};

let nextModelsResponse = null;
global.fetch = async (url) => {
  if (url === "/api/models") {
    return nextModelsResponse();
  }
  throw new Error("unexpected fetch url: " + url);
};

const ts = 1700000000;

(async () => {
  renderContextRing();
  assert.strictEqual(ringAttrs.get("data-state"), "empty");
  assert.strictEqual(ringAttrs.get("aria-label"), "Context: no model call yet");
  assert.strictEqual(ringAttrs.get("title"), "Context: no model call yet");

  applyLogEntries([
    { seq: 1, ts, kind: "turn", n: 1, text: "reloaded turn", input_tokens: 246000, output_tokens: 100, cost_usd: 0.01 },
  ]);
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");

  applySessionState({
    session_id: "s1",
    repo: "demo",
    model: "gemini-2.5-pro",
    started_at: ts,
    effort: null,
    effort_supported: true,
    busy: false,
    queued: 0,
    last_seq: 1,
  }, true);

  nextModelsResponse = () => ({
    ok: true,
    status: 200,
    async json() {
      return {
        models: [
          { id: "gemini-2.5-pro", effort_supported: true, input_token_limit: 1048576 },
          { id: "claude-sonnet-4-6", effort_supported: true, input_token_limit: null },
          { id: "gemini-small", effort_supported: true, input_token_limit: 200000 },
          { id: "zero-limit-model", effort_supported: false, input_token_limit: 0 },
        ],
        unavailable: [],
      };
    },
  });
  await loadModels();

  assert.strictEqual(ringAttrs.get("data-state"), "known");
  assert.strictEqual(ringAttrs.get("data-level"), "normal");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 246k of 1,049k tokens (23%), last model call"
  );
  assert.strictEqual(ringAttrs.get("title"), ringAttrs.get("aria-label"));
  const offset23 = parseFloat(fillAttrs.get("stroke-dashoffset"));
  assert.ok(offset23 > 30 && offset23 < 36, "expected ~76.5% remaining dashoffset, got " + offset23);

  applyLogEntries([
    { seq: 2, ts: ts + 1, kind: "turn", n: 2, text: "warning turn", input_tokens: 780000, output_tokens: 100, cost_usd: 0.02 },
  ]);
  assert.strictEqual(ringAttrs.get("data-level"), "warning");

  applyLogEntries([
    { seq: 3, ts: ts + 2, kind: "turn", n: 3, text: "danger turn", input_tokens: 960000, output_tokens: 100, cost_usd: 0.03 },
  ]);
  assert.strictEqual(ringAttrs.get("data-level"), "danger");

  applyLogEntries([
    { seq: 4, ts: ts + 3, kind: "model_changed", model: "gemini-small" },
  ]);
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 960k of 1,049k tokens (92%), last model call"
  );

  applyLogEntries([
    { seq: 5, ts: ts + 4, kind: "turn", n: 4, text: "small turn", input_tokens: 100000, output_tokens: 100, cost_usd: 0.04 },
  ]);
  assert.strictEqual(ringAttrs.get("data-state"), "known");
  assert.strictEqual(ringAttrs.get("data-level"), "normal");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 100k of 200k tokens (50%), last model call"
  );

  applyLogEntries([
    { seq: 6, ts: ts + 5, kind: "model_changed", model: "claude-sonnet-4-6" },
    { seq: 7, ts: ts + 6, kind: "turn", n: 5, text: "unknown limit", input_tokens: 246000, output_tokens: 100, cost_usd: 0.05 },
  ]);
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 246k tokens (limit unknown for claude-sonnet-4-6)"
  );

  applyLogEntries([
    { seq: 8, ts: ts + 7, kind: "model_changed", model: "zero-limit-model" },
    { seq: 9, ts: ts + 8, kind: "turn", n: 6, text: "zero limit", input_tokens: 12000, output_tokens: 100, cost_usd: 0.06 },
  ]);
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 12k tokens (limit unknown for zero-limit-model)"
  );

  applyLogEntries([
    { seq: 10, ts: ts + 9, kind: "model_changed", model: "gemini-2.5-pro" },
    { seq: 11, ts: ts + 10, kind: "turn", n: 7, text: "partial failure", input_tokens: 246000, output_tokens: 100, cost_usd: 0.07 },
  ]);
  nextModelsResponse = () => ({
    ok: true,
    status: 200,
    async json() {
      return {
        models: [
          { id: "gpt-5.5", provider: "chatgpt", effort_supported: true, input_token_limit: null },
        ],
        unavailable: [
          { provider: "Google Gemini", error: "provider returned 502: bad gateway" },
        ],
      };
    },
  });
  await loadModels();
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 246k tokens (limit unknown: Google Gemini: provider returned 502: bad gateway)"
  );

  applyLogEntries([
    { seq: 12, ts: ts + 11, kind: "model_changed", model: "gpt-5.5" },
    { seq: 13, ts: ts + 12, kind: "turn", n: 8, text: "chatgpt turn", input_tokens: 50000, output_tokens: 100, cost_usd: 0.08 },
  ]);
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 50k tokens (limit unknown for gpt-5.5)"
  );

  applyLogEntries([
    { seq: 14, ts: ts + 13, kind: "model_changed", model: "gemini-2.5-pro" },
    { seq: 15, ts: ts + 14, kind: "turn", n: 9, text: "full failure", input_tokens: 246000, output_tokens: 100, cost_usd: 0.09 },
  ]);
  nextModelsResponse = () => ({
    ok: false,
    status: 502,
    async json() {
      return { error: "no models available: gemini: HTTP 502" };
    },
  });
  await loadModels();
  assert.strictEqual(ringAttrs.get("data-state"), "unknown");
  assert.strictEqual(
    ringAttrs.get("aria-label"),
    "Context: 246k tokens (limit unknown: no models available: gemini: HTTP 502)"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_shell_mode_toggle_routing_and_card_rendering() {
    let html = load_surface_html();
    assert!(
        html.contains(".composer.shell-mode"),
        "surface page must style .composer.shell-mode"
    );
    assert!(
        html.contains("id=\"composer-shell-indicator\""),
        "surface page must include #composer-shell-indicator"
    );
    assert!(
        html.contains(".entry-shell"),
        "surface page must style .entry-shell"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeNode(id, tag) {
    const classes = new Set();
    const attrs = new Map();
    const listeners = new Map();
    return {
      id,
      tagName: (tag || "DIV").toUpperCase(),
      textContent: "",
      innerHTML: "",
      value: "",
      hidden: id === "composer-shell-indicator" || id === "composer-error",
      disabled: false,
      style: {},
      scrollHeight: 40,
      children: [],
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        const event = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input"
        ? "TEXTAREA"
        : id === "conversation-form"
          ? "FORM"
          : id === "conversation-send"
            ? "BUTTON"
            : "DIV";
      elements[id] = makeNode(id, tag);
    }
    return elements[id];
  }

  global.window = {
    innerHeight: 900,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  bindEvents();

  const input = getEl("conversation-input");
  const sendBtn = getEl("conversation-send");
  const indicator = getEl("composer-shell-indicator");
  const errorEl = getEl("composer-error");
  const form = getEl("conversation-form");

  surfaceToken = "tok-shell-ui";
  sessionBusy = false;

  assert.strictEqual(isShellModeValue("!git status"), true);
  assert.strictEqual(isShellModeValue("git status"), false);
  assert.strictEqual(isShellModeValue(""), false);
  assert.strictEqual(parseShellCommand("!  git status  "), "git status");

  input.value = "!git status";
  await input.trigger("input");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(sendBtn.textContent, "Run");

  input.value = "normal question";
  await input.trigger("input");
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  const calls = [];
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    if (url === "/api/shell") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            seq: 10,
            command: "git status",
            exit_code: 0,
            output: "On branch main\n",
            truncated: false,
            timed_out: false,
            duration_ms: 42,
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  input.value = "!   ";
  await input.trigger("input");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  await form.trigger("submit");
  assert.strictEqual(calls.length, 0, "blank ! command must be rejected inline without fetching");
  assert.strictEqual(errorEl.hidden, false);
  assert.ok(errorEl.textContent.toLowerCase().includes("command"), errorEl.textContent);

  input.value = "!   git status  ";
  await input.trigger("input");
  await form.trigger("submit");
  const shellCalls = calls.filter(c => c.url === "/api/shell");
  assert.strictEqual(shellCalls.length, 1, "expected exactly one POST /api/shell");
  assert.strictEqual(shellCalls[0].opts.method, "POST");
  assert.strictEqual(shellCalls[0].opts.headers["X-Blyte-Token"], "tok-shell-ui");
  assert.deepStrictEqual(JSON.parse(shellCalls[0].opts.body), { command: "git status", quiet: false });
  assert.strictEqual(
    calls.some(c => c.url === "/api/message" || c.url === "/api/session/messages"),
    false,
    "shell mode must not post to /api/message or /api/session/messages"
  );
  assert.strictEqual(input.value, "");
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  const okCard = renderEntry({
    seq: 10,
    ts: "2026-01-01T00:00:00Z",
    kind: "shell_command",
    command: "echo <ok>",
    exit_code: 0,
    output: "hello <world>\n",
    truncated: false,
    timed_out: false,
    duration_ms: 42,
  });
  assert.ok(okCard.includes("entry-shell"), okCard);
  assert.ok(okCard.includes('<span class="shell-cmd">echo &lt;ok&gt;</span>'), okCard);
  assert.ok(!okCard.includes("$ echo &lt;ok&gt;"), okCard);
  assert.ok(okCard.includes("shell-exit-ok"), okCard);
  assert.ok(okCard.includes("exit 0"), okCard);
  assert.ok(okCard.includes("42ms"), okCard);
  assert.ok(okCard.includes("hello &lt;world&gt;"), okCard);
  assert.ok(!okCard.includes("Output truncated"), okCard);

  const errCard = renderEntry({
    seq: 11,
    ts: "2026-01-01T00:00:01Z",
    kind: "shell_command",
    command: "false",
    exit_code: 1,
    output: "boom",
    truncated: true,
    timed_out: false,
    duration_ms: 1500,
  });
  assert.ok(errCard.includes("entry-shell"), errCard);
  assert.ok(errCard.includes("shell-exit-err"), errCard);
  assert.ok(errCard.includes("exit 1"), errCard);
  assert.ok(errCard.includes("1.5s"), errCard);
  assert.ok(errCard.includes("Output truncated"), errCard);
  assert.ok(errCard.includes("boom"), errCard);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_history_navigates_sent_messages_and_restores_draft() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeNode(id, tag) {
    const classes = new Set();
    const listeners = new Map();
    const heightLog = [];
    let heightVal = "";
    const node = {
      id,
      tagName: tag || "DIV",
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      scrollHeight: 60,
      selectionStart: 0,
      selectionEnd: 0,
      style: {
        overflowY: "",
        get height() { return heightVal; },
        set height(v) {
          heightVal = v;
          heightLog.push(v);
        },
      },
      _heightLog: heightLog,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      setAttribute() {},
      getAttribute() { return null; },
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        let prevented = false;
        const event = Object.assign({
          preventDefault() { prevented = true; },
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
        return { prevented };
      },
      focus() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input"
        ? "TEXTAREA"
        : id === "conversation-form"
          ? "FORM"
          : id === "conversation-send"
            ? "BUTTON"
            : "DIV";
      elements[id] = makeNode(id, tag);
    }
    return elements[id];
  }

  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  let nextSeq = 1;
  global.fetch = async (url) => {
    const seq = nextSeq++;
    if (url === "/api/shell" || url === "/api/session/messages") {
      return {
        ok: true,
        status: 200,
        async json() { return { seq }; },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  bindEvents();
  surfaceToken = "tok-history-nav";
  sessionBusy = false;

  const input = getEl("conversation-input");
  const form = getEl("conversation-form");
  const indicator = getEl("composer-shell-indicator");
  const sendBtn = getEl("conversation-send");

  let res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, false);
  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);

  input.value = "first message";
  await submitMessage();
  input.value = "!  git status  ";
  await submitMessage();
  input.value = "third message";
  await submitMessage();

  input.value = "unsent draft";
  input.setSelectionRange(12, 12);
  input._heightLog.length = 0;

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "unsent draft");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "third message");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");
  assert.ok(input._heightLog.length >= 2);

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "! git status");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(sendBtn.textContent, "Run");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "first message");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "first message");
  assert.strictEqual(input.selectionStart, 0);

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "! git status");
  assert.strictEqual(input.selectionStart, "! git status".length);
  assert.strictEqual(input.selectionEnd, "! git status".length);
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(sendBtn.textContent, "Run");

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "third message");
  assert.strictEqual(input.selectionStart, "third message".length);
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "unsent draft");
  assert.strictEqual(input.selectionStart, "unsent draft".length);
  assert.strictEqual(input.selectionEnd, "unsent draft".length);
  assert.strictEqual(form.classList.contains("shell-mode"), false);

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "unsent draft");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_history_seeds_from_transcript_and_toggles_shell_mode() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeNode(id, tag) {
    const classes = new Set();
    const listeners = new Map();
    const children = [];
    return {
      id,
      tagName: tag || "DIV",
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      scrollHeight: 60,
      scrollTop: 0,
      clientHeight: 600,
      selectionStart: 0,
      selectionEnd: 0,
      style: { height: "", overflowY: "" },
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      children,
      appendChild(child) { children.push(child); return child; },
      insertBefore(child, ref) {
        const idx = children.indexOf(ref);
        if (idx === -1) children.push(child); else children.splice(idx, 0, child);
        return child;
      },
      setAttribute() {},
      getAttribute() { return null; },
      hasAttribute() { return false; },
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        let prevented = false;
        const event = Object.assign({
          preventDefault() { prevented = true; },
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
        return { prevented };
      },
      focus() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input"
        ? "TEXTAREA"
        : id === "conversation-form"
          ? "FORM"
          : id === "conversation-send"
            ? "BUTTON"
            : "DIV";
      elements[id] = makeNode(id, tag);
    }
    return elements[id];
  }

  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      const child = {
        dataset: {},
        getAttribute() { return null; },
        hasAttribute() { return false; },
        querySelector() { return null; },
        querySelectorAll() { return []; },
      };
      return {
        tagName: String(tag || "DIV").toUpperCase(),
        innerHTML: "",
        content: { firstElementChild: child },
        firstElementChild: child,
      };
    },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  bindEvents();

  const ts = "2026-01-01T00:00:00Z";
  applyLogEntries([
    { seq: 1, ts, kind: "user_message", text: "hello from transcript", reports: [], queued: false },
    { seq: 2, ts, kind: "user_message", text: "   ", reports: [], queued: false },
    { seq: 3, ts, kind: "peer_message", from_name: "api", from_repository: "shop", text: "from peer", queued: false, held: false },
    { seq: 4, ts, kind: "user_message", text: "peer flagged", peer: true, reports: [], queued: false },
    { seq: 5, ts, kind: "shell_command", command: "cargo test", exit_code: 0, output: "ok", duration_ms: 12, truncated: false, timed_out: false },
    { seq: 6, ts, kind: "shell_command", command: "   ", exit_code: 0, output: "", duration_ms: 1, truncated: false, timed_out: false },
    { seq: 7, ts, kind: "user_message", text: "follow up question", reports: [], queued: false },
    { seq: 8, ts, kind: "idle", turns: 1, cost_usd: null, seconds: null, first_output_seconds: null },
  ], { isReplay: true });

  const input = getEl("conversation-input");
  const form = getEl("conversation-form");
  const indicator = getEl("composer-shell-indicator");
  const sendBtn = getEl("conversation-send");

  input.value = "! draft shell";
  input.setSelectionRange(0, 0);
  updateComposerMode();
  assert.strictEqual(form.classList.contains("shell-mode"), true);

  let res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "follow up question");
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "! cargo test");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(sendBtn.textContent, "Run");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "hello from transcript");
  assert.strictEqual(form.classList.contains("shell-mode"), false);
  assert.strictEqual(indicator.hidden, true);
  assert.strictEqual(sendBtn.textContent, "Send");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "hello from transcript");

  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "! cargo test");
  assert.strictEqual(form.classList.contains("shell-mode"), true);

  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "follow up question");
  assert.strictEqual(form.classList.contains("shell-mode"), false);

  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "! draft shell");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(sendBtn.textContent, "Run");

  surfaceToken = "tok-no-dup";
  let nextSeq = 100;
  global.fetch = async () => ({
    ok: true,
    status: 200,
    async json() { return { seq: nextSeq++ }; },
  });

  input.value = "queued one";
  await submitMessage();
  input.value = "queued two";
  await submitMessage();

  applyLogEntries([
    { seq: 100, ts, kind: "user_message", text: "queued one", reports: [], queued: false },
    { seq: 101, ts, kind: "user_message", text: "queued two", reports: [], queued: true },
  ], { isReplay: false });

  input.value = "";
  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "queued two");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "queued one");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "follow up question");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_history_multiline_caret_and_selection_rules() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeNode(id, tag) {
    const classes = new Set();
    const listeners = new Map();
    return {
      id,
      tagName: tag || "DIV",
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      scrollHeight: 80,
      selectionStart: 0,
      selectionEnd: 0,
      style: { height: "", overflowY: "" },
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      setAttribute() {},
      getAttribute() { return null; },
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        let prevented = false;
        const event = Object.assign({
          preventDefault() { prevented = true; },
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
        return { prevented };
      },
      focus() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode(id, id === "conversation-input" ? "TEXTAREA" : "DIV");
    }
    return elements[id];
  }

  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  let nextSeq = 1;
  global.fetch = async () => ({
    ok: true,
    status: 200,
    async json() { return { seq: nextSeq++ }; },
  });

  bindEvents();
  surfaceToken = "tok-multiline";

  const input = getEl("conversation-input");

  input.value = "oldest single";
  await submitMessage();
  input.value = "multi A line 1\nmulti A line 2";
  await submitMessage();
  input.value = "multi B line 1\nmulti B line 2\nmulti B line 3";
  await submitMessage();

  input.value = "draft line 1\ndraft line 2";
  input.setSelectionRange(input.value.length, input.value.length);
  let res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "draft line 1\ndraft line 2");

  const line2Start = "draft line 1\n".length;
  input.setSelectionRange(line2Start, line2Start);
  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "draft line 1\ndraft line 2");

  input.setSelectionRange(0, 5);
  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "draft line 1\ndraft line 2");

  input.setSelectionRange(5, 5);
  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "multi B line 1\nmulti B line 2\nmulti B line 3");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "multi B line 1\nmulti B line 2\nmulti B line 3");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "multi A line 1\nmulti A line 2");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "oldest single");
  assert.strictEqual(input.selectionStart, 0);
  assert.strictEqual(input.selectionEnd, 0);

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "multi A line 1\nmulti A line 2");
  assert.strictEqual(input.selectionStart, input.value.length);
  assert.strictEqual(input.selectionEnd, input.value.length);

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "multi B line 1\nmulti B line 2\nmulti B line 3");
  assert.strictEqual(input.selectionStart, input.value.length);
  assert.strictEqual(input.selectionEnd, input.value.length);

  input.setSelectionRange(input.value.length - 3, input.value.length);
  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);

  input.setSelectionRange(input.value.length, input.value.length);
  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "draft line 1\ndraft line 2");
  assert.strictEqual(input.selectionStart, input.value.length);
  assert.strictEqual(input.selectionEnd, input.value.length);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_history_dedup_reset_and_modifier_guards() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeNode(id, tag) {
    const classes = new Set();
    const listeners = new Map();
    return {
      id,
      tagName: tag || "DIV",
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: false,
      disabled: false,
      scrollHeight: 60,
      selectionStart: 0,
      selectionEnd: 0,
      style: { height: "", overflowY: "" },
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      setAttribute() {},
      getAttribute() { return null; },
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        let prevented = false;
        const event = Object.assign({
          preventDefault() { prevented = true; },
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
        return { prevented };
      },
      focus() {},
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode(id, id === "conversation-input" ? "TEXTAREA" : "DIV");
    }
    return elements[id];
  }

  global.window = {
    innerHeight: 1000,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  let nextSeq = 1;
  global.fetch = async () => ({
    ok: true,
    status: 200,
    async json() { return { seq: nextSeq++ }; },
  });

  bindEvents();
  surfaceToken = "tok-guards";

  const input = getEl("conversation-input");

  input.value = "alpha";
  await submitMessage();
  input.value = "alpha";
  await submitMessage();
  input.value = "beta";
  await submitMessage();
  input.value = "beta";
  await submitMessage();
  input.value = "alpha";
  await submitMessage();

  const ignoredEvents = [
    { key: "ArrowUp", shiftKey: true },
    { key: "ArrowUp", ctrlKey: true },
    { key: "ArrowUp", altKey: true },
    { key: "ArrowUp", metaKey: true },
    { key: "ArrowUp", isComposing: true },
    { key: "ArrowUp", keyCode: 229 },
  ];
  input.value = "live";
  input.setSelectionRange(0, 0);
  for (const evt of ignoredEvents) {
    const res = await input.trigger("keydown", evt);
    assert.strictEqual(res.prevented, false);
    assert.strictEqual(input.value, "live");
  }

  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "alpha");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "beta");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "alpha");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "alpha");

  const ignoredDown = [
    { key: "ArrowDown", shiftKey: true },
    { key: "ArrowDown", ctrlKey: true },
    { key: "ArrowDown", altKey: true },
    { key: "ArrowDown", metaKey: true },
    { key: "ArrowDown", isComposing: true },
    { key: "ArrowDown", keyCode: 229 },
  ];
  for (const evt of ignoredDown) {
    const res = await input.trigger("keydown", evt);
    assert.strictEqual(res.prevented, false);
    assert.strictEqual(input.value, "alpha");
  }

  input.value = "alpha edited";
  input.setSelectionRange(input.value.length, input.value.length);
  await input.trigger("input");

  let res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, false);
  assert.strictEqual(input.value, "alpha edited");

  res = await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "alpha");

  res = await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(res.prevented, true);
  assert.strictEqual(input.value, "alpha edited");

  input.value = "stale draft";
  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "alpha");
  input.value = "submitted entry";
  await submitMessage();
  assert.strictEqual(input.value, "");

  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "submitted entry");
  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn harness_and_review_action_entries_render_compactly_and_skip_composer_history() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  const ts = "2026-01-01T00:00:00Z";
  const taggedCases = [
    {
      event_kind: "combine_ok",
      accent: "harness-pass",
      text: "Request req-1 is combined on branch blyte/combined/req-1. Tell the user it is ready.",
    },
    {
      event_kind: "combine_failed",
      accent: "harness-fail",
      text: "Combine failed for request req-2: conflict in src/lib.rs.",
    },
    {
      event_kind: "review_flagged",
      accent: "harness-warn",
      text: "Run r3 passed its check but review flagged it: missing test.",
    },
    {
      event_kind: "run_failed",
      accent: "harness-fail",
      text: "Run r4 did not pass: cargo test failed.",
    },
    {
      event_kind: "research_done",
      accent: "harness-research",
      text: "Research run r5 finished: read report at reports/r5.md",
    },
  ];

  for (let idx = 0; idx < taggedCases.length; idx += 1) {
    const c = taggedCases[idx];
    const entry = {
      seq: idx + 1,
      ts,
      kind: "user_message",
      text: c.text,
      reports: [],
      queued: false,
      source: "harness",
      event_kind: c.event_kind,
    };
    const html = renderEntry(entry);
    assert.ok(html.includes("entry-harness"), html);
    assert.ok(html.includes(c.accent), html);
    assert.ok(html.includes('<span class="harness-badge">blyte</span>'), html);
    assert.ok(html.includes("<details class=\"harness-details\">"), html);
    assert.ok(!html.includes("msg-line user"), html);
    assert.strictEqual(isHumanUserMessageEntry(entry), false);
  }

  const legacyCases = [
    { text: "Request req-9 is combined on branch blyte/combined/req-9. Extra prompt.", accent: "harness-pass" },
    { text: "Combine failed for request req-9: merge conflict.", accent: "harness-fail" },
    { text: "Run r9 did not pass: build broke.", accent: "harness-fail" },
    { text: "Run r9 passed its check but review flagged it: lint issue.", accent: "harness-warn" },
    { text: "Research run r9 finished: see report.md", accent: "harness-research" },
  ];

  for (let idx = 0; idx < legacyCases.length; idx += 1) {
    const c = legacyCases[idx];
    const entry = {
      seq: 20 + idx,
      ts,
      kind: "user_message",
      text: c.text,
      reports: [],
      queued: false,
    };
    const html = renderEntry(entry);
    assert.ok(html.includes("entry-harness"), html);
    assert.ok(html.includes(c.accent), html);
    assert.ok(!html.includes("msg-line user"), html);
    assert.strictEqual(isHumanUserMessageEntry(entry), false);
  }

  const reviewSendBack = {
    seq: 40,
    ts,
    kind: "user_message",
    text: "Fix edge case",
    reports: [],
    queued: false,
    source: "review_action",
    event_kind: "send_back",
  };
  const reviewHtml = renderEntry(reviewSendBack);
  assert.ok(reviewHtml.includes("entry-review-action"), reviewHtml);
  assert.ok(reviewHtml.includes("you · sent back"), reviewHtml);
  assert.ok(!reviewHtml.includes("msg-line user"), reviewHtml);
  assert.strictEqual(isHumanUserMessageEntry(reviewSendBack), false);

  const reviewRedo = {
    seq: 41,
    ts,
    kind: "user_message",
    text: "Retry cleanly",
    reports: [],
    queued: false,
    source: "review_action",
    event_kind: "redo",
  };
  const redoHtml = renderEntry(reviewRedo);
  assert.ok(redoHtml.includes("entry-review-action"), redoHtml);
  assert.ok(redoHtml.includes("you · redid"), redoHtml);
  assert.strictEqual(isHumanUserMessageEntry(reviewRedo), false);

  const humanEntry = {
    seq: 50,
    ts,
    kind: "user_message",
    text: "Real human message",
    reports: [],
    queued: false,
  };
  const humanHtml = renderEntry(humanEntry);
  assert.ok(humanHtml.includes("msg-line user"), humanHtml);
  assert.ok(!humanHtml.includes("entry-harness"), humanHtml);
  assert.strictEqual(isHumanUserMessageEntry(humanEntry), true);

  const notice1 = renderEntry({
    seq: 60,
    ts,
    kind: "error",
    message: "blyte restarted: the model remembers the conversation above",
  });
  assert.ok(notice1.includes("entry-notice"), notice1);
  assert.ok(!notice1.includes("entry-error"), notice1);

  const notice2 = renderEntry({
    seq: 61,
    ts,
    kind: "error",
    message: "blyte restarted on a different kind of model: the model has a summary of the conversation above",
  });
  assert.ok(notice2.includes("entry-notice"), notice2);
  assert.ok(!notice2.includes("entry-error"), notice2);

  const realErr = renderEntry({
    seq: 62,
    ts,
    kind: "error",
    message: "provider request failed",
  });
  assert.ok(realErr.includes("entry-error"), realErr);
  assert.ok(!realErr.includes("entry-notice"), realErr);

  const elements = Object.create(null);
  function makeEl(id) {
    const classes = new Set();
    return {
      id,
      innerHTML: "",
      textContent: "",
      value: "",
      hidden: false,
      disabled: false,
      scrollHeight: 40,
      scrollTop: 0,
      clientHeight: 40,
      children: [],
      style: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, f) { const on = f === undefined ? !classes.has(c) : Boolean(f); if (on) classes.add(c); else classes.delete(c); return on; },
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      appendChild(child) { this.children.push(child); },
      insertAdjacentHTML() {},
      setAttribute() {},
      getAttribute() { return null; },
      removeAttribute() {},
    };
  }
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) {
      if (!elements[id]) elements[id] = makeEl(id);
      return elements[id];
    },
    createElement() {
      const el = makeEl("tmp");
      el.content = { firstElementChild: null };
      return el;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };
  global.window = { innerHeight: 800, addEventListener() {} };

  applyLogEntries([
    humanEntry,
    {
      seq: 51,
      ts,
      kind: "user_message",
      text: "Request req-1 is combined on branch blyte/combined/req-1.",
      reports: [],
      queued: true,
      source: "harness",
      event_kind: "combine_ok",
    },
    {
      seq: 52,
      ts,
      kind: "user_message",
      text: "Run r2 did not pass: test failure",
      reports: [],
      queued: true,
    },
    reviewSendBack,
  ], { isReplay: true });

  assert.deepStrictEqual(composerHistory, ["Real human message"]);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn code_block_copy_run_inline_code_dblclick_and_selection_copy_guards() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  const md = [
    "Check `crates/blyte-cli/src/session.rs` first.",
    "",
    "```rust",
    "fn main() {",
    "    println!(\"hi\");",
    "}",
    "```",
    "",
    "```bash",
    "$ cargo test --workspace",
    "```",
    "",
    "```",
    "! git status -sb",
    "```",
    "",
    "```",
    "plain block",
    "```",
  ].join("\n");

  const html = renderReportMarkdown(md);
  assert.ok(html.includes('class="code-block" data-code-lang="rust"'), html);
  assert.ok(html.includes('<span class="code-block-lang">rust</span>'), html);
  assert.ok(html.includes('class="code-block" data-code-lang="bash"'), html);
  assert.ok(html.includes('<span class="code-block-lang">bash</span>'), html);
  assert.ok(html.includes('<span class="code-block-lang">code</span>'), html);

  const blocks = html.split('<div class="code-block"').slice(1);
  assert.strictEqual(blocks.length, 4, html);
  assert.ok(blocks[0].includes('data-copy-code="1"'), blocks[0]);
  assert.ok(!blocks[0].includes('data-run-code="1"'), blocks[0]);
  assert.ok(blocks[1].includes('data-copy-code="1"'), blocks[1]);
  assert.ok(blocks[1].includes('data-run-code="1"'), blocks[1]);
  assert.ok(blocks[2].includes('data-copy-code="1"'), blocks[2]);
  assert.ok(blocks[2].includes('data-run-code="1"'), blocks[2]);
  assert.ok(blocks[3].includes('data-copy-code="1"'), blocks[3]);
  assert.ok(!blocks[3].includes('data-run-code="1"'), blocks[3]);

  const indentedListMd = [
    "1. Authenticate:",
    "   ```bash",
    "   ! gh auth login -h github.com",
    "   ```",
    "2. Push:",
    "   ```bash",
    "   ! git push -u origin main",
    "   ```",
  ].join("\n");
  const indentedHtml = renderReportMarkdown(indentedListMd);
  const indentedBlocks = indentedHtml.split('<div class="code-block"').slice(1);
  assert.strictEqual(indentedBlocks.length, 2, indentedHtml);
  assert.ok(indentedBlocks[0].includes('data-code-lang="bash"'), indentedBlocks[0]);
  assert.ok(indentedBlocks[0].includes('data-run-code="1"'), indentedBlocks[0]);
  assert.ok(indentedBlocks[0].includes('<code>! gh auth login -h github.com</code>'), indentedBlocks[0]);
  assert.ok(indentedBlocks[1].includes('data-run-code="1"'), indentedBlocks[1]);
  assert.ok(indentedBlocks[1].includes('<code>! git push -u origin main</code>'), indentedBlocks[1]);

  const copied = [];
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        async writeText(t) {
          copied.push(t);
        },
      },
    },
  });

  let focused = false;
  const classes = new Set();
  const input = {
    id: "conversation-input",
    tagName: "TEXTAREA",
    value: "",
    placeholder: "",
    disabled: false,
    selectionStart: 0,
    selectionEnd: 0,
    scrollHeight: 40,
    style: {},
    setSelectionRange(s, e) { this.selectionStart = s; this.selectionEnd = e; },
    focus() { focused = true; },
  };
  const indicator = {
    id: "composer-shell-indicator",
    hidden: true,
    classList: {
      toggle() {},
    },
    querySelector() { return { textContent: "" }; },
  };
  const form = {
    id: "conversation-form",
    classList: {
      toggle(c, f) { if (f) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
  };
  const sendBtn = { id: "conversation-send", textContent: "Send", disabled: false };
  const errEl = { id: "composer-error", hidden: true, textContent: "" };
  const thread = { id: "conversation-thread", tagName: "DIV" };
  const byId = {
    "conversation-input": input,
    "composer-shell-indicator": indicator,
    "conversation-form": form,
    "conversation-send": sendBtn,
    "composer-error": errEl,
    "conversation-thread": thread,
  };

  let selectedRangeNode = null;
  const fakeSelection = {
    isCollapsed: false,
    anchorNode: null,
    focusNode: null,
    removed: false,
    added: [],
    toString() { return "selected text"; },
    removeAllRanges() { this.removed = true; },
    addRange(r) { this.added.push(r); },
  };

  global.window = {
    innerHeight: 900,
    getSelection() { return fakeSelection; },
  };
  global.document = {
    getElementById(id) { return byId[id] || null; },
    createRange() {
      return {
        selectNodeContents(node) { selectedRangeNode = node; },
      };
    },
  };

  surfaceToken = "tok-code";
  sessionBusy = false;
  mode = "design";

  const copyBtn = {
    textContent: "Copy",
    dataset: {},
    closest(sel) {
      if (sel === "[data-copy-code]") return this;
      if (sel === ".code-block") return { querySelector: () => ({ textContent: "fn main() {}\n" }) };
      return null;
    },
  };
  assert.strictEqual(handleCodeBlockClick({ target: copyBtn }), true);
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(copied, ["fn main() {}\n"]);
  assert.strictEqual(copyBtn.textContent, "Copied");
  if (copyBtn._flashTimer) clearTimeout(copyBtn._flashTimer);

  const runBtn = {
    closest(sel) {
      if (sel === "[data-run-code]") return this;
      if (sel === ".code-block") return { querySelector: () => ({ textContent: "$ cargo test --workspace\n" }) };
      return null;
    },
  };
  assert.strictEqual(handleCodeBlockClick({ target: runBtn }), true);
  assert.strictEqual(input.value, "! cargo test --workspace");
  assert.strictEqual(focused, true);
  assert.strictEqual(form.classList.contains("shell-mode"), true);

  const bangRunBtn = {
    closest(sel) {
      if (sel === "[data-run-code]") return this;
      if (sel === ".code-block") return { querySelector: () => ({ textContent: "! git status -sb" }) };
      return null;
    },
  };
  assert.strictEqual(handleCodeBlockClick({ target: bangRunBtn }), true);
  assert.strictEqual(input.value, "! git status -sb");

  const quietBangRunBtn = {
    closest(sel) {
      if (sel === "[data-run-code]") return this;
      if (sel === ".code-block") return { querySelector: () => ({ textContent: "!! gh pr close 644" }) };
      return null;
    },
  };
  assert.strictEqual(handleCodeBlockClick({ target: quietBangRunBtn }), true);
  assert.strictEqual(input.value, "!! gh pr close 644");

  let prevented = false;
  const inlineCode = {
    tagName: "CODE",
    textContent: "crates/blyte-cli/src/session.rs",
    closest(sel) {
      if (sel === "code") return this;
      if (sel === "pre") return null;
      return null;
    },
  };
  handleInlineCodeDblClick({ target: inlineCode, preventDefault() { prevented = true; } });
  assert.strictEqual(selectedRangeNode, inlineCode);
  assert.strictEqual(fakeSelection.removed, true);
  assert.strictEqual(fakeSelection.added.length, 1);
  assert.strictEqual(prevented, true);

  selectedRangeNode = null;
  const blockCode = {
    tagName: "CODE",
    closest(sel) {
      if (sel === "code") return this;
      if (sel === "pre") return { tagName: "PRE" };
      return null;
    },
  };
  handleInlineCodeDblClick({ target: blockCode, preventDefault() {} });
  assert.strictEqual(selectedRangeNode, null);

  copied.length = 0;
  const msgNode = { tagName: "P", parentNode: thread };
  fakeSelection.anchorNode = msgNode;
  fakeSelection.focusNode = msgNode;

  const btnTarget = { tagName: "BUTTON", parentNode: thread, closest() { return this; } };
  handleChatPointerDown({ clientX: 10, clientY: 10 });
  handleChatSelectionCopy({ button: 0, clientX: 50, clientY: 10, detail: 1, target: btnTarget });
  assert.strictEqual(copied.length, 0, "button click must not clobber clipboard");

  handleChatPointerDown({ clientX: 10, clientY: 10 });
  handleChatSelectionCopy({ button: 0, clientX: 11, clientY: 11, detail: 1, target: msgNode });
  assert.strictEqual(copied.length, 0, "tiny accidental click (<4px) must not clobber clipboard");

  handleChatPointerDown({ clientX: 10, clientY: 10 });
  handleChatSelectionCopy({ button: 0, clientX: 40, clientY: 10, detail: 1, target: msgNode });
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(copied, ["selected text"]);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn shell_ux_placeholder_optimistic_running_busy_guard_and_card_controls() {
    let html = blyte_cli::serve::surface_page_html();
    assert!(
        html.contains(r#".shell-cmd::before"#)
            && html.contains(r#"content: "$ ""#)
            && html.contains("user-select: none"),
        "expected CSS ::before prompt with user-select: none on .shell-cmd"
    );
    assert!(
        html.contains("--color-code-bg"),
        "expected --color-code-bg token in stylesheet"
    );

    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeEl(id, tag) {
    const classes = new Set();
    const attrs = new Map();
    const listeners = new Map();
    const el = {
      id,
      tagName: (tag || "DIV").toUpperCase(),
      value: "",
      placeholder: "",
      textContent: "",
      innerHTML: "",
      hidden: id === "composer-shell-indicator" || id === "composer-error",
      disabled: false,
      scrollHeight: 40,
      scrollTop: 0,
      clientHeight: 40,
      selectionStart: 0,
      selectionEnd: 0,
      style: {},
      children: [],
      parentNode: null,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      setSelectionRange(s, e) { this.selectionStart = s; this.selectionEnd = e; },
      focus() { this._focused = true; },
      appendChild(child) {
        child.parentNode = this;
        this.children.push(child);
        return child;
      },
      removeChild(child) {
        const idx = this.children.indexOf(child);
        if (idx >= 0) this.children.splice(idx, 1);
        child.parentNode = null;
      },
      remove() {
        if (this.parentNode) this.parentNode.removeChild(this);
      },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      querySelector(sel) {
        if (sel === ".composer-shell-note" && this._noteEl) return this._noteEl;
        if (sel === '[data-shell-pending="1"]') {
          return this.children.find(c => c._pending) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-shell-pending="1"]') {
          return this.children.filter(c => c._pending);
        }
        return [];
      },
      insertAdjacentHTML(pos, markup) {
        const child = makeEl("", "DIV");
        child.innerHTML = markup;
        if (markup.includes('data-shell-pending="1"')) child._pending = true;
        this.appendChild(child);
      },
    };
    return el;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input" ? "TEXTAREA" : id === "conversation-send" ? "BUTTON" : "DIV";
      elements[id] = makeEl(id, tag);
      if (id === "composer-shell-indicator") {
        elements[id]._noteEl = makeEl("", "SPAN");
      }
    }
    return elements[id];
  }

  global.window = { innerHeight: 900, addEventListener() {} };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      const wrap = makeEl("", tag);
      Object.defineProperty(wrap, "firstElementChild", {
        get() {
          const child = makeEl("", "DIV");
          child.innerHTML = wrap.innerHTML;
          if (wrap.innerHTML.includes('data-shell-pending="1"')) child._pending = true;
          return child;
        },
      });
      return wrap;
    },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  surfaceToken = "tok-shell-ux";
  sessionBusy = false;
  updateMissingTokenUI();
  const input = getEl("conversation-input");
  const sendBtn = getEl("conversation-send");
  const indicator = getEl("composer-shell-indicator");
  const thread = getEl("conversation-thread");

  assert.ok(
    input.placeholder.includes("! to run a shell command"),
    "expected ! shell hint preserved in placeholder: " + input.placeholder
  );

  sessionBusy = true;
  input.value = "! git status";
  updateComposerMode();
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(indicator.classList.contains("shell-busy"), true);
  assert.strictEqual(
    indicator._noteEl.textContent,
    "Will queue to run after the current turn finishes (Ctrl+Enter to interrupt)"
  );
  assert.strictEqual(sendBtn.disabled, false);
  assert.strictEqual(sendBtn.textContent, "Queue");

  let fetchCalls = 0;
  let resolveFetch = null;
  global.fetch = () => {
    fetchCalls += 1;
    return new Promise((resolve) => {
      resolveFetch = resolve;
    });
  };
  const queuedPromise = submitMessage();
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(fetchCalls, 1, "busy shell submission must POST /api/shell to queue");
  assert.strictEqual(thread.children.length, 0, "busy shell submit must not insert shell-running card");
  resolveFetch({
    ok: true,
    status: 202,
    async json() {
      return {
        queued: true,
        command: "git status",
        quiet: false,
      };
    },
  });
  await queuedPromise;
  assert.strictEqual(thread.children.length, 1, "queued shell card must be inserted on 202");
  assert.ok(thread.children[0].innerHTML.includes("shell-queued"), thread.children[0].innerHTML);
  assert.ok(thread.children[0].innerHTML.includes("queued"), thread.children[0].innerHTML);
  removeQueuedShellCard("git status");
  assert.strictEqual(thread.children.length, 0);

  sessionBusy = false;
  input.value = "! git status";
  updateComposerMode();
  assert.strictEqual(sendBtn.disabled, false);
  assert.strictEqual(indicator.classList.contains("shell-busy"), false);

  fetchCalls = 0;
  const submitPromise = submitMessage();
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(input.value, "", "textarea must clear immediately on ! submit");
  assert.strictEqual(fetchCalls, 1);
  assert.strictEqual(thread.children.length, 1, "optimistic shell-running card must be inserted");
  assert.ok(thread.children[0].innerHTML.includes("shell-running"), thread.children[0].innerHTML);
  assert.ok(thread.children[0].innerHTML.includes("running"), thread.children[0].innerHTML);
  assert.ok(thread.children[0].innerHTML.includes("git status"), thread.children[0].innerHTML);

  resolveFetch({
    ok: true,
    status: 200,
    async json() {
      return {
        seq: 99,
        command: "git status",
        exit_code: 0,
        output: "clean\n",
        truncated: false,
        timed_out: false,
        duration_ms: 15,
      };
    },
  });
  await submitPromise;
  assert.strictEqual(thread.children.length, 0, "optimistic shell-running card must be removed after completion");
  assert.strictEqual(shellInFlight, false);
  assert.strictEqual(sendBtn.disabled, false);

  const noOutputCard = renderEntry({
    seq: 100,
    ts: "2026-01-01T00:00:00Z",
    kind: "shell_command",
    command: "true",
    exit_code: 0,
    output: "",
    truncated: false,
    timed_out: false,
    duration_ms: 5,
  });
  assert.ok(noOutputCard.includes('data-shell-copy-cmd="1"'), noOutputCard);
  assert.ok(noOutputCard.includes('data-shell-rerun="1"'), noOutputCard);
  assert.ok(!noOutputCard.includes('data-shell-copy-output="1"'), noOutputCard);
  assert.ok(!noOutputCard.includes('data-shell-toggle-output="1"'), noOutputCard);

  const longOutput = Array.from({ length: 25 }, (_, i) => "line " + i).join("\n");
  const longCard = renderEntry({
    seq: 101,
    ts: "2026-01-01T00:00:01Z",
    kind: "shell_command",
    command: "seq 1 25",
    exit_code: 0,
    output: longOutput,
    truncated: false,
    timed_out: false,
    duration_ms: 20,
  });
  assert.ok(longCard.includes('data-shell-copy-cmd="1"'), longCard);
  assert.ok(longCard.includes('data-shell-copy-output="1"'), longCard);
  assert.ok(longCard.includes('data-shell-rerun="1"'), longCard);
  assert.ok(longCard.includes('data-shell-toggle-output="1"') && longCard.includes('aria-expanded="false">Show all 25 lines<'), longCard);

  const copied = [];
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        async writeText(t) { copied.push(t); },
      },
    },
  });
  const preClasses = new Set();
  const fakePre = {
    textContent: longOutput,
    classList: {
      toggle(c) {
        if (preClasses.has(c)) { preClasses.delete(c); return false; }
        preClasses.add(c);
        return true;
      },
      contains(c) { return preClasses.has(c); },
    },
  };
  const fakeCard = {
    querySelector(sel) {
      if (sel === ".shell-cmd") return { textContent: "seq 1 25" };
      if (sel === ".shell-output") return fakePre;
      return null;
    },
  };

  const copyCmdBtn = {
    textContent: "Copy cmd",
    dataset: {},
    closest(sel) { return sel === "[data-shell-copy-cmd]" ? this : sel === ".entry-shell" ? fakeCard : null; },
  };
  assert.strictEqual(handleShellCardClick({ target: copyCmdBtn }), true);
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(copied, ["seq 1 25"]);
  if (copyCmdBtn._flashTimer) clearTimeout(copyCmdBtn._flashTimer);

  const copyOutBtn = {
    textContent: "Copy output",
    dataset: {},
    closest(sel) { return sel === "[data-shell-copy-output]" ? this : sel === ".entry-shell" ? fakeCard : null; },
  };
  assert.strictEqual(handleShellCardClick({ target: copyOutBtn }), true);
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(copied, ["seq 1 25", longOutput]);
  if (copyOutBtn._flashTimer) clearTimeout(copyOutBtn._flashTimer);

  const rerunBtn = {
    closest(sel) { return sel === "[data-shell-rerun]" ? this : sel === ".entry-shell" ? fakeCard : null; },
  };
  assert.strictEqual(handleShellCardClick({ target: rerunBtn }), true);
  assert.strictEqual(input.value, "! seq 1 25");
  assert.strictEqual(input._focused, true);

  let ariaExpanded = "false";
  const toggleBtn = {
    textContent: "Expand",
    setAttribute(k, v) { if (k === "aria-expanded") ariaExpanded = v; },
    closest(sel) { return sel === "[data-shell-toggle-output]" ? this : sel === ".entry-shell" ? fakeCard : null; },
  };
  assert.strictEqual(handleShellCardClick({ target: toggleBtn }), true);
  assert.strictEqual(fakePre.classList.contains("shell-output-expanded"), true);
  assert.strictEqual(toggleBtn.textContent, "Collapse");
  assert.strictEqual(ariaExpanded, "true");
  assert.strictEqual(handleShellCardClick({ target: toggleBtn }), true);
  assert.strictEqual(fakePre.classList.contains("shell-output-expanded"), false);
  assert.strictEqual(toggleBtn.textContent, "Expand");
  assert.strictEqual(ariaExpanded, "false");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn review_card_omits_accept_on_error_and_already_merged_and_groups_merged_runs() {
    let script = format!(
        r##"{}
(async () => {{
  stubRunsFetch([
    makeRun("ERR1", {{ outcome: "error", card: "exception", flags: ["build failed"], already_merged: null }}),
    makeRun("MERGED1", {{ outcome: "verified", card: "clean", already_merged: "squash" }}),
    makeRun("OK1", {{ outcome: "verified", card: "clean", already_merged: null }}),
    makeRun("HELD1", {{ outcome: "verified", card: "clean", hold: {{ note: "wait for docs", ts: 1700 }}, already_merged: null }}),
  ]);

  await fetchRuns();
  switchMode("review");
  const byId = new Map(liveRuns.runs.map(r => [r.id, r]));

  const errHtml = renderRunCard(byId.get("ERR1"));
  assert.ok(!errHtml.includes('data-action="accept"'), "error run must omit Accept button");
  assert.ok(errHtml.includes('data-action="dismiss"'), "error run must render Dismiss button");

  const mergedHtml = renderRunCard(byId.get("MERGED1"));
  assert.ok(!mergedHtml.includes('data-action="accept"'), "already_merged run must omit Accept button");
  assert.ok(mergedHtml.includes("already in main"), "already_merged run must show pill");
  assert.ok(mergedHtml.includes('data-action="dismiss"'), "already_merged run must render Dismiss button");

  const okHtml = renderRunCard(byId.get("OK1"));
  assert.ok(okHtml.includes('data-action="accept"'), "verified unmerged run must render Accept button");

  const heldHtml = renderRunCard(byId.get("HELD1"));
  assert.ok(heldHtml.includes('data-action="unhold"'), "held run must render Release hold button");
  assert.ok(heldHtml.includes("Release hold"), "held run button label must say Release hold");

  alreadyMergedOpen = true;
  renderAll(true);

  assert.strictEqual(
    document.getElementById("mode-review").textContent,
    "Review (3)",
    "already_merged run must be excluded from Review (N) badge"
  );
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(queueHtml.includes("Already in main (1)"), "must render collapsible Already in main group");
  assert.ok(queueHtml.includes("data-dismiss-all-merged"), "must render Dismiss all button");
  assert.ok(queueHtml.includes('data-run-key="MERGED1"'), "merged run must render inside Already in main group");
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn review_card_redo_inline_confirmation_and_inflight_disabled_states() {
    let script = format!(
        r##"{}
(async () => {{
  const listeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.addEventListener = () => {{}};
  global.window = {{ innerHeight: 900, addEventListener() {{}} }};
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el.addEventListener) {{
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      }};
    }}
    return el;
  }};
  bindEvents();

  surfaceToken = "tok-redo-test";
  const decisionCalls = [];
  stubRunsFetch([
    makeRun("V1", {{ outcome: "verified", card: "clean", already_merged: null }}),
    makeRun("V2", {{ outcome: "verified", card: "clean", already_merged: null }}),
    makeRun("E1", {{ outcome: "verified", card: "exception", flags: ["needs check"], already_merged: null }}),
    makeRun("E2", {{ outcome: "verified", card: "exception", flags: ["needs check"], already_merged: null }}),
  ]);
  const origFetch = global.fetch;
  global.fetch = async (url, opts) => {{
    if (url.endsWith("/decision")) {{
      decisionCalls.push({{ url, method: opts.method, body: JSON.parse(opts.body) }});
      return {{
        ok: true,
        status: 200,
        async json() {{ return {{ ok: true, verdict: "redone" }}; }},
      }};
    }}
    return origFetch(url, opts);
  }};

  await fetchRuns();
  switchMode("review");
  const byId = new Map(liveRuns.runs.map(r => [r.id, r]));
  const cleanRun = byId.get("V1");
  const excRun = byId.get("E1");

  pendingNoteAction.set("E1", "redo");
  const redoFormHtml = renderRunCard(excRun);
  assert.ok(redoFormHtml.includes("Optional reason..."), "redo form must show Optional reason placeholder");
  assert.ok(redoFormHtml.includes("Confirm Redo"), "redo form must show Confirm Redo button");
  assert.ok(redoFormHtml.includes("Cancel"), "redo form must show Cancel button");
  assert.ok(redoFormHtml.includes('data-note-action="redo"'), "redo form must target redo");

  const queueSubmitListeners = listeners.get("queue:submit") || [];
  assert.ok(queueSubmitListeners.length > 0, "queue must register a submit listener");

  let sendBackPrevented = false;
  noteDrafts.delete("E2");
  for (const fn of queueSubmitListeners) {{
    fn({{
      preventDefault() {{ sendBackPrevented = true; }},
      target: {{
        closest(sel) {{
          return sel === "[data-note-form]" ? {{ dataset: {{ noteForm: "E2", noteAction: "send_back" }} }} : null;
        }},
      }},
    }});
  }}
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(sendBackPrevented, true, "send_back form submit must call preventDefault");
  assert.strictEqual(decisionCalls.length, 0, "send_back with empty note must not post");
  assert.ok(noteErrors.has("E2"), "send_back with empty note must set a note error");
  noteErrors.delete("E2");

  let redoPrevented = false;
  noteDrafts.delete("E1");
  for (const fn of queueSubmitListeners) {{
    fn({{
      preventDefault() {{ redoPrevented = true; }},
      target: {{
        closest(sel) {{
          return sel === "[data-note-form]" ? {{ dataset: {{ noteForm: "E1", noteAction: "redo" }} }} : null;
        }},
      }},
    }});
  }}
  await new Promise(r => setTimeout(r, 0));
  assert.strictEqual(redoPrevented, true, "redo form submit must call preventDefault");
  assert.strictEqual(noteErrors.has("E1"), false, "redo with empty note must not set a note error");
  assert.strictEqual(decisionCalls.length, 1, "redo form submit with empty note must post decision");
  assert.strictEqual(decisionCalls[0].url, "/api/runs/E1/decision");
  assert.strictEqual(decisionCalls[0].body.action, "redo");

  optimisticDecisionKeys.delete("E1");
  pendingNoteAction.delete("E1");
  decisionInFlight.set("E1", "hold");
  const pendingHtml = renderRunCard(excRun);
  assert.ok(pendingHtml.includes("is-busy"), "in-flight card must have is-busy class");
  assert.ok(pendingHtml.includes(" disabled"), "in-flight card buttons must be disabled");
  decisionInFlight.delete("E1");

  const grp = runGroupName(cleanRun);
  acceptAllCleanInFlight.add(grp);
  renderAll(true);
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(
    queueHtml.includes('data-accept-all-clean="' + grp + '" disabled'),
    "Accept all clean button must be disabled while in flight"
  );
  acceptAllCleanInFlight.clear();
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn undone_in_place_clean_run_renders_dismiss_not_accept() {
    let script = format!(
        r##"{}
(async () => {{
  stubRunsFetch([
    makeRun("IP_UNDONE", {{
      outcome: "finished",
      in_place: true,
      undone: true,
      card: "clean",
      already_merged: null,
    }}),
    makeRun("IP_ACTIVE", {{
      outcome: "finished",
      in_place: true,
      undone: false,
      card: "clean",
      already_merged: null,
    }}),
  ]);

  await fetchRuns();
  switchMode("review");
  const byId = new Map(liveRuns.runs.map(r => [r.id, r]));
  const undoneRun = byId.get("IP_UNDONE");
  const activeRun = byId.get("IP_ACTIVE");

  assert.strictEqual(canAcceptRun(undoneRun), false, "undone in-place run must not be acceptable");
  assert.strictEqual(canDismissRun(undoneRun), true, "undone in-place run must be dismissible");
  assert.strictEqual(canAcceptRun(activeRun), true, "non-undone in-place run must be acceptable");
  assert.strictEqual(canDismissRun(activeRun), false, "non-undone in-place run must not be dismissible");

  renderAll(true);
  const queueHtml = document.getElementById("queue").innerHTML;
  assert.ok(
    queueHtml.includes('data-action="dismiss" data-run-key="IP_UNDONE"'),
    "undone in-place clean row must render Dismiss action"
  );
  assert.ok(
    !queueHtml.includes('data-action="accept" data-run-key="IP_UNDONE"'),
    "undone in-place clean row must not render Accept action"
  );
  assert.ok(
    queueHtml.includes('data-action="accept" data-run-key="IP_ACTIVE"'),
    "active in-place clean row must render Accept action"
  );
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn standalone_requests_tab_removed_and_active_prs_strip_archive_flow() {
    let html = load_surface_html();
    let map_tabs_start = html.find("id=\"map-tabs\"").expect("#map-tabs must exist");
    let map_tabs_end = html[map_tabs_start..].find("</div>").unwrap() + map_tabs_start;
    let map_tabs_html = &html[map_tabs_start..map_tabs_end];
    assert!(
        !map_tabs_html.contains("Requests"),
        "#map-tabs must not contain Requests tab: {map_tabs_html}"
    );

    let script = format!(
        r##"{}
(async () => {{
  surfaceToken = "tok-arch-1";
  const archivedReq = {{
    request: "req-arch",
    runs: ["A1"],
    state: "archived",
    archived_at: 1700000100,
    started_by: null,
  }};
  const doneReq = {{
    request: "req-done",
    runs: ["D1"],
    state: "done",
    started_by: null,
  }};
  const activeReq = {{
    request: "req-active",
    runs: ["C1"],
    state: "combined",
    branch: "blyte/req-active",
    commits: [{{ sha: "abcdef1234567", subject: "feat: active" }}],
    check: "ran",
    pushed: true,
    landed: false,
    pull_request_url: "https://github.com/example/repo/pull/55",
    started_by: null,
  }};

  liveRequests = [archivedReq, doneReq];
  renderRequestsPanel(true);
  assert.strictEqual(
    document.getElementById("active-requests-strip").hidden,
    true,
    "Active PRs strip must be hidden when no actionable requests exist"
  );

  liveRequests = [archivedReq, doneReq, activeReq];
  renderRequestsPanel(true);
  assert.strictEqual(document.getElementById("active-requests-strip").hidden, false);
  const stripHtml = document.getElementById("requests").innerHTML;
  assert.ok(stripHtml.includes('data-request-id="req-active"'));
  assert.ok(!stripHtml.includes('data-request-id="req-arch"'));
  assert.ok(!stripHtml.includes('data-request-id="req-done"'));
  assert.ok(
    stripHtml.includes('data-request-archive="req-active"'),
    "Active PRs strip item must include Archive button"
  );

  const calls = [];
  global.fetch = async (url, opts) => {{
    calls.push({{ url, opts }});
    if (url === "/api/requests/req-active/archive") {{
      return {{
        ok: true,
        status: 200,
        async json() {{ return Object.assign({{}}, activeReq, {{ state: "archived", archived_at: 1700000200 }}); }},
      }};
    }}
    if (url === "/api/requests") {{
      return {{
        ok: true,
        status: 200,
        async json() {{ return [archivedReq, doneReq, Object.assign({{}}, activeReq, {{ state: "archived", archived_at: 1700000200 }})]; }},
      }};
    }}
    throw new Error("unexpected fetch: " + url);
  }};

  await postRequestArchive("req-active");
  assert.strictEqual(calls[0].url, "/api/requests/req-active/archive");
  assert.strictEqual(calls[0].opts.method, "POST");
  assert.strictEqual(calls[0].opts.headers["X-Blyte-Token"], "tok-arch-1");
  assert.strictEqual(
    document.getElementById("active-requests-strip").hidden,
    true,
    "strip must hide once the last active request is archived"
  );
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn runs_pane_displays_live_in_progress_runs_when_groups_empty() {
    let script = format!(
        r##"{}
(async () => {{
  allGroups = [];
  mapTab = "runs";
  mode = "design";
  const mapEl = document.getElementById("map");

  renderMap({{ inProgress: [], undecidedArrived: [] }}, true);
  assert.ok(
    mapEl.innerHTML.includes("No active or waiting runs."),
    "empty inProgress and empty groups must show empty state"
  );

  const startedAt = new Date(Date.now() - 125000).toISOString();
  const activeRun = {{
    key: "grp-a/RUN_LIVE_1",
    id: "RUN_LIVE_1",
    group: "grp-a",
    title: "Implement streaming delta parser",
    turns: 4,
    gate_running: false,
    activity: "Running cargo test",
    started_at: startedAt,
  }};
  const gateRun = {{
    key: "grp-b/RUN_LIVE_2",
    id: "RUN_LIVE_2",
    group: "grp-b",
    title: "Refactor surface renderer",
    turns: 1,
    gate_running: true,
    activity: "cargo clippy",
    started_at: startedAt,
  }};

  renderMap({{ inProgress: [activeRun, gateRun], undecidedArrived: [] }}, true);
  assert.ok(
    !mapEl.innerHTML.includes("No active or waiting runs."),
    "active inProgress runs must not render empty message when allGroups is empty"
  );
  assert.ok(mapEl.innerHTML.includes("map-running-section"), "must render Running section");
  assert.ok(mapEl.innerHTML.includes("RUN_LIVE_1"), "must display active run ID");
  assert.ok(mapEl.innerHTML.includes("Implement streaming delta parser"), "must display active run title");
  assert.ok(mapEl.innerHTML.includes("4 turns"), "must display turn count");
  assert.ok(mapEl.innerHTML.includes("Running cargo test"), "must display last tool/activity");
  assert.ok(mapEl.innerHTML.includes("RUN_LIVE_2"), "must display second active run");
  assert.ok(mapEl.innerHTML.includes("gate running"), "must display gate running state");
  assert.ok(mapEl.innerHTML.includes("1 turn"), "must display singular turn count");
  assert.ok(mapEl.innerHTML.includes('data-map-running-key="grp-a/RUN_LIVE_1"'), "running item must be clickable");

  const mapListeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.addEventListener = () => {{}};
  global.window = {{ innerHeight: 900, addEventListener() {{}} }};
  global.CSS = {{ escape(s) {{ return String(s); }} }};
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el.addEventListener) {{
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!mapListeners.has(key)) mapListeners.set(key, []);
        mapListeners.get(key).push(fn);
      }};
    }}
    return el;
  }};
  global.fetch = async (url) => ({{
    ok: true,
    status: 200,
    async json() {{
      if (String(url).includes("/log")) {{
        return {{
          id: "RUN_LIVE_1",
          running: true,
          turns: 4,
          gate_running: false,
          last_tool: "cargo test",
          activity: "Running cargo test",
          elapsed_secs: 125,
          tail: "[Turn 4]\nRunning cargo test\n",
          truncated: false,
        }};
      }}
      return {{ groups: [], runs: [], running: [activeRun, gateRun], requests: [] }};
    }},
  }});
  liveRuns = {{ groups: [], runs: [], running: [activeRun, gateRun] }};
  surfaceToken = "tok-live-map";
  pollingStopped = false;
  bindEvents();
  const mapClickListeners = mapListeners.get("map:click") || [];
  assert.ok(mapClickListeners.length > 0, "map click listener must be bound");
  for (const fn of mapClickListeners) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-map-running-key]") {{
            return {{ dataset: {{ mapRunningKey: "grp-a/RUN_LIVE_1", mapRunId: "RUN_LIVE_1", mapGroup: "grp-a" }} }};
          }}
          return null;
        }},
      }},
    }});
  }}
  assert.strictEqual(openRunLogId, "RUN_LIVE_1", "clicking running run must open live run-log drawer");
  const drawerEl = global.document.getElementById("run-log-drawer");
  assert.strictEqual(drawerEl.hidden, false, "run-log drawer must become visible");
  assert.ok(drawerEl.innerHTML.includes("Filter group in Review"), "drawer must include Filter group in Review button");

  const drawerClickListeners = mapListeners.get("run-log-drawer:click") || [];
  for (const fn of drawerClickListeners) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-run-log-filter-group]") {{
            return {{ dataset: {{ runLogFilterGroup: "grp-a" }} }};
          }}
          return null;
        }},
      }},
    }});
  }}
  assert.strictEqual(mode, "review", "clicking Filter group in Review must switch to review mode");
  assert.strictEqual(focusedGroup, "grp-a", "clicking Filter group in Review must focus its group");
  stopAllPolling();
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn context_ring_popover_reset_flow_and_context_reset_divider() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"context-popover\""),
        "missing #context-popover"
    );
    assert!(
        html.contains("id=\"context-reset-btn\""),
        "missing #context-reset-btn"
    );

    let harness = r##"
const assert = require("node:assert");

function makeNode(id, tag = "DIV") {
  const attrs = {};
  const listeners = {};
  const classes = new Set();
  const children = [];
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: id === "context-popover" || id === "context-reset-error" || id === "context-reset-busy-note" || id === "composer-shell-indicator" || id === "composer-error" || id === "header-error" || id === "attached-reports" || id === "report-reader" || id === "active-requests-strip",
    disabled: false,
    dataset: {},
    style: {},
    children,
    scrollTop: 0,
    scrollHeight: 0,
    clientHeight: 100,
    _listeners: listeners,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) { if (on === undefined) { if (classes.has(c)) classes.delete(c); else classes.add(c); } else if (on) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs[k] = String(v); },
    getAttribute(k) { return attrs[k]; },
    removeAttribute(k) { delete attrs[k]; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, stopPropagation() {}, preventDefault() {} }); },
    querySelector(sel) {
      if (id === "context-ring" && sel === ".context-ring-fill") return fillEl;
      if (id === "conversation-thread" && sel === ".thread-empty") return null;
      return null;
    },
    querySelectorAll() { return []; },
    insertAdjacentHTML(_pos, markup) { el.innerHTML += markup; },
    appendChild(child) {
      el.innerHTML += child.outerHTML || child.innerHTML || "";
      children.push(child);
      return child;
    },
    insertBefore(child, _ref) {
      el.innerHTML += child.outerHTML || child.innerHTML || "";
      children.push(child);
      return child;
    },
    contains(target) {
      if (target === el) return true;
      if (id === "context-ring-wrap") {
        return target === elements["context-ring"] || target === elements["context-popover"] || target === elements["context-reset-btn"];
      }
      return false;
    },
    focus() {},
    closest() { return null; },
  };
  return el;
}

const fillAttrs = {};
const fillEl = {
  setAttribute(k, v) { fillAttrs[k] = String(v); },
  getAttribute(k) { return fillAttrs[k]; },
};

const elements = {};
function getEl(id) {
  if (!elements[id]) {
    const tag = id === "conversation-input" ? "TEXTAREA"
      : id === "conversation-form" ? "FORM"
      : (id === "model-select" || id === "effort-select") ? "SELECT"
      : (id === "context-ring" || id === "context-reset-btn" || id === "composer-attach") ? "BUTTON"
      : "DIV";
    elements[id] = makeNode(id, tag);
  }
  return elements[id];
}

const docListeners = {};
global.document = {
  title: "",
  body: makeNode("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  createElement(tag) {
    let html = "";
    const firstChild = () => {
      const m = html.match(/data-seq="(\d+)"/);
      return {
        outerHTML: html,
        innerHTML: html,
        dataset: m ? { seq: m[1] } : {},
        getAttribute(k) { return k === "data-seq" && m ? m[1] : null; },
      };
    };
    return {
      tagName: tag.toUpperCase(),
      get innerHTML() { return html; },
      set innerHTML(v) { html = String(v); },
      get firstElementChild() { return firstChild(); },
      get content() { return { get firstElementChild() { return firstChild(); } }; },
    };
  },
  querySelectorAll() { return []; },
  addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
  dispatch(type, evt) { for (const fn of docListeners[type] || []) fn(evt); },
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
  getComputedStyle() { return { lineHeight: "20px", paddingTop: "9px", paddingBottom: "9px" }; },
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

(async () => {
  surfaceToken = "tok-ctx-1";
  bindEvents();

  const initialSession = {
    session_id: "sess-ctx-1",
    repo: "/tmp/demo",
    started_at: "2026-04-01T10:00:00Z",
    queued: 0,
    last_seq: 1,
    model: "claude-opus-4-6",
    effort: "high",
    effort_supported: true,
    busy: false,
    working: false,
    waiting: false,
    repository: true,
    surface_name: "demo",
    boot_id: "boot-1",
    context: {
      input_tokens: 42000,
      context_window: 1000000,
      fold_budget: 100000,
      message_count: 12,
      folded_count: 3,
      mcp_tool_count: 5,
      model: "claude-opus-4-6",
      effort: "high",
    },
  };
  applySessionState(initialSession, true);

  const ringBtn = getEl("context-ring");
  const wrap = getEl("context-ring-wrap");
  const popover = getEl("context-popover");
  const rows = getEl("context-popover-rows");
  const resetBtn = getEl("context-reset-btn");
  const busyNote = getEl("context-reset-busy-note");

  assert.strictEqual(popover.hidden, true, "popover starts closed");

  wrap.dispatch("mouseenter");
  assert.strictEqual(popover.hidden, false, "hovering ring opens popover");
  wrap.dispatch("mouseleave");
  assert.strictEqual(popover.hidden, true, "leaving ring closes unpinned popover");

  ringBtn.dispatch("click");
  assert.strictEqual(popover.hidden, false, "clicking ring pins popover open");
  assert.strictEqual(ringBtn.getAttribute("aria-expanded"), "true");
  assert.ok(rows.innerHTML.includes("42k / 1.0M (4%)"), "popover must show formatted tokens/window: " + rows.innerHTML);
  assert.ok(rows.innerHTML.includes("100k"), "popover must show fold budget: " + rows.innerHTML);
  assert.ok(rows.innerHTML.includes("12 active · 3 folded"), "popover must show active and folded message counts: " + rows.innerHTML);
  assert.ok(rows.innerHTML.includes('data-context-field="mcp_tools"') && rows.innerHTML.includes(">5<"), "popover must show MCP tools count: " + rows.innerHTML);
  assert.ok(rows.innerHTML.includes("claude-opus-4-6"), "popover must show model: " + rows.innerHTML);
  assert.ok(rows.innerHTML.includes("high"), "popover must show effort: " + rows.innerHTML);

  wrap.dispatch("mouseleave");
  assert.strictEqual(popover.hidden, false, "pinned popover stays open on mouseleave");

  document.dispatch("keydown", { key: "Escape" });
  assert.strictEqual(popover.hidden, true, "Escape dismisses popover");

  ringBtn.dispatch("click");
  assert.strictEqual(popover.hidden, false);
  document.dispatch("click", { target: getEl("conversation-thread") });
  assert.strictEqual(popover.hidden, true, "outside click dismisses popover");

  ringBtn.dispatch("click");
  sessionBusy = true;
  renderContextPopover();
  assert.strictEqual(resetBtn.disabled, true, "Reset context must be disabled while busy");
  assert.strictEqual(busyNote.hidden, false, "Busy note must be shown while busy");
  assert.ok(resetBtn.getAttribute("title").includes("Busy"), "disabled button must explain busy state");

  sessionBusy = false;
  renderContextPopover();
  assert.strictEqual(resetBtn.disabled, false, "Reset context must be enabled when idle");

  applyLogEntries([
    { seq: 1, ts: "2026-04-01T10:00:00Z", kind: "user_message", text: "Earlier conversation stays visible", reports: [], queued: false },
    { seq: 2, ts: "2026-04-01T10:00:05Z", kind: "turn", n: 1, text: "Assistant reply stays visible too", tools: [], model: "claude-opus-4-6", input_tokens: 42000, output_tokens: 120, cost_usd: 0.02 },
    { seq: 3, ts: "2026-04-01T10:00:06Z", kind: "idle", turns: 1 },
  ]);
  const threadEl = getEl("conversation-thread");
  assert.ok(threadEl.innerHTML.includes("Earlier conversation stays visible"));
  assert.ok(threadEl.innerHTML.includes("Assistant reply stays visible too"));

  const fetchCalls = [];
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts });
    if (url === "/api/session/clear") {
      return {
        ok: true,
        status: 200,
        async json() { return { ok: true }; },
      };
    }
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return Object.assign({}, initialSession, {
            context: Object.assign({}, initialSession.context, {
              input_tokens: 0,
              message_count: 0,
              folded_count: 0,
            }),
          });
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  await resetSessionContext();
  assert.strictEqual(fetchCalls[0].url, "/api/session/clear");
  assert.strictEqual(fetchCalls[0].opts.method, "POST");
  assert.strictEqual(fetchCalls[0].opts.headers["X-Blyte-Token"], "tok-ctx-1");
  assert.strictEqual(fetchCalls[1].url, "/api/session");
  assert.strictEqual(getEl("context-popover-pct").textContent, "0%", "ring percentage drops to 0% after reset");
  assert.ok(rows.innerHTML.includes("0 / 1.0M (0%)"), "tokens drop to 0 after reset: " + rows.innerHTML);
  assert.ok(threadEl.innerHTML.includes("Earlier conversation stays visible"), "chat scrollback stays visible after reset");

  applyLogEntries([
    { seq: 4, ts: "2026-04-01T10:05:00Z", kind: "context_reset" },
  ]);
  assert.ok(threadEl.innerHTML.includes("entry-context-reset"), "context_reset entry must render divider");
  assert.ok(threadEl.innerHTML.includes("Context reset"), "divider must show Context reset label");
  assert.ok(threadEl.innerHTML.includes("Earlier conversation stays visible"), "prior messages remain above divider");
  assert.ok(threadEl.innerHTML.includes("Assistant reply stays visible too"), "prior assistant turn remains above divider");

  applySessionState({
    session_id: "sess-ctx-1",
    repo: "/tmp/demo",
    started_at: "2026-04-01T10:00:00Z",
    queued: 0,
    last_seq: 2,
    model: "claude-sonnet-4-6",
    effort: "medium",
    effort_supported: true,
    busy: false,
    working: false,
    waiting: false,
    repository: true,
    surface_name: "demo",
    boot_id: "boot-1",
  }, true);
  assert.ok(rows.innerHTML.includes("claude-sonnet-4-6"), "fallback works without context object");
  assert.ok(rows.innerHTML.includes("medium"), "fallback effort works without context object");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn review_card_renders_diffstat_model_gate_attempts_and_cost_metadata() {
    let script = format!(
        r##"{}
(async () => {{
  stubRunsFetch([
    makeRun("META_CLEAN", {{
      outcome: "verified",
      card: "clean",
      title: "Add context popover",
      diffstat: {{ insertions: 148, deletions: 23 }},
      model: "claude-opus-4-6",
      gate_attempts: 2,
      cost_usd: 0.42,
      already_merged: null,
    }}),
    makeRun("META_EXC", {{
      outcome: "check_failed",
      card: "exception",
      flags: ["check failed"],
      insertions: 17,
      deletions: 4,
      model: "gpt-5.4",
      gate_attempts: 1,
      cost_usd: 0.0045,
      already_merged: null,
    }}),
    makeRun("META_EMPTY", {{
      outcome: "verified",
      card: "clean",
      cost_usd: null,
      already_merged: null,
    }}),
  ]);

  await fetchRuns();
  switchMode("review");
  const byId = new Map(liveRuns.runs.map(r => [r.id, r]));

  const cleanHtml = renderRunCard(byId.get("META_CLEAN"));
  assert.ok(cleanHtml.includes("run-meta-strip"), "clean card must render metadata strip");
  assert.ok(cleanHtml.includes('<span class="diffstat-ins">+148</span>'), "must render green insertions: " + cleanHtml);
  assert.ok(cleanHtml.includes('<span class="diffstat-del">-23</span>'), "must render red deletions: " + cleanHtml);
  assert.ok(cleanHtml.includes("claude-opus-4-6"), "must render model name");
  assert.ok(cleanHtml.includes("2 gate attempts"), "must render gate attempts");
  assert.ok(cleanHtml.includes("$0.42"), "must render formatted cost");

  const excHtml = renderRunCard(byId.get("META_EXC"));
  assert.ok(excHtml.includes("run-meta-strip"), "exception card must render metadata strip");
  assert.ok(excHtml.includes('<span class="diffstat-ins">+17</span>'), "must support top-level insertions");
  assert.ok(excHtml.includes('<span class="diffstat-del">-4</span>'), "must support top-level deletions");
  assert.ok(excHtml.includes("gpt-5.4"), "must render model on exception card");
  assert.ok(excHtml.includes("1 gate attempt"), "must render singular gate attempt");
  assert.ok(excHtml.includes("$0.0045"), "must render sub-cent cost cleanly");

  const emptyHtml = renderRunCard(byId.get("META_EMPTY"));
  assert.ok(!emptyHtml.includes("run-meta-strip"), "card without metadata omits strip");
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn composer_attach_button_effort_selector_and_shell_mode_ux() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"composer-attach\""),
        "missing #composer-attach"
    );
    assert!(
        html.contains("id=\"composer-file-input\""),
        "missing #composer-file-input"
    );
    assert!(
        html.contains("id=\"effort-select\""),
        "missing top-bar #effort-select"
    );
    assert!(
        !html.contains("id=\"composer-effort-select\""),
        "duplicate #composer-effort-select must be removed"
    );
    assert!(
        !html.contains("composer-effort-label") && !html.contains("composer-effort-select"),
        "dead composer effort styles/markup must be removed"
    );
    assert!(
        html.contains("value=\"max\""),
        "effort selector must include max option"
    );
    assert!(
        html.contains("triggers a model response when finished"),
        "shell indicator note must reflect automatic model response"
    );

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: id === "composer-shell-indicator" || id === "composer-error" || id === "header-error" || id === "attached-reports" || id === "context-popover" || id === "context-reset-error" || id === "context-reset-busy-note",
    disabled: false,
    dataset: {},
    style: {},
    _clicked: 0,
    _listeners: listeners,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) { if (on === undefined) { if (classes.has(c)) classes.delete(c); else classes.add(c); } else if (on) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    click() { el._clicked += 1; },
    querySelector(sel) {
      if (id === "composer-shell-indicator" && sel === ".composer-shell-note") {
        return getEl("composer-shell-note");
      }
      return null;
    },
    querySelectorAll() { return []; },
    focus() {},
    closest() { return null; },
  };
  return el;
}

const elements = {};
function getEl(id) {
  if (!elements[id]) {
    const tag = id === "conversation-input" ? "TEXTAREA"
      : id === "conversation-form" ? "FORM"
      : (id === "effort-select" || id === "model-select") ? "SELECT"
      : id === "composer-file-input" ? "INPUT"
      : "DIV";
    elements[id] = makeEl(id, tag);
  }
  return elements[id];
}

global.document = {
  title: "",
  body: makeEl("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  querySelectorAll() { return []; },
  addEventListener() {},
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
  getComputedStyle() { return { lineHeight: "20px", paddingTop: "9px", paddingBottom: "9px" }; },
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

(async () => {
  surfaceToken = "tok-comp-1";
  bindEvents();

  const attachBtn = getEl("composer-attach");
  const fileInput = getEl("composer-file-input");
  const headerEffort = getEl("effort-select");

  attachBtn.dispatch("click");
  assert.strictEqual(fileInput._clicked, 1, "Attach button must trigger hidden file input click");

  const calls = [];
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    if (url.startsWith("/api/session/attachments")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            id: "att-1",
            name: "screen.png",
            mime_type: "image/png",
            size: 512,
            image: true,
          };
        },
      };
    }
    if (url === "/api/session/effort") {
      const body = JSON.parse(opts.body);
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-comp-1",
            repo: "/tmp/demo",
            started_at: "2026-04-01T10:00:00Z",
            queued: 0,
            last_seq: 1,
            model: "claude-opus-4-6",
            effort: body.effort,
            effort_supported: true,
            busy: false,
            working: false,
            waiting: false,
            repository: true,
            surface_name: "demo",
            boot_id: "boot-1",
            context: {
              input_tokens: 1000,
              context_window: 200000,
              model: "claude-opus-4-6",
              effort: body.effort,
            },
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  fileInput.dispatch("change", {
    target: {
      files: [{ name: "screen.png", type: "image/png", size: 512 }],
      value: "C:\\fakepath\\screen.png",
    },
  });
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(calls.length, 1);
  assert.ok(calls[0].url.includes("/api/session/attachments?name=screen.png"), "file input change must upload file");
  assert.strictEqual(pendingAttachments.length, 1);

  applySessionState({
    session_id: "sess-comp-1",
    repo: "/tmp/demo",
    started_at: "2026-04-01T10:00:00Z",
    queued: 0,
    last_seq: 1,
    model: "claude-opus-4-6",
    effort: "low",
    effort_supported: true,
    busy: false,
    working: false,
    waiting: false,
    repository: true,
    surface_name: "demo",
    boot_id: "boot-1",
    context: {
      input_tokens: 1000,
      context_window: 200000,
      model: "claude-opus-4-6",
      effort: "high",
    },
  }, true);
  assert.strictEqual(headerEffort.value, "high", "header effort syncs with context.effort");

  headerEffort.value = "max";
  headerEffort.dispatch("change", { target: headerEffort });
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(calls[1].url, "/api/session/effort");
  assert.strictEqual(calls[1].opts.method, "POST");
  assert.deepStrictEqual(JSON.parse(calls[1].opts.body), { effort: "max" });
  assert.strictEqual(headerEffort.value, "max", "header effort stays max after change");

  const input = getEl("conversation-input");
  input.value = "! git status";
  updateComposerMode();
  assert.strictEqual(getEl("composer-shell-indicator").hidden, false);
  assert.ok(
    getEl("composer-shell-note").textContent.includes("triggers a model response"),
    "shell indicator must describe auto model response"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn session_stream_sse_renders_incremental_deltas_tool_status_and_clean_turn_end() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeNode(tag, initialHtml) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const htmlStr = typeof initialHtml === "string" ? initialHtml : "";
    const seqMatch = htmlStr.match(/data-seq="([^"]+)"/);
    if (seqMatch) attrs.set("data-seq", seqMatch[1]);
    const classMatch = htmlStr.match(/class="([^"]+)"/);
    if (classMatch) {
      for (const c of classMatch[1].split(/\s+/).filter(Boolean)) classes.add(c);
    }
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: classMatch ? classMatch[1] : "",
      innerHTML: htmlStr,
      textContent: "",
      hidden: false,
      disabled: false,
      value: "",
      parentNode: null,
      children: [],
      scrollHeight: 400,
      scrollTop: 185,
      clientHeight: 200,
      style: {},
      dataset: {},
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        node.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        const idx = node.children.indexOf(ref);
        if (idx === -1) node.children.push(child);
        else node.children.splice(idx, 0, child);
        return child;
      },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        if (child.parentNode === node) child.parentNode = null;
        return child;
      },
      remove() {
        if (node.parentNode) {
          node.parentNode.removeChild(node);
        }
      },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      querySelector(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
        }
        if (sel === ".thread-empty") {
          return node.children.find(c => c.className.includes("thread-empty")) || null;
        }
        const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
        if (seqM) {
          return node.children.find(c => c.getAttribute("data-seq") === seqM[1]) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-draft") === "1");
        }
        return [];
      },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  const windowListeners = new Map();
  global.window = {
    addEventListener(type, fn) {
      if (!windowListeners.has(type)) windowListeners.set(type, []);
      windowListeners.get(type).push(fn);
    },
    dispatch(type) {
      for (const fn of windowListeners.get(type) || []) fn({});
    },
    location: { hash: "", pathname: "/", search: "" },
  };

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      if (tag === "template") {
        let raw = "";
        return {
          set innerHTML(v) { raw = String(v); },
          get innerHTML() { return raw; },
          get content() {
            return { firstElementChild: makeNode("div", raw) };
          },
        };
      }
      return makeNode(tag);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  const createdSources = [];
  class MockEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.closed = false;
      this.listeners = new Map();
      createdSources.push(this);
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    emit(type, payload) {
      const event = payload === undefined ? {} : { data: JSON.stringify(payload) };
      for (const fn of this.listeners.get(type) || []) fn(event);
    }
    close() {
      this.closed = true;
      this.readyState = 2;
    }
  }
  global.EventSource = MockEventSource;

  let nextRafId = 1;
  const rafQueue = new Map();
  let rafScheduleCount = 0;
  global.requestAnimationFrame = (cb) => {
    const id = nextRafId++;
    rafScheduleCount += 1;
    rafQueue.set(id, cb);
    return id;
  };
  global.cancelAnimationFrame = (id) => {
    rafQueue.delete(id);
  };
  function flushRaf() {
    const items = Array.from(rafQueue.entries());
    rafQueue.clear();
    for (const [, cb] of items) cb();
  }

  const scheduledTimeouts = [];
  const origSetTimeout = global.setTimeout;
  const origClearTimeout = global.clearTimeout;
  global.setTimeout = (fn, delay) => {
    const entry = { id: scheduledTimeouts.length + 1, fn, delay, cleared: false };
    scheduledTimeouts.push(entry);
    return entry.id;
  };
  global.clearTimeout = (id) => {
    const entry = scheduledTimeouts.find(t => t.id === id);
    if (entry) entry.cleared = true;
  };

  const fetchCalls = [];
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts: opts || {} });
    if (url.startsWith("/api/session/events")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            entries: [
              {
                seq: 1,
                ts: 1700000010,
                kind: "turn",
                n: 1,
                text: "Hello **world**!",
                input_tokens: 100,
                output_tokens: 20,
                cost_usd: 0.01,
              },
              {
                seq: 2,
                ts: 1700000011,
                kind: "idle",
                turns: 1,
                input_tokens: 100,
                output_tokens: 20,
                cost_usd: 0.01,
              },
            ],
            last_seq: 2,
          };
        },
      };
    }
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "s-stream",
            surface_name: "demo",
            repo: "demo",
            repository: true,
            started_at: 1700000000,
            model: "m1",
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: 2,
            streaming_draft: null,
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  try {
    bindEvents();
    surfaceToken = "tok-sse-123";
    pollingStopped = false;

    const es = connectSessionStream();
    assert.strictEqual(createdSources.length, 1);
    assert.strictEqual(es.url, "/api/session/stream?token=tok-sse-123");
    assert.strictEqual(connectSessionStream(), es, "connectSessionStream must be idempotent while open");

    const threadEl = getEl("conversation-thread");
    const emptyPlaceholder = makeNode("div", '<div class="thread-empty">Empty</div>');
    threadEl.appendChild(emptyPlaceholder);

    es.emit("turn_start", { turn_id: 7 });
    assert.deepStrictEqual(state.streamingDraft, { turnId: 7, text: "", activeTool: null });
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 0);

    es.emit("text_delta", { turn_id: 7, delta: "Hello ", text: "Hello " });
    es.emit("text_delta", { turn_id: 7, delta: "**world**", text: "Hello **world**" });
    assert.strictEqual(rafScheduleCount, 1, "rapid text_delta events must coalesce into one animation frame");
    flushRaf();

    let draftBubbles = threadEl.querySelectorAll('[data-streaming-draft="1"]');
    assert.strictEqual(draftBubbles.length, 1);
    assert.strictEqual(draftBubbles[0].getAttribute("data-turn-id"), "7");
    assert.ok(draftBubbles[0].innerHTML.includes("<strong>world</strong>"), draftBubbles[0].innerHTML);
    assert.ok(draftBubbles[0].innerHTML.includes("Streaming\u2026"), draftBubbles[0].innerHTML);
    assert.ok(draftBubbles[0].innerHTML.includes("streaming-draft-cursor"), draftBubbles[0].innerHTML);
    assert.strictEqual(threadEl.scrollTop, 400, "near-bottom thread must stay pinned to bottom");

    threadEl.scrollTop = 20;
    es.emit("text_delta", { turn_id: 7, delta: "!" });
    for (const timer of scheduledTimeouts) {
      if (!timer.cleared) {
        timer.cleared = true;
        timer.fn();
      }
    }
    flushRaf();
    assert.strictEqual(state.streamingDraft.text, "Hello **world**!");
    assert.ok(draftBubbles[0].innerHTML.includes("<strong>world</strong>!"), draftBubbles[0].innerHTML);
    assert.strictEqual(threadEl.scrollTop, 20, "scrolled-up user must not be yanked to bottom");

    es.emit("tool_start", { turn_id: 7, tool: "bash" });
    flushRaf();
    assert.strictEqual(state.streamingDraft.activeTool, "bash");
    assert.ok(draftBubbles[0].innerHTML.includes("Running bash\u2026"), draftBubbles[0].innerHTML);
    assert.ok(draftBubbles[0].innerHTML.includes("<strong>world</strong>!"), "tool_start must preserve streamed text");

    es.emit("turn_end", { turn_id: 7 });
    assert.strictEqual(state.streamingDraft, null, "turn_end must clear streamingDraft immediately");
    assert.strictEqual(
      threadEl.querySelectorAll('[data-streaming-draft="1"]').length,
      0,
      "ephemeral streaming bubble must be removed before persisted message arrives"
    );

    for (let i = 0; i < 10; i++) {
      await Promise.resolve();
    }

    assert.ok(
      fetchCalls.some(c => c.url.startsWith("/api/session/events?after=0&wait_ms=0")),
      "turn_end must trigger immediate entries refresh"
    );
    assert.ok(
      fetchCalls.some(c => c.url === "/api/session"),
      "turn_end must trigger session refresh"
    );
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 0);
    const assistantBubbles = threadEl.children.filter(c => c.className.includes("msg-line") && c.className.includes("assistant"));
    assert.strictEqual(assistantBubbles.length, 1, "final persisted assistant message must appear once without duplication");
    assert.strictEqual(assistantBubbles[0].getAttribute("data-seq"), "1");
    assert.ok(assistantBubbles[0].innerHTML.includes("<strong>world</strong>!"), assistantBubbles[0].innerHTML);

    const timeoutsBeforeError = scheduledTimeouts.length;
    es.emit("error");
    assert.strictEqual(es.closed, true, "errored EventSource must be closed");
    const reconnectTimers = scheduledTimeouts.slice(timeoutsBeforeError);
    assert.strictEqual(reconnectTimers.length, 1, "transient disconnect must schedule reconnect");
    assert.strictEqual(reconnectTimers[0].delay, 500);
    reconnectTimers[0].fn();
    assert.strictEqual(createdSources.length, 2, "reconnect timer must open a fresh EventSource");

    global.window.dispatch("beforeunload");
    assert.strictEqual(createdSources[1].closed, true, "beforeunload must cleanly close EventSource");
  } finally {
    global.setTimeout = origSetTimeout;
    global.clearTimeout = origClearTimeout;
    delete global.EventSource;
    delete global.requestAnimationFrame;
    delete global.cancelAnimationFrame;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn session_stream_sse_renders_live_shell_card_and_hands_off_cleanly() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeNode(tag, initialHtml) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const htmlStr = typeof initialHtml === "string" ? initialHtml : "";
    const seqMatch = htmlStr.match(/data-seq="([^"]+)"/);
    if (seqMatch) attrs.set("data-seq", seqMatch[1]);
    const classMatch = htmlStr.match(/class="([^"]+)"/);
    if (classMatch) {
      for (const c of classMatch[1].split(/\s+/).filter(Boolean)) classes.add(c);
    }
    if (htmlStr.includes('data-shell-pending="1"')) attrs.set("data-shell-pending", "1");
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: classMatch ? classMatch[1] : "",
      innerHTML: htmlStr,
      textContent: "",
      hidden: false,
      disabled: false,
      value: "",
      parentNode: null,
      children: [],
      scrollHeight: 400,
      scrollTop: 185,
      clientHeight: 200,
      style: {},
      dataset: {},
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        node.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        const idx = node.children.indexOf(ref);
        if (idx === -1) node.children.push(child);
        else node.children.splice(idx, 0, child);
        return child;
      },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        if (child.parentNode === node) child.parentNode = null;
        return child;
      },
      remove() {
        if (node.parentNode) {
          node.parentNode.removeChild(node);
        }
      },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      querySelector(sel) {
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-shell") === "1") || null;
        }
        if (sel === '[data-shell-pending="1"]') {
          return node.children.find(c => c.getAttribute("data-shell-pending") === "1") || null;
        }
        if (sel === ".thread-empty") {
          return node.children.find(c => c.className.includes("thread-empty")) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-shell") === "1");
        }
        if (sel === '[data-shell-pending="1"]') {
          return node.children.filter(c => c.getAttribute("data-shell-pending") === "1");
        }
        if (sel === ".entry-shell") {
          return node.children.filter(c => c.className.includes("entry-shell"));
        }
        return [];
      },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  global.window = {
    addEventListener() {},
    location: { hash: "", pathname: "/", search: "" },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      if (tag === "template") {
        let raw = "";
        return {
          set innerHTML(v) { raw = String(v); },
          get innerHTML() { return raw; },
          get content() {
            return { firstElementChild: makeNode("div", raw) };
          },
        };
      }
      const wrap = makeNode(tag);
      Object.defineProperty(wrap, "firstElementChild", {
        get() { return makeNode("div", wrap.innerHTML); },
      });
      return wrap;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  const createdSources = [];
  class MockEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.closed = false;
      this.listeners = new Map();
      createdSources.push(this);
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    emit(type, payload) {
      const event = payload === undefined ? {} : { data: JSON.stringify(payload) };
      for (const fn of this.listeners.get(type) || []) fn(event);
    }
    close() {
      this.closed = true;
      this.readyState = 2;
    }
  }
  global.EventSource = MockEventSource;

  let nextRafId = 1;
  const rafQueue = new Map();
  let rafScheduleCount = 0;
  global.requestAnimationFrame = (cb) => {
    const id = nextRafId++;
    rafScheduleCount += 1;
    rafQueue.set(id, cb);
    return id;
  };
  global.cancelAnimationFrame = (id) => {
    rafQueue.delete(id);
  };
  function flushRaf() {
    const items = Array.from(rafQueue.entries());
    rafQueue.clear();
    for (const [, cb] of items) cb();
  }

  const fetchCalls = [];
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts: opts || {} });
    if (url === "/api/session/cancel") {
      return {
        ok: true,
        status: 200,
        async json() { return { cancelled: true, kind: "shell" }; },
      };
    }
    if (url.startsWith("/api/session/events")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            entries: [
              {
                seq: 10,
                ts: 1700000100,
                kind: "shell_command",
                command: "pytest -q",
                exit_code: 0,
                output: "collecting...\n<ok> 2 passed\n",
                duration_ms: 420,
                truncated: false,
                timed_out: false,
              },
            ],
            last_seq: 10,
          };
        },
      };
    }
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "s-shell-stream",
            surface_name: "demo",
            repo: "demo",
            repository: true,
            started_at: 1700000000,
            model: "m1",
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: 10,
            streaming_draft: null,
            streaming_shell: null,
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  try {
    surfaceToken = "tok-shell-sse";
    pollingStopped = false;
    sessionBusy = false;
    shellInFlight = false;

    const es = connectSessionStream();
    const threadEl = getEl("conversation-thread");

    insertPendingShellCard("pytest -q");
    assert.strictEqual(threadEl.querySelectorAll('[data-shell-pending="1"]').length, 1);

    es.emit("shell_start", { id: 5, command: "pytest -q", quiet: false });
    assert.strictEqual(
      threadEl.querySelectorAll('[data-shell-pending="1"]').length,
      0,
      "shell_start must replace optimistic pending card with zero duplicate"
    );
    let liveCards = threadEl.querySelectorAll('[data-streaming-shell="1"]');
    assert.strictEqual(liveCards.length, 1);
    assert.strictEqual(liveCards[0].getAttribute("data-shell-id"), "5");
    assert.ok(liveCards[0].innerHTML.includes("pytest -q"), liveCards[0].innerHTML);
    assert.ok(liveCards[0].innerHTML.includes("Running\u2026"), liveCards[0].innerHTML);

    es.emit("shell_delta", { id: 5, chunk: "collecting...\n" });
    es.emit("shell_delta", { id: 5, chunk: "<ok> " });
    assert.strictEqual(rafScheduleCount, 1, "rapid shell_delta chunks must coalesce into one animation frame");
    flushRaf();

    liveCards = threadEl.querySelectorAll('[data-streaming-shell="1"]');
    assert.strictEqual(liveCards.length, 1);
    assert.ok(liveCards[0].innerHTML.includes("shell-output-live"), liveCards[0].innerHTML);
    assert.ok(liveCards[0].innerHTML.includes("collecting...\n&lt;ok&gt; "), liveCards[0].innerHTML);
    assert.strictEqual(threadEl.scrollTop, 400, "pinned-to-bottom thread must auto-scroll on live output");

    threadEl.scrollTop = 15;
    es.emit("shell_delta", { id: 5, chunk: "2 passed\n" });
    flushRaf();
    assert.strictEqual(state.streamingShell.output, "collecting...\n<ok> 2 passed\n");
    assert.strictEqual(threadEl.scrollTop, 15, "scrolled-up user must not be yanked to bottom");

    let escPrevented = false;
    const handledEsc = handleGlobalEscape({ key: "Escape", preventDefault() { escPrevented = true; } });
    assert.strictEqual(handledEsc, true, "Escape must cancel active streaming shell even from another tab");
    assert.strictEqual(escPrevented, true);
    for (let i = 0; i < 5; i++) await Promise.resolve();
    assert.ok(
      fetchCalls.some(c => c.url === "/api/session/cancel" && c.opts.method === "POST"),
      "Escape while streaming shell must POST /api/session/cancel"
    );

    es.emit("shell_end", { id: 5, exit_code: 0 });
    assert.strictEqual(state.streamingShell, null, "shell_end must clear state.streamingShell immediately");
    assert.strictEqual(
      threadEl.querySelectorAll('[data-streaming-shell="1"]').length,
      0,
      "ephemeral live shell card must be removed on shell_end"
    );

    for (let i = 0; i < 10; i++) await Promise.resolve();

    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-shell="1"]').length, 0);
    const shellCards = threadEl.querySelectorAll(".entry-shell");
    assert.strictEqual(shellCards.length, 1, "persisted shell_command must appear once with zero duplicate");
    assert.strictEqual(shellCards[0].getAttribute("data-seq"), "10");
    assert.ok(shellCards[0].innerHTML.includes("exit 0"), shellCards[0].innerHTML);
    assert.ok(shellCards[0].innerHTML.includes("&lt;ok&gt; 2 passed"), shellCards[0].innerHTML);

    const baseSession = {
      session_id: "s-shell-stream",
      surface_name: "demo",
      repo: "demo",
      repository: true,
      started_at: 1700000000,
      model: "m1",
      effort: null,
      effort_supported: false,
      busy: true,
      queued: 0,
      last_seq: 10,
      streaming_draft: null,
      streaming_shell: { id: 9, command: "cargo install ripgrep", output: "Compiling...\n", quiet: true },
    };
    assert.strictEqual(validateSession(baseSession, "/api/session"), null);
    assert.ok(
      validateSession(Object.assign({}, baseSession, { streaming_shell: { id: "bad", command: "x", output: "" } }), "/api/session"),
      "invalid streaming_shell must fail validateSession"
    );
    applySessionState(baseSession, true);
    const catchupCards = threadEl.querySelectorAll('[data-streaming-shell="1"]');
    assert.strictEqual(catchupCards.length, 1);
    assert.ok(catchupCards[0].innerHTML.includes("cargo install ripgrep"), catchupCards[0].innerHTML);
    assert.ok(catchupCards[0].innerHTML.includes("Compiling..."), catchupCards[0].innerHTML);
    assert.ok(catchupCards[0].innerHTML.includes("shell-exit-quiet"), catchupCards[0].innerHTML);

    applySessionState(Object.assign({}, baseSession, { busy: false, streaming_shell: null }), true);
    assert.strictEqual(state.streamingShell, null);
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-shell="1"]').length, 0);
  } finally {
    disconnectSessionStream();
    delete global.EventSource;
    delete global.requestAnimationFrame;
    delete global.cancelAnimationFrame;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn session_streaming_draft_fallback_renders_without_eventsource_and_clears_on_final_turn() {
    let harness = r##"
const assert = require("assert");

(async () => {
  assert.strictEqual(typeof EventSource, "undefined");

  function makeNode(tag, initialHtml) {
    const attrs = new Map();
    const classes = new Set();
    const htmlStr = typeof initialHtml === "string" ? initialHtml : "";
    const seqMatch = htmlStr.match(/data-seq="([^"]+)"/);
    if (seqMatch) attrs.set("data-seq", seqMatch[1]);
    const classMatch = htmlStr.match(/class="([^"]+)"/);
    if (classMatch) {
      for (const c of classMatch[1].split(/\s+/).filter(Boolean)) classes.add(c);
    }
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: classMatch ? classMatch[1] : "",
      innerHTML: htmlStr,
      textContent: "",
      hidden: false,
      disabled: false,
      value: "",
      parentNode: null,
      children: [],
      scrollHeight: 200,
      scrollTop: 0,
      clientHeight: 200,
      style: {},
      dataset: {},
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        child.parentNode = node;
        node.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        child.parentNode = node;
        const idx = node.children.indexOf(ref);
        if (idx === -1) node.children.push(child);
        else node.children.splice(idx, 0, child);
        return child;
      },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        if (child.parentNode === node) child.parentNode = null;
        return child;
      },
      remove() {
        if (node.parentNode) node.parentNode.removeChild(node);
      },
      querySelector(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
        }
        if (sel === ".thread-empty") {
          return node.children.find(c => c.className.includes("thread-empty")) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-draft") === "1");
        }
        return [];
      },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      if (tag === "template") {
        let raw = "";
        return {
          set innerHTML(v) { raw = String(v); },
          get innerHTML() { return raw; },
          get content() {
            return { firstElementChild: makeNode("div", raw) };
          },
        };
      }
      return makeNode(tag);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  assert.strictEqual(connectSessionStream(), null, "missing EventSource must be a safe no-op");

  const baseSession = {
    session_id: "s-fallback",
    surface_name: "demo",
    repo: "demo",
    repository: true,
    started_at: 1700000000,
    model: "m1",
    effort: null,
    effort_supported: false,
    busy: true,
    queued: 0,
    last_seq: 1,
    streaming_draft: {
      turn_id: 3,
      text: "Mid-flight **draft** reply",
    },
  };

  assert.strictEqual(validateSession(baseSession, "/api/session"), null);
  assert.ok(
    validateSession(Object.assign({}, baseSession, { streaming_draft: { turn_id: "bad", text: "x" } }), "/api/session"),
    "invalid streaming_draft must fail validation"
  );

  global.fetch = async (url) => {
    assert.strictEqual(url, "/api/session");
    return {
      ok: true,
      status: 200,
      async json() { return baseSession; },
    };
  };

  surfaceToken = "tok-fallback";
  pollingStopped = false;
  await loadInitialSession();

  const threadEl = getEl("conversation-thread");
  assert.deepStrictEqual(state.streamingDraft, {
    turnId: 3,
    text: "Mid-flight **draft** reply",
    activeTool: null,
  });
  const drafts = threadEl.querySelectorAll('[data-streaming-draft="1"]');
  assert.strictEqual(drafts.length, 1);
  assert.strictEqual(drafts[0].getAttribute("data-turn-id"), "3");
  assert.ok(drafts[0].innerHTML.includes("Mid-flight <strong>draft</strong> reply"), drafts[0].innerHTML);
  assert.ok(drafts[0].innerHTML.includes("Streaming\u2026"), drafts[0].innerHTML);

  applyLogEntries([
    {
      seq: 2,
      ts: 1700000020,
      kind: "turn",
      n: 3,
      text: "Mid-flight **draft** reply complete.",
      input_tokens: 50,
      output_tokens: 15,
      cost_usd: 0.002,
    },
  ], { isReplay: false });

  assert.strictEqual(state.streamingDraft, null, "persisted turn entry must clear fallback draft");
  assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 0);
  const assistantBubbles = threadEl.children.filter(c => c.className.includes("msg-line") && c.className.includes("assistant"));
  assert.strictEqual(assistantBubbles.length, 1);
  assert.strictEqual(assistantBubbles[0].getAttribute("data-seq"), "2");
  assert.ok(assistantBubbles[0].innerHTML.includes("reply complete."), assistantBubbles[0].innerHTML);

  applySessionState(Object.assign({}, baseSession, {
    streaming_draft: { turn_id: 4, text: "Another mid-flight reply" },
  }), true);
  assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 1);

  applySessionState(Object.assign({}, baseSession, {
    busy: false,
    streaming_draft: null,
  }), true);
  assert.strictEqual(state.streamingDraft, null);
  assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 0);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn review_card_accept_dismiss_and_accept_all_clear_instantly_guard_stale_polls_and_rollback_on_error(
) {
    let script = format!(
        r##"{prelude}
global.document.visibilityState = "visible";
global.document.addEventListener = () => {{}};
global.window = {{
  innerHeight: 800,
  addEventListener() {{}},
  location: {{ origin: "http://127.0.0.1:0", href: "http://127.0.0.1:0/", reload() {{}} }},
}};

(async () => {{
  surfaceToken = "tok-instant-review";
  pollingStopped = false;
  mode = "review";
  document.getElementById("header-error").hidden = true;

  let serverRuns = [
    makeRun("R1"),
    makeRun("R2"),
    makeRun("R3"),
  ];

  const makeRunsResponse = (runsSnapshot, gen) => ({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        generated_at: gen,
        repo: "demo",
        running: [],
        runs: JSON.parse(JSON.stringify(runsSnapshot)),
        skipped: [],
      }};
    }},
  }});

  let resolveStalePoll;
  const stalePollPromise = new Promise(r => {{ resolveStalePoll = r; }});
  let resolveAcceptR1;
  const acceptR1Gate = new Promise(r => {{ resolveAcceptR1 = r; }});
  let resolveBatchAccept;
  const batchAcceptGate = new Promise(r => {{ resolveBatchAccept = r; }});
  let runsGetCount = 0;
  let serverReflectsR1 = false;
  const postLog = [];

  global.fetch = async (url, opts) => {{
    const method = (opts && opts.method) || "GET";
    if (url === "/api/runs" && method === "GET") {{
      runsGetCount += 1;
      if (runsGetCount === 1) {{
        return makeRunsResponse(serverRuns, 100);
      }}
      if (runsGetCount === 2) {{
        return await stalePollPromise;
      }}
      const snap = serverRuns.map(r => {{
        if (r.id === "R1" && !serverReflectsR1) {{
          return Object.assign({{}}, r, {{ verdict: null }});
        }}
        return Object.assign({{}}, r);
      }});
      return makeRunsResponse(snap, 100 + runsGetCount);
    }}
    if (url === "/api/requests" && method === "GET") {{
      return {{ ok: true, status: 200, async json() {{ return []; }} }};
    }}
    if (url.endsWith("/decision") && method === "POST") {{
      const body = JSON.parse(opts.body);
      postLog.push({{ url, body }});
      if (url === "/api/runs/R1/decision" && body.action === "accept") {{
        await acceptR1Gate;
        serverRuns = serverRuns.map(r => r.id === "R1" ? Object.assign({{}}, r, {{ verdict: "accepted" }}) : r);
        return {{
          ok: true,
          status: 200,
          async json() {{
            return {{ seq: 1, decision: {{ run: "R1", action: "accept", note: null, conversation_message: null }} }};
          }},
        }};
      }}
      if (url === "/api/runs/R2/decision" && body.action === "dismiss") {{
        return {{
          ok: false,
          status: 500,
          async json() {{ return {{ error: "disk write failed" }}; }},
        }};
      }}
      if (body.action === "accept" && (url === "/api/runs/R2/decision" || url === "/api/runs/R3/decision")) {{
        await batchAcceptGate;
        const targetId = url === "/api/runs/R2/decision" ? "R2" : "R3";
        serverRuns = serverRuns.map(r => r.id === targetId ? Object.assign({{}}, r, {{ verdict: "accepted" }}) : r);
        return {{
          ok: true,
          status: 200,
          async json() {{
            return {{ seq: 2, decision: {{ run: targetId, action: "accept", note: null, conversation_message: null }} }};
          }},
        }};
      }}
    }}
    throw new Error("unexpected fetch: " + method + " " + url);
  }};

  await fetchRuns();

  const reviewBadge = document.getElementById("mode-review");
  const queueEl = document.getElementById("queue");
  assert.strictEqual(reviewBadge.textContent, "Review (3)", "initial Review badge must be Review (3)");
  assert.ok(queueEl.innerHTML.includes('data-run-key="R1"'));
  assert.ok(queueEl.innerHTML.includes('data-run-key="R2"'));
  assert.ok(queueEl.innerHTML.includes('data-run-key="R3"'));

  const stalePollTask = fetchRuns();

  const acceptR1Task = postDecision("R1", "accept", "", true);
  assert.strictEqual(reviewBadge.textContent, "Review (2)", "Accept must decrement Review badge immediately before POST resolves");
  assert.ok(!queueEl.innerHTML.includes('data-run-key="R1"'), "Accept must remove card immediately without waiting for poll");

  resolveStalePoll(makeRunsResponse(serverRuns, 101));
  await stalePollTask;
  assert.strictEqual(reviewBadge.textContent, "Review (2)", "in-flight stale poll must not re-insert just-accepted run");
  assert.ok(!queueEl.innerHTML.includes('data-run-key="R1"'), "stale poll must not re-render R1");

  resolveAcceptR1();
  await acceptR1Task;
  assert.strictEqual(reviewBadge.textContent, "Review (2)", "lagging server poll must not re-insert settled R1");
  assert.ok(!queueEl.innerHTML.includes('data-run-key="R1"'), "settled R1 stays hidden while server lags");

  serverReflectsR1 = true;
  await fetchRuns();
  assert.strictEqual(optimisticDecisionKeys.has("R1"), false, "settled key clears once server state catches up");
  assert.strictEqual(reviewBadge.textContent, "Review (2)");

  const dismissOk = await postDecision("R2", "dismiss", "", true);
  assert.strictEqual(dismissOk, false, "failed Dismiss POST must return false");
  assert.strictEqual(reviewBadge.textContent, "Review (2)", "failed Dismiss must roll back Review badge count");
  assert.ok(queueEl.innerHTML.includes('data-run-key="R2"'), "failed Dismiss must restore card to Review list");
  assert.strictEqual(document.getElementById("header-error").hidden, false);
  assert.ok(
    document.getElementById("header-error").textContent.includes("disk write failed"),
    "failed Dismiss must surface clear inline error: " + document.getElementById("header-error").textContent
  );

  const batchGroup = runGroupName(serverRuns[1]);
  const batchTask = acceptAllCleanInGroup(batchGroup);
  assert.strictEqual(reviewBadge.textContent, "Review (0)", "Accept all clean must clear all targeted cards immediately");
  assert.ok(!queueEl.innerHTML.includes('data-run-key="R2"'), "R2 removed immediately on Accept all clean");
  assert.ok(!queueEl.innerHTML.includes('data-run-key="R3"'), "R3 removed immediately on Accept all clean");

  resolveBatchAccept();
  await batchTask;
  assert.strictEqual(reviewBadge.textContent, "Review (0)");
  assert.strictEqual(postLog.filter(p => p.body.action === "accept").length, 3);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        prelude = review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn provider_health_banner_renders_auth_expired_remediation_copy_and_clears_on_recheck() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"provider-health-banner\""),
        "missing #provider-health-banner"
    );
    assert!(
        html.contains("id=\"provider-health-remediation\""),
        "missing #provider-health-remediation"
    );
    assert!(
        html.contains("id=\"provider-health-copy\""),
        "missing #provider-health-copy"
    );
    assert!(
        html.contains("id=\"provider-health-recheck\""),
        "missing #provider-health-recheck"
    );

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: id === "provider-health-banner" || id === "provider-health-remediation" || id === "provider-health-copy",
    disabled: false,
    dataset: {},
    style: {},
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) { if (on === undefined) { if (classes.has(c)) classes.delete(c); else classes.add(c); } else if (on) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() {},
    closest() { return null; },
  };
  return el;
}

const elements = {};
function getEl(id) {
  if (!elements[id]) {
    elements[id] = makeEl(id);
  }
  return elements[id];
}

global.document = {
  title: "",
  body: makeEl("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  querySelectorAll() { return []; },
  addEventListener() {},
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

let copiedText = "";
Object.defineProperty(global, "navigator", {
  configurable: true,
  value: {
    clipboard: {
      async writeText(text) {
        copiedText = text;
      },
    },
  },
});

(async () => {
  surfaceToken = "tok-health-1";
  pollingStopped = false;
  bindEvents();

  const requestedUrls = [];
  global.fetch = async (url) => {
    requestedUrls.push(url);
    if (url === "/api/health/provider") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            status: "auth_expired",
            provider: "vertex",
            message: "Vertex AI ADC credentials expired",
            remediation: "gcloud auth application-default login",
          };
        },
      };
    }
    if (url === "/api/health/provider?force=1") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            status: "healthy",
            provider: "vertex",
            message: "Vertex AI ADC credentials valid",
            remediation: "",
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  await checkProviderHealth(false);

  const banner = getEl("provider-health-banner");
  const badge = getEl("provider-health-badge");
  const msg = getEl("provider-health-message");
  const cmd = getEl("provider-health-remediation");
  const copyBtn = getEl("provider-health-copy");
  const recheckBtn = getEl("provider-health-recheck");

  assert.strictEqual(banner.hidden, false, "banner must be visible on auth_expired");
  assert.strictEqual(banner.dataset.status, "auth_expired");
  assert.ok(badge.textContent.toLowerCase().includes("vertex"), badge.textContent);
  assert.strictEqual(msg.textContent, "Vertex AI ADC credentials expired");
  assert.strictEqual(cmd.hidden, false);
  assert.strictEqual(cmd.textContent, "gcloud auth application-default login");
  assert.strictEqual(copyBtn.hidden, false);

  copyBtn.dispatch("click");
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(copiedText, "gcloud auth application-default login");
  assert.strictEqual(copyBtn.textContent, "Copied");

  recheckBtn.dispatch("click");
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(requestedUrls, ["/api/health/provider", "/api/health/provider?force=1"]);
  assert.strictEqual(banner.hidden, true, "banner must clear immediately once Re-check returns healthy");
  assert.strictEqual(cmd.hidden, true);
  assert.strictEqual(copyBtn.hidden, true);
  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn provider_health_banner_reauth_button_visibility_and_polling_flow() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"provider-health-reauth\""),
        "missing #provider-health-reauth"
    );
    assert!(
        html.contains("id=\"provider-health-reauth-error\""),
        "missing #provider-health-reauth-error"
    );

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden:
      id === "provider-health-banner" ||
      id === "provider-health-remediation" ||
      id === "provider-health-reauth" ||
      id === "provider-health-reauth-error" ||
      id === "provider-health-copy",
    disabled: false,
    dataset: {},
    style: {},
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) { if (on === undefined) { if (classes.has(c)) classes.delete(c); else classes.add(c); } else if (on) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() {},
    closest() { return null; },
  };
  return el;
}

const elements = {};
function getEl(id) {
  if (!elements[id]) {
    elements[id] = makeEl(id);
  }
  return elements[id];
}

global.document = {
  title: "",
  body: makeEl("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  querySelectorAll() { return []; },
  addEventListener() {},
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

const realSetTimeout = global.setTimeout;
const realClearTimeout = global.clearTimeout;
const pendingTimers = [];
let nextTimerId = 1;
global.setTimeout = (fn, ms) => {
  const id = nextTimerId++;
  pendingTimers.push({ id, fn, ms, cleared: false });
  return id;
};
global.clearTimeout = (id) => {
  const entry = pendingTimers.find((t) => t.id === id);
  if (entry) entry.cleared = true;
};

async function flushMicrotasks() {
  await new Promise((r) => realSetTimeout(r, 0));
}

(async () => {
  surfaceToken = "tok-reauth-1";
  pollingStopped = false;
  bindEvents();

  let healthQueue = [];
  const fetchLog = [];

  global.fetch = async (url, opts) => {
    fetchLog.push({
      url,
      method: (opts && opts.method) || "GET",
      headers: (opts && opts.headers) || {},
      body: opts && opts.body ? JSON.parse(opts.body) : null,
    });
    if (url === "/api/health/provider/reauth") {
      return {
        ok: true,
        status: 202,
        async json() {
          return { started: true, provider: "vertex" };
        },
      };
    }
    if (url === "/api/health/provider" || url === "/api/health/provider?force=1") {
      const next = healthQueue.shift();
      assert.ok(next, "unexpected health fetch: " + url);
      return {
        ok: true,
        status: 200,
        async json() {
          return next;
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  const banner = getEl("provider-health-banner");
  const badge = getEl("provider-health-badge");
  const cmd = getEl("provider-health-remediation");
  const copyBtn = getEl("provider-health-copy");
  const recheckBtn = getEl("provider-health-recheck");
  const reauthBtn = getEl("provider-health-reauth");
  const reauthErr = getEl("provider-health-reauth-error");

  healthQueue.push({
    status: "misconfigured",
    provider: "anthropic",
    scope: "surface",
    message: "ANTHROPIC_API_KEY is not set",
    remediation: "export ANTHROPIC_API_KEY=...",
    can_reauth: false,
    reauth_in_progress: false,
    reauth_error: null,
  });
  await checkProviderHealth(false);
  assert.strictEqual(banner.hidden, false);
  assert.strictEqual(reauthBtn.hidden, true, "Re-authenticate must be hidden when can_reauth is false");
  assert.strictEqual(cmd.hidden, false);
  assert.strictEqual(copyBtn.hidden, false);
  assert.strictEqual(recheckBtn.hidden, false);

  healthQueue.push({
    status: "auth_expired",
    provider: "vertex",
    scope: "dispatch",
    message: "Vertex ADC credentials expired",
    remediation: "gcloud auth application-default login",
    can_reauth: true,
    reauth_in_progress: false,
    reauth_error: null,
  });
  await checkProviderHealth(true);
  assert.strictEqual(banner.hidden, false);
  assert.ok(badge.textContent.toLowerCase().includes("dispatch"), badge.textContent);
  assert.ok(badge.textContent.toLowerCase().includes("vertex"), badge.textContent);
  assert.strictEqual(reauthBtn.hidden, false, "Re-authenticate must be visible when can_reauth is true");
  assert.strictEqual(reauthBtn.disabled, false);
  assert.strictEqual(reauthBtn.textContent, "Re-authenticate");
  assert.strictEqual(reauthErr.hidden, true);

  reauthBtn.dispatch("click");
  assert.strictEqual(reauthBtn.disabled, true, "Re-authenticate must immediately disable on click");
  assert.strictEqual(reauthBtn.textContent, "Waiting for sign-in\u2026");

  await flushMicrotasks();
  const postCall = fetchLog.find((c) => c.url === "/api/health/provider/reauth");
  assert.ok(postCall, "clicking Re-authenticate must POST /api/health/provider/reauth");
  assert.strictEqual(postCall.method, "POST");
  assert.strictEqual(postCall.headers["X-Blyte-Token"], "tok-reauth-1");
  assert.deepStrictEqual(postCall.body, { provider: "vertex" });

  let activeTimers = pendingTimers.filter((t) => !t.cleared);
  assert.strictEqual(activeTimers.length, 1, "expected one scheduled reauth poll timer");
  assert.strictEqual(activeTimers[0].ms, 2000);

  healthQueue.push({
    status: "auth_expired",
    provider: "vertex",
    scope: "dispatch",
    message: "Vertex ADC credentials expired",
    remediation: "gcloud auth application-default login",
    can_reauth: true,
    reauth_in_progress: true,
    reauth_error: null,
  });
  const firstTimer = activeTimers[0];
  firstTimer.cleared = true;
  await firstTimer.fn();
  assert.strictEqual(fetchLog[fetchLog.length - 1].url, "/api/health/provider?force=1");
  assert.strictEqual(banner.hidden, false);
  assert.strictEqual(reauthBtn.disabled, true);
  assert.strictEqual(reauthBtn.textContent, "Waiting for sign-in\u2026");

  activeTimers = pendingTimers.filter((t) => !t.cleared);
  assert.strictEqual(activeTimers.length, 1, "expected next poll timer while reauth_in_progress is true");

  healthQueue.push({
    status: "healthy",
    provider: "gemini",
    scope: "surface",
    message: "",
    remediation: "",
    can_reauth: false,
    reauth_in_progress: false,
    reauth_error: null,
  });
  const secondTimer = activeTimers[0];
  secondTimer.cleared = true;
  await secondTimer.fn();
  assert.strictEqual(fetchLog[fetchLog.length - 1].url, "/api/health/provider?force=1");
  assert.strictEqual(banner.hidden, true, "banner must clear automatically once healthy");
  assert.strictEqual(pendingTimers.filter((t) => !t.cleared).length, 0);

  healthQueue.push({
    status: "auth_expired",
    provider: "vertex",
    scope: "dispatch",
    message: "Vertex ADC credentials expired",
    remediation: "gcloud auth application-default login",
    can_reauth: true,
    reauth_in_progress: false,
    reauth_error: null,
  });
  await checkProviderHealth(true);
  reauthBtn.dispatch("click");
  await flushMicrotasks();

  activeTimers = pendingTimers.filter((t) => !t.cleared);
  assert.strictEqual(activeTimers.length, 1);
  healthQueue.push({
    status: "auth_expired",
    provider: "vertex",
    scope: "dispatch",
    message: "Vertex ADC credentials expired",
    remediation: "gcloud auth application-default login",
    can_reauth: true,
    reauth_in_progress: false,
    reauth_error: "gcloud auth application-default login failed: [REDACTED]",
  });
  const errTimer = activeTimers[0];
  errTimer.cleared = true;
  await errTimer.fn();

  assert.strictEqual(banner.hidden, false);
  assert.strictEqual(reauthErr.hidden, false);
  assert.strictEqual(reauthErr.textContent, "gcloud auth application-default login failed: [REDACTED]");
  assert.strictEqual(reauthBtn.disabled, false, "Re-authenticate must re-enable after failure");
  assert.strictEqual(reauthBtn.textContent, "Re-authenticate");
  assert.strictEqual(pendingTimers.filter((t) => !t.cleared).length, 0);

  stopAllPolling();
  global.setTimeout = realSetTimeout;
  global.clearTimeout = realClearTimeout;
})().catch(err => {
  global.setTimeout = realSetTimeout;
  global.clearTimeout = realClearTimeout;
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn provider_health_banner_handles_custom_auth_check_copy_reauth_and_clear() {
    let harness = r##"
const assert = require("assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    style: {},
    dataset: {},
    classList: {
      add(...cs) { cs.forEach((c) => classes.add(c)); },
      remove(...cs) { cs.forEach((c) => classes.delete(c)); },
      toggle(c, force) {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c); else classes.add(c);
        } else if (force) classes.add(c); else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() {},
    closest() { return null; },
  };
  return el;
}

const elements = {};
function getEl(id) {
  if (!elements[id]) {
    elements[id] = makeEl(id);
  }
  return elements[id];
}

global.document = {
  title: "",
  body: makeEl("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  querySelectorAll() { return []; },
  addEventListener() {},
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

const copied = [];
Object.defineProperty(global, "navigator", {
  configurable: true,
  value: {
    clipboard: {
      async writeText(text) {
        copied.push(text);
      },
    },
  },
});

const realSetTimeout = global.setTimeout;
const realClearTimeout = global.clearTimeout;
const pendingTimers = [];
let nextTimerId = 1;
global.setTimeout = (fn, ms) => {
  const id = nextTimerId++;
  pendingTimers.push({ id, fn, ms, cleared: false });
  return id;
};
global.clearTimeout = (id) => {
  const entry = pendingTimers.find((t) => t.id === id);
  if (entry) entry.cleared = true;
};

async function flushMicrotasks() {
  await new Promise((r) => realSetTimeout(r, 0));
}

(async () => {
  surfaceToken = "tok-custom-auth";
  pollingStopped = false;
  bindEvents();

  const healthQueue = [];
  const fetchLog = [];

  global.fetch = async (url, opts) => {
    fetchLog.push({
      url,
      method: (opts && opts.method) || "GET",
      headers: (opts && opts.headers) || {},
      body: opts && opts.body ? JSON.parse(opts.body) : null,
    });
    if (url === "/api/health/provider/reauth") {
      return {
        ok: true,
        status: 202,
        async json() {
          return { started: true, provider: "AWS SSO" };
        },
      };
    }
    if (url === "/api/health/provider" || url === "/api/health/provider?force=1") {
      const next = healthQueue.shift();
      assert.ok(next, "unexpected health fetch: " + url);
      return {
        ok: true,
        status: 200,
        async json() {
          return next;
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  const banner = getEl("provider-health-banner");
  const badge = getEl("provider-health-badge");
  const msg = getEl("provider-health-message");
  const cmd = getEl("provider-health-remediation");
  const copyBtn = getEl("provider-health-copy");
  const reauthBtn = getEl("provider-health-reauth");

  healthQueue.push({
    status: "auth_expired",
    provider: "AWS SSO",
    scope: "custom",
    message: "SSO token expired",
    remediation: "aws-sso login -S default",
    can_reauth: true,
    reauth_in_progress: false,
    reauth_error: null,
    providers: [
      {
        scope: "surface",
        provider: "gemini",
        status: "healthy",
        message: "",
        remediation: "",
        can_reauth: false,
      },
      {
        scope: "custom",
        provider: "AWS SSO",
        status: "auth_expired",
        message: "SSO token expired",
        remediation: "aws-sso login -S default",
        can_reauth: true,
      },
    ],
  });

  await checkProviderHealth(false);
  assert.strictEqual(banner.hidden, false, "banner must show for unhealthy custom auth check");
  assert.strictEqual(banner.dataset.status, "auth_expired");
  assert.strictEqual(banner.dataset.scope, "custom");
  assert.strictEqual(badge.textContent, "AWS SSO auth expired");
  assert.strictEqual(msg.textContent, "SSO token expired");
  assert.strictEqual(cmd.hidden, false);
  assert.strictEqual(cmd.textContent, "aws-sso login -S default");
  assert.strictEqual(copyBtn.hidden, false);
  assert.strictEqual(reauthBtn.hidden, false);
  assert.strictEqual(reauthBtn.disabled, false);
  assert.strictEqual(reauthBtn.textContent, "Re-authenticate");

  copyBtn.dispatch("click");
  await flushMicrotasks();
  assert.deepStrictEqual(copied, ["aws-sso login -S default"]);
  assert.strictEqual(copyBtn.textContent, "Copied");
  const copyResetTimers = pendingTimers.filter((t) => !t.cleared);
  assert.strictEqual(copyResetTimers.length, 1);
  copyResetTimers[0].cleared = true;
  copyResetTimers[0].fn();
  assert.strictEqual(copyBtn.textContent, "Copy");

  reauthBtn.dispatch("click");
  await flushMicrotasks();

  const postCall = fetchLog.find((c) => c.url === "/api/health/provider/reauth");
  assert.ok(postCall, "clicking Re-authenticate must POST /api/health/provider/reauth");
  assert.strictEqual(postCall.method, "POST");
  assert.strictEqual(postCall.headers["X-Blyte-Token"], "tok-custom-auth");
  assert.deepStrictEqual(postCall.body, { provider: "AWS SSO" });
  assert.strictEqual(reauthBtn.disabled, true);
  assert.strictEqual(reauthBtn.textContent, "Waiting for sign-in\u2026");

  const activeTimers = pendingTimers.filter((t) => !t.cleared);
  assert.strictEqual(activeTimers.length, 1, "expected poll timer while re-authenticating");

  healthQueue.push({
    status: "healthy",
    provider: "gemini",
    scope: "surface",
    message: "",
    remediation: "",
    can_reauth: false,
    reauth_in_progress: false,
    reauth_error: null,
    providers: [
      {
        scope: "surface",
        provider: "gemini",
        status: "healthy",
        message: "",
        remediation: "",
        can_reauth: false,
      },
      {
        scope: "custom",
        provider: "AWS SSO",
        status: "healthy",
        message: "",
        remediation: "aws-sso login -S default",
        can_reauth: true,
      },
    ],
  });

  const pollTimer = activeTimers[0];
  pollTimer.cleared = true;
  await pollTimer.fn();
  assert.strictEqual(fetchLog[fetchLog.length - 1].url, "/api/health/provider?force=1");
  assert.strictEqual(banner.hidden, true, "banner must hide cleanly once all checks are healthy");
  assert.strictEqual(pendingTimers.filter((t) => !t.cleared).length, 0);

  stopAllPolling();
  global.setTimeout = realSetTimeout;
  global.clearTimeout = realClearTimeout;
})().catch(err => {
  global.setTimeout = realSetTimeout;
  global.clearTimeout = realClearTimeout;
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn session_stream_escapes_html_and_script_tags_in_deltas_and_tools() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeNode(tag) {
    const attrs = new Map();
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: "",
      innerHTML: "",
      parentNode: null,
      children: [],
      scrollHeight: 100,
      scrollTop: 0,
      clientHeight: 100,
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) { child.parentNode = node; node.children.push(child); return child; },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        child.parentNode = null;
      },
      remove() { if (node.parentNode) node.parentNode.removeChild(node); },
      querySelector(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-draft") === "1");
        }
        return [];
      },
    };
    return node;
  }

  const threadEl = makeNode("div");
  threadEl.id = "conversation-thread";
  global.document = {
    getElementById(id) { return id === "conversation-thread" ? threadEl : null; },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  let lastSource = null;
  class MockEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.listeners = new Map();
      lastSource = this;
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    emit(type, payload) {
      for (const fn of this.listeners.get(type) || []) {
        fn({ data: JSON.stringify(payload) });
      }
    }
    close() { this.readyState = 2; }
  }
  global.EventSource = MockEventSource;

  try {
    pollingStopped = false;
    surfaceToken = "tok-xss";
    connectSessionStream();
    assert.ok(lastSource);

    lastSource.emit("turn_start", { turn_id: 9 });
    lastSource.emit("text_delta", {
      turn_id: 9,
      delta: '<script>window.__xss=1</script><img src=x onerror=alert(1)> [click](javascript:alert(1))',
      text: '<script>window.__xss=1</script><img src=x onerror=alert(1)> [click](javascript:alert(1))',
    });
    lastSource.emit("tool_start", {
      turn_id: 9,
      tool: '<script>alert(2)</script>',
    });

    await Promise.resolve();
    await Promise.resolve();

    const draftEl = threadEl.querySelector('[data-streaming-draft="1"]');
    assert.ok(draftEl, "streaming draft bubble must render");
    const rendered = draftEl.innerHTML;
    assert.ok(!rendered.includes("<script"), "raw <script tag must never appear: " + rendered);
    assert.ok(!rendered.includes("<img"), "raw <img tag must never appear: " + rendered);
    assert.ok(!rendered.includes("href=\"javascript:"), "javascript: href must never appear: " + rendered);
    assert.ok(rendered.includes("&lt;script&gt;window.__xss=1&lt;/script&gt;"), rendered);
    assert.ok(rendered.includes("&lt;img src=x onerror=alert(1)&gt;"), rendered);
    assert.ok(rendered.includes("Running &lt;script&gt;alert(2)&lt;/script&gt;\u2026"), rendered);
  } finally {
    disconnectSessionStream();
    delete global.EventSource;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn live_run_log_drawer_opens_polls_guards_stale_responses_and_stops_on_finish() {
    let script = format!(
        r##"{prelude}
(async () => {{
  const listeners = new Map();
  const docListeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.addEventListener = (type, fn) => {{
    if (!docListeners.has(type)) docListeners.set(type, []);
    docListeners.get(type).push(fn);
  }};
  global.window = {{ innerHeight: 900, addEventListener() {{}} }};
  global.CSS = {{ escape(s) {{ return String(s); }} }};
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el.addEventListener) {{
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      }};
    }}
    return el;
  }};

  const runA = {{
    key: "grp-a/RUN_A",
    id: "RUN_A",
    group: "grp-a",
    title: "Build live log drawer",
    turns: 2,
    gate_running: false,
    last_tool: "read(serve.rs)",
    activity: "read(serve.rs)",
    started_at: 1700000000,
  }};
  const runB = {{
    key: "grp-b/RUN_B",
    id: "RUN_B",
    group: "grp-b",
    title: "Refactor telemetry",
    turns: 5,
    gate_running: true,
    last_tool: "bash(cargo test)",
    activity: "bash(cargo test)",
    started_at: 1700000000,
  }};

  liveRuns = {{ groups: [], runs: [], running: [runA, runB] }};
  surfaceToken = "tok-log-drawer";
  pollingStopped = false;

  const pendingResponses = [];
  let runsFetchCount = 0;
  global.fetch = (url) => new Promise((resolve) => {{
    if (String(url) === "/api/runs" || String(url).startsWith("/api/runs?")) {{
      runsFetchCount += 1;
      resolve({{
        ok: true,
        status: 200,
        async json() {{ return {{ groups: [], runs: [], running: [runB] }}; }},
      }});
      return;
    }}
    pendingResponses.push({{ url: String(url), resolve }});
  }});

  bindEvents();
  const mapClickListeners = listeners.get("map:click") || [];
  assert.ok(mapClickListeners.length > 0);

  for (const fn of mapClickListeners) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-map-running-key]") {{
            return {{ dataset: {{ mapRunningKey: "grp-a/RUN_A", mapRunId: "RUN_A", mapGroup: "grp-a" }} }};
          }}
          return null;
        }},
      }},
    }});
  }}

  assert.strictEqual(openRunLogId, "RUN_A");
  assert.strictEqual(global.document.getElementById("run-log-drawer").hidden, false);
  assert.strictEqual(global.document.getElementById("report-reader").hidden, true);
  assert.notStrictEqual(runLogPollTimer, null, "polling timer must start when drawer opens");
  assert.strictEqual(pendingResponses.length, 1);
  assert.strictEqual(pendingResponses[0].url, "/api/runs/RUN_A/log");

  const staleRunAReq = pendingResponses.shift();

  openRunLog("RUN_B", "grp-b/RUN_B", "grp-b");
  assert.strictEqual(openRunLogId, "RUN_B");
  assert.strictEqual(pendingResponses.length, 1);
  assert.strictEqual(pendingResponses[0].url, "/api/runs/RUN_B/log");

  const runBReq = pendingResponses.shift();
  runBReq.resolve({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        id: "RUN_B",
        running: true,
        turns: 5,
        gate_running: true,
        last_tool: "bash(cargo test)",
        activity: "Gate running",
        elapsed_secs: 42,
        tail: "[Turn 5]\nGate running <script>alert(1)</script>\n",
        truncated: false,
      }};
    }},
  }});
  await new Promise(r => setTimeout(r, 10));

  const drawerHtmlB = global.document.getElementById("run-log-drawer").innerHTML;
  assert.ok(drawerHtmlB.includes("RUN_B"), drawerHtmlB);
  assert.ok(drawerHtmlB.includes("Gate running"), drawerHtmlB);
  assert.ok(drawerHtmlB.includes("bash(cargo test)"), drawerHtmlB);
  assert.ok(drawerHtmlB.includes("&lt;script&gt;alert(1)&lt;/script&gt;"), "log tail must be HTML-escaped");
  assert.ok(!drawerHtmlB.includes("<script>alert(1)</script>"), "raw script must never render");

  staleRunAReq.resolve({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        id: "RUN_A",
        running: true,
        turns: 99,
        gate_running: false,
        last_tool: "STALE_TOOL",
        activity: "STALE",
        elapsed_secs: 999,
        tail: "STALE_TAIL_FROM_RUN_A",
        truncated: false,
      }};
    }},
  }});
  await new Promise(r => setTimeout(r, 10));
  const afterStaleHtml = global.document.getElementById("run-log-drawer").innerHTML;
  assert.ok(!afterStaleHtml.includes("STALE_TAIL_FROM_RUN_A"), "stale response from RUN_A must be ignored");
  assert.ok(!afterStaleHtml.includes("STALE_TOOL"), "stale tool from RUN_A must be ignored");

  pollRunLogNow();
  assert.strictEqual(pendingResponses.length, 1);
  const finishReq = pendingResponses.shift();
  finishReq.resolve({{
    ok: true,
    status: 200,
    async json() {{
      return {{
        id: "RUN_B",
        running: false,
        turns: 6,
        gate_running: false,
        last_tool: "bash(cargo test)",
        activity: "",
        elapsed_secs: 50,
        tail: "[Turn 6]\nAll tests passed\n",
        truncated: false,
      }};
    }},
  }});
  await new Promise(r => setTimeout(r, 10));

  assert.strictEqual(runLogPollTimer, null, "polling must stop once running is false");
  assert.ok(runsFetchCount >= 1, "finishing run must refresh runs list");
  const finishedHtml = global.document.getElementById("run-log-drawer").innerHTML;
  assert.ok(finishedHtml.includes("Finished — View in Review"), finishedHtml);
  assert.ok(finishedHtml.includes("All tests passed"), finishedHtml);

  openRunLog("RUN_A", "grp-a/RUN_A", "grp-a");
  assert.notStrictEqual(runLogPollTimer, null);
  stopAllPolling();
  assert.strictEqual(runLogPollTimer, null, "stopAllPolling must clear runLogPollTimer");

  const keyListeners = docListeners.get("keydown") || [];
  for (const fn of keyListeners) {{
    fn({{ key: "Escape", preventDefault() {{}} }});
  }}
  assert.strictEqual(openRunLogId, null, "Escape must close run log drawer");
  assert.strictEqual(global.document.getElementById("run-log-drawer").hidden, true);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        prelude = review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn context_popover_renders_cache_hit_and_ttft_and_deduplicates_replayed_turns() {
    let script = format!(
        r##"{prelude}
(async () => {{
  const origGetEl = global.document.getElementById;
  function enrichEl(el) {{
    if (!el.replaceChildren) el.replaceChildren = (...kids) => {{ el.children = kids; }};
    if (!el.appendChild) el.appendChild = (c) => {{ el.children.push(c); return c; }};
    if (!el.insertAdjacentHTML) el.insertAdjacentHTML = (_pos, html) => {{ el.innerHTML += html; }};
    if (!el.scrollTo) el.scrollTo = () => {{}};
    if (el.firstElementChild === undefined) {{
      Object.defineProperty(el, "firstElementChild", {{
        get() {{ return el.children[0] || makeStubElement("child"); }},
      }});
    }}
    return el;
  }}
  global.document.getElementById = (id) => enrichEl(origGetEl(id));
  global.document.createElement = (tag) => {{
    const el = enrichEl(makeStubElement(tag));
    el.content = {{ firstElementChild: null }};
    return el;
  }};
  const rowsEl = global.document.getElementById("context-popover-rows");
  const baseSession = {{
    session_id: "s-tel",
    surface_name: "demo",
    repo: "demo",
    repository: true,
    started_at: 1700000000,
    model: "claude-opus-4-6",
    effort: "high",
    effort_supported: true,
    busy: false,
    queued: 0,
    last_seq: 0,
    context: {{
      input_tokens: 0,
      context_window: 200000,
      fold_budget: 100000,
      message_count: 0,
      folded_count: 0,
      mcp_tool_count: 0,
      model: "claude-opus-4-6",
      effort: "high",
    }},
  }};

  applySessionState(baseSession, true);
  contextPopoverOpen = true;
  renderContextPopover();
  assert.ok(rowsEl.innerHTML.includes("Prompt cache"), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes("TTFT latency"), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes('data-context-field="prompt_cache"'), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes('data-context-field="ttft"'), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes(">\u2014<"), rowsEl.innerHTML);

  applySessionState(Object.assign({{}}, baseSession, {{
    last_seq: 2,
    context: Object.assign({{}}, baseSession.context, {{
      input_tokens: 42000,
      cached_tokens: 36000,
      cache_hit_pct: 85.7,
      session_cache_hit_pct: 78.0,
      session_input_tokens: 80000,
      session_cached_tokens: 62400,
      last_ttft_ms: 800,
      avg_ttft_ms: 1100,
      ttft_samples: 2,
    }}),
  }}), true);
  renderContextPopover();
  assert.ok(rowsEl.innerHTML.includes("86% cached (36k / 42k) \u00b7 78% session"), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes("0.8s last \u00b7 1.1s avg"), rowsEl.innerHTML);

  applyLogEntries([
    {{
      seq: 2,
      ts: 1700000010,
      kind: "turn",
      n: 1,
      text: "replayed turn",
      input_tokens: 42000,
      output_tokens: 200,
      cost_usd: null,
      cached_tokens: 36000,
      first_output_ms: 800,
    }},
  ], {{ isReplay: true }});
  const afterReplay = resolveContextBreakdown();
  assert.strictEqual(afterReplay.sessionInputTokens, 80000, "replayed turn must not double-count session_input_tokens");
  assert.strictEqual(afterReplay.sessionCachedTokens, 62400, "replayed turn must not double-count session_cached_tokens");
  assert.strictEqual(afterReplay.ttftSamples, 2, "replayed turn must not double-count ttft_samples");

  applyLogEntries([
    {{
      seq: 3,
      ts: 1700000020,
      kind: "turn",
      n: 2,
      text: "live turn",
      input_tokens: 20000,
      output_tokens: 100,
      cost_usd: null,
      cached_tokens: 18000,
      first_event_ms: 1400,
    }},
  ], {{ isReplay: false }});
  const afterLive = resolveContextBreakdown();
  assert.strictEqual(afterLive.inputTokens, 20000);
  assert.strictEqual(afterLive.cachedTokens, 18000);
  assert.strictEqual(afterLive.cacheHitPct, 90);
  assert.strictEqual(afterLive.sessionInputTokens, 100000);
  assert.strictEqual(afterLive.sessionCachedTokens, 80400);
  assert.strictEqual(afterLive.lastTtftMs, 1400);
  assert.strictEqual(afterLive.avgTtftMs, 1200);
  assert.strictEqual(afterLive.ttftSamples, 3);

  applyLogEntries([
    {{
      seq: 3,
      ts: 1700000020,
      kind: "turn",
      n: 2,
      text: "duplicate seq 3 turn",
      input_tokens: 20000,
      output_tokens: 100,
      cost_usd: null,
      cached_tokens: 18000,
      first_event_ms: 1400,
    }},
  ], {{ isReplay: false }});
  assert.strictEqual(resolveContextBreakdown().sessionInputTokens, 100000, "duplicate seq turn must not double-count");
  assert.strictEqual(resolveContextBreakdown().ttftSamples, 3, "duplicate seq turn must not double-count ttft");

  applyLogEntries([
    {{
      seq: 4,
      ts: 1700000030,
      kind: "context_reset",
    }},
  ], {{ isReplay: false }});
  const afterReset = resolveContextBreakdown();
  assert.strictEqual(afterReset.inputTokens, 0);
  assert.strictEqual(afterReset.cachedTokens, null);
  assert.strictEqual(afterReset.sessionInputTokens, 0);
  assert.strictEqual(afterReset.sessionCachedTokens, 0);
  assert.strictEqual(afterReset.lastTtftMs, null);
  assert.strictEqual(afterReset.avgTtftMs, null);
  assert.strictEqual(afterReset.ttftSamples, 0);
  renderContextPopover();
  assert.ok(!rowsEl.innerHTML.includes("% cached"), rowsEl.innerHTML);
  assert.ok(!rowsEl.innerHTML.includes("s avg"), rowsEl.innerHTML);
  assert.ok(rowsEl.innerHTML.includes(">\u2014<"), rowsEl.innerHTML);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        prelude = review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn system_map_is_click_only_and_shows_module_changes_with_inline_diff() {
    let script = format!(
        r##"{prelude}
(async () => {{
  const listeners = new Map();
  const docListeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.addEventListener = (type, fn) => {{
    if (!docListeners.has(type)) docListeners.set(type, []);
    docListeners.get(type).push(fn);
  }};
  global.window = {{ innerHeight: 900, addEventListener() {{}} }};
  global.CSS = {{ escape(s) {{ return String(s); }} }};
  global.requestAnimationFrame = () => 0;
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el.addEventListener) {{
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      }};
    }}
    if (!el.getBoundingClientRect) {{
      el.getBoundingClientRect = () => ({{ left: 0, top: 0, width: 100, height: 40, right: 100, bottom: 40 }});
    }}
    return el;
  }};

  const sampleMap = {{
    version: 1,
    generated_at: "2026-04-01T10:00:00Z",
    groups: [
      {{ id: "cli", name: "cli", path: "crates/blyte-cli", kind: "crate", unit_count: 2 }},
    ],
    units: [
      {{ id: "cli::model_review", name: "model_review", group: "cli", file: "crates/blyte-cli/src/model_review.rs", lines: 200 }},
      {{ id: "cli::serve", name: "serve", group: "cli", file: "crates/blyte-cli/src/serve.rs", lines: 500 }},
    ],
    edges: [
      {{ level: "unit", from: "cli::serve", to: "cli::model_review" }},
    ],
    structures: [],
    unparsed: [],
    unresolved: [],
  }};

  const waitingRun = makeRun("MR1", {{
    key: "grp-review/MR1",
    group: "grp-review",
    title: "Improve model review prompt",
    task_file: "tasks/mr1.md",
    branch: "wip/MR1",
    base_sha: "abc1234",
    status: "pass",
    card: "clean",
    created_at: 1700000100,
    changed_files: ["crates/blyte-cli/src/model_review.rs"],
    commits: [{{ sha: "def5678", subject: "refine prompt" }}],
    verdict: null,
    hold: null,
    combined: false,
    diffstat: {{ insertions: 14, deletions: 3 }},
    final_message: "Done.",
    flags: [],
  }});

  liveRuns = {{ groups: ["grp-review"], runs: [waitingRun], running: [] }};
  allGroups = ["grp-review"];
  mapTab = "system";
  mapState = {{ status: "ok", data: sampleMap }};
  surfaceToken = "tok-map-click";

  const fetchedUrls = [];
  global.fetch = async (url) => {{
    fetchedUrls.push(String(url));
    if (String(url) === "/api/runs/MR1/diff") {{
      return {{
        ok: true,
        status: 200,
        async text() {{
          return [
            "diff --git a/crates/blyte-cli/src/other.rs b/crates/blyte-cli/src/other.rs",
            "--- a/crates/blyte-cli/src/other.rs",
            "+++ b/crates/blyte-cli/src/other.rs",
            "@@ -1,1 +1,1 @@",
            "-unrelated",
            "+unrelated_new",
            "diff --git a/crates/blyte-cli/src/model_review.rs b/crates/blyte-cli/src/model_review.rs",
            "--- a/crates/blyte-cli/src/model_review.rs",
            "+++ b/crates/blyte-cli/src/model_review.rs",
            "@@ -10,2 +10,2 @@",
            "-old_review_line()",
            "+new_review_line(\"<script>alert(9)</script>\")",
          ].join("\n");
        }},
      }};
    }}
    return {{ ok: true, status: 200, async json() {{ return {{}}; }} }};
  }};

  bindEvents();

  assert.strictEqual(
    (listeners.get("map-system:mouseover") || []).length,
    0,
    "map-system must NOT bind a mouseover listener"
  );
  assert.strictEqual(
    (listeners.get("map-system:mouseenter") || []).length,
    0,
    "map-system must NOT bind a mouseenter listener"
  );

  renderMapDetail(sampleMap);
  const detailEl = global.document.getElementById("map-detail");
  assert.strictEqual(detailEl.hidden, true, "map-detail must remain hidden before clicking a node");

  const sysClicks = listeners.get("map-system:click") || [];
  assert.ok(sysClicks.length > 0, "map-system must bind click listener");
  for (const fn of sysClicks) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-unit-id]") return {{ dataset: {{ unitId: "cli::model_review" }} }};
          return null;
        }},
      }},
    }});
  }}

  assert.strictEqual(selectedMapUnit, "cli::model_review");
  assert.strictEqual(detailEl.hidden, false, "clicking a unit must open #map-detail");
  const detailHtml = detailEl.innerHTML;
  const changesIdx = detailHtml.indexOf("CHANGES (1)");
  const dependsIdx = detailHtml.indexOf("depends on");
  assert.ok(changesIdx !== -1, "must render CHANGES (1) section: " + detailHtml);
  assert.ok(dependsIdx !== -1, "must render depends on section");
  assert.ok(changesIdx < dependsIdx, "CHANGES section must appear ABOVE depends on");
  assert.ok(detailHtml.includes("MR1"), detailHtml);
  assert.ok(detailHtml.includes("Improve model review prompt"), detailHtml);
  assert.ok(detailHtml.includes("waiting"), detailHtml);
  assert.ok(detailHtml.includes("+14"), detailHtml);
  assert.ok(detailHtml.includes("-3"), detailHtml);
  assert.ok(detailHtml.includes("View diff"), detailHtml);
  assert.ok(detailHtml.includes("Open in Review"), detailHtml);

  const detailClicks = listeners.get("map-detail:click") || [];
  for (const fn of detailClicks) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-map-change-diff-run-key]") {{
            return {{
              dataset: {{
                mapChangeDiffRunKey: "grp-review/MR1",
                mapChangeDiffRunId: "MR1",
                mapChangeDiffFile: "crates/blyte-cli/src/model_review.rs",
              }},
            }};
          }}
          return null;
        }},
      }},
    }});
  }}
  await new Promise(r => setTimeout(r, 15));

  assert.ok(
    fetchedUrls.includes("/api/runs/MR1/diff"),
    "View diff must fetch /api/runs/MR1/diff; got=" + JSON.stringify(fetchedUrls) + " diffState=" + JSON.stringify(runDiffs.get("grp-review/MR1"))
  );
  const afterDiffHtml = detailEl.innerHTML;
  assert.ok(afterDiffHtml.includes("Hide diff"), afterDiffHtml);
  assert.ok(afterDiffHtml.includes("-old_review_line()"), afterDiffHtml);
  assert.ok(afterDiffHtml.includes("&lt;script&gt;alert(9)&lt;/script&gt;"), "diff must escape HTML safely");
  assert.ok(!afterDiffHtml.includes("<script>alert(9)</script>"), "raw script must never appear in inline diff");
  assert.ok(!afterDiffHtml.includes("unrelated_new"), "inline diff should scope to the clicked module file");

  for (const fn of detailClicks) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-map-change-open-review-key]") {{
            return {{
              dataset: {{
                mapChangeOpenReviewKey: "grp-review/MR1",
                mapChangeOpenReviewGroup: "grp-review",
              }},
            }};
          }}
          return null;
        }},
      }},
    }});
  }}
  assert.strictEqual(mode, "review", "Open in Review must switch to review mode");

  for (const fn of sysClicks) {{
    fn({{
      target: {{
        closest() {{ return null; }},
      }},
    }});
  }}
  assert.strictEqual(selectedMapUnit, null, "clicking empty canvas must clear selectedMapUnit");
  assert.strictEqual(detailEl.hidden, true, "clearing selection must hide #map-detail");

  for (const fn of sysClicks) {{
    fn({{
      target: {{
        closest(sel) {{
          if (sel === "[data-unit-id]") return {{ dataset: {{ unitId: "cli::model_review" }} }};
          return null;
        }},
      }},
    }});
  }}
  assert.strictEqual(selectedMapUnit, "cli::model_review");
  const keyListeners = docListeners.get("keydown") || [];
  for (const fn of keyListeners) {{
    fn({{ key: "Escape", preventDefault() {{}} }});
  }}
  assert.strictEqual(selectedMapUnit, null, "Escape must dismiss selected system map node");
  assert.strictEqual(detailEl.hidden, true);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        prelude = review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn command_palette_shortcuts_filtering_navigation_actions_and_escape_layering() {
    let html = load_surface_html();
    assert!(html.contains("id=\"palette-backdrop\""));
    assert!(html.contains("role=\"dialog\""));
    assert!(html.contains("aria-modal=\"true\""));
    assert!(html.contains("aria-label=\"Command palette\""));
    assert!(html.contains("id=\"palette-input\""));
    assert!(html.contains("id=\"palette-list\""));
    assert!(html.contains("role=\"listbox\""));
    assert!(html.contains("id=\"status-toast\""));

    let script = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const attrs = {};
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden:
      id === "palette-backdrop" ||
      id === "context-popover" ||
      id === "surface-switcher-menu" ||
      id === "integrations-backdrop" ||
      id === "run-log-drawer" ||
      id === "report-reader" ||
      id === "map-detail" ||
      id === "status-toast" ||
      id === "provider-health-banner",
    disabled: false,
    dataset: {},
    style: {},
    focusCount: 0,
    selectCount: 0,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) {
        if (on === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (on) classes.add(c);
        else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs[k] = String(v); },
    getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : ""; },
    removeAttribute(k) { delete attrs[k]; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    querySelector(sel) {
      if (!el._children) el._children = {};
      if (!el._children[sel]) el._children[sel] = makeEl(id + "::" + sel);
      return el._children[sel];
    },
    querySelectorAll() { return []; },
    focus() { el.focusCount += 1; global.document.activeElement = el; },
    select() { el.selectCount += 1; },
    closest() { return null; },
    contains() { return false; },
    appendChild() {},
    replaceChildren() {},
    scrollIntoView() {},
    getBoundingClientRect() { return { left: 0, top: 0, width: 100, height: 40, right: 100, bottom: 40 }; },
  };
  return el;
}

const elements = {};
function getEl(id, tag) {
  if (!elements[id]) {
    elements[id] = makeEl(id, tag || (id === "composer-input" ? "TEXTAREA" : id === "palette-input" ? "INPUT" : "DIV"));
  }
  return elements[id];
}

const docListeners = {};
const navUrls = [];
global.document = {
  title: "",
  visibilityState: "visible",
  body: makeEl("body", "BODY"),
  activeElement: null,
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  createElement(tag) { return makeEl("", tag); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
  dispatch(type, evt) { for (const fn of docListeners[type] || []) fn(evt); },
};
let currentPlatform = "MacIntel";
Object.defineProperty(global, "navigator", {
  configurable: true,
  value: {
    get platform() { return currentPlatform; },
    userAgent: "",
  },
});
let currentHref = "http://127.0.0.1:8080/";
global.window = {
  location: {
    search: "",
    hash: "",
    pathname: "/",
    origin: "http://127.0.0.1:8080",
    get href() { return currentHref; },
    set href(url) { currentHref = String(url); navUrls.push(String(url)); },
    assign(url) { currentHref = String(url); navUrls.push(String(url)); },
    reload() {},
  },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

(async () => {
  surfaceToken = "tok-palette-1";
  pollingStopped = false;
  sessionState = { name: "alpha", branch: "main", model: "claude", busy: false, repository: true };
  let surfacesFetchCount = 0;
  let healthForceCount = 0;
  let resetCalls = 0;
  let reloadCalls = 0;

  global.fetch = async (url, opts) => {
    const s = String(url);
    if (s === "/api/surfaces") {
      surfacesFetchCount += 1;
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            surfaces: [
              { id: "surf-1", name: "alpha", root: "/repo/alpha", doing: "", branch: "main", url: "http://127.0.0.1:8080/", error: null, current: true, state: "idle" },
              { id: "surf-2", name: "beta-api", root: "/repo/beta", doing: "Running tests", branch: "feat/auth", url: "http://127.0.0.1:8081/", error: null, current: false, state: "working" },
              { id: "surf-3", name: "gamma-no-url", root: "/repo/gamma", doing: "", branch: "main", url: null, error: "unreachable", current: false, state: "idle" },
            ],
            stopped: [],
            folders: [],
          };
        },
      };
    }
    if (s === "/api/health/provider?force=1") {
      healthForceCount += 1;
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            status: "healthy",
            provider: "anthropic",
            scope: "surface",
            message: "",
            remediation: "",
            can_reauth: false,
            reauth_in_progress: false,
            reauth_error: null,
          };
        },
      };
    }
    if (s === "/api/session/reset") {
      resetCalls += 1;
      return { ok: true, status: 200, async json() { return { seq: 10 }; } };
    }
    if (s === "/api/surface/reload") {
      reloadCalls += 1;
      return { ok: true, status: 200, async json() { return { reloading: true }; } };
    }
    if (s === "/api/mcp/servers") {
      return { ok: true, status: 200, async json() { return { servers: [] }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  bindEvents();

  await refreshSurfacesInBackground();
  assert.strictEqual(surfacesFetchCount, 1);
  assert.strictEqual(cachedRunningSurfaces.length, 3, "surfaces must be cached from background refresh");

  const composer = getEl("composer-input", "TEXTAREA");
  composer.focus();

  let prevented = false;
  global.document.dispatch("keydown", {
    key: "k",
    ctrlKey: true,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(commandPaletteOpen, false, "Ctrl+K inside textarea on macOS must not open palette (Emacs kill-line)");
  assert.strictEqual(prevented, false);

  global.document.dispatch("keydown", {
    key: "k",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    isComposing: true,
    target: composer,
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(commandPaletteOpen, false, "IME composing Cmd+K must be ignored");

  global.document.dispatch("keydown", {
    key: "k",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    keyCode: 229,
    target: composer,
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(commandPaletteOpen, false, "keyCode 229 must be ignored");

  prevented = false;
  global.document.dispatch("keydown", {
    key: "k",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, true);
  assert.strictEqual(commandPaletteOpen, true, "Cmd+K must open command palette even from composer");
  assert.strictEqual(getEl("palette-backdrop").hidden, false);
  assert.strictEqual(surfacesFetchCount, 1, "fresh cached surfaces should render instantaneously without immediate refetch");

  const listHtml = getEl("palette-list").innerHTML;
  assert.ok(listHtml.includes("beta-api"), "non-current running surface must be listed");
  assert.ok(listHtml.includes("feat/auth"), "running surface branch must be listed");
  assert.ok(listHtml.includes("working"), "running surface state badge must be listed");
  assert.ok(!listHtml.includes("gamma-no-url"), "surfaces without url must not be listed");
  assert.ok(getEl("palette-input").getAttribute("aria-activedescendant").startsWith("palette-option-"));

  const initialCount = commandPaletteItems.length;
  assert.ok(initialCount >= 10, "expected panes, session actions, and running surfaces");
  const startIdx = commandPaletteActiveIndex;
  global.document.dispatch("keydown", { key: "ArrowUp", preventDefault() {} });
  assert.strictEqual(commandPaletteActiveIndex, initialCount - 1, "ArrowUp from first item must wrap to last");
  global.document.dispatch("keydown", { key: "ArrowDown", preventDefault() {} });
  assert.strictEqual(commandPaletteActiveIndex, startIdx, "ArrowDown from last item must wrap to first");

  const inputEl = getEl("palette-input");
  inputEl.value = "beta-api";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  assert.strictEqual(commandPaletteItems[0].title, "beta-api");
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(commandPaletteOpen, false);
  assert.deepStrictEqual(navUrls, ["http://127.0.0.1:8081/"]);

  openCommandPalette();
  inputEl.value = "re-check provider auth";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  await new Promise((r) => setTimeout(r, 10));
  assert.strictEqual(healthForceCount, 1);
  assert.strictEqual(getEl("status-toast").hidden, false);
  assert.strictEqual(getEl("status-toast").textContent, "Provider auth healthy (anthropic)");

  sessionBusy = true;
  surfaceReloading = true;
  openCommandPalette();
  inputEl.value = "reset context";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  assert.strictEqual(commandPaletteItems[0].disabled, true, "Reset context must be disabled while busy");
  assert.ok(commandPaletteItems[0].hint.length > 0);
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(resetCalls, 0, "Enter on disabled Reset context must not execute");
  assert.strictEqual(commandPaletteOpen, true, "disabled item must keep palette open");

  inputEl.value = "reload surface";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  assert.strictEqual(commandPaletteItems[0].disabled, true, "Reload surface must be disabled while reloading");
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(reloadCalls, 0);
  closeCommandPalette(false);
  sessionBusy = false;
  surfaceReloading = false;

  openReportKey = "rep-1";
  getEl("report-reader").hidden = false;
  openRunLogId = "RUN_1";
  getEl("run-log-drawer").hidden = false;
  openCommandPalette();
  inputEl.value = "runs";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems[0].id, "nav-runs");
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(openReportKey, null, "Runs palette command must close open report drawer");
  assert.strictEqual(openRunLogId, null, "Runs palette command must close open run log drawer");

  currentPlatform = "Linux x86_64";
  global.document.dispatch("keydown", {
    key: "k",
    ctrlKey: true,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
    preventDefault() {},
  });
  assert.strictEqual(commandPaletteOpen, true, "Ctrl+K inside textarea on non-macOS must open palette");
  global.document.dispatch("keydown", {
    key: "k",
    ctrlKey: true,
    metaKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
    preventDefault() {},
  });
  assert.strictEqual(commandPaletteOpen, false, "Ctrl+K again must toggle palette closed");

  global.document.dispatch("keydown", { key: "2", altKey: true, target: composer, preventDefault() {} });
  assert.notStrictEqual(mode, "review", "Alt+2 inside textarea must not hijack typing");

  const nonInputTarget = makeEl("canvas", "DIV");
  global.document.dispatch("keydown", { key: "2", altKey: true, target: nonInputTarget, preventDefault() {} });
  assert.strictEqual(mode, "review");
  global.document.dispatch("keydown", { key: "3", altKey: true, target: nonInputTarget, preventDefault() {} });
  assert.strictEqual(mode, "activity");
  global.document.dispatch("keydown", { key: "1", altKey: true, target: nonInputTarget, preventDefault() {} });
  assert.strictEqual(mode, "design");
  global.document.dispatch("keydown", { key: "4", altKey: true, target: nonInputTarget, preventDefault() {} });
  assert.strictEqual(mapTab, "runs");
  global.document.dispatch("keydown", { key: "i", altKey: true, target: nonInputTarget, preventDefault() {} });
  assert.strictEqual(mcpPanelOpen, true);
  closeMcpPanel();

  liveRuns = {
    runs: [{ key: "report-x", id: "r1", title: "Report X", kind: "research", status: "done", report: "hello", final_message: null, flags: [], task: "Question", hold: null, files: [] }],
    running: [],
  };
  mapTab = "system";
  selectedMapUnit = "cli::serve";
  openReportKey = "report-x";
  getEl("report-reader").hidden = false;
  openRunLogId = "run-x";
  getEl("run-log-drawer").hidden = false;
  mcpPanelOpen = true;
  getEl("integrations-backdrop").hidden = false;
  surfaceSwitcherOpen = true;
  getEl("surface-switcher-menu").hidden = false;
  contextPopoverOpen = true;
  getEl("context-popover").hidden = false;
  composer.focus();
  const focusCountBeforePalette = composer.focusCount;
  openCommandPalette();
  assert.strictEqual(commandPaletteOpen, true);

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(commandPaletteOpen, false, "Escape #1 closes Palette");
  assert.strictEqual(composer.focusCount, focusCountBeforePalette + 1, "Closing palette via Escape restores previous focus");
  assert.strictEqual(contextPopoverOpen, true);

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(contextPopoverOpen, false, "Escape #2 closes Context popover");
  assert.strictEqual(surfaceSwitcherOpen, true);

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(surfaceSwitcherOpen, false, "Escape #3 closes Surface switcher");
  assert.strictEqual(mcpPanelOpen, true);

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(mcpPanelOpen, false, "Escape #4 closes Integrations panel");
  assert.strictEqual(openRunLogId, "run-x");

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(openRunLogId, null, "Escape #5 closes Run log drawer");
  assert.strictEqual(openReportKey, "report-x");

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(openReportKey, null, "Escape #6 closes Report reader");
  assert.strictEqual(selectedMapUnit, "cli::serve");

  global.document.dispatch("keydown", { key: "Escape", preventDefault() {} });
  assert.strictEqual(selectedMapUnit, null, "Escape #7 clears Map module detail");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(script);
}

#[test]
fn mcp_approval_card_always_allow_order_integrations_sync_and_error_recovery() {
    let script = r##"
const assert = require("node:assert");

function makeApprovalCardMock(id) {
  const mkClassList = () => {
    const s = new Set();
    return {
      add(...cs) { for (const c of cs) s.add(c); },
      remove(...cs) { for (const c of cs) s.delete(c); },
      toggle(c, on) { if (on === undefined) { if (s.has(c)) s.delete(c); else s.add(c); } else if (on) s.add(c); else s.delete(c); },
      contains(c) { return s.has(c); },
    };
  };
  const errEl = { textContent: "", hidden: true, classList: mkClassList() };
  const badgeEl = { textContent: "Waiting for approval", className: "approval-badge approval-badge-pending", classList: mkClassList() };
  const actionsEl = { hidden: false, classList: mkClassList() };
  const buttons = [
    { disabled: false, dataset: { approvalId: id, approvalAnswer: "yes" } },
    { disabled: false, dataset: { approvalId: id, approvalAnswer: "always", mcpServer: "notion", mcpTool: "create_page" } },
    { disabled: false, dataset: { approvalId: id, approvalAnswer: "no" } },
  ];
  return {
    id,
    errEl,
    badgeEl,
    actionsEl,
    buttons,
    classList: mkClassList(),
    getAttribute(k) { return k === "data-approval-card" ? id : ""; },
    querySelector(sel) {
      if (sel === ".approval-error") return errEl;
      if (sel === ".approval-badge") return badgeEl;
      if (sel === ".approval-actions") return actionsEl;
      return null;
    },
    querySelectorAll(sel) {
      if (sel === ".approval-btn") return buttons;
      return [];
    },
  };
}

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const cards = new Map();
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    dataset: {},
    style: {},
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) {
        if (on === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (on) classes.add(c);
        else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute() {},
    getAttribute() { return ""; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    registerCard(card) { cards.set(card.id, card); },
    querySelector(sel) {
      const m = /\[data-approval-card="([^"]+)"\]/.exec(sel || "");
      if (m) return cards.get(m[1]) || null;
      return null;
    },
    querySelectorAll(sel) {
      if (sel === "[data-approval-card]") return Array.from(cards.values());
      return [];
    },
    focus() {},
    closest() { return null; },
    contains() { return false; },
  };
  return el;
}

const elements = {};
function getEl(id) {
  if (!elements[id]) elements[id] = makeEl(id);
  return elements[id];
}

global.document = {
  title: "",
  body: makeEl("body", "BODY"),
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  querySelectorAll(sel) { return getEl("conversation-thread").querySelectorAll(sel); },
  addEventListener() {},
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

(async () => {
  surfaceToken = "tok-mcp-approval";
  pollingStopped = false;
  mcpServers = [
    {
      name: "notion",
      source: "global",
      transport: "http",
      target: "https://mcp.notion.example",
      trusted: true,
      enabled: true,
      approval: "read_only",
      tool_approvals: {},
      status: "connected",
      tools: [
        { name: "create_page", exposed_name: "mcp__notion__create_page", description: "Create page", read_only: false },
      ],
    },
  ];

  const shellHtml = renderEntry({
    seq: 10,
    ts: 1700000000,
    kind: "approval_requested",
    id: "apr-shell-1",
    command: "rm -rf /tmp/foo",
    reason: "shell write outside sandbox",
  });
  assert.ok(shellHtml.includes("Approve once"), shellHtml);
  assert.ok(shellHtml.includes("Refuse"), shellHtml);
  assert.ok(!shellHtml.includes("Always allow this tool"), "plain shell approval must NEVER render Always allow this tool");
  assert.ok(!shellHtml.includes("data-approval-answer=\"always\""), shellHtml);

  const mcpHtml = renderEntry({
    seq: 11,
    ts: 1700000001,
    kind: "approval_requested",
    id: "apr-mcp-1",
    command: "MCP notion/create_page {\"title\":\"<script>x</script>\"}",
    reason: "MCP tool create_page on notion requires approval",
    mcp_tool: {
      server: "notion",
      tool: "create_page",
      args_summary: "{\"title\":\"<script>x</script>\"}",
      policy: "read_only",
    },
  });
  assert.ok(mcpHtml.includes("MCP tool: notion/create_page"), mcpHtml);
  assert.ok(mcpHtml.includes("MCP tool create_page on notion requires approval"), mcpHtml);
  assert.ok(mcpHtml.includes("&lt;script&gt;x&lt;/script&gt;"), "args_summary must be HTML escaped");
  assert.ok(!mcpHtml.includes("<script>x</script>"), "raw script tag must not render");
  assert.ok(mcpHtml.includes("Approve once"), mcpHtml);
  assert.ok(mcpHtml.includes("Always allow this tool"), mcpHtml);
  assert.ok(mcpHtml.includes("data-approval-answer=\"always\""), mcpHtml);
  assert.ok(mcpHtml.includes("data-mcp-server=\"notion\""), mcpHtml);
  assert.ok(mcpHtml.includes("data-mcp-tool=\"create_page\""), mcpHtml);
  assert.ok(mcpHtml.includes("Refuse"), mcpHtml);

  const threadEl = getEl("conversation-thread");

  const failCard = makeApprovalCardMock("apr-fail-persist");
  threadEl.registerCard(failCard);
  approvalsById.set("apr-fail-persist", {
    seq: 1,
    answer: null,
    inFlight: false,
    mcp_tool: { server: "notion", tool: "create_page", args_summary: "{}", policy: "read_only" },
  });

  const callsFail = [];
  global.fetch = async (url, opts) => {
    callsFail.push({ url: String(url), method: opts && opts.method, body: opts && opts.body ? JSON.parse(opts.body) : null });
    return {
      ok: false,
      status: 500,
      async json() { return { error: "disk full" }; },
    };
  };

  await submitMcpAlwaysAllowApproval("apr-fail-persist", "notion", "create_page");
  assert.strictEqual(callsFail.length, 1, "must NOT answer approval if rule persistence fails");
  assert.strictEqual(callsFail[0].url, "/api/mcp/servers/notion/tools/create_page/approval");
  assert.deepStrictEqual(callsFail[0].body, { approval: "auto" });
  const failRec = approvalsById.get("apr-fail-persist");
  assert.strictEqual(failRec.inFlight, false);
  assert.strictEqual(failRec.answer, null);
  assert.strictEqual(failCard.errEl.hidden, false);
  assert.ok(failCard.errEl.textContent.includes("disk full"), failCard.errEl.textContent);
  assert.ok(failCard.buttons.every((b) => b.disabled === false), "buttons must re-enable after persistence error");

  const okCard = makeApprovalCardMock("apr-ok");
  threadEl.registerCard(okCard);
  approvalsById.set("apr-ok", {
    seq: 2,
    answer: null,
    inFlight: false,
    mcp_tool: { server: "notion", tool: "create_page", args_summary: "{\"title\":\"Spec\"}", policy: "read_only" },
  });

  const callsOk = [];
  global.fetch = async (url, opts) => {
    const entry = { url: String(url), method: opts && opts.method, body: opts && opts.body ? JSON.parse(opts.body) : null };
    callsOk.push(entry);
    if (entry.url === "/api/mcp/servers/notion/tools/create_page/approval") {
      assert.strictEqual(approvalsById.get("apr-ok").inFlight, true);
      assert.ok(okCard.buttons.every((b) => b.disabled === true), "buttons must be disabled while in flight");
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            server: {
              name: "notion",
              source: "global",
              transport: "http",
              target: "https://mcp.notion.example",
              trusted: true,
              enabled: true,
              approval: "read_only",
              tool_approvals: { create_page: "auto" },
              status: "connected",
              tools: [
                { name: "create_page", exposed_name: "mcp__notion__create_page", description: "Create page", read_only: false },
              ],
            },
          };
        },
      };
    }
    if (entry.url === "/api/session/approvals/apr-ok") {
      assert.strictEqual(mcpServers[0].tool_approvals.create_page, "auto", "Integrations state must be updated before answering approval");
      return { ok: true, status: 200, async json() { return { answered: "yes" }; } };
    }
    throw new Error("unexpected fetch: " + entry.url);
  };

  await submitMcpAlwaysAllowApproval("apr-ok", "notion", "create_page");
  assert.strictEqual(callsOk.length, 2);
  assert.strictEqual(callsOk[0].url, "/api/mcp/servers/notion/tools/create_page/approval");
  assert.deepStrictEqual(callsOk[0].body, { approval: "auto" });
  assert.strictEqual(callsOk[1].url, "/api/session/approvals/apr-ok");
  assert.deepStrictEqual(callsOk[1].body, { answer: "yes" });
  const okRec = approvalsById.get("apr-ok");
  assert.strictEqual(okRec.inFlight, false);
  assert.strictEqual(okRec.answer, "yes");
  assert.strictEqual(okCard.errEl.hidden, true);
  assert.strictEqual(mcpServers[0].tool_approvals.create_page, "auto");

  const conflictCard = makeApprovalCardMock("apr-409");
  threadEl.registerCard(conflictCard);
  approvalsById.set("apr-409", {
    seq: 3,
    answer: null,
    inFlight: false,
    mcp_tool: { server: "notion", tool: "create_page", args_summary: "{}", policy: "read_only" },
  });

  global.fetch = async (url) => {
    if (String(url) === "/api/mcp/servers/notion/tools/create_page/approval") {
      return { ok: true, status: 200, async json() { return { server: mcpServers[0] }; } };
    }
    if (String(url) === "/api/session/approvals/apr-409") {
      return { ok: false, status: 409, async json() { return { error: "already resolved" }; } };
    }
    throw new Error("unexpected fetch: " + url);
  };

  await submitMcpAlwaysAllowApproval("apr-409", "notion", "create_page");
  const conflictRec = approvalsById.get("apr-409");
  assert.strictEqual(conflictRec.inFlight, false);
  assert.strictEqual(conflictRec.answer, "yes");
  assert.strictEqual(conflictCard.errEl.hidden, true);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(script);
}

#[test]
fn assistant_turn_footer_renders_local_timestamp_and_omits_when_missing_or_invalid() {
    let harness = r##"
const assert = require("assert");

function makeNode(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const clsMatch = html.match(/class="([^"]*)"/);
  const titleMatch = html.match(/title="([^"]*)"/);
  const textContent = html.replace(/<[^>]+>/g, "");
  const classes = new Set(clsMatch ? clsMatch[1].split(/\s+/).filter(Boolean) : []);
  const seq = seqMatch ? seqMatch[1] : null;
  const title = titleMatch ? titleMatch[1] : null;
  return {
    html,
    seq,
    textContent,
    title,
    classList: {
      contains(c) { return classes.has(c); },
    },
    hasAttribute(name) {
      if (name === "data-seq") return seq !== null;
      if (name === "title") return title !== null;
      return false;
    },
    getAttribute(name) {
      if (name === "data-seq") return seq;
      if (name === "title") return title;
      return null;
    },
    querySelector() { return null; },
    remove() {},
  };
}

function makeContainer() {
  return {
    children: [],
    scrollTop: 0,
    scrollHeight: 0,
    clientHeight: 100,
    set innerHTML(v) {
      this._innerHTML = v;
      if (v === "") this.children = [];
    },
    get innerHTML() {
      return this.children.map(c => c.html).join("");
    },
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (seqM) {
        return this.children.find(c => c.getAttribute("data-seq") === seqM[1]) || null;
      }
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const threadEl = makeContainer();
const activityEl = makeContainer();
const elements = {
  "conversation-thread": threadEl,
  "activity-feed": activityEl,
};

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return elements[id] || null; },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeNode(this._inner) }; },
      };
    }
    return makeContainer();
  },
};
global.window = {
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080" },
  history: { replaceState() {} },
};

const localAfternoon = new Date(2026, 3, 15, 16, 42, 0);
const tsSeconds = Math.floor(localAfternoon.getTime() / 1000);
const localMorning = new Date(2026, 3, 15, 7, 5, 0);
const tsMillis = localMorning.getTime();
const isoDate = new Date(2026, 3, 15, 9, 8, 0).toISOString();

applyLogEntries([
  { seq: 1, ts: tsSeconds, kind: "user_message", text: "Check build", reports: [], queued: false },
  { seq: 2, ts: tsSeconds, kind: "turn", n: 1, text: "All green.", input_tokens: 100, output_tokens: 20, cost_usd: 0.06 },
  { seq: 3, ts: tsSeconds, kind: "idle", turns: 2, cost_usd: 0.06, seconds: 9.5, first_output_seconds: 4.6 },
  { seq: 4, ts: tsMillis, kind: "idle", turns: 1, cost_usd: 0.01, seconds: 1.2 },
  { seq: 5, ts: isoDate, kind: "idle", turns: 3, cost_usd: null },
  { seq: 6, kind: "idle", turns: 2, cost_usd: 0.06, seconds: 9.5, first_output_seconds: 4.6 },
  { seq: 7, ts: null, kind: "idle", turns: 2, cost_usd: 0.06, seconds: 9.5 },
  { seq: 8, ts: NaN, kind: "idle", turns: 2, cost_usd: 0.06 },
  { seq: 9, ts: 0, kind: "idle", turns: 1, cost_usd: 0.02 },
  { seq: 10, ts: "not-a-date", kind: "idle", turns: 1, cost_usd: 0.02 },
]);

const nodeSec = threadEl.querySelector('[data-seq="3"]');
assert.ok(nodeSec, "idle footer with Unix seconds must render in thread");
assert.ok(nodeSec.classList.contains("entry-quiet"), nodeSec.html);
assert.strictEqual(
  nodeSec.textContent,
  "16:42 · 2 turns · USD 0.06 · 9.5 s (first output 4.6 s)"
);
assert.strictEqual(nodeSec.title, localAfternoon.toLocaleString());

const nodeMs = threadEl.querySelector('[data-seq="4"]');
assert.ok(nodeMs, "idle footer with Unix milliseconds must render in thread");
assert.strictEqual(nodeMs.textContent, "07:05 · 1 turns · USD 0.01 · 1.2 s");
assert.strictEqual(nodeMs.title, localMorning.toLocaleString());

const nodeIso = threadEl.querySelector('[data-seq="5"]');
assert.ok(nodeIso, "idle footer with ISO timestamp must render in thread");
assert.strictEqual(nodeIso.textContent, "09:08 · 3 turns · cost not known");

for (const [seq, expected] of [
  ["6", "2 turns · USD 0.06 · 9.5 s (first output 4.6 s)"],
  ["7", "2 turns · USD 0.06 · 9.5 s"],
  ["8", "2 turns · USD 0.06"],
  ["9", "1 turns · USD 0.02"],
  ["10", "1 turns · USD 0.02"],
]) {
  const node = threadEl.querySelector('[data-seq="' + seq + '"]');
  assert.ok(node, "idle footer seq " + seq + " must render cleanly");
  assert.ok(node.classList.contains("entry-quiet"), node.html);
  assert.ok(!node.classList.contains("entry-error"), node.html);
  assert.strictEqual(node.textContent, expected);
  assert.ok(!node.textContent.includes("NaN"), node.textContent);
  assert.ok(!node.textContent.startsWith("·"), node.textContent);
  assert.strictEqual(node.title, null, "invalid/missing ts must not set title attribute");
}
"##;
    run_surface_script(harness);
}

#[test]
fn map_click_handlers_throw_when_required_dataset_attributes_or_run_are_missing() {
    let harness = r##"
const assert = require("assert");

const listeners = new Map();
const elements = Object.create(null);
function makeEl(id) {
  return {
    id,
    innerHTML: "",
    textContent: "",
    hidden: false,
    value: "",
    style: {},
    dataset: {},
    classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
    setAttribute() {},
    getAttribute() { return null; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      const key = id + ":" + type;
      if (!listeners.has(key)) listeners.set(key, []);
      listeners.get(key).push(fn);
    },
  };
}

global.window = {
  innerHeight: 800,
  location: { pathname: "/", search: "", hash: "" },
  sessionStorage: { getItem() { return null; }, setItem() {}, removeItem() {} },
  addEventListener() {},
};
global.document = {
  title: "",
  activeElement: null,
  body: makeEl("body"),
  getElementById(id) {
    if (!elements[id]) elements[id] = makeEl(id);
    return elements[id];
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener() {},
};

liveRuns = { groups: [], runs: [], running: [] };
mapState = { status: "ok", data: { units: [], edges: [], data_structures: [] } };

bindEvents();

const mapClicks = listeners.get("map:click") || [];
assert.ok(mapClicks.length > 0, "map must bind click listener");
assert.throws(
  () => {
    for (const fn of mapClicks) {
      fn({
        target: {
          closest(sel) {
            if (sel === "[data-map-running-key]") return { dataset: {} };
            return null;
          },
        },
      });
    }
  },
  /data-map-run-id.*data-map-running-key/
);

const detailClicks = listeners.get("map-detail:click") || [];
assert.ok(detailClicks.length > 0, "map-detail must bind click listener");

function fireDetailClick(matcher) {
  for (const fn of detailClicks) {
    fn({ target: { closest: matcher } });
  }
}

assert.throws(
  () => fireDetailClick(sel => (sel === "[data-map-change-diff-run-key]" ? { dataset: { mapChangeDiffFile: "a.rs" } } : null)),
  /data-map-change-diff-run-key/
);
assert.throws(
  () => fireDetailClick(sel => (sel === "[data-map-change-diff-run-key]" ? { dataset: { mapChangeDiffRunKey: "g/R1" } } : null)),
  /data-map-change-diff-file/
);
assert.throws(
  () => fireDetailClick(sel => (sel === "[data-map-change-diff-run-key]" ? { dataset: { mapChangeDiffRunKey: "g/MISSING", mapChangeDiffFile: "a.rs" } } : null)),
  /unknown run.*g\/MISSING/
);
assert.throws(
  () => fireDetailClick(sel => (sel === "[data-map-change-open-review-key]" ? { dataset: {} } : null)),
  /data-map-change-open-review-key/
);
assert.throws(
  () => fireDetailClick(sel => (sel === "[data-map-change-open-log-id]" ? { dataset: {} } : null)),
  /data-map-change-open-log-id/
);
"##;
    run_surface_script(harness);
}

#[test]
fn surface_helpers_propagate_errors_instead_of_silently_swallowing_them() {
    let harness = r##"
const assert = require("assert");

(async () => {
  const threadChildren = [];
  const elements = Object.create(null);
  const docListeners = new Map();
  let currentSelection = null;

  function makeNode(id, tag) {
    const node = {
      id,
      tagName: tag || "DIV",
      innerHTML: "",
      textContent: "",
      hidden: false,
      value: "",
      style: {},
      dataset: {},
      scrollHeight: 100,
      scrollTop: 100,
      clientHeight: 100,
      children: id === "conversation-thread" ? threadChildren : [],
      classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
      setAttribute() {},
      getAttribute() { return null; },
      appendChild(child) {
        this.children.push(child);
        return child;
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      addEventListener() {},
      contains(target) {
        let cur = target;
        while (cur) {
          if (cur === node) return true;
          cur = cur.parentNode || null;
        }
        return false;
      },
    };
    return node;
  }

  global.CSS = { escape(s) { return String(s); } };
  global.window = {
    innerHeight: 800,
    location: { pathname: "/", search: "", hash: "" },
    getSelection() { return currentSelection; },
    addEventListener() {},
  };
  global.document = {
    title: "",
    activeElement: null,
    body: makeNode("body", "BODY"),
    getElementById(id) {
      if (!elements[id]) elements[id] = makeNode(id, "DIV");
      return elements[id];
    },
    createElement(tag) {
      return makeNode("", tag.toUpperCase());
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
  };

  assert.throws(
    () => nodeInsideContainer({ parentNode: null }, {
      contains() { throw new Error("contains failed"); },
    }),
    /contains failed/
  );

  Object.defineProperty(globalThis, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        writeText() { throw new Error("sync clipboard failure"); },
      },
    },
  });
  bindEvents();
  const thread = document.getElementById("conversation-thread");
  const msgNode = makeNode("msg-1", "P");
  msgNode.parentNode = thread;
  const textNode = { nodeType: 3, parentNode: msgNode };
  currentSelection = {
    isCollapsed: false,
    anchorNode: textNode,
    focusNode: textNode,
    toString() { return "copy me"; },
  };
  const mouseupHandlers = docListeners.get("mouseup") || [];
  assert.ok(mouseupHandlers.length > 0);
  assert.throws(
    () => {
      for (const fn of mouseupHandlers) fn({ target: msgNode });
    },
    /sync clipboard failure/
  );

  assert.throws(() => storeSurfaceToken("tok"), /window\.sessionStorage/);
  assert.throws(() => readSurfaceToken(), /window\.sessionStorage/);
  assert.throws(() => clearSurfaceToken(), /window\.sessionStorage/);

  global.window.sessionStorage = {
    setItem() { throw new Error("storage set failed"); },
    getItem() { throw new Error("storage get failed"); },
    removeItem() { throw new Error("storage remove failed"); },
  };
  assert.throws(() => storeSurfaceToken("tok"), /storage set failed/);
  assert.throws(() => readSurfaceToken(), /storage get failed/);
  assert.throws(() => clearSurfaceToken(), /storage remove failed/);

  const throwingInput = {
    value: "hello",
    selectionStart: 5,
    selectionEnd: 5,
    setSelectionRange() { throw new Error("selection range failed"); },
  };
  assert.throws(() => insertAtCursor(throwingInput, " world"), /selection range failed/);
  assert.throws(() => setComposerSelection(throwingInput, 2), /selection range failed/);

  const queueEl = document.getElementById("queue");
  const restoredNote = {
    focus() {},
    setSelectionRange() { throw new Error("queue selection range failed"); },
  };
  queueEl.querySelector = (sel) => (sel.includes('data-preserve-id="note-1"') ? restoredNote : null);
  global.document.activeElement = {
    dataset: { preserveId: "note-1" },
    selectionStart: 3,
    selectionEnd: 3,
  };
  mode = "review";
  assert.throws(
    () => renderQueue({
      inProgress: [{ key: "g/R1", id: "R1", title: "Work", turns: 1, activity: "running", gate_running: false }],
      undecidedArrived: [],
      alreadyMergedArrived: [],
    }, true),
    /queue selection range failed/
  );

  const reqsEl = document.getElementById("requests");
  const restoredReqInput = {
    focus() {},
    setSelectionRange() { throw new Error("requests selection range failed"); },
  };
  reqsEl.querySelector = (sel) => (sel.includes('data-preserve-id="req-1"') ? restoredReqInput : null);
  global.document.activeElement = {
    dataset: { preserveId: "req-1" },
    selectionStart: 1,
    selectionEnd: 2,
  };
  liveRequests = [];
  requestsError = "request load error";
  activeRequestsExpanded = true;
  assert.throws(() => renderRequestsPanel(true), /requests selection range failed/);
  global.document.activeElement = null;

  class ThrowingEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.listeners = new Map();
    }
    addEventListener(name, fn) {
      this.listeners.set(name, fn);
    }
    close() {
      throw new Error("es close failed");
    }
  }
  global.EventSource = ThrowingEventSource;
  surfaceToken = "tok-1";
  pollingStopped = false;
  connectSessionStream();
  assert.throws(() => disconnectSessionStream(), /es close failed/);

  const es2 = connectSessionStream();
  assert.throws(() => es2.listeners.get("error")(), /es close failed/);
  delete global.EventSource;

  threadChildren.length = 0;
  fetchWithRetry = async () => ({
    ok: true,
    status: 200,
    async json() { throw new Error("bad events json"); },
  });
  await fetchSessionEventsOnce();
  assert.ok(
    threadChildren.some(c => c.textContent.includes("/api/session/events") && c.textContent.includes("bad events json")),
    "fetchSessionEventsOnce must surface JSON parse errors"
  );

  threadChildren.length = 0;
  fetchWithRetry = async () => { throw new Error("events network down"); };
  await fetchSessionEventsOnce();
  assert.ok(
    threadChildren.some(c => c.textContent.includes("/api/session/events") && c.textContent.includes("events network down")),
    "fetchSessionEventsOnce must surface fetch errors"
  );

  threadChildren.length = 0;
  fetchWithRetry = async () => ({
    ok: true,
    status: 200,
    async json() { throw new Error("bad session json"); },
  });
  await refreshSessionState();
  assert.ok(
    threadChildren.some(c => c.textContent.includes("/api/session") && c.textContent.includes("bad session json")),
    "refreshSessionState must surface JSON parse errors"
  );

  threadChildren.length = 0;
  fetchWithRetry = async () => { throw new Error("session network down"); };
  await refreshSessionState();
  assert.ok(
    threadChildren.some(c => c.textContent.includes("/api/session") && c.textContent.includes("session network down")),
    "refreshSessionState must surface fetch errors"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn top_bar_running_pill_replaces_wip_and_waiting_and_opens_runs_tab() {
    let html = load_surface_html();
    assert!(
        html.contains(
            r#"<button id="running-pill" class="metric metric-running nums" type="button" hidden><span class="running-dot" aria-hidden="true"></span><span class="metric-val"></span></button>"#
        ),
        "top bar must render conditional #running-pill button"
    );
    for removed in [
        r#"id="wip""#,
        r#"id="waiting""#,
        "WIP_CAP",
        "QUEUE_BOUND",
        "over-limit",
        "waitingGroupsCount",
    ] {
        assert!(
            !html.contains(removed),
            "obsolete gauge code {removed} must be removed from surface page"
        );
    }

    let script = format!(
        r##"
{0}
(async () => {{
  const listeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el._wiredListeners) {{
      el._wiredListeners = true;
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      }};
    }}
    return el;
  }};
  global.document.addEventListener = () => {{}};
  global.window = {{
    location: {{ pathname: "/", search: "", hash: "" }},
    addEventListener() {{}},
  }};
  global.fetch = async () => ({{
    ok: true,
    status: 200,
    async json() {{
      return {{ groups: [], units: [], edges: [], structures: [], notes: [], outside: [] }};
    }},
  }});

  const runsTabBtn = makeStubElement("tab-runs");
  runsTabBtn.dataset.mapTab = "runs";
  const mapTabBtn = makeStubElement("tab-map");
  mapTabBtn.dataset.mapTab = "map";
  const mapTabsEl = global.document.getElementById("map-tabs");
  mapTabsEl.querySelectorAll = (sel) => (sel === "[data-map-tab]" ? [runsTabBtn, mapTabBtn] : []);
  const systemViewBtn = makeStubElement("map-view-system");
  systemViewBtn.dataset.mapView = "system";
  const dataViewBtn = makeStubElement("map-view-data");
  dataViewBtn.dataset.mapView = "data";
  const mapViewSwitchEl = global.document.getElementById("map-view-switch");
  mapViewSwitchEl.querySelectorAll = (sel) => (sel === "[data-map-view]" ? [systemViewBtn, dataViewBtn] : []);

  bindEvents();

  const runningPill = global.document.getElementById("running-pill");
  const runningVal = runningPill.querySelector(".metric-val");

  liveRuns = {{ generated_at: 0, repo: "demo", running: [], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(runningPill.hidden, true, "#running-pill must be hidden when 0 runs are active");
  assert.strictEqual(runningVal.textContent, "", "#running-pill value must be empty when 0 runs are active");

  const run1 = {{
    key: "core/R1",
    id: "R1",
    repo: "demo",
    title: "Run 1",
    task: "First task",
    research: false,
    gate_running: false,
    turns: 1,
    activity: "Working",
    last_tool: "read",
    started_at: 1000,
  }};
  const run2 = {{
    key: "core/R2",
    id: "R2",
    repo: "demo",
    title: "Run 2",
    task: "Second task",
    research: false,
    gate_running: true,
    turns: 2,
    activity: "Checking",
    last_tool: "cargo test",
    started_at: 1005,
  }};

  liveRuns = {{ generated_at: 1, repo: "demo", running: [run1], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(runningPill.hidden, false, "#running-pill must be visible when 1 run is active");
  assert.strictEqual(runningVal.textContent, "1 running");

  liveRuns = {{ generated_at: 2, repo: "demo", running: [run1, run2], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(runningPill.hidden, false, "#running-pill must be visible when 2 runs are active");
  assert.strictEqual(runningVal.textContent, "2 running");

  setMapTab("system");
  assert.strictEqual(mapTab, "system");
  assert.strictEqual(global.document.getElementById("map").hidden, true);
  assert.strictEqual(global.document.getElementById("map-system").hidden, false);
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(runsTabBtn.getAttribute("aria-selected"), "false");
  assert.strictEqual(mapViewSwitchEl.hidden, false);
  assert.strictEqual(systemViewBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(dataViewBtn.getAttribute("aria-pressed"), "false");

  const pillClicks = listeners.get("running-pill:click") || [];
  assert.ok(pillClicks.length > 0, "#running-pill must have a click handler bound");
  for (const fn of pillClicks) fn({{}});

  assert.strictEqual(mapTab, "runs", "clicking #running-pill must switch map tab to runs");
  assert.strictEqual(global.document.getElementById("map").hidden, false, "Runs map view must be visible after click");
  assert.strictEqual(global.document.getElementById("map-system").hidden, true);
  assert.strictEqual(global.document.getElementById("map-data").hidden, true);
  assert.strictEqual(runsTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "false");
  assert.strictEqual(mapViewSwitchEl.hidden, true);

  openRunLogId = "R1";
  renderAll(true);
  assert.strictEqual(global.document.getElementById("map").hidden, true);
  for (const fn of pillClicks) fn({{}});
  assert.strictEqual(openRunLogId, null, "clicking #running-pill must close open run log drawer");
  assert.strictEqual(global.document.getElementById("map").hidden, false, "Runs map view must become visible after closing overlay");

  liveRuns = {{ generated_at: 3, repo: "demo", running: [], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(runningPill.hidden, true, "#running-pill must hide again once runs finish");
  assert.strictEqual(runningVal.textContent, "");

  stopAllPolling();
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn integrations_panel_renders_web_access_card_and_posts_toggle() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"surface-web-card\""),
        "surface page must include #surface-web-card container at top of Integrations drawer"
    );

    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      checked: false,
      disabled: false,
      hidden: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  function collectAll(root, pred, out = []) {
    if (!root) return out;
    if (pred(root)) out.push(root);
    for (const child of (root.children || [])) {
      collectAll(child, pred, out);
    }
    return out;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = true;
  getEl("integrations-backdrop").hidden = true;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };
  global.window = {
    addEventListener() {},
  };

  surfaceToken = "tok-web-toggle";
  let serverWebEnabled = true;
  const requests = [];

  global.fetch = async (url, opts) => {
    const method = (opts && opts.method) || "GET";
    const headers = (opts && opts.headers) || {};
    const body = opts && opts.body ? JSON.parse(opts.body) : null;
    requests.push({ url, method, headers, body });
    if (url === "/api/mcp/servers" && method === "GET") {
      return {
        ok: true,
        status: 200,
        async json() { return { servers: [], web_enabled: serverWebEnabled }; },
      };
    }
    if (url === "/api/surface/web" && method === "POST") {
      serverWebEnabled = Boolean(body && body.enabled);
      return {
        ok: true,
        status: 200,
        async json() { return { web_enabled: serverWebEnabled }; },
      };
    }
    throw new Error("unexpected fetch: " + method + " " + url);
  };

  await openMcpPanel();

  const webContainer = getEl("surface-web-card");
  const card = collectAll(webContainer, n => n.getAttribute("data-surface-web-card") === "true")[0];
  assert.ok(card, "Web access card must render inside #surface-web-card");

  const statusBefore = collectAll(card, n => n.getAttribute("data-surface-web-status") !== null)[0];
  assert.strictEqual(statusBefore.textContent, "Enabled");

  const descNode = collectAll(card, n => typeof n.textContent === "string" && n.textContent.includes("Built-in web_fetch & web_search for this surface"))[0];
  assert.ok(descNode, "Web access card must show description");

  const toggle = collectAll(card, n => n.getAttribute("data-surface-web-toggle") === "true")[0];
  assert.ok(toggle, "Web access card must include toggle checkbox");
  assert.strictEqual(toggle.checked, true);

  toggle.checked = false;
  await toggle.trigger("change");

  const disableReq = requests.find(r => r.url === "/api/surface/web" && r.method === "POST");
  assert.ok(disableReq, "toggling must POST to /api/surface/web");
  assert.strictEqual(disableReq.headers["X-Blyte-Token"], "tok-web-toggle");
  assert.deepStrictEqual(disableReq.body, { enabled: false });

  const statusAfter = collectAll(webContainer, n => n.getAttribute("data-surface-web-status") !== null)[0];
  assert.strictEqual(statusAfter.textContent, "Disabled");
  const toggleAfter = collectAll(webContainer, n => n.getAttribute("data-surface-web-toggle") === "true")[0];
  assert.strictEqual(toggleAfter.checked, false);

  toggleAfter.checked = true;
  await toggleAfter.trigger("change");

  const webPosts = requests.filter(r => r.url === "/api/surface/web" && r.method === "POST");
  assert.strictEqual(webPosts.length, 2);
  assert.deepStrictEqual(webPosts[1].body, { enabled: true });

  const statusReenabled = collectAll(webContainer, n => n.getAttribute("data-surface-web-status") !== null)[0];
  assert.strictEqual(statusReenabled.textContent, "Enabled");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn integrations_panel_renders_browser_access_card_and_posts_toggle() {
    let html = load_surface_html();
    let web_pos = html
        .find("id=\"surface-web-card\"")
        .expect("surface page must include #surface-web-card");
    let browser_pos = html
        .find("id=\"surface-browser-card\"")
        .expect("surface page must include #surface-browser-card");
    assert!(
        browser_pos > web_pos,
        "#surface-browser-card must appear below #surface-web-card in Integrations drawer"
    );

    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      textContent: "",
      value: "",
      checked: false,
      disabled: false,
      hidden: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      replaceChildren(...items) { this.children = items.slice(); },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  function collectAll(root, pred, out = []) {
    if (!root) return out;
    if (pred(root)) out.push(root);
    for (const child of (root.children || [])) {
      collectAll(child, pred, out);
    }
    return out;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("integrations-panel").hidden = true;
  getEl("integrations-backdrop").hidden = true;
  getEl("integrations-alert-dot").hidden = true;
  getEl("integrations-error").hidden = true;

  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };
  global.window = {
    addEventListener() {},
  };

  surfaceToken = "tok-browser-toggle";
  let serverBrowserEnabled = true;
  const requests = [];

  global.fetch = async (url, opts) => {
    const method = (opts && opts.method) || "GET";
    const headers = (opts && opts.headers) || {};
    const body = opts && opts.body ? JSON.parse(opts.body) : null;
    requests.push({ url, method, headers, body });
    if (url === "/api/mcp/servers" && method === "GET") {
      return {
        ok: true,
        status: 200,
        async json() { return { servers: [], web_enabled: true, browser_enabled: serverBrowserEnabled }; },
      };
    }
    if (url === "/api/surface/browser" && method === "POST") {
      serverBrowserEnabled = Boolean(body && body.enabled);
      return {
        ok: true,
        status: 200,
        async json() { return { browser_enabled: serverBrowserEnabled }; },
      };
    }
    throw new Error("unexpected fetch: " + method + " " + url);
  };

  await openMcpPanel();

  const browserContainer = getEl("surface-browser-card");
  const card = collectAll(browserContainer, n => n.getAttribute("data-surface-browser-card") === "true")[0];
  assert.ok(card, "Browser access card must render inside #surface-browser-card");

  const nameNode = collectAll(card, n => n.textContent === "Browser access")[0];
  assert.ok(nameNode, "Browser access card must render title");

  const statusBefore = collectAll(card, n => n.getAttribute("data-surface-browser-status") !== null)[0];
  assert.strictEqual(statusBefore.textContent, "Enabled");

  const toggle = collectAll(card, n => n.getAttribute("data-surface-browser-toggle") === "true")[0];
  assert.ok(toggle, "Browser access card must include toggle checkbox");
  assert.strictEqual(toggle.checked, true);

  toggle.checked = false;
  await toggle.trigger("change");

  const disableReq = requests.find(r => r.url === "/api/surface/browser" && r.method === "POST");
  assert.ok(disableReq, "toggling must POST to /api/surface/browser");
  assert.strictEqual(disableReq.headers["X-Blyte-Token"], "tok-browser-toggle");
  assert.deepStrictEqual(disableReq.body, { enabled: false });

  const statusAfter = collectAll(browserContainer, n => n.getAttribute("data-surface-browser-status") !== null)[0];
  assert.strictEqual(statusAfter.textContent, "Disabled");
  const toggleAfter = collectAll(browserContainer, n => n.getAttribute("data-surface-browser-toggle") === "true")[0];
  assert.strictEqual(toggleAfter.checked, false);

  toggleAfter.checked = true;
  await toggleAfter.trigger("change");

  const browserPosts = requests.filter(r => r.url === "/api/surface/browser" && r.method === "POST");
  assert.strictEqual(browserPosts.length, 2);
  assert.deepStrictEqual(browserPosts[1].body, { enabled: true });

  const statusReenabled = collectAll(browserContainer, n => n.getAttribute("data-surface-browser-status") !== null)[0];
  assert.strictEqual(statusReenabled.textContent, "Enabled");

  syncSurfaceBrowserState(false);
  const statusSynced = collectAll(browserContainer, n => n.getAttribute("data-surface-browser-status") !== null)[0];
  assert.strictEqual(statusSynced.textContent, "Disabled");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_stop_non_current_redirect_on_current_and_reload_all_stale() {
    let harness = r#"
(async () => {
  const assert = require("assert");

  function makeNode(tag) {
    const listeners = {};
    const attrs = {};
    let _textContent = "";
    const node = {
      tagName: String(tag || "DIV").toUpperCase(),
      type: "",
      className: "",
      innerHTML: "",
      value: "",
      disabled: false,
      hidden: false,
      style: {},
      dataset: {},
      children: [],
      attributes: attrs,
      get textContent() { return _textContent; },
      set textContent(v) {
        _textContent = String(v == null ? "" : v);
        if (_textContent === "") {
          this.children = [];
        }
      },
      classList: {
        _set: new Set(),
        add(c) { this._set.add(c); node.className = Array.from(this._set).join(" "); },
        remove(c) { this._set.delete(c); node.className = Array.from(this._set).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !this._set.has(c) : !!force;
          if (on) this._set.add(c); else this._set.delete(c);
          node.className = Array.from(this._set).join(" ");
          return on;
        },
        contains(c) { return this._set.has(c); },
      },
      appendChild(child) { this.children.push(child); return child; },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      addEventListener(ev, fn) { (listeners[ev] = listeners[ev] || []).push(fn); },
      async trigger(ev, eventObj) {
        const evt = Object.assign({
          preventDefault() {},
          stopPropagation() {},
          target: node,
        }, eventObj || {});
        for (const fn of (listeners[ev] || [])) {
          await fn(evt);
        }
        await new Promise(r => setTimeout(r, 0));
      },
      focus() {},
    };
    return node;
  }

  function collectAll(node, pred, out) {
    out = out || [];
    if (!node) return out;
    if (pred(node)) out.push(node);
    for (const c of (node.children || [])) collectAll(c, pred, out);
    return out;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  getEl("surface-stopped").hidden = true;
  getEl("lost-server").hidden = true;
  getEl("header-error").hidden = true;
  getEl("surface-switcher-list").hidden = false;

  global.document = {
    title: "",
    visibilityState: "visible",
    activeElement: null,
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeNode(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let navigatedHref = null;
  let reloadedCount = 0;
  global.window = {
    location: {
      origin: "http://127.0.0.1:4100",
      href: "http://127.0.0.1:4100/#token=tok-cur",
      reload() { reloadedCount += 1; },
      assign(u) { navigatedHref = u; },
    },
    addEventListener() {},
  };
  Object.defineProperty(global.window.location, "href", {
    get() { return navigatedHref || "http://127.0.0.1:4100/#token=tok-cur"; },
    set(v) { navigatedHref = v; },
    configurable: true,
  });

  let liveSurfaces = [
    {
      id: "s-cur",
      name: "alpha",
      root: "/tmp/alpha",
      branch: "main",
      doing: "editing",
      state: "idle",
      current: true,
      url: "http://127.0.0.1:4100/#token=tok-cur",
      error: null,
      version: "0.90.0",
      boot_id: "boot-cur-1",
      stale: false,
    },
    {
      id: "s-other",
      name: "beta",
      root: "/tmp/beta",
      branch: "feat/beta",
      doing: "idle",
      state: "idle",
      current: false,
      url: "http://127.0.0.1:4101/#token=tok-beta",
      error: null,
      version: "0.90.0",
      boot_id: "boot-beta-1",
      stale: false,
    },
  ];

  const requests = [];
  let reloadAllResponse = { reloaded: [], self_reloading: false, skipped: [], failed: [] };

  global.fetch = async (url, opts) => {
    opts = opts || {};
    const method = opts.method || "GET";
    const body = opts.body ? JSON.parse(opts.body) : null;
    requests.push({ url, method, headers: opts.headers || {}, body });

    if (url === "/api/surfaces" && method === "GET") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { surfaces: liveSurfaces, stopped: [], folders: [] };
        },
      };
    }
    if (url === "/api/surfaces/stop" && method === "POST") {
      liveSurfaces = liveSurfaces.filter(s => s.id !== body.id);
      return {
        ok: true,
        status: 200,
        async json() {
          return { stopped: true, id: body.id };
        },
      };
    }
    if (url === "/api/stop" && method === "POST") {
      return {
        ok: true,
        status: 202,
        async json() {
          return { stopping: true };
        },
      };
    }
    if (url === "/api/surfaces/reload-all" && method === "POST") {
      liveSurfaces = liveSurfaces.map(s => Object.assign({}, s, { stale: false }));
      return {
        ok: true,
        status: 200,
        async json() {
          return reloadAllResponse;
        },
      };
    }
    throw new Error("unexpected fetch: " + method + " " + url);
  };

  surfaceToken = "tok-cur";
  pollingStopped = false;
  surfaceSwitcherOpen = true;
  cachedRunningSurfaces = liveSurfaces.slice();
  const listEl = getEl("surface-switcher-list");

  renderSurfaceList(listEl, liveSurfaces, [], []);
  assert.strictEqual(
    collectAll(listEl, n => n.getAttribute("data-reload-all-stale") === "true").length,
    0,
    "Reload all stale button must be hidden when 0 surfaces are stale"
  );
  assert.strictEqual(
    buildCommandPaletteItems().some(i => i.title === "Reload all stale surfaces"),
    false,
    "Cmd+K must hide Reload all stale surfaces when 0 surfaces are stale"
  );

  const betaStopBtn = collectAll(listEl, n => n.getAttribute("data-stop-surface-id") === "s-other")[0];
  assert.ok(betaStopBtn, "switcher must render a Close button on non-current surfaces");
  assert.strictEqual(betaStopBtn.textContent, "Close");

  await betaStopBtn.trigger("click");
  assert.strictEqual(betaStopBtn.textContent, "Close this surface?");
  assert.strictEqual(requests.filter(r => r.url === "/api/surfaces/stop").length, 0);

  await betaStopBtn.trigger("click");
  const stopOtherReqs = requests.filter(r => r.url === "/api/surfaces/stop");
  assert.strictEqual(stopOtherReqs.length, 1);
  assert.deepStrictEqual(stopOtherReqs[0].body, { id: "s-other", force: false });
  assert.strictEqual(stopOtherReqs[0].headers["X-Blyte-Token"], "tok-cur");
  assert.strictEqual(getEl("surface-stopped").hidden, true, "stopping another surface must not stop current page");
  assert.strictEqual(navigatedHref, null, "stopping another surface must not navigate away");
  assert.strictEqual(
    collectAll(listEl, n => n.getAttribute("data-surface-id") === "s-other").length,
    0,
    "stopped peer surface must disappear from switcher after refresh"
  );

  liveSurfaces = [
    {
      id: "s-cur",
      name: "alpha",
      root: "/tmp/alpha",
      branch: "main",
      doing: "editing",
      state: "idle",
      current: true,
      url: "http://127.0.0.1:4100/#token=tok-cur",
      error: null,
      version: "0.90.0",
      boot_id: "boot-cur-1",
      stale: true,
    },
    {
      id: "s-gamma",
      name: "gamma",
      root: "/tmp/gamma",
      branch: "main",
      doing: "idle",
      state: "idle",
      current: false,
      url: "http://127.0.0.1:4102/#token=tok-gamma",
      error: null,
      version: "0.90.0",
      boot_id: "boot-gamma-1",
      stale: true,
    },
  ];
  cachedRunningSurfaces = liveSurfaces.slice();
  renderSurfaceList(listEl, liveSurfaces, [], []);

  const reloadAllBtn = collectAll(listEl, n => n.getAttribute("data-reload-all-stale") === "true")[0];
  assert.ok(reloadAllBtn, "Reload all stale button must render when stale surfaces exist");
  assert.strictEqual(reloadAllBtn.textContent, "Reload all stale (2)");

  const paletteItem = buildCommandPaletteItems().find(i => i.title === "Reload all stale surfaces");
  assert.ok(paletteItem, "Cmd+K must include Reload all stale surfaces when cached surfaces are stale");
  assert.strictEqual(paletteItem.badge, "2");

  reloadAllResponse = {
    reloaded: [{ id: "s-gamma", name: "gamma" }],
    self_reloading: false,
    skipped: [],
    failed: [],
  };
  await reloadAllBtn.trigger("click");
  const reloadAllReqs = requests.filter(r => r.url === "/api/surfaces/reload-all");
  assert.strictEqual(reloadAllReqs.length, 1);
  assert.strictEqual(reloadAllReqs[0].headers["X-Blyte-Token"], "tok-cur");
  assert.strictEqual(
    collectAll(listEl, n => n.getAttribute("data-reload-all-stale") === "true").length,
    0,
    "Reload all stale button must disappear once refreshed surfaces are no longer stale"
  );

  const curStopBtnWithPeer = collectAll(listEl, n => n.getAttribute("data-stop-surface-id") === "s-cur")[0];
  assert.ok(curStopBtnWithPeer);
  await curStopBtnWithPeer.trigger("click");
  await curStopBtnWithPeer.trigger("click");
  assert.strictEqual(
    navigatedHref,
    "http://127.0.0.1:4102/#token=tok-gamma",
    "stopping current surface when another live surface exists must redirect to it"
  );
  assert.strictEqual(getEl("surface-stopped").hidden, true);

  navigatedHref = null;
  pollingStopped = false;
  surfaceSwitcherOpen = true;
  const soloSurfaces = [
    {
      id: "s-cur",
      name: "alpha",
      root: "/tmp/alpha",
      branch: "main",
      doing: "editing",
      state: "idle",
      current: true,
      url: "http://127.0.0.1:4100/#token=tok-cur",
      error: null,
      version: "0.90.0",
      boot_id: "boot-cur-1",
      stale: false,
    },
  ];
  cachedRunningSurfaces = soloSurfaces.slice();
  renderSurfaceList(listEl, soloSurfaces, [], []);
  const soloStopBtn = collectAll(listEl, n => n.getAttribute("data-stop-surface-id") === "s-cur")[0];
  assert.ok(soloStopBtn);
  await soloStopBtn.trigger("click");
  await soloStopBtn.trigger("click");
  assert.strictEqual(navigatedHref, null, "stopping last running surface must not redirect");
  assert.strictEqual(getEl("surface-stopped").hidden, false, "stopping last running surface must show #surface-stopped");
  assert.strictEqual(
    getEl("surface-stopped").textContent,
    "This surface has stopped. Resume it with: blyte --resume alpha"
  );
  assert.strictEqual(reloadedCount, 0);

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"#;
    run_surface_script(harness);
}

#[test]
fn yolo_toggle_two_click_confirm_one_click_disable_and_command_palette() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"yolo-toggle\""),
        "surface page must include #yolo-toggle button"
    );
    assert!(
        html.contains("/api/surface/yolo"),
        "surface page must call /api/surface/yolo"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  const docListeners = new Map();
  const elements = new Map();

  function makeEl(id, tag) {
    const attrs = new Map();
    const listeners = new Map();
    const el = {
      id,
      tagName: String(tag || "BUTTON").toUpperCase(),
      textContent: "",
      innerHTML: "",
      value: "",
      disabled: false,
      hidden: false,
      className: "",
      dataset: {},
      style: {},
      classList: {
        add() {},
        remove() {},
        contains() { return false; },
        toggle() {},
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      contains(target) { return target === el; },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, evt) {
        const event = Object.assign({
          target: el,
          stopPropagation() {},
          preventDefault() {},
        }, evt || {});
        for (const fn of listeners.get(type) || []) fn(event);
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return el;
  }

  function getEl(id) {
    if (!elements.has(id)) elements.set(id, makeEl(id, "DIV"));
    return elements.get(id);
  }

  const yoloBtn = makeEl("yolo-toggle", "BUTTON");
  yoloBtn.textContent = "YOLO";
  yoloBtn.setAttribute("data-yolo", "off");
  yoloBtn.setAttribute("aria-pressed", "false");
  elements.set("yolo-toggle", yoloBtn);

  global.document = {
    title: "blyte",
    visibilityState: "visible",
    getElementById: getEl,
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
  };
  global.window = {
    location: { hash: "#token=tok-yolo", href: "http://127.0.0.1:4100/#token=tok-yolo", origin: "http://127.0.0.1:4100" },
    addEventListener() {},
  };

  function dispatchDoc(type, evt) {
    for (const fn of docListeners.get(type) || []) fn(evt || {});
  }

  const fetchCalls = [];
  global.fetch = async (url, init) => {
    const method = (init && init.method) || "GET";
    const headers = (init && init.headers) || {};
    const body = init && init.body ? JSON.parse(init.body) : null;
    fetchCalls.push({ url, method, headers, body });
    if (url === "/api/surface/yolo" && method === "POST") {
      return {
        ok: true,
        status: 200,
        async json() { return { yolo: Boolean(body && body.enabled) }; },
      };
    }
    return {
      ok: true,
      status: 200,
      async json() { return {}; },
    };
  };

  surfaceToken = "tok-yolo";
  bindYoloToggleEvents();

  applySessionState({
    session_id: "sess-yolo",
    repo: "blyte",
    model: "gemini-4-neon",
    started_at: 1700000000,
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
    yolo: false,
  }, true);

  assert.strictEqual(yoloBtn.textContent, "YOLO");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo"), "off");
  assert.strictEqual(yoloBtn.getAttribute("aria-pressed"), "false");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo-confirm"), null);

  yoloBtn.dispatch("click");
  assert.strictEqual(fetchCalls.length, 0, "first click must only arm confirmation without POSTing");
  assert.strictEqual(yoloBtn.textContent, "Enable YOLO?");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo"), "off");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo-confirm"), "1");

  dispatchDoc("keydown", { key: "Escape" });
  assert.strictEqual(yoloBtn.textContent, "YOLO");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo-confirm"), null);

  yoloBtn.dispatch("click");
  assert.strictEqual(yoloBtn.textContent, "Enable YOLO?");
  dispatchDoc("click", { target: getEl("other-element") });
  assert.strictEqual(yoloBtn.textContent, "YOLO");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo-confirm"), null);

  yoloBtn.dispatch("click");
  assert.strictEqual(yoloBtn.textContent, "Enable YOLO?");
  yoloBtn.dispatch("click");
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();

  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(fetchCalls[0].url, "/api/surface/yolo");
  assert.strictEqual(fetchCalls[0].method, "POST");
  assert.strictEqual(fetchCalls[0].headers["X-Blyte-Token"], "tok-yolo");
  assert.deepStrictEqual(fetchCalls[0].body, { enabled: true });
  assert.strictEqual(yoloBtn.textContent, "YOLO ON");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo"), "on");
  assert.strictEqual(yoloBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo-confirm"), null);

  const onPalette = buildCommandPaletteItems();
  const disableCmd = onPalette.find(item => item.id === "action-toggle-yolo");
  assert.ok(disableCmd, "Cmd+K palette must include action-toggle-yolo");
  assert.strictEqual(disableCmd.title, "Disable YOLO mode");

  yoloBtn.dispatch("click");
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();

  assert.strictEqual(fetchCalls.length, 2, "disabling YOLO must take only one click");
  assert.deepStrictEqual(fetchCalls[1].body, { enabled: false });
  assert.strictEqual(yoloBtn.textContent, "YOLO");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo"), "off");
  assert.strictEqual(yoloBtn.getAttribute("aria-pressed"), "false");

  const offPalette = buildCommandPaletteItems();
  const enableCmd = offPalette.find(item => item.id === "action-toggle-yolo");
  assert.ok(enableCmd, "Cmd+K palette must include action-toggle-yolo when off");
  assert.strictEqual(enableCmd.title, "Enable YOLO mode");
  enableCmd.run();
  await Promise.resolve();
  await Promise.resolve();
  await Promise.resolve();

  assert.strictEqual(fetchCalls.length, 3);
  assert.deepStrictEqual(fetchCalls[2].body, { enabled: true });
  assert.strictEqual(yoloBtn.textContent, "YOLO ON");
  assert.strictEqual(yoloBtn.getAttribute("data-yolo"), "on");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn shell_quiet_mode_and_busy_queue_interrupt_flow() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  const els = new Map();
  function makeEl(id, extra) {
    const classes = new Set();
    const el = Object.assign({
      id,
      value: "",
      placeholder: "",
      hidden: false,
      disabled: false,
      textContent: "",
      innerHTML: "",
      style: {},
      children: [],
      scrollTop: 0,
      scrollHeight: 0,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
          } else if (force) {
            classes.add(c);
          } else {
            classes.delete(c);
          }
          return classes.has(c);
        },
        contains(c) { return classes.has(c); },
      },
      appendChild(child) {
        child.parentNode = this;
        this.children.push(child);
        return child;
      },
      removeChild(child) {
        const idx = this.children.indexOf(child);
        if (idx !== -1) this.children.splice(idx, 1);
      },
      insertAdjacentHTML(_pos, html) {
        const node = {
          innerHTML: html,
          textContent: html,
          parentNode: this,
          remove() {
            const idx = el.children.indexOf(node);
            if (idx !== -1) el.children.splice(idx, 1);
          },
        };
        this.children.push(node);
      },
      querySelector(sel) {
        if (sel === ".composer-shell-badge") return this._badgeEl || null;
        if (sel === ".composer-shell-note") return this._noteEl || null;
        return null;
      },
      querySelectorAll() { return []; },
      focus() {},
      setSelectionRange() {},
    }, extra || {});
    els.set(id, el);
    return el;
  }

  const badgeEl = makeEl("shell-badge-node", { textContent: "$ shell" });
  const noteEl = makeEl("shell-note-node", { textContent: "" });
  const indicator = makeEl("composer-shell-indicator", {
    hidden: true,
    _badgeEl: badgeEl,
    _noteEl: noteEl,
  });
  const form = makeEl("conversation-form");
  const input = makeEl("conversation-input");
  const sendBtn = makeEl("conversation-send");
  const errEl = makeEl("composer-error", { hidden: true });
  const thread = makeEl("conversation-thread");

  global.window = {
    innerHeight: 800,
    addEventListener() {},
  };
  global.document = {
    getElementById(id) { return els.get(id) || null; },
    createElement() {
      const wrap = {
        _html: "",
        firstElementChild: null,
        children: [],
      };
      Object.defineProperty(wrap, "innerHTML", {
        get() { return wrap._html; },
        set(val) {
          wrap._html = String(val);
          const child = {
            innerHTML: wrap._html,
            parentNode: null,
            remove() {
              if (this.parentNode && typeof this.parentNode.removeChild === "function") {
                this.parentNode.removeChild(this);
              }
            },
            querySelector() { return null; },
          };
          wrap.firstElementChild = child;
          wrap.children = [child];
        },
      });
      return wrap;
    },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  surfaceToken = "tok-quiet-queue";
  sessionBusy = false;

  assert.strictEqual(isShellModeValue("!! git status"), true);
  assert.strictEqual(isQuietShellModeValue("!! git status"), true);
  assert.strictEqual(isQuietShellModeValue("! git status"), false);
  assert.strictEqual(parseShellCommand("!!   git status  "), "git status");
  assert.strictEqual(parseShellCommand("! git status"), "git status");

  input.value = "!! git status";
  updateComposerMode();
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(indicator.classList.contains("shell-quiet"), true);
  assert.strictEqual(form.classList.contains("shell-quiet"), true);
  assert.strictEqual(badgeEl.textContent, "Shell (quiet)");
  assert.strictEqual(sendBtn.textContent, "Run");

  const calls = [];
  let nextStatus = 200;
  let nextBody = null;
  global.fetch = async (url, opts) => {
    calls.push({ url, body: JSON.parse(opts.body) });
    const status = nextStatus;
    const body = nextBody;
    return {
      ok: status >= 200 && status < 300,
      status,
      async json() { return body; },
    };
  };

  nextStatus = 200;
  nextBody = {
    seq: 11,
    command: "git status",
    exit_code: 0,
    output: "clean\n",
    truncated: false,
    timed_out: false,
    duration_ms: 8,
  };
  await submitMessage();
  assert.strictEqual(calls.length, 1);
  assert.strictEqual(calls[0].url, "/api/shell");
  assert.deepStrictEqual(calls[0].body, { command: "git status", quiet: true });
  assert.strictEqual(errEl.textContent, "");

  input.value = "! git status";
  updateComposerMode();
  assert.strictEqual(indicator.classList.contains("shell-quiet"), false);
  assert.strictEqual(badgeEl.textContent, "$ shell");
  nextStatus = 200;
  nextBody = {
    seq: 12,
    command: "git status",
    exit_code: 0,
    output: "clean\n",
    truncated: false,
    timed_out: false,
    duration_ms: 9,
  };
  await submitMessage();
  assert.strictEqual(calls.length, 2);
  assert.deepStrictEqual(calls[1].body, { command: "git status", quiet: false });

  input.value = "!!   ";
  await submitMessage();
  assert.strictEqual(calls.length, 2, "blank !! must not call /api/shell");
  assert.strictEqual(errEl.textContent, "Enter a shell command after !!");

  sessionBusy = true;
  populateComposerShellCommand("cargo test");
  assert.strictEqual(input.value, "! cargo test");
  assert.strictEqual(sendBtn.disabled, false);
  assert.strictEqual(sendBtn.textContent, "Queue");

  nextStatus = 202;
  nextBody = { queued: true, command: "cargo test", quiet: false };
  await submitMessage();
  assert.strictEqual(calls.length, 3);
  assert.deepStrictEqual(calls[2].body, { command: "cargo test", quiet: false });
  assert.strictEqual(errEl.textContent, "");
  assert.strictEqual(thread.children.length, 1);
  assert.ok(thread.children[0].innerHTML.includes("shell-queued"));
  assert.ok(thread.children[0].innerHTML.includes("cargo test"));

  input.value = "!! ls -la";
  updateComposerMode();
  assert.strictEqual(badgeEl.textContent, "Shell (quiet)");
  assert.strictEqual(sendBtn.textContent, "Queue");
  nextStatus = 202;
  nextBody = { queued: true, command: "ls -la", quiet: true };
  await submitMessage();
  assert.strictEqual(calls.length, 4);
  assert.deepStrictEqual(calls[3].body, { command: "ls -la", quiet: true });
  assert.strictEqual(thread.children.length, 2);
  assert.ok(thread.children[1].innerHTML.includes("shell-exit-quiet"));

  removeQueuedShellCard("cargo test");
  assert.strictEqual(thread.children.length, 1);
  removeQueuedShellCard("ls -la");
  assert.strictEqual(thread.children.length, 0);

  input.value = "!! echo urgent";
  nextStatus = 200;
  nextBody = {
    seq: 13,
    command: "echo urgent",
    exit_code: 0,
    output: "urgent\n",
    truncated: false,
    timed_out: false,
    duration_ms: 4,
  };
  await submitMessage({ interrupt: true });
  assert.strictEqual(calls.length, 5);
  assert.deepStrictEqual(calls[4].body, {
    command: "echo urgent",
    quiet: true,
    interrupt: true,
  });
  assert.strictEqual(errEl.textContent, "");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn review_cards_render_before_in_progress_and_already_in_main() {
    let script = format!(
        r##"
{0}
(async () => {{
  liveRuns = {{
    generated_at: 1020,
    repo: "demo",
    running: [{{
      key: "core/WIP1",
      id: "WIP1",
      repo: "demo",
      title: "Active background run",
      task: "Still running",
      research: false,
      gate_running: false,
      turns: 3,
      activity: "Editing",
      last_tool: "edit",
      started_at: 1000,
    }}],
    runs: [
      makeRun("REV1", {{ title: "Actionable review card", card: "clean", combined: false, verdict: null, hold: null }}),
      makeRun("MRG1", {{ title: "Already merged card", card: "clean", combined: false, verdict: null, hold: null, already_merged: "abc1234" }}),
    ],
    skipped: [],
  }};
  switchMode("review", null);
  const queueHtml = document.getElementById("queue").innerHTML;
  const reviewIdx = queueHtml.indexOf('data-run-key="REV1"');
  const runningIdx = queueHtml.indexOf("running-section");
  const mergedIdx = queueHtml.indexOf("already-merged-section");
  assert.ok(reviewIdx >= 0, "queue must render actionable review card");
  assert.ok(runningIdx >= 0, "queue must render in-progress section");
  assert.ok(mergedIdx >= 0, "queue must render already-in-main section");
  assert.ok(
    reviewIdx < runningIdx,
    "actionable Review/Accept cards must render above In progress"
  );
  assert.ok(
    runningIdx < mergedIdx,
    "In progress must render above Already in main"
  );
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn review_tab_attention_highlight_and_clean_top_bar_chrome() {
    let html = load_surface_html();
    assert!(
        !html.contains(r#"id="review-pill""#),
        "duplicate #review-pill must be removed from top bar"
    );
    assert!(
        !html.contains(r#"id="surface-waiting-alert""#),
        "duplicate #surface-waiting-alert must be removed from top bar"
    );
    assert!(
        !html.contains(".metric-review {"),
        "removed #review-pill CSS must not remain"
    );
    for removed in [
        "logEntries",
        "countOpenRequests",
        r#"id="mcp-add-oauth-fields""#,
        r#"id="mcp-add-submit""#,
        "integrations-btn-label",
        "activity-thread",
    ] {
        assert!(
            !html.contains(removed),
            "dead web UI symbol {removed} must be removed from surface page"
        );
    }

    let bar_row_start = html.find(".bar-row {").expect(".bar-row rule must exist");
    let bar_row_end = html[bar_row_start..]
        .find('}')
        .expect(".bar-row must close");
    let bar_row_rule = &html[bar_row_start..=bar_row_start + bar_row_end];
    assert!(
        bar_row_rule.contains("flex-wrap: nowrap;"),
        ".bar-row must stay single-row:\n{bar_row_rule}"
    );

    let bar_group_start = html
        .find(".bar-group {")
        .expect(".bar-group rule must exist");
    let bar_group_end = html[bar_group_start..]
        .find('}')
        .expect(".bar-group must close");
    let bar_group_rule = &html[bar_group_start..=bar_group_start + bar_group_end];
    assert!(
        bar_group_rule.contains("flex-wrap: nowrap;") && bar_group_rule.contains("min-width: 0;"),
        ".bar-group must prevent wrapping and allow truncation:\n{bar_group_rule}"
    );

    let branch_start = html
        .find(".surface-branch {")
        .expect(".surface-branch rule must exist");
    let branch_end = html[branch_start..]
        .find('}')
        .expect(".surface-branch must close");
    let branch_rule = &html[branch_start..=branch_start + branch_end];
    assert!(
        branch_rule.contains("border: none;") && branch_rule.contains("background: transparent;"),
        ".surface-branch must be plain subtle monospace text without a box:\n{branch_rule}"
    );

    let mode_btn_start = html.find(".mode-btn {").expect(".mode-btn rule must exist");
    let mode_btn_end = html[mode_btn_start..]
        .find('}')
        .expect(".mode-btn must close");
    let mode_btn_rule = &html[mode_btn_start..=mode_btn_start + mode_btn_end];
    assert!(
        mode_btn_rule.contains("border: none;")
            && mode_btn_rule.contains("background: transparent;")
            && mode_btn_rule.contains("border-bottom: 2px solid transparent;"),
        ".mode-btn must use clean underline tab styling:\n{mode_btn_rule}"
    );

    let active_mode_start = html
        .find(".mode-btn.active {")
        .expect(".mode-btn.active rule must exist");
    let active_mode_end = html[active_mode_start..]
        .find('}')
        .expect(".mode-btn.active must close");
    let active_mode_rule = &html[active_mode_start..=active_mode_start + active_mode_end];
    assert!(
        active_mode_rule.contains("background: transparent;")
            && active_mode_rule.contains("border-bottom-color: var(--brand-rust);"),
        ".mode-btn.active must render rust underline without box background:\n{active_mode_rule}"
    );

    let pending_review_start = html
        .find(".mode-btn.has-pending-review {")
        .expect(".mode-btn.has-pending-review rule must exist");
    let pending_review_end = html[pending_review_start..]
        .find('}')
        .expect(".mode-btn.has-pending-review must close");
    let pending_review_rule =
        &html[pending_review_start..=pending_review_start + pending_review_end];
    assert!(
        pending_review_rule.contains("background: transparent;"),
        ".mode-btn.has-pending-review must not render a bright yellow box:\n{pending_review_rule}"
    );

    let script = format!(
        r##"
{0}
(async () => {{
  const listeners = new Map();
  const origGetEl = global.document.getElementById;
  global.document.getElementById = (id) => {{
    const el = origGetEl(id);
    if (!el._wiredListeners) {{
      el._wiredListeners = true;
      el.addEventListener = (type, fn) => {{
        const key = id + ":" + type;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      }};
    }}
    return el;
  }};
  global.document.addEventListener = () => {{}};
  global.window = {{
    location: {{ pathname: "/", search: "", hash: "" }},
    addEventListener() {{}},
  }};

  bindEvents();

  const reviewTab = global.document.getElementById("mode-review");
  const reviewWrapEl = global.document.getElementById("review-wrap");

  liveRuns = {{ generated_at: 0, repo: "demo", running: [], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(reviewTab.textContent, "Review (0)");
  assert.strictEqual(reviewTab.classList.contains("has-pending-review"), false, "Review tab must not have attention class when count is 0");

  const run1 = makeRun("R1");
  const run2 = makeRun("R2");

  liveRuns = {{ generated_at: 1, repo: "demo", running: [], runs: [run1], skipped: [] }};
  renderAll(true);
  assert.strictEqual(reviewTab.textContent, "Review (1)");
  assert.strictEqual(reviewTab.classList.contains("has-pending-review"), true, "Review tab must have attention class when count > 0");

  liveRuns = {{ generated_at: 2, repo: "demo", running: [], runs: [run1, run2], skipped: [] }};
  renderAll(true);
  assert.strictEqual(reviewTab.textContent, "Review (2)");
  assert.strictEqual(reviewTab.classList.contains("has-pending-review"), true, "Review tab must keep attention class when count is 2");

  switchMode("design", null);
  assert.strictEqual(mode, "design");

  const tabClicks = listeners.get("mode-review:click") || [];
  assert.ok(tabClicks.length > 0, "#mode-review must have a click handler bound");
  for (const fn of tabClicks) fn({{}});

  assert.strictEqual(mode, "review", "clicking #mode-review must switch to the Review tab");
  assert.strictEqual(reviewTab.getAttribute("aria-selected"), "true");
  assert.strictEqual(reviewWrapEl.hidden, false);
  assert.strictEqual(global.document.getElementById("conversation").hidden, true);

  liveRuns = {{ generated_at: 3, repo: "demo", running: [], runs: [], skipped: [] }};
  renderAll(true);
  assert.strictEqual(reviewTab.textContent, "Review (0)");
  assert.strictEqual(reviewTab.classList.contains("has-pending-review"), false, "Review tab must clear attention class when count drops to 0");

  stopAllPolling();
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##,
        review_queue_test_prelude()
    );
    run_surface_script(&script);
}

#[test]
fn topbar_reload_all_button_visibility_and_reload_flow() {
    let html = load_surface_html();
    let reload_idx = html
        .find(r#"id="surface-reload""#)
        .expect("surface page must include #surface-reload");
    let topbar_btn_markup = r#"<button id="reload-all-topbar-btn" class="btn btn-warn reload-all-topbar-btn" type="button" hidden></button>"#;
    let topbar_idx = html
        .find(topbar_btn_markup)
        .expect("surface page must include #reload-all-topbar-btn");
    assert!(
        topbar_idx > reload_idx && topbar_idx - reload_idx < 200,
        "#reload-all-topbar-btn must be placed next to #surface-reload in the top bar"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  const elements = new Map();
  const docListeners = new Map();

  function makeEl(id, tag) {
    const attrs = new Map();
    const listeners = new Map();
    const classes = new Set();
    const el = {
      id,
      tagName: String(tag || "DIV").toUpperCase(),
      textContent: "",
      innerHTML: "",
      value: "",
      disabled: false,
      hidden: id === "reload-all-topbar-btn" || id === "surface-reload" || id === "header-error",
      className: "",
      dataset: {},
      style: {},
      children: [],
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
          } else if (force) {
            classes.add(c);
          } else {
            classes.delete(c);
          }
          return classes.has(c);
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      contains(target) { return target === el; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      focus() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        const event = Object.assign({
          target: el,
          preventDefault() {},
          stopPropagation() {},
        }, evt || {});
        const fns = listeners.get(type) || [];
        for (const fn of fns) {
          await fn(event);
        }
      },
    };
    return el;
  }

  function getEl(id) {
    if (!elements.has(id)) {
      elements.set(id, makeEl(id, id.includes("btn") ? "BUTTON" : "DIV"));
    }
    return elements.get(id);
  }

  global.document = {
    visibilityState: "visible",
    hidden: false,
    activeElement: null,
    getElementById: getEl,
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    createElement(tag) { return makeEl("", tag); },
  };
  global.window = {
    location: { pathname: "/", search: "", hash: "#token=tok-top", reload() {} },
    addEventListener() {},
  };

  function makeSurface(id, name, current, stale) {
    return {
      id,
      name,
      root: "/tmp/" + name,
      branch: "main",
      doing: "idle",
      state: "idle",
      current,
      url: "http://127.0.0.1:4100/#token=tok-" + name,
      error: null,
      version: "0.90.0",
      boot_id: "boot-" + id,
      stale,
    };
  }

  let liveSurfaces = [
    makeSurface("s-1", "alpha", true, false),
    makeSurface("s-2", "beta", false, false),
  ];
  const requests = [];
  let reloadHandler = null;

  global.fetch = async (url, opts) => {
    const req = {
      url,
      method: (opts && opts.method) || "GET",
      headers: (opts && opts.headers) || {},
      body: opts && opts.body ? JSON.parse(opts.body) : null,
    };
    requests.push(req);
    if (url === "/api/surfaces") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { surfaces: liveSurfaces, stopped: [], folders: [] };
        },
      };
    }
    if (url === "/api/surfaces/reload-all") {
      return reloadHandler(req);
    }
    throw new Error("unexpected fetch: " + url);
  };

  surfaceToken = "tok-top";
  pollingStopped = false;
  bindEvents();

  const topbarBtn = getEl("reload-all-topbar-btn");
  const headerErr = getEl("header-error");

  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(topbarBtn.hidden, true, "#reload-all-topbar-btn must be hidden when 0 surfaces are stale");

  liveSurfaces = [
    makeSurface("s-1", "alpha", true, true),
    makeSurface("s-2", "beta", false, false),
  ];
  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(topbarBtn.hidden, true, "#reload-all-topbar-btn must be hidden when only 1 surface is stale");

  liveSurfaces = [
    makeSurface("s-1", "alpha", true, true),
    makeSurface("s-2", "beta", false, true),
    makeSurface("s-3", "gamma", false, true),
  ];
  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(topbarBtn.hidden, false, "#reload-all-topbar-btn must be visible when 3 surfaces are stale");
  assert.strictEqual(topbarBtn.disabled, false);
  assert.strictEqual(topbarBtn.textContent, "Reload all (3)");

  let resolveReload;
  reloadHandler = () => new Promise(resolve => { resolveReload = resolve; });
  const clickPromise = topbarBtn.trigger("click");
  await Promise.resolve();
  assert.strictEqual(topbarBtn.disabled, true, "#reload-all-topbar-btn must disable while reload-all is in flight");
  assert.strictEqual(topbarBtn.textContent, "Reloading...");

  resolveReload({
    ok: false,
    status: 500,
    async text() { return JSON.stringify({ error: "reload daemon unavailable" }); },
    async json() { return { error: "reload daemon unavailable" }; },
  });
  await clickPromise;
  assert.strictEqual(topbarBtn.disabled, false, "#reload-all-topbar-btn must re-enable after error");
  assert.strictEqual(topbarBtn.textContent, "Reload all (3)");
  assert.ok(headerErr.textContent.includes("reload daemon unavailable"), "reload-all error must surface cleanly");

  reloadHandler = async () => {
    liveSurfaces = [
      makeSurface("s-1", "alpha", true, false),
      makeSurface("s-2", "beta", false, false),
      makeSurface("s-3", "gamma", false, false),
    ];
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          reloaded: [{ id: "s-2", name: "beta" }, { id: "s-3", name: "gamma" }],
          self_reloading: false,
          skipped: [],
          failed: [],
        };
      },
    };
  };
  await topbarBtn.trigger("click");
  const reloadReqs = requests.filter(r => r.url === "/api/surfaces/reload-all");
  assert.strictEqual(reloadReqs.length, 2);
  assert.strictEqual(reloadReqs[1].method, "POST");
  assert.strictEqual(reloadReqs[1].headers["X-Blyte-Token"], "tok-top");
  assert.strictEqual(topbarBtn.hidden, true, "#reload-all-topbar-btn must hide once stale surfaces drop below 2");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn chat_transcript_search_shortcuts_palette_cycling_and_clear() {
    let html = load_surface_html();
    for needle in [
        r#"id="chat-search-bar""#,
        r#"id="chat-search-input""#,
        r#"type="search""#,
        r#"placeholder="Search conversation...""#,
        r#"aria-label="Search conversation""#,
        r#"id="chat-search-count""#,
        r#"id="chat-search-prev""#,
        r#"id="chat-search-next""#,
        r#"id="chat-search-close""#,
    ] {
        assert!(
            html.contains(needle),
            "surface page must include {needle} for in-chat search"
        );
    }

    let harness = r##"
const assert = require("assert");

(async () => {
  const elements = new Map();
  const docListeners = new Map();

  function makeEl(id, tag, extra) {
    const attrs = new Map();
    const listeners = new Map();
    const classes = new Set((extra && extra.classes) || []);
    const el = Object.assign({
      id,
      tagName: String(tag || "DIV").toUpperCase(),
      textContent: "",
      innerHTML: "",
      value: "",
      disabled: false,
      hidden: id === "chat-search-bar" || id === "palette-backdrop" || id === "command-palette",
      className: Array.from(classes).join(" "),
      dataset: {},
      style: {},
      children: [],
      scrollCalls: [],
      selected: false,
      classList: {
        add(c) { classes.add(c); el.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); el.className = Array.from(classes).join(" "); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
          } else if (force) {
            classes.add(c);
          } else {
            classes.delete(c);
          }
          el.className = Array.from(classes).join(" ");
          return classes.has(c);
        },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      contains(target) { return target === el; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      scrollIntoView(opts) { el.scrollCalls.push(opts || {}); },
      focus() { global.document.activeElement = el; },
      select() { el.selected = true; },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      trigger(type, evt) {
        const event = Object.assign({
          target: el,
          preventDefault() { this.defaultPrevented = true; },
          stopPropagation() {},
          defaultPrevented: false,
        }, evt || {});
        const fns = listeners.get(type) || [];
        for (const fn of fns) fn(event);
        return event;
      },
    }, extra || {});
    delete el.classes;
    return el;
  }

  function getEl(id) {
    if (!elements.has(id)) {
      const tag = id.includes("input") ? "INPUT" : id.includes("btn") || id.includes("prev") || id.includes("next") || id.includes("close") ? "BUTTON" : "DIV";
      elements.set(id, makeEl(id, tag));
    }
    return elements.get(id);
  }

  global.document = {
    visibilityState: "visible",
    hidden: false,
    activeElement: null,
    getElementById: getEl,
    querySelectorAll() { return []; },
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, []);
      docListeners.get(type).push(fn);
    },
    createElement(tag) { return makeEl("", tag); },
  };
  global.window = {
    location: { pathname: "/", search: "", hash: "" },
    addEventListener() {},
  };
  global.navigator = { platform: "MacIntel", userAgent: "Macintosh" };

  function dispatchDocKeydown(evt) {
    const event = Object.assign({
      key: "",
      code: "",
      metaKey: false,
      ctrlKey: false,
      shiftKey: false,
      altKey: false,
      target: global.document.activeElement || getEl("conversation-input"),
      preventDefault() { this.defaultPrevented = true; },
      defaultPrevented: false,
    }, evt || {});
    const fns = docListeners.get("keydown") || [];
    for (const fn of fns) fn(event);
    return event;
  }

  const thread = getEl("conversation-thread");
  const entry1 = makeEl("e1", "DIV", {
    classes: ["entry", "msg-line", "user"],
    textContent: "Can you fix the Auth Token bug?",
    innerHTML: '<div class="msg-meta">you</div><div>Can you fix the Auth Token bug?</div>',
  });
  const entry2 = makeEl("e2", "DIV", {
    classes: ["entry", "msg-line", "assistant"],
    textContent: "Looking into the config parser now.",
    innerHTML: "<div>Looking into the config parser now.</div>",
  });
  const entry3 = makeEl("e3", "DIV", {
    classes: ["entry", "msg-line", "assistant"],
    textContent: "Found an expired auth token check in middleware.",
    innerHTML: "<div>Found an expired auth token check in middleware.</div>",
  });
  const entry4 = makeEl("e4", "DIV", {
    classes: ["entry", "entry-tool-matched"],
    textContent: "hidden auth token entry",
    hidden: true,
  });
  const entry5 = makeEl("e5", "DIV", {
    classes: ["entry", "msg-line", "user"],
    textContent: "Great, verify AUTH TOKEN refresh too.",
    innerHTML: "<div>Great, verify AUTH TOKEN refresh too.</div>",
  });
  thread.children = [entry1, entry2, entry3, entry4, entry5];
  const origInnerHtml1 = entry1.innerHTML;
  const origInnerHtml3 = entry3.innerHTML;

  bindEvents();

  const bar = getEl("chat-search-bar");
  const input = getEl("chat-search-input");
  const count = getEl("chat-search-count");
  const prevBtn = getEl("chat-search-prev");
  const nextBtn = getEl("chat-search-next");
  const closeBtn = getEl("chat-search-close");
  const composer = getEl("conversation-input");

  composer.focus();
  assert.strictEqual(bar.hidden, true, "#chat-search-bar must be hidden initially");

  const cmdShiftF = dispatchDocKeydown({ key: "F", code: "KeyF", metaKey: true, shiftKey: true });
  assert.strictEqual(cmdShiftF.defaultPrevented, true, "Cmd+Shift+F must be handled");
  assert.strictEqual(bar.hidden, false, "Cmd+Shift+F must open #chat-search-bar");
  assert.strictEqual(global.document.activeElement, input, "opening search must focus #chat-search-input");

  input.value = "auth token";
  input.trigger("input");

  assert.strictEqual(count.textContent, "1 / 3");
  assert.strictEqual(prevBtn.disabled, false);
  assert.strictEqual(nextBtn.disabled, false);
  assert.strictEqual(entry1.classList.contains("search-match"), true);
  assert.strictEqual(entry1.classList.contains("search-match-active"), true);
  assert.strictEqual(entry2.classList.contains("search-match"), false);
  assert.strictEqual(entry3.classList.contains("search-match"), true);
  assert.strictEqual(entry3.classList.contains("search-match-active"), false);
  assert.strictEqual(entry4.classList.contains("search-match"), false, "hidden entries must not match");
  assert.strictEqual(entry5.classList.contains("search-match"), true);
  assert.strictEqual(entry1.innerHTML, origInnerHtml1, "search must not rewrite entry innerHTML");
  assert.strictEqual(entry3.innerHTML, origInnerHtml3, "search must not rewrite entry innerHTML");
  assert.strictEqual(entry1.scrollCalls.length, 1, "active match must scroll into view");

  nextBtn.trigger("click");
  assert.strictEqual(count.textContent, "2 / 3");
  assert.strictEqual(entry1.classList.contains("search-match-active"), false);
  assert.strictEqual(entry3.classList.contains("search-match-active"), true);
  assert.strictEqual(entry3.scrollCalls.length, 1);

  input.trigger("keydown", { key: "Enter", shiftKey: false });
  assert.strictEqual(count.textContent, "3 / 3");
  assert.strictEqual(entry5.classList.contains("search-match-active"), true);

  nextBtn.trigger("click");
  assert.strictEqual(count.textContent, "1 / 3", "Next must wrap around to first match");
  assert.strictEqual(entry1.classList.contains("search-match-active"), true);

  prevBtn.trigger("click");
  assert.strictEqual(count.textContent, "3 / 3", "Prev must wrap around to last match");
  assert.strictEqual(entry5.classList.contains("search-match-active"), true);

  input.trigger("keydown", { key: "Enter", shiftKey: true });
  assert.strictEqual(count.textContent, "2 / 3", "Shift+Enter must move to previous match");
  assert.strictEqual(entry3.classList.contains("search-match-active"), true);

  input.value = "nonexistent-needle";
  input.trigger("input");
  assert.strictEqual(count.textContent, "0 matches");
  assert.strictEqual(prevBtn.disabled, true);
  assert.strictEqual(nextBtn.disabled, true);
  assert.strictEqual(entry1.classList.contains("search-match"), false);
  assert.strictEqual(entry3.classList.contains("search-match"), false);
  assert.strictEqual(entry5.classList.contains("search-match"), false);

  input.value = "auth token";
  input.trigger("input");
  assert.strictEqual(count.textContent, "1 / 3");

  input.value = "";
  input.trigger("input");
  assert.strictEqual(count.textContent, "");
  assert.strictEqual(entry1.classList.contains("search-match"), false);
  assert.strictEqual(entry1.classList.contains("search-match-active"), false);

  input.value = "auth token";
  input.trigger("input");
  assert.strictEqual(entry1.classList.contains("search-match-active"), true);

  const escEvt = dispatchDocKeydown({ key: "Escape" });
  assert.strictEqual(escEvt.defaultPrevented, true, "Escape must close search bar via unified Escape stack");
  assert.strictEqual(bar.hidden, true);
  assert.strictEqual(input.value, "");
  assert.strictEqual(count.textContent, "");
  assert.strictEqual(entry1.classList.contains("search-match"), false);
  assert.strictEqual(entry1.classList.contains("search-match-active"), false);
  assert.strictEqual(global.document.activeElement, composer, "closing search must restore focus");

  global.navigator = { platform: "Linux x86_64", userAgent: "Linux" };
  const ctrlShiftF = dispatchDocKeydown({ key: "f", code: "KeyF", ctrlKey: true, shiftKey: true });
  assert.strictEqual(ctrlShiftF.defaultPrevented, true, "Ctrl+Shift+F must open search on non-macOS");
  assert.strictEqual(bar.hidden, false);

  input.value = "config";
  input.trigger("input");
  assert.strictEqual(count.textContent, "1 / 1");
  assert.strictEqual(entry2.classList.contains("search-match-active"), true);

  closeBtn.trigger("click");
  assert.strictEqual(bar.hidden, true);
  assert.strictEqual(entry2.classList.contains("search-match"), false);
  assert.strictEqual(entry2.classList.contains("search-match-active"), false);
  assert.strictEqual(global.document.activeElement, composer);

  openCommandPalette();
  const paletteItems = buildCommandPaletteItems();
  const searchCmdIdx = commandPaletteItems.findIndex(item => item.title === "Search conversation");
  assert.ok(paletteItems.some(item => item.title === "Search conversation"), "Cmd+K must include Search conversation");
  assert.ok(searchCmdIdx >= 0);
  executeCommandPaletteItem(searchCmdIdx);
  assert.strictEqual(commandPaletteOpen, false);
  assert.strictEqual(bar.hidden, false, "executing Search conversation from Cmd+K must open #chat-search-bar");
  assert.strictEqual(global.document.activeElement, input);

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn escape_cancels_active_work_after_overlays_and_exposes_palette_action() {
    let html = blyte_cli::serve::surface_page_html();
    assert!(html.contains("/api/session/cancel"));
    assert!(html.contains("Stop running turn / command"));

    let harness = r##"
const assert = require("node:assert");

(async () => {
  const docListeners = {};
  const elements = {};
  function makeEl(id, tag) {
    const attrs = {};
    const classes = new Set();
    const el = {
      id,
      tagName: tag || "DIV",
      hidden: id === "palette-backdrop" || id === "chat-search-bar" || id === "context-popover" ||
        id === "surface-switcher-menu" || id === "integrations-backdrop" ||
        id === "run-log-drawer" || id === "report-reader" || id === "working-indicator",
      disabled: false,
      value: "",
      textContent: "",
      innerHTML: "",
      style: {},
      dataset: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, force) {
          if (force === undefined) {
            if (classes.has(c)) classes.delete(c); else classes.add(c);
            return classes.has(c);
          }
          if (force) classes.add(c); else classes.delete(c);
          return classes.has(c);
        },
        contains(c) { return classes.has(c); }
      },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      removeAttribute(k) { delete attrs[k]; },
      addEventListener() {},
      focus() { global.document.activeElement = el; },
      blur() {},
      contains() { return false; },
      querySelector() { return null; },
      querySelectorAll() { return []; }
    };
    return el;
  }
  function getEl(id, tag) {
    if (!elements[id]) elements[id] = makeEl(id, tag);
    return elements[id];
  }
  [
    "working-indicator", "palette-backdrop", "palette-input", "palette-list",
    "chat-search-bar", "chat-search-input", "chat-search-count", "chat-search-prev",
    "chat-search-next", "context-popover", "context-trigger", "surface-switcher",
    "surface-switcher-menu", "integrations-backdrop", "run-log-drawer", "report-reader",
    "yolo-toggle", "conversation-input", "conversation-send", "conversation-thread",
    "status-toast", "mode-tabs"
  ].forEach(id => getEl(id));

  global.document = {
    activeElement: null,
    title: "",
    visibilityState: "visible",
    body: makeEl("body", "BODY"),
    getElementById(id) { return getEl(id); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    createElement(tag) { return makeEl("dyn-" + tag, tag.toUpperCase()); },
    addEventListener(type, fn) { (docListeners[type] ||= []).push(fn); },
    dispatch(type, evt) {
      const e = Object.assign({
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() {}
      }, evt || {});
      for (const fn of (docListeners[type] || [])) fn(e);
      return e;
    }
  };
  global.window = {
    location: { hash: "#token=tok-esc-1", origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/#token=tok-esc-1", pathname: "/", search: "" },
    history: { replaceState() {} },
    addEventListener() {},
    removeEventListener() {},
    setTimeout,
    clearTimeout,
    matchMedia() { return { matches: false, addEventListener() {} }; }
  };
  global.navigator = { platform: "MacIntel", userAgent: "Mac" };
  global.localStorage = { getItem() { return null; }, setItem() {}, removeItem() {} };

  const cancelCalls = [];
  let pendingCancelResolve = null;
  global.fetch = (url, opts) => {
    if (url === "/api/session/cancel") {
      cancelCalls.push({ url, method: opts && opts.method, headers: (opts && opts.headers) || {} });
      return new Promise(resolve => {
        pendingCancelResolve = resolve;
      });
    }
    return Promise.resolve({
      ok: true,
      status: 200,
      async json() { return {}; },
      async text() { return "{}"; }
    });
  };

  bindEvents();

  surfaceToken = "tok-esc-1";
  sessionBusy = false;
  sessionState = { busy: false };
  shellInFlight = false;
  assert.strictEqual(
    buildCommandPaletteItems().some(i => i.id === "action-cancel-active"),
    false,
    "idle palette must not include Stop running turn / command"
  );

  const idleEsc = global.document.dispatch("keydown", { key: "Escape" });
  assert.strictEqual(idleEsc.defaultPrevented, false);
  assert.strictEqual(cancelCalls.length, 0, "Escape while idle must not call /api/session/cancel");

  sessionBusy = true;
  sessionState = { busy: true };
  updateWorkingState();
  assert.strictEqual(getEl("working-indicator").hidden, false);
  assert.strictEqual(getEl("working-indicator").textContent, "working");

  const busyPaletteItem = buildCommandPaletteItems().find(i => i.id === "action-cancel-active");
  assert.ok(busyPaletteItem, "busy palette must include Stop running turn / command");
  assert.strictEqual(busyPaletteItem.title, "Stop running turn / command");
  assert.strictEqual(busyPaletteItem.shortcut, "Esc");
  assert.strictEqual(busyPaletteItem.disabled, false);

  liveRuns = {
    runs: [{ key: "report-1", id: "r1", title: "Report 1", kind: "research", status: "done", report: "hello", final_message: null, flags: [], task: "Question", hold: null, files: [] }],
    running: []
  };
  mapTab = "system";
  selectedMapUnit = "cli::serve";
  openReportKey = "report-1";
  getEl("report-reader").hidden = false;
  openRunLogId = "run-1";
  getEl("run-log-drawer").hidden = false;
  mcpPanelOpen = true;
  getEl("integrations-backdrop").hidden = false;
  surfaceSwitcherOpen = true;
  getEl("surface-switcher-menu").hidden = false;
  contextPopoverOpen = true;
  getEl("context-popover").hidden = false;
  chatSearchOpen = true;
  getEl("chat-search-bar").hidden = false;
  yoloConfirmPending = true;
  openCommandPalette();
  assert.strictEqual(commandPaletteOpen, true);

  const expectedCloses = [
    ["Palette", () => commandPaletteOpen === false],
    ["Chat search", () => chatSearchOpen === false],
    ["Context popover", () => contextPopoverOpen === false],
    ["Surface switcher", () => surfaceSwitcherOpen === false],
    ["Integrations panel", () => mcpPanelOpen === false],
    ["Run log drawer", () => openRunLogId === null],
    ["Report reader", () => openReportKey === null],
    ["Map module detail", () => selectedMapUnit === null],
    ["YOLO confirm", () => yoloConfirmPending === false],
  ];
  for (const [label, check] of expectedCloses) {
    const evt = global.document.dispatch("keydown", { key: "Escape" });
    assert.strictEqual(evt.defaultPrevented, true, "Escape must prevent default when closing " + label);
    assert.strictEqual(check(), true, "Escape must close " + label);
    assert.strictEqual(cancelCalls.length, 0, "Escape closing " + label + " must not cancel active work");
  }

  const cancelEsc = global.document.dispatch("keydown", { key: "Escape" });
  assert.strictEqual(cancelEsc.defaultPrevented, true, "Escape when busy with no overlay must prevent default");
  assert.strictEqual(cancelCalls.length, 1, "Escape when busy with no overlay must POST /api/session/cancel");
  assert.strictEqual(cancelCalls[0].method, "POST");
  assert.strictEqual(cancelCalls[0].headers["X-Blyte-Token"], "tok-esc-1");
  assert.strictEqual(getEl("working-indicator").hidden, false);
  assert.strictEqual(getEl("working-indicator").textContent, "stopping\u2026");

  global.document.dispatch("keydown", { key: "Escape" });
  assert.strictEqual(cancelCalls.length, 1, "Escape while cancel is already in flight must not send duplicate request");

  pendingCancelResolve({
    ok: true,
    status: 200,
    async json() { return { cancelled: true, kind: "turn" }; }
  });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(cancelActiveInFlight, false);
  assert.strictEqual(getEl("working-indicator").textContent, "working");

  sessionBusy = false;
  sessionState = { busy: false };
  shellInFlight = true;
  const shellPaletteItem = buildCommandPaletteItems().find(i => i.id === "action-cancel-active");
  assert.ok(shellPaletteItem, "palette must include Stop running turn / command while shell command is in flight");
  shellPaletteItem.run();
  assert.strictEqual(cancelCalls.length, 2, "executing palette Stop action must POST /api/session/cancel");
  assert.strictEqual(getEl("working-indicator").textContent, "stopping\u2026");
  pendingCancelResolve({
    ok: true,
    status: 200,
    async json() { return { cancelled: true, kind: "shell" }; }
  });
  await new Promise(r => setImmediate(r));
  shellInFlight = false;
  updateWorkingState();
  assert.strictEqual(getEl("working-indicator").hidden, true);

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn welcome_tour_first_visit_banner_navigation_cmd_k_and_escape_without_cancel() {
    let html = load_surface_html();
    for needle in [
        "id=\"tour-btn\"",
        "aria-label=\"Welcome tour\"",
        "title=\"Welcome to blyte tour\"",
        "id=\"welcome-tour-banner\"",
        "id=\"welcome-tour-start\"",
        "id=\"welcome-tour-dismiss\"",
        "id=\"tour-popover\"",
        "role=\"dialog\"",
        "aria-modal=\"false\"",
        "id=\"tour-step-counter\"",
        "id=\"tour-title\"",
        "id=\"tour-what\"",
        "id=\"tour-why\"",
        "id=\"tour-prev\"",
        "id=\"tour-next\"",
        "id=\"tour-close\"",
    ] {
        assert!(
            html.contains(needle),
            "surface HTML must contain {needle} for welcome tour"
        );
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const attrs = {};
  const rectById = {
    "conversation-form": { left: 20, top: 680, width: 600, height: 80, right: 620, bottom: 760 },
    "context-ring-wrap": { left: 700, top: 12, width: 32, height: 28, right: 732, bottom: 40 },
    "map-tabs": { left: 760, top: 70, width: 240, height: 32, right: 1000, bottom: 102 },
    "surface-switcher-wrap": { left: 120, top: 12, width: 180, height: 28, right: 300, bottom: 40 },
    "integrations-btn": { left: 960, top: 12, width: 110, height: 28, right: 1070, bottom: 40 },
    "yolo-toggle": { left: 1080, top: 12, width: 64, height: 28, right: 1144, bottom: 40 },
    "bar": { left: 0, top: 0, width: 1280, height: 52, right: 1280, bottom: 52 },
    "tour-popover": { left: 0, top: 0, width: 340, height: 210, right: 340, bottom: 210 },
  };
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden:
      id === "palette-backdrop" ||
      id === "command-palette" ||
      id === "welcome-tour-banner" ||
      id === "tour-popover" ||
      id === "context-popover" ||
      id === "surface-switcher-menu" ||
      id === "integrations-backdrop" ||
      id === "run-log-drawer" ||
      id === "report-reader" ||
      id === "map-detail" ||
      id === "status-toast" ||
      id === "provider-health-banner",
    disabled: false,
    dataset: {},
    style: {},
    focusCount: 0,
    scrollIntoViewCount: 0,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) {
        if (on === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (on) classes.add(c);
        else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs[k] = String(v); },
    getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : ""; },
    removeAttribute(k) { delete attrs[k]; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) {
      const e = Object.assign({ target: el, defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } }, evt || {});
      for (const fn of listeners[type] || []) fn(e);
      return e;
    },
    querySelector(sel) {
      if (!el._children) el._children = {};
      if (!el._children[sel]) el._children[sel] = makeEl(id + "::" + sel);
      return el._children[sel];
    },
    querySelectorAll() { return []; },
    focus() { el.focusCount += 1; global.document.activeElement = el; },
    select() {},
    closest() { return null; },
    contains() { return false; },
    appendChild() {},
    replaceChildren() {},
    scrollIntoView() { el.scrollIntoViewCount += 1; },
    getBoundingClientRect() {
      return rectById[id] || { left: 10, top: 10, width: 100, height: 32, right: 110, bottom: 42 };
    },
  };
  return el;
}

const elements = {};
function getEl(id, tag) {
  if (!elements[id]) {
    elements[id] = makeEl(id, tag || (id === "composer-input" ? "TEXTAREA" : id === "palette-input" ? "INPUT" : "DIV"));
  }
  return elements[id];
}

const docListeners = {};
global.document = {
  title: "",
  visibilityState: "visible",
  body: makeEl("body", "BODY"),
  activeElement: null,
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  createElement(tag) { return makeEl("", tag); },
  querySelector(sel) {
    if (typeof sel === "string" && sel.startsWith("#")) return getEl(sel.slice(1));
    return null;
  },
  querySelectorAll() { return []; },
  addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
  dispatch(type, evt) {
    const e = Object.assign({ defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } }, evt || {});
    for (const fn of docListeners[type] || []) fn(e);
    return e;
  },
};

global.window = {
  innerWidth: 1280,
  innerHeight: 800,
  location: { search: "", hash: "", pathname: "/", origin: "http://127.0.0.1:8080", href: "http://127.0.0.1:8080/", assign() {}, reload() {} },
  history: { replaceState() {} },
  addEventListener() {},
  removeEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
  setTimeout,
  clearTimeout,
  matchMedia() { return { matches: false, addEventListener() {} }; },
};
global.navigator = { platform: "MacIntel", userAgent: "Mac" };
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

const storage = new Map();
let throwStorage = false;
global.localStorage = {
  getItem(k) {
    if (throwStorage) throw new Error("SecurityError");
    return storage.has(k) ? storage.get(k) : null;
  },
  setItem(k, v) {
    if (throwStorage) throw new Error("SecurityError");
    storage.set(k, String(v));
  },
  removeItem(k) {
    if (throwStorage) throw new Error("SecurityError");
    storage.delete(k);
  },
};

const cancelCalls = [];
global.fetch = async (url) => {
  if (String(url) === "/api/session/cancel") {
    cancelCalls.push(String(url));
  }
  return { ok: true, status: 200, async json() { return {}; }, async text() { return "{}"; } };
};

(async () => {
  surfaceToken = "tok-tour-1";
  pollingStopped = false;
  sessionState = { name: "alpha", branch: "main", model: "claude", busy: false, repository: true };

  bindEvents();

  assert.strictEqual(getEl("welcome-tour-banner").hidden, false, "first visit must show non-blocking welcome banner");
  assert.strictEqual(getEl("tour-popover").hidden, true, "first visit must never auto-open blocking tour dialog");

  getEl("welcome-tour-dismiss").dispatch("click");
  assert.strictEqual(storage.get("blyte.welcomeTourSeen"), "1", "Dismiss must persist blyte.welcomeTourSeen = 1");
  assert.strictEqual(getEl("welcome-tour-banner").hidden, true, "Dismiss must hide welcome banner");
  renderWelcomeTourBanner();
  assert.strictEqual(getEl("welcome-tour-banner").hidden, true, "banner must remain permanently hidden once seen");

  storage.delete("blyte.welcomeTourSeen");
  renderWelcomeTourBanner();
  assert.strictEqual(getEl("welcome-tour-banner").hidden, false);
  getEl("welcome-tour-start").dispatch("click");
  assert.strictEqual(storage.get("blyte.welcomeTourSeen"), "1", "Start tour must persist blyte.welcomeTourSeen = 1");
  assert.strictEqual(getEl("welcome-tour-banner").hidden, true);
  assert.strictEqual(welcomeTourOpen, true);
  assert.strictEqual(getEl("tour-popover").hidden, false);
  assert.strictEqual(getEl("tour-step-counter").textContent, "1 / 7");
  assert.strictEqual(getEl("tour-prev").disabled, true);
  assert.strictEqual(getEl("tour-next").textContent, "Next");
  assert.strictEqual(getEl("conversation-form").classList.contains("tour-highlight"), true);

  const expectedTargets = [
    "conversation-form",
    "context-ring-wrap",
    "map-tabs",
    "surface-switcher-wrap",
    "integrations-btn",
    "yolo-toggle",
    "bar",
  ];
  for (let i = 1; i < expectedTargets.length; i++) {
    getEl("tour-next").dispatch("click");
    assert.strictEqual(getEl("tour-step-counter").textContent, (i + 1) + " / 7");
    assert.ok(getEl("tour-title").textContent.length > 0);
    assert.ok(getEl("tour-what").textContent.length > 0);
    assert.ok(getEl("tour-why").textContent.length > 0);
    assert.strictEqual(getEl(expectedTargets[i - 1]).classList.contains("tour-highlight"), false, "previous target highlight must clear");
    assert.strictEqual(getEl(expectedTargets[i]).classList.contains("tour-highlight"), true, "step " + (i + 1) + " target must highlight");
    const popLeft = parseInt(getEl("tour-popover").style.left, 10);
    const popTop = parseInt(getEl("tour-popover").style.top, 10);
    assert.ok(popLeft >= 12 && popLeft + 340 <= 1280 - 12, "popover left must stay within viewport: " + popLeft);
    assert.ok(popTop >= 12 && popTop + 210 <= 800 - 12, "popover top must stay within viewport: " + popTop);
  }
  assert.strictEqual(getEl("tour-next").textContent, "Done");
  assert.strictEqual(getEl("tour-prev").disabled, false);

  getEl("tour-prev").dispatch("click");
  assert.strictEqual(getEl("tour-step-counter").textContent, "6 / 7");
  assert.strictEqual(getEl("yolo-toggle").classList.contains("tour-highlight"), true);
  assert.strictEqual(getEl("bar").classList.contains("tour-highlight"), false);

  global.document.dispatch("keydown", { key: "ArrowLeft" });
  assert.strictEqual(getEl("tour-step-counter").textContent, "5 / 7");
  assert.strictEqual(getEl("integrations-btn").classList.contains("tour-highlight"), true);

  getEl("yolo-toggle").hidden = true;
  global.document.dispatch("keydown", { key: "ArrowRight" });
  assert.strictEqual(getEl("tour-step-counter").textContent, "6 / 7");
  assert.strictEqual(getEl("yolo-toggle").classList.contains("tour-highlight"), false, "hidden target must not be highlighted");
  assert.strictEqual(getEl("tour-popover").classList.contains("tour-popover-centered"), true, "hidden target must fall back to centered popover");
  getEl("yolo-toggle").hidden = false;

  global.document.dispatch("keydown", { key: "ArrowRight" });
  assert.strictEqual(getEl("tour-step-counter").textContent, "7 / 7");
  assert.strictEqual(getEl("tour-next").textContent, "Done");

  getEl("tour-next").dispatch("click");
  assert.strictEqual(welcomeTourOpen, false, "Done button must close tour");
  assert.strictEqual(getEl("tour-popover").hidden, true);
  assert.strictEqual(getEl("bar").classList.contains("tour-highlight"), false);

  getEl("tour-btn").dispatch("click");
  assert.strictEqual(welcomeTourOpen, true, "clicking #tour-btn must open tour at step 1");
  assert.strictEqual(getEl("tour-step-counter").textContent, "1 / 7");
  assert.strictEqual(getEl("tour-btn").getAttribute("aria-expanded"), "true");
  getEl("tour-close").dispatch("click");
  assert.strictEqual(welcomeTourOpen, false);
  assert.strictEqual(getEl("tour-btn").getAttribute("aria-expanded"), "false");

  const tourPaletteItem = buildCommandPaletteItems().find(i => i.title === "Welcome to blyte tour");
  assert.ok(tourPaletteItem, "Cmd+K palette must contain Welcome to blyte tour");
  openCommandPalette();
  const inputEl = getEl("palette-input");
  inputEl.value = "welcome to blyte tour";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  assert.strictEqual(commandPaletteItems[0].id, "action-welcome-tour");
  global.document.dispatch("keydown", { key: "Enter" });
  assert.strictEqual(commandPaletteOpen, false);
  assert.strictEqual(welcomeTourOpen, true, "Cmd+K Welcome to blyte tour must launch tour");
  assert.strictEqual(getEl("tour-step-counter").textContent, "1 / 7");

  sessionBusy = true;
  sessionState = { busy: true };
  const escEvt = global.document.dispatch("keydown", { key: "Escape" });
  assert.strictEqual(escEvt.defaultPrevented, true, "Escape while tour is open must be handled");
  assert.strictEqual(welcomeTourOpen, false, "Escape must close tour cleanly");
  assert.strictEqual(getEl("tour-popover").hidden, true);
  assert.strictEqual(getEl("conversation-form").classList.contains("tour-highlight"), false);
  assert.strictEqual(cancelCalls.length, 0, "Escape closing tour must not call /api/session/cancel");

  throwStorage = true;
  welcomeTourSeenMemory = false;
  renderWelcomeTourBanner();
  assert.strictEqual(getEl("welcome-tour-banner").hidden, false, "restricted localStorage must not throw");
  getEl("welcome-tour-dismiss").dispatch("click");
  assert.strictEqual(getEl("welcome-tour-banner").hidden, true);

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn zero_nag_attention_notifications_current_and_cross_surface_and_bell_toggle() {
    let html = load_surface_html();
    for needle in [
        "id=\"notif-toggle\"",
        "data-notif=\"off\"",
        "title=\"Desktop notifications when away: off\"",
        "id=\"attention-toast\"",
        "id=\"attention-toast-text\"",
        "id=\"attention-toast-open\"",
        "id=\"attention-toast-dismiss\"",
    ] {
        assert!(
            html.contains(needle),
            "surface HTML must contain {needle} for attention notifications"
        );
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const attrs = {};
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    title: "",
    hidden:
      id === "attention-toast" ||
      id === "attention-toast-open" ||
      id === "status-toast" ||
      id === "surface-switcher-dot" ||
      id === "surface-waiting-alert" ||
      id === "surface-switcher-list" ||
      id === "palette-backdrop" ||
      id === "command-palette" ||
      id === "welcome-tour-banner" ||
      id === "tour-popover" ||
      id === "context-popover" ||
      id === "integrations-backdrop" ||
      id === "run-log-drawer" ||
      id === "report-reader" ||
      id === "map-detail" ||
      id === "provider-health-banner",
    disabled: false,
    dataset: {},
    style: {},
    children: [],
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) {
        if (on === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (on) classes.add(c);
        else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) {
      attrs[k] = String(v);
      if (k === "title") el.title = String(v);
    },
    getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : ""; },
    removeAttribute(k) { delete attrs[k]; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) {
      const e = Object.assign({
        target: el,
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() {},
      }, evt || {});
      for (const fn of listeners[type] || []) fn(e);
      return e;
    },
    querySelector(sel) {
      if (sel === ".surface-switcher-label") {
        if (!el._labelEl) el._labelEl = makeEl(id + "::label", "SPAN");
        return el._labelEl;
      }
      if (sel === ".metric-val") {
        if (!el._metricEl) el._metricEl = makeEl(id + "::metric", "SPAN");
        return el._metricEl;
      }
      return null;
    },
    querySelectorAll() { return []; },
    appendChild(child) { el.children.push(child); return child; },
    insertBefore(child) { el.children.push(child); return child; },
    closest() { return null; },
    contains() { return false; },
    focus() {},
    scrollIntoView() {},
    getBoundingClientRect() { return { left: 10, top: 10, width: 100, height: 32, right: 110, bottom: 42 }; },
  };
  return el;
}

const elements = {};
function getEl(id, tag) {
  if (!elements[id]) {
    elements[id] = makeEl(id, tag || "DIV");
  }
  return elements[id];
}

const docListeners = {};
const winListeners = {};
let docFocused = true;
let windowFocusCalls = 0;
const navUrls = [];

global.document = {
  title: "alpha - blyte",
  visibilityState: "visible",
  hasFocus() { return docFocused; },
  body: makeEl("body", "BODY"),
  activeElement: null,
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() {
          return {
            firstElementChild: {
              html: this._inner,
              hasAttribute() { return false; },
              getAttribute() { return null; },
              querySelector() { return null; },
              querySelectorAll() { return []; },
            },
          };
        },
      };
    }
    return makeEl("", tag.toUpperCase());
  },
  querySelector(sel) {
    if (typeof sel === "string" && sel.startsWith("#")) return getEl(sel.slice(1));
    return null;
  },
  querySelectorAll() { return []; },
  addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
  dispatch(type, evt) {
    const e = Object.assign({ defaultPrevented: false, preventDefault() { this.defaultPrevented = true; } }, evt || {});
    for (const fn of docListeners[type] || []) fn(e);
    return e;
  },
};

global.window = {
  innerWidth: 1280,
  innerHeight: 800,
  location: {
    search: "",
    hash: "",
    pathname: "/",
    origin: "http://127.0.0.1:4100",
    _href: "http://127.0.0.1:4100/",
    get href() { return this._href; },
    set href(v) { this._href = v; navUrls.push(v); },
    assign(v) { navUrls.push(v); },
    reload() {},
  },
  history: { replaceState() {} },
  focus() { windowFocusCalls += 1; },
  addEventListener(type, fn) { (winListeners[type] = winListeners[type] || []).push(fn); },
  dispatch(type, evt) {
    for (const fn of winListeners[type] || []) fn(evt || {});
  },
  removeEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
  setTimeout,
  clearTimeout,
  matchMedia() { return { matches: false, addEventListener() {} }; },
};
global.navigator = { platform: "MacIntel", userAgent: "Mac" };
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

const storage = new Map();
let throwStorage = false;
global.localStorage = {
  getItem(k) {
    if (throwStorage) throw new Error("SecurityError");
    return storage.has(k) ? storage.get(k) : null;
  },
  setItem(k, v) {
    if (throwStorage) throw new Error("SecurityError");
    storage.set(k, String(v));
  },
  removeItem(k) {
    if (throwStorage) throw new Error("SecurityError");
    storage.delete(k);
  },
};

const firedNotifications = [];
let permissionRequestCount = 0;
let mockPermission = "default";
let nextRequestedPermission = "granted";

class FakeNotification {
  constructor(title, opts) {
    this.title = title;
    this.body = opts && opts.body ? opts.body : "";
    this.tag = opts && opts.tag ? opts.tag : "";
    this.onclick = null;
    this.closed = false;
    firedNotifications.push(this);
  }
  close() {
    this.closed = true;
  }
  static get permission() {
    return mockPermission;
  }
  static async requestPermission() {
    permissionRequestCount += 1;
    mockPermission = nextRequestedPermission;
    return mockPermission;
  }
}

global.Notification = FakeNotification;
global.window.Notification = FakeNotification;

let mockedSurfaces = [
  {
    id: "surf-self",
    name: "alpha",
    root: "/repo/alpha",
    branch: "main",
    doing: "idle",
    state: "idle",
    current: true,
    url: "http://127.0.0.1:4100/#token=t1",
    error: null,
    attention_count: 0,
    attention_reason: null,
    attention_key: null,
  },
];

let mockedRuns = { generated_at: 1, repo: "alpha", running: [], runs: [], skipped: [] };
let mockedRequests = [];

global.fetch = async (url) => {
  const s = String(url);
  if (s === "/api/surfaces") {
    return { ok: true, status: 200, async json() { return { surfaces: mockedSurfaces, stopped: [], folders: [] }; } };
  }
  if (s === "/api/runs") {
    return { ok: true, status: 200, async json() { return mockedRuns; } };
  }
  if (s === "/api/requests") {
    return { ok: true, status: 200, async json() { return mockedRequests; } };
  }
  if (s === "/api/session/seen") {
    return { ok: true, status: 204 };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

(async () => {
  surfaceToken = "tok-notif-1";
  pollingStopped = false;
  sessionState = {
    session_id: "sess-notif",
    surface_name: "alpha",
    repo: "alpha",
    repository: true,
    started_at: 1700000000,
    model: "claude",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
    state: "idle",
  };
  applySessionState(sessionState, true);

  bindEvents();

  assert.strictEqual(permissionRequestCount, 0, "Notification.requestPermission must NEVER be called automatically on load");
  assert.strictEqual(getEl("notif-toggle").getAttribute("data-notif"), "off");
  assert.strictEqual(getEl("notif-toggle").getAttribute("title"), "Desktop notifications when away: off");

  const paletteEnable = buildCommandPaletteItems().find(i => i.id === "action-toggle-desktop-notifications");
  assert.ok(paletteEnable, "Cmd+K palette must expose desktop notifications toggle");
  assert.strictEqual(paletteEnable.title, "Enable desktop notifications");

  getEl("notif-toggle").dispatch("click");
  await new Promise(r => setImmediate(r));
  assert.strictEqual(permissionRequestCount, 1, "explicit click on #notif-toggle must request permission");
  assert.strictEqual(storage.get("blyte.desktopNotifications"), "1", "enabled preference must persist in localStorage");
  assert.strictEqual(getEl("notif-toggle").getAttribute("data-notif"), "on");
  assert.strictEqual(getEl("notif-toggle").getAttribute("aria-pressed"), "true");
  assert.strictEqual(getEl("notif-toggle").getAttribute("title"), "Desktop notifications when away: on");

  const paletteMute = buildCommandPaletteItems().find(i => i.id === "action-toggle-desktop-notifications");
  assert.strictEqual(paletteMute.title, "Mute desktop notifications");

  await fetchRuns();
  await fetchRequests();

  global.document.visibilityState = "visible";
  docFocused = true;
  sessionBusy = true;
  const ts = 1700000200;
  applyLogEntries([
    { seq: 10, ts, kind: "approval_requested", id: "appr-visible", command: "rm -rf /tmp/x", reason: "cleanup" },
    { seq: 11, ts, kind: "approval_answered", id: "appr-visible", command: "rm -rf /tmp/x", answer: "yes" },
    { seq: 12, ts, kind: "idle", turns: 1, cost_usd: 0.01, seconds: 1.0 },
  ]);
  assert.strictEqual(firedNotifications.length, 0, "ZERO desktop notification when tab is visible and focused");
  assert.strictEqual(getEl("attention-toast").hidden, true, "ZERO toast for current surface when visible and focused");
  assert.strictEqual(document.title, "alpha - blyte", "ZERO title badge when visible and focused");

  docFocused = false;
  sessionBusy = true;
  applyLogEntries([
    { seq: 20, ts, kind: "approval_requested", id: "appr-away-1", command: "git push origin main", reason: "publish" },
  ]);
  assert.strictEqual(firedNotifications.length, 1, "approval while unfocused must fire 1 desktop notification");
  assert.ok(firedNotifications[0].title.includes("alpha"), firedNotifications[0].title);
  assert.ok(firedNotifications[0].body.includes("git push origin main"), firedNotifications[0].body);
  assert.strictEqual(document.title, "● alpha: waiting on you - blyte", "1st away attention must prepend ● to document.title");

  notifyCurrentSurfaceAttention("approval:appr-away-1", "alpha needs approval", "git push origin main");
  assert.strictEqual(firedNotifications.length, 1, "duplicate event key must never re-notify");
  assert.strictEqual(document.title, "● alpha: waiting on you - blyte");

  applyLogEntries([
    { seq: 21, ts, kind: "approval_answered", id: "appr-away-1", command: "git push origin main", answer: "yes" },
    { seq: 22, ts, kind: "idle", turns: 1, cost_usd: 0.02, seconds: 1.5 },
  ]);
  assert.strictEqual(firedNotifications.length, 2, "busy->idle while unfocused must fire once");
  assert.strictEqual(document.title, "(2) alpha - blyte", "2nd away attention must prepend (2) to document.title");

  applyLogEntries([
    { seq: 22, ts, kind: "idle", turns: 1, cost_usd: 0.02, seconds: 1.5 },
  ]);
  assert.strictEqual(firedNotifications.length, 2, "replayed/duplicate seq must never re-notify");

  mockedRuns = {
    generated_at: 2,
    repo: "alpha",
    running: [],
    runs: [{
      key: "run-failed-1",
      id: "R1",
      repo: "alpha",
      title: "Fix flaky test",
      task: "Fix test",
      outcome: "failed",
      research: false,
      checks_recorded: true,
      combined: false,
      started_at: 1,
      finished_at: 2,
      turns: 2,
      plan_file: null,
      plan_task: null,
      final_message: "gate failed",
      group: "cli",
      verdict: null,
      verdict_notes: null,
      report: null,
      cost_usd: 0.01,
      verdict_ts: null,
      card: "exception",
      flags: ["check_failed"],
      changed_files: ["src/lib.rs"],
      commits: [],
      hold: null,
    }],
    skipped: [],
  };
  await fetchRuns();
  assert.strictEqual(firedNotifications.length, 3, "new failed review run while unfocused must notify once");
  assert.strictEqual(document.title, "(3) alpha - blyte");
  await fetchRuns();
  assert.strictEqual(firedNotifications.length, 3, "subsequent identical /api/runs poll must not duplicate notification");

  firedNotifications[0].onclick();
  assert.strictEqual(windowFocusCalls, 1, "clicking current-surface OS notification must call window.focus()");
  assert.strictEqual(firedNotifications[0].closed, true);

  docFocused = false;
  notifyCurrentSurfaceAttention("error:99", "alpha error", "boom");
  assert.strictEqual(document.title, "● alpha - blyte");

  docFocused = true;
  global.window.dispatch("focus");
  assert.strictEqual(document.title, "alpha - blyte", "focus event must immediately restore clean title");

  mockedSurfaces = [
    {
      id: "surf-self",
      name: "alpha",
      root: "/repo/alpha",
      branch: "main",
      doing: "idle",
      state: "idle",
      current: true,
      url: "http://127.0.0.1:4100/#token=t1",
      error: null,
      attention_count: 0,
      attention_reason: null,
      attention_key: null,
    },
    {
      id: "surf-other",
      name: "worker-service",
      root: "/repo/worker",
      branch: "fix/retry",
      doing: "cargo publish --dry-run",
      state: "approval",
      current: false,
      url: "http://127.0.0.1:4200/#token=t2",
      error: null,
    },
  ];
  const beforeCrossCount = firedNotifications.length;
  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(getEl("surface-switcher-dot").hidden, false, "switcher amber dot must show when other surface needs attention");
  assert.strictEqual(getEl("surface-switcher-dot").getAttribute("data-attention-count"), "1");
  assert.strictEqual(getEl("attention-toast").hidden, true, "no in-app pop-up toast while viewing blyte");
  assert.strictEqual(firedNotifications.length, beforeCrossCount, "ZERO OS notification while user is actively looking at a blyte surface");

  const listContainer = makeEl("test-list", "DIV");
  renderSurfaceList(listContainer, mockedSurfaces, [], []);
  function hasClassInTree(node, cls) {
    if (node.className && String(node.className).includes(cls)) return true;
    for (const c of node.children || []) {
      if (hasClassInTree(c, cls)) return true;
    }
    return false;
  }
  assert.strictEqual(hasClassInTree(listContainer, "surface-switcher-attention-dot"), true, "switcher dropdown row must render amber attention dot");

  mockedSurfaces[1] = Object.assign({}, mockedSurfaces[1], {
    state: "working",
    doing: "running tests",
    attention_count: 0,
    attention_reason: null,
    attention_key: null,
  });
  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(getEl("surface-switcher-dot").hidden, true);
  assert.strictEqual(getEl("attention-toast").hidden, true);

  global.document.visibilityState = "hidden";
  docFocused = false;
  const beforeAwayCrossCount = firedNotifications.length;
  mockedSurfaces[1] = Object.assign({}, mockedSurfaces[1], {
    state: "idle",
    doing: "idle",
    attention_count: 0,
    attention_reason: null,
    attention_key: null,
  });
  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(getEl("attention-toast").hidden, true, "no in-app pop-up toast even when away");
  assert.strictEqual(firedNotifications.length, beforeAwayCrossCount + 1, "away-from-blyte OS notification must fire once when other surface finishes");

  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(firedNotifications.length, beforeAwayCrossCount + 1, "subsequent identical poll must NOT re-fire OS notification");

  const crossNotif = firedNotifications[firedNotifications.length - 1];
  crossNotif.onclick();
  assert.strictEqual(navUrls[navUrls.length - 1], "http://127.0.0.1:4200/#token=t2", "clicking cross-surface OS notification must jump to that surface URL");
  global.document.visibilityState = "visible";
  docFocused = true;

  getEl("notif-toggle").dispatch("click");
  await new Promise(r => setImmediate(r));
  assert.strictEqual(storage.get("blyte.desktopNotifications"), "0", "second click must mute in one click");
  assert.strictEqual(getEl("notif-toggle").getAttribute("data-notif"), "off");
  assert.strictEqual(getEl("notif-toggle").getAttribute("title"), "Desktop notifications when away: off");

  delete global.Notification;
  delete global.window.Notification;
  renderNotifToggle();
  assert.strictEqual(getEl("notif-toggle").getAttribute("data-notif"), "unsupported");
  const toggleRes = await toggleDesktopNotifications();
  assert.strictEqual(toggleRes, false, "missing Notification API must degrade cleanly");

  throwStorage = true;
  renderNotifToggle();
  await toggleDesktopNotifications();

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn shell_history_persists_deduplicates_caps_at_50_and_survives_reinit() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  const storage = new Map();
  let throwStorage = false;
  global.localStorage = {
    getItem(k) {
      if (throwStorage) throw new Error("storage blocked");
      return storage.has(k) ? storage.get(k) : null;
    },
    setItem(k, v) {
      if (throwStorage) throw new Error("storage blocked");
      storage.set(k, String(v));
    },
    removeItem(k) {
      if (throwStorage) throw new Error("storage blocked");
      storage.delete(k);
    },
  };

  function makeNode(id, tag) {
    const classes = new Set();
    const listeners = new Map();
    const children = [];
    const node = {
      id,
      tagName: tag || "DIV",
      value: "",
      textContent: "",
      innerHTML: "",
      hidden: id === "composer-shell-indicator" || id === "composer-error",
      disabled: false,
      scrollHeight: 60,
      scrollTop: 0,
      clientHeight: 600,
      selectionStart: 0,
      selectionEnd: 0,
      focusCount: 0,
      style: { height: "", overflowY: "" },
      children,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      appendChild(child) { children.push(child); return child; },
      insertBefore(child, ref) {
        const idx = children.indexOf(ref);
        if (idx === -1) children.push(child); else children.splice(idx, 0, child);
        return child;
      },
      setAttribute() {},
      getAttribute() { return null; },
      hasAttribute() { return false; },
      removeAttribute() {},
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      async trigger(type, evt) {
        let prevented = false;
        const event = Object.assign({
          preventDefault() { prevented = true; },
          stopPropagation() {},
          target: this,
        }, evt || {});
        for (const fn of listeners.get(type) || []) {
          await fn(event);
        }
        await new Promise(r => setTimeout(r, 0));
        return { prevented };
      },
      focus() { this.focusCount += 1; },
      querySelector(sel) {
        if (sel === ".composer-shell-badge") return this._badgeEl || null;
        if (sel === ".composer-shell-note") return this._noteEl || null;
        return null;
      },
      querySelectorAll() { return []; },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input"
        ? "TEXTAREA"
        : id === "conversation-form"
          ? "FORM"
          : id === "conversation-send"
            ? "BUTTON"
            : "DIV";
      elements[id] = makeNode(id, tag);
    }
    return elements[id];
  }

  const badgeEl = makeNode("shell-badge", "SPAN");
  const noteEl = makeNode("shell-note", "SPAN");
  const indicator = getEl("composer-shell-indicator");
  indicator._badgeEl = badgeEl;
  indicator._noteEl = noteEl;

  global.window = {
    innerHeight: 1000,
    localStorage: global.localStorage,
    addEventListener() {},
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      const child = {
        dataset: {},
        getAttribute() { return null; },
        hasAttribute() { return false; },
        querySelector() { return null; },
        querySelectorAll() { return []; },
        remove() {},
      };
      return {
        tagName: String(tag || "DIV").toUpperCase(),
        innerHTML: "",
        content: { firstElementChild: child },
        firstElementChild: child,
      };
    },
    addEventListener() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  let nextSeq = 1;
  let nextShellStatus = 200;
  global.fetch = async (url) => {
    const s = String(url);
    if (s === "/api/shell") {
      if (nextShellStatus === 202) {
        return {
          ok: true,
          status: 202,
          async json() { return { queued: true }; },
        };
      }
      const seq = nextSeq++;
      return {
        ok: true,
        status: 200,
        async json() { return { seq }; },
      };
    }
    if (s === "/api/session/messages") {
      const seq = nextSeq++;
      return {
        ok: true,
        status: 200,
        async json() { return { seq }; },
      };
    }
    if (s === "/api/session/clear") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-1",
            repo: "blyte",
            model: "claude",
            started_at: 1700000000,
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: nextSeq,
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + s);
  };

  bindEvents();
  surfaceToken = "tok-shell-hist";
  sessionBusy = false;

  const input = getEl("conversation-input");
  const form = getEl("conversation-form");

  input.value = "! git status";
  await submitMessage();
  input.value = "!! cargo check";
  await submitMessage();
  input.value = "!   ";
  await submitMessage();
  input.value = "!!   ";
  await submitMessage();
  input.value = "ordinary chat message";
  await submitMessage();

  assert.deepStrictEqual(
    JSON.parse(storage.get("blyte.shellHistory")),
    ["!! cargo check", "! git status"],
    "shell history must persist most-recent-first and ignore empty or non-shell entries"
  );

  input.value = "!   git status  ";
  await submitMessage();
  assert.deepStrictEqual(
    JSON.parse(storage.get("blyte.shellHistory")),
    ["! git status", "!! cargo check"],
    "re-running a command must deduplicate and move it to the top"
  );

  const codeRunBtn = {
    closest(sel) {
      if (sel === "[data-run-code]") return this;
      if (sel === ".code-block") return { querySelector: () => ({ textContent: "!! cargo clippy --all-targets\n" }) };
      return null;
    },
  };
  assert.strictEqual(handleCodeBlockClick({ target: codeRunBtn }), true);
  assert.strictEqual(input.value, "!! cargo clippy --all-targets");
  await submitMessage();
  assert.deepStrictEqual(
    JSON.parse(storage.get("blyte.shellHistory")),
    ["!! cargo clippy --all-targets", "! git status", "!! cargo check"],
    "code-block Run ! submission must record into blyte.shellHistory"
  );

  sessionBusy = true;
  nextShellStatus = 202;
  input.value = "! pwd";
  await submitMessage();
  sessionBusy = false;
  nextShellStatus = 200;
  assert.strictEqual(
    JSON.parse(storage.get("blyte.shellHistory"))[0],
    "! pwd",
    "queued shell submission must also persist into blyte.shellHistory"
  );

  for (let i = 1; i <= 55; i++) {
    input.value = "! cmd " + i;
    await submitMessage();
  }
  const capped = JSON.parse(storage.get("blyte.shellHistory"));
  assert.strictEqual(capped.length, 50, "blyte.shellHistory must be capped at 50 entries");
  assert.strictEqual(capped[0], "! cmd 55");
  assert.strictEqual(capped[49], "! cmd 6");
  assert.ok(!capped.includes("! cmd 5"), "oldest entries beyond 50 must be evicted");

  storage.set("blyte.shellHistory", JSON.stringify(["!! cargo check", "! git status"]));
  composerHistory.length = 0;
  composerHistorySeqs.clear();
  composerHistoryIndex = -1;
  composerHistoryDraft = "";
  composerHistorySeedLength = 0;
  shellHistoryMemory = [];
  hasAppliedInitialSession = false;

  applySessionState({
    session_id: "sess-reinit",
    repo: "blyte",
    model: "claude",
    started_at: 1700000000,
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 0,
  }, true);

  input.value = "";
  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "!! cargo check", "ArrowUp after re-init must recall most recent persisted shell command");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(form.classList.contains("shell-quiet"), true);

  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "! git status", "second ArrowUp must recall older persisted shell command");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(form.classList.contains("shell-quiet"), false);

  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "!! cargo check");
  await input.trigger("keydown", { key: "ArrowDown" });
  assert.strictEqual(input.value, "");

  const ts = "2026-01-01T00:00:00Z";
  applyLogEntries([
    { seq: 200, ts, kind: "user_message", text: "from transcript", reports: [], queued: false },
    { seq: 201, ts, kind: "shell_command", command: "git status", exit_code: 0, output: "ok", duration_ms: 5, truncated: false, timed_out: false },
    { seq: 202, ts, kind: "user_message", text: "latest prompt", reports: [], queued: false },
  ], { isReplay: true });

  input.value = "";
  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "latest prompt");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "! git status");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "from transcript");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "!! cargo check", "persisted shell history must remain reachable behind transcript history without duplicating ! git status");
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "!! cargo check", "duplicate seeded ! git status must not appear twice");

  await resetSessionContext();
  composerHistory.length = 0;
  composerHistorySeedLength = 0;
  composerHistoryIndex = -1;
  applyLogEntries([
    { seq: 203, ts, kind: "context_reset" },
  ], { isReplay: false });

  input.value = "";
  input.setSelectionRange(0, 0);
  await input.trigger("keydown", { key: "ArrowUp" });
  assert.strictEqual(input.value, "!! cargo check", "persisted shell history must still work after Reset context");

  throwStorage = true;
  recordShellHistoryCommand("! echo fallback");
  assert.strictEqual(readPersistedShellHistory()[0], "! echo fallback", "restricted localStorage must fall back gracefully without throwing");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn command_palette_recent_shell_lists_filters_and_populates_composer_without_executing() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  const storage = new Map();
  storage.set(
    "blyte.shellHistory",
    JSON.stringify([
      "! git status",
      "!! cargo check",
      "! echo <script>alert(1)</script>",
      "! git diff --stat",
      "!! rg TODO crates/",
      "! cargo fmt --all --check",
      "! ls -la",
      "! git log -n 5",
      "! should-not-appear-9",
      "! should-not-appear-10",
    ])
  );
  global.localStorage = {
    getItem(k) { return storage.has(k) ? storage.get(k) : null; },
    setItem(k, v) { storage.set(k, String(v)); },
    removeItem(k) { storage.delete(k); },
  };

  function makeEl(id, tag) {
    const classes = new Set();
    const attrs = {};
    const listeners = {};
    const el = {
      id,
      tagName: tag || "DIV",
      hidden: id === "palette-backdrop" || id === "command-palette" || id === "composer-shell-indicator" || id === "composer-error",
      value: "",
      textContent: "",
      innerHTML: "",
      disabled: false,
      scrollHeight: 60,
      selectionStart: 0,
      selectionEnd: 0,
      focusCount: 0,
      style: { height: "", overflowY: "" },
      dataset: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        contains(c) { return classes.has(c); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          return on;
        },
      },
      setAttribute(k, v) { attrs[k] = String(v); },
      getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : null; },
      removeAttribute(k) { delete attrs[k]; },
      setSelectionRange(start, end) {
        this.selectionStart = start;
        this.selectionEnd = end;
      },
      addEventListener(type, fn) {
        if (!listeners[type]) listeners[type] = [];
        listeners[type].push(fn);
      },
      dispatch(type, evt) {
        for (const fn of listeners[type] || []) {
          fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
        }
      },
      focus() {
        el.focusCount += 1;
        global.document.activeElement = el;
      },
      querySelector(sel) {
        if (sel === ".composer-shell-badge") return el._badgeEl || null;
        if (sel === ".composer-shell-note") return el._noteEl || null;
        return null;
      },
      querySelectorAll() { return []; },
      scrollIntoView() {},
    };
    return el;
  }

  const elements = {};
  function getEl(id, tag) {
    if (!elements[id]) {
      const resolvedTag = tag || (
        id === "conversation-input"
          ? "TEXTAREA"
          : id === "palette-input"
            ? "INPUT"
            : id === "conversation-form"
              ? "FORM"
              : id === "conversation-send"
                ? "BUTTON"
                : "DIV"
      );
      elements[id] = makeEl(id, resolvedTag);
    }
    return elements[id];
  }

  const badgeEl = makeEl("shell-badge", "SPAN");
  const noteEl = makeEl("shell-note", "SPAN");
  const indicator = getEl("composer-shell-indicator");
  indicator._badgeEl = badgeEl;
  indicator._noteEl = noteEl;

  const docListeners = {};
  global.document = {
    activeElement: null,
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    addEventListener(type, fn) {
      if (!docListeners[type]) docListeners[type] = [];
      docListeners[type].push(fn);
    },
    dispatch(type, evt) {
      for (const fn of docListeners[type] || []) {
        fn(evt);
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: { platform: "MacIntel", userAgent: "MacIntel" },
  });
  global.window = {
    innerHeight: 1000,
    localStorage: global.localStorage,
    location: { href: "http://127.0.0.1:8080/", pathname: "/", search: "", hash: "" },
    history: { replaceState() {} },
    addEventListener() {},
  };

  let shellFetchCount = 0;
  global.fetch = async (url) => {
    const s = String(url);
    if (s === "/api/shell") {
      shellFetchCount += 1;
      return { ok: true, status: 200, async json() { return { seq: 1 }; } };
    }
    if (s === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces: [], stopped: [], folders: [] }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  surfaceToken = "tok-palette-shell";
  cachedSurfacesUpdatedAt = Date.now();
  bindEvents();

  const composer = getEl("conversation-input");
  const form = getEl("conversation-form");
  const sendBtn = getEl("conversation-send");
  const paletteInput = getEl("palette-input");
  const paletteList = getEl("palette-list");

  global.document.dispatch("keydown", {
    key: "k",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
    preventDefault() {},
  });
  assert.strictEqual(commandPaletteOpen, true);

  const recentItems = commandPaletteItems.filter(i => i.group === "Recent shell");
  assert.strictEqual(recentItems.length, 8, "Recent shell section must show at most 8 commands");
  assert.strictEqual(recentItems[0].title, "! git status");
  assert.strictEqual(recentItems[1].title, "!! cargo check");
  assert.ok(!recentItems.some(i => i.title.includes("should-not-appear-9")), "entries beyond 8 must be omitted from palette");

  assert.ok(paletteList.innerHTML.includes("Recent shell"), "palette HTML must render Recent shell group header");
  assert.ok(
    paletteList.innerHTML.includes("&lt;script&gt;alert(1)&lt;/script&gt;") &&
      !paletteList.innerHTML.includes("<script>alert(1)</script>"),
    "shell command text in palette must be HTML-escaped"
  );

  paletteInput.value = "cargo check";
  paletteInput.dispatch("input");
  assert.strictEqual(commandPaletteItems[0].group, "Recent shell");
  assert.strictEqual(commandPaletteItems[0].title, "!! cargo check");

  paletteInput.value = "!! cargo check";
  paletteInput.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1, "query must filter Recent shell commands");
  assert.strictEqual(commandPaletteItems[0].group, "Recent shell");
  assert.strictEqual(commandPaletteItems[0].title, "!! cargo check");

  const focusBeforeQuiet = composer.focusCount;
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(commandPaletteOpen, false, "selecting a recent shell command must close the palette");
  assert.strictEqual(getEl("palette-backdrop").hidden, true);
  assert.strictEqual(composer.value, "!! cargo check", "selecting a recent shell command must populate composer");
  assert.strictEqual(form.classList.contains("shell-mode"), true, "composer must enter shell mode");
  assert.strictEqual(form.classList.contains("shell-quiet"), true, "quiet command must toggle quiet shell mode");
  assert.strictEqual(indicator.hidden, false);
  assert.strictEqual(badgeEl.textContent, "Shell (quiet)");
  assert.strictEqual(sendBtn.textContent, "Run");
  assert.strictEqual(composer.focusCount, focusBeforeQuiet + 1, "composer must be focused after palette selection");
  assert.strictEqual(composer.selectionStart, "!! cargo check".length);
  assert.strictEqual(composer.selectionEnd, "!! cargo check".length);
  assert.strictEqual(shellFetchCount, 0, "selecting a recent shell command must NEVER auto-execute /api/shell");

  mode = "review";
  openCommandPalette();
  paletteInput.value = "git status";
  paletteInput.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1);
  assert.strictEqual(commandPaletteItems[0].title, "! git status");

  const focusBeforeNormal = composer.focusCount;
  executeCommandPaletteItem(0);
  assert.strictEqual(mode, "design", "selecting a recent shell command from another mode must switch to design");
  assert.strictEqual(commandPaletteOpen, false);
  assert.strictEqual(composer.value, "! git status");
  assert.strictEqual(form.classList.contains("shell-mode"), true);
  assert.strictEqual(form.classList.contains("shell-quiet"), false);
  assert.strictEqual(badgeEl.textContent, "$ shell");
  assert.strictEqual(composer.focusCount, focusBeforeNormal + 1);
  assert.strictEqual(shellFetchCount, 0, "still must never auto-execute /api/shell");

  storage.delete("blyte.shellHistory");
  shellHistoryMemory = [];
  composerHistory.length = 0;
  composerHistorySeedLength = 0;
  pushComposerHistory("! uname -a");
  openCommandPalette();
  const sessionRecent = commandPaletteItems.filter(i => i.group === "Recent shell");
  assert.strictEqual(sessionRecent.length, 1, "Recent shell must include session history even when localStorage is empty");
  assert.strictEqual(sessionRecent[0].title, "! uname -a");
  closeCommandPalette(false);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn fetch_with_retry_never_retries_mutations_and_bails_when_polling_stopped() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(id) {
    const classes = new Set();
    const attrs = new Map();
    const node = {
      id: id || "",
      className: "",
      innerHTML: "",
      textContent: "",
      value: "",
      hidden: false,
      disabled: false,
      scrollHeight: 60,
      style: {},
      dataset: {},
      children: [],
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      addEventListener() {},
    };
    return node;
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) els[id] = makeEl(id);
    return els[id];
  }

  const approvalBtn = makeEl("approval-yes");
  approvalBtn.disabled = false;
  const approvalErrEl = makeEl("approval-err");
  approvalErrEl.hidden = true;
  const approvalCard = makeEl("approval-card");
  approvalCard.setAttribute("data-approval-card", "appr-1");
  approvalCard.querySelector = (sel) => (sel === ".approval-error" ? approvalErrEl : null);
  approvalCard.querySelectorAll = (sel) => (sel === ".approval-btn" ? [approvalBtn] : []);
  const threadEl = getEl("conversation-thread");
  threadEl.querySelectorAll = (sel) => (sel === "[data-approval-card]" ? [approvalCard] : []);

  global.window = { innerHeight: 800, addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeEl(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let fetchCalls = [];
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, method: (opts && opts.method) || "GET" });
    throw new Error("connection refused");
  };

  surfaceToken = "tok-retry-guard";
  pollingStopped = false;
  serverLost = false;
  getEl("lost-server").hidden = true;

  let postErr = null;
  try {
    await fetchWithRetry("/api/session/messages", { method: "POST", body: "{}" });
  } catch (err) {
    postErr = err;
  }
  assert.ok(postErr && postErr.message === "connection refused");
  assert.strictEqual(fetchCalls.length, 1, "POST must never be retried on network error");

  fetchCalls = [];
  let delErr = null;
  try {
    await fetchWithRetry("/api/mcp/servers/demo", { method: "DELETE" });
  } catch (err) {
    delErr = err;
  }
  assert.ok(delErr && delErr.message === "connection refused");
  assert.strictEqual(fetchCalls.length, 1, "DELETE must never be retried on network error");

  fetchCalls = [];
  pollingStopped = true;
  serverLost = false;
  getEl("lost-server").hidden = true;
  let stoppedGetErr = null;
  try {
    await fetchWithRetry("/api/session");
  } catch (err) {
    stoppedGetErr = err;
  }
  assert.ok(stoppedGetErr && stoppedGetErr.message === "connection refused");
  assert.strictEqual(fetchCalls.length, 1, "GET must bail immediately without retrying when pollingStopped is true");
  assert.strictEqual(serverLost, false, "stopped surface must not flip serverLost");
  assert.strictEqual(getEl("lost-server").hidden, true, "stopped surface must not flash #lost-server");

  pollingStopped = false;
  fetchCalls = [];
  getEl("conversation-input").value = "hello world";
  await submitMessage();
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(getEl("conversation-send").disabled, false, "send button must unlock after network failure");
  assert.ok(getEl("composer-error").textContent.includes("connection refused"));

  fetchCalls = [];
  approvalsById.set("appr-1", { id: "appr-1", command: "rm -rf", answer: null, inFlight: false });
  await submitApprovalAnswer("appr-1", "yes");
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(approvalsById.get("appr-1").inFlight, false, "approval inFlight must clear on network failure");
  assert.strictEqual(approvalBtn.disabled, false, "approval button must re-enable on network failure");
  assert.ok(approvalErrEl.textContent.includes("connection refused"));

  fetchCalls = [];
  sessionState = { model: "model-a", effort: "medium" };
  getEl("model-select").value = "model-b";
  await changeModel("model-b");
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(getEl("model-select").value, "model-a", "model select must revert on network failure");
  assert.ok(getEl("header-error").textContent.includes("connection refused"));

  fetchCalls = [];
  getEl("effort-select").value = "high";
  await changeEffort("high");
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(getEl("effort-select").value, "medium", "effort select must revert on network failure");
  assert.ok(getEl("header-error").textContent.includes("connection refused"));

  fetchCalls = [];
  const pushOk = await postRequestPush("req-1");
  assert.strictEqual(pushOk, false);
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(requestPushInFlight.has("req-1"), false);
  assert.ok(requestCardErrors.get("req-1").includes("connection refused"));

  fetchCalls = [];
  const prOk = await postRequestPullRequest("req-1", "My PR", "Body");
  assert.strictEqual(prOk, false);
  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(requestPrInFlight.has("req-1"), false);
  assert.ok(requestCardErrors.get("req-1").includes("connection refused"));
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn ctrl_enter_interrupt_user_message_prepends_queued_replies_and_seqs() {
    let harness = r##"
const assert = require("assert");

function makeNode(tag, html) {
  const attrs = new Map();
  const classes = new Set();
  const str = typeof html === "string" ? html : "";
  const seqMatch = str.match(/data-seq="([^"]+)"/);
  if (seqMatch) attrs.set("data-seq", seqMatch[1]);
  const node = {
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: str,
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    children: [],
    parentNode: null,
    style: {},
    dataset: {},
    classList: {
      add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
      remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        node.className = Array.from(classes).join(" ");
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    appendChild(child) { child.parentNode = node; node.children.push(child); return child; },
    insertBefore(child, ref) {
      child.parentNode = node;
      const idx = node.children.indexOf(ref);
      if (idx === -1) node.children.push(child); else node.children.splice(idx, 0, child);
      return child;
    },
    removeChild(child) {
      const idx = node.children.indexOf(child);
      if (idx !== -1) node.children.splice(idx, 1);
      return child;
    },
    querySelector(sel) {
      const m = sel.match(/\[data-seq="([^"]+)"\]/);
      if (m) return node.children.find(c => c.getAttribute("data-seq") === m[1]) || null;
      return null;
    },
    querySelectorAll() { return []; },
  };
  return node;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeNode("div");
  return els[id];
}

global.window = { innerHeight: 800, addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  createElement(tag) {
    if (tag === "template") {
      let raw = "";
      return {
        set innerHTML(v) { raw = String(v); },
        get innerHTML() { return raw; },
        get content() { return { firstElementChild: makeNode("div", raw) }; },
      };
    }
    const wrap = makeNode(tag);
    Object.defineProperty(wrap, "firstElementChild", {
      get() { return makeNode("div", wrap.innerHTML); },
    });
    return wrap;
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener() {},
};

applyLogEntries([
  { seq: 1, ts: 1700000001, kind: "user_message", text: "first active", reports: [], queued: false, interrupt: false },
  { seq: 2, ts: 1700000002, kind: "user_message", text: "queued normal", reports: [], queued: true, interrupt: false },
  { seq: 3, ts: 1700000003, kind: "user_message", text: "urgent interrupt", reports: [], queued: true, interrupt: true },
], { isReplay: false });

assert.deepStrictEqual(queuedUserSeqs, [3, 2], "interrupt user_message must be unshifted to the front of queuedUserSeqs");
assert.deepStrictEqual(
  queuedReplies.map(r => r.headingText),
  ["urgent interrupt", "queued normal"],
  "interrupt user_message must be unshifted to the front of queuedReplies"
);

applyLogEntries([
  { seq: 4, ts: 1700000004, kind: "idle", turns: 1, cost_usd: null, seconds: 1.0 },
], { isReplay: false });

assert.strictEqual(activeReply.headingText, "urgent interrupt", "next idle must pop the interrupt reply first");
assert.deepStrictEqual(queuedUserSeqs, [2]);
assert.deepStrictEqual(queuedReplies.map(r => r.headingText), ["queued normal"]);
"##;
    run_surface_script(harness);
}

#[test]
fn streaming_shell_caps_output_updates_live_pre_incrementally_and_throttles_renders() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeLivePre(initialText, hidden) {
    const textNode = {
      nodeType: 3,
      data: initialText,
      appendData(chunk) {
        this.data += chunk;
      },
    };
    const pre = {
      tagName: "PRE",
      className: "shell-output shell-output-live",
      hidden: Boolean(hidden),
      scrollHeight: 120,
      scrollTop: 0,
      clientHeight: 120,
      appendDataCalls: 0,
      textContentSetCalls: 0,
      get firstChild() {
        return textNode.data.length > 0 ? textNode : null;
      },
      get textContent() {
        return textNode.data;
      },
      set textContent(v) {
        pre.textContentSetCalls += 1;
        textNode.data = String(v);
      },
      appendChild(child) {
        textNode.data += child.data || "";
        return child;
      },
    };
    const origAppend = textNode.appendData.bind(textNode);
    textNode.appendData = (chunk) => {
      pre.appendDataCalls += 1;
      origAppend(chunk);
    };
    return pre;
  }

  function makeCardNode(tag) {
    const attrs = new Map();
    let rawHtml = "";
    let livePre = null;
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: "",
      innerHTMLSetCount: 0,
      children: [],
      parentNode: null,
      scrollHeight: 400,
      scrollTop: 200,
      clientHeight: 200,
      get innerHTML() { return rawHtml; },
      set innerHTML(v) {
        node.innerHTMLSetCount += 1;
        rawHtml = String(v);
        if (rawHtml.includes("shell-output-live")) {
          const isHidden = rawHtml.includes('shell-output-live" hidden');
          livePre = makeLivePre("", isHidden);
        } else {
          livePre = null;
        }
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        child.parentNode = node;
        if (!node.children.includes(child)) node.children.push(child);
        return child;
      },
      remove() {
        if (node.parentNode) {
          const idx = node.parentNode.children.indexOf(node);
          if (idx !== -1) node.parentNode.children.splice(idx, 1);
          node.parentNode = null;
        }
      },
      querySelector(sel) {
        if (sel === ".shell-output-live") return livePre;
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-shell") === "1") || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-shell") === "1");
        }
        return [];
      },
    };
    return node;
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) els[id] = makeCardNode("div");
    return els[id];
  }

  global.window = { addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeCardNode(tag); },
    createTextNode(text) { return { nodeType: 3, data: String(text) }; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let fakeNow = 1000;
  const origDateNow = Date.now;
  Date.now = () => fakeNow;

  const timers = [];
  const origSetTimeout = global.setTimeout;
  const origClearTimeout = global.clearTimeout;
  global.setTimeout = (fn, delay) => {
    const id = timers.length + 1;
    timers.push({ id, fn, delay, cleared: false });
    return id;
  };
  global.clearTimeout = (id) => {
    const t = timers.find(x => x.id === id);
    if (t) t.cleared = true;
  };

  const rafs = [];
  global.requestAnimationFrame = (fn) => {
    rafs.push(fn);
    return rafs.length;
  };
  global.cancelAnimationFrame = () => {};

  function flushRaf() {
    while (rafs.length > 0) {
      const fn = rafs.shift();
      fn();
    }
  }

  try {
    handleStreamShellStart({ id: 7, command: "yes | head", quiet: false });
    const card = getEl("conversation-thread").querySelector('[data-streaming-shell="1"]');
    assert.ok(card, "shell card must be rendered on shell_start");
    assert.strictEqual(card.innerHTMLSetCount, 1, "initial shell_start renders innerHTML once");

    handleStreamShellDelta({ id: 7, chunk: "line-1\n" });
    assert.strictEqual(rafs.length, 1, "first delta schedules animation frame immediately");
    flushRaf();
    assert.strictEqual(card.innerHTMLSetCount, 1, "delta render must NOT rebuild card innerHTML");
    const pre = card.querySelector(".shell-output-live");
    assert.strictEqual(pre.hidden, false);
    assert.strictEqual(pre.textContent, "line-1\n");

    fakeNow += 10;
    handleStreamShellDelta({ id: 7, chunk: "line-2\n" });
    handleStreamShellDelta({ id: 7, chunk: "line-3\n" });
    assert.strictEqual(rafs.length, 0, "deltas within throttle window must wait for throttle timer");
    assert.strictEqual(timers.filter(t => !t.cleared).length, 1, "multiple rapid deltas coalesce into one throttle timer");
    assert.ok(timers[0].delay >= 60 && timers[0].delay <= 80, "throttle delay must target ~80ms: " + timers[0].delay);

    fakeNow += timers[0].delay;
    timers[0].fn();
    flushRaf();
    assert.strictEqual(card.innerHTMLSetCount, 1, "incremental delta must never rewrite card innerHTML");
    assert.strictEqual(pre.textContent, "line-1\nline-2\nline-3\n");
    assert.strictEqual(pre.appendDataCalls, 1, "subsequent delta must use appendData incrementally");

    fakeNow += 100;
    const hugeChunk = "A".repeat(260 * 1024) + "TAIL_MARKER_END\n";
    handleStreamShellDelta({ id: 7, chunk: hugeChunk });
    flushRaf();
    assert.strictEqual(card.innerHTMLSetCount, 1, "truncated delta still must not rebuild card innerHTML");
    assert.ok(
      state.streamingShell.output.length <= 256 * 1024,
      "client streamingShell.output must be capped at 256 KiB"
    );
    assert.ok(
      state.streamingShell.output.startsWith("[...earlier live output truncated...]\n"),
      "truncated live output must carry truncation prefix"
    );
    assert.ok(
      state.streamingShell.output.endsWith("TAIL_MARKER_END\n"),
      "truncated live output must keep the newest tail"
    );
    assert.strictEqual(pre.textContent, state.streamingShell.output);

    clearStreamingShell();
  } finally {
    Date.now = origDateNow;
    global.setTimeout = origSetTimeout;
    global.clearTimeout = origClearTimeout;
    delete global.requestAnimationFrame;
    delete global.cancelAnimationFrame;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn streaming_shell_background_button_ctrl_b_shortcut_and_kill_controls() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeNode(tag, initialHtml) {
    const attrs = new Map();
    const listeners = new Map();
    let html = initialHtml || "";
    const node = {
      tagName: String(tag || "div").toUpperCase(),
      id: "",
      className: "",
      hidden: false,
      disabled: false,
      dataset: {},
      style: {},
      children: [],
      parentNode: null,
      scrollHeight: 400,
      scrollTop: 400,
      clientHeight: 200,
      get innerHTML() { return html; },
      set innerHTML(v) { html = String(v); },
      get textContent() { return html.replace(/<[^>]+>/g, ""); },
      set textContent(v) { html = String(v); },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        child.parentNode = node;
        node.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        if (child.parentNode && child.parentNode !== node) {
          child.remove();
        }
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        child.parentNode = node;
        const refIdx = node.children.indexOf(ref);
        if (refIdx === -1) node.children.push(child);
        else node.children.splice(refIdx, 0, child);
        return child;
      },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        if (child.parentNode === node) child.parentNode = null;
        return child;
      },
      remove() {
        if (node.parentNode) node.parentNode.removeChild(node);
      },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      querySelector(sel) {
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-shell") === "1") || null;
        }
        if (sel === '[data-background-shell="1"]') {
          return node.children.find(c => c.getAttribute("data-background-shell") === "1") || null;
        }
        if (sel === ".thread-empty") {
          return node.children.find(c => c.className.includes("thread-empty")) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-shell="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-shell") === "1");
        }
        if (sel === '[data-background-shell="1"]') {
          return node.children.filter(c => c.getAttribute("data-background-shell") === "1");
        }
        if (sel === ".entry-shell") {
          return node.children.filter(c => c.className.includes("entry-shell"));
        }
        return [];
      },
    };
    return node;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) {
      elements[id] = makeNode("div");
      elements[id].id = id;
    }
    return elements[id];
  }

  global.window = {
    addEventListener() {},
    location: { hash: "", pathname: "/", search: "" },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      if (tag === "template") {
        let raw = "";
        return {
          set innerHTML(v) { raw = String(v); },
          get innerHTML() { return raw; },
          get content() { return { firstElementChild: makeNode("div", raw) }; },
        };
      }
      return makeNode(tag);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  const rafs = [];
  global.requestAnimationFrame = (cb) => {
    rafs.push(cb);
    return rafs.length;
  };
  global.cancelAnimationFrame = () => {};
  function flushRaf() {
    while (rafs.length > 0) rafs.shift()();
  }

  class MockEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.listeners = new Map();
    }
    addEventListener(type, fn) {
      if (!this.listeners.has(type)) this.listeners.set(type, []);
      this.listeners.get(type).push(fn);
    }
    emit(type, payload) {
      const ev = payload === undefined ? {} : { data: JSON.stringify(payload) };
      for (const fn of this.listeners.get(type) || []) fn(ev);
    }
    close() { this.readyState = 2; }
  }
  global.EventSource = MockEventSource;

  const fetchCalls = [];
  let nextBgJobId = "sh-11";
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts: opts || {} });
    if (url === "/api/session/shell/background") {
      return {
        ok: true,
        status: 200,
        async json() { return { ok: true, job_id: nextBgJobId }; },
      };
    }
    if (url.startsWith("/api/session/shell/") && url.endsWith("/kill")) {
      return {
        ok: true,
        status: 200,
        async json() { return { ok: true }; },
      };
    }
    if (url.startsWith("/api/session/events")) {
      return {
        ok: true,
        status: 200,
        async json() { return { entries: [], last_seq: 10 }; },
      };
    }
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "s-bg-test",
            surface_name: "demo",
            repo: "demo",
            repository: true,
            started_at: 1700000000,
            model: "m1",
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: 10,
            streaming_draft: null,
            streaming_shell: null,
            background_shells: [],
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  try {
    surfaceToken = "tok-bg-test";
    pollingStopped = false;
    sessionBusy = false;
    shellInFlight = false;
    commandPaletteOpen = false;
    shortcutsModalOpen = false;

    const es = connectSessionStream();
    const threadEl = getEl("conversation-thread");

    es.emit("shell_start", { id: 11, job_id: "sh-11", command: "sleep 30", quiet: false });
    let fgCards = threadEl.querySelectorAll('[data-streaming-shell="1"]');
    assert.strictEqual(fgCards.length, 1);
    assert.strictEqual(fgCards[0].id, "streaming-shell-card");
    assert.ok(fgCards[0].innerHTML.includes("Running\u2026"), fgCards[0].innerHTML);
    assert.ok(fgCards[0].innerHTML.includes("data-shell-background"), fgCards[0].innerHTML);
    assert.ok(
      fgCards[0].innerHTML.includes('title="Move to background so you can keep chatting (Ctrl+B)"'),
      fgCards[0].innerHTML
    );

    const bgBtnTarget = {
      disabled: false,
      closest(sel) { return sel === "[data-shell-background]" ? this : null; },
    };
    const handledBgClick = handleShellCardClick({
      target: bgBtnTarget,
      preventDefault() {},
      stopPropagation() {},
    });
    assert.strictEqual(handledBgClick, true, "clicking data-shell-background must be handled");
    for (let i = 0; i < 6; i++) await Promise.resolve();

    assert.ok(
      fetchCalls.some(c => c.url === "/api/session/shell/background" && c.opts.method === "POST"),
      "Background button must POST /api/session/shell/background"
    );
    assert.strictEqual(state.streamingShell, null, "foreground streamingShell must clear once backgrounded");
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-shell="1"]').length, 0);
    let bgCards = threadEl.querySelectorAll('[data-background-shell="1"]');
    assert.strictEqual(bgCards.length, 1, "card must stay in #conversation-thread as background shell");
    assert.strictEqual(bgCards[0].getAttribute("data-shell-job-id"), "sh-11");
    assert.ok(bgCards[0].innerHTML.includes("Background"), bgCards[0].innerHTML);
    assert.ok(bgCards[0].innerHTML.includes('data-shell-kill="sh-11"'), bgCards[0].innerHTML);

    es.emit("shell_delta", { id: 11, job_id: "sh-11", chunk: "still streaming\n" });
    flushRaf();
    assert.ok(bgCards[0].innerHTML.includes("still streaming"), bgCards[0].innerHTML);

    const killBtnTarget = {
      disabled: false,
      dataset: { shellKill: "sh-11" },
      getAttribute(k) { return k === "data-shell-kill" ? "sh-11" : null; },
      closest(sel) { return sel === "[data-shell-kill]" ? this : null; },
    };
    const handledKillClick = handleShellCardClick({
      target: killBtnTarget,
      preventDefault() {},
      stopPropagation() {},
    });
    assert.strictEqual(handledKillClick, true, "clicking data-shell-kill must be handled");
    for (let i = 0; i < 6; i++) await Promise.resolve();

    assert.ok(
      fetchCalls.some(c => c.url === "/api/session/shell/sh-11/kill" && c.opts.method === "POST"),
      "Kill button must POST /api/session/shell/<job_id>/kill"
    );

    es.emit("shell_end", { id: 11, job_id: "sh-11", exit_code: 130 });
    assert.strictEqual(state.backgroundShells.size, 0);
    assert.strictEqual(threadEl.querySelectorAll('[data-background-shell="1"]').length, 0);

    nextBgJobId = "sh-12";
    es.emit("shell_start", { id: 12, job_id: "sh-12", command: "tail -f log", quiet: true });
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-shell="1"]').length, 1);

    commandPaletteOpen = true;
    let preventedWhileModal = false;
    handleGlobalKeydown({
      key: "b",
      code: "KeyB",
      ctrlKey: true,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      target: { tagName: "TEXTAREA" },
      preventDefault() { preventedWhileModal = true; },
    });
    assert.strictEqual(preventedWhileModal, false, "Ctrl+B must not fire while command palette is open");
    commandPaletteOpen = false;

    const bgCallsBeforeCtrlB = fetchCalls.filter(c => c.url === "/api/session/shell/background").length;
    let ctrlBPrevented = false;
    handleGlobalKeydown({
      key: "b",
      code: "KeyB",
      ctrlKey: true,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      target: { tagName: "TEXTAREA" },
      preventDefault() { ctrlBPrevented = true; },
    });
    assert.strictEqual(ctrlBPrevented, true, "Ctrl+B must handle active foreground shell");
    for (let i = 0; i < 6; i++) await Promise.resolve();
    const bgCallsAfterCtrlB = fetchCalls.filter(c => c.url === "/api/session/shell/background").length;
    assert.strictEqual(bgCallsAfterCtrlB, bgCallsBeforeCtrlB + 1, "Ctrl+B must POST /api/session/shell/background");
    bgCards = threadEl.querySelectorAll('[data-background-shell="1"]');
    assert.strictEqual(bgCards.length, 1);
    assert.strictEqual(bgCards[0].getAttribute("data-shell-job-id"), "sh-12");
    assert.ok(bgCards[0].innerHTML.includes('data-shell-kill="sh-12"'), bgCards[0].innerHTML);

    const sessionPayload = {
      session_id: "s-bg-test",
      surface_name: "demo",
      repo: "demo",
      repository: true,
      started_at: 1700000000,
      model: "m1",
      effort: null,
      effort_supported: false,
      busy: false,
      queued: 0,
      last_seq: 10,
      streaming_draft: null,
      streaming_shell: null,
      background_shells: [
        { id: 20, job_id: "sh-20", command: "npm run dev", output: "ready\n", quiet: true },
      ],
    };
    assert.strictEqual(validateSession(sessionPayload, "/api/session"), null);
    assert.ok(
      validateSession(Object.assign({}, sessionPayload, { background_shells: "bad" }), "/api/session"),
      "non-array background_shells must fail validateSession"
    );
    applySessionState(sessionPayload, true);
    bgCards = threadEl.querySelectorAll('[data-background-shell="1"]');
    assert.strictEqual(bgCards.length, 1);
    assert.strictEqual(bgCards[0].getAttribute("data-shell-job-id"), "sh-20");
    assert.ok(bgCards[0].innerHTML.includes("npm run dev"), bgCards[0].innerHTML);
    assert.ok(bgCards[0].innerHTML.includes('data-shell-kill="sh-20"'), bgCards[0].innerHTML);

    const sections = buildShortcutsSections();
    const chatSection = sections.find(s => s.title === "Chat & Actions");
    assert.ok(chatSection, "Chat & Actions shortcuts section must exist");
    assert.ok(
      chatSection.items.some(item => item.keys.includes("Ctrl+B") && item.description === "Background running ! command"),
      "Chat & Actions must list Ctrl+B for Background running ! command"
    );
  } finally {
    disconnectSessionStream();
    clearAllBackgroundShells();
    clearStreamingShell();
    delete global.EventSource;
    delete global.requestAnimationFrame;
    delete global.cancelAnimationFrame;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn system_and_data_map_refresh_retry_and_decision_invalidation() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"map-refresh\""),
        "surface page must include #map-refresh button in .map-controls"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(id) {
    const classes = new Set();
    const attrs = new Map();
    const listeners = new Map();
    const node = {
      id: id || "",
      className: "",
      innerHTML: "",
      textContent: "",
      value: "",
      hidden: false,
      disabled: false,
      checked: false,
      dataset: {},
      style: {},
      children: [],
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, f) {
          const on = f === undefined ? !classes.has(c) : Boolean(f);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, evt) {
        for (const fn of listeners.get(type) || []) fn(evt || { target: { closest() { return null; } } });
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return node;
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) els[id] = makeEl(id);
    return els[id];
  }

  global.window = { innerHeight: 800, addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
  global.requestAnimationFrame = (cb) => { cb(); return 1; };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeEl(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let mapFetches = 0;
  let failMap = true;
  global.fetch = async (url, opts) => {
    if (url === "/api/map") {
      mapFetches += 1;
      if (failMap) {
        return {
          ok: false,
          status: 500,
          async text() { return JSON.stringify({ error: "map scanner failed" }); },
        };
      }
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            groups: [{ id: "g-" + mapFetches, path: "src", kind: "crate" }],
            units: [],
            edges: [],
            structures: [],
            unparsed: [],
            unresolved: [],
          };
        },
      };
    }
    if (url.endsWith("/decision")) {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            seq: 1,
            decision: { run: "R1", action: "accept", note: null, conversation_message: null },
          };
        },
      };
    }
    if (url === "/api/runs") {
      return {
        ok: true,
        status: 200,
        async json() { return { runs: [], combined: [] }; },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  surfaceToken = "tok-map";
  pollingStopped = false;
  bindEvents();

  mapTab = "runs";
  renderMapChrome();
  assert.strictEqual(getEl("map-refresh").hidden, true, "Refresh button must be hidden on Runs tab");

  setMapTab("system");
  assert.strictEqual(getEl("map-refresh").hidden, false, "Refresh button must be visible on System tab");
  for (let i = 0; i < 6; i++) await Promise.resolve();
  assert.strictEqual(mapFetches, 1);
  assert.strictEqual(mapState.status, "error");
  assert.ok(
    getEl("map-system").innerHTML.includes('data-map-retry="1"'),
    "System map error must render a Retry button: " + getEl("map-system").innerHTML
  );

  setMapTab("data");
  assert.strictEqual(getEl("map-refresh").hidden, false, "Refresh button must be visible on Data tab");
  assert.ok(
    getEl("map-data-body").innerHTML.includes('data-map-retry="1"'),
    "Data map error must render a Retry button: " + getEl("map-data-body").innerHTML
  );

  failMap = false;
  getEl("map-data").dispatch("click", {
    target: { closest(sel) { return sel === "[data-map-retry]" ? {} : null; } },
  });
  for (let i = 0; i < 6; i++) await Promise.resolve();
  assert.strictEqual(mapFetches, 2, "clicking Retry must reset mapState and re-fetch /api/map");
  assert.strictEqual(mapState.status, "ok");

  setMapTab("system");
  getEl("map-refresh").dispatch("click");
  for (let i = 0; i < 6; i++) await Promise.resolve();
  assert.strictEqual(mapFetches, 3, "clicking #map-refresh must invalidate and re-fetch /api/map");
  assert.ok(getEl("map-system").innerHTML.includes("g-3"));

  mapTab = "runs";
  liveRuns = {
    running: [],
    runs: [
      { id: "R1", key: "grp/R1", card: "clean", verdict: null, changed_files: ["src/lib.rs"] },
      { id: "R2", key: "grp/R2", card: "clean", verdict: null, changed_files: ["src/lib.rs"] },
    ],
    combined: [],
  };
  const acceptOk = await postDecision("grp/R1", "accept", "", false);
  assert.strictEqual(acceptOk, true);
  assert.strictEqual(mapState, null, "accepting a run must invalidate cached mapState");

  mapState = { status: "ok", data: { groups: [], units: [], edges: [], structures: [], unparsed: [], unresolved: [] } };
  const redoOk = await postDecision("grp/R2", "redo", "", false);
  assert.strictEqual(redoOk, true);
  assert.strictEqual(mapState, null, "redoing a run must invalidate cached mapState");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn shell_failure_restores_input_upload_finally_respects_shell_and_unload_revokes_blob_urls() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(id) {
    const classes = new Set();
    const listeners = new Map();
    const node = {
      id: id || "",
      className: "",
      innerHTML: "",
      textContent: "",
      value: "",
      hidden: false,
      disabled: false,
      scrollHeight: 60,
      style: {},
      dataset: {},
      children: [],
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, f) {
          const on = f === undefined ? !classes.has(c) : Boolean(f);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute() {},
      getAttribute() { return null; },
      addEventListener(type, fn) {
        if (!listeners.has(type)) listeners.set(type, []);
        listeners.get(type).push(fn);
      },
      dispatch(type, evt) {
        for (const fn of listeners.get(type) || []) fn(evt || {});
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
    return node;
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) els[id] = makeEl(id);
    return els[id];
  }

  const windowListeners = new Map();
  global.window = {
    innerHeight: 800,
    addEventListener(type, fn) {
      if (!windowListeners.has(type)) windowListeners.set(type, []);
      windowListeners.get(type).push(fn);
    },
    dispatch(type) {
      for (const fn of windowListeners.get(type) || []) fn();
    },
    location: { hash: "", pathname: "/", search: "" },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeEl(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let shellModeResponse = "http500";
  let resolveSlowShell = null;
  global.fetch = async (url) => {
    if (url === "/api/shell") {
      if (shellModeResponse === "http500") {
        return {
          ok: false,
          status: 500,
          async text() { return JSON.stringify({ error: "shell runner unavailable" }); },
        };
      }
      if (shellModeResponse === "network") {
        throw new Error("socket closed");
      }
      return await new Promise(resolve => {
        resolveSlowShell = resolve;
      });
    }
    if (url.startsWith("/api/session/attachments")) {
      return {
        ok: true,
        status: 200,
        async json() { return { id: "att-1", name: "a.txt", mime_type: "text/plain", size: 4, image: false }; },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  const revoked = [];
  const origRevoke = URL.revokeObjectURL;
  URL.revokeObjectURL = (u) => { revoked.push(u); };

  try {
    surfaceToken = "tok-polish";
    pollingStopped = false;
    bindEvents();

    const input = getEl("conversation-input");
    input.value = "! git status --short";
    await submitMessage();
    assert.strictEqual(
      input.value,
      "! git status --short",
      "failed ! shell submission must restore input.value when user has not typed new text"
    );
    assert.ok(getEl("composer-error").textContent.includes("shell runner unavailable"));

    shellModeResponse = "network";
    input.value = "!! cargo test";
    await submitMessage();
    assert.strictEqual(
      input.value,
      "!! cargo test",
      "network-failed ! shell submission must restore input.value"
    );
    assert.ok(getEl("composer-error").textContent.includes("socket closed"));

    shellModeResponse = "slow";
    input.value = "! echo hi";
    const pendingShell = submitMessage();
    input.value = "user started typing something else";
    resolveSlowShell({
      ok: false,
      status: 500,
      async text() { return JSON.stringify({ error: "boom" }); },
    });
    await pendingShell;
    assert.strictEqual(
      input.value,
      "user started typing something else",
      "failed ! shell submission must NOT overwrite new user input"
    );

    shellInFlight = true;
    const okUpload = await uploadAttachmentFile({ name: "a.txt", size: 4 });
    assert.strictEqual(okUpload, true);
    assert.strictEqual(
      getEl("conversation-send").disabled,
      true,
      "uploadAttachmentFile finally must respect shellInFlight via updateComposerMode"
    );
    shellInFlight = false;
    updateComposerMode();
    assert.strictEqual(getEl("conversation-send").disabled, false);

    activeObjectUrlsBySeq.set(11, "blob:url-11");
    activeObjectUrlsBySeq.set(12, "blob:url-12");
    global.window.dispatch("beforeunload");
    assert.deepStrictEqual(revoked.sort(), ["blob:url-11", "blob:url-12"]);
    assert.strictEqual(activeObjectUrlsBySeq.size, 0);
  } finally {
    URL.revokeObjectURL = origRevoke;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn provider_health_force_check_surfaces_errors_and_clears_token_on_403() {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(id) {
    return {
      id: id || "",
      textContent: "",
      innerHTML: "",
      hidden: true,
      disabled: false,
      dataset: {},
      classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
      setAttribute() {},
      getAttribute() { return null; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
    };
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) els[id] = makeEl(id);
    return els[id];
  }

  global.window = {
    addEventListener() {},
    location: { hash: "", pathname: "/", search: "" },
    sessionStorage: { getItem() { return null; }, setItem() {}, removeItem() {} },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) { return makeEl(tag); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let mode = "http500";
  global.fetch = async () => {
    if (mode === "http500") {
      return {
        ok: false,
        status: 500,
        async text() { return JSON.stringify({ error: "health probe crashed" }); },
      };
    }
    if (mode === "badjson") {
      return {
        ok: true,
        status: 200,
        async json() { throw new SyntaxError("Unexpected token"); },
      };
    }
    if (mode === "network") {
      throw new Error("network unreachable");
    }
    return {
      ok: false,
      status: 403,
      async text() { return JSON.stringify({ error: "forbidden" }); },
    };
  };

  surfaceToken = "tok-health";
  pollingStopped = false;
  providerHealthState = {
    status: "expired",
    provider: "openai",
    scope: "llm",
    message: "Session expired",
    remediation: "",
    can_reauth: true,
    reauth_in_progress: false,
    reauth_error: null,
  };

  mode = "http500";
  await checkProviderHealth(true);
  assert.ok(getEl("provider-health-reauth-error").textContent.includes("health probe crashed"));
  assert.strictEqual(getEl("provider-health-reauth-error").hidden, false);
  assert.ok(getEl("status-toast").textContent.includes("health probe crashed"));

  mode = "badjson";
  await checkProviderHealth(true);
  assert.ok(getEl("provider-health-reauth-error").textContent.includes("invalid JSON"));
  assert.ok(getEl("status-toast").textContent.includes("invalid JSON"));

  mode = "network";
  await checkProviderHealth(true);
  assert.ok(getEl("provider-health-reauth-error").textContent.includes("network unreachable"));
  assert.ok(getEl("status-toast").textContent.includes("network unreachable"));

  mode = "403";
  await checkProviderHealth(true);
  assert.strictEqual(surfaceToken, null, "403 on checkProviderHealth must clear surfaceToken");
  assert.ok(getEl("status-toast").textContent.includes("surface token"));
  if (statusToastTimer !== null) {
    clearTimeout(statusToastTimer);
    statusToastTimer = null;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn streaming_draft_hydrates_active_tool_on_reconnect_and_clears_on_text_delta() {
    let harness = r##"
const assert = require("assert");

function makeNode(tag) {
  const attrs = new Map();
  const node = {
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    children: [],
    parentNode: null,
    scrollHeight: 200,
    scrollTop: 0,
    clientHeight: 200,
    style: {},
    dataset: {},
    classList: { add() {}, remove() {}, toggle() {}, contains() { return false; } },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) {
      child.parentNode = node;
      if (!node.children.includes(child)) node.children.push(child);
      return child;
    },
    remove() {
      if (node.parentNode) {
        const idx = node.parentNode.children.indexOf(node);
        if (idx !== -1) node.parentNode.children.splice(idx, 1);
        node.parentNode = null;
      }
    },
    querySelector(sel) {
      if (sel === '[data-streaming-draft="1"]') {
        return node.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
      }
      return null;
    },
    querySelectorAll(sel) {
      if (sel === '[data-streaming-draft="1"]') {
        return node.children.filter(c => c.getAttribute("data-streaming-draft") === "1");
      }
      return [];
    },
  };
  return node;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeNode("div");
  return els[id];
}

global.window = { addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  createElement(tag) { return makeNode(tag); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener() {},
};

const baseSession = {
  session_id: "s-tool-hydrate",
  surface_name: "demo",
  repo: "demo",
  repository: true,
  started_at: 1700000000,
  model: "m1",
  effort: null,
  effort_supported: false,
  busy: true,
  queued: 0,
  last_seq: 1,
  streaming_draft: { turn_id: 4, text: "Inspecting ", active_tool: "bash" },
  streaming_shell: null,
};

assert.strictEqual(validateSession(baseSession, "/api/session"), null);
assert.strictEqual(
  validateSession(Object.assign({}, baseSession, { streaming_draft: { turn_id: 4, text: "", active_tool: null } }), "/api/session"),
  null
);
assert.ok(
  validateSession(Object.assign({}, baseSession, { streaming_draft: { turn_id: 4, text: "", active_tool: 123 } }), "/api/session"),
  "non-string active_tool must fail validateSession"
);

applySessionState(baseSession, true);
assert.deepStrictEqual(state.streamingDraft, { turnId: 4, text: "Inspecting ", activeTool: "bash" });
const threadEl = getEl("conversation-thread");
const bubble = threadEl.querySelector('[data-streaming-draft="1"]');
assert.ok(bubble, "streaming draft bubble must render on reconnect");
assert.ok(bubble.innerHTML.includes("Running bash\u2026"), bubble.innerHTML);

handleStreamTextDelta({ turn_id: 4, delta: "now.", text: "Inspecting now." });
renderStreamingDraftNow();
assert.strictEqual(state.streamingDraft.activeTool, null, "text_delta must clear activeTool");
assert.ok(bubble.innerHTML.includes("Streaming\u2026"), bubble.innerHTML);
assert.ok(bubble.innerHTML.includes("Inspecting now."), bubble.innerHTML);
"##;
    run_surface_script(harness);
}

#[test]
fn narrow_viewport_locks_shell_clamps_popovers_and_toggles_panes() {
    let html = load_surface_html();

    for needle in [
        "id=\"narrow-pane-bar\"",
        "id=\"narrow-pane-chat\"",
        "id=\"narrow-pane-map\"",
        "data-narrow-pane=\"chat\"",
        "height: 100dvh;",
        "width: min(280px, calc(100vw - 24px));",
        "min-width: min(320px, calc(100vw - 24px));",
        "max-width: min(460px, calc(100vw - 24px));",
        "width: min(520px, calc(100vw - 24px));",
    ] {
        assert!(
            html.contains(needle),
            "surface HTML/CSS must contain {needle}"
        );
    }

    let media_idx = html
        .find("@media (max-width: 900px)")
        .expect("surface CSS must contain @media (max-width: 900px)");
    let media_block = &html[media_idx..media_idx + 500];
    assert!(
        media_block.contains("height: 100dvh;") && media_block.contains("overflow: hidden;"),
        "narrow viewport media query must keep .shell viewport-locked: {media_block}"
    );
    assert!(
        !media_block.contains("height: auto;") && !media_block.contains("overflow: visible;"),
        "narrow viewport media query must not unlock .shell scrolling: {media_block}"
    );

    let harness = r##"
const assert = require("assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    scrollTop: 0,
    scrollHeight: 200,
    clientHeight: 200,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); el.className = Array.from(classes).join(" "); },
      remove(c) { classes.delete(c); el.className = Array.from(classes).join(" "); },
      toggle(c, force) {
        const on = force === undefined ? !classes.has(c) : Boolean(force);
        if (on) classes.add(c); else classes.delete(c);
        el.className = Array.from(classes).join(" ");
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    dispatch(type, evt) {
      for (const fn of listeners.get(type) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
    focus() {},
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const workspaceEl = makeEl("", "div");
workspaceEl.classList.add("workspace");

global.window = {
  addEventListener() {},
  location: { hash: "", pathname: "/", search: "" },
};
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector(sel) {
    if (sel === ".workspace") return workspaceEl;
    return null;
  },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};

bindEvents();

const chatBtn = getEl("narrow-pane-chat");
const mapBtn = getEl("narrow-pane-map");

assert.strictEqual(workspaceEl.getAttribute("data-narrow-pane"), "chat");
assert.strictEqual(chatBtn.classList.contains("active"), true);
assert.strictEqual(chatBtn.getAttribute("aria-selected"), "true");
assert.strictEqual(mapBtn.classList.contains("active"), false);
assert.strictEqual(mapBtn.getAttribute("aria-selected"), "false");

mapBtn.dispatch("click");
assert.strictEqual(workspaceEl.getAttribute("data-narrow-pane"), "map");
assert.strictEqual(chatBtn.classList.contains("active"), false);
assert.strictEqual(chatBtn.getAttribute("aria-selected"), "false");
assert.strictEqual(mapBtn.classList.contains("active"), true);
assert.strictEqual(mapBtn.getAttribute("aria-selected"), "true");

chatBtn.dispatch("click");
assert.strictEqual(workspaceEl.getAttribute("data-narrow-pane"), "chat");
assert.strictEqual(chatBtn.classList.contains("active"), true);
assert.strictEqual(chatBtn.getAttribute("aria-selected"), "true");
assert.strictEqual(mapBtn.classList.contains("active"), false);
assert.strictEqual(mapBtn.getAttribute("aria-selected"), "false");

getEl("running-pill").dispatch("click");
assert.strictEqual(workspaceEl.getAttribute("data-narrow-pane"), "map");
assert.strictEqual(mapBtn.getAttribute("aria-selected"), "true");
"##;
    run_surface_script(harness);
}

#[test]
fn streaming_draft_separates_body_and_status_throttles_markdown_and_preserves_active_tool_across_turn_commit(
) {
    let harness = r##"
const assert = require("assert");

(async () => {
  function makeTrackedDraftNode(tag, initialHtml) {
    const attrs = new Map();
    const classes = new Set();
    let rawHtml = typeof initialHtml === "string" ? initialHtml : "";
    const seqMatch = rawHtml.match(/data-seq="([^"]+)"/);
    if (seqMatch) attrs.set("data-seq", seqMatch[1]);
    const classMatch = rawHtml.match(/class="([^"]+)"/);
    if (classMatch) {
      for (const c of classMatch[1].split(/\s+/).filter(Boolean)) classes.add(c);
    }

    let bodyNode = null;
    let statusNode = null;

    function createSubNode(initialInner, initialText) {
      let subHtml = initialInner;
      let subText = initialText;
      return {
        innerHTMLSetCount: 0,
        textContentSetCount: 0,
        get innerHTML() { return subHtml; },
        set innerHTML(v) {
          this.innerHTMLSetCount += 1;
          subHtml = String(v);
        },
        get textContent() { return subText; },
        set textContent(v) {
          this.textContentSetCount += 1;
          subText = String(v);
        },
      };
    }

    const node = {
      tagName: String(tag || "div").toUpperCase(),
      className: classMatch ? classMatch[1] : "",
      innerHTMLSetCount: 0,
      textContent: "",
      hidden: false,
      disabled: false,
      value: "",
      parentNode: null,
      children: [],
      scrollHeight: 400,
      scrollTop: 200,
      clientHeight: 200,
      style: {},
      dataset: {},
      classList: {
        add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
        remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
        toggle(c, force) {
          const on = force === undefined ? !classes.has(c) : Boolean(force);
          if (on) classes.add(c); else classes.delete(c);
          node.className = Array.from(classes).join(" ");
          return on;
        },
        contains(c) { return classes.has(c); },
      },
      get innerHTML() { return rawHtml; },
      set innerHTML(v) {
        node.innerHTMLSetCount += 1;
        rawHtml = String(v);
        if (rawHtml.includes("streaming-draft-body") && rawHtml.includes("streaming-draft-status")) {
          const bodyMatch = rawHtml.match(/<div class="turn-body report-body streaming-draft-body">([\s\S]*?)<\/div>/);
          const statusMatch = rawHtml.match(/<span class="streaming-draft-status">([\s\S]*?)<\/span>/);
          bodyNode = createSubNode(bodyMatch ? bodyMatch[1] : "", "");
          statusNode = createSubNode("", statusMatch ? statusMatch[1] : "");
        } else {
          bodyNode = null;
          statusNode = null;
        }
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) {
        if (child.parentNode && child.parentNode !== node) child.remove();
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        node.children.push(child);
        return child;
      },
      insertBefore(child, ref) {
        if (child.parentNode && child.parentNode !== node) child.remove();
        const existingIdx = node.children.indexOf(child);
        if (existingIdx !== -1) node.children.splice(existingIdx, 1);
        child.parentNode = node;
        const idx = node.children.indexOf(ref);
        if (idx === -1) node.children.push(child);
        else node.children.splice(idx, 0, child);
        return child;
      },
      removeChild(child) {
        const idx = node.children.indexOf(child);
        if (idx !== -1) node.children.splice(idx, 1);
        if (child.parentNode === node) child.parentNode = null;
        return child;
      },
      remove() {
        if (node.parentNode) node.parentNode.removeChild(node);
      },
      querySelector(sel) {
        if (sel === ".streaming-draft-body") return bodyNode;
        if (sel === ".streaming-draft-status") return statusNode;
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
        }
        if (sel === ".thread-empty") {
          return node.children.find(c => c.className.includes("thread-empty")) || null;
        }
        const seqM = sel.match(/^\[data-seq="([^"]+)"\]$/);
        if (seqM) {
          return node.children.find(c => c.getAttribute("data-seq") === seqM[1]) || null;
        }
        return null;
      },
      querySelectorAll(sel) {
        if (sel === '[data-streaming-draft="1"]') {
          return node.children.filter(c => c.getAttribute("data-streaming-draft") === "1");
        }
        return [];
      },
    };
    return node;
  }

  const els = Object.create(null);
  function getEl(id) {
    if (!els[id]) {
      els[id] = makeTrackedDraftNode("div");
      els[id].id = id;
    }
    return els[id];
  }

  global.window = { addEventListener() {}, location: { hash: "", pathname: "/", search: "" } };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return getEl(id); },
    createElement(tag) {
      if (tag === "template") {
        let raw = "";
        return {
          set innerHTML(v) { raw = String(v); },
          get innerHTML() { return raw; },
          get content() {
            return { firstElementChild: makeTrackedDraftNode("div", raw) };
          },
        };
      }
      return makeTrackedDraftNode(tag);
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let fakeNow = 5000;
  const origDateNow = Date.now;
  Date.now = () => fakeNow;

  const timers = [];
  const origSetTimeout = global.setTimeout;
  const origClearTimeout = global.clearTimeout;
  global.setTimeout = (fn, delay) => {
    const entry = { id: timers.length + 1, fn, delay, cleared: false };
    timers.push(entry);
    return entry.id;
  };
  global.clearTimeout = (id) => {
    const entry = timers.find(t => t.id === id);
    if (entry) entry.cleared = true;
  };

  const rafs = [];
  global.requestAnimationFrame = (fn) => {
    rafs.push(fn);
    return rafs.length;
  };
  global.cancelAnimationFrame = () => {};
  function flushRaf() {
    while (rafs.length > 0) {
      const fn = rafs.shift();
      fn();
    }
  }

  try {
    const threadEl = getEl("conversation-thread");

    handleStreamTurnStart({ turn_id: 7 });
    handleStreamTextDelta({ turn_id: 7, delta: "Checking ", text: "Checking " });
    assert.strictEqual(rafs.length, 1, "first text_delta schedules immediate rAF");
    flushRaf();

    const bubble = threadEl.querySelector('[data-streaming-draft="1"]');
    assert.ok(bubble, "streaming draft bubble must exist");
    assert.strictEqual(bubble.innerHTMLSetCount, 1, "outer bubble innerHTML set once on initial mount");
    const bodyEl = bubble.querySelector(".streaming-draft-body");
    const statusEl = bubble.querySelector(".streaming-draft-status");
    assert.ok(bodyEl && statusEl, "body and status sub-elements must exist");
    assert.ok(bodyEl.innerHTML.includes("Checking"), bodyEl.innerHTML);
    assert.strictEqual(statusEl.textContent, "Streaming\u2026");

    fakeNow += 15;
    handleStreamTextDelta({ turn_id: 7, delta: "**one** ", text: "Checking **one** " });
    fakeNow += 20;
    handleStreamTextDelta({ turn_id: 7, delta: "**two**", text: "Checking **one** **two**" });
    assert.strictEqual(rafs.length, 0, "rapid deltas inside 100ms window must wait for trailing throttle timer");
    const activeTimers = timers.filter(t => !t.cleared);
    assert.strictEqual(activeTimers.length, 1, "rapid deltas must coalesce into one trailing timer");
    assert.ok(
      activeTimers[0].delay >= 80 && activeTimers[0].delay <= 100,
      "trailing timer delay must target ~100ms window: " + activeTimers[0].delay
    );
    assert.strictEqual(bodyEl.innerHTMLSetCount, 0, "body must not re-parse before throttle window elapses");

    fakeNow += activeTimers[0].delay;
    activeTimers[0].cleared = true;
    activeTimers[0].fn();
    flushRaf();
    assert.strictEqual(bubble.innerHTMLSetCount, 1, "trailing text render must not rebuild outer bubble");
    assert.strictEqual(bodyEl.innerHTMLSetCount, 1, "trailing render updates .streaming-draft-body once");
    assert.ok(bodyEl.innerHTML.includes("<strong>one</strong>"), bodyEl.innerHTML);
    assert.ok(bodyEl.innerHTML.includes("<strong>two</strong>"), bodyEl.innerHTML);
    assert.strictEqual(statusEl.textContentSetCount, 0, "unchanged status must not be rewritten");

    fakeNow += 10;
    handleStreamToolStart({ turn_id: 7, tool: "bash" });
    assert.strictEqual(rafs.length, 1, "tool_start must schedule immediate status update");
    flushRaf();
    assert.strictEqual(bubble.innerHTMLSetCount, 1, "tool_start must not rebuild outer bubble");
    assert.strictEqual(
      bodyEl.innerHTMLSetCount,
      1,
      "tool_start with unchanged draft.text must skip replacing .streaming-draft-body"
    );
    assert.strictEqual(statusEl.textContentSetCount, 1, "tool_start must update .streaming-draft-status");
    assert.strictEqual(statusEl.textContent, "Running bash\u2026");

    applyLogEntries([
      {
        seq: 1,
        ts: 1700000100,
        kind: "turn",
        n: 1,
        turn_id: 7,
        text: "Checking **one** **two**",
        input_tokens: 100,
        output_tokens: 20,
        cost_usd: 0.01,
      },
    ], { isReplay: false });

    assert.deepStrictEqual(
      state.streamingDraft,
      { turnId: 7, text: "", activeTool: "bash" },
      "mid-loop turn commit for same turnId must preserve activeTool and clear only text"
    );
    assert.strictEqual(
      threadEl.querySelectorAll('[data-streaming-draft="1"]').length,
      1,
      "streaming draft bubble must stay mounted with Running tool status"
    );
    assert.strictEqual(
      threadEl.children[threadEl.children.length - 1],
      bubble,
      "streaming draft bubble must remain last after committed Turn 1"
    );
    assert.strictEqual(bubble.innerHTMLSetCount, 1, "mid-loop turn commit must not tear down outer bubble");
    assert.strictEqual(bodyEl.innerHTML, "", "committed Turn 1 text must be cleared from draft body");
    assert.strictEqual(statusEl.textContent, "Running bash\u2026", "Running tool status must survive Turn 1 commit");

    fakeNow += 5;
    handleStreamTextDelta({ turn_id: 7, delta: "Done.", text: "Done." });
    assert.strictEqual(rafs.length, 1, "first text delta of Turn 2 must render immediately");
    flushRaf();
    assert.strictEqual(state.streamingDraft.activeTool, null);
    assert.ok(bodyEl.innerHTML.includes("Done."), bodyEl.innerHTML);
    assert.strictEqual(statusEl.textContent, "Streaming\u2026");

    applyLogEntries([
      {
        seq: 2,
        ts: 1700000110,
        kind: "turn",
        n: 2,
        turn_id: 7,
        text: "Done.",
        input_tokens: 120,
        output_tokens: 10,
        cost_usd: 0.01,
      },
    ], { isReplay: false });

    assert.strictEqual(
      state.streamingDraft,
      null,
      "turn commit with no activeTool must clear streamingDraft completely"
    );
    assert.strictEqual(threadEl.querySelectorAll('[data-streaming-draft="1"]').length, 0);

    handleStreamTurnStart({ turn_id: 8 });
    handleStreamTextDelta({ turn_id: 8, delta: "Inspecting", text: "Inspecting" });
    flushRaf();
    handleStreamToolStart({ turn_id: 8, tool: "read" });
    flushRaf();

    applyLogEntries([
      {
        seq: 3,
        ts: 1700000120,
        kind: "turn",
        n: 1,
        text: "Inspecting",
        input_tokens: 80,
        output_tokens: 10,
        cost_usd: 0.01,
      },
    ], { isReplay: false });
    assert.deepStrictEqual(
      state.streamingDraft,
      { turnId: 8, text: "", activeTool: "read" },
      "turn commit without explicit turn_id must also preserve activeTool"
    );

    applyLogEntries([
      {
        seq: 4,
        ts: 1700000130,
        kind: "turn",
        n: 2,
        turn_id: 99,
        text: "Other turn",
        input_tokens: 80,
        output_tokens: 10,
        cost_usd: 0.01,
      },
    ], { isReplay: false });
    assert.strictEqual(
      state.streamingDraft,
      null,
      "turn commit for a different turn_id must clear streamingDraft"
    );
  } finally {
    Date.now = origDateNow;
    global.setTimeout = origSetTimeout;
    global.clearTimeout = origClearTimeout;
    delete global.requestAnimationFrame;
    delete global.cancelAnimationFrame;
  }
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn away_tab_badge_and_dedup_keys_persist_across_reload_and_clear_on_focus() {
    let dir = tempfile::tempdir().unwrap();
    let storage_file = dir.path().join("session_storage.json");
    let storage_path_json = serde_json::to_string(&storage_file.to_string_lossy()).unwrap();

    let run1 = format!(
        r##"
const assert = require("node:assert");
const fs = require("node:fs");
const STORAGE_FILE = {storage_path_json};

const sessionMap = new Map();
const localMap = new Map([["blyte.desktopNotifications", "1"]]);
let reloadCount = 0;
let docFocused = false;
const firedNotifications = [];
const seenCalls = [];

function makeEl(id) {{
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  return {{
    id,
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    value: "",
    title: "",
    dataset: {{}},
    style: {{}},
    children: [],
    classList: {{
      add(c) {{ classes.add(c); }},
      remove(c) {{ classes.delete(c); }},
      toggle(c, f) {{ if (f === undefined ? !classes.has(c) : Boolean(f)) classes.add(c); else classes.delete(c); }},
      contains(c) {{ return classes.has(c); }},
    }},
    setAttribute(k, v) {{ attrs.set(k, String(v)); }},
    getAttribute(k) {{ return attrs.has(k) ? attrs.get(k) : null; }},
    removeAttribute(k) {{ attrs.delete(k); }},
    addEventListener(t, fn) {{
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    }},
    dispatch(t, evt) {{
      for (const fn of listeners.get(t) || []) fn(evt || {{ preventDefault() {{}}, stopPropagation() {{}} }});
    }},
    querySelector() {{ return null; }},
    querySelectorAll() {{ return []; }},
  }};
}}

const els = Object.create(null);
function getEl(id) {{
  if (!els[id]) els[id] = makeEl(id);
  return els[id];
}}

const winListeners = new Map();
global.window = {{
  location: {{
    origin: "http://127.0.0.1:4100",
    href: "http://127.0.0.1:4100/",
    pathname: "/",
    search: "",
    hash: "",
    reload() {{ reloadCount += 1; }},
  }},
  sessionStorage: {{
    getItem(k) {{ return sessionMap.has(k) ? sessionMap.get(k) : null; }},
    setItem(k, v) {{ sessionMap.set(k, String(v)); }},
    removeItem(k) {{ sessionMap.delete(k); }},
  }},
  localStorage: {{
    getItem(k) {{ return localMap.has(k) ? localMap.get(k) : null; }},
    setItem(k, v) {{ localMap.set(k, String(v)); }},
    removeItem(k) {{ localMap.delete(k); }},
  }},
  addEventListener(t, fn) {{
    if (!winListeners.has(t)) winListeners.set(t, []);
    winListeners.get(t).push(fn);
  }},
  dispatch(t) {{
    for (const fn of winListeners.get(t) || []) fn({{}});
  }},
  focus() {{}},
}};
global.sessionStorage = global.window.sessionStorage;
global.localStorage = global.window.localStorage;

global.document = {{
  title: "",
  visibilityState: "visible",
  hasFocus() {{ return docFocused; }},
  getElementById(id) {{ return getEl(id); }},
  querySelector() {{ return null; }},
  querySelectorAll() {{ return []; }},
  createElement(tag) {{ return makeEl(tag); }},
  addEventListener() {{}},
}};

class FakeNotification {{
  constructor(title, opts) {{
    this.title = title;
    this.body = opts && opts.body ? opts.body : "";
    this.tag = opts && opts.tag ? opts.tag : "";
    firedNotifications.push(this);
  }}
  static get permission() {{ return "granted"; }}
}}
global.Notification = FakeNotification;
global.window.Notification = FakeNotification;

global.fetch = async (url, opts) => {{
  const s = String(url);
  if (s === "/api/session/seen") {{
    seenCalls.push(opts);
    return {{ ok: true, status: 204 }};
  }}
  if (s === "/api/session") {{
    return {{
      ok: true,
      status: 200,
      async json() {{
        return {{
          session_id: "sess-1",
          surface_id: "s0000000000000001",
          surface_name: "alpha",
          repo: "alpha",
          repository: true,
          started_at: 1700000000,
          model: "claude",
          effort: null,
          effort_supported: false,
          busy: false,
          queued: 0,
          last_seq: 10,
          state: "idle",
          boot_id: "boot-1",
          version: "0.100.0",
          stale: false,
        }};
      }},
    }};
  }}
  return {{ ok: true, status: 200, async json() {{ return {{}}; }} }};
}};

(async () => {{
  surfaceToken = "tok-reload-1";
  pollingStopped = false;
  await loadInitialSession();
  assert.strictEqual(seenCalls.length, 0, "unfocused initial load must NOT call /api/session/seen");

  for (let i = 1; i <= 105; i++) {{
    notifyCurrentSurfaceAttention("ev:" + i, "alpha event " + i, "body " + i);
  }}
  assert.strictEqual(firedNotifications.length, 105);
  assert.strictEqual(document.title, "(105) alpha - blyte");

  processCrossSurfaceAttention([
    {{
      id: "surf-peer-1",
      name: "peer",
      state: "replied",
      doing: "idle",
      current: false,
      url: "http://127.0.0.1:4200/#token=p1",
    }},
  ]);
  assert.strictEqual(firedNotifications.length, 106);

  const triggered = syncSurfaceRuntime({{ boot_id: "boot-2", version: "0.100.0", stale: false }});
  assert.strictEqual(triggered, true);
  assert.strictEqual(reloadCount, 1);

  const storedRaw = sessionMap.get("blyte.surface.awayAttention:s0000000000000001");
  assert.ok(storedRaw, "away attention state must be stored under surface_id key");
  const parsed = JSON.parse(storedRaw);
  assert.strictEqual(parsed.unreadCount, 105);
  assert.strictEqual(parsed.notifiedEventKeys.length, 100, "notifiedEventKeys must be bounded to last 100 keys");
  assert.strictEqual(parsed.notifiedEventKeys[0], "ev:6");
  assert.strictEqual(parsed.notifiedEventKeys[99], "ev:105");
  assert.deepStrictEqual(parsed.crossSurfaceEventKeys["surf-peer-1"], ["surf-peer-1:replied:idle"]);

  fs.writeFileSync(STORAGE_FILE, JSON.stringify(Object.fromEntries(sessionMap)));
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##
    );
    run_surface_script(&run1);

    let run2 = format!(
        r##"
const assert = require("node:assert");
const fs = require("node:fs");
const STORAGE_FILE = {storage_path_json};

const loadedEntries = JSON.parse(fs.readFileSync(STORAGE_FILE, "utf8"));
const sessionMap = new Map(Object.entries(loadedEntries));
const localMap = new Map([["blyte.desktopNotifications", "1"]]);
let docFocused = false;
const firedNotifications = [];
const seenCalls = [];

function makeEl(id) {{
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  return {{
    id,
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    value: "",
    title: "",
    dataset: {{}},
    style: {{}},
    children: [],
    classList: {{
      add(c) {{ classes.add(c); }},
      remove(c) {{ classes.delete(c); }},
      toggle(c, f) {{ if (f === undefined ? !classes.has(c) : Boolean(f)) classes.add(c); else classes.delete(c); }},
      contains(c) {{ return classes.has(c); }},
    }},
    setAttribute(k, v) {{ attrs.set(k, String(v)); }},
    getAttribute(k) {{ return attrs.has(k) ? attrs.get(k) : null; }},
    removeAttribute(k) {{ attrs.delete(k); }},
    addEventListener(t, fn) {{
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    }},
    dispatch(t, evt) {{
      for (const fn of listeners.get(t) || []) fn(evt || {{ preventDefault() {{}}, stopPropagation() {{}} }});
    }},
    querySelector() {{ return null; }},
    querySelectorAll() {{ return []; }},
  }};
}}

const els = Object.create(null);
function getEl(id) {{
  if (!els[id]) els[id] = makeEl(id);
  return els[id];
}}

const winListeners = new Map();
global.window = {{
  location: {{
    origin: "http://127.0.0.1:4100",
    href: "http://127.0.0.1:4100/",
    pathname: "/",
    search: "",
    hash: "",
    reload() {{}},
  }},
  sessionStorage: {{
    getItem(k) {{ return sessionMap.has(k) ? sessionMap.get(k) : null; }},
    setItem(k, v) {{ sessionMap.set(k, String(v)); }},
    removeItem(k) {{ sessionMap.delete(k); }},
  }},
  localStorage: {{
    getItem(k) {{ return localMap.has(k) ? localMap.get(k) : null; }},
    setItem(k, v) {{ localMap.set(k, String(v)); }},
    removeItem(k) {{ localMap.delete(k); }},
  }},
  addEventListener(t, fn) {{
    if (!winListeners.has(t)) winListeners.set(t, []);
    winListeners.get(t).push(fn);
  }},
  dispatch(t) {{
    for (const fn of winListeners.get(t) || []) fn({{}});
  }},
  focus() {{}},
}};
global.sessionStorage = global.window.sessionStorage;
global.localStorage = global.window.localStorage;

global.document = {{
  title: "",
  visibilityState: "visible",
  hasFocus() {{ return docFocused; }},
  getElementById(id) {{ return getEl(id); }},
  querySelector() {{ return null; }},
  querySelectorAll() {{ return []; }},
  createElement(tag) {{ return makeEl(tag); }},
  addEventListener() {{}},
}};

class FakeNotification {{
  constructor(title, opts) {{
    this.title = title;
    this.body = opts && opts.body ? opts.body : "";
    this.tag = opts && opts.tag ? opts.tag : "";
    firedNotifications.push(this);
  }}
  static get permission() {{ return "granted"; }}
}}
global.Notification = FakeNotification;
global.window.Notification = FakeNotification;

global.fetch = async (url, opts) => {{
  const s = String(url);
  if (s === "/api/session/seen") {{
    seenCalls.push(opts);
    return {{ ok: true, status: 204 }};
  }}
  if (s === "/api/session") {{
    return {{
      ok: true,
      status: 200,
      async json() {{
        return {{
          session_id: "sess-2",
          surface_id: "s0000000000000001",
          surface_name: "alpha",
          repo: "alpha",
          repository: true,
          started_at: 1700000100,
          model: "claude",
          effort: null,
          effort_supported: false,
          busy: false,
          queued: 0,
          last_seq: 11,
          state: "replied",
          boot_id: "boot-2",
          version: "0.100.0",
          stale: false,
        }};
      }},
    }};
  }}
  return {{ ok: true, status: 200, async json() {{ return {{}}; }} }};
}};

(async () => {{
  surfaceToken = "tok-reload-1";
  pollingStopped = false;
  bindNotificationEvents();
  await loadInitialSession();

  assert.strictEqual(seenCalls.length, 0, "reload while unfocused must NOT call /api/session/seen");
  assert.strictEqual(
    document.title,
    "(105) alpha: waiting on you - blyte",
    "reload while unfocused must restore away badge count and waiting-on-you title"
  );

  const dup = notifyCurrentSurfaceAttention("ev:105", "alpha event 105", "body 105");
  assert.strictEqual(dup, false, "deduplicated event key from before reload must not re-fire");
  assert.strictEqual(firedNotifications.length, 0);
  assert.strictEqual(document.title, "(105) alpha: waiting on you - blyte");

  processCrossSurfaceAttention([
    {{
      id: "surf-peer-1",
      name: "peer",
      state: "replied",
      doing: "idle",
      current: false,
      url: "http://127.0.0.1:4200/#token=p1",
    }},
  ]);
  assert.strictEqual(firedNotifications.length, 0, "cross-surface event from before reload must not re-fire");

  docFocused = true;
  global.window.dispatch("focus");
  assert.strictEqual(seenCalls.length, 1, "focusing tab must call /api/session/seen");
  assert.strictEqual(document.title, "alpha - blyte", "focusing tab must immediately clear away badge and waiting-on-you title");

  const afterFocus = JSON.parse(sessionMap.get("blyte.surface.awayAttention:s0000000000000001"));
  assert.strictEqual(afterFocus.unreadCount, 0, "focusing must persist unreadCount = 0");
  assert.ok(afterFocus.notifiedEventKeys.includes("ev:105"), "dedup keys must stay preserved after focus");

  fs.writeFileSync(STORAGE_FILE, JSON.stringify(Object.fromEntries(sessionMap)));
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##
    );
    run_surface_script(&run2);

    let run3 = format!(
        r##"
const assert = require("node:assert");
const fs = require("node:fs");
const STORAGE_FILE = {storage_path_json};

const loadedEntries = JSON.parse(fs.readFileSync(STORAGE_FILE, "utf8"));
const sessionMap = new Map(Object.entries(loadedEntries));
const localMap = new Map([["blyte.desktopNotifications", "1"]]);
let docFocused = false;
const firedNotifications = [];

function makeEl(id) {{
  const attrs = new Map();
  const classes = new Set();
  return {{
    id,
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    value: "",
    title: "",
    dataset: {{}},
    style: {{}},
    children: [],
    classList: {{
      add(c) {{ classes.add(c); }},
      remove(c) {{ classes.delete(c); }},
      toggle(c, f) {{ if (f === undefined ? !classes.has(c) : Boolean(f)) classes.add(c); else classes.delete(c); }},
      contains(c) {{ return classes.has(c); }},
    }},
    setAttribute(k, v) {{ attrs.set(k, String(v)); }},
    getAttribute(k) {{ return attrs.has(k) ? attrs.get(k) : null; }},
    removeAttribute(k) {{ attrs.delete(k); }},
    addEventListener() {{}},
    querySelector() {{ return null; }},
    querySelectorAll() {{ return []; }},
  }};
}}

const els = Object.create(null);
function getEl(id) {{
  if (!els[id]) els[id] = makeEl(id);
  return els[id];
}}

global.window = {{
  location: {{
    origin: "http://127.0.0.1:4100",
    href: "http://127.0.0.1:4100/",
    pathname: "/",
    search: "",
    hash: "",
    reload() {{}},
  }},
  sessionStorage: {{
    getItem(k) {{ return sessionMap.has(k) ? sessionMap.get(k) : null; }},
    setItem(k, v) {{ sessionMap.set(k, String(v)); }},
    removeItem(k) {{ sessionMap.delete(k); }},
  }},
  localStorage: {{
    getItem(k) {{ return localMap.has(k) ? localMap.get(k) : null; }},
    setItem(k, v) {{ localMap.set(k, String(v)); }},
    removeItem(k) {{ localMap.delete(k); }},
  }},
  addEventListener() {{}},
  focus() {{}},
}};
global.sessionStorage = global.window.sessionStorage;
global.localStorage = global.window.localStorage;

global.document = {{
  title: "",
  visibilityState: "visible",
  hasFocus() {{ return docFocused; }},
  getElementById(id) {{ return getEl(id); }},
  querySelector() {{ return null; }},
  querySelectorAll() {{ return []; }},
  createElement(tag) {{ return makeEl(tag); }},
  addEventListener() {{}},
}};

class FakeNotification {{
  constructor(title, opts) {{
    this.title = title;
    this.body = opts && opts.body ? opts.body : "";
    firedNotifications.push(this);
  }}
  static get permission() {{ return "granted"; }}
}}
global.Notification = FakeNotification;
global.window.Notification = FakeNotification;

(async () => {{
  applySessionState({{
    session_id: "sess-3",
    surface_id: "s0000000000000001",
    surface_name: "alpha",
    repo: "alpha",
    repository: true,
    started_at: 1700000200,
    model: "claude",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 11,
    state: "idle",
    boot_id: "boot-3",
    version: "0.100.0",
    stale: false,
  }}, true);
  assert.strictEqual(document.title, "alpha - blyte", "cleared badge must stay cleared on subsequent reload");
  assert.strictEqual(notifyCurrentSurfaceAttention("ev:105", "alpha", "dup"), false);
  assert.strictEqual(firedNotifications.length, 0);

  awayAttentionRestoredForKey = null;
  unreadAttentionCount = 0;
  seenCurrentAttentionKeys.clear();
  applySessionState({{
    session_id: "sess-other",
    surface_id: "s0000000000000002",
    surface_name: "beta",
    repo: "beta",
    repository: true,
    started_at: 1700000200,
    model: "claude",
    effort: null,
    effort_supported: false,
    busy: false,
    queued: 0,
    last_seq: 1,
    state: "idle",
    boot_id: "boot-b1",
    version: "0.100.0",
    stale: false,
  }}, true);
  assert.strictEqual(
    notifyCurrentSurfaceAttention("ev:105", "beta", "fresh for beta"),
    true,
    "sessionStorage dedup keys must be scoped per surface_id"
  );
  assert.strictEqual(firedNotifications.length, 1);
}})().catch(err => {{
  console.error(err);
  process.exit(1);
}});
"##
    );
    run_surface_script(&run3);
}

#[test]
fn more_menu_declutters_top_bar_closes_on_outside_click_and_escape_and_keeps_controls_working() {
    let html = load_surface_html();

    for needle in [
        "id=\"more-menu-btn\"",
        "aria-haspopup=\"menu\"",
        "aria-expanded=\"false\"",
        "aria-controls=\"more-menu-popover\"",
        "title=\"More options\"",
        "id=\"more-menu-popover\"",
        "id=\"usage-link\"",
        "href=\"/usage\"",
        "id=\"notif-toggle\"",
        "id=\"tour-btn\"",
    ] {
        assert!(html.contains(needle), "surface HTML must contain {needle}");
    }

    let popover_idx = html
        .find("id=\"more-menu-popover\"")
        .expect("more-menu-popover must exist");
    let popover_end = html[popover_idx..]
        .find("</div>")
        .map(|i| popover_idx + i)
        .expect("more-menu-popover must close");
    let popover_html = &html[popover_idx..popover_end];
    for id in [
        "id=\"usage-link\"",
        "id=\"notif-toggle\"",
        "id=\"tour-btn\"",
    ] {
        assert!(
            popover_html.contains(id),
            "{id} must live inside #more-menu-popover"
        );
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    title: "",
    focused: false,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    contains(other) {
      return other === el || el.children.includes(other);
    },
    focus() { el.focused = true; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
    getBoundingClientRect() { return { top: 10, left: 10, right: 40, bottom: 38, width: 30, height: 28 }; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const docListeners = new Map();
const localMap = new Map();

global.window = {
  innerWidth: 1200,
  innerHeight: 800,
  location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", pathname: "/", search: "", hash: "" },
  localStorage: {
    getItem(k) { return localMap.has(k) ? localMap.get(k) : null; },
    setItem(k, v) { localMap.set(k, String(v)); },
    removeItem(k) { localMap.delete(k); },
  },
  addEventListener() {},
  focus() {},
};
global.localStorage = global.window.localStorage;

class FakeNotification {
  constructor() {}
  static get permission() { return "granted"; }
  static async requestPermission() { return "granted"; }
}
global.Notification = FakeNotification;
global.window.Notification = FakeNotification;

global.document = {
  title: "",
  visibilityState: "visible",
  hasFocus() { return true; },
  getElementById(id) { return getEl(id); },
  querySelector(sel) {
    if (sel === "#more-menu-btn") return getEl("more-menu-btn");
    return null;
  },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener(t, fn) {
    if (!docListeners.has(t)) docListeners.set(t, []);
    docListeners.get(t).push(fn);
  },
  dispatch(t, evt) {
    for (const fn of docListeners.get(t) || []) fn(evt);
  },
};

const wrap = getEl("more-menu-wrap");
const moreBtn = getEl("more-menu-btn");
const popover = getEl("more-menu-popover");
const notifBtn = getEl("notif-toggle");
const tourBtn = getEl("tour-btn");
popover.hidden = true;
wrap.children.push(moreBtn, popover, notifBtn, tourBtn);

bindEvents();

assert.strictEqual(popover.hidden, true, "more menu popover must start hidden");
assert.strictEqual(moreBtn.getAttribute("aria-expanded"), "false");

moreBtn.dispatch("click");
assert.strictEqual(popover.hidden, false, "clicking #more-menu-btn must open #more-menu-popover");
assert.strictEqual(moreBtn.getAttribute("aria-expanded"), "true");

const outsideTarget = makeEl("outside", "div");
document.dispatch("click", { target: outsideTarget });
assert.strictEqual(popover.hidden, true, "outside click must close #more-menu-popover");
assert.strictEqual(moreBtn.getAttribute("aria-expanded"), "false");

moreBtn.dispatch("click");
assert.strictEqual(popover.hidden, false);
moreBtn.focused = false;
let escPrevented = false;
handleGlobalKeydown({
  key: "Escape",
  code: "Escape",
  target: document.body || outsideTarget,
  preventDefault() { escPrevented = true; },
});
assert.strictEqual(escPrevented, true, "Escape must handle open #more-menu-popover");
assert.strictEqual(popover.hidden, true, "Escape must close #more-menu-popover");
assert.strictEqual(moreBtn.getAttribute("aria-expanded"), "false");
assert.strictEqual(moreBtn.focused, true, "Escape must return focus to #more-menu-btn");

(async () => {
  moreBtn.dispatch("click");
  await toggleDesktopNotifications();
  assert.strictEqual(notifBtn.getAttribute("data-notif"), "on", "#notif-toggle must enable desktop notifications");
  assert.strictEqual(notifBtn.getAttribute("aria-pressed"), "true");
  await toggleDesktopNotifications();
  assert.strictEqual(notifBtn.getAttribute("data-notif"), "off");
  assert.strictEqual(notifBtn.getAttribute("aria-pressed"), "false");

  tourBtn.dispatch("click");
  assert.strictEqual(welcomeTourOpen, true, "#tour-btn inside more menu must start welcome tour");
  assert.strictEqual(popover.hidden, true, "launching tour from more menu must close popover");
  assert.strictEqual(
    findWelcomeTourTarget("#tour-btn"),
    moreBtn,
    "tour target lookup for #tour-btn must resolve to #more-menu-btn"
  );
  assert.strictEqual(
    findWelcomeTourTarget("#notif-toggle"),
    moreBtn,
    "tour target lookup for #notif-toggle must resolve to #more-menu-btn"
  );
  const targetSelectors = WELCOME_TOUR_STEPS.map(s => s.selector);
  assert.ok(!targetSelectors.includes("#tour-btn") && !targetSelectors.includes("#notif-toggle"));
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn chat_jump_latest_pill_tracks_scroll_marks_unread_and_jumps_to_bottom() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"chat-jump-latest\"") && html.contains("chat-jump-latest"),
        "surface HTML must define #chat-jump-latest"
    );

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    scrollHeight: 1000,
    scrollTop: 800,
    clientHeight: 200,
    dataset: {},
    style: {},
    children: [],
    parentNode: null,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    appendChild(child) {
      child.parentNode = el;
      if (!el.children.includes(child)) el.children.push(child);
      return child;
    },
    insertBefore(child, ref) {
      child.parentNode = el;
      const idx = ref ? el.children.indexOf(ref) : -1;
      if (idx === -1) el.children.push(child);
      else el.children.splice(idx, 0, child);
      return child;
    },
    remove() {
      if (el.parentNode) {
        const idx = el.parentNode.children.indexOf(el);
        if (idx !== -1) el.parentNode.children.splice(idx, 1);
        el.parentNode = null;
      }
    },
    scrollToCalls: [],
    scrollTo(opts) {
      el.scrollToCalls.push(opts);
      el.scrollTop = opts.top;
    },
    querySelector(sel) {
      if (sel === '[data-streaming-draft="1"]') {
        return el.children.find(c => c.getAttribute("data-streaming-draft") === "1") || null;
      }
      return null;
    },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

global.window = {
  location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", pathname: "/", search: "", hash: "" },
  addEventListener() {},
};
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    const node = makeEl("", tag);
    if (String(tag || "").toLowerCase() === "template") {
      let raw = "";
      node.content = { firstElementChild: null };
      Object.defineProperty(node, "innerHTML", {
        get() { return raw; },
        set(v) {
          raw = String(v);
          const child = makeEl("", "div");
          child.innerHTML = raw;
          const seqMatch = raw.match(/data-seq="([^"]+)"/);
          if (seqMatch) child.setAttribute("data-seq", seqMatch[1]);
          node.content.firstElementChild = child;
        },
      });
    }
    return node;
  },
  addEventListener() {},
};

const thread = getEl("conversation-thread");
const jumpBtn = getEl("chat-jump-latest");
jumpBtn.hidden = true;

bindEvents();

thread.scrollHeight = 1000;
thread.clientHeight = 200;
thread.scrollTop = 700;
thread.dispatch("scroll");
assert.strictEqual(jumpBtn.hidden, true, "100px from bottom must stay hidden");

thread.scrollTop = 650;
thread.dispatch("scroll");
assert.strictEqual(jumpBtn.hidden, false, "> 120px from bottom must show #chat-jump-latest");
assert.strictEqual(jumpBtn.classList.contains("has-unread"), false);
assert.strictEqual(jumpBtn.textContent, "\u2193 Latest");

applyLogEntries([
  { seq: 1, ts: 1700000001, kind: "turn", n: 1, text: "Fresh response", input_tokens: 10, output_tokens: 5, cost_usd: 0.001 },
], { isReplay: false });
assert.strictEqual(jumpBtn.hidden, false, "new output while scrolled up must keep pill visible");
assert.strictEqual(jumpBtn.classList.contains("has-unread"), true, "new output must add .has-unread");
assert.strictEqual(jumpBtn.textContent, "\u2193 New output");

jumpBtn.dispatch("click");
assert.strictEqual(thread.scrollToCalls.length, 1, "clicking pill must smoothly scroll thread to bottom");
assert.strictEqual(thread.scrollToCalls[0].behavior, "smooth");
assert.strictEqual(thread.scrollToCalls[0].top, thread.scrollHeight);
assert.strictEqual(jumpBtn.hidden, true, "clicking pill must hide it");
assert.strictEqual(jumpBtn.classList.contains("has-unread"), false, "clicking pill must clear .has-unread");

thread.scrollTop = 500;
thread.dispatch("scroll");
assert.strictEqual(jumpBtn.hidden, false);
assert.strictEqual(jumpBtn.classList.contains("has-unread"), false);

handleStreamTurnStart({ turn_id: 12 });
handleStreamTextDelta({ turn_id: 12, delta: "streaming chunk", text: "streaming chunk" });
renderStreamingDraftNow();
assert.strictEqual(jumpBtn.classList.contains("has-unread"), true, "streamed tokens while scrolled up must add .has-unread");
assert.strictEqual(jumpBtn.textContent, "\u2193 New output");
"##;
    run_surface_script(harness);
}

#[test]
fn workspace_rail_defaults_collapsed_toggles_via_button_shortcut_and_palette_persists_and_lists_surfaces(
) {
    let html = load_surface_html();
    for needle in [
        "id=\"workspace-rail\"",
        "id=\"workspace-rail-toggle\"",
        "id=\"workspace-rail-list\"",
        "blyte.workspaceRailOpen",
        "Toggle workspace rail",
    ] {
        assert!(
            html.contains(needle),
            "surface HTML/JS must contain {needle}"
        );
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: id === "workspace-rail",
    disabled: false,
    value: "",
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const localMap = new Map();
const navigatedTo = [];

global.navigator = { platform: "MacIntel", userAgent: "Macintosh" };
global.window = {
  location: {
    origin: "http://127.0.0.1:4100",
    href: "http://127.0.0.1:4100/",
    pathname: "/",
    search: "",
    hash: "",
    assign(url) { navigatedTo.push(url); },
  },
  localStorage: {
    getItem(k) { return localMap.has(k) ? localMap.get(k) : null; },
    setItem(k, v) { localMap.set(k, String(v)); },
    removeItem(k) { localMap.delete(k); },
  },
  addEventListener() {},
};
global.localStorage = global.window.localStorage;

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};

const sampleSurfaces = [
  { id: "s1", name: "alpha-api", root: "/repo/alpha", branch: "main", state: "working", doing: "editing", current: true, url: "http://127.0.0.1:4100/", error: null },
  { id: "s2", name: "beta-web", root: "/repo/beta", branch: "main", state: "replied", doing: "idle", current: false, url: "http://127.0.0.1:4101/#token=beta", error: null },
  { id: "s3", name: "gamma-ops", root: "/repo/gamma", branch: "main", state: "approval", doing: "waiting", current: false, url: "http://127.0.0.1:4102/#token=gamma", error: null },
  { id: "s4", name: "delta-docs", root: "/repo/delta", branch: "main", state: "idle", doing: "idle", current: false, url: "http://127.0.0.1:4103/#token=delta", error: null },
];

global.fetch = async (url) => {
  if (String(url) === "/api/surfaces") {
    return { ok: true, status: 200, async json() { return { surfaces: sampleSurfaces, stopped: [], folders: [] }; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

(async () => {
  surfaceToken = "tok-rail";
  pollingStopped = false;
  bindEvents();

  const rail = getEl("workspace-rail");
  const toggleBtn = getEl("workspace-rail-toggle");
  const railList = getEl("workspace-rail-list");

  assert.strictEqual(rail.hidden, true, "workspace rail must be collapsed by default");
  assert.strictEqual(toggleBtn.getAttribute("aria-pressed"), "false");

  toggleBtn.dispatch("click");
  assert.strictEqual(rail.hidden, false, "clicking toggle must open workspace rail");
  assert.strictEqual(toggleBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(localMap.get("blyte.workspaceRailOpen"), "1", "open state must persist to localStorage");

  await refreshSurfacesInBackground({ force: true });
  assert.strictEqual(state.surfacesList.length, 4, "state.surfacesList must sync from /api/surfaces");
  assert.ok(railList.innerHTML.includes("alpha-api") && railList.innerHTML.includes("is-active"));
  assert.ok(railList.innerHTML.includes("workspace-rail-dot-working"));
  assert.ok(railList.innerHTML.includes("workspace-rail-dot-replied"));
  assert.ok(railList.innerHTML.includes("workspace-rail-dot-approval"));
  assert.ok(railList.innerHTML.includes("workspace-rail-dot-idle"));
  assert.ok(railList.innerHTML.includes('data-rail-surface-url="http://127.0.0.1:4101/#token=beta"'));

  const fakeItem = { disabled: false, dataset: { railSurfaceUrl: "http://127.0.0.1:4101/#token=beta" } };
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-surface-url]" ? fakeItem : null; } },
  });
  assert.strictEqual(
    global.window.location.href,
    "http://127.0.0.1:4101/#token=beta&rail=1",
    "clicking another surface in rail must navigate in same tab while preserving rail state"
  );

  setInspectorCollapsed(true);
  navigateToSurface("http://127.0.0.1:4102/#token=gamma");
  assert.strictEqual(
    global.window.location.href,
    "http://127.0.0.1:4102/#token=gamma&rail=1&inspector=1",
    "navigating must preserve both rail and inspector collapsed states"
  );

  setWorkspaceRailOpen(false);
  setInspectorCollapsed(false);
  navigateToSurface("http://127.0.0.1:4103/#token=delta");
  assert.strictEqual(
    global.window.location.href,
    "http://127.0.0.1:4103/#token=delta&rail=0&inspector=0",
    "explicitly closing rail/re-expanding inspector must propagate rail=0 and inspector=0"
  );

  setWorkspaceRailOpen(true);
  global.window.location.hash = "#token=abc&rail=0&inspector=1";
  assert.strictEqual(consumeHashParam("rail"), "0");
  assert.strictEqual(consumeHashParam("inspector"), "1");

  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: { platform: "MacIntel", userAgent: "MacIntel" },
  });

  let prevented = false;
  handleGlobalKeydown({
    key: "\\",
    code: "Backslash",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: { tagName: "DIV" },
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, true, "Cmd+\\ must toggle rail on macOS");
  assert.strictEqual(rail.hidden, true);
  assert.strictEqual(localMap.get("blyte.workspaceRailOpen"), "0");

  prevented = false;
  handleGlobalKeydown({
    key: "\\",
    code: "Backslash",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: { tagName: "TEXTAREA" },
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, false, "Cmd+\\ inside textarea must not toggle workspace rail");
  assert.strictEqual(rail.hidden, true);

  const items = buildCommandPaletteItems();
  const railCmd = items.find(i => i.title === "Toggle workspace rail");
  assert.ok(railCmd, "Command Palette must include 'Toggle workspace rail'");
  railCmd.run();
  assert.strictEqual(rail.hidden, false, "palette action must toggle workspace rail open");
  assert.strictEqual(localMap.get("blyte.workspaceRailOpen"), "1");

  workspaceRailOpen = false;
  workspaceRailOpen = readWorkspaceRailPref();
  renderWorkspaceRail();
  assert.strictEqual(rail.hidden, false, "reading localStorage preference must restore open rail");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn harness_notice_renders_review_accept_and_open_pr_action_chips() {
    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    focused: false,
    scrolledIntoView: false,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    focus() { el.focused = true; },
    scrollIntoView() { el.scrolledIntoView = true; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const reviewCard = makeEl("card-r42", "div");
reviewCard.closest = (sel) => sel.includes(".exception-card") ? reviewCard : null;
const queueEl = getEl("queue");
queueEl.querySelector = (sel) => sel.includes("R-42") ? reviewCard : null;
queueEl.querySelectorAll = () => [];

global.CSS = { escape(s) { return String(s); } };
global.window = {
  location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", pathname: "/", search: "", hash: "" },
  addEventListener() {},
};
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};

const decisionCalls = [];
global.fetch = async (url, opts) => {
  const s = String(url);
  if (s.includes("/decision")) {
    decisionCalls.push({ url: s, body: JSON.parse(opts.body) });
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          seq: 99,
          decision: {
            run: "R-42",
            action: "accept",
            note: null,
            conversation_message: "Accepted R-42",
          },
        };
      },
    };
  }
  if (s === "/api/runs") {
    return { ok: true, status: 200, async json() { return { runs: [], running: [], combined: [] }; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

(async () => {
  surfaceToken = "tok-notice";
  liveRuns = {
    runs: [
      {
        key: "R-42",
        id: "R-42",
        task: "Fix auth",
        status: "review_flagged",
        group: "auth",
      },
    ],
    running: [],
    combined: [],
  };

  const flaggedHtml = renderEntry({
    seq: 10,
    ts: 1700000100,
    kind: "user_message",
    source: "harness",
    event_kind: "review_flagged",
    reports: [],
    queued: false,
    text: "Run R-42 passed its check but review flagged it. PR: https://github.com/acme/blyte/pull/128",
  });

  assert.ok(flaggedHtml.includes('class="notice-actions"'), flaggedHtml);
  assert.ok(flaggedHtml.includes('data-notice-action="review"') && flaggedHtml.includes('data-notice-run-id="R-42"'), flaggedHtml);
  assert.ok(flaggedHtml.includes('data-notice-action="accept"') && flaggedHtml.includes('data-notice-run-id="R-42"'), flaggedHtml);
  assert.ok(
    flaggedHtml.includes('href="https://github.com/acme/blyte/pull/128"') &&
    flaggedHtml.includes('target="_blank"') &&
    flaggedHtml.includes('rel="noopener noreferrer"') &&
    flaggedHtml.includes(">Open PR #128<"),
    flaggedHtml
  );

  const originBodyHtml = renderEntry({
    seq: 11,
    ts: 1700000105,
    kind: "user_message",
    reports: [],
    queued: false,
    body: { origin: "harness" },
    text: "Opened pull request https://github.com/acme/blyte/pull/205 for review.",
  });
  assert.ok(originBodyHtml.includes("entry-harness"), "entry.body.origin === 'harness' must render as harness notice");
  assert.ok(originBodyHtml.includes(">Open PR #205<"), originBodyHtml);

  const reviewChip = makeEl("chip-review", "button");
  reviewChip.dataset = { noticeAction: "review", noticeRunId: "R-42" };
  const handledReview = handleNoticeActionClick({
    target: { closest(sel) { return sel === "[data-notice-action]" ? reviewChip : null; } },
  });
  assert.strictEqual(handledReview, true);
  assert.strictEqual(mode, "review", "Review chip must switch to Review tab");
  assert.strictEqual(reviewCard.classList.contains("review-card-highlight"), true, "Review chip must highlight card");
  assert.strictEqual(reviewCard.focused, true, "Review chip must focus card");

  const acceptChip = makeEl("chip-accept", "button");
  acceptChip.dataset = { noticeAction: "accept", noticeRunId: "R-42" };
  acceptChip.textContent = "Accept";
  const handledAccept = handleNoticeActionClick({
    target: { closest(sel) { return sel === "[data-notice-action]" ? acceptChip : null; } },
  });
  assert.strictEqual(handledAccept, true);
  await new Promise(r => setTimeout(r, 10));
  assert.strictEqual(decisionCalls.length, 1, "Accept chip must call review accept API");
  assert.strictEqual(decisionCalls[0].body.action, "accept");
  assert.strictEqual(acceptChip.textContent, "Accepted", "Accept chip must show done state");
  assert.strictEqual(acceptChip.classList.contains("is-done"), true);
  assert.strictEqual(acceptChip.disabled, true);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn shell_output_over_15_lines_collapses_to_last_10_lines_and_markdown_tables_have_sticky_headers() {
    let html = load_surface_html();
    assert!(
        html.contains(".md-table-wrap th")
            && html.contains("position: sticky;")
            && html.contains("top: 0;"),
        "surface CSS must style sticky headers on Markdown tables"
    );

    let harness = r##"
const assert = require("node:assert");

const shortOut = Array.from({ length: 15 }, (_, i) => "short-" + (i + 1)).join("\n");
const shortHtml = renderEntry({
  seq: 1,
  ts: 1700000001,
  kind: "shell_command",
  command: "seq 1 15",
  output: shortOut,
  exit_code: 0,
  duration_ms: 8,
  quiet: false,
});
assert.ok(!shortHtml.includes("shell-output-toggle"), "15-line output must not auto-collapse");
assert.ok(shortHtml.includes("short-1") && shortHtml.includes("short-15"));

const longLines = Array.from({ length: 22 }, (_, i) => "line-" + (i + 1));
const longOut = longLines.join("\n");
const longHtml = renderEntry({
  seq: 2,
  ts: 1700000002,
  kind: "shell_command",
  command: "cargo test",
  output: longOut,
  exit_code: 1,
  duration_ms: 42,
  quiet: false,
});
assert.ok(longHtml.includes("shell-output-toggle"), ">15-line output must render .shell-output-toggle");
assert.ok(longHtml.includes(">Show all 22 lines<"), longHtml);
assert.ok(longHtml.includes("line-13") && longHtml.includes("line-22"), "must preserve last 10 lines");
assert.ok(!longHtml.includes("line-1\n") && !longHtml.includes("line-12"), "must hide earlier lines when collapsed");

const classes = new Set(["shell-output", "shell-output-collapsed"]);
const outEl = {
  dataset: { shellOutputKey: "seq-2" },
  textContent: longLines.slice(-10).join("\n"),
  classList: {
    toggle(c, force) {
      const on = force === undefined ? !classes.has(c) : Boolean(force);
      if (on) classes.add(c); else classes.delete(c);
      return on;
    },
    contains(c) { return classes.has(c); },
  },
};
const attrs = new Map([["aria-expanded", "false"]]);
const toggleBtn = {
  dataset: { shellOutputKey: "seq-2" },
  textContent: "Show all 22 lines",
  setAttribute(k, v) { attrs.set(k, String(v)); },
  getAttribute(k) { return attrs.get(k); },
  closest(sel) {
    if (sel === "[data-shell-toggle-output]") return toggleBtn;
    if (sel === ".entry-shell") return { querySelector(q) { return q === ".shell-output" ? outEl : null; } };
    return null;
  },
};

assert.strictEqual(handleShellCardClick({ target: toggleBtn }), true);
assert.strictEqual(outEl.textContent, longOut, "expanding must reveal all 22 lines");
assert.strictEqual(toggleBtn.textContent, "Show less");
assert.strictEqual(toggleBtn.getAttribute("aria-expanded"), "true");

assert.strictEqual(handleShellCardClick({ target: toggleBtn }), true);
assert.strictEqual(outEl.textContent, longLines.slice(-10).join("\n"), "collapsing must restore last 10 lines");
assert.strictEqual(toggleBtn.textContent, "Show all 22 lines");
assert.strictEqual(toggleBtn.getAttribute("aria-expanded"), "false");

const mdHtml = renderReportMarkdown("| Col A | Col B |\n| --- | --- |\n| 1 | 2 |\n| 3 | 4 |");
assert.ok(mdHtml.includes("md-table-wrap"), "Markdown table must render inside .md-table-wrap: " + mdHtml);

(async () => {
  const copiedOutputs = [];
  Object.defineProperty(global, "navigator", {
    configurable: true,
    value: {
      clipboard: {
        async writeText(text) {
          copiedOutputs.push(text);
        },
      },
    },
  });

  const copyCollapsedBtn = {
    textContent: "Copy output",
    dataset: {},
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return copyCollapsedBtn;
      if (sel === ".entry-shell") return { querySelector(q) { return q === ".shell-output" ? outEl : null; } };
      return null;
    },
  };
  assert.strictEqual(handleShellCardClick({ target: copyCollapsedBtn }), true);
  await new Promise(r => setTimeout(r, 10));
  assert.deepStrictEqual(copiedOutputs, [longOut], "copying collapsed output must copy full stored output");
  assert.strictEqual(copyCollapsedBtn.textContent, "Copied");
  if (copyCollapsedBtn._flashTimer) clearTimeout(copyCollapsedBtn._flashTimer);

  const missingCardBtn = {
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return missingCardBtn;
      return null;
    },
  };
  assert.throws(
    () => handleShellCardClick({ target: missingCardBtn }),
    /\.entry-shell/,
    "copy output without .entry-shell ancestor must throw"
  );

  const missingOutElBtn = {
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return missingOutElBtn;
      if (sel === ".entry-shell") return { querySelector() { return null; } };
      return null;
    },
  };
  assert.throws(
    () => handleShellCardClick({ target: missingOutElBtn }),
    /\.shell-output/,
    "copy output without .shell-output element must throw"
  );

  const missingTextElBtn = {
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return missingTextElBtn;
      if (sel === ".entry-shell") return { querySelector(q) { return q === ".shell-output" ? { textContent: null } : null; } };
      return null;
    },
  };
  assert.throws(
    () => handleShellCardClick({ target: missingTextElBtn }),
    /textContent/,
    "copy output with null textContent must throw"
  );

  const emptyTextElBtn = {
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return emptyTextElBtn;
      if (sel === ".entry-shell") return { querySelector(q) { return q === ".shell-output" ? { textContent: "" } : null; } };
      return null;
    },
  };
  assert.throws(
    () => handleShellCardClick({ target: emptyTextElBtn }),
    /textContent/,
    "copy output with empty textContent must throw"
  );

  const missingStoredKeyBtn = {
    closest(sel) {
      if (sel === "[data-shell-copy-output]") return missingStoredKeyBtn;
      if (sel === ".entry-shell") {
        return {
          querySelector(q) {
            return q === ".shell-output"
              ? { dataset: { shellOutputKey: "seq-missing-999" }, textContent: "partial tail" }
              : null;
          },
        };
      }
      return null;
    },
  };
  assert.throws(
    () => handleShellCardClick({ target: missingStoredKeyBtn }),
    /seq-missing-999/,
    "copy output with missing stored shell output key must throw"
  );

  assert.deepStrictEqual(
    copiedOutputs,
    [longOut],
    "failed copy output attempts must never write to clipboard"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn queued_cards_render_cancel_button_and_post_cancel_endpoint() {
    let html = load_surface_html();
    for css_needle in [
        ".queued-cancel-btn",
        ".msg-cancelled-badge",
        ".shell-exit-cancelled",
        ".entry-queued-cancelled",
        ".queued-cancel-error",
    ] {
        assert!(
            html.contains(css_needle),
            "surface CSS must style {css_needle}"
        );
    }

    let harness = r##"
const assert = require("node:assert");

const ts = 1700000100;

const queuedUserHtml = renderEntry({
  seq: 21,
  ts,
  kind: "user_message",
  text: "follow up while busy",
  reports: [],
  queued: true,
});
assert.ok(
  queuedUserHtml.includes(
    '<span class="msg-queued-badge">queued</span><button type="button" class="queued-cancel-btn" data-cancel-seq="21" title="Cancel queued item">Cancel</button>'
  ),
  "queued user_message must render Cancel button right next to queued badge: " + queuedUserHtml
);

const notQueuedUserHtml = renderEntry({
  seq: 22,
  ts,
  kind: "user_message",
  text: "immediate message",
  reports: [],
  queued: false,
});
assert.ok(!notQueuedUserHtml.includes("queued-cancel-btn"), notQueuedUserHtml);

const clearedUserHtml = renderEntry(
  {
    seq: 21,
    ts,
    kind: "user_message",
    text: "now running",
    reports: [],
    queued: true,
  },
  { stillQueued: false }
);
assert.ok(!clearedUserHtml.includes("msg-queued-badge"), clearedUserHtml);
assert.ok(!clearedUserHtml.includes("queued-cancel-btn"), clearedUserHtml);

const queuedShellEntryHtml = renderEntry({
  seq: 31,
  ts,
  kind: "shell_command",
  command: "cargo test",
  queued: true,
  quiet: false,
});
assert.ok(
  queuedShellEntryHtml.includes(
    '<span class="shell-exit-pill shell-exit-queued">queued</span><button type="button" class="queued-cancel-btn" data-cancel-seq="31" title="Cancel queued item">Cancel</button>'
  ),
  "queued shell_command entry must render Cancel button next to queued pill: " + queuedShellEntryHtml
);

const queuedQuietShellEntryHtml = renderEntry({
  seq: 32,
  ts,
  kind: "shell_command",
  command: "git status",
  queued: true,
  quiet: true,
});
assert.ok(queuedQuietShellEntryHtml.includes("shell-exit-quiet"), queuedQuietShellEntryHtml);
assert.ok(queuedQuietShellEntryHtml.includes('data-cancel-seq="32"'), queuedQuietShellEntryHtml);

const finishedShellHtml = renderEntry({
  seq: 33,
  ts,
  kind: "shell_command",
  command: "git status",
  exit_code: 0,
  output: "clean\n",
  duration_ms: 12,
  truncated: false,
  timed_out: false,
});
assert.ok(!finishedShellHtml.includes("queued-cancel-btn"), finishedShellHtml);

function makeDomNode(tag, className, attrsMap) {
  const attrs = new Map(Object.entries(attrsMap || {}));
  const classes = new Set((className || "").split(/\s+/).filter(Boolean));
  const node = {
    tagName: String(tag || "div").toUpperCase(),
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    scrollHeight: 0,
    style: {},
    parentNode: null,
    children: [],
    dataset: {},
    get className() {
      return Array.from(classes).join(" ");
    },
    set className(v) {
      classes.clear();
      for (const c of String(v || "").split(/\s+/).filter(Boolean)) classes.add(c);
    },
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      contains(c) { return classes.has(c); },
      toggle(c, force) {
        const on = force === undefined ? !classes.has(c) : Boolean(force);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    hasAttribute(k) { return attrs.has(k); },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) {
      child.parentNode = node;
      node.children.push(child);
      return child;
    },
    remove() {
      if (node.parentNode) {
        const idx = node.parentNode.children.indexOf(node);
        if (idx !== -1) node.parentNode.children.splice(idx, 1);
        node.parentNode = null;
      }
    },
    matches(sel) {
      for (const part of sel.split(",").map(s => s.trim())) {
        if (part.startsWith(".")) {
          if (classes.has(part.slice(1))) return true;
        } else if (part.startsWith("[") && part.endsWith("]")) {
          const inner = part.slice(1, -1);
          const eq = inner.indexOf("=");
          if (eq === -1) {
            if (attrs.has(inner)) return true;
          } else {
            const k = inner.slice(0, eq);
            const v = inner.slice(eq + 1).replace(/^"|"$/g, "");
            if (attrs.get(k) === v) return true;
          }
        }
      }
      return false;
    },
    closest(sel) {
      let cur = node;
      while (cur) {
        if (cur.matches(sel)) return cur;
        cur = cur.parentNode;
      }
      return null;
    },
    querySelectorAll(sel) {
      const out = [];
      function walk(n) {
        for (const ch of n.children) {
          if (ch.matches(sel)) out.push(ch);
          walk(ch);
        }
      }
      walk(node);
      return out;
    },
    querySelector(sel) {
      return node.querySelectorAll(sel)[0] || null;
    },
  };
  return node;
}

function buildQueuedMessageCard(seq) {
  const card = makeDomNode("div", "entry msg-line user", { "data-seq": String(seq) });
  const meta = makeDomNode("div", "msg-meta");
  const badge = makeDomNode("span", "msg-queued-badge");
  badge.textContent = "queued";
  const btn = makeDomNode("button", "queued-cancel-btn", {
    "data-cancel-seq": String(seq),
    title: "Cancel queued item",
  });
  btn.dataset.cancelSeq = String(seq);
  btn.textContent = "Cancel";
  meta.appendChild(badge);
  meta.appendChild(btn);
  card.appendChild(meta);
  return { card, meta, badge, btn };
}

function buildQueuedShellCard(seq, command) {
  const card = makeDomNode("div", "entry entry-shell shell-queued", {
    "data-seq": String(seq),
    "data-shell-queued": "1",
    "data-shell-command": command,
  });
  const header = makeDomNode("div", "shell-header");
  const meta = makeDomNode("span", "shell-meta");
  const badge = makeDomNode("span", "shell-exit-pill shell-exit-queued");
  badge.textContent = "queued";
  const btn = makeDomNode("button", "queued-cancel-btn", {
    "data-cancel-seq": String(seq),
    title: "Cancel queued item",
  });
  btn.dataset.cancelSeq = String(seq);
  btn.textContent = "Cancel";
  meta.appendChild(badge);
  meta.appendChild(btn);
  header.appendChild(meta);
  card.appendChild(header);
  return { card, meta, badge, btn };
}

(async () => {
  const threadEl = makeDomNode("div", "thread", { id: "conversation-thread" });
  const inputEl = makeDomNode("textarea", "", { id: "conversation-input" });
  inputEl.value = "";
  const sendBtn = makeDomNode("button", "", { id: "conversation-send" });
  const errEl = makeDomNode("div", "", { id: "composer-error" });

  const byId = {
    "conversation-thread": threadEl,
    "conversation-input": inputEl,
    "conversation-send": sendBtn,
    "composer-error": errEl,
  };
  global.window = {
    innerHeight: 800,
    addEventListener() {},
    location: { hash: "", pathname: "/", search: "" },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return byId[id] || null; },
    createElement(tag) {
      const el = makeDomNode(tag);
      Object.defineProperty(el, "firstElementChild", {
        get() {
          const child = makeDomNode("div");
          child.innerHTML = el.innerHTML;
          return child;
        },
      });
      return el;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  surfaceToken = "tok-cancel-test";
  pollingStopped = false;
  sessionBusy = true;
  sessionState = {
    session_id: "sess-1",
    repo: "demo",
    model: "m1",
    started_at: ts,
    effort: null,
    effort_supported: false,
    busy: true,
    queued: 2,
    last_seq: 40,
  };

  const fetchCalls = [];
  let resolveMsgCancel = null;
  global.fetch = (url, opts) => {
    const s = String(url);
    fetchCalls.push({ url: s, opts });
    if (s === "/api/session/queue/41/cancel") {
      return new Promise(resolve => {
        resolveMsgCancel = resolve;
      });
    }
    if (s === "/api/session/queue/1000000001/cancel") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() { return { cancelled: true, seq: 1000000001, queued: 0 }; },
      });
    }
    if (s === "/api/session/queue/42/cancel") {
      return Promise.resolve({
        ok: false,
        status: 409,
        async text() { return JSON.stringify({ error: "queued item already started or not found", cancelled: false }); },
      });
    }
    if (s === "/api/session/queue/43/cancel") {
      return Promise.resolve({
        ok: false,
        status: 500,
        async text() { return JSON.stringify({ error: "session locked" }); },
      });
    }
    if (s === "/api/session/queue/44/cancel") {
      return Promise.reject(new Error("network down"));
    }
    if (s === "/api/shell") {
      return Promise.resolve({
        ok: true,
        status: 202,
        async json() { return { seq: 1000000005, queued: true, command: "ls -la", quiet: false }; },
      });
    }
    if (s === "/api/session") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-1",
            repo: "demo",
            model: "m1",
            started_at: ts,
            effort: null,
            effort_supported: false,
            busy: true,
            queued: 0,
            last_seq: 45,
          };
        },
      });
    }
    throw new Error("unexpected fetch: " + s);
  };

  inputEl.value = "! ls -la";
  await submitMessage();
  assert.strictEqual(threadEl.children.length, 1, "202 /api/shell must insert queued shell card");
  assert.ok(
    threadEl.children[0].innerHTML.includes('class="queued-cancel-btn" data-cancel-seq="1000000005" title="Cancel queued item">Cancel</button>'),
    "202 /api/shell with numeric seq must render Cancel button: " + threadEl.children[0].innerHTML
  );
  threadEl.children.length = 0;
  queuedShellCards.length = 0;

  const msg41 = buildQueuedMessageCard(41);
  threadEl.appendChild(msg41.card);
  queuedUserSeqs.push(41);
  queuedReplies.push(createReply("queued msg", ts, 41));

  const handled41 = handleShellCardClick({
    target: msg41.btn,
    preventDefault() {},
    stopPropagation() {},
  });
  assert.strictEqual(handled41, true);
  assert.strictEqual(msg41.btn.disabled, true, "Cancel button must disable while cancelling");
  assert.strictEqual(msg41.btn.textContent, "Cancelling\u2026");

  const cancelReq41 = fetchCalls.find(c => c.url === "/api/session/queue/41/cancel");
  assert.ok(cancelReq41, "must POST /api/session/queue/41/cancel");
  assert.strictEqual(cancelReq41.opts.method, "POST");
  assert.strictEqual(cancelReq41.opts.headers["X-Blyte-Token"], "tok-cancel-test");

  resolveMsgCancel({
    ok: true,
    status: 200,
    async json() { return { cancelled: true, seq: 41, queued: 1 }; },
  });
  await new Promise(r => setTimeout(r, 15));

  assert.strictEqual(msg41.card.classList.contains("entry-queued-cancelled"), true, "200 OK must dim card");
  assert.strictEqual(msg41.card.getAttribute("data-queued-cancelled"), "1");
  assert.strictEqual(msg41.card.querySelector(".queued-cancel-btn"), null, "Cancel button must be removed on 200 OK");
  assert.strictEqual(msg41.card.querySelector(".msg-queued-badge"), null, "queued badge must be replaced on 200 OK");
  const cancelledBadge41 = msg41.card.querySelector(".msg-cancelled-badge");
  assert.ok(cancelledBadge41 && cancelledBadge41.textContent === "cancelled", "muted cancelled badge must appear");
  assert.strictEqual(queuedUserSeqs.includes(41), false, "cancelled seq must be removed from queuedUserSeqs");
  assert.strictEqual(queuedReplies.some(r => r.userSeq === 41), false, "cancelled reply must be removed from queuedReplies");
  assert.ok(fetchCalls.some(c => c.url === "/api/session"), "200 OK must trigger state refresh");

  const shell1 = buildQueuedShellCard(1000000001, "cargo test");
  threadEl.appendChild(shell1.card);
  queuedShellCards.push({ command: "cargo test", seq: 1000000001, el: shell1.card });

  handleShellCardClick({
    target: shell1.btn,
    preventDefault() {},
    stopPropagation() {},
  });
  await new Promise(r => setTimeout(r, 15));

  const shellCancelReq = fetchCalls.find(c => c.url === "/api/session/queue/1000000001/cancel");
  assert.ok(shellCancelReq, "shell Cancel must POST /api/session/queue/1000000001/cancel");
  assert.strictEqual(shellCancelReq.opts.headers["X-Blyte-Token"], "tok-cancel-test");
  assert.strictEqual(shell1.card.classList.contains("shell-cancelled"), true);
  assert.strictEqual(shell1.card.classList.contains("entry-queued-cancelled"), true);
  assert.strictEqual(shell1.card.classList.contains("shell-queued"), false);
  assert.strictEqual(shell1.card.hasAttribute("data-shell-queued"), false);
  assert.strictEqual(shell1.card.querySelector(".queued-cancel-btn"), null);
  const cancelledShellPill = shell1.card.querySelector(".shell-exit-cancelled");
  assert.ok(cancelledShellPill && cancelledShellPill.textContent === "cancelled");
  assert.strictEqual(queuedShellCards.length, 0);

  const msg42 = buildQueuedMessageCard(42);
  threadEl.appendChild(msg42.card);
  await cancelQueuedItem(42, msg42.btn);
  assert.strictEqual(msg42.card.querySelector(".msg-queued-badge"), null, "409 must remove queued badge");
  assert.strictEqual(msg42.card.querySelector(".queued-cancel-btn"), null, "409 must remove Cancel button");
  assert.strictEqual(msg42.card.querySelector(".msg-cancelled-badge"), null, "409 must not mark cancelled");
  assert.strictEqual(msg42.card.querySelector(".queued-cancel-error"), null, "409 must not show noisy error");

  const msg43 = buildQueuedMessageCard(43);
  threadEl.appendChild(msg43.card);
  await cancelQueuedItem(43, msg43.btn);
  assert.strictEqual(msg43.btn.disabled, false, "500 error must re-enable Cancel button");
  assert.strictEqual(msg43.btn.textContent, "Cancel");
  const err43 = msg43.card.querySelector(".queued-cancel-error");
  assert.ok(err43 && !err43.hidden && err43.textContent.includes("session locked"), "500 error must show inline error");

  const msg44 = buildQueuedMessageCard(44);
  threadEl.appendChild(msg44.card);
  await cancelQueuedItem(44, msg44.btn);
  assert.strictEqual(msg44.btn.disabled, false, "network error must re-enable Cancel button");
  assert.strictEqual(msg44.btn.textContent, "Cancel");
  const err44 = msg44.card.querySelector(".queued-cancel-error");
  assert.ok(err44 && !err44.hidden && err44.textContent.includes("network down"), "network error must show inline error");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn queued_cancelled_replay_and_live_updates_transition_cards_without_extra_bubble() {
    let harness = r##"
const assert = require("node:assert");

function makeRenderedCard(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const classMatch = html.match(/^<div class="([^"]*)"/);
  const classes = new Set((classMatch ? classMatch[1] : "").split(/\s+/).filter(Boolean));
  const attrs = new Map();
  if (seqMatch) attrs.set("data-seq", seqMatch[1]);
  if (html.includes('data-queued-cancelled="1"')) attrs.set("data-queued-cancelled", "1");
  if (html.includes('data-shell-queued="1"')) attrs.set("data-shell-queued", "1");
  if (html.includes('data-shell-command="')) attrs.set("data-shell-command", "1");

  const subElements = [];
  function makeSub(className, text) {
    const subClasses = new Set(className.split(/\s+/).filter(Boolean));
    const sub = {
      textContent: text,
      removed: false,
      get className() { return Array.from(subClasses).join(" "); },
      set className(v) {
        subClasses.clear();
        for (const c of String(v || "").split(/\s+/).filter(Boolean)) subClasses.add(c);
      },
      classList: {
        add(c) { subClasses.add(c); },
        remove(c) { subClasses.delete(c); },
        contains(c) { return subClasses.has(c); },
      },
      remove() { sub.removed = true; },
    };
    subElements.push(sub);
    return sub;
  }

  if (html.includes('class="msg-queued-badge"')) makeSub("msg-queued-badge", "queued");
  if (html.includes('class="msg-cancelled-badge"')) makeSub("msg-cancelled-badge", "cancelled");
  if (html.includes('shell-exit-queued')) makeSub("shell-exit-pill shell-exit-queued", "queued");
  if (html.includes('shell-exit-cancelled')) makeSub("shell-exit-pill shell-exit-cancelled", "cancelled");
  if (html.includes('class="queued-cancel-btn"')) makeSub("queued-cancel-btn", "Cancel");

  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    get className() { return Array.from(classes).join(" "); },
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    hasAttribute(k) { return attrs.has(k); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    removeAttribute(k) { attrs.delete(k); },
    querySelectorAll(sel) {
      const wanted = sel.split(",").map(s => s.trim().replace(/^\./, ""));
      return subElements.filter(s => !s.removed && wanted.some(w => s.classList.contains(w)));
    },
    querySelector(sel) {
      return this.querySelectorAll(sel)[0] || null;
    },
  };
}

function makeContainer() {
  return {
    children: [],
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      const m = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (m) return this.children.find(c => c.seq === m[1]) || null;
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const threadEl = makeContainer();
const activityEl = makeContainer();

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) {
    if (id === "conversation-thread") return threadEl;
    if (id === "activity") return activityEl;
    return null;
  },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = String(v); },
        get content() {
          const trimmed = this._inner.trim();
          return { firstElementChild: trimmed ? makeRenderedCard(trimmed) : null };
        },
      };
    }
    return {};
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};

const ts = 1700000200;

assert.strictEqual(
  renderEntry({ seq: 99, ts, kind: "queued_cancelled", target_seq: 2 }),
  "",
  "renderEntry must return empty string for wire queued_cancelled"
);
assert.strictEqual(
  renderEntry({ seq: 100, ts, body: { kind: "queued_cancelled", seq: 2 } }),
  "",
  "renderEntry must return empty string for nested body queued_cancelled"
);

applyLogEntries(
  [
    { seq: 1, ts, kind: "user_message", text: "active prompt", reports: [], queued: false },
    { seq: 2, ts: ts + 1, kind: "user_message", text: "cancelled queued prompt", reports: [], queued: true },
    { seq: 3, ts: ts + 2, kind: "queued_cancelled", target_seq: 2 },
    { seq: 4, ts: ts + 3, kind: "shell_command", command: "cargo test", queued: true, quiet: false },
    { seq: 5, ts: ts + 4, body: { kind: "queued_cancelled", seq: 4 } },
    { seq: 6, ts: ts + 5, kind: "user_message", text: "still queued prompt", reports: [], queued: true },
  ],
  { isReplay: true }
);

assert.deepStrictEqual(
  threadEl.children.map(c => c.seq),
  ["1", "2", "4", "6"],
  "queued_cancelled entries must not render as separate bubbles"
);

const card2 = threadEl.querySelector('[data-seq="2"]');
assert.ok(card2.html.includes('<span class="msg-cancelled-badge">cancelled</span>'), card2.html);
assert.ok(card2.html.includes("entry-queued-cancelled"), card2.html);
assert.ok(!card2.html.includes("msg-queued-badge"), card2.html);
assert.ok(!card2.html.includes("queued-cancel-btn"), card2.html);

const card4 = threadEl.querySelector('[data-seq="4"]');
assert.ok(card4.html.includes('<span class="shell-exit-pill shell-exit-cancelled">cancelled</span>'), card4.html);
assert.ok(card4.html.includes("entry-queued-cancelled"), card4.html);
assert.ok(!card4.html.includes("shell-exit-queued"), card4.html);
assert.ok(!card4.html.includes("queued-cancel-btn"), card4.html);

const card6 = threadEl.querySelector('[data-seq="6"]');
assert.ok(card6.html.includes('<span class="msg-queued-badge">queued</span>'), card6.html);
assert.ok(card6.html.includes('data-cancel-seq="6"'), card6.html);
assert.deepStrictEqual(queuedUserSeqs, [6], "cancelled queued messages must not remain in queuedUserSeqs");

applyLogEntries(
  [{ seq: 7, ts: ts + 6, kind: "user_message", text: "live queued then cancelled", reports: [], queued: true }],
  { isReplay: false }
);
const card7 = threadEl.querySelector('[data-seq="7"]');
assert.ok(card7.querySelector(".msg-queued-badge"), "live queued message must start with queued badge");
assert.ok(card7.querySelector(".queued-cancel-btn"), "live queued message must start with Cancel button");
assert.deepStrictEqual(queuedUserSeqs, [6, 7]);

applyLogEntries(
  [{ seq: 8, ts: ts + 7, kind: "queued_cancelled", target_seq: 7 }],
  { isReplay: false }
);
assert.strictEqual(threadEl.children.length, 5, "live queued_cancelled must not add a bubble");
assert.strictEqual(card7.classList.contains("entry-queued-cancelled"), true);
assert.strictEqual(card7.querySelector(".queued-cancel-btn"), null, "live queued_cancelled must remove Cancel button");
assert.strictEqual(card7.querySelector(".msg-queued-badge"), null, "live queued_cancelled must remove queued badge");
const card7Cancelled = card7.querySelector(".msg-cancelled-badge");
assert.ok(card7Cancelled && card7Cancelled.textContent === "cancelled");
assert.deepStrictEqual(queuedUserSeqs, [6]);

applyLogEntries(
  [{ seq: 9, ts: ts + 8, kind: "idle", turns: 1, cost_usd: null, seconds: 1.0 }],
  { isReplay: false }
);
assert.strictEqual(card6.querySelector(".msg-queued-badge"), null, "starting queued item must remove queued badge");
assert.strictEqual(card6.querySelector(".queued-cancel-btn"), null, "starting queued item must hide Cancel button");
assert.deepStrictEqual(queuedUserSeqs, []);
"##;
    run_surface_script(harness);
}

#[test]
fn inspector_pane_toggles_via_button_shortcut_palette_persists_and_auto_expands() {
    let html = load_surface_html();
    for needle in [
        "id=\"inspector-toggle\"",
        "aria-controls=\"map-pane\"",
        "title=\"Toggle inspector pane (Cmd+.)\"",
        "id=\"map-pane\"",
        "blyte.inspectorCollapsed",
        "Toggle inspector pane",
        ".shell.inspector-collapsed",
        "max-width: 820px;",
        "margin-inline: auto;",
    ] {
        assert!(
            html.contains(needle),
            "surface HTML/CSS/JS must contain {needle}"
        );
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    scrollTop: 0,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
    scrollIntoView() {},
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const localMap = new Map();
let platform = "MacIntel";

Object.defineProperty(global, "navigator", {
  configurable: true,
  value: {
    get platform() { return platform; },
    userAgent: "",
  },
});

global.window = {
  location: { pathname: "/", search: "", hash: "" },
  localStorage: {
    getItem(k) { return localMap.has(k) ? localMap.get(k) : null; },
    setItem(k, v) { localMap.set(k, String(v)); },
    removeItem(k) { localMap.delete(k); },
  },
  addEventListener() {},
};
global.localStorage = global.window.localStorage;

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector(sel) {
    if (sel === ".shell") return getEl("app");
    if (sel === ".pane-right") return getEl("map-pane");
    return null;
  },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};

global.fetch = async () => ({
  ok: true,
  status: 200,
  async json() {
    return { groups: [], units: [], edges: [], structures: [], unparsed: [], unresolved: [] };
  },
});

(async () => {
  surfaceToken = "tok-inspector";
  pollingStopped = false;
  bindEvents();

  const shell = getEl("app");
  const mapPane = getEl("map-pane");
  const toggleBtn = getEl("inspector-toggle");

  assert.strictEqual(inspectorCollapsed, false, "inspector must default to expanded when unset");
  assert.strictEqual(mapPane.hidden, false);
  assert.strictEqual(shell.classList.contains("inspector-collapsed"), false);
  assert.strictEqual(toggleBtn.getAttribute("aria-pressed"), "true");

  toggleBtn.dispatch("click");
  assert.strictEqual(inspectorCollapsed, true);
  assert.strictEqual(mapPane.hidden, true, "clicking #inspector-toggle must collapse #map-pane");
  assert.strictEqual(shell.classList.contains("inspector-collapsed"), true);
  assert.strictEqual(toggleBtn.getAttribute("aria-pressed"), "false");
  assert.strictEqual(localMap.get("blyte.inspectorCollapsed"), "1", "collapsed state must persist to localStorage");

  let prevented = false;
  handleGlobalKeydown({
    key: ".",
    code: "Period",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: { tagName: "TEXTAREA" },
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, true, "Cmd+. must toggle inspector pane on macOS");
  assert.strictEqual(inspectorCollapsed, false);
  assert.strictEqual(mapPane.hidden, false);
  assert.strictEqual(shell.classList.contains("inspector-collapsed"), false);
  assert.strictEqual(toggleBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(localMap.get("blyte.inspectorCollapsed"), "0");

  platform = "Linux x86_64";
  prevented = false;
  handleGlobalKeydown({
    key: ".",
    code: "Period",
    metaKey: false,
    ctrlKey: true,
    altKey: false,
    shiftKey: false,
    target: { tagName: "DIV" },
    preventDefault() { prevented = true; },
  });
  assert.strictEqual(prevented, true, "Ctrl+. must toggle inspector pane on non-macOS");
  assert.strictEqual(inspectorCollapsed, true);
  assert.strictEqual(mapPane.hidden, true);
  assert.strictEqual(localMap.get("blyte.inspectorCollapsed"), "1");

  const items = buildCommandPaletteItems();
  const toggleCmd = items.find(i => i.title === "Toggle inspector pane");
  assert.ok(toggleCmd, "Command Palette must include 'Toggle inspector pane'");
  toggleCmd.run();
  assert.strictEqual(inspectorCollapsed, false, "palette action must expand inspector");
  toggleCmd.run();
  assert.strictEqual(inspectorCollapsed, true, "palette action must collapse inspector");

  setInspectorCollapsed(true);
  assert.strictEqual(mapPane.hidden, true);
  getEl("running-pill").dispatch("click");
  assert.strictEqual(inspectorCollapsed, false, "clicking #running-pill must auto-expand inspector");
  assert.strictEqual(mapPane.hidden, false);
  assert.strictEqual(mapTab, "runs");

  setInspectorCollapsed(true);
  const reviewChip = { dataset: { noticeAction: "review", noticeRunId: "R1" } };
  const handled = handleNoticeActionClick({
    target: { closest(sel) { return sel === "[data-notice-action]" ? reviewChip : null; } },
  });
  assert.strictEqual(handled, true);
  assert.strictEqual(inspectorCollapsed, false, "clicking inline Review notice chip must auto-expand inspector");
  assert.strictEqual(mapPane.hidden, false);

  setInspectorCollapsed(true);
  const dataMapCmd = buildCommandPaletteItems().find(i => i.id === "nav-data");
  assert.ok(dataMapCmd);
  dataMapCmd.run();
  assert.strictEqual(inspectorCollapsed, false, "choosing a right-pane tab in Cmd+K must auto-expand inspector");
  assert.strictEqual(mapPane.hidden, false);
  assert.strictEqual(mapTab, "data");

  setInspectorCollapsed(true);
  inspectorCollapsed = false;
  inspectorCollapsed = readInspectorCollapsedPref();
  renderInspectorPane();
  assert.strictEqual(inspectorCollapsed, true, "reading localStorage must restore collapsed inspector state");
  assert.strictEqual(mapPane.hidden, true);
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn unified_map_tab_switches_between_system_and_data_views_and_preserves_aliases() {
    let html = load_surface_html();
    let map_tabs_start = html.find("id=\"map-tabs\"").expect("#map-tabs must exist");
    let map_tabs_end = html[map_tabs_start..].find("</div>").unwrap() + map_tabs_start;
    let map_tabs_html = &html[map_tabs_start..map_tabs_end];
    assert!(
        map_tabs_html.contains("id=\"tab-map\"") && map_tabs_html.contains("data-tab=\"map\""),
        "#map-tabs must contain unified Map tab: {map_tabs_html}"
    );
    assert!(
        !map_tabs_html.contains("data-map-tab=\"system\"")
            && !map_tabs_html.contains("data-map-tab=\"data\""),
        "#map-tabs must not contain separate System/Data tabs: {map_tabs_html}"
    );
    assert!(
        html.contains("data-map-view=\"system\"") && html.contains("data-map-view=\"data\""),
        "Map pane header must contain System | Data segmented switch"
    );

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

global.window = {
  location: { pathname: "/", search: "", hash: "" },
  addEventListener() {},
};
global.requestAnimationFrame = (fn) => { fn(); return 1; };
global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector(sel) {
    if (sel === ".shell") return getEl("app");
    if (sel === ".pane-right") return getEl("map-pane");
    return null;
  },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};
global.fetch = async () => ({
  ok: true,
  status: 200,
  async json() {
    return {
      groups: [{ id: "crate-a", path: "crates/a", kind: "crate" }],
      units: [{ id: "a::lib", group: "crate-a", file: "crates/a/src/lib.rs" }],
      edges: [],
      structures: [{ id: "a::Item", name: "Item", kind: "struct", unit: "a::lib", file: "crates/a/src/lib.rs", line: 1, serialisable: true, fields: [], referenced_by: [] }],
      unparsed: [],
      unresolved: [],
    };
  },
});

(async () => {
  surfaceToken = "tok-map-unified";
  pollingStopped = false;

  const runsTabBtn = getEl("tab-runs");
  runsTabBtn.dataset.mapTab = "runs";
  runsTabBtn.dataset.tab = "runs";
  const mapTabBtn = getEl("tab-map");
  mapTabBtn.dataset.mapTab = "map";
  mapTabBtn.dataset.tab = "map";
  const mapTabsEl = getEl("map-tabs");
  mapTabsEl.querySelectorAll = (sel) => (sel === "[data-map-tab]" ? [runsTabBtn, mapTabBtn] : []);

  const systemViewBtn = getEl("map-view-system");
  systemViewBtn.dataset.mapView = "system";
  const dataViewBtn = getEl("map-view-data");
  dataViewBtn.dataset.mapView = "data";
  const viewSwitchEl = getEl("map-view-switch");
  viewSwitchEl.querySelectorAll = (sel) => (sel === "[data-map-view]" ? [systemViewBtn, dataViewBtn] : []);

  bindEvents();
  renderAll(true);

  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(runsTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "false");
  assert.strictEqual(viewSwitchEl.hidden, true, "System|Data switch must hide on Runs tab");

  mapTabsEl.dispatch("click", {
    target: { closest() { return mapTabBtn; } },
  });
  for (let i = 0; i < 6; i++) await Promise.resolve();
  assert.strictEqual(mapTab, "system", "clicking unified Map tab must default to System view");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(runsTabBtn.getAttribute("aria-selected"), "false");
  assert.strictEqual(viewSwitchEl.hidden, false);
  assert.strictEqual(systemViewBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(dataViewBtn.getAttribute("aria-pressed"), "false");
  assert.strictEqual(getEl("map-system").hidden, false);
  assert.strictEqual(getEl("map-data").hidden, true);

  viewSwitchEl.dispatch("click", {
    target: { closest(sel) { return sel === "[data-map-view]" ? dataViewBtn : null; } },
  });
  assert.strictEqual(mapTab, "data", "clicking Data in segmented switch must show Data view");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(dataViewBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(systemViewBtn.getAttribute("aria-pressed"), "false");
  assert.strictEqual(getEl("map-data").hidden, false);
  assert.strictEqual(getEl("map-system").hidden, true);

  mapTabsEl.dispatch("click", {
    target: { closest() { return runsTabBtn; } },
  });
  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(viewSwitchEl.hidden, true);

  mapTabsEl.dispatch("click", {
    target: { closest() { return mapTabBtn; } },
  });
  assert.strictEqual(mapTab, "data", "returning to Map tab must remember the last selected System/Data view");
  assert.strictEqual(dataViewBtn.getAttribute("aria-pressed"), "true");

  switchTab("system");
  assert.strictEqual(mapTab, "system", "switchTab('system') alias must activate Map tab in System view");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(systemViewBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(getEl("map-system").hidden, false);
  assert.strictEqual(getEl("map-data").hidden, true);

  switchTab("data");
  assert.strictEqual(mapTab, "data", "switchTab('data') alias must activate Map tab in Data view");
  assert.strictEqual(mapTabBtn.getAttribute("aria-selected"), "true");
  assert.strictEqual(dataViewBtn.getAttribute("aria-pressed"), "true");
  assert.strictEqual(getEl("map-data").hidden, false);
  assert.strictEqual(getEl("map-system").hidden, true);

  const sysCmd = buildCommandPaletteItems().find(i => i.id === "nav-system");
  const dataCmd = buildCommandPaletteItems().find(i => i.id === "nav-data");
  assert.ok(sysCmd && dataCmd, "Cmd+K must preserve System map and Data map commands");
  sysCmd.run();
  assert.strictEqual(mapTab, "system");
  dataCmd.run();
  assert.strictEqual(mapTab, "data");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn calm_workstation_borderless_assistant_prose_and_ghost_top_bar_controls() {
    let html = load_surface_html();

    let assistant_start = html
        .find(".msg-line.assistant {")
        .expect("surface page must define .msg-line.assistant CSS rule");
    let assistant_end = html[assistant_start..]
        .find('}')
        .expect(".msg-line.assistant rule must close");
    let assistant_rule = &html[assistant_start..=assistant_start + assistant_end];
    assert!(
        assistant_rule.contains("background: transparent;"),
        ".msg-line.assistant must use transparent background:\n{assistant_rule}"
    );
    assert!(
        assistant_rule.contains("border: none;"),
        ".msg-line.assistant must omit outer card border:\n{assistant_rule}"
    );
    assert!(
        assistant_rule.contains("padding-inline: 2px;"),
        ".msg-line.assistant must set padding-inline: 2px:\n{assistant_rule}"
    );

    for selector in [
        ".msg-line.user {",
        ".code-block {",
        ".entry-shell {",
        ".entry-approval {",
        ".entry-error {",
        ".entry-harness {",
    ] {
        let start = html
            .find(selector)
            .unwrap_or_else(|| panic!("missing bordered card selector {selector}"));
        let end = html[start..].find('}').expect("CSS rule must close");
        let rule = &html[start..=start + end];
        assert!(
            rule.contains("border:") || rule.contains("border-color:"),
            "{selector} must retain a crisp bordered surface:\n{rule}"
        );
    }

    let ghost_start = html
        .find("#bar #model-select,")
        .expect("surface page must style passive top-bar controls as ghost at rest");
    let ghost_end = html[ghost_start..]
        .find('}')
        .expect("ghost top-bar rule must close");
    let ghost_rule = &html[ghost_start..=ghost_start + ghost_end];
    for ctrl in [
        "#model-select",
        "#effort-select",
        "#integrations-btn",
        "#yolo-toggle[data-yolo=\"off\"]",
        "#more-menu-btn",
        "#workspace-rail-toggle",
        "#inspector-toggle",
        "#surface-switcher",
    ] {
        assert!(
            ghost_rule.contains(ctrl),
            "ghost top-bar rule must include passive control {ctrl}:\n{ghost_rule}"
        );
    }
    assert!(
        ghost_rule.contains("background: transparent;")
            && ghost_rule.contains("border-color: transparent;"),
        "passive top-bar controls must be borderless and transparent at rest:\n{ghost_rule}"
    );
    assert!(
        html.contains("--color-surface-hover:")
            && html.contains("background: var(--color-surface-hover);"),
        "top-bar controls must use --color-surface-hover tint on hover/focus"
    );

    for alert_selector in [
        ".yolo-toggle[data-yolo=\"on\"] {",
        ".btn-warn {",
        ".metric-running {",
        ".working-pill {",
    ] {
        let start = html
            .find(alert_selector)
            .unwrap_or_else(|| panic!("missing high-contrast alert selector {alert_selector}"));
        let end = html[start..].find('}').expect("CSS rule must close");
        let rule = &html[start..=start + end];
        assert!(
            !rule.contains("background: transparent;"),
            "alert control {alert_selector} must stay high-contrast:\n{rule}"
        );
    }
}

#[test]
fn initial_tail_load_renders_load_earlier_button_prepends_preserves_scroll_and_hides() {
    let harness = r##"
const assert = require("node:assert");

function makeNode(tag, html) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const node = {
    tagName: String(tag || "div").toUpperCase(),
    id: "",
    type: "",
    className: "",
    textContent: "",
    hidden: false,
    disabled: false,
    dataset: {},
    parentNode: null,
    children: [],
    style: {},
    _innerHTML: html || "",
    get innerHTML() {
      return this._innerHTML;
    },
    set innerHTML(v) {
      this._innerHTML = String(v);
      const seqMatch = this._innerHTML.match(/data-seq="([^"]+)"/);
      if (seqMatch) attrs.set("data-seq", seqMatch[1]);
      const cancelledMatch = this._innerHTML.match(/data-queued-cancelled="([^"]+)"/);
      if (cancelledMatch) attrs.set("data-queued-cancelled", cancelledMatch[1]);
      const clsMatch = this._innerHTML.match(/class="([^"]+)"/);
      if (clsMatch) {
        this.className = clsMatch[1];
        for (const c of clsMatch[1].split(/\s+/).filter(Boolean)) classes.add(c);
      }
      if (this.tagName === "TEMPLATE") {
        const child = makeNode("div", this._innerHTML);
        const childSeq = this._innerHTML.match(/data-seq="([^"]+)"/);
        if (childSeq) child.setAttribute("data-seq", childSeq[1]);
        const childCancelled = this._innerHTML.match(/data-queued-cancelled="([^"]+)"/);
        if (childCancelled) child.setAttribute("data-queued-cancelled", childCancelled[1]);
        const childCls = this._innerHTML.match(/class="([^"]+)"/);
        if (childCls) child.className = childCls[1];
        this.content = { firstElementChild: child };
      }
    },
    get firstElementChild() {
      return this.children.length > 0 ? this.children[0] : null;
    },
    classList: {
      add(c) { classes.add(c); node.className = Array.from(classes).join(" "); },
      remove(c) { classes.delete(c); node.className = Array.from(classes).join(" "); },
      contains(c) { return classes.has(c); },
      toggle(c, force) {
        if (force === undefined) {
          if (classes.has(c)) classes.delete(c); else classes.add(c);
        } else if (force) classes.add(c); else classes.delete(c);
        node.className = Array.from(classes).join(" ");
      },
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
      if (k === "id") this.id = String(v);
    },
    getAttribute(k) {
      if (k === "id" && this.id) return this.id;
      return attrs.has(k) ? attrs.get(k) : null;
    },
    hasAttribute(k) {
      if (k === "id" && this.id) return true;
      return attrs.has(k);
    },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(ev, fn) {
      if (!listeners.has(ev)) listeners.set(ev, []);
      listeners.get(ev).push(fn);
    },
    dispatch(ev, evt) {
      for (const fn of listeners.get(ev) || []) fn(evt || { target: this });
    },
    click() {
      this.dispatch("click", { target: this, stopPropagation() {} });
    },
    closest(sel) {
      if (sel === "#load-earlier-btn" && this.id === "load-earlier-btn") return this;
      return null;
    },
    appendChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      child.parentNode = this;
      this.children.push(child);
      return child;
    },
    insertBefore(child, ref) {
      const prevIdx = this.children.indexOf(child);
      if (prevIdx !== -1) this.children.splice(prevIdx, 1);
      child.parentNode = this;
      const idx = ref ? this.children.indexOf(ref) : -1;
      if (idx === -1) this.children.push(child);
      else this.children.splice(idx, 0, child);
      return child;
    },
    removeChild(child) {
      const idx = this.children.indexOf(child);
      if (idx !== -1) this.children.splice(idx, 1);
      child.parentNode = null;
      return child;
    },
    remove() {
      if (this.parentNode) this.parentNode.removeChild(this);
    },
    querySelector(sel) {
      if (sel === "#load-earlier-btn") {
        return this.children.find(c => c.id === "load-earlier-btn") || null;
      }
      const m = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (m) {
        return this.children.find(c => c.getAttribute("data-seq") === m[1]) || null;
      }
      return null;
    },
    querySelectorAll() { return []; },
  };
  if (html) node.innerHTML = html;
  return node;
}

const els = new Map();
function getEl(id) {
  if (!els.has(id)) {
    const n = makeNode("div");
    n.id = id;
    els.set(id, n);
  }
  return els.get(id);
}

const threadEl = getEl("conversation-thread");
threadEl.clientHeight = 200;
threadEl.scrollTop = 0;
Object.defineProperty(threadEl, "scrollHeight", {
  get() {
    let h = 0;
    for (const c of this.children) {
      if (c.hidden) continue;
      h += c.id === "load-earlier-btn" ? 40 : 100;
    }
    return h;
  },
});

const storage = new Map();
global.window = {
  location: { pathname: "/", search: "", hash: "" },
  history: { replaceState() {} },
  sessionStorage: {
    getItem(k) { return storage.has(k) ? storage.get(k) : null; },
    setItem(k, v) { storage.set(k, String(v)); },
    removeItem(k) { storage.delete(k); },
  },
  addEventListener() {},
};
global.document = {
  visibilityState: "visible",
  title: "blyte",
  getElementById(id) {
    if (id === "load-earlier-btn") {
      return threadEl.querySelector("#load-earlier-btn");
    }
    return getEl(id);
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) { return makeNode(tag); },
  addEventListener() {},
};

const fetchCalls = [];
let resolveSecondPoll = null;
global.fetch = async (url, opts) => {
  fetchCalls.push({ url, opts: opts || {} });
  if (url === "/api/session/events?tail=120") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          entries: [
            {
              seq: 121,
              ts: 1700000121,
              kind: "user_message",
              text: "Recent question",
              reports: [],
              queued: false,
            },
            {
              seq: 122,
              ts: 1700000122,
              kind: "turn",
              n: 1,
              text: "Recent answer",
              input_tokens: 50,
              output_tokens: 10,
              cost_usd: 0.01,
            },
            {
              seq: 123,
              ts: 1700000123,
              kind: "queued_cancelled",
              target_seq: 102,
            },
            {
              seq: 124,
              ts: 1700000124,
              kind: "idle",
              turns: 1,
              cost_usd: 0.01,
            },
          ],
          last_seq: 124,
          has_more: true,
          oldest_seq: 121,
        };
      },
    };
  }
  if (url === "/api/session/events?after=124&wait_ms=25000") {
    return await new Promise(resolve => {
      resolveSecondPoll = resolve;
    });
  }
  if (url === "/api/session/events?before=121&limit=120") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          entries: [
            {
              seq: 101,
              ts: 1700000101,
              kind: "user_message",
              text: "Older message one",
              reports: [],
              queued: false,
            },
            {
              seq: 102,
              ts: 1700000102,
              kind: "user_message",
              text: "Cancelled earlier queued message",
              reports: [],
              queued: true,
            },
            {
              seq: 103,
              ts: 1700000103,
              kind: "turn",
              n: 1,
              text: "Older reply one",
              input_tokens: 40,
              output_tokens: 8,
              cost_usd: 0.01,
            },
          ],
          has_more: false,
          oldest_seq: 101,
        };
      },
    };
  }
  throw new Error("unexpected fetch url: " + url);
};

(async () => {
  surfaceToken = "tok-paginate-1";
  pollingStopped = false;
  bindEvents();

  const pollPromise = pollEvents();
  for (let i = 0; i < 12; i++) await Promise.resolve();

  assert.strictEqual(fetchCalls[0].url, "/api/session/events?tail=120");
  assert.strictEqual(lastSeqSeen, 124);
  assert.strictEqual(initialEventsLoaded, true);
  assert.strictEqual(
    fetchCalls[1].url,
    "/api/session/events?after=124&wait_ms=25000",
    "after initial tail load, pollEvents must enter the after=lastSeqSeen long-poll loop"
  );

  const loadBtn = threadEl.querySelector("#load-earlier-btn");
  assert.ok(loadBtn, "#load-earlier-btn must be rendered when has_more is true");
  assert.strictEqual(loadBtn.hidden, false);
  assert.strictEqual(threadEl.children[0], loadBtn, "#load-earlier-btn must be at the top of #conversation-thread");

  const initialSeqs = threadEl.children
    .map(c => c.getAttribute("data-seq"))
    .filter(s => s !== null);
  assert.deepStrictEqual(initialSeqs, ["121", "122", "124"]);

  threadEl.scrollTop = 30;
  const scrollHeightBefore = threadEl.scrollHeight;
  loadBtn.click();
  for (let i = 0; i < 12; i++) await Promise.resolve();

  assert.ok(
    fetchCalls.some(c => c.url === "/api/session/events?before=121&limit=120"),
    "clicking #load-earlier-btn must fetch /api/session/events?before=121&limit=120"
  );

  const afterSeqs = threadEl.children
    .map(c => c.getAttribute("data-seq"))
    .filter(s => s !== null);
  assert.deepStrictEqual(
    afterSeqs,
    ["101", "102", "103", "121", "122", "124"],
    "older entries must be prepended in ascending seq order before existing entries"
  );

  const cancelledNode = threadEl.querySelector('[data-seq="102"]');
  assert.ok(cancelledNode, "prepended seq 102 must be rendered");
  assert.strictEqual(
    cancelledNode.getAttribute("data-queued-cancelled"),
    "1",
    "queued_cancelled from initial tail batch must mark prepended target_seq 102 as cancelled"
  );
  assert.ok(
    cancelledNode.innerHTML.includes("msg-cancelled-badge"),
    "cancelled earlier entry must show cancelled badge"
  );
  assert.ok(
    !cancelledNode.innerHTML.includes("queued-cancel-btn"),
    "cancelled earlier entry must not render Cancel button"
  );

  const expectedDelta = threadEl.scrollHeight - scrollHeightBefore;
  assert.ok(expectedDelta > 0);
  assert.strictEqual(
    threadEl.scrollTop,
    30 + expectedDelta,
    "scrollTop must advance by scrollHeight delta when older entries are prepended"
  );
  assert.strictEqual(
    loadBtn.hidden,
    true,
    "#load-earlier-btn must hide once has_more is false"
  );
  assert.strictEqual(oldestEventSeq, 101);
  assert.strictEqual(sessionBusy, false, "prepending historical entries must not flip sessionBusy");

  pollingStopped = true;
  if (resolveSecondPoll) {
    resolveSecondPoll({
      ok: true,
      status: 200,
      async json() { return { entries: [], last_seq: 124 }; },
    });
  }
  await pollPromise;
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn multi_surface_shortcuts_composer_focus_and_shortcuts_cheat_sheet_modal() {
    let html = load_surface_html();
    for needle in [
        "id=\"shortcuts-backdrop\"",
        "id=\"shortcuts-modal\"",
        "role=\"dialog\"",
        "aria-modal=\"true\"",
        "aria-label=\"Keyboard shortcuts\"",
        "id=\"shortcuts-close\"",
        "id=\"shortcuts-btn\"",
    ] {
        assert!(html.contains(needle), "surface HTML must contain {needle}");
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    type: "",
    className: "",
    _innerHTML: "",
    get innerHTML() { return el._innerHTML; },
    set innerHTML(v) {
      el._innerHTML = String(v);
      el.children.length = 0;
    },
    _textContent: "",
    get textContent() { return el._textContent; },
    set textContent(v) {
      el._textContent = String(v);
      el.children.length = 0;
    },
    hidden: false,
    disabled: false,
    value: "",
    title: "",
    focused: false,
    focusCount: 0,
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
      if (k === "id") el.id = String(v);
    },
    getAttribute(k) {
      if (k === "id" && el.id) return el.id;
      return attrs.has(k) ? attrs.get(k) : null;
    },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      const e = Object.assign(
        {
          target: el,
          defaultPrevented: false,
          preventDefault() { this.defaultPrevented = true; },
          stopPropagation() {},
        },
        evt || {}
      );
      for (const fn of listeners.get(t) || []) fn(e);
      return e;
    },
    appendChild(child) {
      el.children.push(child);
      return child;
    },
    contains(other) {
      if (other === el) return true;
      return el.children.some(c => c === other || (typeof c.contains === "function" && c.contains(other)));
    },
    focus() {
      el.focused = true;
      el.focusCount += 1;
      global.document.activeElement = el;
    },
    scrollIntoView() {},
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id, tag) {
  if (!els[id]) {
    const inferredTag = tag || (id === "conversation-input" ? "TEXTAREA" : "DIV");
    const node = makeEl(id, inferredTag);
    if (
      id === "shortcuts-backdrop" ||
      id === "shortcuts-modal" ||
      id === "palette-backdrop" ||
      id === "command-palette" ||
      id === "surface-switcher-list" ||
      id === "more-menu-popover" ||
      id === "status-toast"
    ) {
      node.hidden = true;
    }
    els[id] = node;
  }
  return els[id];
}

function findChildById(node, targetId) {
  if (!node) return null;
  if (node.id === targetId) return node;
  for (const child of node.children || []) {
    const found = findChildById(child, targetId);
    if (found) return found;
  }
  return null;
}

const docListeners = new Map();
const localMap = new Map();
let currentPlatform = "MacIntel";

Object.defineProperty(global, "navigator", {
  configurable: true,
  value: {
    get platform() { return currentPlatform; },
    get userAgent() { return currentPlatform; },
  },
});

const navHrefs = [];
global.window = {
  location: {
    origin: "http://127.0.0.1:4100",
    _href: "http://127.0.0.1:4100/",
    get href() { return this._href; },
    set href(v) {
      this._href = String(v);
      navHrefs.push(String(v));
    },
    pathname: "/",
    search: "",
    hash: "",
    reload() {},
  },
  history: { replaceState() {} },
  localStorage: {
    getItem(k) { return localMap.has(k) ? localMap.get(k) : null; },
    setItem(k, v) { localMap.set(k, String(v)); },
    removeItem(k) { localMap.delete(k); },
  },
  addEventListener() {},
  setTimeout,
  clearTimeout,
};
global.localStorage = global.window.localStorage;

const bodyEl = makeEl("body", "BODY");
global.document = {
  title: "",
  visibilityState: "visible",
  activeElement: bodyEl,
  body: bodyEl,
  getElementById(id) {
    if (id === "surface-start-folder") {
      return findChildById(getEl("surface-switcher-list"), "surface-start-folder");
    }
    return getEl(id);
  },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener(t, fn) {
    if (!docListeners.has(t)) docListeners.set(t, []);
    docListeners.get(t).push(fn);
  },
  dispatch(t, evt) {
    const e = Object.assign(
      {
        target: bodyEl,
        defaultPrevented: false,
        preventDefault() { this.defaultPrevented = true; },
        stopPropagation() {},
      },
      evt || {}
    );
    for (const fn of docListeners.get(t) || []) fn(e);
    return e;
  },
};

const sampleSurfaces = [
  { id: "s1", name: "alpha", root: "/repo/alpha", branch: "main", state: "idle", doing: "", current: true, url: "http://127.0.0.1:4100/#token=a", error: null },
  { id: "s2", name: "beta", root: "/repo/beta", branch: "main", state: "idle", doing: "", current: false, url: "http://127.0.0.1:4101/#token=b", error: null },
  { id: "s3", name: "gamma", root: "/repo/gamma", branch: "main", state: "approval", doing: "waiting", current: false, url: "http://127.0.0.1:4102/#token=g", error: null },
];

const cancelCalls = [];
let surfacesResponse = { surfaces: sampleSurfaces, stopped: [], folders: ["/repo/alpha", "/repo/delta"] };
global.fetch = async (url, opts) => {
  if (String(url) === "/api/session/cancel") {
    cancelCalls.push({ url, opts });
    return { ok: true, status: 200, async json() { return { cancelled: true }; } };
  }
  if (String(url) === "/api/surfaces") {
    return { ok: true, status: 200, async json() { return surfacesResponse; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

(async () => {
  surfaceToken = "tok-shortcuts";
  bindEvents();

  setWorkspaceRailOpen(true);
  state.surfacesList = sampleSurfaces.map(s => Object.assign({}, s));
  cachedRunningSurfaces = state.surfacesList.slice();

  const composer = getEl("conversation-input", "TEXTAREA");
  composer.focus();
  const downFromFirst = global.document.dispatch("keydown", {
    key: "ArrowDown",
    code: "ArrowDown",
    altKey: false,
    ctrlKey: true,
    metaKey: false,
    shiftKey: true,
    target: composer,
  });
  assert.strictEqual(downFromFirst.defaultPrevented, true, "Ctrl+Shift+ArrowDown must cycle even when composer is focused");
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4101/#token=b&rail=1",
    "Ctrl+Shift+ArrowDown from first surface must navigate to second surface while preserving rail state"
  );

  const upWrapFromFirst = global.document.dispatch("keydown", {
    key: "ArrowUp",
    code: "ArrowUp",
    altKey: false,
    ctrlKey: true,
    metaKey: false,
    shiftKey: true,
    target: composer,
  });
  assert.strictEqual(upWrapFromFirst.defaultPrevented, true);
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4102/#token=g&rail=1",
    "Ctrl+Shift+ArrowUp from first surface must wrap cleanly to last surface"
  );

  const bracketInComposer = global.document.dispatch("keydown", {
    key: "]",
    code: "BracketRight",
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    target: composer,
  });
  assert.strictEqual(bracketInComposer.defaultPrevented, false, "] inside composer must NOT hijack typing");

  state.surfacesList = sampleSurfaces.map((s, idx) => Object.assign({}, s, { current: idx === 2 }));
  cachedRunningSurfaces = state.surfacesList.slice();
  const downWrapFromLast = global.document.dispatch("keydown", {
    key: "]",
    code: "BracketRight",
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(downWrapFromLast.defaultPrevented, true);
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4100/#token=a&rail=1",
    "] from last surface must wrap cleanly to first surface"
  );

  const upFromLastBracket = global.document.dispatch("keydown", {
    key: "[",
    code: "BracketLeft",
    altKey: false,
    ctrlKey: false,
    metaKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(upFromLastBracket.defaultPrevented, true);
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4101/#token=b&rail=1",
    "[ from last surface must navigate to previous surface"
  );

  const countBeforeSingle = navHrefs.length;
  state.surfacesList = [Object.assign({}, sampleSurfaces[0], { current: true })];
  cachedRunningSurfaces = state.surfacesList.slice();
  const singleEvt = global.document.dispatch("keydown", {
    key: "ArrowDown",
    code: "ArrowDown",
    altKey: false,
    ctrlKey: true,
    metaKey: false,
    shiftKey: true,
    target: bodyEl,
  });
  assert.strictEqual(singleEvt.defaultPrevented, false);
  assert.strictEqual(navHrefs.length, countBeforeSingle, "Ctrl+Shift+ArrowDown with < 2 surfaces must do nothing cleanly");

  state.surfacesList = sampleSurfaces.map(s => Object.assign({}, s));
  cachedRunningSurfaces = state.surfacesList.slice();
  const cmdJ = global.document.dispatch("keydown", {
    key: "j",
    code: "KeyJ",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
  });
  assert.strictEqual(cmdJ.defaultPrevented, true);
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4102/#token=g&rail=1",
    "Cmd+J must skip idle beta and jump directly to waiting gamma"
  );

  const countBeforeNoWaiting = navHrefs.length;
  state.surfacesList = [
    { id: "s1", name: "alpha", root: "/repo/alpha", branch: "main", state: "approval", doing: "", current: true, url: "http://127.0.0.1:4100/#token=a", error: null },
    { id: "s2", name: "beta", root: "/repo/beta", branch: "main", state: "idle", doing: "", current: false, url: "http://127.0.0.1:4101/#token=b", error: null },
    { id: "s3", name: "gamma", root: "/repo/gamma", branch: "main", state: "working", doing: "running", current: false, url: "http://127.0.0.1:4102/#token=g", error: null },
  ];
  cachedRunningSurfaces = state.surfacesList.slice();
  const cmdJNone = global.document.dispatch("keydown", {
    key: "j",
    code: "KeyJ",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(cmdJNone.defaultPrevented, true);
  assert.strictEqual(navHrefs.length, countBeforeNoWaiting, "Cmd+J must not navigate when only current or idle/working surfaces exist");
  assert.strictEqual(getEl("status-toast").hidden, false);
  assert.ok(getEl("status-toast").textContent.includes("No other surface is waiting"));

  state.surfacesList = [
    { id: "s1", name: "alpha", root: "/repo/alpha", branch: "main", state: "idle", doing: "", current: true, url: "http://127.0.0.1:4100/#token=a", error: null },
    { id: "s2", name: "beta", root: "/repo/beta", branch: "main", state: "unread_reply", doing: "", current: false, url: "http://127.0.0.1:4101/#token=b", error: null },
  ];
  cachedRunningSurfaces = state.surfacesList.slice();
  currentPlatform = "Linux x86_64";
  const ctrlJ = global.document.dispatch("keydown", {
    key: "j",
    code: "KeyJ",
    metaKey: false,
    ctrlKey: true,
    altKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(ctrlJ.defaultPrevented, true);
  assert.strictEqual(
    navHrefs[navHrefs.length - 1],
    "http://127.0.0.1:4101/#token=b&rail=1",
    "Ctrl+J on non-macOS must jump to non-current waiting surface"
  );

  currentPlatform = "MacIntel";
  state.surfacesList = sampleSurfaces.map(s => Object.assign({}, s));
  cachedRunningSurfaces = state.surfacesList.slice();
  const cmdShiftO = global.document.dispatch("keydown", {
    key: "O",
    code: "KeyO",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: true,
    target: bodyEl,
  });
  assert.strictEqual(cmdShiftO.defaultPrevented, true);
  assert.strictEqual(surfaceSwitcherOpen, true, "Cmd+Shift+O must open surface switcher");
  assert.strictEqual(getEl("surface-switcher-list").hidden, false);
  const startInputImmediate = global.document.getElementById("surface-start-folder");
  assert.ok(startInputImmediate, "Cmd+Shift+O must render #surface-start-folder");
  assert.strictEqual(global.document.activeElement, startInputImmediate, "Cmd+Shift+O must immediately focus #surface-start-folder");
  await new Promise(r => setImmediate(r));
  const startInputAfterFetch = global.document.getElementById("surface-start-folder");
  assert.ok(startInputAfterFetch);
  assert.strictEqual(
    global.document.activeElement,
    startInputAfterFetch,
    "#surface-start-folder must remain focused after /api/surfaces resolves"
  );
  closeSurfaceSwitcher();
  global.document.activeElement = bodyEl;

  composer.focused = false;
  composer.focusCount = 0;
  const slashOutside = global.document.dispatch("keydown", {
    key: "/",
    code: "Slash",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(slashOutside.defaultPrevented, true, "plain / outside inputs must prevent default");
  assert.strictEqual(composer.focused, true, "plain / outside inputs must focus #conversation-input");
  assert.strictEqual(global.document.activeElement, composer);

  const focusCountBeforeInside = composer.focusCount;
  const slashInside = global.document.dispatch("keydown", {
    key: "/",
    code: "Slash",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
  });
  assert.strictEqual(slashInside.defaultPrevented, false, "/ inside composer must not hijack typing");
  assert.strictEqual(composer.focusCount, focusCountBeforeInside);

  assert.strictEqual(getEl("shortcuts-modal").hidden, true);
  const qInsideComposer = global.document.dispatch("keydown", {
    key: "?",
    code: "Slash",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: true,
    target: composer,
  });
  assert.strictEqual(qInsideComposer.defaultPrevented, false, "? inside composer must not open shortcuts modal");
  assert.strictEqual(shortcutsModalOpen, false);

  global.document.activeElement = bodyEl;
  const qOutside = global.document.dispatch("keydown", {
    key: "?",
    code: "Slash",
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: true,
    target: bodyEl,
  });
  assert.strictEqual(qOutside.defaultPrevented, true);
  assert.strictEqual(shortcutsModalOpen, true, "? outside inputs must open #shortcuts-modal");
  assert.strictEqual(getEl("shortcuts-modal").hidden, false);
  assert.strictEqual(getEl("shortcuts-backdrop").hidden, false);
  const macModalHtml = getEl("shortcuts-modal-body").innerHTML;
  assert.ok(macModalHtml.includes("Surfaces") && macModalHtml.includes("Navigation &amp; Layout") && macModalHtml.includes("Chat &amp; Actions"));
  assert.ok(macModalHtml.includes("Cmd+J") && macModalHtml.includes("Cmd+Shift+O") && macModalHtml.includes("Cmd+/"));

  sessionBusy = true;
  sessionState = { busy: true };
  const escClose = global.document.dispatch("keydown", {
    key: "Escape",
    code: "Escape",
    target: bodyEl,
  });
  assert.strictEqual(escClose.defaultPrevented, true, "Escape must handle open #shortcuts-modal");
  assert.strictEqual(shortcutsModalOpen, false, "Escape must close #shortcuts-modal");
  assert.strictEqual(getEl("shortcuts-modal").hidden, true);
  assert.strictEqual(getEl("shortcuts-backdrop").hidden, true);
  assert.strictEqual(cancelCalls.length, 0, "Escape closing #shortcuts-modal must NOT trigger /api/session/cancel");

  const cmdSlashOpen = global.document.dispatch("keydown", {
    key: "/",
    code: "Slash",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: composer,
  });
  assert.strictEqual(cmdSlashOpen.defaultPrevented, true);
  assert.strictEqual(shortcutsModalOpen, true, "Cmd+/ must open #shortcuts-modal on macOS");
  assert.strictEqual(getEl("shortcuts-modal").hidden, false);

  const cmdSlashClose = global.document.dispatch("keydown", {
    key: "/",
    code: "Slash",
    metaKey: true,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(cmdSlashClose.defaultPrevented, true);
  assert.strictEqual(shortcutsModalOpen, false, "Cmd+/ again must toggle #shortcuts-modal closed");

  currentPlatform = "Linux x86_64";
  const ctrlSlashOpen = global.document.dispatch("keydown", {
    key: "/",
    code: "Slash",
    metaKey: false,
    ctrlKey: true,
    altKey: false,
    shiftKey: false,
    target: bodyEl,
  });
  assert.strictEqual(ctrlSlashOpen.defaultPrevented, true);
  assert.strictEqual(shortcutsModalOpen, true, "Ctrl+/ must open #shortcuts-modal on non-macOS");
  const linuxModalHtml = getEl("shortcuts-modal-body").innerHTML;
  assert.ok(linuxModalHtml.includes("Ctrl+J") && linuxModalHtml.includes("Ctrl+Shift+O") && linuxModalHtml.includes("Ctrl+/"));
  assert.ok(!linuxModalHtml.includes("Cmd+"));

  getEl("shortcuts-close").dispatch("click");
  assert.strictEqual(shortcutsModalOpen, false, "Close button must close #shortcuts-modal");

  openMoreMenu();
  getEl("shortcuts-btn").dispatch("click");
  assert.strictEqual(moreMenuOpen, false, "clicking #shortcuts-btn must close #more-menu-popover");
  assert.strictEqual(shortcutsModalOpen, true, "clicking #shortcuts-btn must open #shortcuts-modal");
  getEl("shortcuts-backdrop").dispatch("click", { target: getEl("shortcuts-backdrop") });
  assert.strictEqual(shortcutsModalOpen, false, "clicking backdrop must close #shortcuts-modal");

  const shortcutsCmd = buildCommandPaletteItems().find(i => i.title === "Keyboard shortcuts");
  assert.ok(shortcutsCmd, "Command Palette must include 'Keyboard shortcuts'");
  shortcutsCmd.run();
  assert.strictEqual(shortcutsModalOpen, true, "Command Palette 'Keyboard shortcuts' item must open #shortcuts-modal");

  const restartMsg = "blyte restarted: the model remembers the conversation above";
  const fakeThread = getEl("conversation-thread");
  const restartChildren = [];
  fakeThread.children = restartChildren;
  Object.defineProperty(fakeThread, "lastElementChild", {
    configurable: true,
    get() { return restartChildren.length ? restartChildren[restartChildren.length - 1] : null; },
  });
  fakeThread.appendChild = function (node) { restartChildren.push(node); return node; };
  fakeThread.insertBefore = function (node, ref) {
    const idx = restartChildren.indexOf(ref);
    if (idx >= 0) restartChildren.splice(idx, 0, node);
    else restartChildren.push(node);
    return node;
  };
  const origCreateElement = global.document.createElement;
  global.document.createElement = function (tag) {
    if (tag === "template") {
      let rawHtml = "";
      return {
        set innerHTML(v) { rawHtml = v; },
        get content() {
          const m = rawHtml.match(/data-seq="(\d+)" data-restart-notice="1" data-restart-count="(\d+)" data-restart-message="([^"]*)"/);
          const node = {
            id: "",
            dataset: m ? { seq: m[1], restartNotice: "1", restartCount: m[2], restartMessage: m[3] } : {},
            innerHTML: rawHtml,
            getAttribute(name) { return name === "data-seq" && m ? m[1] : null; },
          };
          return { firstElementChild: node };
        },
      };
    }
    return origCreateElement.call(global.document, tag);
  };
  applyLogEntries([
    { seq: 101, kind: "error", ts: "2026-12-09T10:00:00Z", message: restartMsg },
    { seq: 102, kind: "error", ts: "2026-12-09T10:00:01Z", message: restartMsg },
    { seq: 103, kind: "error", ts: "2026-12-09T10:00:02Z", message: restartMsg },
  ]);
  global.document.createElement = origCreateElement;
  assert.strictEqual(restartChildren.length, 1, "3 consecutive restart notices must collapse into 1 pill");
  assert.strictEqual(restartChildren[0].dataset.restartCount, "3");
  assert.ok(restartChildren[0].innerHTML.includes("(\u00d73)"), "collapsed restart pill must show (×3)");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn command_palette_lists_filters_and_resumes_recent_stopped_surfaces() {
    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag = "DIV") {
  const listeners = {};
  const classes = new Set();
  const attrs = {};
  const el = {
    id,
    tagName: tag,
    value: "",
    textContent: "",
    innerHTML: "",
    hidden:
      id === "palette-backdrop" ||
      id === "command-palette" ||
      id === "status-toast" ||
      id === "surface-switcher-list" ||
      id === "workspace-rail",
    disabled: false,
    dataset: {},
    style: {},
    focusCount: 0,
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) {
        if (on === undefined) {
          if (classes.has(c)) classes.delete(c);
          else classes.add(c);
        } else if (on) classes.add(c);
        else classes.delete(c);
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs[k] = String(v); },
    getAttribute(k) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : ""; },
    removeAttribute(k) { delete attrs[k]; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    dispatch(type, evt) { for (const fn of listeners[type] || []) fn(evt || { target: el, preventDefault() {} }); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() { el.focusCount += 1; global.document.activeElement = el; },
    closest() { return null; },
    contains() { return false; },
    appendChild() {},
    replaceChildren() {},
    scrollIntoView() {},
  };
  return el;
}

const elements = {};
function getEl(id, tag) {
  if (!elements[id]) {
    elements[id] = makeEl(id, tag || (id === "palette-input" ? "INPUT" : "DIV"));
  }
  return elements[id];
}

const docListeners = {};
const navUrls = [];
global.document = {
  title: "",
  visibilityState: "visible",
  body: makeEl("body", "BODY"),
  activeElement: null,
  documentElement: { style: { setProperty() {} } },
  getElementById(id) { return getEl(id); },
  createElement(tag) { return makeEl("", tag); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
  dispatch(type, evt) { for (const fn of docListeners[type] || []) fn(evt); },
};

Object.defineProperty(global, "navigator", {
  configurable: true,
  value: { platform: "MacIntel", userAgent: "" },
});

const storageMap = new Map();
global.localStorage = {
  getItem(k) { return storageMap.has(k) ? storageMap.get(k) : null; },
  setItem(k, v) { storageMap.set(k, String(v)); },
  removeItem(k) { storageMap.delete(k); },
};

let currentHref = "http://127.0.0.1:4100/";
global.window = {
  location: {
    search: "",
    hash: "",
    pathname: "/",
    origin: "http://127.0.0.1:4100",
    get href() { return currentHref; },
    set href(url) { currentHref = String(url); navUrls.push(String(url)); },
    assign(url) { currentHref = String(url); navUrls.push(String(url)); },
    reload() {},
  },
  history: { replaceState() {} },
  sessionStorage: {
    getItem() { return null; },
    setItem() {},
    removeItem() {},
  },
  addEventListener() {},
  requestAnimationFrame(fn) { fn(); return 1; },
  cancelAnimationFrame() {},
};
global.CSS = { escape(s) { return String(s); } };
global.ResizeObserver = class { observe() {} disconnect() {} };

(async () => {
  surfaceToken = "tok-resume-palette";
  pollingStopped = false;
  sessionState = { repo: "/Users/dev/repos/core", model: "claude", busy: false };

  const stoppedList = [
    { id: "surf-running-1", name: "already-running", last_used: 1700009999, last_message: "skip me", root: "/Users/dev/repos/core" },
    { id: "surf-old-11", name: "oldest-dropped", last_used: 1700000001, last_message: "too old", root: "/Users/dev/repos/archive" },
    { id: "surf-pay", name: "payments-fox", last_used: 1700000500, last_message: "fix stripe webhook", root: "/Users/dev/repos/payments-api" },
    { id: "surf-amber", name: "amber-fox", last_used: 1700000490, last_message: "refactor auth" },
    { id: "surf-xss", name: "<b>bad-name</b>", last_used: 1700000480, last_message: null, root: "/tmp/<script>x</script>" },
  ];
  for (let i = 1; i <= 8; i++) {
    stoppedList.push({
      id: "surf-extra-" + i,
      name: "extra-repo-" + i,
      last_used: 1700000100 + i,
      last_message: "msg " + i,
      root: "/Users/dev/repos/extra-" + i,
    });
  }

  let surfacesFetchCount = 0;
  const startRequests = [];
  let startResponder = null;

  global.fetch = async (url, opts) => {
    const s = String(url);
    if (s === "/api/surfaces") {
      surfacesFetchCount += 1;
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            surfaces: [
              { id: "surf-running-1", name: "core-main", root: "/Users/dev/repos/core", doing: "", branch: "main", url: "http://127.0.0.1:4100/", error: null, current: true, state: "idle" },
              { id: "surf-running-2", name: "peer-web", root: "/Users/dev/repos/web", doing: "", branch: "main", url: "http://127.0.0.1:4101/", error: null, current: false, state: "idle" },
            ],
            stopped: stoppedList,
            folders: ["/Users/dev/repos/core", "/Users/dev/repos/payments-api"],
          };
        },
      };
    }
    if (s === "/api/surfaces/start") {
      startRequests.push({
        method: opts && opts.method,
        headers: opts && opts.headers,
        body: opts && opts.body ? JSON.parse(opts.body) : null,
      });
      if (typeof startResponder === "function") {
        return await startResponder();
      }
      return {
        ok: true,
        status: 200,
        async json() {
          return { name: "payments-fox", url: "http://127.0.0.1:4199/#open=code123" };
        },
      };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  bindEvents();

  assert.strictEqual(cachedStoppedSurfacesLoaded, false);
  openCommandPalette();
  assert.strictEqual(commandPaletteOpen, true);
  await new Promise((r) => setTimeout(r, 15));

  assert.strictEqual(surfacesFetchCount, 1, "opening Cmd+K before stopped surfaces load must fetch /api/surfaces");
  assert.strictEqual(cachedStoppedSurfacesLoaded, true);

  const resumeItems = commandPaletteItems.filter(item => item.group === "Resume surface");
  assert.strictEqual(resumeItems.length, 10, "Resume surface section must cap at 10 recent stopped surfaces");
  assert.strictEqual(resumeItems[0].title, "payments-fox", "most recently used stopped surface must come first");
  assert.strictEqual(resumeItems[0].sub, "/Users/dev/repos/payments-api");
  assert.strictEqual(resumeItems[0].badge, "Stopped");
  assert.strictEqual(resumeItems[1].title, "amber-fox");
  assert.strictEqual(resumeItems[1].sub, "/Users/dev/repos/core", "stopped surface without own root must fall back to current surface root");
  assert.strictEqual(resumeItems[1].badge, "Stopped");
  assert.ok(!resumeItems.some(i => i.title === "already-running"), "running surface id must be excluded from Resume surface");
  assert.ok(!resumeItems.some(i => i.title === "oldest-dropped"), "entries beyond 10 most recent must be omitted");

  const listHtml = getEl("palette-list").innerHTML;
  assert.ok(listHtml.includes("Resume surface"), "palette HTML must render Resume surface group heading");
  assert.ok(listHtml.includes("Stopped"), "palette HTML must render Stopped badge");
  assert.ok(
    listHtml.includes("&lt;b&gt;bad-name&lt;/b&gt;") && !listHtml.includes("<b>bad-name</b>"),
    "stopped surface name must be HTML-escaped"
  );
  assert.ok(
    listHtml.includes("/tmp/&lt;script&gt;x&lt;/script&gt;") && !listHtml.includes("<script>x</script>"),
    "stopped surface folder hint must be HTML-escaped"
  );

  const inputEl = getEl("palette-input");
  inputEl.value = "amber-fox";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1, "filtering by stopped surface name must match cleanly");
  assert.strictEqual(commandPaletteItems[0].group, "Resume surface");
  assert.strictEqual(commandPaletteItems[0].title, "amber-fox");

  inputEl.value = "payments-api";
  inputEl.dispatch("input");
  assert.strictEqual(commandPaletteItems.length, 1, "filtering by folder path must match cleanly");
  assert.strictEqual(commandPaletteItems[0].group, "Resume surface");
  assert.strictEqual(commandPaletteItems[0].title, "payments-fox");

  setWorkspaceRailOpen(true);
  setInspectorCollapsed(true);

  let resolveStart = null;
  startResponder = () => new Promise((resolve) => { resolveStart = resolve; });

  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  assert.strictEqual(commandPaletteOpen, false, "selecting a stopped surface must close the palette");
  assert.strictEqual(getEl("palette-backdrop").hidden, true);
  assert.strictEqual(getEl("status-toast").hidden, false, "resuming must show status toast");
  assert.strictEqual(getEl("status-toast").textContent, "Resuming payments-fox...");
  assert.strictEqual(startRequests.length, 1);
  assert.strictEqual(startRequests[0].method, "POST");
  assert.strictEqual(startRequests[0].headers[TOKEN_HEADER], "tok-resume-palette");
  assert.deepStrictEqual(startRequests[0].body, {
    folder: "/Users/dev/repos/payments-api",
    resume: "surf-pay",
  });

  const inFlightResumeItem = buildCommandPaletteItems().find(i => i.id === "resume-surface-surf-amber");
  assert.strictEqual(inFlightResumeItem.disabled, true, "resume items must be disabled while another resume is in flight");
  assert.strictEqual(inFlightResumeItem.hint, "Resuming...");

  resolveStart({
    ok: true,
    status: 200,
    async json() {
      return { name: "payments-fox", url: "http://127.0.0.1:4199/#open=code123" };
    },
  });
  await new Promise((r) => setTimeout(r, 15));

  assert.strictEqual(paletteResumeInFlight, false);
  assert.strictEqual(navUrls.length, 1, "successful resume must navigate via navigateToSurface");
  assert.strictEqual(
    navUrls[0],
    "http://127.0.0.1:4199/#open=code123&rail=1&inspector=1",
    "navigation must preserve workspace rail and inspector state"
  );

  startResponder = async () => ({
    ok: false,
    status: 500,
    async text() {
      return JSON.stringify({ error: "folder /Users/dev/repos/core failed to start" });
    },
  });
  openCommandPalette();
  inputEl.value = "amber-fox";
  inputEl.dispatch("input");
  global.document.dispatch("keydown", { key: "Enter", preventDefault() {} });
  await new Promise((r) => setTimeout(r, 15));

  assert.strictEqual(paletteResumeInFlight, false, "failed resume must clear in-flight guard");
  assert.strictEqual(navUrls.length, 1, "failed resume must not navigate");
  assert.strictEqual(getEl("status-toast").hidden, false);
  assert.ok(
    getEl("status-toast").textContent.includes("Failed to resume amber-fox") &&
      getEl("status-toast").textContent.includes("failed to start"),
    "failed resume must surface error in status toast: " + getEl("status-toast").textContent
  );

  const countBeforeValidate = cachedStoppedSurfaces.length;
  assert.strictEqual(
    validateSurfaces({
      surfaces: [],
      stopped: [{ id: "temp", name: "temp", last_used: 1, last_message: null }],
      folders: [],
    }),
    null
  );
  assert.strictEqual(
    cachedStoppedSurfaces.length,
    countBeforeValidate,
    "direct validateSurfaces call must not mutate cachedStoppedSurfaces"
  );

  surfaceToken = null;
  const noTokenItem = buildCommandPaletteItems().find(i => i.group === "Resume surface");
  assert.strictEqual(noTokenItem.disabled, true);
  assert.strictEqual(noTokenItem.hint, "Token required");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn api_url_rewrites_surface_scoped_routes_and_preserves_host_global_routes() {
    let harness = r##"
const assert = require("assert");

assert.strictEqual(hostSurfaceId, null);
assert.strictEqual(activeSurfaceId, null);
assert.strictEqual(apiUrl("/api/session"), "/api/session");
assert.strictEqual(apiUrl("/api/session/messages"), "/api/session/messages");
assert.strictEqual(apiUrl("/api/session/stream?token=tok1"), "/api/session/stream?token=tok1");
assert.strictEqual(apiUrl("/api/runs"), "/api/runs");
assert.strictEqual(apiUrl("/api/mcp/servers"), "/api/mcp/servers");
assert.strictEqual(apiUrl("/api/surfaces"), "/api/surfaces");

hostSurfaceId = "surf-host";
activeSurfaceId = "surf-host";
assert.strictEqual(apiUrl("/api/session"), "/api/session");
assert.strictEqual(apiUrl("/api/session/messages"), "/api/session/messages");
assert.strictEqual(apiUrl("/api/session/stream?token=tok1"), "/api/session/stream?token=tok1");
assert.strictEqual(apiUrl("/api/runs"), "/api/runs");
assert.strictEqual(apiUrl("/api/mcp/servers"), "/api/mcp/servers");
assert.strictEqual(apiUrl("/api/surfaces"), "/api/surfaces");

activeSurfaceId = "surf-peer/2";
const encoded = encodeURIComponent("surf-peer/2");
assert.strictEqual(apiUrl("/api/session"), "/api/proxy/" + encoded + "/api/session");
assert.strictEqual(apiUrl("/api/session/messages"), "/api/proxy/" + encoded + "/api/session/messages");
assert.strictEqual(
  apiUrl("/api/session/stream?token=tok1"),
  "/api/proxy/" + encoded + "/api/session/stream?token=tok1"
);
assert.strictEqual(apiUrl("/api/runs"), "/api/proxy/" + encoded + "/api/runs");
assert.strictEqual(apiUrl("/api/mcp/servers"), "/api/proxy/" + encoded + "/api/mcp/servers");

assert.strictEqual(apiUrl("/api/surfaces"), "/api/surfaces");
assert.strictEqual(apiUrl("/api/surfaces/start"), "/api/surfaces/start");
assert.strictEqual(apiUrl("/api/surfaces/stop"), "/api/surfaces/stop");
assert.strictEqual(apiUrl("/api/surfaces/reload-all"), "/api/surfaces/reload-all");
assert.strictEqual(apiUrl("/api/open"), "/api/open");
assert.strictEqual(apiUrl("/api/proxy/already/api/session"), "/api/proxy/already/api/session");

surfaceToken = "host-secret-tok";
assert.strictEqual(
  buildSessionStreamUrl(),
  "/api/proxy/" + encoded + "/api/session/stream?token=" + encodeURIComponent("host-secret-tok")
);

activeSurfaceId = "surf-host";
assert.strictEqual(apiUrl("/api/session"), "/api/session");
assert.strictEqual(
  buildSessionStreamUrl(),
  "/api/session/stream?token=" + encodeURIComponent("host-secret-tok")
);
"##;
    run_surface_script(harness);
}

#[test]
fn in_place_surface_switching_via_rail_shortcuts_and_back_to_host_avoids_page_reload() {
    let harness = r##"
const assert = require("assert");

const elements = new Map();
function makeEl(id) {
  let _innerHTML = "";
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const children = [];
  const el = {
    id,
    dataset: {},
    style: {},
    hidden: false,
    disabled: false,
    textContent: "",
    value: "",
    children,
    scrollTop: 0,
    scrollHeight: 0,
    clientHeight: 200,
    get innerHTML() { return _innerHTML; },
    set innerHTML(v) {
      _innerHTML = String(v);
      children.length = 0;
    },
    classList: {
      add(...cs) { cs.forEach(c => classes.add(c)); },
      remove(...cs) { cs.forEach(c => classes.delete(c)); },
      toggle(c, f) {
        const next = f === undefined ? !classes.has(c) : Boolean(f);
        if (next) classes.add(c); else classes.delete(c);
        return next;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) { children.push(child); return child; },
    removeChild(child) {
      const idx = children.indexOf(child);
      if (idx >= 0) children.splice(idx, 1);
      return child;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() {},
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) fn(evt);
    },
  };
  return el;
}
function getEl(id) {
  if (!elements.has(id)) elements.set(id, makeEl(id));
  return elements.get(id);
}

const navHrefWrites = [];
let reloadCount = 0;
const replaceStateCalls = [];
let currentHash = "";

global.window = {
  location: {
    origin: "http://127.0.0.1:4100",
    pathname: "/",
    search: "",
    get hash() { return currentHash; },
    set hash(v) { currentHash = String(v); },
    get href() { return "http://127.0.0.1:4100/" + currentHash; },
    set href(v) { navHrefWrites.push(String(v)); },
    reload() { reloadCount += 1; },
  },
  history: {
    replaceState(_state, _title, url) {
      replaceStateCalls.push(String(url));
      const hashIdx = String(url).indexOf("#");
      currentHash = hashIdx >= 0 ? String(url).slice(hashIdx) : "";
    },
  },
  addEventListener() {},
  removeEventListener() {},
  innerWidth: 1440,
  localStorage: { getItem() { return null; }, setItem() {} },
};

global.document = {
  title: "",
  visibilityState: "visible",
  hidden: false,
  body: makeEl("body"),
  documentElement: makeEl("html"),
  getElementById: getEl,
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    const el = makeEl(tag + "-" + Math.random().toString(36).slice(2, 6));
    el.tagName = tag.toUpperCase();
    return el;
  },
  addEventListener() {},
  hasFocus() { return true; },
};

const openedEventSources = [];
global.EventSource = class FakeEventSource {
  constructor(url) {
    this.url = url;
    this.readyState = 1;
    this.closed = false;
    this.listeners = new Map();
    openedEventSources.push(this);
  }
  addEventListener(name, fn) {
    if (!this.listeners.has(name)) this.listeners.set(name, []);
    this.listeners.get(name).push(fn);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
};

const fetchCalls = [];
let releaseStaleSession = null;
const staleSessionPromise = new Promise(resolve => { releaseStaleSession = resolve; });

global.fetch = async (url, opts) => {
  fetchCalls.push({ url, opts });
  if (url === "/api/session" && fetchCalls.filter(c => c.url === "/api/session").length === 1) {
    return await staleSessionPromise;
  }
  if (url === "/api/proxy/surf-b/api/session") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          session_id: "sess-b",
          repo: "demo-b",
          started_at: 1700000000,
          effort_supported: true,
          surface_id: "surf-b",
          name: "beta-surface",
          branch: "feat/beta",
          model: "claude-opus-4-6",
          effort: "high",
          busy: false,
          queued: 0,
          last_seq: 5,
          version: "0.137.1",
          boot_id: "boot-b1",
          stale: false,
        };
      },
    };
  }
  if (url === "/api/session") {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          session_id: "sess-a",
          repo: "demo-a",
          started_at: 1700000000,
          effort_supported: true,
          surface_id: "surf-a",
          name: "alpha-surface",
          branch: "main",
          model: "claude-opus-4-6",
          effort: "high",
          busy: false,
          queued: 0,
          last_seq: 2,
          version: "0.137.1",
          boot_id: "boot-a1",
          stale: false,
        };
      },
    };
  }
  if (url.includes("/api/session/events?tail=120")) {
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          entries: [],
          last_seq: 5,
          has_more: false,
          oldest_seq: null,
        };
      },
    };
  }
  if (url.includes("/api/session/events?after=")) {
    return new Promise((_resolve, reject) => {
      if (opts && opts.signal) {
        opts.signal.addEventListener("abort", () => reject(new Error("aborted")));
      }
    });
  }
  if (url.endsWith("/api/models")) {
    return { ok: true, status: 200, async json() { return { models: [], unavailable: [] }; } };
  }
  if (url.endsWith("/api/runs")) {
    return {
      ok: true,
      status: 200,
      async json() { return { generated_at: 1, repo: "demo", running: [], runs: [], skipped: [] }; },
    };
  }
  if (url.endsWith("/api/requests")) {
    return { ok: true, status: 200, async json() { return []; } };
  }
  if (url.endsWith("/api/mcp/servers")) {
    return { ok: true, status: 200, async json() { return { servers: [] }; } };
  }
  if (url.endsWith("/api/health/provider")) {
    return { ok: true, status: 200, async json() { return { status: "healthy", provider: "anthropic" }; } };
  }
  if (url.endsWith("/api/session/seen")) {
    return { ok: true, status: 200, async json() { return { ok: true }; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

(async () => {
  surfaceToken = "host-tok-999";
  pollingStopped = false;
  bindEvents();

  applySessionState({
    surface_id: "surf-a",
    name: "alpha-surface",
    branch: "main",
    model: "claude-opus-4-6",
    effort: "high",
    busy: false,
    queued: 0,
    last_seq: 2,
    version: "0.137.1",
    boot_id: "boot-a1",
    stale: false,
  }, true);

  assert.strictEqual(hostSurfaceId, "surf-a");
  assert.strictEqual(activeSurfaceId, "surf-a");

  const initialSurfaces = [
    { id: "surf-a", name: "alpha-surface", url: "http://127.0.0.1:4100/#token=a", state: "idle", current: true },
    { id: "surf-b", name: "beta-surface", url: "http://127.0.0.1:4101/#token=b", state: "waiting", current: false },
  ];
  cachedRunningSurfaces = initialSurfaces.slice();
  state.surfacesList = initialSurfaces.slice();
  renderWorkspaceRail(state.surfacesList);

  const railEl = getEl("workspace-rail-list");
  assert.ok(railEl.innerHTML.includes('data-rail-surface-id="surf-b"'), "rail must emit data-rail-surface-id");

  connectSessionStream();
  assert.strictEqual(openedEventSources.length, 1);
  assert.strictEqual(openedEventSources[0].url, "/api/session/stream?token=host-tok-999");

  const staleRefresh = refreshSessionState();

  getEl("conversation-thread").innerHTML = "<div class='old'>alpha-msg</div>";
  getEl("activity-list").innerHTML = "<div class='old'>alpha-act</div>";
  getEl("conversation-input").value = "! gh auth refresh -h github.com -s workflow";
  updateComposerMode();
  assert.strictEqual(getEl("conversation-form").classList.contains("shell-mode"), true);
  lastSeqSeen = 42;
  initialEventsLoaded = true;
  cancelledQueuedSeqs.add(7);

  const genBefore = surfaceSwitchGeneration;
  const fakeRailBtn = {
    disabled: false,
    dataset: {
      railSurfaceUrl: "http://127.0.0.1:4101/#token=b",
      railSurfaceId: "surf-b",
    },
  };
  railEl.dispatch("click", {
    target: {
      closest(sel) {
        return sel === "[data-rail-surface-url]" || sel === "[data-rail-surface-id]" ? fakeRailBtn : null;
      },
    },
  });

  assert.strictEqual(navHrefWrites.length, 0, "in-place switch must not touch window.location.href");
  assert.strictEqual(reloadCount, 0, "in-place switch must not reload browser tab");
  assert.strictEqual(surfaceSwitchGeneration, genBefore + 1, "generation must increment on switch");
  assert.strictEqual(activeSurfaceId, "surf-b");
  assert.strictEqual(openedEventSources[0].closed, true, "previous EventSource must be closed");
  assert.strictEqual(openedEventSources.length, 2, "new proxied EventSource must be opened");
  assert.strictEqual(
    openedEventSources[1].url,
    "/api/proxy/surf-b/api/session/stream?token=host-tok-999"
  );
  assert.strictEqual(currentHash, "#surface=surf-b");
  assert.strictEqual(cancelledQueuedSeqs.size, 0);
  assert.strictEqual(getEl("conversation-input").value, "", "composer draft from surf-a must not bleed into surf-b");
  assert.strictEqual(
    getEl("conversation-form").classList.contains("shell-mode"),
    false,
    "shell mode must reset when switching to surf-b with an empty draft"
  );
  assert.strictEqual(getEl("conversation-thread").innerHTML, "");
  assert.strictEqual(getEl("activity-list").innerHTML, "");
  assert.ok(
    railEl.innerHTML.includes('<div class="workspace-rail-row is-active" role="listitem"><button type="button" class="workspace-rail-item is-active" aria-current="page" disabled data-surface-id="surf-b"'),
    "rail must mark surf-b active: " + railEl.innerHTML
  );

  releaseStaleSession({
    ok: true,
    status: 200,
    async json() {
      return {
        session_id: "sess-a",
        repo: "demo-a",
        started_at: 1700000000,
        effort_supported: true,
        surface_id: "surf-a",
        name: "STALE-ALPHA",
        branch: "main",
        model: "claude-opus-4-6",
        effort: "high",
        busy: false,
        queued: 0,
        last_seq: 999,
      };
    },
  });
  await staleRefresh;
  await new Promise(r => setTimeout(r, 20));

  assert.strictEqual(sessionState.name, "beta-surface", "stale response from old generation must be discarded");
  assert.strictEqual(document.title, "beta-surface - blyte");

  const sessionProxyCall = fetchCalls.find(c => c.url === "/api/proxy/surf-b/api/session");
  assert.ok(sessionProxyCall, "must fetch /api/proxy/surf-b/api/session");
  assert.strictEqual(sessionProxyCall.opts.headers["Authorization"], "Bearer host-tok-999");
  assert.strictEqual(sessionProxyCall.opts.headers["X-Blyte-Token"], "host-tok-999");

  const eventsProxyCall = fetchCalls.find(c => c.url === "/api/proxy/surf-b/api/session/events?tail=120");
  assert.ok(eventsProxyCall, "must fetch /api/proxy/surf-b/api/session/events?tail=120");

  const modelsProxyCall = fetchCalls.find(c => c.url === "/api/proxy/surf-b/api/models");
  assert.ok(modelsProxyCall, "must fetch /api/proxy/surf-b/api/models");
  const runsProxyCall = fetchCalls.find(c => c.url === "/api/proxy/surf-b/api/runs");
  assert.ok(runsProxyCall, "must fetch /api/proxy/surf-b/api/runs");
  const mcpProxyCall = fetchCalls.find(c => c.url === "/api/proxy/surf-b/api/mcp/servers");
  assert.ok(mcpProxyCall, "must fetch /api/proxy/surf-b/api/mcp/servers");

  const fetchCountBeforeReturn = fetchCalls.length;
  const fakeHostBtn = {
    disabled: false,
    dataset: {
      railSurfaceUrl: "http://127.0.0.1:4100/#token=a",
      railSurfaceId: "surf-a",
    },
  };
  railEl.dispatch("click", {
    target: {
      closest(sel) {
        return sel === "[data-rail-surface-url]" || sel === "[data-rail-surface-id]" ? fakeHostBtn : null;
      },
    },
  });
  await new Promise(r => setTimeout(r, 20));

  assert.strictEqual(navHrefWrites.length, 0, "returning to host must not reload page");
  assert.strictEqual(reloadCount, 0);
  assert.strictEqual(activeSurfaceId, "surf-a");
  assert.strictEqual(currentHash, "", "returning to host must clear surface hash param");
  assert.strictEqual(openedEventSources[1].closed, true);
  assert.strictEqual(openedEventSources[2].url, "/api/session/stream?token=host-tok-999");
  assert.strictEqual(
    getEl("conversation-input").value,
    "! gh auth refresh -h github.com -s workflow",
    "returning to surf-a must restore its saved composer draft"
  );
  assert.strictEqual(
    getEl("conversation-form").classList.contains("shell-mode"),
    true,
    "returning to surf-a with a ! draft must re-enable shell mode"
  );

  const afterReturnCalls = fetchCalls.slice(fetchCountBeforeReturn);
  assert.ok(
    afterReturnCalls.some(c => c.url === "/api/session"),
    "returning to host must restore direct /api/session"
  );
  assert.ok(
    afterReturnCalls.some(c => c.url === "/api/session/events?tail=120"),
    "returning to host must restore direct /api/session/events?tail=120"
  );
  assert.ok(
    afterReturnCalls.every(c => !c.url.startsWith("/api/proxy/")),
    "returning to host must not call /api/proxy/*"
  );

  navigateToSurface("http://127.0.0.1:4199/#token=solo");
  assert.strictEqual(navHrefWrites.length, 1, "1-arg navigateToSurface must preserve full navigation fallback");
  assert.strictEqual(navHrefWrites[0], "http://127.0.0.1:4199/#token=solo");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn proxied_surface_close_and_reload_handle_host_vs_active_edge_cases() {
    let harness = r##"
const assert = require("assert");

const elements = new Map();
function makeEl(id) {
  let _innerHTML = "";
  const attrs = new Map();
  const classes = new Set();
  const el = {
    id,
    dataset: {},
    style: {},
    hidden: false,
    disabled: false,
    textContent: "",
    value: "",
    children: [],
    get innerHTML() { return _innerHTML; },
    set innerHTML(v) { _innerHTML = String(v); },
    classList: {
      add(...cs) { cs.forEach(c => classes.add(c)); },
      remove(...cs) { cs.forEach(c => classes.delete(c)); },
      toggle(c, f) {
        const next = f === undefined ? !classes.has(c) : Boolean(f);
        if (next) classes.add(c); else classes.delete(c);
        return next;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) { this.children.push(child); return child; },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    focus() {},
    addEventListener() {},
  };
  return el;
}
function getEl(id) {
  if (!elements.has(id)) elements.set(id, makeEl(id));
  return elements.get(id);
}

const navHrefWrites = [];
let reloadCount = 0;
global.window = {
  location: {
    origin: "http://127.0.0.1:4100",
    pathname: "/",
    search: "",
    hash: "",
    get href() { return "http://127.0.0.1:4100/" + this.hash; },
    set href(v) { navHrefWrites.push(String(v)); },
    reload() { reloadCount += 1; },
  },
  history: {
    replaceState(_s, _t, url) {
      const idx = String(url).indexOf("#");
      global.window.location.hash = idx >= 0 ? String(url).slice(idx) : "";
    },
  },
  addEventListener() {},
  innerWidth: 1440,
  localStorage: { getItem() { return null; }, setItem() {} },
};
global.document = {
  title: "",
  visibilityState: "visible",
  hidden: false,
  body: makeEl("body"),
  documentElement: makeEl("html"),
  getElementById: getEl,
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) {
    const el = makeEl(tag);
    el.tagName = tag.toUpperCase();
    return el;
  },
  addEventListener() {},
  hasFocus() { return true; },
};

const origSetTimeout = global.setTimeout;
global.setTimeout = (fn, ms) => origSetTimeout(fn, Math.min(ms || 0, 5));

(async () => {
  surfaceToken = "host-tok-edge";
  pollingStopped = false;
  hostSurfaceId = "surf-host";
  activeSurfaceId = "surf-peer";
  knownBootId = "peer-boot-1";
  knownVersion = "0.137.1";

  const surfaces = [
    { id: "surf-host", name: "host-app", url: "http://127.0.0.1:4100/#token=h", state: "idle", current: false },
    { id: "surf-peer", name: "peer-app", url: "http://127.0.0.1:4101/#token=p", state: "idle", current: true },
  ];
  cachedRunningSurfaces = surfaces.slice();
  state.surfacesList = surfaces.slice();

  const reloadCalls = [];
  let peerBootPoll = 0;
  global.fetch = async (url, opts) => {
    reloadCalls.push({ url, opts });
    if (url === "/api/proxy/surf-peer/api/reload") {
      return { ok: true, status: 200, async json() { return { reloading: true }; } };
    }
    if (url === "/api/proxy/surf-peer/api/session") {
      peerBootPoll += 1;
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-peer",
            repo: "demo-peer",
            started_at: 1700000000,
            effort_supported: true,
            surface_id: "surf-peer",
            name: "peer-app",
            branch: "main",
            model: "claude-opus-4-6",
            effort: "high",
            busy: false,
            queued: 0,
            last_seq: 0,
            version: "0.137.1",
            boot_id: peerBootPoll >= 2 ? "peer-boot-2" : "peer-boot-1",
            stale: false,
          };
        },
      };
    }
    if (url.includes("/api/session/events?tail=120")) {
      return { ok: true, status: 200, async json() { return { entries: [], last_seq: 0, has_more: false, oldest_seq: null }; } };
    }
    if (url.includes("/api/session/events?after=")) {
      return new Promise((_r, reject) => {
        if (opts && opts.signal) opts.signal.addEventListener("abort", () => reject(new Error("aborted")));
      });
    }
    if (url === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces, stopped: [], folders: [] }; } };
    }
    if (url.endsWith("/api/runs")) {
      return { ok: true, status: 200, async json() { return { generated_at: 1, repo: "demo", running: [], runs: [], skipped: [] }; } };
    }
    if (url.endsWith("/api/requests")) {
      return { ok: true, status: 200, async json() { return []; } };
    }
    if (url.endsWith("/api/models")) {
      return { ok: true, status: 200, async json() { return { models: [], unavailable: [] }; } };
    }
    if (url.endsWith("/api/mcp/servers")) {
      return { ok: true, status: 200, async json() { return { servers: [] }; } };
    }
    if (url.endsWith("/api/health/provider")) {
      return { ok: true, status: 200, async json() { return { status: "healthy", provider: "anthropic" }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  const genBeforeReload = surfaceSwitchGeneration;
  await handleSurfaceReload();
  await new Promise(r => origSetTimeout(r, 25));

  assert.strictEqual(reloadCount, 0, "reloading a proxied surface must not reload the host tab");
  assert.strictEqual(navHrefWrites.length, 0);
  assert.ok(
    reloadCalls.some(c => c.url === "/api/proxy/surf-peer/api/reload"),
    "must POST /api/proxy/surf-peer/api/reload"
  );
  assert.ok(surfaceSwitchGeneration > genBeforeReload, "must re-fetch proxied surface in-place after boot_id change");
  assert.strictEqual(activeSurfaceId, "surf-peer");

  const closeCalls = [];
  global.fetch = async (url, opts) => {
    closeCalls.push({ url, opts });
    if (url === "/api/surfaces/stop") {
      return { ok: true, status: 200, async json() { return { stopped: true, id: "surf-peer" }; } };
    }
    if (url === "/api/stop") {
      return { ok: true, status: 200, async json() { return { stopped: true }; } };
    }
    if (url === "/api/session") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-host",
            repo: "demo-host",
            started_at: 1700000000,
            effort_supported: true,
            surface_id: "surf-host",
            name: "host-app",
            branch: "main",
            model: "claude-opus-4-6",
            effort: "high",
            busy: false,
            queued: 0,
            last_seq: 0,
            version: "0.137.1",
            boot_id: "host-boot-1",
            stale: false,
          };
        },
      };
    }
    if (url.includes("/api/session/events?tail=120")) {
      return { ok: true, status: 200, async json() { return { entries: [], last_seq: 0, has_more: false, oldest_seq: null }; } };
    }
    if (url.includes("/api/session/events?after=")) {
      return new Promise((_r, reject) => {
        if (opts && opts.signal) opts.signal.addEventListener("abort", () => reject(new Error("aborted")));
      });
    }
    if (url === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces: [surfaces[0]], stopped: [], folders: [] }; } };
    }
    if (url.endsWith("/api/runs")) {
      return { ok: true, status: 200, async json() { return { generated_at: 1, repo: "demo", running: [], runs: [], skipped: [] }; } };
    }
    if (url.endsWith("/api/requests")) {
      return { ok: true, status: 200, async json() { return []; } };
    }
    if (url.endsWith("/api/models")) {
      return { ok: true, status: 200, async json() { return { models: [], unavailable: [] }; } };
    }
    if (url.endsWith("/api/mcp/servers")) {
      return { ok: true, status: 200, async json() { return { servers: [] }; } };
    }
    if (url.endsWith("/api/health/provider")) {
      return { ok: true, status: 200, async json() { return { status: "healthy", provider: "anthropic" }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  await stopCurrentSurface("surf-peer", "peer-app", makeEl("stop"), makeEl("err"), false, surfaces);
  await new Promise(r => origSetTimeout(r, 20));

  assert.strictEqual(navHrefWrites.length, 0, "closing active non-host surface must switch in-place back to host");
  assert.strictEqual(activeSurfaceId, "surf-host");
  assert.ok(closeCalls.some(c => c.url === "/api/surfaces/stop"));

  const twoSurfaces = [
    { id: "surf-host", name: "host-app", url: "http://127.0.0.1:4100/#token=h", state: "idle", current: true },
    { id: "surf-other", name: "other-app", url: "http://127.0.0.1:4102/#token=o", state: "idle", current: false },
  ];
  await stopCurrentSurface("surf-host", "host-app", makeEl("stop2"), makeEl("err2"), false, twoSurfaces);
  assert.strictEqual(navHrefWrites.length, 1, "closing host surface itself must fall back to full navigation");
  assert.strictEqual(navHrefWrites[0], "http://127.0.0.1:4102/#token=o");

  stopAllPolling();
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn abort_controller_errors_propagate_loudly_without_silent_fallback() {
    let harness = r##"
const assert = require("assert");

(async () => {
  activeSurfaceAbortController = {
    abort() {
      throw new Error("stopAllPolling abort boom");
    },
  };
  assert.throws(
    () => stopAllPolling(),
    /stopAllPolling abort boom/,
    "stopAllPolling must not swallow activeSurfaceAbortController.abort() errors"
  );

  activeSurfaceAbortController = {};
  assert.throws(
    () => stopAllPolling(),
    /activeSurfaceAbortController is missing abort\(\)/,
    "stopAllPolling must fail loudly when activeSurfaceAbortController is missing abort()"
  );

  activeSurfaceAbortController = {
    abort() {
      throw new Error("resetPerSurfaceStateForSwitch abort boom");
    },
  };
  assert.throws(
    () => resetPerSurfaceStateForSwitch(),
    /resetPerSurfaceStateForSwitch abort boom/,
    "resetPerSurfaceStateForSwitch must not swallow activeSurfaceAbortController.abort() errors"
  );

  activeSurfaceAbortController = {};
  assert.throws(
    () => resetPerSurfaceStateForSwitch(),
    /activeSurfaceAbortController is missing abort\(\)/,
    "resetPerSurfaceStateForSwitch must fail loudly when activeSurfaceAbortController is missing abort()"
  );

  hostSurfaceId = "surf-host";
  activeSurfaceId = "surf-peer";
  activeSurfaceAbortController = {
    abort() {
      throw new Error("waitForReloadAndRefresh abort boom");
    },
  };
  await assert.rejects(
    () => waitForReloadAndRefresh("boot-1", "0.137.1"),
    /waitForReloadAndRefresh abort boom/,
    "waitForReloadAndRefresh must not swallow activeSurfaceAbortController.abort() errors"
  );

  activeSurfaceAbortController = {};
  await assert.rejects(
    () => waitForReloadAndRefresh("boot-1", "0.137.1"),
    /activeSurfaceAbortController is missing abort\(\)/,
    "waitForReloadAndRefresh must fail loudly when activeSurfaceAbortController is missing abort()"
  );
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn tool_finished_renders_inline_screenshot_previews_and_preserves_plain_entries() {
    let html = load_surface_html();
    assert!(
        html.contains(".tool-screenshot-preview {") && html.contains("max-width: 280px;"),
        "surface CSS must style .tool-screenshot-preview with max-width: 280px"
    );

    let harness = r##"
const assert = require("assert");

const ts = "2026-12-10T10:00:00Z";
const pngAttachment = {
  id: "a7",
  name: "browser-screenshot.png",
  mime_type: "image/png",
  size: 4096,
  image: true,
};

const plainHtml = renderEntry({
  seq: 1,
  ts,
  kind: "tool_finished",
  name: "browser",
  summary: "Clicked e1 at (10.0, 20.0)",
  is_error: false,
});
assert.strictEqual(
  plainHtml,
  '<div class="entry entry-tool entry-tool-finished" data-seq="1">' +
    '<div class="tool-summary">' +
      '<span class="tool-name">browser</span>' +
      '<span class="tool-status tool-done">Clicked e1 at (10.0, 20.0)</span>' +
    '</div>' +
  '</div>'
);
assert.ok(!plainHtml.includes("tool-screenshot-preview"), plainHtml);

const emptyAttHtml = renderEntry({
  seq: 2,
  ts,
  kind: "tool_finished",
  name: "browser",
  summary: "Clicked e2",
  is_error: false,
  attachments: [],
});
assert.ok(!emptyAttHtml.includes("tool-screenshot-preview"), emptyAttHtml);

const invalidAttHtml = renderEntry({
  seq: 3,
  ts,
  kind: "tool_finished",
  name: "browser",
  summary: "Captured screenshot",
  is_error: false,
  attachments: [{ id: 123 }],
});
assert.ok(invalidAttHtml.includes("invalid field attachments"), invalidAttHtml);

const previewHtml = renderEntry({
  seq: 4,
  ts,
  kind: "tool_finished",
  name: "browser",
  summary: "Captured viewport PNG screenshot (1280x800, 4096 bytes)",
  is_error: false,
  attachments: [pngAttachment],
});
assert.ok(previewHtml.includes('class="tool-screenshot-preview"'), previewHtml);
assert.ok(previewHtml.includes('href="/api/session/attachments/a7"'), previewHtml);
assert.ok(previewHtml.includes('target="_blank"'), previewHtml);
assert.ok(previewHtml.includes('rel="noopener noreferrer"'), previewHtml);
assert.ok(previewHtml.includes('data-attachment-id="a7"'), previewHtml);
assert.ok(previewHtml.includes('class="tool-screenshot-thumb"'), previewHtml);
assert.ok(previewHtml.includes("browser-screenshot.png (4.0 KiB)"), previewHtml);

const matchedStartHtml = renderEntry(
  { seq: 5, ts, kind: "tool_started", name: "browser", input: '{"action":"screenshot"}' },
  {
    matchedFinish: {
      seq: 6,
      ts,
      kind: "tool_finished",
      name: "browser",
      summary: "Captured viewport PNG screenshot",
      is_error: false,
      attachments: [pngAttachment],
    },
  }
);
assert.ok(matchedStartHtml.includes('class="tool-screenshot-preview"'), matchedStartHtml);
assert.ok(matchedStartHtml.includes('href="/api/session/attachments/a7"'), matchedStartHtml);

function makeToolNode(html) {
  const seqMatch = html.match(/data-seq="([^"]*)"/);
  const statusMatch = html.match(/<span class="([^"]*tool-status[^"]*)">([^<]*)<\/span>/);
  const statusEl = statusMatch ? { className: statusMatch[1], textContent: statusMatch[2] } : null;
  const linkMatches = Array.from(
    html.matchAll(/<a class="tool-screenshot-preview"[^>]*href="([^"]*)"[^>]*data-attachment-id="([^"]*)"[^>]*>/g)
  );
  const previewLinks = linkMatches.map((m) => {
    const imgEl = { src: "", alt: "browser-screenshot.png" };
    return {
      href: m[1],
      dataset: { attachmentId: m[2] },
      imgEl,
      getAttribute(name) { return name === "data-attachment-id" ? m[2] : null; },
      querySelector(sel) { return sel === ".tool-screenshot-thumb" ? imgEl : null; },
    };
  });
  return {
    html,
    seq: seqMatch ? seqMatch[1] : null,
    statusEl,
    previewLinks,
    children: [],
    hasAttribute(name) { return name === "data-seq" && this.seq !== null; },
    getAttribute(name) { return name === "data-seq" ? this.seq : null; },
    appendChild(child) {
      this.children.push(child);
      if (child.previewLinks && child.previewLinks.length > 0) {
        this.previewLinks.push(...child.previewLinks);
      }
      return child;
    },
    querySelector(sel) {
      if (sel === ".tool-status") return this.statusEl;
      if (sel === ".tool-screenshot-preview") return this.previewLinks[0] || null;
      return null;
    },
    querySelectorAll(sel) {
      if (sel === ".tool-screenshot-preview[data-attachment-id]") return this.previewLinks;
      return [];
    },
  };
}

function makeContainer() {
  return {
    children: [],
    scrollHeight: 0,
    scrollTop: 0,
    clientHeight: 100,
    appendChild(node) { this.children.push(node); },
    insertBefore(node, ref) {
      const idx = this.children.indexOf(ref);
      if (idx === -1) this.children.push(node);
      else this.children.splice(idx, 0, node);
    },
    querySelector(sel) {
      if (sel === ".thread-empty") return null;
      const m = sel.match(/^\[data-seq="([^"]+)"\]$/);
      if (m) return this.children.find(c => c.seq === m[1]) || null;
      return null;
    },
  };
}

const threadEl = makeContainer();
const activityEl = makeContainer();
const fetched = [];
const revoked = [];
let blobSeq = 0;

global.document = {
  getElementById(id) {
    if (id === "conversation-thread") return threadEl;
    if (id === "activity") return activityEl;
    return null;
  },
  createElement(tag) {
    if (tag === "template") {
      return {
        _inner: "",
        set innerHTML(v) { this._inner = v; },
        get content() { return { firstElementChild: makeToolNode(this._inner) }; },
      };
    }
    return {};
  },
};

global.URL = {
  createObjectURL(blob) {
    blobSeq += 1;
    return "blob:screenshot-" + blobSeq + ":" + blob.kind;
  },
  revokeObjectURL(url) {
    revoked.push(url);
  },
};

global.fetch = async (url, opts) => {
  fetched.push({ url, headers: opts && opts.headers ? opts.headers : {} });
  return {
    ok: true,
    status: 200,
    async blob() { return { kind: "png" }; },
  };
};

(async () => {
  surfaceToken = "tok-shot-preview";
  pollingStopped = false;

  applyLogEntries([
    { seq: 201, ts, kind: "tool_started", name: "browser", input: '{"action":"screenshot"}' },
    {
      seq: 202,
      ts,
      kind: "tool_finished",
      name: "browser",
      summary: "Captured viewport PNG screenshot",
      is_error: false,
      attachments: [pngAttachment],
    },
    { seq: 203, ts, kind: "tool_started", name: "browser", input: '{"action":"click","target":"e1"}' },
    {
      seq: 204,
      ts,
      kind: "tool_finished",
      name: "browser",
      summary: "Clicked e1",
      is_error: false,
    },
  ]);

  await new Promise((r) => setTimeout(r, 15));

  const shotNode = activityEl.querySelector('[data-seq="201"]');
  assert.ok(shotNode, "matched screenshot tool_started node must exist");
  assert.strictEqual(shotNode.previewLinks.length, 1, "matched tool_started must append preview link");
  assert.strictEqual(fetched.length, 1, "screenshot preview must fetch attachment once");
  assert.strictEqual(fetched[0].url, "/api/session/attachments/a7");
  assert.strictEqual(fetched[0].headers[TOKEN_HEADER], "tok-shot-preview");
  assert.strictEqual(shotNode.previewLinks[0].href, "blob:screenshot-1:png");
  assert.strictEqual(shotNode.previewLinks[0].imgEl.src, "blob:screenshot-1:png");

  const plainNode = activityEl.querySelector('[data-seq="203"]');
  assert.ok(plainNode, "plain browser tool_started node must exist");
  assert.strictEqual(plainNode.previewLinks.length, 0, "tool_finished without attachments must not add previews");

  revokeAllMessageObjectUrls();
  assert.deepStrictEqual(revoked, ["blob:screenshot-1:png"]);

  const linkForRevokeThrow = {
    href: "/api/session/attachments/a8",
    imgEl: { src: "" },
    querySelector(sel) { return sel === ".tool-screenshot-thumb" ? this.imgEl : null; },
  };
  global.fetch = async () => ({
    ok: true,
    status: 200,
    async blob() {
      activeToolObjectUrls.set("a8", "blob:stale-a8");
      return { kind: "png" };
    },
  });
  global.URL = {
    createObjectURL() {
      return "blob:fresh-a8";
    },
    revokeObjectURL() {
      throw new Error("revokeObjectURL boom");
    },
  };
  await assert.rejects(
    () => loadToolScreenshotPreview(linkForRevokeThrow, "a8", surfaceSwitchGeneration),
    /revokeObjectURL boom/,
    "loadToolScreenshotPreview must propagate URL.revokeObjectURL errors"
  );
  activeToolObjectUrls.delete("a8");

  global.fetch = async () => ({
    ok: true,
    status: 200,
    async blob() {
      activeToolObjectUrls.set("a9", "blob:stale-a9");
      return { kind: "png" };
    },
  });
  global.URL = {
    createObjectURL() {
      return "blob:fresh-a9";
    },
  };
  await assert.rejects(
    () => loadToolScreenshotPreview(linkForRevokeThrow, "a9", surfaceSwitchGeneration),
    /URL is missing revokeObjectURL\(\).*a9/,
    "loadToolScreenshotPreview must fail loudly when URL.revokeObjectURL is missing"
  );
  activeToolObjectUrls.delete("a9");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn start_in_folder_two_click_confirmation_for_missing_folder() {
    let html = load_surface_html();
    assert!(
        html.contains(".surface-switcher-start-btn.surface-switcher-start-confirm")
            && html.contains(".surface-switcher-start-hint"),
        "surface CSS must style .surface-switcher-start-confirm and .surface-switcher-start-hint"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeDomEl(tag) {
    const attrs = new Map();
    const listeners = new Map();
    let htmlSet = false;
    return {
      tagName: tag.toUpperCase(),
      id: "",
      className: "",
      type: "",
      value: "",
      hidden: false,
      disabled: false,
      dataset: {},
      children: [],
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      get innerHTML() { return ""; },
      set innerHTML(_) { htmlSet = true; },
      get _htmlSet() { return htmlSet; },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      removeAttribute(k) { attrs.delete(k); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      appendChild(child) { this.children.push(child); return child; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
  }

  function collectNodes(root, out = []) {
    for (const child of root.children) {
      out.push(child);
      collectNodes(child, out);
    }
    return out;
  }

  const runningSurface = {
    id: "surf-host",
    name: "host-repo",
    root: "/tmp/host-repo",
    branch: "main",
    doing: "",
    state: "idle",
    current: true,
    url: "http://127.0.0.1:4100/",
  };

  const pageElements = {
    "surface-switcher": makeDomEl("button"),
    "surface-switcher-list": makeDomEl("div"),
    "lost-server": makeDomEl("div"),
    "surface-stopped": makeDomEl("div"),
  };
  pageElements["surface-stopped"].hidden = true;
  pageElements["lost-server"].hidden = true;

  global.document = {
    createElement(tag) { return makeDomEl(tag); },
    getElementById(id) { return pageElements[id] || null; },
  };
  global.window = {
    location: {
      origin: "http://127.0.0.1:4100",
      href: "http://127.0.0.1:4100/",
      reload() {},
    },
  };

  surfaceToken = "tok-create-confirm";
  surfaceSwitcherOpen = true;
  const container = pageElements["surface-switcher-list"];
  renderSurfaceList(container, [runningSurface], [], []);
  const nodes = collectNodes(container);

  const folderInput = nodes.find(n => n.id === "surface-start-folder");
  const startBtn = nodes.find(n => n.className.includes("surface-switcher-start-btn"));
  const startHint = nodes.find(n => n.className.includes("surface-switcher-start-hint"));
  const startErr = nodes.find(n => n.className.includes("surface-switcher-start-error"));
  assert.ok(folderInput && startBtn && startHint && startErr);
  assert.strictEqual(startBtn.textContent, "Start");
  assert.strictEqual(startHint.hidden, true);
  assert.strictEqual(startErr.hidden, true);

  const fetchCalls = [];
  global.fetch = async (url, opts) => {
    const parsedBody = opts && opts.body ? JSON.parse(opts.body) : null;
    fetchCalls.push({ url, opts, body: parsedBody });
    if (url === "/api/surfaces/start" && !parsedBody.create_if_missing) {
      return {
        ok: false,
        status: 404,
        async text() {
          return JSON.stringify({
            error: "folder does not exist: /Users/test/new-app",
            code: "folder_not_found",
            path: "/Users/test/new-app",
          });
        },
      };
    }
    if (url === "/api/surfaces/start" && parsedBody.create_if_missing === true) {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            name: "new-app",
            url: "http://127.0.0.1:4333/#open=open-new-app",
          };
        },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  folderInput.value = "~/new-app";
  startBtn.listeners.get("click")[0]({ stopPropagation() {} });
  await new Promise(r => setImmediate(r));

  assert.strictEqual(fetchCalls.length, 1);
  assert.strictEqual(fetchCalls[0].url, "/api/surfaces/start");
  assert.deepStrictEqual(fetchCalls[0].body, { folder: "~/new-app" });
  assert.strictEqual(surfaceStartConfirmFolder, "~/new-app");
  assert.strictEqual(startBtn.disabled, false);
  assert.strictEqual(startBtn.textContent, "Create & Start?");
  assert.ok(startBtn.className.includes("surface-switcher-start-confirm"), startBtn.className);
  assert.strictEqual(startBtn.getAttribute("data-start-confirm"), "1");
  assert.strictEqual(startHint.hidden, false);
  assert.strictEqual(
    startHint.textContent,
    'Folder doesn\'t exist yet \u2014 click "Create & Start?" to create /Users/test/new-app'
  );
  assert.strictEqual(startHint._htmlSet, false);
  assert.strictEqual(startErr.hidden, true);
  assert.strictEqual(window.location.href, "http://127.0.0.1:4100/");

  folderInput.value = "~/new-app-2";
  folderInput.listeners.get("input")[0]();
  assert.strictEqual(surfaceStartConfirmFolder, null);
  assert.strictEqual(startBtn.textContent, "Start");
  assert.ok(!startBtn.className.includes("surface-switcher-start-confirm"), startBtn.className);
  assert.strictEqual(startBtn.getAttribute("data-start-confirm"), null);
  assert.strictEqual(startHint.hidden, true);

  folderInput.value = "~/new-app";
  startBtn.listeners.get("click")[0]({ stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(fetchCalls.length, 2);
  assert.deepStrictEqual(fetchCalls[1].body, { folder: "~/new-app" });
  assert.strictEqual(startBtn.textContent, "Create & Start?");

  closeSurfaceSwitcher();
  assert.strictEqual(surfaceStartConfirmFolder, null);
  assert.strictEqual(startBtn.textContent, "Start");
  assert.strictEqual(startHint.hidden, true);

  surfaceSwitcherOpen = true;
  folderInput.value = "~/new-app";
  startBtn.listeners.get("click")[0]({ stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(fetchCalls.length, 3);
  assert.deepStrictEqual(fetchCalls[2].body, { folder: "~/new-app" });
  assert.strictEqual(startBtn.textContent, "Create & Start?");

  folderInput.listeners.get("keydown")[0]({
    key: "Enter",
    preventDefault() {},
  });
  await new Promise(r => setImmediate(r));

  assert.strictEqual(fetchCalls.length, 4);
  assert.deepStrictEqual(fetchCalls[3].body, {
    folder: "~/new-app",
    create_if_missing: true,
  });
  assert.strictEqual(surfaceStartConfirmFolder, null);
  assert.strictEqual(startBtn.textContent, "Start");
  assert.strictEqual(startHint.hidden, true);
  assert.strictEqual(window.location.href, "http://127.0.0.1:4333/#open=open-new-app");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_at_file_autocomplete_navigation_selection_and_escape() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"at-file-popover\"") && html.contains("role=\"listbox\""),
        "surface page must include #at-file-popover with role=listbox"
    );
    assert!(
        html.contains(".at-file-popover {")
            && html.contains(".at-file-dir {")
            && html.contains(".at-file-name {"),
        "surface CSS must style .at-file-popover, .at-file-dir, and .at-file-name"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeStubEl(id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    return {
      id,
      tagName: id === "conversation-input" ? "TEXTAREA" : "DIV",
      value: "",
      selectionStart: 0,
      selectionEnd: 0,
      scrollHeight: 60,
      hidden: id === "at-file-popover",
      disabled: false,
      innerHTML: "",
      textContent: "",
      style: {},
      dataset: {},
      focusCount: 0,
      submitCount: 0,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, on) { if (on) classes.add(c); else classes.delete(c); },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      setSelectionRange(s, e) {
        this.selectionStart = s;
        this.selectionEnd = e;
      },
      focus() { this.focusCount += 1; },
      requestSubmit() { this.submitCount += 1; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      contains(target) { return target === this; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) elements[id] = makeStubEl(id);
    return elements[id];
  }
  const docListeners = new Map();

  global.window = {
    innerHeight: 800,
    location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", hash: "", pathname: "/", search: "" },
    addEventListener() {},
  };
  global.document = {
    getElementById(id) { return getEl(id); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(ev, fn) {
      if (!docListeners.has(ev)) docListeners.set(ev, []);
      docListeners.get(ev).push(fn);
    },
  };

  bindEvents();

  const convInput = getEl("conversation-input");
  const convForm = getEl("conversation-form");
  const popover = getEl("at-file-popover");

  surfaceToken = "tok-at-files";
  hostSurfaceId = "surf-host";
  activeSurfaceId = "surf-host";
  pollingStopped = false;
  composerHistory.push("previous composer message");

  const fetched = [];
  let cancelCalls = 0;
  let pendingResolvers = [];

  global.fetch = (url, opts) => {
    fetched.push({ url, headers: opts && opts.headers ? opts.headers : {} });
    if (url === "/api/session/cancel") {
      cancelCalls += 1;
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() { return { cancelled: true, kind: "turn" }; },
      });
    }
    if (url === "/api/files?q=serve&limit=12") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() {
          return {
            files: [
              "crates/blyte-cli/src/serve.rs",
              "crates/blyte-cli/src/serve_events.rs",
              "README.md",
            ],
            total: 3,
          };
        },
      });
    }
    if (url.startsWith("/api/proxy/surf-other/api/files?q=prox&limit=12")) {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() {
          return { files: ["src/proxy.rs"], total: 1 };
        },
      });
    }
    if (url === "/api/files?q=slow&limit=12" || url === "/api/files?q=fast&limit=12") {
      return new Promise((resolve) => {
        pendingResolvers.push({ url, resolve });
      });
    }
    return Promise.reject(new Error("unexpected fetch: " + url));
  };

  convInput.value = "check @serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();

  await new Promise((r) => setTimeout(r, 110));

  assert.strictEqual(fetched.length, 1);
  assert.strictEqual(fetched[0].url, "/api/files?q=serve&limit=12");
  assert.strictEqual(fetched[0].headers[TOKEN_HEADER], "tok-at-files");
  assert.strictEqual(atFilePopoverOpen, true);
  assert.strictEqual(popover.hidden, false);
  assert.ok(popover.innerHTML.includes('<span class="at-file-dir">crates/blyte-cli/src/</span>'), popover.innerHTML);
  assert.ok(popover.innerHTML.includes('<span class="at-file-name">serve.rs</span>'), popover.innerHTML);
  assert.strictEqual(atFileActiveIndex, 0);

  let downPrevented = false;
  handleComposerKeydown({
    key: "ArrowDown",
    preventDefault() { downPrevented = true; },
  });
  assert.strictEqual(downPrevented, true);
  assert.strictEqual(atFileActiveIndex, 1);
  assert.strictEqual(convInput.value, "check @serve");

  let enterPrevented = false;
  handleComposerKeydown({
    key: "Enter",
    preventDefault() { enterPrevented = true; },
  });
  assert.strictEqual(enterPrevented, true);
  assert.strictEqual(convForm.submitCount, 0);
  assert.strictEqual(atFilePopoverOpen, false);
  assert.strictEqual(popover.hidden, true);
  assert.strictEqual(convInput.value, "check crates/blyte-cli/src/serve_events.rs ");
  assert.strictEqual(convInput.selectionStart, convInput.value.length);
  assert.ok(convInput.focusCount >= 1);

  convInput.value = "@serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(atFilePopoverOpen, true);

  let tabPrevented = false;
  handleComposerKeydown({
    key: "Tab",
    preventDefault() { tabPrevented = true; },
  });
  assert.strictEqual(tabPrevented, true);
  assert.strictEqual(convInput.value, "crates/blyte-cli/src/serve.rs ");
  assert.strictEqual(atFilePopoverOpen, false);

  convInput.value = "open @serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(atFilePopoverOpen, true);

  const focusBeforeClick = convInput.focusCount;
  const clickListener = popover.listeners.get("click")[0];
  clickListener({
    target: {
      closest(sel) {
        if (sel === "[data-at-file-index]") {
          return { dataset: { atFileIndex: "2" } };
        }
        return null;
      },
    },
  });
  assert.strictEqual(convInput.value, "open README.md ");
  assert.strictEqual(atFilePopoverOpen, false);
  assert.strictEqual(convInput.focusCount, focusBeforeClick + 1);

  convInput.value = "!cat @serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  const fetchCountBeforeShell = fetched.length;
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(fetched.length, fetchCountBeforeShell);
  assert.strictEqual(atFilePopoverOpen, false);

  convInput.value = "@serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(atFilePopoverOpen, true);

  sessionBusy = true;
  let globalEscPrevented = false;
  handleGlobalKeydown({
    key: "Escape",
    preventDefault() { globalEscPrevented = true; },
  });
  assert.strictEqual(globalEscPrevented, true);
  assert.strictEqual(atFilePopoverOpen, false);
  assert.strictEqual(popover.hidden, true);
  assert.strictEqual(cancelCalls, 0);

  convInput.value = "@serve";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(atFilePopoverOpen, true);

  let composerEscPrevented = false;
  let composerEscStopped = false;
  handleComposerKeydown({
    key: "Escape",
    preventDefault() { composerEscPrevented = true; },
    stopPropagation() { composerEscStopped = true; },
  });
  assert.strictEqual(composerEscPrevented, true);
  assert.strictEqual(composerEscStopped, true);
  assert.strictEqual(atFilePopoverOpen, false);
  assert.strictEqual(cancelCalls, 0);
  sessionBusy = false;

  pendingResolvers = [];
  convInput.value = "@slow";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(pendingResolvers.length, 1);

  convInput.value = "@fast";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(pendingResolvers.length, 2);

  pendingResolvers[1].resolve({
    ok: true,
    status: 200,
    async json() { return { files: ["src/fast.rs"], total: 1 }; },
  });
  await new Promise((r) => setImmediate(r));
  assert.deepStrictEqual(atFileItems, ["src/fast.rs"]);

  pendingResolvers[0].resolve({
    ok: true,
    status: 200,
    async json() { return { files: ["src/slow.rs"], total: 1 }; },
  });
  await new Promise((r) => setImmediate(r));
  assert.deepStrictEqual(atFileItems, ["src/fast.rs"]);

  activeSurfaceId = "surf-other";
  convInput.value = "@prox";
  convInput.setSelectionRange(convInput.value.length, convInput.value.length);
  handleComposerInput();
  await new Promise((r) => setTimeout(r, 110));
  assert.strictEqual(fetched[fetched.length - 1].url, "/api/proxy/surf-other/api/files?q=prox&limit=12");
  assert.deepStrictEqual(atFileItems, ["src/proxy.rs"]);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn workspace_rail_add_button_toggles_inline_start_form_tab_complete_and_create_confirm() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"workspace-rail-add\"")
            && html.contains("title=\"Open or create surface (Cmd+Shift+O)\"")
            && html.contains("aria-label=\"Open or create surface\""),
        "surface HTML must contain #workspace-rail-add with expected title and aria-label"
    );
    assert!(
        html.contains("id=\"rail-start-form\"")
            && html.contains("id=\"rail-start-folder\"")
            && html.contains("spellcheck=\"false\"")
            && html.contains("id=\"rail-start-submit\""),
        "surface HTML must contain inline #rail-start-form inside #workspace-rail"
    );
    assert!(
        html.contains(".workspace-rail-add {") && html.contains(".rail-start-form {"),
        "surface CSS must style .workspace-rail-add and .rail-start-form"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeDomEl(tag, id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    return {
      tagName: tag.toUpperCase(),
      id: id || "",
      className: "",
      type: "",
      value: "",
      hidden: id === "surface-switcher-list" || id === "rail-start-form" || id === "rail-start-completions" || id === "rail-start-hint" || id === "rail-start-error",
      disabled: false,
      spellcheck: id !== "rail-start-folder",
      dataset: {},
      style: {},
      children: [],
      focusCount: 0,
      selectionRange: null,
      scrollIntoViewCount: 0,
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      innerHTML: "",
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, on) { if (on) classes.add(c); else classes.delete(c); },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(child) { this.children.push(child); return child; },
      focus() {
        this.focusCount += 1;
        global.document.activeElement = this;
      },
      setSelectionRange(start, end) { this.selectionRange = [start, end]; },
      scrollIntoView() { this.scrollIntoViewCount += 1; },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      contains(target) {
        if (target === this) return true;
        return this.children.some(c => typeof c.contains === "function" && c.contains(target));
      },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
  }

  function fireKeydown(el, props) {
    let prevented = false;
    let stopped = false;
    const ev = Object.assign({
      target: el,
      preventDefault() { prevented = true; },
      stopPropagation() { stopped = true; },
    }, props);
    for (const fn of (el.listeners.get("keydown") || [])) {
      fn(ev);
    }
    return { prevented, stopped };
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) elements[id] = makeDomEl(id.includes("input") || id.includes("folder") ? "input" : "div", id);
    return elements[id];
  }
  const docListeners = new Map();
  let navigatedHref = "";

  global.window = {
    innerHeight: 800,
    location: {
      origin: "http://127.0.0.1:4100",
      get href() { return navigatedHref || "http://127.0.0.1:4100/"; },
      set href(v) { navigatedHref = String(v); },
      hash: "",
      pathname: "/",
      search: "",
      reload() {},
    },
    addEventListener() {},
  };
  global.document = {
    activeElement: null,
    createElement(tag) { return makeDomEl(tag, ""); },
    getElementById(id) { return getEl(id); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(ev, fn) {
      if (!docListeners.has(ev)) docListeners.set(ev, []);
      docListeners.get(ev).push(fn);
    },
  };

  const fetchCalls = [];
  let startAttempt = 0;
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts });
    if (url.startsWith("/api/folders/complete?prefix=")) {
      const prefix = decodeURIComponent(url.slice("/api/folders/complete?prefix=".length));
      if (prefix === "/tmp/r") {
        return {
          ok: true,
          status: 200,
          async json() { return { matches: ["/tmp/repos/"], common_prefix: "/tmp/repos/" }; },
        };
      }
      if (prefix === "/tmp/repos/") {
        return {
          ok: true,
          status: 200,
          async json() {
            return {
              matches: ["/tmp/repos/alpha/", "/tmp/repos/beta/"],
              common_prefix: "/tmp/repos/",
            };
          },
        };
      }
      return { ok: true, status: 200, async json() { return { matches: [], common_prefix: null }; } };
    }
    if (url === "/api/surfaces/start") {
      startAttempt += 1;
      const body = JSON.parse(opts.body);
      if (startAttempt === 1) {
        assert.strictEqual(body.folder, "/tmp/brand-new-dir");
        assert.strictEqual(body.create_if_missing, undefined);
        return {
          ok: false,
          status: 404,
          async text() {
            return JSON.stringify({ code: "folder_not_found", path: "/tmp/brand-new-dir", error: "not found" });
          },
        };
      }
      assert.strictEqual(body.folder, "/tmp/brand-new-dir");
      assert.strictEqual(body.create_if_missing, true);
      return {
        ok: true,
        status: 200,
        async json() { return { url: "http://127.0.0.1:4202/#token=newtok" }; },
      };
    }
    if (url === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces: [], stopped: [], folders: [] }; } };
    }
    throw new Error("unexpected fetch: " + url);
  };

  surfaceToken = "tok-rail-inline";
  bindEvents();

  const railAddBtn = getEl("workspace-rail-add");
  const railForm = getEl("rail-start-form");
  const railInput = getEl("rail-start-folder");
  const railSubmit = getEl("rail-start-submit");
  const railCompletions = getEl("rail-start-completions");
  const railHint = getEl("rail-start-hint");
  const switcherList = getEl("surface-switcher-list");

  assert.strictEqual(railForm.hidden, true);
  assert.strictEqual(surfaceSwitcherOpen, false);
  assert.strictEqual(switcherList.hidden, true);

  let stopped = false;
  railAddBtn.listeners.get("click")[0]({
    target: railAddBtn,
    stopPropagation() { stopped = true; },
  });
  assert.strictEqual(stopped, true);
  assert.strictEqual(railStartFormOpen, true);
  assert.strictEqual(railForm.hidden, false);
  assert.strictEqual(railAddBtn.getAttribute("aria-expanded"), "true");
  assert.strictEqual(surfaceSwitcherOpen, false, "rail + must NOT open top-bar #surface-switcher");
  assert.strictEqual(switcherList.hidden, true, "top-bar #surface-switcher-list must stay hidden");
  assert.strictEqual(global.document.activeElement, railInput);

  railInput.value = "/tmp/r";
  const tabRes = fireKeydown(railInput, { key: "Tab" });
  assert.strictEqual(tabRes.prevented, true);
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.strictEqual(railInput.value, "/tmp/repos/");
  assert.strictEqual(railCompletions.hidden, false);
  assert.deepStrictEqual(railCompletions.children.map(c => c.textContent), ["alpha/", "beta/"]);

  sessionBusy = true;
  const esc1 = fireKeydown(railInput, { key: "Escape" });
  assert.strictEqual(esc1.prevented, true);
  assert.strictEqual(esc1.stopped, true);
  assert.strictEqual(railCompletions.hidden, true);
  assert.strictEqual(railStartFormOpen, true, "first Escape closes completions only");

  const esc2 = fireKeydown(railInput, { key: "Escape" });
  assert.strictEqual(esc2.prevented, true);
  assert.strictEqual(esc2.stopped, true);
  assert.strictEqual(railStartFormOpen, false, "second Escape collapses #rail-start-form");
  assert.strictEqual(railForm.hidden, true);
  assert.strictEqual(global.document.activeElement, railAddBtn);
  assert.ok(!fetchCalls.some(c => c.url === "/api/session/cancel"), "Escape on rail form must not cancel active work");
  sessionBusy = false;

  railAddBtn.listeners.get("click")[0]({ target: railAddBtn, stopPropagation() {} });
  assert.strictEqual(railStartFormOpen, true);
  assert.strictEqual(railForm.hidden, false);

  railInput.value = "/tmp/brand-new-dir";
  for (const fn of (railInput.listeners.get("input") || [])) fn();
  railSubmit.listeners.get("click")[0]({ target: railSubmit, stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.strictEqual(railSubmit.textContent, "Create & Start?");
  assert.ok(railSubmit.className.includes("surface-switcher-start-confirm"), railSubmit.className);
  assert.strictEqual(railSubmit.getAttribute("data-start-confirm"), "1");
  assert.strictEqual(railHint.hidden, false);
  assert.ok(railHint.textContent.includes("/tmp/brand-new-dir"));

  railSubmit.listeners.get("click")[0]({ target: railSubmit, stopPropagation() {} });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.strictEqual(startAttempt, 2);
  assert.strictEqual(railStartFormOpen, false, "form must collapse after starting");
  assert.strictEqual(railForm.hidden, true);
  assert.ok(navigatedHref.startsWith("http://127.0.0.1:4202/"), navigatedHref);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn surface_branch_pill_renders_dirty_clean_hidden_and_switches() {
    let html = load_surface_html();
    let switcher_wrap_idx = html
        .find("id=\"surface-switcher-wrap\"")
        .expect("surface HTML must contain #surface-switcher-wrap");
    let branch_idx = html
        .find("id=\"surface-branch\"")
        .expect("surface HTML must contain #surface-branch");
    assert!(
        branch_idx > switcher_wrap_idx,
        "#surface-branch must appear right beside #surface-switcher-wrap"
    );
    assert!(
        html.contains(".surface-branch {") && html.contains(".surface-branch-dirty {"),
        "surface CSS must style .surface-branch and .surface-branch-dirty"
    );

    let harness = r##"
const assert = require("assert");

function makeEl(id) {
  const attrs = new Map();
  const classes = new Set();
  const metricVal = { textContent: "" };
  return {
    id,
    hidden: id === "surface-branch",
    innerHTML: "",
    textContent: "",
    value: "",
    disabled: false,
    dataset: {},
    style: {},
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, on) { if (on) classes.add(c); else classes.delete(c); },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    removeAttribute(k) { attrs.delete(k); },
    querySelector(sel) {
      if (sel === ".metric-val") return metricVal;
      return null;
    },
    querySelectorAll() { return []; },
  };
}

const elements = {};
function getEl(id) {
  if (!elements[id]) elements[id] = makeEl(id);
  return elements[id];
}

global.document = {
  title: "blyte",
  hidden: false,
  getElementById(id) { return getEl(id); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
};
global.window = {
  location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", hash: "", pathname: "/", search: "" },
  history: { replaceState() {} },
};

const baseSession = {
  session_id: "sess-1",
  surface_id: "surf-1",
  repo: "blyte",
  model: "claude-sonnet-4-6",
  started_at: 1700000000,
  effort: null,
  effort_supported: true,
  busy: false,
  queued: 0,
  last_seq: 0,
};

assert.strictEqual(validateSession(baseSession, "/api/session"), null);
assert.strictEqual(
  validateSession(Object.assign({}, baseSession, { git_branch: "main", git_dirty: true }), "/api/session"),
  null
);
assert.strictEqual(
  validateSession(Object.assign({}, baseSession, { git_branch: null, git_dirty: false }), "/api/session"),
  null
);
assert.ok(
  validateSession(Object.assign({}, baseSession, { git_branch: 42 }), "/api/session").includes("git_branch")
);
assert.ok(
  validateSession(Object.assign({}, baseSession, { git_dirty: "true" }), "/api/session").includes("git_dirty")
);

const branchEl = getEl("surface-branch");

applySessionState(Object.assign({}, baseSession, { git_branch: "main", git_dirty: true }), true);
assert.strictEqual(branchEl.hidden, false);
assert.ok(branchEl.innerHTML.includes('<span class="surface-branch-name">main</span>'), branchEl.innerHTML);
assert.ok(
  branchEl.innerHTML.includes('class="surface-branch-dirty"')
    && branchEl.innerHTML.includes('title="Uncommitted changes"')
    && branchEl.innerHTML.includes(">*</span>"),
  branchEl.innerHTML
);

applySessionState(Object.assign({}, baseSession, { git_branch: "feat/clean-branch", git_dirty: false }), false);
assert.strictEqual(branchEl.hidden, false);
assert.ok(branchEl.innerHTML.includes('<span class="surface-branch-name">feat/clean-branch</span>'), branchEl.innerHTML);
assert.ok(!branchEl.innerHTML.includes("surface-branch-dirty"), branchEl.innerHTML);
assert.ok(!branchEl.innerHTML.includes("*"), branchEl.innerHTML);

applySessionState(Object.assign({}, baseSession, { git_branch: null, git_dirty: false }), false);
assert.strictEqual(branchEl.hidden, true);
assert.strictEqual(branchEl.innerHTML, "");

applySessionState(Object.assign({}, baseSession, { git_branch: "main", git_dirty: true }), false);
assert.strictEqual(branchEl.hidden, false);

pollingStopped = true;
state.surfacesList = [
  { id: "surf-1", name: "blyte", branch: "main", state: "idle", current: true, url: "http://127.0.0.1:4100/" },
  { id: "surf-2", name: "other-repo", branch: "release/v2", state: "idle", current: false, url: "http://127.0.0.1:4101/" },
];
cachedRunningSurfaces = state.surfacesList.slice();

switchToSurfaceInPlace("surf-2");
assert.strictEqual(branchEl.hidden, false);
assert.ok(branchEl.innerHTML.includes('<span class="surface-branch-name">release/v2</span>'), branchEl.innerHTML);
assert.ok(!branchEl.innerHTML.includes("surface-branch-dirty"), branchEl.innerHTML);

applySessionState(
  Object.assign({}, baseSession, {
    surface_id: "surf-2",
    repo: "other-repo",
    git_branch: "release/v2",
    git_dirty: true,
  }),
  true
);
assert.strictEqual(branchEl.hidden, false);
assert.ok(branchEl.innerHTML.includes('<span class="surface-branch-name">release/v2</span>'), branchEl.innerHTML);
assert.ok(branchEl.innerHTML.includes(">*</span>"), branchEl.innerHTML);
"##;
    run_surface_script(harness);
}

#[test]
fn surface_switcher_folder_tab_completion_spellcheck_and_navigation() {
    let html = load_surface_html();
    assert!(
        html.contains(".surface-switcher-completions {")
            && html.contains(".surface-switcher-complete-item {")
            && html.contains(".surface-switcher-complete-item.is-active {"),
        "surface CSS must style folder completion dropdown and active item"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeDomEl(tag) {
    const attrs = new Map();
    const listeners = new Map();
    const el = {
      tagName: String(tag || "div").toUpperCase(),
      id: "",
      type: "",
      className: "",
      value: "",
      hidden: false,
      disabled: false,
      spellcheck: true,
      dataset: {},
      children: [],
      focusCount: 0,
      selectionRange: null,
      _text: "",
      get textContent() { return this._text; },
      set textContent(v) {
        this._text = String(v);
        if (this._text === "") this.children = [];
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      removeAttribute(k) { attrs.delete(k); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      appendChild(child) { this.children.push(child); return child; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      focus() {
        this.focusCount += 1;
        global.document.activeElement = this;
      },
      setSelectionRange(start, end) {
        this.selectionRange = [start, end];
      },
      scrollIntoView() {},
      listeners,
    };
    return el;
  }

  function collectNodes(root, out = []) {
    for (const child of root.children) {
      out.push(child);
      collectNodes(child, out);
    }
    return out;
  }

  function fireKeydown(el, props) {
    let prevented = false;
    let stopped = false;
    const ev = Object.assign({
      preventDefault() { prevented = true; },
      stopPropagation() { stopped = true; },
    }, props);
    for (const fn of (el.listeners.get("keydown") || [])) {
      fn(ev);
    }
    return { prevented, stopped };
  }

  const runningSurface = {
    id: "surf-host",
    name: "host-repo",
    root: "/tmp/host-repo",
    branch: "main",
    doing: "",
    state: "idle",
    current: true,
    url: "http://127.0.0.1:4100/",
  };

  const pageElements = {
    "surface-switcher": makeDomEl("button"),
    "surface-switcher-list": makeDomEl("div"),
    "lost-server": makeDomEl("div"),
    "surface-stopped": makeDomEl("div"),
  };

  global.document = {
    activeElement: null,
    createElement(tag) { return makeDomEl(tag); },
    getElementById(id) { return pageElements[id] || null; },
  };
  global.window = {
    location: {
      origin: "http://127.0.0.1:4100",
      href: "http://127.0.0.1:4100/",
      reload() {},
    },
  };

  hostSurfaceId = "surf-host";
  activeSurfaceId = "surf-peer";
  assert.strictEqual(
    apiUrl("/api/folders/complete?prefix=%2Ftmp%2F"),
    "/api/folders/complete?prefix=%2Ftmp%2F"
  );

  surfaceToken = "tok-folder-complete";
  surfaceSwitcherOpen = true;
  const container = pageElements["surface-switcher-list"];
  renderSurfaceList(container, [runningSurface], [], []);
  const nodes = collectNodes(container);

  const folderInput = nodes.find(n => n.id === "surface-start-folder");
  const completeList = nodes.find(n => n.id === "surface-start-completions");
  assert.ok(folderInput && completeList);
  assert.strictEqual(folderInput.getAttribute("spellcheck"), "false");
  assert.strictEqual(folderInput.spellcheck, false);
  assert.strictEqual(folderInput.getAttribute("autocomplete"), "off");
  assert.strictEqual(completeList.hidden, true);

  const fetchCalls = [];
  const fixtures = {
    "/Users/dev/r": {
      matches: ["/Users/dev/repos/"],
      common_prefix: "/Users/dev/repos/",
    },
    "/Users/dev/repos/": {
      matches: [
        "/Users/dev/repos/blyte/",
        "/Users/dev/repos/example-services/",
        "/Users/dev/repos/zeta-app/",
      ],
      common_prefix: "/Users/dev/repos/",
    },
    "/Users/dev/repos/b": {
      matches: [
        "/Users/dev/repos/bl-alpha/",
        "/Users/dev/repos/bl-beta/",
      ],
      common_prefix: "/Users/dev/repos/bl-",
    },
    "/Users/dev/repos/bl-alpha/": {
      matches: ["/Users/dev/repos/bl-alpha/crates/"],
      common_prefix: "/Users/dev/repos/bl-alpha/crates/",
    },
    "/Users/dev/repos/example-services/": {
      matches: ["/Users/dev/repos/example-services/api/"],
      common_prefix: "/Users/dev/repos/example-services/api/",
    },
    "/Users/dev/repos/zeta-app/": {
      matches: [],
      common_prefix: null,
    },
  };

  global.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts });
    if (url.startsWith("/api/folders/complete?prefix=")) {
      const prefix = decodeURIComponent(url.slice("/api/folders/complete?prefix=".length));
      const body = fixtures[prefix] || { matches: [], common_prefix: null };
      return {
        ok: true,
        status: 200,
        async json() { return body; },
      };
    }
    throw new Error("unexpected fetch: " + url);
  };

  folderInput.focus();
  folderInput.value = "/Users/dev/r";
  const tabSingle = fireKeydown(folderInput, { key: "Tab" });
  assert.strictEqual(tabSingle.prevented, true, "Tab must preventDefault to keep focus");
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.strictEqual(global.document.activeElement, folderInput, "focus must stay on folder input");
  assert.strictEqual(folderInput.value, "/Users/dev/repos/");
  assert.strictEqual(fetchCalls.length, 2);
  assert.strictEqual(
    fetchCalls[0].url,
    "/api/folders/complete?prefix=" + encodeURIComponent("/Users/dev/r")
  );
  assert.strictEqual(fetchCalls[0].opts.headers["X-Blyte-Token"], "tok-folder-complete");
  assert.strictEqual(
    fetchCalls[1].url,
    "/api/folders/complete?prefix=" + encodeURIComponent("/Users/dev/repos/")
  );
  assert.strictEqual(completeList.hidden, false);
  assert.deepStrictEqual(
    completeList.children.map(c => c.textContent),
    ["blyte/", "example-services/", "zeta-app/"]
  );

  const down1 = fireKeydown(folderInput, { key: "ArrowDown" });
  assert.strictEqual(down1.prevented, true);
  assert.strictEqual(completeList.children[0].getAttribute("aria-selected"), "true");
  const down2 = fireKeydown(folderInput, { key: "ArrowDown" });
  assert.strictEqual(down2.prevented, true);
  assert.strictEqual(completeList.children[1].getAttribute("aria-selected"), "true");

  const tabHighlighted = fireKeydown(folderInput, { key: "Tab" });
  assert.strictEqual(tabHighlighted.prevented, true);
  await new Promise(r => setImmediate(r));
  assert.strictEqual(folderInput.value, "/Users/dev/repos/example-services/");
  assert.strictEqual(global.document.activeElement, folderInput);
  assert.deepStrictEqual(
    completeList.children.map(c => c.textContent),
    ["api/"]
  );

  const esc = fireKeydown(folderInput, { key: "Escape" });
  assert.strictEqual(esc.prevented, true);
  assert.strictEqual(esc.stopped, true, "Escape must stop propagation while closing completions");
  assert.strictEqual(completeList.hidden, true);
  assert.strictEqual(surfaceSwitcherOpen, true, "Escape must not close surface switcher");

  folderInput.value = "/Users/dev/repos/b";
  const tabCommon = fireKeydown(folderInput, { key: "Tab" });
  assert.strictEqual(tabCommon.prevented, true);
  await new Promise(r => setImmediate(r));
  assert.strictEqual(folderInput.value, "/Users/dev/repos/bl-");
  assert.strictEqual(completeList.hidden, false);
  assert.deepStrictEqual(
    completeList.children.map(c => c.textContent),
    ["bl-alpha/", "bl-beta/"]
  );

  let clickPrevented = false;
  let clickStopped = false;
  completeList.children[0].listeners.get("click")[0]({
    preventDefault() { clickPrevented = true; },
    stopPropagation() { clickStopped = true; },
  });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(clickPrevented, true);
  assert.strictEqual(clickStopped, true);
  assert.strictEqual(folderInput.value, "/Users/dev/repos/bl-alpha/");
  assert.deepStrictEqual(
    completeList.children.map(c => c.textContent),
    ["crates/"]
  );

  folderInput.value = "/Users/dev/repos/";
  fireKeydown(folderInput, { key: "Tab" });
  await new Promise(r => setImmediate(r));
  assert.strictEqual(completeList.hidden, false);
  fireKeydown(folderInput, { key: "ArrowUp" });
  assert.strictEqual(completeList.children[2].getAttribute("aria-selected"), "true");
  const enterSelected = fireKeydown(folderInput, { key: "Enter" });
  assert.strictEqual(enterSelected.prevented, true);
  await new Promise(r => setImmediate(r));
  assert.strictEqual(folderInput.value, "/Users/dev/repos/zeta-app/");
  assert.strictEqual(completeList.hidden, true);
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn composer_slash_commands_popover_autocomplete_execution_and_escape() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"slash-cmd-popover\"") && html.contains("role=\"listbox\""),
        "surface HTML must contain #slash-cmd-popover with role=listbox"
    );
    assert!(
        html.contains(".slash-cmd-popover {"),
        "surface CSS must style .slash-cmd-popover"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(tag, id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const el = {
      tagName: String(tag || "div").toUpperCase(),
      id: id || "",
      className: "",
      value: "",
      hidden: id === "slash-cmd-popover" || id === "at-file-popover" || id === "shortcuts-modal" || id === "shortcuts-backdrop" || id === "rail-start-form" || id === "composer-shell-indicator",
      disabled: false,
      selectionStart: 0,
      selectionEnd: 0,
      innerHTML: "",
      textContent: "",
      dataset: {},
      style: {},
      scrollHeight: 40,
      focusCount: 0,
      clickCount: 0,
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, on) { if (on) classes.add(c); else classes.delete(c); },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      focus() {
        this.focusCount += 1;
        global.document.activeElement = this;
      },
      click() { this.clickCount += 1; },
      setSelectionRange(s, e) {
        this.selectionStart = s;
        this.selectionEnd = e;
      },
      requestSubmit() {
        for (const fn of (listeners.get("submit") || [])) {
          fn({ preventDefault() {} });
        }
      },
      querySelector() { return null; },
      querySelectorAll() { return []; },
      contains(target) { return target === this; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
    return el;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) {
      const tag = id === "conversation-input" ? "textarea" : (id === "conversation-form" ? "form" : "div");
      elements[id] = makeEl(tag, id);
    }
    return elements[id];
  }
  const docListeners = new Map();
  let navigatedHref = "";

  global.window = {
    innerHeight: 900,
    location: {
      origin: "http://127.0.0.1:4100",
      get href() { return navigatedHref || "http://127.0.0.1:4100/"; },
      set href(v) { navigatedHref = String(v); },
      pathname: "/",
      search: "",
      hash: "",
    },
    history: { replaceState() {} },
    addEventListener() {},
  };
  global.document = {
    activeElement: null,
    title: "blyte",
    hidden: false,
    createElement(tag) { return makeEl(tag, ""); },
    getElementById(id) { return getEl(id); },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    addEventListener(ev, fn) {
      if (!docListeners.has(ev)) docListeners.set(ev, []);
      docListeners.get(ev).push(fn);
    },
  };

  const baseSession = {
    session_id: "sess-1",
    surface_id: "surf-1",
    repo: "blyte",
    model: "claude-sonnet-4-6",
    started_at: 1700000000,
    effort: null,
    effort_supported: true,
    busy: false,
    queued: 0,
    last_seq: 0,
  };

  const calls = [];
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    if (url === "/api/session/clear") {
      return { ok: true, status: 200, async json() { return baseSession; } };
    }
    if (url === "/api/surface/yolo") {
      const body = JSON.parse(opts.body);
      return { ok: true, status: 200, async json() { return { yolo: Boolean(body.enabled) }; } };
    }
    if (url === "/api/session/model") {
      const body = JSON.parse(opts.body);
      return { ok: true, status: 200, async json() { return Object.assign({}, baseSession, { model: body.model }); } };
    }
    if (url === "/api/session/effort") {
      const body = JSON.parse(opts.body);
      return { ok: true, status: 200, async json() { return Object.assign({}, baseSession, { effort: body.effort }); } };
    }
    if (url === "/api/surfaces/reload-all") {
      return { ok: true, status: 200, async json() { return { reloaded: [], failed: [] }; } };
    }
    if (url === "/api/surfaces") {
      return { ok: true, status: 200, async json() { return { surfaces: [], stopped: [], folders: [] }; } };
    }
    if (url === "/api/health/provider?force=1") {
      return { ok: true, status: 200, async json() { return { status: "healthy" }; } };
    }
    if (url === "/api/session/messages") {
      throw new Error("slash command must NOT POST /api/session/messages");
    }
    throw new Error("unexpected fetch: " + url);
  };

  surfaceToken = "tok-slash";
  sessionState = Object.assign({}, baseSession);
  modelsList = [
    { id: "claude-sonnet-4-6", label: "Claude Sonnet 4.6" },
    { id: "claude-opus-4-6", label: "Claude Opus 4.6" },
  ];
  composerHistory.push("older prompt");
  bindEvents();

  const input = getEl("conversation-input");
  const popover = getEl("slash-cmd-popover");

  function setInputAndFire(val) {
    input.value = val;
    input.selectionStart = val.length;
    input.selectionEnd = val.length;
    for (const fn of (input.listeners.get("input") || [])) fn();
  }

  function fireKey(key, extra) {
    let prevented = false;
    let stopped = false;
    const ev = Object.assign({
      key,
      target: input,
      shiftKey: false,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      preventDefault() { prevented = true; },
      stopPropagation() { stopped = true; },
    }, extra || {});
    for (const fn of (input.listeners.get("keydown") || [])) fn(ev);
    return { prevented, stopped };
  }

  setInputAndFire("/cl");
  assert.strictEqual(slashCmdPopoverOpen, true, "typing /cl must open #slash-cmd-popover");
  assert.strictEqual(popover.hidden, false);
  assert.ok(popover.innerHTML.includes("/clear"), popover.innerHTML);

  const enterClear = fireKey("Enter");
  assert.strictEqual(enterClear.prevented, true);
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.strictEqual(input.value, "", "/clear must clear composer");
  assert.strictEqual(slashCmdPopoverOpen, false);
  assert.strictEqual(popover.hidden, true);
  assert.ok(calls.some(c => c.url === "/api/session/clear"), "Enter on /cl must POST /api/session/clear");
  assert.ok(!calls.some(c => c.url === "/api/session/messages"), "must NOT POST /api/session/messages");

  setInputAndFire("/");
  assert.strictEqual(slashCmdPopoverOpen, true);
  const firstIdx = slashCmdActiveIndex;
  const downEv = fireKey("ArrowDown");
  assert.strictEqual(downEv.prevented, true);
  assert.strictEqual(slashCmdActiveIndex, firstIdx + 1);
  assert.strictEqual(input.value, "/", "ArrowDown while popover open must not trigger composer history");

  setInputAndFire("/mo");
  const tabEv = fireKey("Tab");
  assert.strictEqual(tabEv.prevented, true);
  assert.strictEqual(input.value, "/model ");
  assert.strictEqual(slashCmdPopoverOpen, false, "trailing space after /model closes popover for argument entry");

  input.value = "/model opus";
  fireKey("Enter");
  await new Promise(r => setImmediate(r));
  assert.strictEqual(input.value, "");
  assert.ok(
    calls.some(c => c.url === "/api/session/model" && JSON.parse(c.opts.body).model === "claude-opus-4-6"),
    "/model opus must switch to matching loaded model"
  );

  input.value = "/effort high";
  fireKey("Enter");
  await new Promise(r => setImmediate(r));
  assert.ok(
    calls.some(c => c.url === "/api/session/effort" && JSON.parse(c.opts.body).effort === "high"),
    "/effort high must POST /api/session/effort"
  );

  setInputAndFire("/yolo");
  fireKey("Enter");
  await new Promise(r => setImmediate(r));
  assert.strictEqual(input.value, "");
  assert.ok(
    calls.some(c => c.url === "/api/surface/yolo" && JSON.parse(c.opts.body).enabled === true),
    "/yolo must toggle YOLO mode"
  );
  assert.strictEqual(surfaceYoloEnabled, true);

  setInputAndFire("/shortcuts");
  fireKey("Enter");
  assert.strictEqual(input.value, "");
  assert.strictEqual(shortcutsModalOpen, true, "/shortcuts must open shortcuts modal");
  assert.strictEqual(getEl("shortcuts-modal").hidden, false);
  closeShortcutsModal(false);

  setInputAndFire("/new");
  fireKey("Enter");
  assert.strictEqual(railStartFormOpen, true, "/new must open inline #rail-start-form");
  assert.strictEqual(getEl("rail-start-form").hidden, false);
  closeRailStartForm(false);

  setInputAndFire("/cost");
  fireKey("Enter");
  assert.strictEqual(getEl("usage-link").clickCount, 1, "/cost must open Usage panel");

  sessionBusy = true;
  setInputAndFire("/");
  assert.strictEqual(slashCmdPopoverOpen, true);
  const escEv = fireKey("Escape");
  assert.strictEqual(escEv.prevented, true);
  assert.strictEqual(escEv.stopped, true);
  assert.strictEqual(slashCmdPopoverOpen, false);
  assert.strictEqual(popover.hidden, true);
  assert.ok(!calls.some(c => c.url === "/api/session/cancel"), "Escape on slash popover must not cancel active work");
  sessionBusy = false;

  setInputAndFire("!/clear");
  assert.strictEqual(slashCmdPopoverOpen, false, "shell mode must not trigger slash popover");
  assert.ok(!calls.some(c => c.url === "/api/session/messages"));
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn inspector_changes_tab_fetches_diff_renders_diffstat_and_palette_navigation() {
    let html = load_surface_html();
    assert!(
        html.contains("id=\"tab-changes\"") && html.contains("data-map-tab=\"changes\""),
        "surface HTML must contain #tab-changes inside #map-tabs"
    );
    assert!(
        html.contains("id=\"map-changes\""),
        "surface HTML must contain #map-changes container"
    );
    assert!(
        html.contains(".map-changes {"),
        "surface CSS must style .map-changes"
    );

    let harness = r##"
const assert = require("assert");

(async () => {
  function makeEl(tag, id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const el = {
      tagName: String(tag || "div").toUpperCase(),
      id: id || "",
      className: "",
      value: "",
      hidden: id === "map-changes" || id === "map-system" || id === "map-data" || id === "map-refresh",
      disabled: false,
      innerHTML: "",
      textContent: id === "tab-changes" ? "Changes" : "",
      dataset: id === "tab-changes" ? { mapTab: "changes", tab: "changes" } : (id === "tab-runs" ? { mapTab: "runs", tab: "runs" } : (id === "tab-map" ? { mapTab: "map", tab: "map" } : {})),
      style: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, on) { if (on) classes.add(c); else classes.delete(c); },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      removeAttribute(k) { attrs.delete(k); },
      querySelector() { return null; },
      querySelectorAll(sel) {
        if (id === "map-tabs" && sel === "[data-map-tab]") {
          return [getEl("tab-runs"), getEl("tab-map"), getEl("tab-changes")];
        }
        return [];
      },
      closest() { return null; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
    return el;
  }

  const elements = {};
  function getEl(id) {
    if (!elements[id]) elements[id] = makeEl("div", id);
    return elements[id];
  }
  const docListeners = new Map();

  global.window = {
    innerHeight: 900,
    location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", pathname: "/", search: "", hash: "" },
    history: { replaceState() {} },
    addEventListener() {},
  };
  global.document = {
    title: "blyte",
    hidden: false,
    visibilityState: "visible",
    createElement(tag) { return makeEl(tag, ""); },
    getElementById(id) { return getEl(id); },
    querySelector(sel) {
      if (sel === ".map-pane-head") return getEl("map-pane-head");
      if (sel === ".map-controls") return getEl("map-controls");
      if (sel === ".workspace") return getEl("workspace");
      if (sel === ".shell") return getEl("app");
      if (sel === ".pane-right") return getEl("map-pane");
      return null;
    },
    querySelectorAll() { return []; },
    addEventListener(ev, fn) {
      if (!docListeners.has(ev)) docListeners.set(ev, []);
      docListeners.get(ev).push(fn);
    },
  };

  let changesFixture = {
    is_git: true,
    branch: "feat/changes-tab",
    files: [
      { path: "src/lib.rs", status: "M", staged: false, insertions: 12, deletions: 3 },
      { path: "src/new_file.rs", status: "A", staged: true, insertions: 40, deletions: 0 },
    ],
    truncated: false,
  };
  const fetchUrls = [];
  global.fetch = async (url) => {
    fetchUrls.push(String(url));
    if (url === "/api/git/changes") {
      return { ok: true, status: 200, async json() { return changesFixture; } };
    }
    if (url === "/api/git/diff?path=src%2Flib.rs") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            path: "src/lib.rs",
            diff: "@@ -1,3 +1,4 @@\n-old_line();\n+new_line();\n unchanged();",
            truncated: false,
          };
        },
      };
    }
    if (url === "/api/proxy/surf-2/api/git/changes") {
      return {
        ok: true,
        status: 200,
        async json() {
          return { is_git: true, branch: "other", files: [], truncated: false };
        },
      };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  surfaceToken = "tok-changes";
  hostSurfaceId = "surf-1";
  activeSurfaceId = "surf-1";
  bindEvents();

  const paletteItems = buildCommandPaletteItems();
  const changesPaletteItem = paletteItems.find(i => i.title === "Switch to Changes");
  assert.ok(changesPaletteItem, "Command Palette must include Switch to Changes");
  assert.strictEqual(changesPaletteItem.shortcut, "Alt+5");

  const mapTabs = getEl("map-tabs");
  const tabChanges = getEl("tab-changes");
  const mapChangesEl = getEl("map-changes");
  const mapRefreshBtn = getEl("map-refresh");

  mapTabs.listeners.get("click")[0]({
    target: { closest(sel) { return sel.includes("data-map-tab") ? tabChanges : null; } },
  });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.strictEqual(mapTab, "changes");
  assert.strictEqual(mapChangesEl.hidden, false);
  assert.strictEqual(mapRefreshBtn.hidden, false, "Refresh button must be visible on Changes tab");
  assert.strictEqual(tabChanges.textContent, "Changes (2)");
  assert.ok(fetchUrls.includes("/api/git/changes"), fetchUrls.join(", "));
  assert.ok(mapChangesEl.innerHTML.includes("src/lib.rs"), mapChangesEl.innerHTML);
  assert.ok(mapChangesEl.innerHTML.includes("+12") && mapChangesEl.innerHTML.includes("-3"), mapChangesEl.innerHTML);
  assert.ok(mapChangesEl.innerHTML.includes("diffstat-ins") && mapChangesEl.innerHTML.includes("diffstat-del"), mapChangesEl.innerHTML);
  assert.ok(mapChangesEl.innerHTML.includes("changes-status-m") && mapChangesEl.innerHTML.includes("changes-status-a"), mapChangesEl.innerHTML);

  mapChangesEl.listeners.get("click")[0]({
    target: {
      closest(sel) {
        if (sel === "[data-change-path]") return { dataset: { changePath: "src/lib.rs" } };
        return null;
      },
    },
  });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.ok(fetchUrls.includes("/api/git/diff?path=src%2Flib.rs"), fetchUrls.join(", "));
  assert.ok(mapChangesEl.innerHTML.includes("map-diff-hunk"), mapChangesEl.innerHTML);
  assert.ok(mapChangesEl.innerHTML.includes("map-diff-del") && mapChangesEl.innerHTML.includes("-old_line();"), mapChangesEl.innerHTML);
  assert.ok(mapChangesEl.innerHTML.includes("map-diff-add") && mapChangesEl.innerHTML.includes("+new_line();"), mapChangesEl.innerHTML);

  mapChangesEl.listeners.get("click")[0]({
    target: {
      closest(sel) {
        if (sel === "[data-change-path]") return { dataset: { changePath: "src/lib.rs" } };
        return null;
      },
    },
  });
  assert.ok(!mapChangesEl.innerHTML.includes("map-diff-add"), "second click must collapse inline diff");

  changesFixture = { is_git: true, branch: "main", files: [], truncated: false };
  mapRefreshBtn.listeners.get("click")[0]();
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.strictEqual(tabChanges.textContent, "Changes");
  assert.ok(mapChangesEl.innerHTML.includes("Working tree clean"), mapChangesEl.innerHTML);

  changesFixture = { is_git: false, branch: null, files: [], truncated: false };
  mapRefreshBtn.listeners.get("click")[0]();
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));
  assert.ok(mapChangesEl.innerHTML.includes("Not a git repository"), mapChangesEl.innerHTML);

  setMapTab("runs");
  assert.strictEqual(mapTab, "runs");
  const keyListeners = docListeners.get("keydown") || [];
  let alt5Prevented = false;
  for (const fn of keyListeners) {
    fn({
      key: "5",
      code: "Digit5",
      altKey: true,
      ctrlKey: false,
      metaKey: false,
      shiftKey: false,
      target: makeEl("div", "body"),
      preventDefault() { alt5Prevented = true; },
    });
  }
  assert.strictEqual(alt5Prevented, true, "Alt+5 must switch to Changes tab");
  assert.strictEqual(mapTab, "changes");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn slash_commands_fail_loudly_on_missing_inputs_and_dom_attributes() {
    let harness = r##"
const assert = require("assert");

(async () => {
  const elements = {};
  let navigatedHref = "";
  global.window = {
    innerHeight: 900,
    location: {
      origin: "http://127.0.0.1:4100",
      get href() { return navigatedHref || "http://127.0.0.1:4100/"; },
      set href(v) { navigatedHref = String(v); },
    },
  };
  global.document = {
    getElementById(id) {
      return Object.prototype.hasOwnProperty.call(elements, id) ? elements[id] : null;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  assert.throws(
    () => findExactSlashCommand(undefined),
    /command name/
  );
  assert.throws(
    () => findExactSlashCommand(null),
    /command name/
  );
  assert.throws(
    () => findExactSlashCommand(""),
    /command name/
  );

  assert.throws(
    () => tryExecuteSlashCommand(undefined),
    /rawValue/
  );
  assert.throws(
    () => tryExecuteSlashCommand(null),
    /rawValue/
  );
  assert.strictEqual(tryExecuteSlashCommand(""), false);

  const modelCmd = findExactSlashCommand("model");
  assert.ok(modelCmd);
  modelsList = [];

  elements["model-select"] = {
    disabled: false,
    options: [{ textContent: "Claude Opus" }],
    focus() {},
  };
  assert.throws(
    () => modelCmd.run("opus"),
    /#model-select option is missing value/
  );

  elements["model-select"] = {
    disabled: false,
    options: [{ value: "claude-opus-4-6" }],
    focus() {},
  };
  assert.throws(
    () => modelCmd.run("opus"),
    /#model-select option is missing textContent/
  );

  const calls = [];
  surfaceToken = "tok-slash-errors";
  global.fetch = async (url, opts) => {
    calls.push({ url, opts });
    return {
      ok: true,
      status: 200,
      async json() {
        return {
          session_id: "sess-1",
          surface_id: "surf-1",
          repo: "blyte",
          model: "claude-opus-4-6",
          started_at: 1700000000,
          effort: null,
          effort_supported: true,
          busy: false,
          queued: 0,
          last_seq: 0,
        };
      },
    };
  };
  elements["model-select"] = {
    disabled: false,
    value: "",
    options: [{ value: "claude-opus-4-6", textContent: "Claude Opus 4.6" }],
    focus() {},
  };
  await modelCmd.run("opus");
  assert.ok(
    calls.some(c => c.url === "/api/session/model" && JSON.parse(c.opts.body).model === "claude-opus-4-6"),
    "valid #model-select option must switch model"
  );

  const costCmd = findExactSlashCommand("cost");
  assert.ok(costCmd);
  delete elements["usage-link"];
  assert.throws(
    () => costCmd.run(),
    /missing #usage-link/
  );

  elements["usage-link"] = {
    getAttribute() { return null; },
  };
  assert.throws(
    () => costCmd.run(),
    /#usage-link is missing href attribute/
  );

  elements["usage-link"] = {
    getAttribute(attr) { return attr === "href" ? "/usage" : null; },
  };
  assert.strictEqual(costCmd.run(), true);
  assert.strictEqual(navigatedHref, "/usage");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn workspace_rail_close_button_requires_two_click_confirm_and_stops_surfaces() {
    let html = load_surface_html();
    for needle in [
        ".workspace-rail-row {",
        ".workspace-rail-row.is-active {",
        ".workspace-rail-close {",
        ".workspace-rail-close[data-stop-state=\"confirm\"]",
        ".workspace-rail-close[data-stop-state=\"force\"]",
    ] {
        assert!(html.contains(needle), "surface CSS must contain {needle}");
    }

    let harness = r##"
const assert = require("node:assert");

function makeEl(id, tag) {
  const attrs = new Map();
  const classes = new Set();
  const listeners = new Map();
  const el = {
    id: id || "",
    tagName: String(tag || "div").toUpperCase(),
    className: "",
    innerHTML: "",
    textContent: "",
    hidden: false,
    disabled: false,
    value: "",
    dataset: {},
    style: {},
    children: [],
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      toggle(c, f) {
        const on = f === undefined ? !classes.has(c) : Boolean(f);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
      contains(c) { return classes.has(c); },
    },
    setAttribute(k, v) {
      attrs.set(k, String(v));
      if (k === "data-stop-state") this.dataset.stopState = String(v);
    },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    hasAttribute(k) { return attrs.has(k); },
    removeAttribute(k) { attrs.delete(k); },
    addEventListener(t, fn) {
      if (!listeners.has(t)) listeners.set(t, []);
      listeners.get(t).push(fn);
    },
    dispatch(t, evt) {
      for (const fn of listeners.get(t) || []) {
        fn(evt || { target: el, preventDefault() {}, stopPropagation() {} });
      }
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
    closest() { return null; },
  };
  return el;
}

const els = Object.create(null);
function getEl(id) {
  if (!els[id]) els[id] = makeEl(id, "div");
  return els[id];
}

const navHrefWrites = [];
global.window = {
  location: {
    origin: "http://127.0.0.1:4100",
    pathname: "/",
    search: "",
    hash: "",
    get href() { return "http://127.0.0.1:4100/" + this.hash; },
    set href(v) { navHrefWrites.push(String(v)); },
  },
  history: { replaceState() {} },
  localStorage: { getItem() { return null; }, setItem() {} },
  addEventListener() {},
};
global.localStorage = global.window.localStorage;

global.document = {
  title: "",
  visibilityState: "visible",
  getElementById(id) { return getEl(id); },
  querySelector() { return null; },
  querySelectorAll() { return []; },
  createElement(tag) { return makeEl("", tag); },
  addEventListener() {},
};

const fetchCalls = [];
let busyOnce = true;
let serverSurfaces = [
  { id: "surf-active", name: "alpha-app", root: "/repo/alpha", branch: "main", state: "idle", doing: "idle", current: true, url: "http://127.0.0.1:4100/#token=a", error: null },
  { id: "surf-other", name: "beta-web", root: "/repo/beta", branch: "main", state: "working", doing: "editing", current: false, url: "http://127.0.0.1:4101/#token=b", error: null },
  { id: "surf-busy", name: "gamma-ops", root: "/repo/gamma", branch: "main", state: "working", doing: "busy", current: false, url: "http://127.0.0.1:4102/#token=g", error: null },
];

global.fetch = async (url, opts) => {
  const body = opts && opts.body ? JSON.parse(opts.body) : null;
  fetchCalls.push({ url: String(url), method: opts && opts.method ? opts.method : "GET", body });
  if (url === "/api/surfaces/stop") {
    if (body && body.id === "surf-busy" && !body.force && busyOnce) {
      busyOnce = false;
      return {
        ok: false,
        status: 409,
        async text() { return JSON.stringify({ error: "surface has active work" }); },
      };
    }
    serverSurfaces = serverSurfaces.filter(s => s.id !== (body && body.id));
    return { ok: true, status: 200, async json() { return { stopped: true }; } };
  }
  if (url === "/api/stop") {
    return { ok: true, status: 200, async json() { return { stopped: true }; } };
  }
  if (url === "/api/surfaces") {
    return { ok: true, status: 200, async json() { return { surfaces: serverSurfaces, stopped: [], folders: [] }; } };
  }
  return { ok: true, status: 200, async json() { return {}; } };
};

function makeCloseBtn(id, name, isCurrent) {
  const btn = makeEl("", "button");
  btn.className = "workspace-rail-close";
  btn.textContent = "\u00d7";
  btn.dataset = {
    railCloseSurfaceId: id,
    railCloseSurfaceName: name,
    railCloseCurrent: isCurrent ? "1" : "0",
    stopState: "idle",
  };
  btn.setAttribute("data-rail-close-surface-id", id);
  btn.setAttribute("data-rail-close-surface-name", name);
  btn.setAttribute("data-rail-close-current", isCurrent ? "1" : "0");
  btn.setAttribute("data-stop-state", "idle");
  return btn;
}

(async () => {
  surfaceToken = "tok-rail-close";
  hostSurfaceId = "surf-active";
  activeSurfaceId = "surf-active";
  pollingStopped = false;
  bindEvents();

  cachedRunningSurfaces = serverSurfaces.slice();
  state.surfacesList = serverSurfaces.slice();
  workspaceRailOpen = true;
  renderWorkspaceRail(state.surfacesList);

  const railList = getEl("workspace-rail-list");
  assert.strictEqual(
    (railList.innerHTML.match(/class="workspace-rail-row/g) || []).length,
    3,
    "each running surface must be wrapped in .workspace-rail-row: " + railList.innerHTML
  );
  assert.strictEqual(
    (railList.innerHTML.match(/class="workspace-rail-close"/g) || []).length,
    3,
    "each running surface row must render a .workspace-rail-close button"
  );
  assert.ok(
    railList.innerHTML.includes('role="listitem"><button type="button" class="workspace-rail-item is-active"'),
    "active row wrapper must carry role=listitem with sibling item button"
  );
  assert.ok(
    railList.innerHTML.includes('</button><button type="button" class="workspace-rail-close" data-rail-close-surface-id="surf-active" data-rail-close-surface-name="alpha-app" data-rail-close-current="1" data-stop-state="idle" title="Close surface (chat history stays saved)" aria-label="Close alpha-app">\u00d7</button></div>'),
    "close button must be sibling of item button with required attributes: " + railList.innerHTML
  );
  assert.ok(
    railList.innerHTML.includes('data-rail-close-surface-id="surf-other" data-rail-close-surface-name="beta-web" data-rail-close-current="0" data-stop-state="idle" title="Close surface (chat history stays saved)" aria-label="Close beta-web">\u00d7</button>'),
    "other surface close button must render with current=0 and idle state"
  );

  const otherCloseBtn = makeCloseBtn("surf-other", "beta-web", false);
  let stoppedProp = false;
  let preventedDef = false;
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? otherCloseBtn : null; } },
    stopPropagation() { stoppedProp = true; },
    preventDefault() { preventedDef = true; },
  });

  assert.strictEqual(stoppedProp, true, "first click on close button must stop propagation");
  assert.strictEqual(preventedDef, true, "first click on close button must prevent default");
  assert.strictEqual(fetchCalls.length, 0, "first click must NOT call /api/surfaces/stop or /api/stop");
  assert.strictEqual(navHrefWrites.length, 0, "first click must NOT navigate");
  assert.strictEqual(otherCloseBtn.textContent, "Close?");
  assert.strictEqual(otherCloseBtn.getAttribute("data-stop-state"), "confirm");
  assert.strictEqual(surfaceStopStates.get("surf-other"), "confirm");
  assert.ok(
    railList.innerHTML.includes('data-rail-close-surface-id="surf-other" data-rail-close-surface-name="beta-web" data-rail-close-current="0" data-stop-state="confirm" title="Close surface (chat history stays saved)" aria-label="Close beta-web">Close?</button>'),
    "rail markup must flip to Close? on first click: " + railList.innerHTML
  );

  railList.dispatch("click", {
    target: { closest() { return null; } },
  });
  assert.strictEqual(surfaceStopStates.size, 0, "clicking elsewhere in rail must reset pending confirm state");
  assert.ok(
    railList.innerHTML.includes('data-rail-close-surface-id="surf-other" data-rail-close-surface-name="beta-web" data-rail-close-current="0" data-stop-state="idle"'),
    "rail markup must reset back to idle × after clicking elsewhere"
  );

  const otherCloseBtn2 = makeCloseBtn("surf-other", "beta-web", false);
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? otherCloseBtn2 : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  assert.strictEqual(surfaceStopStates.get("surf-other"), "confirm");

  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? otherCloseBtn2 : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  assert.strictEqual(otherCloseBtn2.disabled, true, "second click must disable button while closing");
  assert.strictEqual(otherCloseBtn2.textContent, "Closing\u2026");

  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  const stopOtherCall = fetchCalls.find(c => c.url === "/api/surfaces/stop" && c.body && c.body.id === "surf-other");
  assert.ok(stopOtherCall, "second click on another surface must POST /api/surfaces/stop");
  assert.strictEqual(stopOtherCall.body.force, false);
  assert.ok(!railList.innerHTML.includes("surf-other"), "closed surface must be removed from rail");

  const busyCloseBtn = makeCloseBtn("surf-busy", "gamma-ops", false);
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? busyCloseBtn : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? busyCloseBtn : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  assert.strictEqual(surfaceStopStates.get("surf-busy"), "force", "409 must transition rail button to force state");
  assert.strictEqual(busyCloseBtn.textContent, "Force close?");
  assert.strictEqual(busyCloseBtn.disabled, false);
  assert.ok(
    railList.innerHTML.includes('data-rail-close-surface-id="surf-busy"') && railList.innerHTML.includes('data-stop-state="force"') && railList.innerHTML.includes(">Force close?</button>"),
    "409 must render Force close? in rail: " + railList.innerHTML
  );
  assert.strictEqual(getEl("status-toast").textContent, "surface has active work");

  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? busyCloseBtn : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  const forceStopCall = fetchCalls.find(c => c.url === "/api/surfaces/stop" && c.body && c.body.id === "surf-busy" && c.body.force === true);
  assert.ok(forceStopCall, "clicking Force close? must POST /api/surfaces/stop with force: true");
  assert.ok(!railList.innerHTML.includes("surf-busy"), "force-closed surface must be removed from rail");

  const activeCloseBtn = makeCloseBtn("surf-active", "alpha-app", true);
  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? activeCloseBtn : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  assert.strictEqual(surfaceStopStates.get("surf-active"), "confirm");
  assert.ok(!fetchCalls.some(c => c.url === "/api/stop"), "first click on active surface must NOT call /api/stop");

  railList.dispatch("click", {
    target: { closest(sel) { return sel === "[data-rail-close-surface-id]" ? activeCloseBtn : null; } },
    stopPropagation() {},
    preventDefault() {},
  });
  assert.strictEqual(activeCloseBtn.disabled, true);
  assert.strictEqual(activeCloseBtn.textContent, "Closing\u2026");

  await new Promise(r => setImmediate(r));
  await new Promise(r => setImmediate(r));

  const stopActiveCall = fetchCalls.find(c => c.url === "/api/stop");
  assert.ok(stopActiveCall, "second click on active host surface must POST /api/stop");
  assert.strictEqual(getEl("surface-stopped").hidden, false, "stopping last active surface must show stopped banner");
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn workspace_rail_close_button_fails_loudly_on_missing_unreadable_or_unknown_attrs() {
    let harness = r##"
const assert = require("node:assert");

const fetchCalls = [];
global.fetch = async (url, opts) => {
  fetchCalls.push({ url: String(url), method: opts && opts.method ? opts.method : "GET" });
  return { ok: true, status: 200, async json() { return {}; } };
};

function makeStubBtn(attrs, dataset) {
  const map = new Map(Object.entries(attrs || {}));
  return {
    disabled: false,
    dataset: dataset || {},
    getAttribute(k) { return map.has(k) ? map.get(k) : null; },
  };
}

assert.throws(
  () => handleWorkspaceRailCloseClick(makeStubBtn({
    "data-rail-close-current": "0",
    "data-stop-state": "idle",
  })),
  /data-rail-close-surface-id/,
  "missing data-rail-close-surface-id must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick({
    disabled: false,
    dataset: { railCloseCurrent: "0", stopState: "idle" },
  }),
  /data-rail-close-surface-id/,
  "unreadable data-rail-close-surface-id must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick(makeStubBtn({
    "data-rail-close-surface-id": "surf-other",
    "data-stop-state": "idle",
  })),
  /data-rail-close-current/,
  "missing data-rail-close-current must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick({
    disabled: false,
    dataset: { railCloseSurfaceId: "surf-other", stopState: "idle" },
  }),
  /data-rail-close-current/,
  "unreadable data-rail-close-current must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick(makeStubBtn({
    "data-rail-close-surface-id": "surf-other",
    "data-rail-close-current": "maybe",
    "data-stop-state": "idle",
  })),
  /data-rail-close-current/,
  "unknown data-rail-close-current must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick(makeStubBtn({
    "data-rail-close-surface-id": "surf-other",
    "data-rail-close-current": "0",
  })),
  /data-stop-state/,
  "missing data-stop-state must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick({
    disabled: false,
    dataset: { railCloseSurfaceId: "surf-other", railCloseCurrent: "0" },
  }),
  /data-stop-state/,
  "unreadable data-stop-state must throw"
);

assert.throws(
  () => handleWorkspaceRailCloseClick(makeStubBtn({
    "data-rail-close-surface-id": "surf-other",
    "data-rail-close-current": "0",
    "data-stop-state": "bogus",
  })),
  /data-stop-state/,
  "unknown data-stop-state must throw"
);

assert.strictEqual(fetchCalls.length, 0, "error cases must not trigger fetch calls");
"##;
    run_surface_script(harness);
}

#[test]
fn inspector_changes_badge_auto_refreshes_on_boot_events_and_surface_switch() {
    let harness = r##"
const assert = require("node:assert");

(async () => {
  function makeEl(tag, id) {
    const attrs = new Map();
    const classes = new Set();
    const listeners = new Map();
    const el = {
      tagName: String(tag || "div").toUpperCase(),
      id: id || "",
      className: "",
      value: "",
      hidden: id === "map-changes" || id === "map-system" || id === "map-data" || id === "map-refresh",
      disabled: false,
      innerHTML: "",
      textContent: id === "tab-changes" ? "Changes" : "",
      scrollHeight: 0,
      scrollTop: 0,
      clientHeight: 100,
      children: [],
      dataset: id === "tab-changes"
        ? { mapTab: "changes", tab: "changes" }
        : (id === "tab-runs"
          ? { mapTab: "runs", tab: "runs" }
          : (id === "tab-map" ? { mapTab: "map", tab: "map" } : {})),
      style: {},
      classList: {
        add(c) { classes.add(c); },
        remove(c) { classes.delete(c); },
        toggle(c, on) {
          const next = on === undefined ? !classes.has(c) : Boolean(on);
          if (next) classes.add(c); else classes.delete(c);
          return next;
        },
        contains(c) { return classes.has(c); },
      },
      setAttribute(k, v) { attrs.set(k, String(v)); },
      getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
      hasAttribute(k) { return attrs.has(k); },
      removeAttribute(k) { attrs.delete(k); },
      appendChild(node) { this.children.push(node); return node; },
      insertBefore(node, ref) {
        const idx = this.children.indexOf(ref);
        if (idx === -1) this.children.push(node);
        else this.children.splice(idx, 0, node);
        return node;
      },
      querySelector() { return null; },
      querySelectorAll(sel) {
        if (id === "map-tabs" && sel === "[data-map-tab]") {
          return [getEl("tab-runs"), getEl("tab-map"), getEl("tab-changes")];
        }
        return [];
      },
      closest() { return null; },
      addEventListener(ev, fn) {
        if (!listeners.has(ev)) listeners.set(ev, []);
        listeners.get(ev).push(fn);
      },
      listeners,
    };
    return el;
  }

  const elements = Object.create(null);
  function getEl(id) {
    if (!elements[id]) elements[id] = makeEl("div", id);
    return elements[id];
  }

  const storage = new Map();
  storage.set(TOKEN_STORAGE_KEY, "tok-live-badge");
  const windowStorage = {
    getItem(k) { return storage.has(k) ? storage.get(k) : null; },
    setItem(k, v) { storage.set(k, String(v)); },
    removeItem(k) { storage.delete(k); },
  };
  const createdSources = [];
  class FakeEventSource {
    constructor(url) {
      this.url = url;
      this.readyState = 1;
      this.closed = false;
      this._listeners = new Map();
      createdSources.push(this);
    }
    addEventListener(type, fn) {
      if (!this._listeners.has(type)) this._listeners.set(type, []);
      this._listeners.get(type).push(fn);
    }
    emit(type, payload) {
      const fns = this._listeners.get(type) || [];
      const evt = payload === undefined ? {} : { data: JSON.stringify(payload) };
      for (const fn of fns) fn(evt);
    }
    close() {
      this.closed = true;
      this.readyState = 2;
    }
  }
  global.EventSource = FakeEventSource;

  const intervals = [];
  let nextTimerId = 1;
  global.setInterval = (fn, ms) => {
    const id = nextTimerId++;
    intervals.push({ id, fn, ms, cleared: false });
    return id;
  };
  global.clearInterval = (id) => {
    const rec = intervals.find(i => i.id === id);
    if (rec) rec.cleared = true;
  };

  global.window = {
    innerHeight: 900,
    location: { origin: "http://127.0.0.1:4100", href: "http://127.0.0.1:4100/", pathname: "/", search: "", hash: "" },
    history: { replaceState() {} },
    sessionStorage: windowStorage,
    localStorage: { getItem() { return null; }, setItem() {} },
    addEventListener() {},
  };
  global.localStorage = global.window.localStorage;
  global.document = {
    title: "blyte",
    hidden: false,
    visibilityState: "visible",
    createElement(tag) {
      if (tag === "template") {
        return {
          _inner: "",
          set innerHTML(v) { this._inner = v; },
          get content() {
            const node = makeEl("div", "");
            node.innerHTML = this._inner;
            return { firstElementChild: node };
          },
        };
      }
      return makeEl(tag, "");
    },
    getElementById(id) { return getEl(id); },
    querySelector(sel) {
      if (sel === ".map-pane-head") return getEl("map-pane-head");
      if (sel === ".map-controls") return getEl("map-controls");
      if (sel === ".workspace") return getEl("workspace");
      if (sel === ".shell") return getEl("app");
      if (sel === ".pane-right") return getEl("map-pane");
      return null;
    },
    querySelectorAll() { return []; },
    addEventListener() {},
  };

  let hostChangesFixture = {
    is_git: true,
    branch: "main",
    files: [
      { path: "src/a.rs", status: "M", staged: false, insertions: 3, deletions: 1 },
      { path: "src/b.rs", status: "A", staged: false, insertions: 5, deletions: 0 },
    ],
    truncated: false,
  };
  let proxyChangesFixture = {
    is_git: true,
    branch: "other",
    files: [
      { path: "README.md", status: "M", staged: false, insertions: 1, deletions: 0 },
    ],
    truncated: false,
  };
  let deferHostChanges = false;
  const deferredHostResolvers = [];
  let deferProxyChanges = false;
  const deferredProxyResolvers = [];
  const gitChangesCalls = [];
  let pendingLongPollResolvers = [];

  global.fetch = async (url, opts) => {
    const s = String(url);
    if (s === "/api/git/changes") {
      gitChangesCalls.push({ url: s, headers: opts && opts.headers ? opts.headers : {} });
      if (deferHostChanges) {
        return await new Promise(resolve => {
          deferredHostResolvers.push((payload) => resolve({
            ok: true,
            status: 200,
            async json() { return payload; },
          }));
        });
      }
      const snapshot = hostChangesFixture;
      return { ok: true, status: 200, async json() { return snapshot; } };
    }
    if (s === "/api/proxy/surf-2/api/git/changes") {
      gitChangesCalls.push({ url: s, headers: opts && opts.headers ? opts.headers : {} });
      if (deferProxyChanges) {
        return await new Promise(resolve => {
          deferredProxyResolvers.push((payload) => resolve({
            ok: true,
            status: 200,
            async json() { return payload; },
          }));
        });
      }
      const snapshot = proxyChangesFixture;
      return { ok: true, status: 200, async json() { return snapshot; } };
    }
    if (s === "/api/session" || s === "/api/proxy/surf-2/api/session") {
      const isProxy = s.startsWith("/api/proxy/surf-2/");
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: isProxy ? "sess-2" : "sess-1",
            surface_id: isProxy ? "surf-2" : "surf-1",
            surface_name: isProxy ? "other-repo" : "blyte",
            repo: isProxy ? "other-repo" : "blyte",
            repository: true,
            model: "m1",
            started_at: 1700000000,
            effort: null,
            effort_supported: false,
            busy: false,
            queued: 0,
            last_seq: 0,
          };
        },
      };
    }
    if (s.includes("/api/session/events")) {
      if (s.includes("wait_ms=25000")) {
        return await new Promise(resolve => {
          pendingLongPollResolvers.push(resolve);
        });
      }
      return { ok: true, status: 200, async json() { return { entries: [], last_seq: 0, has_more: false }; } };
    }
    if (s.endsWith("/api/models")) {
      return { ok: true, status: 200, async json() { return { models: [{ id: "m1", effort_supported: false }] }; } };
    }
    if (s.endsWith("/api/runs")) {
      return { ok: true, status: 200, async json() { return { generated_at: 1, repo: "blyte", running: [], runs: [], skipped: [] }; } };
    }
    if (s.endsWith("/api/requests")) {
      return { ok: true, status: 200, async json() { return []; } };
    }
    if (s === "/api/surfaces") {
      return {
        ok: true,
        status: 200,
        async json() {
          return {
            surfaces: [
              { id: "surf-1", name: "blyte", state: "idle", current: true, url: "http://127.0.0.1:4100/" },
              { id: "surf-2", name: "other-repo", state: "idle", current: false, url: "http://127.0.0.1:4101/" },
            ],
            stopped: [],
            folders: [],
          };
        },
      };
    }
    if (s.endsWith("/api/mcp/servers")) {
      return { ok: true, status: 200, async json() { return { servers: [] }; } };
    }
    if (s.endsWith("/api/health/provider")) {
      return { ok: true, status: 200, async json() { return { status: "healthy" }; } };
    }
    return { ok: true, status: 200, async json() { return {}; } };
  };

  async function flush() {
    for (let i = 0; i < 12; i++) {
      await Promise.resolve();
    }
  }

  const tabChanges = getEl("tab-changes");
  assert.strictEqual(mapTab, "runs", "Changes tab must NOT be selected initially");
  assert.strictEqual(tabChanges.textContent, "Changes");

  await init();
  await flush();

  assert.strictEqual(mapTab, "runs", "boot refresh must keep Changes tab unselected");
  assert.strictEqual(tabChanges.textContent, "Changes (2)", "boot must auto-update #tab-changes to Changes (2)");
  assert.strictEqual(gitChangesCalls.length, 1, "boot must issue a single /api/git/changes request");
  assert.strictEqual(gitChangesCalls[0].headers["X-Blyte-Token"], "tok-live-badge");

  const callsBeforeIdleTimers = gitChangesCalls.length;
  for (const timer of intervals) {
    if (!timer.cleared) {
      timer.fn();
    }
  }
  await flush();
  assert.strictEqual(
    gitChangesCalls.length,
    callsBeforeIdleTimers,
    "idle poll timers must NOT poll /api/git/changes"
  );

  const es = createdSources[createdSources.length - 1];
  assert.ok(es, "session EventSource must be connected");

  hostChangesFixture = { is_git: true, branch: "main", files: [], truncated: false };
  es.emit("shell_end", { id: 1, exit_code: 0 });
  await flush();
  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(tabChanges.textContent, "Changes", "shell_end with clean tree must clear badge to Changes");

  hostChangesFixture = {
    is_git: true,
    branch: "main",
    files: [
      { path: "src/one.rs", status: "M", staged: false, insertions: 2, deletions: 0 },
      { path: "src/two.rs", status: "A", staged: false, insertions: 4, deletions: 0 },
    ],
    truncated: false,
  };
  es.emit("shell_end", { id: 2, exit_code: 0 });
  await flush();
  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(tabChanges.textContent, "Changes (2)", "shell_end must update #tab-changes to Changes (2)");

  hostChangesFixture = {
    is_git: true,
    branch: "main",
    files: [
      { path: "src/one.rs", status: "M", staged: false, insertions: 2, deletions: 0 },
      { path: "src/two.rs", status: "A", staged: false, insertions: 4, deletions: 0 },
      { path: "src/three.rs", status: "M", staged: false, insertions: 1, deletions: 1 },
    ],
    truncated: false,
  };
  es.emit("turn_end", { turn_id: 9 });
  await flush();
  assert.strictEqual(mapTab, "runs");
  assert.strictEqual(tabChanges.textContent, "Changes (3)", "turn_end must update #tab-changes to Changes (3)");

  const callsBeforeReplay = gitChangesCalls.length;
  applyLogEntries(
    [
      { seq: 50, ts: "2026-01-01T00:00:00Z", kind: "shell_command", command: "ls", exit_code: 0, output: "", duration_ms: 5, truncated: false, timed_out: false },
      { seq: 51, ts: "2026-01-01T00:00:01Z", kind: "idle", turns: 1 },
    ],
    { isReplay: true }
  );
  await flush();
  assert.strictEqual(gitChangesCalls.length, callsBeforeReplay, "replay of historical idle/shell_command must NOT fetch /api/git/changes");

  hostChangesFixture = {
    is_git: true,
    branch: "main",
    files: [
      { path: "src/only1.rs", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "src/only2.rs", status: "M", staged: false, insertions: 1, deletions: 0 },
    ],
    truncated: false,
  };
  applyLogEntries(
    [
      { seq: 52, ts: "2026-01-01T00:00:02Z", kind: "idle", turns: 1 },
    ],
    { isReplay: false }
  );
  await flush();
  assert.strictEqual(tabChanges.textContent, "Changes (2)", "live idle entry must refresh #tab-changes to Changes (2)");

  hostChangesFixture = {
    is_git: true,
    branch: "main",
    files: [
      { path: "src/shell_created.rs", status: "A", staged: false, insertions: 9, deletions: 0 },
    ],
    truncated: false,
  };
  applyLogEntries(
    [
      { seq: 53, ts: "2026-01-01T00:00:03Z", kind: "shell_command", command: "touch src/shell_created.rs", quiet: true, exit_code: 0, output: "", duration_ms: 4, truncated: false, timed_out: false },
    ],
    { isReplay: false }
  );
  await flush();
  assert.strictEqual(tabChanges.textContent, "Changes (1)", "live quiet shell_command entry must refresh #tab-changes");

  deferHostChanges = true;
  const callsBeforeCoalesce = gitChangesCalls.length;
  const p1 = refreshGitChangesCount();
  const p2 = refreshGitChangesCount();
  assert.strictEqual(p1, p2, "concurrent refreshGitChangesCount calls must coalesce onto the same promise");
  assert.strictEqual(gitChangesCalls.length, callsBeforeCoalesce + 1, "concurrent refreshes must issue only one fetch");
  assert.strictEqual(deferredHostResolvers.length, 1);
  deferredHostResolvers.shift()({
    is_git: true,
    branch: "main",
    files: [
      { path: "src/c1.rs", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "src/c2.rs", status: "M", staged: false, insertions: 1, deletions: 0 },
    ],
    truncated: false,
  });
  await Promise.all([p1, p2]);
  assert.strictEqual(tabChanges.textContent, "Changes (2)");

  const stalePromise = refreshGitChangesCount();
  assert.strictEqual(deferredHostResolvers.length, 1);
  deferProxyChanges = true;
  switchToSurfaceInPlace("surf-2");
  assert.strictEqual(
    tabChanges.textContent,
    "Changes",
    "switching surfaces must immediately reset #tab-changes badge to Changes"
  );
  assert.strictEqual(deferredProxyResolvers.length, 1, "switching surfaces must refresh /api/proxy/surf-2/api/git/changes");

  deferredHostResolvers.shift()({
    is_git: true,
    branch: "main",
    files: [
      { path: "a", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "b", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "c", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "d", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "e", status: "M", staged: false, insertions: 1, deletions: 0 },
    ],
    truncated: false,
  });
  await stalePromise;
  await flush();
  assert.strictEqual(
    tabChanges.textContent,
    "Changes",
    "stale /api/git/changes response from prior surfaceSwitchGeneration must be discarded"
  );

  deferredProxyResolvers.shift()({
    is_git: true,
    branch: "other",
    files: [
      { path: "README.md", status: "M", staged: false, insertions: 1, deletions: 0 },
      { path: "Cargo.toml", status: "M", staged: false, insertions: 2, deletions: 1 },
    ],
    truncated: false,
  });
  await flush();
  assert.strictEqual(
    tabChanges.textContent,
    "Changes (2)",
    "switched surface response must update #tab-changes to Changes (2)"
  );

  deferProxyChanges = false;
  proxyChangesFixture = { is_git: false, branch: null, files: [], truncated: false };
  await refreshGitChangesCount();
  assert.strictEqual(
    tabChanges.textContent,
    "Changes",
    "non-git repository response must display Changes without count"
  );

  stopAllPolling();
  for (const resolve of pendingLongPollResolvers) {
    resolve({ ok: true, status: 200, async json() { return { entries: [], last_seq: 0 }; } });
  }
})().catch((err) => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn queued_cards_render_edit_button_and_restore_item_to_composer() {
    let html = load_surface_html();
    for css_needle in [
        ".queued-edit-btn",
        ".queued-edit-btn:hover:not(:disabled)",
        ".shell-meta .queued-edit-btn",
    ] {
        assert!(
            html.contains(css_needle),
            "surface CSS must style {css_needle}"
        );
    }

    let harness = r##"
const assert = require("node:assert");

const ts = 1700000300;

const multilineText = "first line with <tag> & \"quotes\"\nsecond line";
const queuedUserHtml = renderEntry({
  seq: 51,
  ts,
  kind: "user_message",
  text: multilineText,
  reports: [],
  queued: true,
});
assert.ok(queuedUserHtml.includes('class="queued-cancel-btn" data-cancel-seq="51"'), queuedUserHtml);
assert.ok(
  queuedUserHtml.includes('class="queued-edit-btn" data-edit-queued-seq="51" data-edit-queued-kind="message"'),
  "queued user_message must render sibling Edit button: " + queuedUserHtml
);
assert.ok(
  queuedUserHtml.includes('data-edit-queued-text="first line with &lt;tag&gt; &amp; &quot;quotes&quot;&#10;second line"'),
  "queued user_message Edit button must safely encode multiline text: " + queuedUserHtml
);
assert.ok(queuedUserHtml.includes('>Edit</button>'), queuedUserHtml);

const notQueuedUserHtml = renderEntry({
  seq: 52,
  ts,
  kind: "user_message",
  text: "immediate",
  reports: [],
  queued: false,
});
assert.ok(!notQueuedUserHtml.includes("queued-edit-btn"), notQueuedUserHtml);

const startedUserHtml = renderEntry(
  {
    seq: 51,
    ts,
    kind: "user_message",
    text: multilineText,
    reports: [],
    queued: true,
  },
  { stillQueued: false }
);
assert.ok(!startedUserHtml.includes("queued-edit-btn"), startedUserHtml);
assert.ok(!startedUserHtml.includes("queued-cancel-btn"), startedUserHtml);

const cancelledUserHtml = renderEntry(
  {
    seq: 51,
    ts,
    kind: "user_message",
    text: multilineText,
    reports: [],
    queued: true,
  },
  { cancelled: true }
);
assert.ok(!cancelledUserHtml.includes("queued-edit-btn"), cancelledUserHtml);
assert.ok(!cancelledUserHtml.includes("queued-cancel-btn"), cancelledUserHtml);

const queuedShellHtml = renderEntry({
  seq: 61,
  ts,
  kind: "shell_command",
  command: "cargo test --lib",
  queued: true,
  quiet: false,
});
assert.ok(queuedShellHtml.includes('class="queued-cancel-btn" data-cancel-seq="61"'), queuedShellHtml);
assert.ok(
  queuedShellHtml.includes(
    'class="queued-edit-btn" data-edit-queued-seq="61" data-edit-queued-kind="shell" data-edit-queued-quiet="0" data-edit-queued-text="cargo test --lib" title="Edit queued item">Edit</button>'
  ),
  "queued ! shell card must render Edit button with quiet=0: " + queuedShellHtml
);

const queuedQuietShellHtml = renderEntry({
  seq: 62,
  ts,
  kind: "shell_command",
  command: "git status -sb",
  queued: true,
  quiet: true,
});
assert.ok(queuedQuietShellHtml.includes('class="queued-cancel-btn" data-cancel-seq="62"'), queuedQuietShellHtml);
assert.ok(
  queuedQuietShellHtml.includes(
    'class="queued-edit-btn" data-edit-queued-seq="62" data-edit-queued-kind="shell" data-edit-queued-quiet="1" data-edit-queued-text="git status -sb" title="Edit queued item">Edit</button>'
  ),
  "queued !! shell card must render Edit button with quiet=1: " + queuedQuietShellHtml
);

const finishedShellHtml = renderEntry({
  seq: 63,
  ts,
  kind: "shell_command",
  command: "git status -sb",
  exit_code: 0,
  output: "clean\n",
  duration_ms: 8,
  truncated: false,
  timed_out: false,
});
assert.ok(!finishedShellHtml.includes("queued-edit-btn"), finishedShellHtml);
assert.ok(!finishedShellHtml.includes("queued-cancel-btn"), finishedShellHtml);

function makeDomNode(tag, className, attrsMap) {
  const attrs = new Map(Object.entries(attrsMap || {}));
  const classes = new Set((className || "").split(/\s+/).filter(Boolean));
  const node = {
    tagName: String(tag || "div").toUpperCase(),
    textContent: "",
    innerHTML: "",
    hidden: false,
    disabled: false,
    scrollHeight: 64,
    value: "",
    selectionStart: 0,
    selectionEnd: 0,
    focused: false,
    style: {},
    parentNode: null,
    children: [],
    dataset: {},
    focus() { node.focused = true; },
    setSelectionRange(start, end) {
      node.selectionStart = start;
      node.selectionEnd = end;
    },
    get className() {
      return Array.from(classes).join(" ");
    },
    set className(v) {
      classes.clear();
      for (const c of String(v || "").split(/\s+/).filter(Boolean)) classes.add(c);
    },
    classList: {
      add(c) { classes.add(c); },
      remove(c) { classes.delete(c); },
      contains(c) { return classes.has(c); },
      toggle(c, force) {
        const on = force === undefined ? !classes.has(c) : Boolean(force);
        if (on) classes.add(c); else classes.delete(c);
        return on;
      },
    },
    setAttribute(k, v) { attrs.set(k, String(v)); },
    getAttribute(k) { return attrs.has(k) ? attrs.get(k) : null; },
    hasAttribute(k) { return attrs.has(k); },
    removeAttribute(k) { attrs.delete(k); },
    appendChild(child) {
      child.parentNode = node;
      node.children.push(child);
      return child;
    },
    remove() {
      if (node.parentNode) {
        const idx = node.parentNode.children.indexOf(node);
        if (idx !== -1) node.parentNode.children.splice(idx, 1);
        node.parentNode = null;
      }
    },
    matches(sel) {
      for (const part of sel.split(",").map(s => s.trim())) {
        if (part.startsWith(".")) {
          if (classes.has(part.slice(1))) return true;
        } else if (part.startsWith("[") && part.endsWith("]")) {
          const inner = part.slice(1, -1);
          const eq = inner.indexOf("=");
          if (eq === -1) {
            if (attrs.has(inner)) return true;
          } else {
            const k = inner.slice(0, eq);
            const v = inner.slice(eq + 1).replace(/^"|"$/g, "");
            if (attrs.get(k) === v) return true;
          }
        }
      }
      return false;
    },
    closest(sel) {
      let cur = node;
      while (cur) {
        if (cur.matches(sel)) return cur;
        cur = cur.parentNode;
      }
      return null;
    },
    querySelectorAll(sel) {
      const out = [];
      function walk(n) {
        for (const ch of n.children) {
          if (ch.matches(sel)) out.push(ch);
          walk(ch);
        }
      }
      walk(node);
      return out;
    },
    querySelector(sel) {
      return node.querySelectorAll(sel)[0] || null;
    },
  };
  return node;
}

function buildQueuedMessageCard(seq, text) {
  const card = makeDomNode("div", "entry msg-line user", { "data-seq": String(seq) });
  const meta = makeDomNode("div", "msg-meta");
  const badge = makeDomNode("span", "msg-queued-badge");
  badge.textContent = "queued";
  const cancelBtn = makeDomNode("button", "queued-cancel-btn", {
    "data-cancel-seq": String(seq),
    title: "Cancel queued item",
  });
  cancelBtn.dataset.cancelSeq = String(seq);
  cancelBtn.textContent = "Cancel";
  const editBtn = makeDomNode("button", "queued-edit-btn", {
    "data-edit-queued-seq": String(seq),
    "data-edit-queued-kind": "message",
    "data-edit-queued-text": text,
    title: "Edit queued item",
  });
  editBtn.dataset.editQueuedSeq = String(seq);
  editBtn.dataset.editQueuedKind = "message";
  editBtn.dataset.editQueuedText = text;
  editBtn.textContent = "Edit";
  meta.appendChild(badge);
  meta.appendChild(cancelBtn);
  meta.appendChild(editBtn);
  card.appendChild(meta);
  return { card, meta, badge, cancelBtn, editBtn };
}

function buildQueuedShellCard(seq, command, quiet) {
  const card = makeDomNode("div", "entry entry-shell shell-queued", {
    "data-seq": String(seq),
    "data-shell-queued": "1",
    "data-shell-command": command,
  });
  const header = makeDomNode("div", "shell-header");
  const meta = makeDomNode("span", "shell-meta");
  const badge = makeDomNode("span", "shell-exit-pill shell-exit-queued");
  badge.textContent = "queued";
  const cancelBtn = makeDomNode("button", "queued-cancel-btn", {
    "data-cancel-seq": String(seq),
    title: "Cancel queued item",
  });
  cancelBtn.dataset.cancelSeq = String(seq);
  cancelBtn.textContent = "Cancel";
  const editBtn = makeDomNode("button", "queued-edit-btn", {
    "data-edit-queued-seq": String(seq),
    "data-edit-queued-kind": "shell",
    "data-edit-queued-quiet": quiet ? "1" : "0",
    "data-edit-queued-text": command,
    title: "Edit queued item",
  });
  editBtn.dataset.editQueuedSeq = String(seq);
  editBtn.dataset.editQueuedKind = "shell";
  editBtn.dataset.editQueuedQuiet = quiet ? "1" : "0";
  editBtn.dataset.editQueuedText = command;
  editBtn.textContent = "Edit";
  meta.appendChild(badge);
  meta.appendChild(cancelBtn);
  meta.appendChild(editBtn);
  header.appendChild(meta);
  card.appendChild(header);
  return { card, meta, badge, cancelBtn, editBtn };
}

(async () => {
  const threadEl = makeDomNode("div", "thread", { id: "conversation-thread" });
  const formEl = makeDomNode("form", "composer", { id: "conversation-form" });
  const inputEl = makeDomNode("textarea", "", { id: "conversation-input" });
  inputEl.value = "";
  const sendBtn = makeDomNode("button", "", { id: "conversation-send" });
  const errEl = makeDomNode("div", "", { id: "composer-error" });
  const indicatorEl = makeDomNode("div", "composer-shell-indicator", { id: "composer-shell-indicator" });
  indicatorEl.hidden = true;
  const indicatorBadge = makeDomNode("span", "composer-shell-badge");
  const indicatorNote = makeDomNode("span", "composer-shell-note");
  indicatorEl.appendChild(indicatorBadge);
  indicatorEl.appendChild(indicatorNote);

  const byId = {
    "conversation-thread": threadEl,
    "conversation-form": formEl,
    "conversation-input": inputEl,
    "conversation-send": sendBtn,
    "composer-error": errEl,
    "composer-shell-indicator": indicatorEl,
  };

  global.window = {
    innerHeight: 800,
    addEventListener() {},
    location: { hash: "", pathname: "/", search: "" },
  };
  global.document = {
    title: "",
    visibilityState: "visible",
    getElementById(id) { return byId[id] || null; },
    createElement(tag) {
      const el = makeDomNode(tag);
      Object.defineProperty(el, "firstElementChild", {
        get() {
          const child = makeDomNode("div");
          child.innerHTML = el.innerHTML;
          return child;
        },
      });
      return el;
    },
    querySelector() { return null; },
    querySelectorAll() { return []; },
  };

  surfaceToken = "tok-edit-test";
  pollingStopped = false;
  sessionBusy = true;
  mode = "design";
  sessionState = {
    session_id: "sess-edit",
    repo: "demo",
    model: "m1",
    started_at: ts,
    effort: null,
    effort_supported: false,
    busy: true,
    queued: 3,
    last_seq: 70,
  };

  const fetchCalls = [];
  let resolveMsgEdit = null;
  global.fetch = (url, opts) => {
    const s = String(url);
    fetchCalls.push({ url: s, opts });
    if (s === "/api/session/queue/71/cancel") {
      return new Promise(resolve => {
        resolveMsgEdit = resolve;
      });
    }
    if (s === "/api/session/queue/72/cancel") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() { return { cancelled: true, seq: 72, queued: 1 }; },
      });
    }
    if (s === "/api/session/queue/73/cancel") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() { return { cancelled: true, seq: 73, queued: 0 }; },
      });
    }
    if (s === "/api/session/queue/74/cancel") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() { return { cancelled: true, seq: 74, queued: 0 }; },
      });
    }
    if (s === "/api/session/queue/75/cancel") {
      return Promise.resolve({
        ok: false,
        status: 409,
        async text() { return JSON.stringify({ error: "queued item already started" }); },
      });
    }
    if (s === "/api/session/queue/76/cancel") {
      return Promise.resolve({
        ok: false,
        status: 500,
        async text() { return JSON.stringify({ error: "queue store unavailable" }); },
      });
    }
    if (s === "/api/shell") {
      return Promise.resolve({
        ok: true,
        status: 202,
        async json() { return { seq: 1000000009, queued: true, command: "echo hi", quiet: true }; },
      });
    }
    if (s === "/api/session") {
      return Promise.resolve({
        ok: true,
        status: 200,
        async json() {
          return {
            session_id: "sess-edit",
            repo: "demo",
            model: "m1",
            started_at: ts,
            effort: null,
            effort_supported: false,
            busy: true,
            queued: 0,
            last_seq: 80,
          };
        },
      });
    }
    throw new Error("unexpected fetch: " + s);
  };

  inputEl.value = "!! echo hi";
  await submitMessage();
  assert.strictEqual(threadEl.children.length, 1);
  assert.ok(
    threadEl.children[0].innerHTML.includes('class="queued-edit-btn" data-edit-queued-seq="1000000009" data-edit-queued-kind="shell" data-edit-queued-quiet="1" data-edit-queued-text="echo hi"'),
    "optimistic 202 /api/shell card must render Edit button: " + threadEl.children[0].innerHTML
  );
  threadEl.children.length = 0;
  queuedShellCards.length = 0;

  const msg71 = buildQueuedMessageCard(71, multilineText);
  threadEl.appendChild(msg71.card);
  queuedUserSeqs.push(71);
  queuedReplies.push(createReply(multilineText, ts, 71));

  inputEl.value = "";
  inputEl.focused = false;
  const handled71 = handleShellCardClick({
    target: msg71.editBtn,
    preventDefault() {},
    stopPropagation() {},
  });
  assert.strictEqual(handled71, true, "Edit click must be handled by handleShellCardClick");
  assert.strictEqual(msg71.editBtn.disabled, true, "Edit button must disable while in flight");
  assert.strictEqual(msg71.editBtn.textContent, "Editing\u2026");
  assert.strictEqual(msg71.cancelBtn.disabled, true, "Cancel button must also disable while Edit is in flight");

  const req71 = fetchCalls.find(c => c.url === "/api/session/queue/71/cancel");
  assert.ok(req71, "Edit must POST /api/session/queue/71/cancel");
  assert.strictEqual(req71.opts.method, "POST");
  assert.strictEqual(req71.opts.headers["X-Blyte-Token"], "tok-edit-test");

  resolveMsgEdit({
    ok: true,
    status: 200,
    async json() { return { cancelled: true, seq: 71, queued: 2 }; },
  });
  await new Promise(r => setTimeout(r, 15));

  assert.strictEqual(msg71.card.classList.contains("entry-queued-cancelled"), true);
  assert.strictEqual(msg71.card.getAttribute("data-queued-cancelled"), "1");
  assert.strictEqual(msg71.card.querySelector(".queued-edit-btn"), null, "Edit button must be removed on 200 OK");
  assert.strictEqual(msg71.card.querySelector(".queued-cancel-btn"), null, "Cancel button must be removed on 200 OK");
  assert.strictEqual(msg71.card.querySelector(".msg-cancelled-badge").textContent, "cancelled");
  assert.strictEqual(queuedUserSeqs.includes(71), false);
  assert.strictEqual(inputEl.value, multilineText, "composer must be populated with original multiline message");
  assert.strictEqual(inputEl.focused, true, "composer must be focused after Edit");
  assert.strictEqual(inputEl.selectionStart, multilineText.length, "cursor must be placed at end of composer");
  assert.strictEqual(inputEl.selectionEnd, multilineText.length);
  assert.strictEqual(inputEl.style.height, "64px", "composer must be resized");
  assert.strictEqual(formEl.classList.contains("shell-mode"), false);

  const shell72 = buildQueuedShellCard(72, "git status -sb", true);
  threadEl.appendChild(shell72.card);
  queuedShellCards.push({ command: "git status -sb", seq: 72, el: shell72.card });

  inputEl.value = "";
  inputEl.focused = false;
  handleShellCardClick({
    target: shell72.editBtn,
    preventDefault() {},
    stopPropagation() {},
  });
  await new Promise(r => setTimeout(r, 15));

  const req72 = fetchCalls.find(c => c.url === "/api/session/queue/72/cancel");
  assert.ok(req72 && req72.opts.method === "POST");
  assert.strictEqual(shell72.card.classList.contains("shell-cancelled"), true);
  assert.strictEqual(shell72.card.classList.contains("entry-queued-cancelled"), true);
  assert.strictEqual(shell72.card.querySelector(".queued-edit-btn"), null);
  assert.strictEqual(shell72.card.querySelector(".queued-cancel-btn"), null);
  assert.strictEqual(inputEl.value, "!! git status -sb", "quiet shell edit must populate composer with !! <cmd>");
  assert.strictEqual(inputEl.focused, true);
  assert.strictEqual(inputEl.selectionStart, "!! git status -sb".length);
  assert.strictEqual(formEl.classList.contains("shell-mode"), true, "quiet shell edit must activate shell mode");
  assert.strictEqual(formEl.classList.contains("shell-quiet"), true, "quiet shell edit must activate quiet shell mode");
  assert.strictEqual(indicatorEl.hidden, false);
  assert.strictEqual(indicatorEl.classList.contains("shell-quiet"), true);
  assert.strictEqual(indicatorBadge.textContent, "Shell (quiet)");

  const shell73 = buildQueuedShellCard(73, "cargo test", false);
  threadEl.appendChild(shell73.card);
  queuedShellCards.push({ command: "cargo test", seq: 73, el: shell73.card });

  inputEl.value = "";
  inputEl.focused = false;
  await editQueuedItem(73, shell73.editBtn);
  assert.strictEqual(inputEl.value, "! cargo test", "non-quiet shell edit must populate composer with ! <cmd>");
  assert.strictEqual(formEl.classList.contains("shell-mode"), true);
  assert.strictEqual(formEl.classList.contains("shell-quiet"), false);
  assert.strictEqual(indicatorBadge.textContent, "$ shell");

  const msg74 = buildQueuedMessageCard(74, "second draft part");
  threadEl.appendChild(msg74.card);
  inputEl.value = "unsent draft";
  await editQueuedItem(74, msg74.editBtn);
  assert.strictEqual(
    inputEl.value,
    "unsent draft\n\nsecond draft part",
    "non-empty composer draft must be preserved with blank-line separator"
  );
  assert.strictEqual(inputEl.selectionStart, inputEl.value.length);

  const msg75 = buildQueuedMessageCard(75, "already started msg");
  threadEl.appendChild(msg75.card);
  inputEl.value = "keep my draft";
  await editQueuedItem(75, msg75.editBtn);
  assert.strictEqual(inputEl.value, "keep my draft", "409 must not clobber composer");
  assert.strictEqual(msg75.card.querySelector(".queued-edit-btn"), null, "409 must remove Edit button");
  assert.strictEqual(msg75.card.querySelector(".queued-cancel-btn"), null, "409 must remove Cancel button");
  assert.strictEqual(msg75.card.querySelector(".msg-queued-badge"), null, "409 must remove queued badge");

  const msg76 = buildQueuedMessageCard(76, "failing edit msg");
  threadEl.appendChild(msg76.card);
  inputEl.value = "keep my draft";
  await editQueuedItem(76, msg76.editBtn);
  assert.strictEqual(inputEl.value, "keep my draft", "500 error must not clobber composer");
  assert.strictEqual(msg76.editBtn.disabled, false, "500 error must re-enable Edit button");
  assert.strictEqual(msg76.editBtn.textContent, "Edit");
  assert.strictEqual(msg76.cancelBtn.disabled, false, "500 error must re-enable Cancel button");
  assert.strictEqual(msg76.cancelBtn.textContent, "Cancel");
  const err76 = msg76.card.querySelector(".queued-cancel-error");
  assert.ok(err76 && !err76.hidden && err76.textContent.includes("queue store unavailable"), "500 error must show inline error");

  const msg77 = buildQueuedMessageCard(77, "transitions to running");
  threadEl.appendChild(msg77.card);
  clearQueuedControlsOnCard(msg77.card);
  assert.strictEqual(msg77.card.querySelector(".queued-edit-btn"), null, "transitioning out of queued must remove Edit button");
  assert.strictEqual(msg77.card.querySelector(".queued-cancel-btn"), null, "transitioning out of queued must remove Cancel button");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}

#[test]
fn queued_shell_edit_fails_loudly_on_missing_command_or_payload_text() {
    let harness = r##"
const assert = require("node:assert");

function makeStubEl(attrs, dataset) {
  const map = new Map(Object.entries(attrs || {}));
  return {
    dataset: dataset || {},
    getAttribute(k) { return map.has(k) ? map.get(k) : null; },
  };
}

const shellEditBtn = makeStubEl({
  "data-edit-queued-seq": "901",
  "data-edit-queued-kind": "shell",
  "data-edit-queued-quiet": "0",
});

assert.throws(
  () => extractQueuedEditPayload(shellEditBtn, 901, makeStubEl({})),
  /data-shell-command/,
  "missing data-shell-command on shell card must throw"
);

assert.throws(
  () => extractQueuedEditPayload(shellEditBtn, 902, makeStubEl({ "data-shell-command": "" })),
  /data-shell-command/,
  "empty data-shell-command on shell card must throw"
);

assert.throws(
  () => extractQueuedEditPayload(shellEditBtn, 903, makeStubEl({ "data-shell-command": "   " })),
  /data-shell-command/,
  "whitespace data-shell-command on shell card must throw"
);

assert.deepStrictEqual(
  extractQueuedEditPayload(shellEditBtn, 904, makeStubEl({ "data-shell-command": "git status" })),
  { kind: "shell", text: "git status", quiet: false }
);

assert.throws(
  () => formatQueuedEditComposerText({ kind: "shell", quiet: false }),
  /payload\.text/,
  "missing payload.text on shell edit payload must throw"
);

assert.throws(
  () => formatQueuedEditComposerText({ kind: "shell", text: null, quiet: true }),
  /payload\.text/,
  "null payload.text on shell edit payload must throw"
);

assert.throws(
  () => formatQueuedEditComposerText({ kind: "shell", text: "", quiet: false }),
  /payload\.text/,
  "empty payload.text on shell edit payload must throw"
);

assert.throws(
  () => formatQueuedEditComposerText({ kind: "shell", text: "   ", quiet: true }),
  /payload\.text/,
  "whitespace payload.text on shell edit payload must throw"
);

assert.strictEqual(
  formatQueuedEditComposerText({ kind: "shell", text: "  git diff  ", quiet: false }),
  "! git diff"
);
assert.strictEqual(
  formatQueuedEditComposerText({ kind: "shell", text: "git diff", quiet: true }),
  "!! git diff"
);

(async () => {
  surfaceToken = "tok-fallback-test";
  const fetchCalls = [];
  global.fetch = async (url, opts) => {
    fetchCalls.push({ url: String(url), opts });
    return { ok: true, status: 200, async json() { return {}; } };
  };
  const cardWithoutCmd = makeStubEl({ "data-seq": "905" });
  cardWithoutCmd.querySelector = () => null;
  const btn = makeStubEl({
    "data-edit-queued-seq": "905",
    "data-edit-queued-kind": "shell",
    "data-edit-queued-quiet": "1",
  });
  btn.closest = () => cardWithoutCmd;
  await assert.rejects(
    () => editQueuedItem(905, btn),
    /data-shell-command/,
    "editQueuedItem must reject when queued shell card is missing data-shell-command"
  );
  assert.strictEqual(fetchCalls.length, 0, "missing data-shell-command must fail before calling fetch");
})().catch(err => {
  console.error(err);
  process.exit(1);
});
"##;
    run_surface_script(harness);
}
