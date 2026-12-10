(function () {
  "use strict";

  var RING_CIRCUMFERENCE = 43.982;

  var STEPS = [
    {
      id: 1,
      label: "1. Parallel runs",
      repo: "acme-api",
      mainTab: "design",
      inspectorTab: "runs",
      caption:
        "<strong>Step 1 — Chat &amp; parallel dispatch:</strong> Ask for two independent changes and the model launches disjoint background runs (<code>RATE_LIMIT</code>, <code>DOCS_UPDATE</code>) in isolated worktrees while chat stays unblocked."
    },
    {
      id: 2,
      label: "2. Inline ! shell",
      repo: "acme-api",
      mainTab: "design",
      inspectorTab: "changes",
      caption:
        "<strong>Step 2 — Inline <code>!</code> host shell:</strong> Run <code>! cargo test --test rate_limit</code> directly in the composer. Secret-redacted output streams inline in chat while <strong>Changes (2)</strong> tracks the modified tree."
    },
    {
      id: 3,
      label: "3. Review diff",
      repo: "acme-api",
      mainTab: "review",
      inspectorTab: "changes",
      caption:
        "<strong>Step 3 — Inspect &amp; Accept diff:</strong> Open <strong>Review (1)</strong> to inspect the verified run card (<code>+48 -6 · gemini-4-neon · $0.14</code>) and colored unified diff. Click <strong>Accept</strong> inside the card to land it."
    },
    {
      id: 4,
      label: "4. Summary & Land",
      repo: "acme-api",
      mainTab: "design",
      inspectorTab: "summary",
      caption:
        "<strong>Step 4 — Rolling Summary &amp; Land:</strong> Accepting combines verified runs, runs the land check, merges <code>PR #142</code>, cleans worktrees, and updates the rolling <strong>Summary</strong> (Working towards, Done, Next)."
    },
    {
      id: 5,
      label: "5. Multi-repo",
      repo: "acme-web",
      mainTab: "design",
      inspectorTab: "summary",
      caption:
        "<strong>Step 5 — 0 ms Multi-repo switching:</strong> Click <code>acme-web</code> (amber waiting dot) or <code>docs-site</code> in the <code>SURFACES</code> rail to switch chat, branch, and inspector instantaneously in the same tab."
    }
  ];

  function escapeHtml(text) {
    return String(text)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;");
  }

  function createInitialState() {
    return {
      step: 1,
      repo: "acme-api",
      mainTab: "design",
      inspectorTab: "runs",
      accepted: false,
      landed: false,
      yolo: false,
      integrationsOpen: false,
      acmeWebApproved: false,
      selectedMapNode: "src/middleware/rate_limit.rs",
      summaryRefreshedAt: "just now",
      customMessages: {
        "acme-api": [],
        "acme-web": [],
        "docs-site": []
      }
    };
  }

  function repoMeta(state, repoId) {
    if (repoId === "acme-api") {
      var isLanded = state.landed;
      return {
        id: "acme-api",
        branch: isLanded ? "main" : "feat/rate-limit",
        status: isLanded ? "done" : "running",
        contextPct: state.step === 1 ? 18 : state.step === 2 ? 24 : state.step === 3 ? 29 : 32,
        reviewCount: state.accepted || state.landed ? 0 : 1,
        changesCount: isLanded ? 0 : 2
      };
    }
    if (repoId === "acme-web") {
      return {
        id: "acme-web",
        branch: "feat/checkout-ui",
        status: state.acmeWebApproved ? "done" : "waiting",
        contextPct: 41,
        reviewCount: state.acmeWebApproved ? 0 : 1,
        changesCount: 1
      };
    }
    return {
      id: "docs-site",
      branch: "main",
      status: "idle",
      contextPct: 11,
      reviewCount: 0,
      changesCount: 1
    };
  }

  function renderRail(state) {
    var ids = ["acme-api", "acme-web", "docs-site"];
    return ids
      .map(function (id) {
        var meta = repoMeta(state, id);
        var activeClass = state.repo === id ? " is-active" : "";
        var dotClass =
          meta.status === "running"
            ? " is-running"
            : meta.status === "waiting"
            ? " is-waiting"
            : meta.status === "done"
            ? " is-done"
            : "";
        var ariaCurrent = state.repo === id ? ' aria-current="true"' : "";
        return (
          '<button type="button" class="blyte-demo-rail-item' +
          activeClass +
          '" data-demo-repo="' +
          id +
          '"' +
          ariaCurrent +
          ">" +
          '<span class="blyte-demo-rail-top">' +
          '<span class="blyte-demo-status-dot' +
          dotClass +
          '" aria-hidden="true"></span>' +
          '<span class="blyte-demo-rail-name">' +
          id +
          "</span>" +
          "</span>" +
          '<span class="blyte-demo-rail-branch">' +
          escapeHtml(meta.branch) +
          "</span>" +
          "</button>"
        );
      })
      .join("");
  }

  function renderCustomMessages(list) {
    if (!list || !list.length) {
      return "";
    }
    return list
      .map(function (item) {
        if (item.kind === "shell") {
          return (
            '<div class="blyte-demo-shell-card">' +
            '<div class="blyte-demo-shell-head">' +
            '<span class="blyte-demo-shell-cmd">$ ' +
            escapeHtml(item.cmd) +
            "</span>" +
            '<span class="blyte-demo-shell-tag">exit 0 · redacted</span>' +
            "</div>" +
            '<pre class="blyte-demo-shell-out">' +
            escapeHtml(item.output) +
            "</pre>" +
            "</div>"
          );
        }
        var roleClass = item.role === "blyte" ? " is-model" : "";
        var msgClass = item.role === "you" ? " blyte-demo-msg-user" : "";
        return (
          '<div class="blyte-demo-msg' +
          msgClass +
          '">' +
          '<div class="blyte-demo-msg-head">' +
          '<span class="blyte-demo-msg-role' +
          roleClass +
          '">' +
          escapeHtml(item.role) +
          "</span>" +
          "<span>just now</span>" +
          "</div>" +
          '<p class="blyte-demo-msg-text">' +
          escapeHtml(item.text) +
          "</p>" +
          "</div>"
        );
      })
      .join("");
  }

  function renderDesignAcmeApi(state) {
    var html = [];
    html.push(
      '<div class="blyte-demo-msg blyte-demo-msg-user">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role">you</span>' +
        "<span>09:41</span>" +
        "</div>" +
        '<p class="blyte-demo-msg-text">Add per-IP sliding-window rate limiting to <code>/v1/events</code> and update the API reference docs.</p>' +
        "</div>"
    );

    var ratePillClass = state.step >= 3 || state.accepted || state.landed ? " is-pass" : " is-running";
    var ratePillText = state.step >= 3 || state.accepted || state.landed ? "RATE_LIMIT · passed" : "RATE_LIMIT · turn 4/6";
    var docsPillClass = state.step >= 3 || state.accepted || state.landed ? " is-pass" : " is-running";
    var docsPillText = state.step >= 3 || state.accepted || state.landed ? "DOCS_UPDATE · passed" : "DOCS_UPDATE · turn 2/4";

    html.push(
      '<div class="blyte-demo-msg">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role is-model">blyte · gemini-4-neon</span>' +
        "<span>09:41</span>" +
        "</div>" +
        '<p class="blyte-demo-msg-text">Starting 2 disjoint background runs in isolated worktrees while keeping this chat unblocked:</p>' +
        '<div class="blyte-demo-dispatch-row">' +
        '<span class="blyte-demo-run-pill' +
        ratePillClass +
        '">' +
        ratePillText +
        "</span>" +
        '<span class="blyte-demo-run-pill' +
        docsPillClass +
        '">' +
        docsPillText +
        "</span>" +
        "</div>" +
        "</div>"
    );

    if (state.step >= 2 || state.accepted || state.landed) {
      html.push(
        '<div class="blyte-demo-shell-card">' +
          '<div class="blyte-demo-shell-head">' +
          '<span class="blyte-demo-shell-cmd">$ ! cargo test --test rate_limit</span>' +
          '<span class="blyte-demo-shell-tag">secrets redacted · 0.9s</span>' +
          "</div>" +
          '<pre class="blyte-demo-shell-out">running 2 tests\n' +
          'test sliding_window_allows_burst ... <span class="blyte-demo-shell-pass">ok</span>\n' +
          'test sliding_window_rejects_429 ... <span class="blyte-demo-shell-pass">ok</span>\n' +
          'API_TOKEN=<span class="blyte-demo-shell-redacted">[REDACTED]</span>\n' +
          'test result: <span class="blyte-demo-shell-pass">ok</span>. 2 passed; 0 failed</pre>' +
          "</div>"
      );
    }

    if (state.accepted && !state.landed) {
      html.push(
        '<div class="blyte-demo-banner blyte-demo-banner-warn">' +
          '<div class="blyte-demo-banner-text">' +
          "<strong>RATE_LIMIT accepted · PR #142 ready to land</strong>" +
          '<span class="blyte-demo-banner-sub">Combined on blyte/rate-limit · scripts/land.sh --check 142 passed</span>' +
          "</div>" +
          '<button type="button" class="blyte-demo-btn blyte-demo-btn-accept" data-demo-action="land">Land PR #142</button>' +
          "</div>"
      );
    }

    if (state.landed) {
      html.push(
        '<div class="blyte-demo-banner">' +
          '<div class="blyte-demo-banner-text">' +
          "<strong>PR #142 merged · worktrees cleaned</strong>" +
          '<span class="blyte-demo-banner-sub">Fast-forwarded local main · removed .wt/RATE_LIMIT and .wt/DOCS_UPDATE</span>' +
          "</div>" +
          '<span class="blyte-demo-pill-on">merged</span>' +
          "</div>"
      );
    } else if (state.step === 2) {
      html.push(
        '<div class="blyte-demo-msg">' +
          '<div class="blyte-demo-msg-head">' +
          '<span class="blyte-demo-msg-role is-model">blyte · gemini-4-neon</span>' +
          "<span>09:42</span>" +
          "</div>" +
          '<p class="blyte-demo-msg-text">Both tests pass and the sealed verification gate is green. Open <strong>Review (1)</strong> to inspect the diff and accept.</p>' +
          "</div>"
      );
    }

    html.push(renderCustomMessages(state.customMessages["acme-api"]));
    return html.join("");
  }

  function renderDesignAcmeWeb(state) {
    var html = [];
    html.push(
      '<div class="blyte-demo-msg blyte-demo-msg-user">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role">you</span>' +
        "<span>09:38</span>" +
        "</div>" +
        '<p class="blyte-demo-msg-text">Fix the mobile cart drawer overlap at 390px and verify with the built-in browser tool.</p>' +
        "</div>"
    );
    html.push(
      '<div class="blyte-demo-shot">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role is-model">browser · 390x844 screenshot</span>' +
        "<span>09:39</span>" +
        "</div>" +
        '<div class="blyte-demo-shot-frame">' +
        "<span>CartDrawer.tsx · sticky footer cleared · 0 console errors</span>" +
        '<span class="blyte-demo-pill-on">verified</span>' +
        "</div>" +
        "</div>"
    );

    if (!state.acmeWebApproved) {
      html.push(
        '<div class="blyte-demo-banner blyte-demo-banner-warn">' +
          '<div class="blyte-demo-banner-text">' +
          "<strong>Waiting on your input · publish PR for acme-web</strong>" +
          '<span class="blyte-demo-banner-sub">Switched in 0 ms in the same tab · 1 file changed (+19 -7)</span>' +
          "</div>" +
          '<button type="button" class="blyte-demo-btn blyte-demo-btn-accept" data-demo-action="approve-web">Approve &amp; publish</button>' +
          "</div>"
      );
    } else {
      html.push(
        '<div class="blyte-demo-banner">' +
          '<div class="blyte-demo-banner-text">' +
          "<strong>PR #89 opened for acme-web</strong>" +
          '<span class="blyte-demo-banner-sub">Branch blyte/checkout-ui pushed · waiting on CI checks</span>' +
          "</div>" +
          '<span class="blyte-demo-pill-on">published</span>' +
          "</div>"
      );
    }

    html.push(renderCustomMessages(state.customMessages["acme-web"]));
    return html.join("");
  }

  function renderDesignDocsSite(state) {
    var html = [];
    html.push(
      '<div class="blyte-demo-msg blyte-demo-msg-user">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role">you</span>' +
        "<span>09:24</span>" +
        "</div>" +
        '<p class="blyte-demo-msg-text">Sync the OpenAPI rate-limit headers table on the API reference page.</p>' +
        "</div>"
    );
    html.push(
      '<div class="blyte-demo-msg">' +
        '<div class="blyte-demo-msg-head">' +
        '<span class="blyte-demo-msg-role is-model">blyte · gemini-4-neon</span>' +
        "<span>09:25</span>" +
        "</div>" +
        '<p class="blyte-demo-msg-text">Updated <code>src/pages/api.md</code> with <code>X-RateLimit-Remaining</code> and <code>Retry-After</code> examples. Ready when you are.</p>' +
        "</div>"
    );
    html.push(renderCustomMessages(state.customMessages["docs-site"]));
    return html.join("");
  }

  function renderReview(state) {
    if (state.repo === "acme-web") {
      if (state.acmeWebApproved) {
        return (
          '<div class="blyte-demo-banner">' +
          '<div class="blyte-demo-banner-text">' +
          "<strong>Review queue clear for acme-web</strong>" +
          '<span class="blyte-demo-banner-sub">PR #89 published from feat/checkout-ui</span>' +
          "</div>" +
          '<span class="blyte-demo-pill-on">0 pending</span>' +
          "</div>"
        );
      }
      return (
        '<div class="blyte-demo-review-card">' +
        '<div class="blyte-demo-review-head">' +
        '<span class="blyte-demo-review-title">CART_DRAWER <span class="blyte-demo-pill-on">VERIFIED</span></span>' +
        '<span class="blyte-demo-review-meta"><span class="blyte-demo-diff-add-num">+19</span> <span class="blyte-demo-diff-del-num">-7</span> · gemini-4-neon · $0.09</span>' +
        "</div>" +
        '<div class="blyte-demo-review-summary">Fixes sticky checkout button overlap on 390px viewports in <code>src/components/CartDrawer.tsx</code>.</div>' +
        '<div class="blyte-demo-diff">' +
        '<span class="blyte-demo-diff-line blyte-demo-diff-hunk">@@ -44,6 +44,10 @@ export function CartDrawer() {</span>' +
        '<span class="blyte-demo-diff-line blyte-demo-diff-del">-  &lt;div className="drawer-body"&gt;</span>' +
        '<span class="blyte-demo-diff-line blyte-demo-diff-add">+  &lt;div className="drawer-body pb-safe-footer"&gt;</span>' +
        '<span class="blyte-demo-diff-line blyte-demo-diff-ctx">     {items.map(renderItem)}</span>' +
        "</div>" +
        '<div class="blyte-demo-review-actions">' +
        '<span class="blyte-demo-meta">gate: pnpm test passed</span>' +
        '<div class="blyte-demo-btn-row">' +
        '<button type="button" class="blyte-demo-btn blyte-demo-btn-accept" data-demo-action="approve-web">Accept</button>' +
        "</div>" +
        "</div>" +
        "</div>"
      );
    }

    if (state.repo === "docs-site") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-card-title">No pending reviews</span>' +
        '<span class="blyte-demo-pill-muted">0 queued</span>' +
        "</div>" +
        '<p class="blyte-demo-msg-text">All background runs for <code>docs-site</code> have been reviewed.</p>' +
        "</div>"
      );
    }

    if (state.landed) {
      return (
        '<div class="blyte-demo-banner">' +
        '<div class="blyte-demo-banner-text">' +
        "<strong>PR #142 merged · worktrees cleaned</strong>" +
        '<span class="blyte-demo-banner-sub">RATE_LIMIT and DOCS_UPDATE accepted and landed on main</span>' +
        "</div>" +
        '<span class="blyte-demo-pill-on">0 pending</span>' +
        "</div>"
      );
    }

    if (state.accepted) {
      return (
        '<div class="blyte-demo-banner blyte-demo-banner-warn">' +
        '<div class="blyte-demo-banner-text">' +
        "<strong>RATE_LIMIT accepted · ready to land PR #142</strong>" +
        '<span class="blyte-demo-banner-sub">Combined gate passed · click Land to squash-merge and clean worktrees</span>' +
        "</div>" +
        '<button type="button" class="blyte-demo-btn blyte-demo-btn-accept" data-demo-action="land">Land PR #142</button>' +
        "</div>"
      );
    }

    return (
      '<div class="blyte-demo-review-card">' +
      '<div class="blyte-demo-review-head">' +
      '<span class="blyte-demo-review-title">RATE_LIMIT <span class="blyte-demo-pill-on">VERIFIED</span></span>' +
      '<span class="blyte-demo-review-meta"><span class="blyte-demo-diff-add-num">+48</span> <span class="blyte-demo-diff-del-num">-6</span> · gemini-4-neon · $0.14</span>' +
      "</div>" +
      '<div class="blyte-demo-review-summary">Per-IP sliding-window limiter for <code>/v1/events</code> with <code>Retry-After</code> headers and unit tests.</div>' +
      '<div class="blyte-demo-diff">' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-hunk">@@ -18,7 +18,16 @@ pub fn check_request(ip: IpAddr, now: Instant) -&gt; Decision {</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-ctx">   let mut bucket = store.entry(ip).or_default();</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-del">-  if bucket.count &gt;= MAX_REQ {</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-del">-      return Decision::Reject;</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+  bucket.prune_older_than(now - WINDOW);</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+  if bucket.len() &gt;= MAX_REQ_PER_MIN {</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+      let retry = bucket.retry_after(now, WINDOW);</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+      return Decision::TooManyRequests { retry_after: retry };</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-ctx">   }</span>' +
      "</div>" +
      '<div class="blyte-demo-review-actions">' +
      '<span class="blyte-demo-meta">gate: cargo fmt + clippy + tests passed (1.8s)</span>' +
      '<div class="blyte-demo-btn-row">' +
      '<button type="button" class="blyte-demo-btn blyte-demo-btn-accept" data-demo-action="accept">Accept</button>' +
      '<button type="button" class="blyte-demo-btn" data-demo-action="land">Accept &amp; Land</button>' +
      "</div>" +
      "</div>" +
      "</div>"
    );
  }

  function renderActivity(state) {
    var rows;
    if (state.repo === "acme-web") {
      rows = [
        ["09:38", "read", "src/components/CartDrawer.tsx"],
        ["09:39", "browser", "viewport 390x844 · screenshot saved"],
        ["09:39", "gate", "pnpm test · 14 passed (2.1s)"]
      ];
    } else if (state.repo === "docs-site") {
      rows = [
        ["09:24", "read", "src/pages/api.md"],
        ["09:25", "edit", "src/pages/api.md (+14 -3)"]
      ];
    } else {
      rows = [
        ["09:41", "dispatch", "RATE_LIMIT (src/middleware/**) · isolated worktree"],
        ["09:41", "dispatch", "DOCS_UPDATE (docs/api.md) · isolated worktree"],
        ["09:42", "shell", "! cargo test --test rate_limit · exit 0 (0.9s)"],
        ["09:42", "gate", "RATE_LIMIT sealed gate passed (+48 -6 · $0.14)"]
      ];
      if (state.landed) {
        rows.push(["09:43", "land", "PR #142 squash-merged · worktrees cleaned"]);
      }
    }

    return rows
      .map(function (r) {
        return (
          '<div class="blyte-demo-activity-row">' +
          '<span class="blyte-demo-activity-time">' +
          r[0] +
          "</span>" +
          '<span class="blyte-demo-activity-kind">' +
          r[1] +
          "</span>" +
          '<span class="blyte-demo-activity-text">' +
          escapeHtml(r[2]) +
          "</span>" +
          "</div>"
        );
      })
      .join("");
  }

  function renderInspectorSummary(state) {
    if (state.repo === "acme-web") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-section-label">Working towards</span>' +
        '<button type="button" class="blyte-demo-btn" data-demo-action="refresh-summary">Refresh</button>' +
        "</div>" +
        '<p class="blyte-demo-msg-text">Resolve mobile checkout drawer footer overlap on narrow viewports.</p>' +
        "</div>" +
        '<div class="blyte-demo-card">' +
        '<span class="blyte-demo-section-label">Done</span>' +
        '<ul class="blyte-demo-list">' +
        "<li>Reproduced 390px overlap with built-in Chrome <code>browser</code> tool</li>" +
        "<li>Added safe-area bottom padding in <code>CartDrawer.tsx</code></li>" +
        (state.acmeWebApproved ? "<li>Published PR #89 to GitHub</li>" : "") +
        "</ul>" +
        "</div>" +
        '<div class="blyte-demo-card">' +
        '<span class="blyte-demo-section-label">Next</span>' +
        '<ul class="blyte-demo-list">' +
        "<li>" +
        (state.acmeWebApproved ? "Wait for CI checks and land PR #89" : "Approve PR publication in Design or Review") +
        "</li>" +
        "</ul>" +
        "</div>"
      );
    }

    if (state.repo === "docs-site") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-section-label">Working towards</span>' +
        '<button type="button" class="blyte-demo-btn" data-demo-action="refresh-summary">Refresh</button>' +
        "</div>" +
        '<p class="blyte-demo-msg-text">Keep public API reference headers synchronized with <code>acme-api</code>.</p>' +
        "</div>" +
        '<div class="blyte-demo-card">' +
        '<span class="blyte-demo-section-label">Done</span>' +
        '<ul class="blyte-demo-list">' +
        "<li>Updated <code>X-RateLimit-Remaining</code> table in <code>src/pages/api.md</code></li>" +
        "</ul>" +
        "</div>" +
        '<div class="blyte-demo-card">' +
        '<span class="blyte-demo-section-label">Next</span>' +
        '<ul class="blyte-demo-list">' +
        "<li>Build preview and ship docs update</li>" +
        "</ul>" +
        "</div>"
      );
    }

    var doneItems = [
      "Dispatched disjoint <code>RATE_LIMIT</code> and <code>DOCS_UPDATE</code> runs",
      "Verified <code>! cargo test --test rate_limit</code> (2 passed, secrets redacted)"
    ];
    var nextItems = [];
    if (state.landed) {
      doneItems.push("Accepted diff (+48 -6 · $0.14) and merged <strong>PR #142</strong>");
      doneItems.push("Fast-forwarded <code>main</code> and cleaned finished worktrees");
      nextItems.push("Switch to <code>acme-web</code> (waiting amber dot) in the SURFACES rail");
    } else if (state.accepted) {
      doneItems.push("Accepted <code>RATE_LIMIT</code> onto <code>blyte/rate-limit</code>");
      nextItems.push("Click <strong>Land PR #142</strong> to merge and clean worktrees");
    } else {
      nextItems.push("Review and accept <code>RATE_LIMIT</code> in <strong>Review (1)</strong>");
      nextItems.push("Land combined PR #142 onto <code>main</code>");
    }

    return (
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-card-head">' +
      '<span class="blyte-demo-section-label">Working towards</span>' +
      '<button type="button" class="blyte-demo-btn" data-demo-action="refresh-summary">Refresh</button>' +
      "</div>" +
      '<p class="blyte-demo-msg-text">Ship per-IP sliding-window rate limiting on <code>/v1/events</code> with updated API docs.</p>' +
      '<span class="blyte-demo-meta">Updated ' +
      escapeHtml(state.summaryRefreshedAt) +
      "</span>" +
      "</div>" +
      '<div class="blyte-demo-card">' +
      '<span class="blyte-demo-section-label">Done</span>' +
      '<ul class="blyte-demo-list">' +
      doneItems
        .map(function (item) {
          return "<li>" + item + "</li>";
        })
        .join("") +
      "</ul>" +
      "</div>" +
      '<div class="blyte-demo-card">' +
      '<span class="blyte-demo-section-label">Next</span>' +
      '<ul class="blyte-demo-list">' +
      nextItems
        .map(function (item) {
          return "<li>" + item + "</li>";
        })
        .join("") +
      "</ul>" +
      "</div>"
    );
  }

  function renderInspectorRuns(state) {
    if (state.repo === "acme-web") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-card-title">CART_DRAWER</span>' +
        '<span class="blyte-demo-pill-on">' +
        (state.acmeWebApproved ? "published" : "verified") +
        "</span>" +
        "</div>" +
        '<div class="blyte-demo-progress"><div class="blyte-demo-progress-bar is-pass" style="width:100%"></div></div>' +
        '<span class="blyte-demo-meta">turn 3/3 · +19 -7 · gemini-4-neon · $0.09</span>' +
        "</div>"
      );
    }

    if (state.repo === "docs-site") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-card-title">No active runs</span>' +
        '<span class="blyte-demo-pill-muted">idle</span>' +
        "</div>" +
        '<span class="blyte-demo-meta">Last edit applied directly on main (09:25)</span>' +
        "</div>"
      );
    }

    var rateDone = state.step >= 3 || state.accepted || state.landed;
    var docsDone = state.step >= 3 || state.accepted || state.landed;
    var rateStatus = state.landed ? "merged" : state.accepted ? "accepted" : rateDone ? "verified" : "running";
    var docsStatus = state.landed ? "merged" : docsDone ? "verified" : "running";

    return (
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-card-head">' +
      '<span class="blyte-demo-card-title">RATE_LIMIT</span>' +
      '<span class="' +
      (rateDone ? "blyte-demo-pill-on" : "blyte-demo-pill-muted") +
      '">' +
      rateStatus +
      "</span>" +
      "</div>" +
      '<div class="blyte-demo-progress"><div class="blyte-demo-progress-bar' +
      (rateDone ? " is-pass" : "") +
      '" style="width:' +
      (rateDone ? "100%" : "68%") +
      '"></div></div>' +
      '<span class="blyte-demo-meta">' +
      (rateDone ? "turn 6/6 · +48 -6 · gate passed · $0.14" : "turn 4/6 · editing src/middleware/rate_limit.rs") +
      "</span>" +
      "</div>" +
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-card-head">' +
      '<span class="blyte-demo-card-title">DOCS_UPDATE</span>' +
      '<span class="' +
      (docsDone ? "blyte-demo-pill-on" : "blyte-demo-pill-muted") +
      '">' +
      docsStatus +
      "</span>" +
      "</div>" +
      '<div class="blyte-demo-progress"><div class="blyte-demo-progress-bar' +
      (docsDone ? " is-pass" : "") +
      '" style="width:' +
      (docsDone ? "100%" : "45%") +
      '"></div></div>' +
      '<span class="blyte-demo-meta">' +
      (docsDone ? "turn 4/4 · +6 -2 · gate passed · $0.04" : "turn 2/4 · updating docs/api.md") +
      "</span>" +
      "</div>" +
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-card-head">' +
      '<span class="blyte-demo-section-label">Active Request</span>' +
      '<span class="blyte-demo-meta">' +
      (state.landed ? "PR #142 merged" : "blyte/rate-limit") +
      "</span>" +
      "</div>" +
      '<span class="blyte-demo-meta">Disjoint file scopes · 0 merge conflicts</span>' +
      "</div>"
    );
  }

  function renderInspectorMap(state) {
    var nodes;
    if (state.repo === "acme-web") {
      nodes = [
        ["src/components/CartDrawer.tsx", "UI · drawer"],
        ["src/styles/checkout.css", "layout · 390px"],
        ["src/hooks/useCart.ts", "state · cart"]
      ];
    } else if (state.repo === "docs-site") {
      nodes = [
        ["src/pages/api.md", "docs · OpenAPI"],
        ["src/components/HeaderTable.tsx", "UI · table"]
      ];
    } else {
      nodes = [
        ["src/middleware/rate_limit.rs", "middleware · 429"],
        ["src/router.rs", "routes · /v1/events"],
        ["docs/api.md", "docs · headers"]
      ];
    }

    var listHtml = nodes
      .map(function (node) {
        var selected = state.selectedMapNode === node[0] ? " is-selected" : "";
        return (
          '<button type="button" class="blyte-demo-map-node' +
          selected +
          '" data-demo-map-node="' +
          escapeHtml(node[0]) +
          '">' +
          "<span>" +
          escapeHtml(node[0]) +
          "</span>" +
          '<span class="blyte-demo-meta">' +
          escapeHtml(node[1]) +
          "</span>" +
          "</button>"
        );
      })
      .join("");

    return (
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-card-head">' +
      '<span class="blyte-demo-section-label">System Map</span>' +
      '<span class="blyte-demo-meta">' +
      escapeHtml(state.repo) +
      "</span>" +
      "</div>" +
      listHtml +
      "</div>"
    );
  }

  function renderInspectorChanges(state) {
    if (state.repo === "acme-api" && state.landed) {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-card-head">' +
        '<span class="blyte-demo-card-title">Working tree clean</span>' +
        '<span class="blyte-demo-pill-on">main</span>' +
        "</div>" +
        '<span class="blyte-demo-meta">PR #142 merged · no uncommitted changes</span>' +
        "</div>"
      );
    }

    if (state.repo === "acme-web") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-file-row">' +
        "<span>src/components/CartDrawer.tsx</span>" +
        '<span><span class="blyte-demo-diff-add-num">+19</span> <span class="blyte-demo-diff-del-num">-7</span></span>' +
        "</div>" +
        '<span class="blyte-demo-meta">Mobile sticky footer clearance verified</span>' +
        "</div>"
      );
    }

    if (state.repo === "docs-site") {
      return (
        '<div class="blyte-demo-card">' +
        '<div class="blyte-demo-file-row">' +
        "<span>src/pages/api.md</span>" +
        '<span><span class="blyte-demo-diff-add-num">+14</span> <span class="blyte-demo-diff-del-num">-3</span></span>' +
        "</div>" +
        '<span class="blyte-demo-meta">Added Retry-After response example</span>' +
        "</div>"
      );
    }

    return (
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-file-row">' +
      "<span>src/middleware/rate_limit.rs</span>" +
      '<span><span class="blyte-demo-diff-add-num">+42</span> <span class="blyte-demo-diff-del-num">-4</span></span>' +
      "</div>" +
      '<div class="blyte-demo-diff">' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+ bucket.prune_older_than(now - WINDOW);</span>' +
      '<span class="blyte-demo-diff-line blyte-demo-diff-add">+ return Decision::TooManyRequests { retry_after };</span>' +
      "</div>" +
      "</div>" +
      '<div class="blyte-demo-card">' +
      '<div class="blyte-demo-file-row">' +
      "<span>docs/api.md</span>" +
      '<span><span class="blyte-demo-diff-add-num">+6</span> <span class="blyte-demo-diff-del-num">-2</span></span>' +
      "</div>" +
      '<span class="blyte-demo-meta">Documented 429 status &amp; Retry-After header</span>' +
      "</div>"
    );
  }

  function renderMainBody(state) {
    if (state.mainTab === "review") {
      return renderReview(state);
    }
    if (state.mainTab === "activity") {
      return renderActivity(state);
    }
    if (state.repo === "acme-web") {
      return renderDesignAcmeWeb(state);
    }
    if (state.repo === "docs-site") {
      return renderDesignDocsSite(state);
    }
    return renderDesignAcmeApi(state);
  }

  function renderInspectorBody(state) {
    if (state.inspectorTab === "summary") {
      return renderInspectorSummary(state);
    }
    if (state.inspectorTab === "map") {
      return renderInspectorMap(state);
    }
    if (state.inspectorTab === "changes") {
      return renderInspectorChanges(state);
    }
    return renderInspectorRuns(state);
  }

  function applyStep(state, stepId) {
    var clamped = Math.max(1, Math.min(STEPS.length, stepId));
    var spec = STEPS[clamped - 1];
    state.step = clamped;
    state.repo = spec.repo;
    state.mainTab = spec.mainTab;
    state.inspectorTab = spec.inspectorTab;
    state.integrationsOpen = false;
    if (clamped <= 3) {
      state.accepted = false;
      state.landed = false;
    } else if (clamped === 4) {
      state.accepted = true;
      state.landed = true;
    } else if (clamped === 5) {
      state.accepted = true;
      state.landed = true;
    }
  }

  function mountDemo(root) {
    if (root.dataset.demoBound === "1") {
      return;
    }
    root.dataset.demoBound = "1";

    var state = createInitialState();

    var stepPills = root.querySelectorAll("[data-demo-step]");
    var prevBtn = root.querySelector("[data-demo-prev]");
    var nextBtn = root.querySelector("[data-demo-next]");
    var stepCount = root.querySelector("[data-demo-step-count]");
    var captionEl = root.querySelector("[data-demo-caption]");
    var urlEl = root.querySelector("[data-demo-url]");
    var railListEl = root.querySelector("[data-demo-rail-list]");
    var activeRepoEl = root.querySelector("[data-demo-active-repo]");
    var activeBranchEl = root.querySelector("[data-demo-active-branch]");
    var ctxFillEl = root.querySelector("[data-demo-ctx-fill]");
    var ctxTextEl = root.querySelector("[data-demo-ctx-text]");
    var yoloBtn = root.querySelector("[data-demo-yolo]");
    var integrationsBtn = root.querySelector("[data-demo-integrations]");
    var integrationsPopover = root.querySelector("[data-demo-integrations-popover]");
    var mainTabs = root.querySelectorAll("[data-demo-main-tab]");
    var inspectorTabs = root.querySelectorAll("[data-demo-inspector-tab]");
    var mainBodyEl = root.querySelector("[data-demo-main-body]");
    var inspectorBodyEl = root.querySelector("[data-demo-inspector-body]");
    var composerForm = root.querySelector("[data-demo-composer]");
    var composerInput = root.querySelector("[data-demo-input]");

    function render() {
      var meta = repoMeta(state, state.repo);
      var stepSpec = STEPS[state.step - 1];

      stepPills.forEach(function (pill) {
        var id = Number(pill.getAttribute("data-demo-step"));
        var active = id === state.step;
        pill.classList.toggle("is-active", active);
        pill.setAttribute("aria-selected", active ? "true" : "false");
      });

      if (prevBtn) {
        prevBtn.disabled = state.step <= 1;
      }
      if (nextBtn) {
        nextBtn.disabled = state.step >= STEPS.length;
      }
      if (stepCount) {
        stepCount.textContent = "Step " + state.step + " of " + STEPS.length;
      }
      if (captionEl) {
        captionEl.innerHTML = stepSpec.caption;
      }
      if (urlEl) {
        urlEl.textContent = "localhost:7331/s/" + state.repo;
      }
      if (railListEl) {
        railListEl.innerHTML = renderRail(state);
      }
      if (activeRepoEl) {
        activeRepoEl.textContent = meta.id;
      }
      if (activeBranchEl) {
        activeBranchEl.textContent = meta.branch;
      }
      if (ctxFillEl) {
        var offset = RING_CIRCUMFERENCE * (1 - meta.contextPct / 100);
        ctxFillEl.setAttribute("stroke-dashoffset", offset.toFixed(3));
      }
      if (ctxTextEl) {
        ctxTextEl.textContent = meta.contextPct + "%";
      }
      if (yoloBtn) {
        yoloBtn.setAttribute("data-yolo", state.yolo ? "on" : "off");
        yoloBtn.setAttribute("aria-pressed", state.yolo ? "true" : "false");
      }
      if (integrationsBtn && integrationsPopover) {
        integrationsBtn.setAttribute("aria-expanded", state.integrationsOpen ? "true" : "false");
        integrationsPopover.hidden = !state.integrationsOpen;
      }

      mainTabs.forEach(function (btn) {
        var tab = btn.getAttribute("data-demo-main-tab");
        var isActive = tab === state.mainTab;
        btn.classList.toggle("is-active", isActive);
        btn.setAttribute("aria-selected", isActive ? "true" : "false");
        if (tab === "review") {
          btn.textContent = "Review (" + meta.reviewCount + ")";
          btn.classList.toggle("has-alert", meta.reviewCount > 0);
        }
      });

      inspectorTabs.forEach(function (btn) {
        var tab = btn.getAttribute("data-demo-inspector-tab");
        var isActive = tab === state.inspectorTab;
        btn.classList.toggle("is-active", isActive);
        btn.setAttribute("aria-selected", isActive ? "true" : "false");
        if (tab === "changes") {
          btn.textContent = "Changes (" + meta.changesCount + ")";
        }
      });

      if (mainBodyEl) {
        mainBodyEl.innerHTML = renderMainBody(state);
      }
      if (inspectorBodyEl) {
        inspectorBodyEl.innerHTML = renderInspectorBody(state);
      }
      if (composerInput) {
        composerInput.placeholder = "Message " + state.repo + " or run ! command...";
      }
    }

    root.addEventListener("click", function (event) {
      var target = event.target.closest(
        "[data-demo-step],[data-demo-prev],[data-demo-next],[data-demo-repo],[data-demo-main-tab],[data-demo-inspector-tab],[data-demo-action],[data-demo-yolo],[data-demo-integrations],[data-demo-map-node]"
      );
      if (!target || !root.contains(target)) {
        if (state.integrationsOpen && !event.target.closest("[data-demo-integrations-popover]")) {
          state.integrationsOpen = false;
          render();
        }
        return;
      }

      if (target.hasAttribute("data-demo-step")) {
        applyStep(state, Number(target.getAttribute("data-demo-step")));
        render();
        return;
      }
      if (target.hasAttribute("data-demo-prev")) {
        applyStep(state, state.step - 1);
        render();
        return;
      }
      if (target.hasAttribute("data-demo-next")) {
        applyStep(state, state.step + 1);
        render();
        return;
      }
      if (target.hasAttribute("data-demo-repo")) {
        var nextRepo = target.getAttribute("data-demo-repo");
        state.repo = nextRepo;
        state.integrationsOpen = false;
        if (nextRepo === "acme-web") {
          state.step = 5;
        }
        render();
        return;
      }
      if (target.hasAttribute("data-demo-main-tab")) {
        state.mainTab = target.getAttribute("data-demo-main-tab");
        if (state.repo === "acme-api" && state.mainTab === "review" && !state.accepted && !state.landed) {
          state.step = 3;
        }
        render();
        return;
      }
      if (target.hasAttribute("data-demo-inspector-tab")) {
        state.inspectorTab = target.getAttribute("data-demo-inspector-tab");
        render();
        return;
      }
      if (target.hasAttribute("data-demo-yolo")) {
        state.yolo = !state.yolo;
        render();
        return;
      }
      if (target.hasAttribute("data-demo-integrations")) {
        state.integrationsOpen = !state.integrationsOpen;
        render();
        return;
      }
      if (target.hasAttribute("data-demo-map-node")) {
        state.selectedMapNode = target.getAttribute("data-demo-map-node");
        render();
        return;
      }
      if (target.hasAttribute("data-demo-action")) {
        var action = target.getAttribute("data-demo-action");
        if (action === "accept") {
          state.accepted = true;
          state.landed = false;
          state.mainTab = "design";
          state.inspectorTab = "summary";
          state.step = 4;
          render();
          return;
        }
        if (action === "land") {
          state.accepted = true;
          state.landed = true;
          state.mainTab = "design";
          state.inspectorTab = "summary";
          state.step = 4;
          render();
          return;
        }
        if (action === "approve-web") {
          state.acmeWebApproved = true;
          state.mainTab = "design";
          state.inspectorTab = "summary";
          render();
          return;
        }
        if (action === "refresh-summary") {
          state.summaryRefreshedAt = "refreshed";
          render();
          return;
        }
      }
    });

    if (composerForm && composerInput) {
      composerForm.addEventListener("submit", function (event) {
        event.preventDefault();
        var value = composerInput.value.trim();
        if (!value) {
          return;
        }
        var bucket = state.customMessages[state.repo];
        if (value.indexOf("!") === 0) {
          bucket.push({
            kind: "shell",
            cmd: value,
            output: "ok · ran inline in " + state.repo + " (simulated)"
          });
        } else {
          bucket.push({ kind: "msg", role: "you", text: value });
          bucket.push({
            kind: "msg",
            role: "blyte",
            text: "Queued in " + state.repo + " — in a live surface this streams directly from your configured model."
          });
        }
        composerInput.value = "";
        state.mainTab = "design";
        render();
        if (mainBodyEl) {
          mainBodyEl.scrollTop = mainBodyEl.scrollHeight;
        }
      });
    }

    root.addEventListener("keydown", function (event) {
      if (event.key === "Escape" && state.integrationsOpen) {
        state.integrationsOpen = false;
        render();
      }
    });

    render();
  }

  function initAll() {
    var nodes = document.querySelectorAll("[data-blyte-demo]");
    for (var i = 0; i < nodes.length; i += 1) {
      mountDemo(nodes[i]);
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", initAll);
  } else {
    initAll();
  }

  if (typeof document$ !== "undefined" && document$ && typeof document$.subscribe === "function") {
    document$.subscribe(initAll);
  }
})();
