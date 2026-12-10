    function stopRunLogPolling() {
      if (runLogPollTimer !== null) {
        clearInterval(runLogPollTimer);
        runLogPollTimer = null;
      }
    }

    function findRunningRunById(runId) {
      if (!liveRuns || !Array.isArray(liveRuns.running)) return null;
      return liveRuns.running.find(r => r.id === runId) || null;
    }

    function startRunLogPolling() {
      stopRunLogPolling();
      if (pollingStopped || openRunLogId === null) return;
      runLogPollTimer = setInterval(() => {
        if (pollingStopped || openRunLogId === null) {
          stopRunLogPolling();
          return;
        }
        if (!isPageVisible()) return;
        pollRunLogNow();
      }, RUN_LOG_POLL_MS);
    }

    async function pollRunLogNow() {
      const targetId = openRunLogId;
      if (!targetId || pollingStopped) return;
      const reqGen = surfaceSwitchGeneration;
      const reqSeq = ++runLogRequestSeq;
      const url = "/api/runs/" + encodeURIComponent(targetId) + "/log";
      try {
        const res = await fetchWithRetry(url);
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== runLogRequestSeq || openRunLogId !== targetId) return;
        if (!res.ok) {
          openRunLogError = await parseErrorPayload(res, url);
          if (reqGen !== surfaceSwitchGeneration || reqSeq !== runLogRequestSeq || openRunLogId !== targetId) return;
          openRunLogLoading = false;
          renderRunLogDrawer();
          return;
        }
        const data = await res.json();
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== runLogRequestSeq || openRunLogId !== targetId) return;
        openRunLogSnapshot = data;
        openRunLogError = "";
        openRunLogLoading = false;
        if (data && data.running === false) {
          stopRunLogPolling();
          renderRunLogDrawer();
          fetchRuns();
        } else {
          renderRunLogDrawer();
        }
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== runLogRequestSeq || openRunLogId !== targetId) return;
        openRunLogError = "Failed to fetch run log: " + (err && err.message ? err.message : String(err));
        openRunLogLoading = false;
        renderRunLogDrawer();
      }
    }

    function openRunLog(runId, runKey, runGroup) {
      if (!runId) return;
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      if (openReportKey !== null) {
        openReportKey = null;
        lastReportReaderKey = null;
        reportReaderError = "";
        const readerEl = document.getElementById("report-reader");
        if (readerEl) readerEl.innerHTML = "";
      }
      stopRunLogPolling();
      runLogRequestSeq += 1;
      const liveMatch = findRunningRunById(runId);
      openRunLogId = runId;
      openRunLogKey = runKey || (liveMatch && liveMatch.key) || runId;
      openRunLogGroup = runGroup || (liveMatch ? runningGroupName(liveMatch) : "");
      openRunLogMeta = liveMatch ? {
        id: liveMatch.id,
        title: liveMatch.title || liveMatch.id,
        started_at: liveMatch.started_at,
        turns: liveMatch.turns,
        gate_running: Boolean(liveMatch.gate_running),
        last_tool: liveMatch.last_tool || null,
        activity: liveMatch.activity || "",
      } : {
        id: runId,
        title: runId,
        started_at: null,
        turns: 0,
        gate_running: false,
        last_tool: null,
        activity: "",
      };
      openRunLogSnapshot = null;
      openRunLogError = "";
      openRunLogLoading = true;
      renderAll(true);
      pollRunLogNow();
      startRunLogPolling();
    }

    function closeRunLog(shouldRender) {
      stopRunLogPolling();
      runLogRequestSeq += 1;
      if (openRunLogId === null) return;
      openRunLogId = null;
      openRunLogKey = null;
      openRunLogGroup = null;
      openRunLogMeta = null;
      openRunLogSnapshot = null;
      openRunLogError = "";
      openRunLogLoading = false;
      const drawerEl = document.getElementById("run-log-drawer");
      if (drawerEl) drawerEl.innerHTML = "";
      if (shouldRender !== false) {
        renderAll(true);
      }
    }

    function openRunInReview(runKey, groupName) {
      const targetGroup = groupName || null;
      if (focusedGroup !== null && targetGroup && focusedGroup !== targetGroup) {
        focusedGroup = targetGroup;
      } else if (focusedGroup !== null && !targetGroup) {
        focusedGroup = null;
      }
      if (mode !== "review") {
        switchMode("review", targetGroup);
      } else {
        renderAll(true);
        if (targetGroup) scrollQueueToGroup(targetGroup);
      }
      if (typeof document !== "undefined" && runKey) {
        const queueEl = document.getElementById("queue");
        if (queueEl && typeof queueEl.querySelector === "function") {
          const escapedKey = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(runKey) : runKey;
          const cardTarget = queueEl.querySelector('[data-run-key="' + escapedKey + '"]') ||
            queueEl.querySelector('[data-toggle-details="' + escapedKey + '"]');
          if (cardTarget && typeof cardTarget.scrollIntoView === "function") {
            cardTarget.scrollIntoView({ behavior: "smooth", block: "center" });
          }
        }
      }
    }

    function renderRunLogDrawer() {
      const drawerEl = document.getElementById("run-log-drawer");
      if (!drawerEl) return;
      if (openRunLogId === null) {
        drawerEl.hidden = true;
        drawerEl.innerHTML = "";
        return;
      }
      drawerEl.hidden = false;
      const prevPre = typeof drawerEl.querySelector === "function"
        ? drawerEl.querySelector(".run-log-pre")
        : null;
      let shouldStickToBottom = true;
      let prevScrollTop = 0;
      if (prevPre && typeof prevPre.scrollHeight === "number" && typeof prevPre.clientHeight === "number") {
        prevScrollTop = typeof prevPre.scrollTop === "number" ? prevPre.scrollTop : 0;
        const distFromBottom = prevPre.scrollHeight - prevScrollTop - prevPre.clientHeight;
        shouldStickToBottom = distFromBottom <= 32;
      }

      const liveMatch = findRunningRunById(openRunLogId);
      const snap = openRunLogSnapshot;
      const meta = openRunLogMeta || {};
      const title = (liveMatch && liveMatch.title) || meta.title || openRunLogId;
      const isFinished = Boolean(snap && snap.running === false);
      const gateRunning = !isFinished && Boolean(
        (snap && snap.gate_running) || (liveMatch && liveMatch.gate_running) || meta.gate_running
      );
      const turns = snap && typeof snap.turns === "number"
        ? snap.turns
        : (liveMatch && typeof liveMatch.turns === "number" ? liveMatch.turns : (typeof meta.turns === "number" ? meta.turns : 0));
      const elapsedText = snap && typeof snap.elapsed_secs === "number"
        ? formatElapsedSeconds(snap.elapsed_secs)
        : formatElapsedSince((liveMatch && liveMatch.started_at) || meta.started_at);
      const lastTool = (snap && snap.last_tool) || (liveMatch && liveMatch.last_tool) || meta.last_tool || "";
      const activity = (snap && snap.activity) || (liveMatch && liveMatch.activity) || meta.activity || "";
      const groupName = openRunLogGroup || (liveMatch ? runningGroupName(liveMatch) : "");

      const pillClass = isFinished
        ? "run-log-pill run-log-pill-finished"
        : (gateRunning ? "run-log-pill run-log-pill-gate" : "run-log-pill run-log-pill-running");
      const pillLabel = isFinished ? "Finished" : (gateRunning ? "Gate running" : "Running");
      const pillState = isFinished ? "finished" : (gateRunning ? "gate" : "running");

      const metaParts = [];
      metaParts.push('<span>' + (turns === 1 ? "1 turn" : String(turns) + " turns") + '</span>');
      if (elapsedText) metaParts.push('<span>' + escapeHtml(elapsedText) + '</span>');
      if (lastTool) metaParts.push('<span data-run-log-last-tool="1">tool: ' + escapeHtml(lastTool) + '</span>');
      if (activity && activity !== lastTool) metaParts.push('<span>' + escapeHtml(activity) + '</span>');

      const filterBtnHtml = groupName
        ? '<button type="button" class="btn btn-ghost" data-run-log-filter-group="' + escapeHtml(groupName) + '">Filter group in Review</button>'
        : "";
      const finishedBannerHtml = isFinished
        ? '<div class="run-log-finished-banner" data-run-log-finished="1">' +
            '<span>Finished — View in Review</span>' +
            '<button type="button" class="btn btn-primary" data-run-log-view-review="1">View in Review</button>' +
          '</div>'
        : "";
      const errHtml = openRunLogError
        ? '<div class="card-error">' + escapeHtml(openRunLogError) + '</div>'
        : "";

      let preHtml;
      if (openRunLogLoading && !snap) {
        preHtml = '<pre id="run-log-pre" class="run-log-pre run-log-pre-empty">Loading run log...</pre>';
      } else if (snap && typeof snap.tail === "string" && snap.tail.length > 0) {
        preHtml = '<pre id="run-log-pre" class="run-log-pre">' + escapeHtml(snap.tail) + '</pre>';
      } else {
        const emptyMsg = isFinished ? "(no log output)" : "(waiting for log output...)";
        preHtml = '<pre id="run-log-pre" class="run-log-pre run-log-pre-empty">' + emptyMsg + '</pre>';
      }

      drawerEl.innerHTML =
        '<div class="run-log-head">' +
          '<div class="run-log-title-row">' +
            '<div class="run-log-ident">' +
              '<span class="run-id">' + escapeHtml(openRunLogId) + '</span>' +
              '<span class="run-log-title">' + escapeHtml(title) + '</span>' +
            '</div>' +
            '<span class="' + pillClass + '" data-run-log-status="' + pillState + '">' + pillLabel + '</span>' +
          '</div>' +
          '<div class="run-log-meta nums">' + metaParts.join('<span>·</span>') + '</div>' +
          '<div class="run-log-actions">' +
            filterBtnHtml +
            '<button type="button" class="btn btn-ghost" data-run-log-close="1" aria-label="Close run log">Close</button>' +
          '</div>' +
        '</div>' +
        '<div class="run-log-body">' +
          finishedBannerHtml +
          errHtml +
          preHtml +
        '</div>';

      const nextPre = typeof drawerEl.querySelector === "function"
        ? drawerEl.querySelector(".run-log-pre")
        : null;
      if (nextPre) {
        if (shouldStickToBottom) {
          nextPre.scrollTop = nextPre.scrollHeight;
        } else {
          nextPre.scrollTop = prevScrollTop;
        }
      }
    }

    function formatElapsedSeconds(secRaw) {
      if (typeof secRaw !== "number" || !Number.isFinite(secRaw) || secRaw < 0) return "";
      const sec = Math.floor(secRaw);
      if (sec < 60) return sec + "s";
      const mins = Math.floor(sec / 60);
      const remSec = sec % 60;
      if (mins < 60) return mins + "m" + (remSec > 0 ? " " + remSec + "s" : "");
      const hrs = Math.floor(mins / 60);
      const remMin = mins % 60;
      return hrs + "h" + (remMin > 0 ? " " + remMin + "m" : "");
    }

    function formatElapsedSince(startedAt) {
      if (typeof startedAt === "number" && Number.isFinite(startedAt) && startedAt > 0) {
        const startMs = startedAt > 1e12 ? startedAt : startedAt * 1000;
        return formatElapsedSeconds(Math.max(0, Math.floor((Date.now() - startMs) / 1000)));
      }
      if (typeof startedAt !== "string" || !startedAt) return "";
      const startMs = Date.parse(startedAt);
      if (!Number.isFinite(startMs)) return "";
      return formatElapsedSeconds(Math.max(0, Math.floor((Date.now() - startMs) / 1000)));
    }

    function renderMap(state, force) {
      if (mapTab !== "runs") return;
      const inProgress = Array.isArray(state && state.inProgress) ? state.inProgress : [];
      const undecidedArrived = Array.isArray(state && state.undecidedArrived) ? state.undecidedArrived : [];
      const counts = new Map();
      for (const g of allGroups) {
        counts.set(g, { running: 0, waiting: 0 });
      }
      for (const r of inProgress) {
        const g = runningGroupName(r);
        if (!counts.has(g)) counts.set(g, { running: 0, waiting: 0 });
        counts.get(g).running += 1;
      }
      for (const r of undecidedArrived) {
        const g = runGroupName(r);
        if (!counts.has(g)) counts.set(g, { running: 0, waiting: 0 });
        counts.get(g).waiting += 1;
      }

      const groupKeys = allGroups.slice();
      for (const g of counts.keys()) {
        if (!groupKeys.includes(g)) groupKeys.push(g);
      }

      const runningSig = inProgress.map(r =>
        (r.key || r.id || "") + ":" + (r.turns || 0) + ":" + (r.gate_running ? "1" : "0") + ":" + (r.activity || "") + ":" + (r.started_at || "") + ":" + (r.title || "")
      ).join(";");
      const sig = Array.from(counts.entries()).map(([g, c]) => g + ":" + c.running + ":" + c.waiting).join("|") + "||" + runningSig + "||" + (focusedGroup || "");
      if (!force && sig === lastMapSig) return;
      lastMapSig = sig;

      const mapEl = document.getElementById("map");
      if (inProgress.length === 0 && groupKeys.length === 0) {
        mapEl.innerHTML = '<div class="thread-empty">No active or waiting runs.</div>';
        return;
      }

      const sections = [];
      if (inProgress.length > 0) {
        const itemsHtml = inProgress.map(r => {
          const g = runningGroupName(r);
          const runKey = r.key || (g + "/" + r.id);
          const elapsed = formatElapsedSince(r.started_at);
          const turnsLabel = typeof r.turns === "number" && Number.isFinite(r.turns)
            ? (r.turns === 1 ? "1 turn" : String(r.turns) + " turns")
            : "";
          const stateLabel = r.gate_running ? "gate running" : (r.state || "running");
          const metaParts = [];
          metaParts.push('<span class="map-stat-running">' + escapeHtml(stateLabel) + '</span>');
          if (turnsLabel) metaParts.push('<span>' + escapeHtml(turnsLabel) + '</span>');
          if (elapsed) metaParts.push('<span>' + escapeHtml(elapsed) + '</span>');
          const summaryText = r.activity || r.last_tool || r.summary || "";
          const titleText = r.title || r.id;
          return '<button type="button" class="map-running-item" data-map-running-key="' + escapeHtml(runKey) + '" data-map-run-id="' + escapeHtml(r.id) + '" data-map-group="' + escapeHtml(g) + '">' +
            '<div class="map-running-top">' +
              '<span class="map-running-title-wrap">' +
                '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
                '<span class="map-running-title" title="' + escapeHtml(titleText) + '">' + escapeHtml(titleText) + '</span>' +
              '</span>' +
            '</div>' +
            '<div class="map-running-meta nums">' + metaParts.join('<span>·</span>') + '</div>' +
            (summaryText ? '<div class="map-running-activity" title="' + escapeHtml(summaryText) + '">' + escapeHtml(summaryText) + '</div>' : '') +
          '</button>';
        }).join("");
        sections.push(
          '<section class="map-running-section" aria-label="Running">' +
            '<div class="map-running-head"><span>Running</span><span class="nums">' + inProgress.length + '</span></div>' +
            itemsHtml +
          '</section>'
        );
      }

      if (groupKeys.length > 0) {
        const groupsHeading = inProgress.length > 0 ? '<div class="map-groups-head">Groups</div>' : '';
        const groupRuns = new Map();
        for (const r of inProgress) {
          const g = runningGroupName(r);
          if (!groupRuns.has(g)) groupRuns.set(g, []);
          const label = r.title && r.title !== r.id ? r.id + " — " + r.title : r.id;
          const turnPart = typeof r.turns === "number" && Number.isFinite(r.turns) && r.turns > 0
            ? " (turn " + r.turns + ")"
            : "";
          groupRuns.get(g).push(label + turnPart);
        }
        for (const r of undecidedArrived) {
          const g = runGroupName(r);
          if (!groupRuns.has(g)) groupRuns.set(g, []);
          const label = r.title && r.title !== r.id ? r.id + " — " + r.title : r.id;
          groupRuns.get(g).push(label);
        }
        const groupsHtml = groupKeys.map(g => {
          const c = counts.get(g) || { running: 0, waiting: 0 };
          const isFocused = focusedGroup === g;
          const displayName = g === IN_PROGRESS_GROUP ? "implementer runs" : g;
          const statParts = [];
          if (c.running > 0) {
            statParts.push('<span class="map-stat-running">' + c.running + ' running</span>');
          }
          if (c.waiting > 0) {
            statParts.push('<span class="map-stat-waiting">' + c.waiting + ' waiting</span>');
          }
          if (statParts.length === 0) {
            statParts.push('<span>idle</span>');
          }
          const runSummaries = groupRuns.get(g) || [];
          const runsPreview = runSummaries.length > 0
            ? '<span class="map-running-activity" title="' + escapeHtml(runSummaries.join(", ")) + '">' +
                escapeHtml(runSummaries.slice(0, 2).join(" · ") + (runSummaries.length > 2 ? " +" + (runSummaries.length - 2) + " more" : "")) +
              '</span>'
            : '';
          return '<button type="button" class="map-box' + (isFocused ? " focused" : "") + '" data-map-group="' + escapeHtml(g) + '" aria-pressed="' + (isFocused ? "true" : "false") + '">' +
            '<span class="map-box-name">' + escapeHtml(displayName) + '</span>' +
            '<span class="map-box-stats nums">' + statParts.join('') + '</span>' +
            runsPreview +
          '</button>';
        }).join("");
        sections.push(groupsHeading + groupsHtml);
      }

      mapEl.innerHTML = sections.join("");
    }

    function unitShortName(id) {
      if (id.includes("::")) {
        const parts = id.split("::");
        return parts[parts.length - 1];
      }
      if (id.includes(".")) {
        const parts = id.split(".");
        return parts[parts.length - 1];
      }
      return id;
    }

    function computeDependencyColumns(ids, edges) {
      const sortedIds = Array.from(ids).sort();
      const idSet = new Set(sortedIds);
      const deps = new Map();
      for (const id of sortedIds) {
        deps.set(id, []);
      }
      for (const e of edges) {
        if (e.from !== e.to && idSet.has(e.from) && idSet.has(e.to)) {
          deps.get(e.from).push(e.to);
        }
      }
      for (const list of deps.values()) {
        list.sort();
      }
      const visiting = new Set();
      const depth = new Map();

      function visit(id) {
        if (depth.has(id)) return depth.get(id);
        visiting.add(id);
        let maxDep = -1;
        for (const dep of deps.get(id)) {
          if (visiting.has(dep)) continue;
          const d = visit(dep);
          if (d > maxDep) maxDep = d;
        }
        visiting.delete(id);
        const col = maxDep + 1;
        depth.set(id, col);
        return col;
      }

      for (const id of sortedIds) {
        visit(id);
      }

      const cols = [];
      for (const id of sortedIds) {
        const c = depth.get(id) || 0;
        while (cols.length <= c) cols.push([]);
        cols[c].push(id);
      }
      return cols;
    }

    function addToSetMap(map, key, val) {
      if (!map.has(key)) map.set(key, new Set());
      map.get(key).add(val);
    }

    function computeOverlay(mapData, state) {
      const repoWaiting = state.undecidedArrived;

      const fileToUnit = new Map();
      for (const u of mapData.units) {
        fileToUnit.set(u.file, u);
      }
      const groupPrefixes = mapData.groups.map(g => ({
        group: g,
        prefix: g.path === "." ? "." : g.path.replace(/\/+$/, "")
      }));

      function placeFile(filePath) {
        if (fileToUnit.has(filePath)) {
          return { type: "unit", unit: fileToUnit.get(filePath) };
        }
        let best = null;
        let bestLen = -1;
        for (const gp of groupPrefixes) {
          if (gp.prefix === ".") {
            if (bestLen < 0) {
              best = gp.group;
              bestLen = 0;
            }
          } else if (filePath === gp.prefix || filePath.startsWith(gp.prefix + "/")) {
            if (gp.prefix.length > bestLen) {
              best = gp.group;
              bestLen = gp.prefix.length;
            }
          }
        }
        if (best) return { type: "group", group: best };
        return { type: "outside" };
      }

      const unitRunning = new Map();
      const unitWaiting = new Map();
      const groupRunning = new Map();
      const groupWaiting = new Map();
      const outsideFiles = new Set();

      for (const r of repoWaiting) {
        for (const f of r.changed_files) {
          const loc = placeFile(f);
          if (loc.type === "unit") {
            addToSetMap(unitWaiting, loc.unit.id, r.key);
            addToSetMap(groupWaiting, loc.unit.group, r.key);
          } else if (loc.type === "group") {
            addToSetMap(groupWaiting, loc.group.id, r.key);
          } else {
            outsideFiles.add(f);
          }
        }
      }

      const sig = repoWaiting.map(r => r.key).join(",");
      return {
        unitRunning,
        unitWaiting,
        groupRunning,
        groupWaiting,
        outsideCount: outsideFiles.size,
        sig
      };
    }

    function invalidateMapState() {
      mapLoadSeq += 1;
      mapState = null;
      lastSystemSig = "";
      lastDataSig = "";
      lastMetaSig = "";
    }

    function refreshMap() {
      invalidateMapState();
      ensureMapLoaded();
    }

    function renderMapErrorHtml(message) {
      return (
        '<div class="map-error">' +
          '<span class="map-error-text">' + escapeHtml(message) + '</span>' +
          '<button type="button" class="btn btn-ghost map-retry-btn" data-map-retry="1">Retry</button>' +
        '</div>'
      );
    }

    function ensureMapLoaded() {
      if (mapState !== null) return;
      const reqGen = surfaceSwitchGeneration;
      const reqSeq = ++mapLoadSeq;
      mapState = { status: "loading" };
      renderAll(true);
      (async () => {
        let response;
        try {
          response = await fetchWithRetry("/api/map");
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration || reqSeq !== mapLoadSeq) return;
          if (pollingStopped) {
            mapState = null;
            return;
          }
          mapState = {
            status: "error",
            error: "/api/map failed: " + (err && err.message ? err.message : String(err))
          };
          renderAll(true);
          return;
        }
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== mapLoadSeq) return;
        if (!response.ok) {
          const errMsg = await parseErrorPayload(response, "/api/map");
          if (reqGen !== surfaceSwitchGeneration || reqSeq !== mapLoadSeq) return;
          mapState = { status: "error", error: errMsg };
          renderAll(true);
          return;
        }
        let data;
        try {
          data = await response.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration || reqSeq !== mapLoadSeq) return;
          mapState = {
            status: "error",
            error: "/api/map returned invalid JSON: " + (err && err.message ? err.message : String(err))
          };
          renderAll(true);
          return;
        }
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== mapLoadSeq) return;
        if (!isPlainObject(data) || !Array.isArray(data.groups) || !Array.isArray(data.units) ||
            !Array.isArray(data.edges) || !Array.isArray(data.structures) ||
            !Array.isArray(data.unparsed) || !Array.isArray(data.unresolved)) {
          mapState = { status: "error", error: "/api/map response missing required fields" };
        } else {
          mapState = { status: "ok", data };
        }
        renderAll(true);
      })();
    }

    function renderMapChrome() {
      const readerOpen = openReportKey !== null;
      const drawerOpen = openRunLogId !== null;
      const overlayOpen = readerOpen || drawerOpen;
      const paneHead = document.querySelector(".map-pane-head");
      const tabsEl = document.getElementById("map-tabs");
      const controlsEl = document.querySelector(".map-controls");
      const metaBar = document.getElementById("map-meta-bar");
      const detailEl = document.getElementById("map-detail");
      const readerEl = document.getElementById("report-reader");
      const drawerEl = document.getElementById("run-log-drawer");

      const isMapView = mapTab === "system" || mapTab === "data";
      tabsEl.querySelectorAll("[data-map-tab]").forEach(btn => {
        const tabKey = btn.dataset && btn.dataset.mapTab !== undefined
          ? btn.dataset.mapTab
          : (typeof btn.getAttribute === "function" ? btn.getAttribute("data-map-tab") : "");
        const isActive = tabKey === "map" ? isMapView : tabKey === mapTab;
        btn.classList.toggle("active", isActive);
        btn.setAttribute("aria-selected", isActive ? "true" : "false");
      });

      const viewSwitchEl = document.getElementById("map-view-switch");
      if (viewSwitchEl) {
        viewSwitchEl.hidden = overlayOpen || !isMapView;
        if (typeof viewSwitchEl.querySelectorAll === "function") {
          viewSwitchEl.querySelectorAll("[data-map-view]").forEach(btn => {
            const viewKey = btn.dataset && btn.dataset.mapView !== undefined
              ? btn.dataset.mapView
              : (typeof btn.getAttribute === "function" ? btn.getAttribute("data-map-view") : "");
            const isActive = isMapView && viewKey === mapTab;
            btn.classList.toggle("active", isActive);
            btn.setAttribute("aria-pressed", isActive ? "true" : "false");
          });
        }
      }

      if (paneHead) paneHead.hidden = overlayOpen;
      tabsEl.hidden = overlayOpen;
      if (controlsEl) controlsEl.hidden = overlayOpen;
      readerEl.hidden = !readerOpen;
      if (drawerEl) drawerEl.hidden = !drawerOpen;

      if (overlayOpen) {
        const summaryEl = document.getElementById("summary-view");
        if (summaryEl) summaryEl.hidden = true;
        document.getElementById("map").hidden = true;
        const stripEl = document.getElementById("active-requests-strip");
        if (stripEl) stripEl.hidden = true;
        document.getElementById("map-system").hidden = true;
        document.getElementById("map-data").hidden = true;
        const changesEl = document.getElementById("map-changes");
        if (changesEl) changesEl.hidden = true;
        metaBar.hidden = true;
        detailEl.hidden = true;
      } else {
        const summaryEl = document.getElementById("summary-view");
        if (summaryEl) summaryEl.hidden = mapTab !== "summary";
        document.getElementById("map").hidden = mapTab !== "runs";
        document.getElementById("map-system").hidden = mapTab !== "system";
        document.getElementById("map-data").hidden = mapTab !== "data";
        const changesEl = document.getElementById("map-changes");
        if (changesEl) changesEl.hidden = mapTab !== "changes";
      }

      const refreshBtn = document.getElementById("map-refresh");
      if (refreshBtn) {
        const showRefresh = !overlayOpen && (mapTab === "system" || mapTab === "data" || mapTab === "changes");
        refreshBtn.hidden = !showRefresh;
        const isLoading = mapTab === "changes"
          ? Boolean(gitChangesState && gitChangesState.status === "loading")
          : Boolean(mapState && mapState.status === "loading");
        refreshBtn.disabled = isLoading;
        refreshBtn.textContent = isLoading ? "Refreshing\u2026" : "Refresh";
      }

      const wideBtn = document.getElementById("map-wide");
      wideBtn.classList.toggle("active", mapWide);
      wideBtn.setAttribute("aria-pressed", mapWide ? "true" : "false");
      wideBtn.textContent = mapWide ? "Narrow" : "Wide";
      const ws = document.querySelector(".workspace");
      if (ws) ws.classList.toggle("map-wide", overlayOpen || mapWide);
    }

    function renderMapMeta(mapData, overlay, force) {
      const barEl = document.getElementById("map-meta-bar");
      const outsideEl = document.getElementById("map-outside");
      const notesEl = document.getElementById("map-notes");

      if (mapTab === "runs" || mapTab === "changes" || mapTab === "summary" || !mapData) {
        barEl.hidden = true;
        outsideEl.hidden = true;
        notesEl.hidden = true;
        lastMetaSig = "";
        return;
      }

      const unparsedCount = mapData.unparsed.length;
      const unresolvedCount = mapData.unresolved.length;
      const sig = [overlay.outsideCount, unparsedCount, unresolvedCount, mapNotesOpen ? "1" : "0"].join("|");
      if (!force && sig === lastMetaSig) return;
      lastMetaSig = sig;

      if (overlay.outsideCount > 0) {
        outsideEl.hidden = false;
        outsideEl.textContent = overlay.outsideCount + " files outside the code";
      } else {
        outsideEl.hidden = true;
        outsideEl.textContent = "";
      }

      if (unparsedCount > 0 || unresolvedCount > 0) {
        notesEl.hidden = false;
        const parts = [];
        if (unparsedCount > 0) parts.push(unparsedCount + " files not parsed");
        if (unresolvedCount > 0) parts.push(unresolvedCount + " references not resolved");
        let listHtml = "";
        if (mapNotesOpen) {
          let sections = "";
          if (unparsedCount > 0) {
            sections += '<div><div class="map-notes-section-title">files not parsed</div><ul class="map-notes-items">' +
              mapData.unparsed.map(u =>
                '<li><span>' + escapeHtml(u.file) + '</span> <span class="map-notes-reason">— ' + escapeHtml(u.reason) + '</span></li>'
              ).join("") + '</ul></div>';
          }
          if (unresolvedCount > 0) {
            sections += '<div><div class="map-notes-section-title">references not resolved</div><ul class="map-notes-items">' +
              mapData.unresolved.map(u =>
                '<li><span>' + escapeHtml(u.file) + ':' + escapeHtml(u.line) + '</span> <span class="map-notes-reason">— ' + escapeHtml(u.reference) + '</span></li>'
              ).join("") + '</ul></div>';
          }
          listHtml = '<div class="map-notes-list">' + sections + '</div>';
        }
        notesEl.innerHTML =
          '<button type="button" class="map-notes-toggle nums" data-toggle-notes="1" aria-expanded="' + (mapNotesOpen ? "true" : "false") + '">' +
            escapeHtml(parts.join(" · ")) +
          '</button>' + listHtml;
      } else {
        notesEl.hidden = true;
        notesEl.innerHTML = "";
      }

      barEl.hidden = outsideEl.hidden && notesEl.hidden;
    }

    function normalizeMapFilePath(p) {
      if (typeof p !== "string") return "";
      let s = p.trim();
      while (s.startsWith("./")) s = s.slice(2);
      if (s.startsWith("a/") || s.startsWith("b/")) s = s.slice(2);
      return s;
    }

    function findRunsTouchingFile(filePath) {
      const target = normalizeMapFilePath(filePath);
      if (!target) return [];
      const state = computeState();
      const matches = [];
      const seenKeys = new Set();
      const inProgress = Array.isArray(state && state.inProgress) ? state.inProgress : [];
      for (const r of inProgress) {
        const files = Array.isArray(r.changed_files) ? r.changed_files : [];
        if (files.some(f => normalizeMapFilePath(f) === target)) {
          const key = r.key || r.id;
          if (!seenKeys.has(key)) {
            seenKeys.add(key);
            matches.push({
              run: r,
              isRunning: true,
              status: r.gate_running ? "gate running" : "running",
              group: runningGroupName(r),
            });
          }
        }
      }
      const waiting = Array.isArray(state && state.undecidedArrived) ? state.undecidedArrived : [];
      for (const r of waiting) {
        const files = Array.isArray(r.changed_files) ? r.changed_files : [];
        if (files.some(f => normalizeMapFilePath(f) === target)) {
          const key = r.key || r.id;
          if (!seenKeys.has(key)) {
            seenKeys.add(key);
            matches.push({
              run: r,
              isRunning: false,
              status: isHeld(r) ? "held" : "waiting",
              group: runGroupName(r),
            });
          }
        }
      }
      return matches;
    }

    function extractFileDiffFromUnifiedDiff(diffText, targetFile) {
      if (typeof diffText !== "string" || !diffText.trim()) return "";
      const normTarget = normalizeMapFilePath(targetFile);
      if (!normTarget) return diffText;
      const lines = diffText.split(/\r?\n/);
      const sections = [];
      let current = [];
      for (const line of lines) {
        if (line.startsWith("diff --git ")) {
          if (current.length > 0) sections.push(current);
          current = [line];
        } else {
          current.push(line);
        }
      }
      if (current.length > 0) sections.push(current);

      const matched = [];
      for (const sec of sections) {
        const head = sec[0] || "";
        let secMatches = false;
        if (head.startsWith("diff --git ")) {
          const parts = head.slice("diff --git ".length).split(" ");
          for (const part of parts) {
            if (normalizeMapFilePath(part) === normTarget) {
              secMatches = true;
              break;
            }
          }
        }
        if (!secMatches) {
          for (const l of sec.slice(0, 6)) {
            if (l.startsWith("--- ") || l.startsWith("+++ ")) {
              const p = l.slice(4).trim().split("\t")[0];
              if (normalizeMapFilePath(p) === normTarget) {
                secMatches = true;
                break;
              }
            }
          }
        }
        if (secMatches) {
          matched.push(sec.join("\n"));
        }
      }
      if (matched.length > 0) {
        return matched.join("\n");
      }
      return diffText;
    }

    function renderUnifiedDiffLinesHtml(diffText) {
      if (typeof diffText !== "string" || !diffText.length) {
        return '<div class="map-detail-empty">(empty diff for this file)</div>';
      }
      const lines = diffText.split(/\r?\n/);
      const html = lines.map(line => {
        let cls = "map-diff-line";
        if (line.startsWith("+++ ") || line.startsWith("--- ") || line.startsWith("diff --git ") || line.startsWith("index ")) {
          cls += " map-diff-meta";
        } else if (line.startsWith("@@")) {
          cls += " map-diff-hunk";
        } else if (line.startsWith("+")) {
          cls += " map-diff-add";
        } else if (line.startsWith("-")) {
          cls += " map-diff-del";
        }
        return '<span class="' + cls + '">' + escapeHtml(line) + '</span>';
      }).join("");
      return '<pre class="map-diff-pre">' + html + '</pre>';
    }

    function renderMapDetailChangesHtml(filePath) {
      const matches = findRunsTouchingFile(filePath);
      if (matches.length === 0) return "";
      const itemsHtml = matches.map(m => {
        const r = m.run;
        const runKey = r.key || r.id;
        const diffToggleKey = runKey + "::" + normalizeMapFilePath(filePath);
        const diffOpen = openMapDetailDiffs.has(diffToggleKey);
        const diffstat = extractRunDiffstat(r);
        let diffstatHtml = "";
        if (diffstat) {
          if (typeof diffstat.raw === "string") {
            diffstatHtml = '<span class="run-meta-diffstat nums">' + escapeHtml(diffstat.raw) + '</span>';
          } else {
            diffstatHtml =
              '<span class="run-meta-diffstat nums">' +
                '<span class="diffstat-ins">+' + escapeHtml(String(diffstat.insertions)) + '</span> ' +
                '<span class="diffstat-del">-' + escapeHtml(String(diffstat.deletions)) + '</span>' +
              '</span>';
          }
        }
        let inlineDiffHtml = "";
        if (diffOpen) {
          const diffState = runDiffs.get(runKey);
          if (!diffState || diffState.loading) {
            inlineDiffHtml = '<div class="map-change-diff"><div class="map-detail-empty">Loading diff...</div></div>';
          } else if (diffState.error) {
            inlineDiffHtml = '<div class="map-change-diff"><div class="card-error">' + escapeHtml(diffState.error) + '</div></div>';
          } else if (typeof diffState.text === "string") {
            const fileDiff = extractFileDiffFromUnifiedDiff(diffState.text, filePath);
            inlineDiffHtml = '<div class="map-change-diff">' + renderUnifiedDiffLinesHtml(fileDiff) + '</div>';
          }
        }
        const viewDiffBtnHtml = !m.isRunning
          ? '<button type="button" class="btn btn-ghost" data-map-change-diff-run-key="' + escapeHtml(runKey) + '" data-map-change-diff-run-id="' + escapeHtml(r.id) + '" data-map-change-diff-file="' + escapeHtml(filePath) + '" aria-expanded="' + (diffOpen ? "true" : "false") + '">' + (diffOpen ? "Hide diff" : "View diff") + '</button>'
          : '<button type="button" class="btn btn-ghost" data-map-change-open-log-id="' + escapeHtml(r.id) + '" data-map-change-open-log-key="' + escapeHtml(runKey) + '" data-map-change-open-log-group="' + escapeHtml(m.group) + '">View live log</button>';
        const openReviewBtnHtml = '<button type="button" class="btn btn-ghost" data-map-change-open-review-key="' + escapeHtml(runKey) + '" data-map-change-open-review-group="' + escapeHtml(m.group) + '">Open in Review</button>';
        return '<div class="map-change-item" data-map-change-run="' + escapeHtml(r.id) + '">' +
          '<div class="map-change-head">' +
            '<div class="map-change-ident">' +
              '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
              '<span class="map-change-title">' + escapeHtml(r.title || r.id) + '</span>' +
              '<span class="map-change-status' + (m.isRunning ? " is-running" : "") + '">' + escapeHtml(m.status) + '</span>' +
              diffstatHtml +
            '</div>' +
            '<div class="map-change-actions">' +
              viewDiffBtnHtml +
              openReviewBtnHtml +
            '</div>' +
          '</div>' +
          inlineDiffHtml +
        '</div>';
      }).join("");
      return '<div class="map-detail-section map-detail-changes" data-map-changes-section="1">' +
        '<div class="details-label">CHANGES (' + matches.length + ')</div>' +
        itemsHtml +
      '</div>';
    }

    function renderMapDetail(mapData) {
      const detailEl = document.getElementById("map-detail");
      if (mapTab === "runs" || !mapData) {
        detailEl.hidden = true;
        detailEl.innerHTML = "";
        return;
      }

      if (mapTab === "system") {
        const activeUnit = selectedMapUnit;
        if (!activeUnit) {
          detailEl.hidden = true;
          detailEl.innerHTML = "";
          return;
        }
        const unit = mapData.units.find(u => u.id === activeUnit);
        if (!unit) {
          detailEl.hidden = true;
          detailEl.innerHTML = "";
          return;
        }
        const dependsOn = mapData.edges
          .filter(e => e.level === "unit" && e.from === activeUnit)
          .map(e => e.to);
        const dependedBy = mapData.edges
          .filter(e => e.level === "unit" && e.to === activeUnit)
          .map(e => e.from);
        const definedStructs = mapData.structures.filter(s => s.unit === activeUnit);

        const changesHtml = renderMapDetailChangesHtml(unit.file);
        const depsHtml = dependsOn.length > 0
          ? '<ul class="map-detail-list">' + dependsOn.map(id => '<li>' + escapeHtml(id) + '</li>').join("") + '</ul>'
          : '<div class="map-detail-empty">None</div>';
        const revDepsHtml = dependedBy.length > 0
          ? '<ul class="map-detail-list">' + dependedBy.map(id => '<li>' + escapeHtml(id) + '</li>').join("") + '</ul>'
          : '<div class="map-detail-empty">None</div>';
        const structsHtml = definedStructs.length > 0
          ? '<ul class="map-detail-list">' + definedStructs.map(s =>
              '<li>' + escapeHtml(s.name) + ' <span class="map-detail-type">(' + escapeHtml(s.kind) + ')</span></li>'
            ).join("") + '</ul>'
          : '<div class="map-detail-empty">None</div>';

        detailEl.hidden = false;
        detailEl.innerHTML =
          '<div class="map-detail-head">' +
            '<div>' +
              '<div class="map-detail-id">' + escapeHtml(unit.id) + '</div>' +
              '<div class="map-detail-file">' + escapeHtml(unit.file) + '</div>' +
            '</div>' +
            '<button type="button" class="btn btn-ghost" data-close-detail="1" aria-label="Close detail">×</button>' +
          '</div>' +
          changesHtml +
          '<div class="map-detail-section"><div class="details-label">depends on (' + dependsOn.length + ')</div>' + depsHtml + '</div>' +
          '<div class="map-detail-section"><div class="details-label">depended on by (' + dependedBy.length + ')</div>' + revDepsHtml + '</div>' +
          '<div class="map-detail-section"><div class="details-label">structures (' + definedStructs.length + ')</div>' + structsHtml + '</div>';
        return;
      }

      if (mapTab === "data") {
        if (!selectedMapStructure) {
          detailEl.hidden = true;
          detailEl.innerHTML = "";
          return;
        }
        const s = mapData.structures.find(x => x.id === selectedMapStructure);
        if (!s) {
          detailEl.hidden = true;
          detailEl.innerHTML = "";
          return;
        }
        const changesHtml = renderMapDetailChangesHtml(s.file);
        const fieldsHtml = s.fields.length > 0
          ? '<ul class="map-detail-list">' + s.fields.map(f =>
              '<li>' + escapeHtml(f.name) + (f.type ? ': <span class="map-detail-type">' + escapeHtml(f.type) + '</span>' : "") + '</li>'
            ).join("") + '</ul>'
          : '<div class="map-detail-empty">None</div>';
        const refsHtml = s.referenced_by.length > 0
          ? '<ul class="map-detail-list">' + s.referenced_by.map(u => '<li>' + escapeHtml(u) + '</li>').join("") + '</ul>'
          : '<div class="map-detail-empty">None</div>';

        detailEl.hidden = false;
        detailEl.innerHTML =
          '<div class="map-detail-head">' +
            '<div>' +
              '<div class="map-detail-id">' + escapeHtml(s.id) + '</div>' +
              '<div class="map-detail-file">' + escapeHtml(s.file + ":" + s.line) + ' · ' + escapeHtml(s.kind) + '</div>' +
            '</div>' +
            '<button type="button" class="btn btn-ghost" data-close-detail="1" aria-label="Close detail">×</button>' +
          '</div>' +
          changesHtml +
          '<div class="map-detail-section"><div class="details-label">fields (' + s.fields.length + ')</div>' + fieldsHtml + '</div>' +
          '<div class="map-detail-section"><div class="details-label">referenced_by (' + s.referenced_by.length + ')</div>' + refsHtml + '</div>';
      }
    }

    function applySystemHighlight() {
      const entry = mapState;
      const mapData = entry && entry.status === "ok" ? entry.data : null;
      const sysEl = document.getElementById("map-system");
      const activeUnit = selectedMapUnit;

      const connectedNodes = new Set();
      if (activeUnit) {
        connectedNodes.add("unit:" + activeUnit);
      }

      const paths = sysEl.querySelectorAll(".sys-edge");
      paths.forEach(p => {
        const idx = Number(p.dataset.edgeIdx);
        const edgeMeta = renderedSysEdges[idx];
        if (!activeUnit || !edgeMeta) {
          p.classList.remove("edge-strong", "edge-dim");
          p.setAttribute("marker-end", "url(#sys-arrow-faint)");
          return;
        }
        if (edgeMeta.units.has(activeUnit)) {
          p.classList.add("edge-strong");
          p.classList.remove("edge-dim");
          p.setAttribute("marker-end", "url(#sys-arrow-strong)");
          connectedNodes.add(edgeMeta.fromNode);
          connectedNodes.add(edgeMeta.toNode);
        } else {
          p.classList.add("edge-dim");
          p.classList.remove("edge-strong");
          p.setAttribute("marker-end", "url(#sys-arrow-faint)");
        }
      });

      const nodeEls = sysEl.querySelectorAll("[data-node-id]");
      nodeEls.forEach(el => {
        const nid = el.dataset.nodeId;
        if (!activeUnit) {
          el.classList.remove("node-active", "node-related", "node-dim");
          return;
        }
        el.classList.toggle("node-active", nid === "unit:" + activeUnit);
        el.classList.toggle("node-related", nid !== "unit:" + activeUnit && connectedNodes.has(nid));
        el.classList.toggle("node-dim", !connectedNodes.has(nid));
      });

      renderMapDetail(mapData);
    }

    function buildEdgePath(a, b) {
      const ax = a.x + a.w / 2;
      const ay = a.y + a.h / 2;
      const bx = b.x + b.w / 2;
      const by = b.y + b.h / 2;
      const dx = bx - ax;
      const dy = by - ay;

      if (Math.abs(dx) >= Math.abs(dy)) {
        const x1 = dx < 0 ? a.x : a.x + a.w;
        const y1 = ay;
        const x2 = dx < 0 ? b.x + b.w : b.x;
        const y2 = by;
        const span = Math.max(24, Math.abs(x2 - x1) * 0.45);
        const cx1 = dx < 0 ? x1 - span : x1 + span;
        const cx2 = dx < 0 ? x2 + span : x2 - span;
        return "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
          " C " + cx1.toFixed(1) + " " + y1.toFixed(1) + ", " +
          cx2.toFixed(1) + " " + y2.toFixed(1) + ", " +
          x2.toFixed(1) + " " + y2.toFixed(1);
      }

      if (Math.abs(dx) < 20) {
        const x1 = a.x + a.w;
        const y1 = ay;
        const x2 = b.x + b.w;
        const y2 = by;
        const bow = Math.min(34, 14 + Math.abs(dy) * 0.08);
        const cx = Math.max(x1, x2) + bow;
        return "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
          " C " + cx.toFixed(1) + " " + y1.toFixed(1) + ", " +
          cx.toFixed(1) + " " + y2.toFixed(1) + ", " +
          x2.toFixed(1) + " " + y2.toFixed(1);
      }

      const x1 = ax;
      const y1 = dy < 0 ? a.y : a.y + a.h;
      const x2 = bx;
      const y2 = dy < 0 ? b.y + b.h : b.y;
      const span = Math.max(20, Math.abs(y2 - y1) * 0.45);
      const cy1 = dy < 0 ? y1 - span : y1 + span;
      const cy2 = dy < 0 ? y2 + span : y2 - span;
      return "M " + x1.toFixed(1) + " " + y1.toFixed(1) +
        " C " + x1.toFixed(1) + " " + cy1.toFixed(1) + ", " +
        x2.toFixed(1) + " " + cy2.toFixed(1) + ", " +
        x2.toFixed(1) + " " + y2.toFixed(1);
    }

    function drawSystemEdges(mapData) {
      const sysEl = document.getElementById("map-system");
      const canvas = sysEl.querySelector(".sys-canvas");
      const svg = sysEl.querySelector(".sys-svg");
      if (!canvas || !svg || !mapData) return;

      const canvasRect = canvas.getBoundingClientRect();
      const width = Math.max(1, canvas.scrollWidth);
      const height = Math.max(1, canvas.scrollHeight);
      svg.setAttribute("width", String(width));
      svg.setAttribute("height", String(height));
      svg.setAttribute("viewBox", "0 0 " + width + " " + height);

      const rects = new Map();
      canvas.querySelectorAll("[data-node-id]").forEach(el => {
        const r = el.getBoundingClientRect();
        rects.set(el.dataset.nodeId, {
          x: r.left - canvasRect.left,
          y: r.top - canvasRect.top,
          w: r.width,
          h: r.height
        });
      });

      const edgeMap = new Map();
      function addEdge(fromNode, toNode, unitIds) {
        if (!rects.has(fromNode) || !rects.has(toNode) || fromNode === toNode) return;
        const key = fromNode + "->" + toNode;
        if (!edgeMap.has(key)) {
          edgeMap.set(key, { fromNode, toNode, units: new Set() });
        }
        const item = edgeMap.get(key);
        for (const u of unitIds) {
          item.units.add(u);
        }
      }

      if (openMapGroup === null) {
        for (const e of mapData.edges) {
          if (e.level === "group") {
            addEdge("group:" + e.from, "group:" + e.to, []);
          }
        }
      } else {
        const unitToGroup = new Map();
        for (const u of mapData.units) {
          unitToGroup.set(u.id, u.group);
        }
        for (const e of mapData.edges) {
          if (e.level === "group" && e.from !== openMapGroup && e.to !== openMapGroup) {
            addEdge("group:" + e.from, "group:" + e.to, []);
          } else if (e.level === "unit") {
            const fg = unitToGroup.get(e.from);
            const tg = unitToGroup.get(e.to);
            if (fg === openMapGroup && tg === openMapGroup) {
              addEdge("unit:" + e.from, "unit:" + e.to, [e.from, e.to]);
            } else if (fg === openMapGroup && tg && tg !== openMapGroup) {
              addEdge("unit:" + e.from, "group:" + tg, [e.from]);
            } else if (tg === openMapGroup && fg && fg !== openMapGroup) {
              addEdge("group:" + fg, "unit:" + e.to, [e.to]);
            }
          }
        }
      }

      renderedSysEdges = Array.from(edgeMap.values());
      const defs =
        '<defs>' +
          '<marker id="sys-arrow-faint" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto-start-reverse">' +
            '<path d="M 0 1 L 7 4 L 0 7 z" class="sys-arrow-faint"></path>' +
          '</marker>' +
          '<marker id="sys-arrow-strong" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6" orient="auto-start-reverse">' +
            '<path d="M 0 1 L 7 4 L 0 7 z" class="sys-arrow-strong"></path>' +
          '</marker>' +
        '</defs>';

      const pathsHtml = renderedSysEdges.map((edge, idx) => {
        const d = buildEdgePath(rects.get(edge.fromNode), rects.get(edge.toNode));
        return '<path class="sys-edge" data-edge-idx="' + idx + '" d="' + d + '" marker-end="url(#sys-arrow-faint)"></path>';
      }).join("");

      svg.innerHTML = defs + pathsHtml;
      applySystemHighlight();
    }

    function renderSystemTab(state, force) {
      if (mapTab !== "system") return;
      const sysEl = document.getElementById("map-system");

      const entry = mapState;
      if (!entry) {
        ensureMapLoaded();
        return;
      }
      if (entry.status === "loading") {
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        sysEl.innerHTML = '<div class="map-loading">reading the code</div>';
        lastSystemSig = "loading";
        return;
      }
      if (entry.status === "error") {
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        sysEl.innerHTML = renderMapErrorHtml(entry.error);
        lastSystemSig = "error:" + entry.error;
        return;
      }

      const mapData = entry.data;
      const overlay = computeOverlay(mapData, state);
      renderMapMeta(mapData, overlay, force);
      renderMapDetail(mapData);

      const sig = [openMapGroup || "", focusedGroup || "", overlay.sig].join("||");
      if (!force && sig === lastSystemSig) {
        return;
      }
      lastSystemSig = sig;

      if (mapData.groups.length === 0) {
        sysEl.innerHTML = '<div class="map-loading">No groups found.</div>';
        return;
      }

      const unitsByGroup = new Map();
      for (const g of mapData.groups) {
        unitsByGroup.set(g.id, []);
      }
      for (const u of mapData.units) {
        if (!unitsByGroup.has(u.group)) unitsByGroup.set(u.group, []);
        unitsByGroup.get(u.group).push(u);
      }

      const groupById = new Map();
      for (const g of mapData.groups) {
        groupById.set(g.id, g);
      }
      const groupEdges = mapData.edges.filter(e => e.level === "group");
      const groupCols = computeDependencyColumns(mapData.groups.map(g => g.id), groupEdges);
      const unitById = new Map();
      for (const u of mapData.units) {
        unitById.set(u.id, u);
      }

      function renderGroupHtml(g) {
        const gUnits = unitsByGroup.get(g.id) || [];
        const isOpen = openMapGroup === g.id;
        const isFocused = focusedGroup !== null && focusedGroup === g.path && allGroups.includes(g.path);
        const gRun = (overlay.groupRunning.get(g.id) || { size: 0 }).size;
        const gWait = (overlay.groupWaiting.get(g.id) || { size: 0 }).size;

        const classes = ["sys-group", isOpen ? "open" : "collapsed"];
        if (isFocused) classes.push("focused");
        if (gRun > 0) classes.push("has-running");
        if (gWait > 0) classes.push("has-waiting");

        const statsParts = [
          '<span>' + gUnits.length + (gUnits.length === 1 ? " unit" : " units") + '</span>'
        ];
        if (gRun > 0) {
          statsParts.push('<span class="map-stat-running">' + gRun + ' in progress</span>');
        }
        if (gWait > 0) {
          statsParts.push('<span class="map-stat-waiting">' + gWait + ' waiting</span>');
        }

        let bodyHtml = "";
        if (isOpen) {
          if (gUnits.length === 0) {
            bodyHtml = '<div class="sys-empty-units">No units in this group.</div>';
          } else {
            const groupUnitIds = gUnits.map(u => u.id);
            const groupUnitSet = new Set(groupUnitIds);
            const internalEdges = mapData.edges.filter(
              e => e.level === "unit" && groupUnitSet.has(e.from) && groupUnitSet.has(e.to)
            );
            const unitCols = computeDependencyColumns(groupUnitIds, internalEdges);
            bodyHtml = '<div class="sys-units-cols">' + unitCols.map(col =>
              '<div class="sys-unit-col">' + col.map(uid => {
                const u = unitById.get(uid);
                const uRun = (overlay.unitRunning.get(uid) || { size: 0 }).size;
                const uWait = (overlay.unitWaiting.get(uid) || { size: 0 }).size;
                const uClasses = ["sys-unit"];
                if (uRun > 0) uClasses.push("has-running");
                if (uWait > 0) uClasses.push("has-waiting");
                let uOverlayHtml = "";
                if (uRun > 0 || uWait > 0) {
                  uOverlayHtml = '<span class="sys-unit-overlay nums">' +
                    (uRun > 0 ? '<span class="map-stat-running">' + uRun + ' in progress</span>' : "") +
                    (uWait > 0 ? '<span class="map-stat-waiting">' + uWait + ' waiting</span>' : "") +
                  '</span>';
                }
                return '<button type="button" class="' + uClasses.join(" ") + '" data-unit-id="' + escapeHtml(u.id) + '" data-node-id="unit:' + escapeHtml(u.id) + '" title="' + escapeHtml(u.id) + '">' +
                  '<span class="sys-unit-label">' + escapeHtml(unitShortName(u.id)) + '</span>' +
                  uOverlayHtml +
                '</button>';
              }).join("") + '</div>'
            ).join("") + '</div>';
          }
        }

        const nodeAttr = isOpen ? "" : ' data-node-id="group:' + escapeHtml(g.id) + '"';
        return '<div class="' + classes.join(" ") + '"' + nodeAttr + '>' +
          '<button type="button" class="sys-group-head" data-sys-group="' + escapeHtml(g.id) + '" aria-expanded="' + (isOpen ? "true" : "false") + '">' +
            '<span class="sys-group-top">' +
              '<span class="sys-group-id">' + escapeHtml(g.id).replace(/\./g, ".<wbr>") + '</span>' +
              '<span class="sys-group-kind">' + escapeHtml(g.kind) + '</span>' +
            '</span>' +
            '<span class="sys-group-meta nums">' + statsParts.join("") + '</span>' +
          '</button>' +
          bodyHtml +
        '</div>';
      }

      let groupsMarkup = "";
      if (groupCols.length > 1) {
        groupsMarkup = '<div class="sys-groups-cols">' + groupCols.map(col =>
          '<div class="sys-group-col">' + col.map(gid => renderGroupHtml(groupById.get(gid))).join("") + '</div>'
        ).join("") + '</div>';
      } else {
        groupsMarkup = '<div class="sys-groups-grid">' + mapData.groups.map(renderGroupHtml).join("") + '</div>';
      }

      sysEl.innerHTML =
        '<div class="sys-canvas">' +
          '<svg class="sys-svg" aria-hidden="true"></svg>' +
          groupsMarkup +
        '</div>';

      drawSystemEdges(mapData);
      requestAnimationFrame(() => drawSystemEdges(mapData));
    }

    function renderDataTab(state, force) {
      if (mapTab !== "data") return;
      const headEl = document.getElementById("map-data-head");
      const bodyEl = document.getElementById("map-data-body");

      const entry = mapState;
      if (!entry) {
        ensureMapLoaded();
        return;
      }
      if (entry.status === "loading") {
        headEl.hidden = true;
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        bodyEl.innerHTML = '<div class="map-loading">reading the code</div>';
        lastDataSig = "loading";
        return;
      }
      if (entry.status === "error") {
        headEl.hidden = true;
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        bodyEl.innerHTML = renderMapErrorHtml(entry.error);
        lastDataSig = "error:" + entry.error;
        return;
      }

      headEl.hidden = false;
      const mapData = entry.data;
      const overlay = computeOverlay(mapData, state);
      renderMapMeta(mapData, overlay, force);
      renderMapDetail(mapData);

      const sig = [showAllStructures ? "1" : "0", selectedMapStructure || "", overlay.sig].join("||");
      if (!force && sig === lastDataSig) return;
      lastDataSig = sig;

      const shown = showAllStructures
        ? mapData.structures
        : mapData.structures.filter(s => s.serialisable);

      if (shown.length === 0) {
        bodyEl.innerHTML = '<div class="map-loading">' +
          (mapData.structures.length > 0 && !showAllStructures
            ? "No serialisable structures in this repository."
            : "No structures in this repository.") +
        '</div>';
        return;
      }

      const byUnit = new Map();
      for (const s of shown) {
        if (!byUnit.has(s.unit)) byUnit.set(s.unit, []);
        byUnit.get(s.unit).push(s);
      }

      const groupsHtml = Array.from(byUnit.entries()).map(([unitId, structs]) => {
        const uRun = (overlay.unitRunning.get(unitId) || { size: 0 }).size;
        const uWait = (overlay.unitWaiting.get(unitId) || { size: 0 }).size;
        const unitStats = [];
        if (uRun > 0) unitStats.push('<span class="map-stat-running">' + uRun + ' in progress</span>');
        if (uWait > 0) unitStats.push('<span class="map-stat-waiting">' + uWait + ' waiting</span>');
        const unitStatsHtml = unitStats.length > 0
          ? '<span class="sys-unit-overlay nums">' + unitStats.join("") + '</span>'
          : "";

        const rowsHtml = structs.map(s => {
          const isSelected = selectedMapStructure === s.id;
          const refCount = s.referenced_by.length;
          return '<button type="button" class="data-struct-row' + (isSelected ? " selected" : "") + '" data-struct-id="' + escapeHtml(s.id) + '">' +
            '<span class="data-struct-main">' +
              '<span class="data-struct-name">' + escapeHtml(s.name) + '</span>' +
              '<span class="data-struct-kind">' + escapeHtml(s.kind) + '</span>' +
            '</span>' +
            '<span class="data-struct-refs nums">' + refCount + (refCount === 1 ? " ref" : " refs") + '</span>' +
          '</button>';
        }).join("");

        return '<section class="data-unit-group">' +
          '<div class="data-unit-head"><span>' + escapeHtml(unitId) + '</span>' + unitStatsHtml + '</div>' +
          '<div class="data-unit-list">' + rowsHtml + '</div>' +
        '</section>';
      }).join("");

      bodyEl.innerHTML = groupsHtml;
    }

    function updateChangesTabBadge() {
      if (typeof document === "undefined") return;
      const tabBtn = document.getElementById("tab-changes");
      if (!tabBtn) return;
      const count = typeof gitChangesCount === "number" && gitChangesCount > 0 ? gitChangesCount : 0;
      tabBtn.textContent = count > 0 ? "Changes (" + count + ")" : "Changes";
    }

    function clearGitChangesCommitNoticeTimer() {
      if (gitChangesCommitNoticeTimer !== null) {
        clearTimeout(gitChangesCommitNoticeTimer);
        gitChangesCommitNoticeTimer = null;
      }
    }

    function clearPendingGitDiscardConfirm(shouldRender) {
      if (gitChangesDiscardConfirmPath === null) return;
      gitChangesDiscardConfirmPath = null;
      if (shouldRender && mapTab === "changes") {
        renderChangesTab();
      }
    }

    function invalidateGitChangesState() {
      gitChangesLoadSeq += 1;
      gitChangesLoadGeneration = null;
      gitChangesRefreshPromise = null;
      gitChangesRefreshGeneration = null;
      gitChangesState = null;
      gitChangesCount = null;
      gitChangesExpandedPaths.clear();
      gitChangesDiffs.clear();
      gitChangesDiscardConfirmPath = null;
      gitChangesMutationInFlight = false;
      gitChangesCommitInFlight = false;
      gitChangesCommitMessage = "";
      gitChangesActionError = "";
      gitChangesCommitNotice = "";
      clearGitChangesCommitNoticeTimer();
      updateChangesTabBadge();
    }

    function getStagedChangesCount() {
      if (!gitChangesState || gitChangesState.status !== "ok" || !gitChangesState.data || !Array.isArray(gitChangesState.data.files)) {
        return 0;
      }
      let count = 0;
      for (const file of gitChangesState.data.files) {
        if (isPlainObject(file) && typeof file.path === "string" && file.staged === true) {
          count += 1;
        }
      }
      return count;
    }

    function canSubmitGitCommit() {
      return (
        getStagedChangesCount() > 0 &&
        typeof gitChangesCommitMessage === "string" &&
        gitChangesCommitMessage.trim().length > 0 &&
        !gitChangesCommitInFlight &&
        !gitChangesMutationInFlight
      );
    }

    function updateChangesCommitButtonState() {
      if (typeof document === "undefined") return;
      const changesEl = document.getElementById("map-changes");
      if (!changesEl) return;
      const btn = typeof changesEl.querySelector === "function"
        ? changesEl.querySelector("[data-change-commit]")
        : null;
      const commitBtn = btn || document.getElementById("changes-commit-btn");
      if (commitBtn) {
        commitBtn.disabled = !canSubmitGitCommit();
      }
    }

    async function refreshSessionAfterGitMutation() {
      if (pollingStopped || typeof fetch !== "function") return;
      const reqGen = surfaceSwitchGeneration;
      let res;
      try {
        res = await authFetch(apiUrl("/api/session"));
      } catch (_) {
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || pollingStopped || !res || !res.ok) return;
      let data;
      try {
        data = await res.json();
      } catch (_) {
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || pollingStopped || !isPlainObject(data)) return;
      if (typeof validateSession === "function" && !validateSession(data, "/api/session") && typeof applySessionState === "function") {
        applySessionState(data, false);
      } else if (typeof renderSurfaceBranch === "function" && hasOwn(data, "git_branch")) {
        renderSurfaceBranch(data.git_branch, data.git_dirty === true);
      }
    }

    async function postGitIndexAction(endpoint, payload, options) {
      if (typeof fetch !== "function") return false;
      if (gitChangesMutationInFlight || gitChangesCommitInFlight) return false;
      const reqGen = surfaceSwitchGeneration;
      const opts = isPlainObject(options) ? options : {};
      gitChangesMutationInFlight = true;
      gitChangesActionError = "";
      gitChangesDiscardConfirmPath = null;
      gitChangesCommitNotice = "";
      clearGitChangesCommitNoticeTimer();
      renderChangesTab();
      const route = apiUrl(endpoint);
      let res;
      try {
        res = await fetchWithRetry(route, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return false;
        gitChangesMutationInFlight = false;
        gitChangesActionError = endpoint + " failed: " + (err && err.message ? err.message : String(err));
        renderChangesTab();
        return false;
      }
      if (reqGen !== surfaceSwitchGeneration) return false;
      if (!res || !res.ok) {
        const errMsg = res && res.status === 403
          ? "Missing or invalid surface token."
          : (res ? await parseErrorPayload(res, endpoint) : endpoint + " failed");
        if (reqGen !== surfaceSwitchGeneration) return false;
        gitChangesMutationInFlight = false;
        gitChangesActionError = errMsg;
        renderChangesTab();
        return false;
      }
      gitChangesMutationInFlight = false;
      gitChangesActionError = "";
      const refreshes = [fetchGitChanges({ silent: true })];
      if (opts.refreshSession) {
        refreshes.push(refreshSessionAfterGitMutation());
      }
      await Promise.all(refreshes);
      return true;
    }

    function postGitStage(payload) {
      return postGitIndexAction("/api/git/stage", payload, { refreshSession: false });
    }

    function postGitUnstage(payload) {
      return postGitIndexAction("/api/git/unstage", payload, { refreshSession: false });
    }

    function postGitDiscard(path) {
      if (typeof path !== "string" || !path) return Promise.resolve(false);
      return postGitIndexAction("/api/git/discard", { path }, { refreshSession: true });
    }

    async function postGitCommit() {
      if (typeof fetch !== "function") return false;
      if (!canSubmitGitCommit()) return false;
      const reqGen = surfaceSwitchGeneration;
      const message = gitChangesCommitMessage.trim();
      gitChangesCommitInFlight = true;
      gitChangesActionError = "";
      gitChangesCommitNotice = "";
      gitChangesDiscardConfirmPath = null;
      clearGitChangesCommitNoticeTimer();
      renderChangesTab();
      const route = apiUrl("/api/git/commit");
      let res;
      try {
        res = await fetchWithRetry(route, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ message }),
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return false;
        gitChangesCommitInFlight = false;
        gitChangesActionError = "/api/git/commit failed: " + (err && err.message ? err.message : String(err));
        renderChangesTab();
        return false;
      }
      if (reqGen !== surfaceSwitchGeneration) return false;
      if (!res || !res.ok) {
        const errMsg = res && res.status === 403
          ? "Missing or invalid surface token."
          : (res ? await parseErrorPayload(res, "/api/git/commit") : "/api/git/commit failed");
        if (reqGen !== surfaceSwitchGeneration) return false;
        gitChangesCommitInFlight = false;
        gitChangesActionError = errMsg;
        renderChangesTab();
        return false;
      }
      let data = null;
      if (typeof res.json === "function") {
        try {
          data = await res.json();
        } catch (_) {
          data = null;
        }
      }
      if (reqGen !== surfaceSwitchGeneration) return false;
      const rawSha = isPlainObject(data) && typeof data.sha === "string" ? data.sha.trim() : "";
      const displaySha = rawSha.length > 12 ? rawSha.slice(0, 7) : rawSha;
      gitChangesCommitInFlight = false;
      gitChangesCommitMessage = "";
      gitChangesActionError = "";
      gitChangesCommitNotice = displaySha ? "Committed " + displaySha : "Committed";
      clearGitChangesCommitNoticeTimer();
      if (typeof setTimeout === "function") {
        const timer = setTimeout(() => {
          gitChangesCommitNoticeTimer = null;
          if (reqGen !== surfaceSwitchGeneration) return;
          if (gitChangesCommitNotice) {
            gitChangesCommitNotice = "";
            if (mapTab === "changes") {
              renderChangesTab();
            }
          }
        }, 6000);
        if (timer && typeof timer.unref === "function") {
          timer.unref();
        }
        gitChangesCommitNoticeTimer = timer;
      }
      renderChangesTab();
      await Promise.all([
        fetchGitChanges({ silent: true, preserveNotice: true }),
        refreshSessionAfterGitMutation(),
      ]);
      return true;
    }

    function changesStatusClass(status) {
      if (status === "M") return "changes-status-m";
      if (status === "A") return "changes-status-a";
      if (status === "D") return "changes-status-d";
      if (status === "R") return "changes-status-r";
      return "changes-status-u";
    }

    async function fetchGitFileDiff(path) {
      if (typeof path !== "string" || !path || typeof fetch !== "function") return;
      const reqGen = surfaceSwitchGeneration;
      const reqSeq = gitChangesLoadSeq;
      gitChangesDiffs.set(path, { loading: true, diff: "", truncated: false, error: null });
      renderChangesTab();
      const route = apiUrl("/api/git/diff?path=" + encodeURIComponent(path));
      let res;
      try {
        res = await fetchWithRetry(route);
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        gitChangesDiffs.set(path, {
          loading: false,
          diff: "",
          truncated: false,
          error: "/api/git/diff failed: " + (err && err.message ? err.message : String(err)),
        });
        renderChangesTab();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
      if (!res || !res.ok) {
        const errMsg = res ? await parseErrorPayload(res, "/api/git/diff") : "/api/git/diff failed";
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        gitChangesDiffs.set(path, { loading: false, diff: "", truncated: false, error: errMsg });
        renderChangesTab();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        gitChangesDiffs.set(path, {
          loading: false,
          diff: "",
          truncated: false,
          error: "/api/git/diff returned invalid JSON: " + (err && err.message ? err.message : String(err)),
        });
        renderChangesTab();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
      if (!isPlainObject(data) || typeof data.diff !== "string") {
        gitChangesDiffs.set(path, {
          loading: false,
          diff: "",
          truncated: false,
          error: "/api/git/diff response missing diff field",
        });
        renderChangesTab();
        return;
      }
      gitChangesDiffs.set(path, {
        loading: false,
        diff: data.diff,
        truncated: Boolean(data.truncated),
        error: null,
      });
      renderChangesTab();
    }

    function toggleGitChangeFile(path) {
      if (typeof path !== "string" || !path) return;
      if (gitChangesExpandedPaths.has(path)) {
        gitChangesExpandedPaths.delete(path);
        renderChangesTab();
        return;
      }
      gitChangesExpandedPaths.add(path);
      const existing = gitChangesDiffs.get(path);
      if (!existing || existing.error) {
        fetchGitFileDiff(path);
      } else {
        renderChangesTab();
      }
    }

    function refreshGitChangesCount() {
      if (pollingStopped || typeof fetch !== "function") {
        return Promise.resolve();
      }
      const reqGen = surfaceSwitchGeneration;
      if (gitChangesRefreshPromise && gitChangesRefreshGeneration === reqGen) {
        return gitChangesRefreshPromise;
      }
      if (gitChangesState && gitChangesState.status === "loading" && gitChangesLoadGeneration === reqGen) {
        return Promise.resolve();
      }
      const reqSeq = ++gitChangesLoadSeq;
      gitChangesRefreshGeneration = reqGen;
      let promise = null;
      promise = (async () => {
        let res;
        try {
          res = await authFetch(apiUrl("/api/git/changes"));
        } catch (_) {
          return;
        }
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq || pollingStopped) {
          return;
        }
        if (!res || !res.ok) {
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (_) {
          return;
        }
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq || pollingStopped) {
          return;
        }
        if (!isPlainObject(data) || typeof data.is_git !== "boolean" || !Array.isArray(data.files)) {
          return;
        }
        gitChangesState = { status: "ok", data };
        gitChangesCount = data.is_git ? data.files.length : 0;
        gitChangesDiscardConfirmPath = null;
        const validPaths = new Set(data.files.map(f => isPlainObject(f) && typeof f.path === "string" ? f.path : ""));
        for (const p of Array.from(gitChangesExpandedPaths)) {
          if (!validPaths.has(p)) {
            gitChangesExpandedPaths.delete(p);
          }
        }
        updateChangesTabBadge();
        if (mapTab === "changes") {
          gitChangesDiffs.clear();
          renderMapChrome();
          renderChangesTab();
          for (const p of Array.from(gitChangesExpandedPaths)) {
            fetchGitFileDiff(p);
          }
        } else if (mapTab === "summary") {
          renderSummaryTab();
        }
      })().finally(() => {
        if (gitChangesRefreshPromise === promise) {
          gitChangesRefreshPromise = null;
          gitChangesRefreshGeneration = null;
        }
      });
      gitChangesRefreshPromise = promise;
      return promise;
    }

    async function fetchGitChanges(options) {
      if (typeof fetch !== "function") return;
      const opts = isPlainObject(options) ? options : {};
      const silent = Boolean(opts.silent && gitChangesState && gitChangesState.status === "ok");
      const reqGen = surfaceSwitchGeneration;
      const reqSeq = ++gitChangesLoadSeq;
      gitChangesLoadGeneration = reqGen;
      gitChangesDiscardConfirmPath = null;
      if (!opts.preserveNotice) {
        gitChangesCommitNotice = "";
        clearGitChangesCommitNoticeTimer();
      }
      if (!silent) {
        gitChangesActionError = "";
        gitChangesState = { status: "loading" };
        gitChangesDiffs.clear();
        renderMapChrome();
        renderChangesTab();
      }
      const route = apiUrl("/api/git/changes");
      let res;
      try {
        res = await fetchWithRetry(route);
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        if (pollingStopped) {
          if (!silent) gitChangesState = null;
          return;
        }
        const errMsg = "/api/git/changes failed: " + (err && err.message ? err.message : String(err));
        if (silent) {
          gitChangesActionError = errMsg;
        } else {
          gitChangesState = { status: "error", error: errMsg };
        }
        renderMapChrome();
        renderChangesTab();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
      if (!res || !res.ok) {
        const errMsg = res ? await parseErrorPayload(res, "/api/git/changes") : "/api/git/changes failed";
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        if (silent) {
          gitChangesActionError = errMsg;
        } else {
          gitChangesState = { status: "error", error: errMsg };
        }
        renderMapChrome();
        renderChangesTab();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
        const errMsg = "/api/git/changes returned invalid JSON: " + (err && err.message ? err.message : String(err));
        if (silent) {
          gitChangesActionError = errMsg;
        } else {
          gitChangesState = { status: "error", error: errMsg };
        }
        renderMapChrome();
        renderChangesTab();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== gitChangesLoadSeq) return;
      if (!isPlainObject(data) || typeof data.is_git !== "boolean" || !Array.isArray(data.files)) {
        const errMsg = "/api/git/changes response missing required fields";
        if (silent) {
          gitChangesActionError = errMsg;
        } else {
          gitChangesState = { status: "error", error: errMsg };
        }
        renderMapChrome();
        renderChangesTab();
        return;
      }
      gitChangesState = { status: "ok", data };
      gitChangesCount = data.is_git ? data.files.length : 0;
      gitChangesDiscardConfirmPath = null;
      gitChangesDiffs.clear();
      const validPaths = new Set(data.files.map(f => isPlainObject(f) && typeof f.path === "string" ? f.path : ""));
      for (const p of Array.from(gitChangesExpandedPaths)) {
        if (!validPaths.has(p)) {
          gitChangesExpandedPaths.delete(p);
        }
      }
      updateChangesTabBadge();
      renderMapChrome();
      renderChangesTab();
      if (mapTab === "summary") {
        renderSummaryTab();
      }
      for (const p of Array.from(gitChangesExpandedPaths)) {
        fetchGitFileDiff(p);
      }
    }

    function readChangeActionAttr(el, dataKey, attrName) {
      if (!el) return "";
      if (el.dataset && typeof el.dataset[dataKey] === "string" && el.dataset[dataKey]) {
        return el.dataset[dataKey];
      }
      if (typeof el.getAttribute === "function") {
        const val = el.getAttribute(attrName);
        if (typeof val === "string" && val) return val;
      }
      return "";
    }

    function handleChangesCockpitClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return;

      const stageBtn = e.target.closest("[data-change-stage]");
      if (stageBtn) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        const path = readChangeActionAttr(stageBtn, "changeStage", "data-change-stage");
        clearPendingGitDiscardConfirm(false);
        if (path) {
          postGitStage({ path });
        }
        return;
      }

      const unstageBtn = e.target.closest("[data-change-unstage]");
      if (unstageBtn) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        const path = readChangeActionAttr(unstageBtn, "changeUnstage", "data-change-unstage");
        clearPendingGitDiscardConfirm(false);
        if (path) {
          postGitUnstage({ path });
        }
        return;
      }

      if (e.target.closest("[data-change-stage-all]")) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        clearPendingGitDiscardConfirm(false);
        postGitStage({ all: true });
        return;
      }

      if (e.target.closest("[data-change-unstage-all]")) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        clearPendingGitDiscardConfirm(false);
        postGitUnstage({ all: true });
        return;
      }

      const discardBtn = e.target.closest("[data-change-discard]");
      if (discardBtn) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        const path = readChangeActionAttr(discardBtn, "changeDiscard", "data-change-discard");
        if (!path || gitChangesMutationInFlight || gitChangesCommitInFlight) return;
        if (gitChangesDiscardConfirmPath === path) {
          gitChangesDiscardConfirmPath = null;
          postGitDiscard(path);
        } else {
          gitChangesDiscardConfirmPath = path;
          renderChangesTab();
        }
        return;
      }

      if (e.target.closest("[data-change-commit]")) {
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        clearPendingGitDiscardConfirm(false);
        postGitCommit();
        return;
      }

      if (gitChangesDiscardConfirmPath !== null) {
        clearPendingGitDiscardConfirm(true);
      }
    }

    function isChangesCommitInputTarget(target) {
      if (!target) return false;
      if (target.id === "changes-commit-input") return true;
      if (target.dataset && target.dataset.changeCommitInput !== undefined) return true;
      if (typeof target.closest === "function" && target.closest("[data-change-commit-input]")) return true;
      return false;
    }

    function handleChangesCockpitInput(e) {
      if (!e || !isChangesCommitInputTarget(e.target)) return;
      gitChangesCommitMessage = typeof e.target.value === "string" ? e.target.value : "";
      updateChangesCommitButtonState();
    }

    function handleChangesCockpitSubmit(e) {
      if (!e || !e.target) return;
      const isForm =
        (e.target.dataset && e.target.dataset.changeCommitForm !== undefined) ||
        (typeof e.target.closest === "function" && Boolean(e.target.closest("[data-change-commit-form]")));
      if (!isForm) return;
      if (typeof e.preventDefault === "function") e.preventDefault();
      clearPendingGitDiscardConfirm(false);
      postGitCommit();
    }

    function handleChangesCockpitKeydown(e) {
      if (!e || e.key !== "Enter" || e.shiftKey || e.metaKey || e.ctrlKey || e.altKey) return;
      if (!isChangesCommitInputTarget(e.target)) return;
      if (typeof e.preventDefault === "function") e.preventDefault();
      clearPendingGitDiscardConfirm(false);
      postGitCommit();
    }

    function bindChangesCockpitEvents() {
      if (typeof document === "undefined") return;
      const changesEl = document.getElementById("map-changes");
      if (changesEl && !changesEl.__blyteChangesCockpitBound && typeof changesEl.addEventListener === "function") {
        changesEl.__blyteChangesCockpitBound = true;
        changesEl.addEventListener("click", handleChangesCockpitClick);
        changesEl.addEventListener("input", handleChangesCockpitInput);
        changesEl.addEventListener("submit", handleChangesCockpitSubmit);
        changesEl.addEventListener("keydown", handleChangesCockpitKeydown);
      }
      if (!document.__blyteChangesDocClickBound && typeof document.addEventListener === "function") {
        document.__blyteChangesDocClickBound = true;
        document.addEventListener("click", (e) => {
          if (gitChangesDiscardConfirmPath === null) return;
          if (e && e.target && typeof e.target.closest === "function" && e.target.closest("[data-change-discard]")) {
            return;
          }
          clearPendingGitDiscardConfirm(true);
        });
      }
    }

    function renderChangesFileCardHtml(file, isStaged, busy) {
      const path = file.path;
      const status = typeof file.status === "string" && file.status ? file.status : "M";
      const ins = typeof file.insertions === "number" && Number.isFinite(file.insertions) ? file.insertions : 0;
      const del = typeof file.deletions === "number" && Number.isFinite(file.deletions) ? file.deletions : 0;
      const isExpanded = gitChangesExpandedPaths.has(path);
      const statParts = [];
      if (ins > 0) {
        statParts.push('<span class="diffstat-ins">+' + escapeHtml(String(ins)) + '</span>');
      }
      if (del > 0) {
        statParts.push('<span class="diffstat-del">-' + escapeHtml(String(del)) + '</span>');
      }
      const diffstatHtml = statParts.length > 0
        ? '<span class="changes-diffstat nums">' + statParts.join(" ") + '</span>'
        : "";
      const disabledAttr = busy ? " disabled" : "";
      let actionsHtml = "";
      if (isStaged) {
        actionsHtml =
          '<button type="button" class="changes-action-btn" data-change-unstage="' + escapeHtml(path) + '" aria-label="Unstage ' + escapeHtml(path) + '"' + disabledAttr + '>Unstage</button>';
      } else {
        const isConfirm = gitChangesDiscardConfirmPath === path;
        const discardClass = isConfirm ? "changes-action-btn changes-action-discard is-confirm" : "changes-action-btn changes-action-discard";
        const discardLabel = isConfirm ? "Discard?" : "Discard";
        actionsHtml =
          '<button type="button" class="changes-action-btn" data-change-stage="' + escapeHtml(path) + '" aria-label="Stage ' + escapeHtml(path) + '"' + disabledAttr + '>Stage</button>' +
          '<button type="button" class="' + discardClass + '" data-change-discard="' + escapeHtml(path) + '" data-discard-state="' + (isConfirm ? "confirm" : "idle") + '" aria-label="Discard ' + escapeHtml(path) + '"' + disabledAttr + '>' + discardLabel + '</button>';
      }
      let diffBodyHtml = "";
      if (isExpanded) {
        const diffRec = gitChangesDiffs.get(path);
        if (!diffRec || diffRec.loading) {
          diffBodyHtml = '<div class="changes-file-diff"><div class="map-detail-empty">Loading diff\u2026</div></div>';
        } else if (diffRec.error) {
          diffBodyHtml = '<div class="changes-file-diff"><div class="card-error">' + escapeHtml(diffRec.error) + '</div></div>';
        } else {
          const truncHtml = diffRec.truncated
            ? '<div class="changes-truncated-note">Diff truncated</div>'
            : "";
          diffBodyHtml = '<div class="changes-file-diff">' + renderUnifiedDiffLinesHtml(diffRec.diff) + truncHtml + '</div>';
        }
      }
      return (
        '<div class="changes-file-card" data-change-file="' + escapeHtml(path) + '">' +
          '<div class="changes-file-header">' +
            '<button type="button" class="changes-file-row" data-change-path="' + escapeHtml(path) + '" aria-expanded="' + (isExpanded ? "true" : "false") + '">' +
              '<span class="changes-status ' + changesStatusClass(status) + '">' + escapeHtml(status) + '</span>' +
              '<span class="changes-file-path mono" title="' + escapeHtml(path) + '">' + escapeHtml(path) + '</span>' +
              diffstatHtml +
            '</button>' +
            '<div class="changes-file-actions">' + actionsHtml + '</div>' +
          '</div>' +
          diffBodyHtml +
        '</div>'
      );
    }

    function renderChangesTab() {
      if (typeof document === "undefined") return;
      if (mapTab !== "changes") return;
      const changesEl = document.getElementById("map-changes");
      if (!changesEl) return;
      bindChangesCockpitEvents();

      const entry = gitChangesState;
      if (!entry) {
        fetchGitChanges();
        return;
      }
      if (entry.status === "loading") {
        changesEl.innerHTML = '<div class="map-loading">Loading changes\u2026</div>';
        return;
      }
      if (entry.status === "error") {
        changesEl.innerHTML =
          '<div class="map-error">' +
            '<span class="map-error-text">' + escapeHtml(entry.error) + '</span>' +
            '<button type="button" class="btn btn-ghost map-retry-btn" data-changes-retry="1">Retry</button>' +
          '</div>';
        return;
      }

      const data = entry.data;
      if (!data.is_git) {
        changesEl.innerHTML = '<div class="changes-empty">Not a git repository</div>';
        return;
      }

      const branchHtml = typeof data.branch === "string" && data.branch.trim()
        ? '<span class="changes-branch">' + escapeHtml(data.branch.trim()) + '</span>'
        : '<span class="changes-branch">detached</span>';

      const noticeHtml = gitChangesCommitNotice
        ? '<div class="changes-commit-notice" data-change-commit-notice="1" role="status">' + escapeHtml(gitChangesCommitNotice) + '</div>'
        : "";
      const errorHtml = gitChangesActionError
        ? '<div class="inline-error changes-action-error" data-change-action-error="1" role="alert">' + escapeHtml(gitChangesActionError) + '</div>'
        : "";

      const validFiles = data.files.filter(f => isPlainObject(f) && typeof f.path === "string");
      if (validFiles.length === 0) {
        gitChangesDiscardConfirmPath = null;
        changesEl.innerHTML =
          '<div class="changes-head">' +
            branchHtml +
            '<span class="changes-summary nums">0 files</span>' +
          '</div>' +
          noticeHtml +
          errorHtml +
          '<div class="changes-empty">Working tree clean</div>';
        return;
      }

      const stagedFiles = [];
      const unstagedFiles = [];
      for (const file of validFiles) {
        if (file.staged === true) {
          stagedFiles.push(file);
        } else {
          unstagedFiles.push(file);
        }
      }
      if (gitChangesDiscardConfirmPath && !unstagedFiles.some(f => f.path === gitChangesDiscardConfirmPath)) {
        gitChangesDiscardConfirmPath = null;
      }

      const countLabel = validFiles.length === 1 ? "1 file" : String(validFiles.length) + " files";
      const headHtml =
        '<div class="changes-head">' +
          branchHtml +
          '<span class="changes-summary nums">' + escapeHtml(countLabel) + (data.truncated ? " (truncated)" : "") + '</span>' +
        '</div>';

      const busy = gitChangesMutationInFlight || gitChangesCommitInFlight;
      const commitDisabled = !(stagedFiles.length > 0 && gitChangesCommitMessage.trim().length > 0 && !busy);
      const commitLabel = gitChangesCommitInFlight ? "Committing\u2026" : "Commit";
      const commitBarHtml =
        '<form class="changes-commit-bar" data-change-commit-form="1">' +
          '<input type="text" id="changes-commit-input" class="changes-commit-input" data-change-commit-input="1" placeholder="Commit message\u2026" aria-label="Commit message" value="' + escapeHtml(gitChangesCommitMessage) + '"' + (gitChangesCommitInFlight ? " disabled" : "") + '>' +
          '<button type="button" id="changes-commit-btn" class="btn btn-primary changes-commit-btn" data-change-commit="1"' + (commitDisabled ? " disabled" : "") + '>' + escapeHtml(commitLabel) + '</button>' +
        '</form>';

      const sections = [];
      if (stagedFiles.length > 0) {
        const stagedRows = stagedFiles.map(file => renderChangesFileCardHtml(file, true, busy)).join("");
        sections.push(
          '<section class="changes-section changes-section-staged" data-changes-section="staged" aria-label="Staged changes">' +
            '<div class="changes-section-head">' +
              '<span class="changes-section-title">Staged <span class="changes-section-count nums">(' + stagedFiles.length + ')</span></span>' +
              '<button type="button" class="changes-section-action" data-change-unstage-all="1"' + (busy ? " disabled" : "") + '>Unstage all</button>' +
            '</div>' +
            '<div class="changes-list">' + stagedRows + '</div>' +
          '</section>'
        );
      }

      if (unstagedFiles.length > 0) {
        const unstagedRows = unstagedFiles.map(file => renderChangesFileCardHtml(file, false, busy)).join("");
        sections.push(
          '<section class="changes-section changes-section-unstaged" data-changes-section="unstaged" aria-label="Unstaged and untracked changes">' +
            '<div class="changes-section-head">' +
              '<span class="changes-section-title">Unstaged / Untracked <span class="changes-section-count nums">(' + unstagedFiles.length + ')</span></span>' +
              '<button type="button" class="changes-section-action" data-change-stage-all="1"' + (busy ? " disabled" : "") + '>Stage all</button>' +
            '</div>' +
            '<div class="changes-list">' + unstagedRows + '</div>' +
          '</section>'
        );
      }

      changesEl.innerHTML = headHtml + commitBarHtml + noticeHtml + errorHtml + sections.join("");
    }

    let summaryRenderInProgress = false;

    function parseSummaryTimestampMs(ts) {
      if (typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        return ts >= 1e12 ? ts : ts * 1000;
      }
      if (typeof ts === "string") {
        const trimmed = ts.trim();
        if (!trimmed) return null;
        if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
          const num = Number(trimmed);
          if (!Number.isFinite(num) || num <= 0) return null;
          return num >= 1e12 ? num : num * 1000;
        }
        const parsed = Date.parse(trimmed);
        return Number.isFinite(parsed) ? parsed : null;
      }
      return null;
    }

    function normalizeSummaryList(items) {
      if (!Array.isArray(items)) return [];
      const out = [];
      for (const item of items) {
        if (typeof item === "string") {
          const trimmed = item.trim();
          if (trimmed) out.push(trimmed);
        }
      }
      return out;
    }

    function normalizeSurfaceSummary(raw) {
      if (!isPlainObject(raw)) return null;
      const goal = typeof raw.goal === "string" ? raw.goal.trim() : "";
      const in_progress = normalizeSummaryList(raw.in_progress);
      const done = normalizeSummaryList(raw.done);
      const next = normalizeSummaryList(raw.next);
      const updated_at = hasOwn(raw, "updated_at") ? raw.updated_at : null;
      return { goal, in_progress, done, next, updated_at };
    }

    function resetSurfaceSummaryState() {
      const nextSeq = (surfaceSummaryState && typeof surfaceSummaryState.loadSeq === "number"
        ? surfaceSummaryState.loadSeq
        : 0) + 1;
      surfaceSummaryState = createInitialSurfaceSummaryState();
      surfaceSummaryState.loadSeq = nextSeq;
    }

    async function parseSummaryRefreshError(res) {
      let raw = "";
      if (res && typeof res.text === "function") {
        try {
          raw = await res.text();
        } catch (_) {
          raw = "";
        }
      }
      if (raw) {
        try {
          const parsed = JSON.parse(raw);
          if (isPlainObject(parsed) && typeof parsed.error === "string" && parsed.error.trim()) {
            return parsed.error.trim();
          }
        } catch (_) {
          const trimmed = raw.trim();
          if (trimmed) return trimmed;
        }
      } else if (res && typeof res.json === "function") {
        try {
          const parsed = await res.json();
          if (isPlainObject(parsed) && typeof parsed.error === "string" && parsed.error.trim()) {
            return parsed.error.trim();
          }
        } catch (_) {
        }
      }
      if (res && res.status === 409) {
        return "Summary refresh is already in progress.";
      }
      const code = res && typeof res.status === "number" ? res.status : "error";
      return "/api/session/summary/refresh failed with HTTP " + code;
    }

    async function fetchSurfaceSummary(options) {
      if (pollingStopped || typeof fetch !== "function") return null;
      const opts = isPlainObject(options) ? options : {};
      const reqGen = surfaceSwitchGeneration;
      if (surfaceSummaryState.inFlight && surfaceSummaryState.inFlightGen === reqGen && !opts.force) {
        return null;
      }
      const background = Boolean(opts.background && surfaceSummaryState.data !== null);
      const reqSeq = surfaceSummaryState.loadSeq + 1;
      surfaceSummaryState.loadSeq = reqSeq;
      surfaceSummaryState.inFlight = true;
      surfaceSummaryState.inFlightGen = reqGen;
      if (!background) {
        surfaceSummaryState.status = "loading";
        surfaceSummaryState.error = "";
        if (mapTab === "summary") {
          renderSummaryTab();
        }
      }
      const route = apiUrl("/api/session/summary");
      let res;
      try {
        res = await fetchWithRetry(route);
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== surfaceSummaryState.loadSeq) {
          return null;
        }
        surfaceSummaryState.inFlight = false;
        surfaceSummaryState.inFlightGen = null;
        if (pollingStopped) {
          if (!background) surfaceSummaryState.status = "idle";
          return null;
        }
        const errMsg = "/api/session/summary failed: " + (err && err.message ? err.message : String(err));
        if (surfaceSummaryState.data !== null) {
          surfaceSummaryState.refreshError = errMsg;
        } else {
          surfaceSummaryState.status = "error";
          surfaceSummaryState.error = errMsg;
        }
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return null;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== surfaceSummaryState.loadSeq || pollingStopped) {
        return null;
      }
      if (!res || !res.ok) {
        const errMsg = res ? await parseErrorPayload(res, "/api/session/summary") : "/api/session/summary failed";
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== surfaceSummaryState.loadSeq || pollingStopped) {
          return null;
        }
        surfaceSummaryState.inFlight = false;
        surfaceSummaryState.inFlightGen = null;
        if (surfaceSummaryState.data !== null) {
          surfaceSummaryState.refreshError = errMsg;
        } else {
          surfaceSummaryState.status = "error";
          surfaceSummaryState.error = errMsg;
        }
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return null;
      }
      let raw;
      try {
        raw = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration || reqSeq !== surfaceSummaryState.loadSeq || pollingStopped) {
          return null;
        }
        surfaceSummaryState.inFlight = false;
        surfaceSummaryState.inFlightGen = null;
        const errMsg = "/api/session/summary returned invalid JSON: " + (err && err.message ? err.message : String(err));
        if (surfaceSummaryState.data !== null) {
          surfaceSummaryState.refreshError = errMsg;
        } else {
          surfaceSummaryState.status = "error";
          surfaceSummaryState.error = errMsg;
        }
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return null;
      }
      if (reqGen !== surfaceSwitchGeneration || reqSeq !== surfaceSummaryState.loadSeq || pollingStopped) {
        return null;
      }
      const normalized = normalizeSurfaceSummary(raw);
      surfaceSummaryState.inFlight = false;
      surfaceSummaryState.inFlightGen = null;
      if (!normalized) {
        const errMsg = "/api/session/summary response must be a JSON object";
        if (surfaceSummaryState.data !== null) {
          surfaceSummaryState.refreshError = errMsg;
        } else {
          surfaceSummaryState.status = "error";
          surfaceSummaryState.error = errMsg;
        }
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return null;
      }
      surfaceSummaryState.status = "ok";
      surfaceSummaryState.data = normalized;
      surfaceSummaryState.error = "";
      surfaceSummaryState.refreshError = "";
      surfaceSummaryState.refreshQueued = false;
      const updatedMs = parseSummaryTimestampMs(normalized.updated_at);
      if (
        updatedMs !== null &&
        (surfaceSummaryState.lastKnownUpdatedAt === null || updatedMs > surfaceSummaryState.lastKnownUpdatedAt)
      ) {
        surfaceSummaryState.lastKnownUpdatedAt = updatedMs;
      }
      if (mapTab === "summary") {
        renderSummaryTab();
      }
      return normalized;
    }

    async function refreshSurfaceSummary() {
      if (pollingStopped || typeof fetch !== "function") return false;
      if (surfaceSummaryState.refreshing) return false;
      const reqGen = surfaceSwitchGeneration;
      surfaceSummaryState.refreshing = true;
      surfaceSummaryState.refreshError = "";
      surfaceSummaryState.refreshQueued = false;
      if (mapTab === "summary") {
        renderSummaryTab();
      }
      const route = apiUrl("/api/session/summary/refresh");
      let res;
      try {
        res = await fetchWithRetry(route, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return false;
        surfaceSummaryState.refreshing = false;
        surfaceSummaryState.refreshError = "/api/session/summary/refresh failed: " + (err && err.message ? err.message : String(err));
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return false;
      }
      if (reqGen !== surfaceSwitchGeneration) return false;
      if (res.status === 403) {
        surfaceSummaryState.refreshing = false;
        surfaceSummaryState.refreshQueued = false;
        surfaceSummaryState.refreshError = "Missing or invalid surface token.";
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return false;
      }
      if (res.status === 409 || !res.ok) {
        const errMsg = await parseSummaryRefreshError(res);
        if (reqGen !== surfaceSwitchGeneration) return false;
        surfaceSummaryState.refreshing = false;
        surfaceSummaryState.refreshQueued = false;
        surfaceSummaryState.refreshError = errMsg;
        if (mapTab === "summary") {
          renderSummaryTab();
        }
        return false;
      }
      let payload = null;
      if (typeof res.json === "function") {
        try {
          payload = await res.json();
        } catch (_) {
          payload = null;
        }
      }
      if (reqGen !== surfaceSwitchGeneration) return false;
      surfaceSummaryState.refreshing = false;
      surfaceSummaryState.refreshError = "";
      surfaceSummaryState.refreshQueued = Boolean(!payload || payload.queued !== false);
      if (mapTab === "summary") {
        renderSummaryTab();
      }
      return true;
    }

    function syncSummaryFromSession(data) {
      if (!isPlainObject(data) || !hasOwn(data, "summary_updated_at")) {
        return;
      }
      const nextMs = parseSummaryTimestampMs(data.summary_updated_at);
      if (nextMs === null) {
        return;
      }
      const prevMs = surfaceSummaryState.lastKnownUpdatedAt;
      const loadedMs = surfaceSummaryState.data ? parseSummaryTimestampMs(surfaceSummaryState.data.updated_at) : null;
      if (prevMs === null) {
        surfaceSummaryState.lastKnownUpdatedAt = nextMs;
        if (mapTab === "summary" && (loadedMs === null || nextMs > loadedMs)) {
          fetchSurfaceSummary({ background: Boolean(surfaceSummaryState.data), force: true });
        }
        return;
      }
      if (nextMs > prevMs) {
        surfaceSummaryState.lastKnownUpdatedAt = nextMs;
        if (mapTab === "summary") {
          fetchSurfaceSummary({ background: Boolean(surfaceSummaryState.data), force: true });
        }
      }
    }

    function handleSummaryUpdatedSignal() {
      if (pollingStopped) return;
      surfaceSummaryState.refreshError = "";
      surfaceSummaryState.refreshQueued = false;
      fetchSurfaceSummary({ background: Boolean(surfaceSummaryState.data), force: true });
    }

    function renderSummaryLiveSectionHtml(liveState) {
      const stateObj = isPlainObject(liveState) ? liveState : computeState();
      const activeRunsCount = Array.isArray(stateObj && stateObj.inProgress)
        ? stateObj.inProgress.length
        : 0;
      const waitingReviewsCount = Array.isArray(stateObj && stateObj.undecidedArrived)
        ? stateObj.undecidedArrived.length
        : 0;
      const openPrsCount = Array.isArray(liveRequests)
        ? liveRequests.filter(r => (typeof isActiveRequest === "function" ? isActiveRequest(r) : isPlainObject(r))).length
        : 0;
      const uncommittedCount = typeof gitChangesCount === "number" && Number.isFinite(gitChangesCount) && gitChangesCount > 0
        ? gitChangesCount
        : 0;

      if (activeRunsCount === 0 && waitingReviewsCount === 0 && openPrsCount === 0 && uncommittedCount === 0) {
        return "";
      }

      const chips = [];
      if (activeRunsCount > 0) {
        const label = activeRunsCount === 1 ? "active run" : "active runs";
        chips.push(
          '<button type="button" class="summary-live-chip summary-live-chip-runs" data-summary-nav="runs">' +
            '<span class="summary-live-count nums">' + escapeHtml(String(activeRunsCount)) + '</span>' +
            '<span>' + label + '</span>' +
          '</button>'
        );
      }
      if (waitingReviewsCount > 0) {
        const label = waitingReviewsCount === 1 ? "waiting review" : "waiting reviews";
        chips.push(
          '<button type="button" class="summary-live-chip summary-live-chip-review" data-summary-nav="review">' +
            '<span class="summary-live-count nums">' + escapeHtml(String(waitingReviewsCount)) + '</span>' +
            '<span>' + label + '</span>' +
          '</button>'
        );
      }
      if (openPrsCount > 0) {
        const label = openPrsCount === 1 ? "open PR" : "open PRs";
        chips.push(
          '<button type="button" class="summary-live-chip summary-live-chip-prs" data-summary-nav="prs">' +
            '<span class="summary-live-count nums">' + escapeHtml(String(openPrsCount)) + '</span>' +
            '<span>' + label + '</span>' +
          '</button>'
        );
      }
      if (uncommittedCount > 0) {
        const label = uncommittedCount === 1 ? "uncommitted change" : "uncommitted changes";
        chips.push(
          '<button type="button" class="summary-live-chip summary-live-chip-changes" data-summary-nav="changes">' +
            '<span class="summary-live-count nums">' + escapeHtml(String(uncommittedCount)) + '</span>' +
            '<span>' + label + '</span>' +
          '</button>'
        );
      }

      return (
        '<section class="summary-section summary-live-section" data-summary-section="live" aria-label="Live now">' +
          '<h3 class="summary-section-head">Live now</h3>' +
          '<div class="summary-live-grid">' + chips.join("") + '</div>' +
        '</section>'
      );
    }

    function renderSummaryListSectionHtml(sectionKey, heading, items, listClass) {
      if (!Array.isArray(items) || items.length === 0) return "";
      const rows = items.map(item => "<li>" + escapeHtml(item) + "</li>").join("");
      return (
        '<section class="summary-section" data-summary-section="' + escapeHtml(sectionKey) + '">' +
          '<h3 class="summary-section-head">' + escapeHtml(heading) + '</h3>' +
          '<ul class="summary-list ' + listClass + '">' + rows + '</ul>' +
        '</section>'
      );
    }

    function renderSummaryTab(liveState) {
      if (typeof document === "undefined") return;
      if (mapTab !== "summary") return;
      const el = document.getElementById("summary-view");
      if (!el) return;

      summaryRenderInProgress = true;
      try {
        const data = surfaceSummaryState.data;
        const hhmm = data && data.updated_at !== null && data.updated_at !== undefined && typeof formatLocalTimeHHMM === "function"
          ? formatLocalTimeHHMM(data.updated_at)
          : "";
        const updatedLabel = hhmm ? "Updated " + hhmm : "Not updated yet";
        const queuedHtml = surfaceSummaryState.refreshQueued
          ? '<span class="summary-queued-note">Refresh queued\u2026</span>'
          : "";
        const refreshDisabled = Boolean(
          surfaceSummaryState.refreshing ||
          (surfaceSummaryState.status === "loading" && !data)
        );
        const refreshText = surfaceSummaryState.refreshing ? "Refreshing\u2026" : "Refresh";

        const headHtml =
          '<div class="summary-head">' +
            '<div class="summary-head-meta">' +
              '<span class="summary-updated nums">' + escapeHtml(updatedLabel) + '</span>' +
              queuedHtml +
            '</div>' +
            '<button type="button" id="summary-refresh" class="btn btn-ghost summary-refresh-btn" data-summary-refresh="1"' +
              (refreshDisabled ? " disabled" : "") + '>' +
              escapeHtml(refreshText) +
            '</button>' +
          '</div>';

        const refreshErrHtml = surfaceSummaryState.refreshError
          ? '<div class="inline-error summary-refresh-error" role="alert">' + escapeHtml(surfaceSummaryState.refreshError) + '</div>'
          : "";

        const liveHtml = renderSummaryLiveSectionHtml(liveState);

        let bodyHtml = "";
        if (surfaceSummaryState.status === "loading" && !data) {
          bodyHtml = '<div class="map-loading">Loading summary\u2026</div>';
        } else if (surfaceSummaryState.status === "error" && !data) {
          bodyHtml =
            '<div class="map-error">' +
              '<span class="map-error-text">' + escapeHtml(surfaceSummaryState.error) + '</span>' +
              '<button type="button" class="btn btn-ghost map-retry-btn" data-summary-retry="1">Retry</button>' +
            '</div>';
        } else {
          const goal = data ? data.goal : "";
          const inProgress = data ? data.in_progress : [];
          const done = data ? data.done : [];
          const next = data ? data.next : [];
          const hasAnySection =
            goal.length > 0 ||
            inProgress.length > 0 ||
            done.length > 0 ||
            next.length > 0;

          if (!hasAnySection) {
            bodyHtml =
              '<div class="summary-empty">No rolling summary yet. It updates automatically as you work, or click Refresh to generate one now.</div>';
          } else {
            const parts = [];
            if (goal.length > 0) {
              parts.push(
                '<section class="summary-section" data-summary-section="goal">' +
                  '<h3 class="summary-section-head">Working towards</h3>' +
                  '<p class="summary-goal-text">' + escapeHtml(goal) + '</p>' +
                '</section>'
              );
            }
            const progressHtml = renderSummaryListSectionHtml("in_progress", "In progress", inProgress, "summary-list-progress");
            if (progressHtml) parts.push(progressHtml);
            const doneHtml = renderSummaryListSectionHtml("done", "Done", done, "summary-list-done");
            if (doneHtml) parts.push(doneHtml);
            const nextHtml = renderSummaryListSectionHtml("next", "Next / Blocked", next, "summary-list-next");
            if (nextHtml) parts.push(nextHtml);
            bodyHtml = parts.join("");
          }
        }

        el.innerHTML = headHtml + refreshErrHtml + liveHtml + bodyHtml;
      } finally {
        summaryRenderInProgress = false;
      }
    }

    if (typeof connectSessionStream === "function") {
      const baseConnectSessionStream = connectSessionStream;
      connectSessionStream = function connectSessionStreamWithSummary() {
        const es = baseConnectSessionStream();
        if (es && !es.__blyteSummaryBound && typeof es.addEventListener === "function") {
          es.__blyteSummaryBound = true;
          const streamGen = surfaceSwitchGeneration;
          es.addEventListener("summary_updated", () => {
            if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
            handleSummaryUpdatedSignal();
          });
        }
        return es;
      };
    }

    if (typeof renderRequestsPanel === "function") {
      const baseRenderRequestsPanel = renderRequestsPanel;
      renderRequestsPanel = function renderRequestsPanelWithSummary(force) {
        const result = baseRenderRequestsPanel(force);
        if (mapTab === "summary" && !summaryRenderInProgress) {
          renderSummaryTab();
        }
        return result;
      };
    }

    if (typeof bindEvents === "function") {
      const baseBindEvents = bindEvents;
      bindEvents = function bindEventsWithChangesCockpit() {
        const result = baseBindEvents();
        bindChangesCockpitEvents();
        return result;
      };
    }

    function renderMapPane(state, force) {
      renderMapChrome();
      if (openReportKey !== null) {
        renderReportReader();
        return;
      }
      if (openRunLogId !== null) {
        renderRunLogDrawer();
        return;
      }
      if (mapTab === "summary") {
        summaryRenderInProgress = true;
        try {
          renderRequestsPanel(force);
        } finally {
          summaryRenderInProgress = false;
        }
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        renderSummaryTab(state);
        return;
      }
      renderRequestsPanel(force);
      if (mapTab === "runs") {
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        renderMap(state, force);
      } else if (mapTab === "system") {
        renderSystemTab(state, force);
      } else if (mapTab === "data") {
        renderDataTab(state, force);
      } else if (mapTab === "changes") {
        renderMapMeta(null, null, force);
        renderMapDetail(null);
        renderChangesTab();
      }
    }
