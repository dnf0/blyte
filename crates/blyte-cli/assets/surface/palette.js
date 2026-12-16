    const PALETTE_STOPPED_SURFACES_LIMIT = 10;
    const PALETTE_RESUME_TOAST_MS = 30000;
    const PALETTE_RESUME_ERROR_TOAST_MS = 5000;
    let cachedStoppedSurfaces = [];
    let cachedStoppedSurfacesLoaded = false;
    let cachedSurfaceFolders = [];
    let paletteResumeInFlight = false;
    let paletteSurfacesCaptureDepth = 0;

    function syncStoppedSurfacesCache(data) {
      if (!isPlainObject(data)) return;
      cachedStoppedSurfaces = Array.isArray(data.stopped) ? data.stopped.slice() : [];
      cachedSurfaceFolders = Array.isArray(data.folders) ? data.folders.slice() : [];
      cachedStoppedSurfacesLoaded = true;
    }

    if (typeof validateSurfaces === "function") {
      const baseValidateSurfaces = validateSurfaces;
      validateSurfaces = function validateSurfacesWithStoppedCache(data) {
        const err = baseValidateSurfaces(data);
        if (!err && paletteSurfacesCaptureDepth > 0) {
          syncStoppedSurfacesCache(data);
        }
        return err;
      };
    }

    if (typeof refreshSurfacesInBackground === "function") {
      const baseRefreshSurfacesInBackground = refreshSurfacesInBackground;
      refreshSurfacesInBackground = async function refreshSurfacesInBackgroundWithStopped(options) {
        paletteSurfacesCaptureDepth += 1;
        try {
          return await baseRefreshSurfacesInBackground(options);
        } finally {
          paletteSurfacesCaptureDepth = Math.max(0, paletteSurfacesCaptureDepth - 1);
        }
      };
    }

    if (typeof openSurfaceSwitcher === "function") {
      const baseOpenSurfaceSwitcher = openSurfaceSwitcher;
      openSurfaceSwitcher = async function openSurfaceSwitcherWithStopped(options) {
        paletteSurfacesCaptureDepth += 1;
        try {
          return await baseOpenSurfaceSwitcher(options);
        } finally {
          paletteSurfacesCaptureDepth = Math.max(0, paletteSurfacesCaptureDepth - 1);
        }
      };
    }

    function resolveStoppedSurfaceFolder(surface) {
      if (isPlainObject(surface)) {
        for (const key of ["root", "folder", "path", "repo"]) {
          if (typeof surface[key] === "string" && surface[key].trim().length > 0) {
            return surface[key].trim();
          }
        }
      }
      const running = typeof getRunningSurfacesInRailOrder === "function"
        ? getRunningSurfacesInRailOrder()
        : cachedRunningSurfaces;
      if (Array.isArray(running)) {
        const current = running.find(
          r => isPlainObject(r) && isActiveSurfaceEntry(r) && typeof r.root === "string" && r.root.trim().length > 0
        );
        if (current) {
          return current.root.trim();
        }
      }
      if (
        isPlainObject(sessionState) &&
        typeof sessionState.repo === "string" &&
        sessionState.repo.trim().length > 0
      ) {
        return sessionState.repo.trim();
      }
      return "";
    }

    function getRecentStoppedSurfacesForPalette(limit) {
      const maxItems = typeof limit === "number" && limit > 0
        ? limit
        : PALETTE_STOPPED_SURFACES_LIMIT;
      if (!Array.isArray(cachedStoppedSurfaces) || cachedStoppedSurfaces.length === 0) {
        return [];
      }
      const runningIds = new Set();
      if (Array.isArray(cachedRunningSurfaces)) {
        for (const r of cachedRunningSurfaces) {
          if (isPlainObject(r) && typeof r.id === "string" && r.id.trim().length > 0) {
            runningIds.add(r.id.trim());
          }
        }
      }
      const indexed = [];
      for (let i = 0; i < cachedStoppedSurfaces.length; i++) {
        const s = cachedStoppedSurfaces[i];
        if (!isPlainObject(s)) continue;
        const id = typeof s.id === "string" ? s.id.trim() : "";
        const name = typeof s.name === "string" ? s.name.trim() : "";
        if (!name && !id) continue;
        if (id && runningIds.has(id)) continue;
        indexed.push({ s, idx: i });
      }
      indexed.sort((a, b) => {
        const aTs = typeof a.s.last_used === "number" && Number.isFinite(a.s.last_used)
          ? a.s.last_used
          : -Infinity;
        const bTs = typeof b.s.last_used === "number" && Number.isFinite(b.s.last_used)
          ? b.s.last_used
          : -Infinity;
        if (bTs !== aTs) return bTs - aTs;
        return a.idx - b.idx;
      });
      return indexed.slice(0, maxItems).map(entry => entry.s);
    }

    async function resumeStoppedSurfaceFromPalette(surface) {
      if (commandPaletteOpen) {
        closeCommandPalette(false);
      }
      const id = isPlainObject(surface) && typeof surface.id === "string" ? surface.id.trim() : "";
      const name = isPlainObject(surface) && typeof surface.name === "string" && surface.name.trim().length > 0
        ? surface.name.trim()
        : (id || "surface");
      const folder = resolveStoppedSurfaceFolder(surface);
      if (!surfaceToken) {
        showStatusToast("Failed to resume " + name + ": token required", PALETTE_RESUME_ERROR_TOAST_MS);
        return false;
      }
      if (paletteResumeInFlight || surfaceStarting) {
        return false;
      }
      if (!folder && !id) {
        showStatusToast("Failed to resume " + name + ": folder path unavailable", PALETTE_RESUME_ERROR_TOAST_MS);
        return false;
      }
      if (typeof fetch !== "function") {
        showStatusToast("Failed to resume " + name + ": fetch unavailable", PALETTE_RESUME_ERROR_TOAST_MS);
        return false;
      }
      paletteResumeInFlight = true;
      showStatusToast("Resuming " + name + "...", PALETTE_RESUME_TOAST_MS);
      const headers = { "Content-Type": "application/json" };
      headers[TOKEN_HEADER] = surfaceToken;
      const payload = {};
      if (folder) {
        payload.folder = folder;
      }
      if (id) {
        payload.resume = id;
      }
      let res;
      try {
        res = await fetch("/api/surfaces/start", {
          method: "POST",
          headers,
          body: JSON.stringify(payload),
        });
      } catch (err) {
        paletteResumeInFlight = false;
        const errMsg = err && err.message ? err.message : String(err);
        showStatusToast("Failed to resume " + name + ": " + errMsg, PALETTE_RESUME_ERROR_TOAST_MS);
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return false;
      }
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/surfaces/start");
        paletteResumeInFlight = false;
        showStatusToast("Failed to resume " + name + ": " + errMsg, PALETTE_RESUME_ERROR_TOAST_MS);
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return false;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        paletteResumeInFlight = false;
        const errMsg = "/api/surfaces/start returned invalid JSON: " + (err && err.message ? err.message : String(err));
        showStatusToast("Failed to resume " + name + ": " + errMsg, PALETTE_RESUME_ERROR_TOAST_MS);
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return false;
      }
      if (!isPlainObject(data) || typeof data.url !== "string" || !data.url) {
        paletteResumeInFlight = false;
        showStatusToast(
          "Failed to resume " + name + ": /api/surfaces/start returned no surface address",
          PALETTE_RESUME_ERROR_TOAST_MS
        );
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return false;
      }
      paletteResumeInFlight = false;
      navigateToSurface(data.url);
      return true;
    }

    function showStatusToast(message, durationMs) {
      if (typeof document === "undefined") return;
      const el = document.getElementById("status-toast");
      if (!el) return;
      const text = String(message || "");
      el.textContent = text;
      el.hidden = !text;
      if (statusToastTimer !== null) {
        clearTimeout(statusToastTimer);
        statusToastTimer = null;
      }
      if (text) {
        statusToastTimer = setTimeout(() => {
          statusToastTimer = null;
          el.hidden = true;
        }, typeof durationMs === "number" ? durationMs : 2800);
      }
    }

    function isMacPlatform() {
      if (typeof navigator === "undefined" || !navigator) return false;
      const plat = String(navigator.platform || navigator.userAgent || "");
      return /mac|iphone|ipad|ipod/i.test(plat);
    }

    function isTextInputTarget(target) {
      if (!target) return false;
      const tag = typeof target.tagName === "string" ? target.tagName.toUpperCase() : "";
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return true;
      if (target.isContentEditable) return true;
      return false;
    }

    const WAITING_JUMP_STATES = new Set([
      "approval",
      "approval_waiting",
      "replied",
      "unread_reply",
      "needs_attention",
      "waiting",
      "waiting_review",
      "review_waiting"
    ]);

    function isSurfaceWaitingForJump(s) {
      if (!isPlainObject(s)) return false;
      if (typeof isSurfaceNeedingAttention === "function" && isSurfaceNeedingAttention(s)) {
        return true;
      }
      if (typeof isSurfaceWaiting === "function" && isSurfaceWaiting(s)) {
        return true;
      }
      if (typeof s.state === "string" && WAITING_JUMP_STATES.has(s.state)) {
        return true;
      }
      if (
        s.approval_waiting === true ||
        s.needs_attention === true ||
        s.unread_reply === true ||
        s.waiting === true
      ) {
        return true;
      }
      return false;
    }

    function hasOtherModalOpen() {
      return Boolean(
        commandPaletteOpen ||
        welcomeTourOpen ||
        mcpPanelOpen ||
        surfaceSwitcherOpen ||
        chatSearchOpen ||
        contextPopoverOpen ||
        moreMenuOpen ||
        (typeof slashCmdPopoverOpen !== "undefined" && slashCmdPopoverOpen) ||
        (typeof atFilePopoverOpen !== "undefined" && atFilePopoverOpen)
      );
    }

    function cycleRunningSurface(delta) {
      const list = typeof getRunningSurfacesInRailOrder === "function"
        ? getRunningSurfacesInRailOrder()
        : [];
      const entries = list.filter(s => typeof s.url === "string" && s.url.trim().length > 0);
      if (entries.length < 2) {
        return false;
      }
      const currentIdx = entries.findIndex(s => isActiveSurfaceEntry(s));
      let nextIdx;
      if (currentIdx === -1) {
        nextIdx = delta < 0 ? entries.length - 1 : 0;
      } else {
        nextIdx = ((currentIdx + delta) % entries.length + entries.length) % entries.length;
      }
      const target = entries[nextIdx];
      if (!target || isActiveSurfaceEntry(target) || typeof target.url !== "string" || !target.url.trim()) {
        return false;
      }
      const targetId = typeof target.id === "string" && target.id ? target.id : undefined;
      navigateToSurface(target.url, targetId);
      return true;
    }

    function jumpToNextWaitingSurface() {
      const list = typeof getRunningSurfacesInRailOrder === "function"
        ? getRunningSurfacesInRailOrder()
        : [];
      if (list.length > 0) {
        const currentIdx = list.findIndex(s => isActiveSurfaceEntry(s));
        const start = currentIdx >= 0 ? currentIdx + 1 : 0;
        for (let offset = 0; offset < list.length; offset++) {
          const candidate = list[(start + offset) % list.length];
          if (!candidate || isActiveSurfaceEntry(candidate)) continue;
          if (typeof candidate.url !== "string" || !candidate.url.trim()) continue;
          if (!isSurfaceWaitingForJump(candidate)) continue;
          if (commandPaletteOpen) {
            closeCommandPalette(false);
          }
          if (shortcutsModalOpen) {
            closeShortcutsModal(false);
          }
          const targetId = typeof candidate.id === "string" && candidate.id ? candidate.id : undefined;
          navigateToSurface(candidate.url, targetId);
          return true;
        }
      }
      showStatusToast("No other surface is waiting on you");
      return false;
    }

    function openNewSurfaceFlow() {
      if (commandPaletteOpen) {
        closeCommandPalette(false);
      }
      if (shortcutsModalOpen) {
        closeShortcutsModal(false);
      }
      if (moreMenuOpen && typeof closeMoreMenu === "function") {
        closeMoreMenu();
      }
      if (
        surfaceSwitcherOpen &&
        typeof focusSurfaceStartFolderInput === "function" &&
        focusSurfaceStartFolderInput()
      ) {
        return;
      }
      if (typeof openSurfaceSwitcher === "function") {
        openSurfaceSwitcher({ focusStartFolder: true });
      }
    }

    function focusComposerInput() {
      if (typeof document === "undefined") return false;
      if (mode !== "design" && typeof switchMode === "function") {
        switchMode("design", null);
      }
      if (typeof setNarrowPane === "function") {
        setNarrowPane("chat");
      }
      const input = document.getElementById("conversation-input") || document.getElementById("composer");
      if (input && typeof input.focus === "function" && !input.disabled) {
        input.focus();
        return true;
      }
      return false;
    }

    function buildShortcutsSections() {
      const mod = isMacPlatform() ? "Cmd" : "Ctrl";
      return [
        {
          title: "Surfaces",
          items: [
            { keys: ["[", "]"], joiner: "/", description: "Previous / next surface (or Ctrl+Shift+\u2191/\u2193)" },
            { keys: [mod + "+J"], description: "Jump to waiting surface" },
            { keys: [mod + "+Shift+O"], description: "Open / start new surface" },
            { keys: [mod + "+\\"], description: "Toggle workspace rail" }
          ]
        },
        {
          title: "Navigation & Layout",
          items: [
            { keys: [mod + "+K"], description: "Command palette" },
            { keys: [mod + "+."], description: "Toggle inspector pane" },
            { keys: [mod + "+Shift+F"], description: "Search chat" },
            { keys: ["Alt+1..5"], description: "Design / Review / Activity / Runs / Changes" },
            { keys: ["Alt+I"], description: "Integrations" }
          ]
        },
        {
          title: "Chat & Actions",
          items: [
            { keys: ["/"], description: "Focus composer" },
            { keys: ["Shift+Tab"], description: "Cycle permission mode" },
            { keys: ["Ctrl+Enter"], description: "Interrupt & send" },
            { keys: ["Ctrl+B"], description: "Background running ! command" },
            { keys: ["Escape"], description: "Close modal or stop active turn / ! command" },
            { keys: ["?", mod + "+/"], joiner: "or", description: "Keyboard shortcuts" }
          ]
        }
      ];
    }

    function renderShortcutsModal() {
      if (typeof document === "undefined") return;
      const body = document.getElementById("shortcuts-modal-body");
      if (!body) return;
      const sections = buildShortcutsSections();
      let html = "";
      for (const sec of sections) {
        html += '<section class="shortcuts-section" aria-label="' + escapeHtml(sec.title) + '">';
        html += '<h3 class="shortcuts-section-title">' + escapeHtml(sec.title) + "</h3>";
        html += '<div class="shortcuts-list" role="list">';
        for (const item of sec.items) {
          const sep = item.joiner
            ? '<span class="shortcut-sep">' + escapeHtml(item.joiner) + "</span>"
            : "";
          const keysHtml = item.keys
            .map(k => '<kbd class="shortcut-kbd">' + escapeHtml(k) + "</kbd>")
            .join(sep);
          html +=
            '<div class="shortcuts-row" role="listitem">' +
              '<span class="shortcuts-desc">' + escapeHtml(item.description) + "</span>" +
              '<span class="shortcuts-keys">' + keysHtml + "</span>" +
            "</div>";
        }
        html += "</div>";
        html += "</section>";
      }
      body.innerHTML = html;
    }

    function openShortcutsModal() {
      if (commandPaletteOpen) {
        closeCommandPalette(false);
      }
      if (moreMenuOpen && typeof closeMoreMenu === "function") {
        closeMoreMenu();
      }
      if (typeof document !== "undefined" && document.activeElement) {
        shortcutsModalReturnFocus = document.activeElement;
      } else {
        shortcutsModalReturnFocus = null;
      }
      shortcutsModalOpen = true;
      renderShortcutsModal();
      if (typeof document !== "undefined") {
        const backdrop = document.getElementById("shortcuts-backdrop");
        const modal = document.getElementById("shortcuts-modal");
        const btn = document.getElementById("shortcuts-btn");
        const closeBtn = document.getElementById("shortcuts-close");
        if (backdrop) backdrop.hidden = false;
        if (modal) modal.hidden = false;
        if (btn && typeof btn.setAttribute === "function") {
          btn.setAttribute("aria-expanded", "true");
        }
        if (closeBtn && typeof closeBtn.focus === "function") {
          closeBtn.focus();
        }
      }
    }

    function closeShortcutsModal(restoreFocus) {
      if (!shortcutsModalOpen) return;
      shortcutsModalOpen = false;
      if (typeof document !== "undefined") {
        const backdrop = document.getElementById("shortcuts-backdrop");
        const modal = document.getElementById("shortcuts-modal");
        const btn = document.getElementById("shortcuts-btn");
        if (backdrop) backdrop.hidden = true;
        if (modal) modal.hidden = true;
        if (btn && typeof btn.setAttribute === "function") {
          btn.setAttribute("aria-expanded", "false");
        }
      }
      const prevFocus = shortcutsModalReturnFocus;
      shortcutsModalReturnFocus = null;
      if (restoreFocus && prevFocus && typeof prevFocus.focus === "function") {
        prevFocus.focus();
      }
    }

    function toggleShortcutsModal() {
      if (shortcutsModalOpen) {
        closeShortcutsModal(true);
      } else {
        openShortcutsModal();
      }
    }

    function bindShortcutsModalEvents() {
      if (typeof document === "undefined") return;
      const shortcutsBtn = document.getElementById("shortcuts-btn");
      if (shortcutsBtn && typeof shortcutsBtn.addEventListener === "function") {
        shortcutsBtn.addEventListener("click", () => {
          if (typeof closeMoreMenu === "function") {
            closeMoreMenu();
          }
          toggleShortcutsModal();
        });
      }
      const backdrop = document.getElementById("shortcuts-backdrop");
      if (backdrop && typeof backdrop.addEventListener === "function") {
        backdrop.addEventListener("click", (e) => {
          if (e.target === backdrop) {
            closeShortcutsModal(true);
          }
        });
      }
      const closeBtn = document.getElementById("shortcuts-close");
      if (closeBtn && typeof closeBtn.addEventListener === "function") {
        closeBtn.addEventListener("click", () => {
          closeShortcutsModal(true);
        });
      }
      renderShortcutsModal();
    }

    function navigateToSummaryPane() {
      if (openRunLogId !== null) {
        closeRunLog(false);
      }
      if (openReportKey !== null) {
        closeReport();
      }
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      setMapTab("summary");
    }

    function navigateToRunsPane() {
      if (openRunLogId !== null) {
        closeRunLog(false);
      }
      if (openReportKey !== null) {
        closeReport();
      }
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      setMapTab("runs");
    }

    function navigateToMapView(view) {
      if (openRunLogId !== null) {
        closeRunLog(false);
      }
      if (openReportKey !== null) {
        closeReport();
      }
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      switchTab(view);
    }

    function navigateToChangesPane() {
      if (openRunLogId !== null) {
        closeRunLog(false);
      }
      if (openReportKey !== null) {
        closeReport();
      }
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      setMapTab("changes");
    }

    function buildCommandPaletteItems() {
      const items = [
        {
          id: "nav-design",
          group: "Panes / Navigation",
          title: "Design",
          shortcut: "Alt+1",
          keywords: "design conversation chat mode pane",
          disabled: false,
          hint: "",
          run: () => switchMode("design")
        },
        {
          id: "nav-review",
          group: "Panes / Navigation",
          title: "Review",
          shortcut: "Alt+2",
          keywords: "review queue diff accept pane",
          disabled: false,
          hint: "",
          run: () => switchMode("review")
        },
        {
          id: "nav-activity",
          group: "Panes / Navigation",
          title: "Activity",
          shortcut: "Alt+3",
          keywords: "activity tools log pane",
          disabled: false,
          hint: "",
          run: () => switchMode("activity")
        },
        {
          id: "nav-summary",
          group: "Panes / Navigation",
          title: "View Summary",
          shortcut: "",
          keywords: "summary rolling status goal progress done next live overview inspector tab",
          disabled: false,
          hint: "",
          run: () => navigateToSummaryPane()
        },
        {
          id: "nav-runs",
          group: "Panes / Navigation",
          title: "Runs",
          shortcut: "Alt+4",
          keywords: "runs map tab drawer pane",
          disabled: false,
          hint: "",
          run: () => navigateToRunsPane()
        },
        {
          id: "nav-system",
          group: "Panes / Navigation",
          title: "System map",
          shortcut: "",
          keywords: "system map architecture modules",
          disabled: false,
          hint: "",
          run: () => navigateToMapView("system")
        },
        {
          id: "nav-data",
          group: "Panes / Navigation",
          title: "Data map",
          shortcut: "",
          keywords: "data map structures types schema",
          disabled: false,
          hint: "",
          run: () => navigateToMapView("data")
        },
        {
          id: "nav-changes",
          group: "Panes / Navigation",
          title: "Switch to Changes",
          shortcut: "Alt+5",
          keywords: "changes git diff modified uncommitted files inspector tab",
          disabled: false,
          hint: "",
          run: () => navigateToChangesPane()
        },
        {
          id: "nav-integrations",
          group: "Panes / Navigation",
          title: "Integrations",
          shortcut: "Alt+I",
          keywords: "integrations mcp servers tools oauth",
          disabled: false,
          hint: "",
          run: () => openMcpPanel()
        },
        {
          id: "action-search-conversation",
          group: "Panes / Navigation",
          title: "Search conversation",
          shortcut: isMacPlatform() ? "Cmd+Shift+F" : "Ctrl+Shift+F",
          keywords: "search find conversation chat transcript messages filter",
          disabled: false,
          hint: "",
          run: () => openChatSearch()
        },
        {
          id: "action-toggle-workspace-rail",
          group: "Panes / Navigation",
          title: "Toggle workspace rail",
          shortcut: isMacPlatform() ? "Cmd+\\" : "Ctrl+\\",
          keywords: "toggle workspace rail sidebar surfaces list",
          disabled: false,
          hint: workspaceRailOpen ? "Open" : "Hidden",
          run: () => toggleWorkspaceRail()
        },
        {
          id: "action-toggle-inspector",
          group: "Panes / Navigation",
          title: "Toggle inspector pane",
          shortcut: isMacPlatform() ? "Cmd+." : "Ctrl+.",
          keywords: "toggle inspector pane right map runs sidebar collapse expand",
          disabled: false,
          hint: inspectorCollapsed ? "Hidden" : "Open",
          run: () => toggleInspectorPane()
        },
        {
          id: "action-jump-waiting-surface",
          group: "Panes / Navigation",
          title: "Jump to waiting surface",
          shortcut: isMacPlatform() ? "Cmd+J" : "Ctrl+J",
          keywords: "jump waiting approval replied attention surface next",
          disabled: false,
          hint: "",
          run: () => jumpToNextWaitingSurface()
        },
        {
          id: "action-open-new-surface",
          group: "Panes / Navigation",
          title: "Open / start new surface",
          shortcut: isMacPlatform() ? "Cmd+Shift+O" : "Ctrl+Shift+O",
          keywords: "open start new surface folder switcher repo",
          disabled: false,
          hint: "",
          run: () => openNewSurfaceFlow()
        }
      ];

      if (hasActiveSessionWork()) {
        const isOnlyApproval = !((sessionState && sessionState.busy) || sessionBusy || shellInFlight || state.streamingShell) && hasPendingApproval();
        const cancelDisabled = !surfaceToken || cancelActiveInFlight;
        let cancelHint = "";
        if (!surfaceToken) {
          cancelHint = "Token required";
        } else if (cancelActiveInFlight) {
          cancelHint = isOnlyApproval ? "Dismissing..." : "Stopping...";
        }
        items.push({
          id: "action-cancel-active",
          group: "Session Actions",
          title: isOnlyApproval ? "Dismiss pending approval" : "Stop running turn / command",
          shortcut: "Esc",
          keywords: "stop cancel abort kill interrupt dismiss running turn shell command approval escape",
          disabled: cancelDisabled,
          hint: cancelHint,
          run: () => cancelActiveWork()
        });
      }

      const resetDisabled = !surfaceToken || sessionBusy || contextResetInFlight;
      let resetHint = "";
      if (!surfaceToken) {
        resetHint = "Token required";
      } else if (contextResetInFlight) {
        resetHint = "Resetting...";
      } else if (sessionBusy) {
        resetHint = "Busy — wait or stop turn";
      }
      items.push({
        id: "action-reset-context",
        group: "Session Actions",
        title: "Reset context",
        shortcut: "",
        keywords: "reset context clear conversation history session",
        disabled: resetDisabled,
        hint: resetHint,
        run: () => resetSessionContext()
      });

      const reloadDisabled = !surfaceToken || surfaceReloading;
      let reloadHint = "";
      if (!surfaceToken) {
        reloadHint = "Token required";
      } else if (surfaceReloading) {
        reloadHint = "Reloading...";
      }
      const modeDisabled = !surfaceToken || permissionModeInFlight;
      const modeMeta = PERMISSION_MODE_META[surfacePermissionMode] || PERMISSION_MODE_META.ask;
      let modeHint = modeMeta.label;
      if (!surfaceToken) {
        modeHint = "Token required";
      } else if (permissionModeInFlight) {
        modeHint = "Updating...";
      }
      items.push({
        id: "action-cycle-permission-mode",
        group: "Session Actions",
        title: "Cycle permission mode",
        shortcut: "Shift+Tab",
        keywords: "cycle permission mode ask trusted auto yolo approve unsandboxed commands writes mcp publish land",
        disabled: modeDisabled,
        hint: modeHint,
        run: () => cycleSurfacePermissionMode()
      });
      items.push({
        id: "action-reload-surface",
        group: "Session Actions",
        title: "Reload surface",
        shortcut: "",
        keywords: "reload restart surface binary session",
        disabled: reloadDisabled,
        hint: reloadHint,
        run: () => handleSurfaceReload()
      });

      const staleSurfacesCount = cachedRunningSurfaces.filter(
        s => isPlainObject(s) && s.stale === true
      ).length;
      if (staleSurfacesCount > 0) {
        const reloadAllDisabled = !surfaceToken || reloadAllStaleInFlight || surfaceReloading;
        let reloadAllHint = "";
        if (!surfaceToken) {
          reloadAllHint = "Token required";
        } else if (reloadAllStaleInFlight || surfaceReloading) {
          reloadAllHint = "Reloading...";
        }
        items.push({
          id: "action-reload-all-stale-surfaces",
          group: "Session Actions",
          title: "Reload all stale surfaces",
          badge: String(staleSurfacesCount),
          shortcut: "",
          keywords: "reload all stale surfaces restart update",
          disabled: reloadAllDisabled,
          hint: reloadAllHint,
          run: () => handleReloadAllStale()
        });
      }

      const healthDisabled = !surfaceToken || providerHealthInFlight;
      let healthHint = "";
      if (!surfaceToken) {
        healthHint = "Token required";
      } else if (providerHealthInFlight) {
        healthHint = "Checking...";
      }
      items.push({
        id: "action-recheck-provider-auth",
        group: "Session Actions",
        title: "Re-check provider auth",
        shortcut: "",
        keywords: "re-check recheck provider auth health token check",
        disabled: healthDisabled,
        hint: healthHint,
        run: () => checkProviderHealth(true, { notifyHealthy: true })
      });
      const notifOn = typeof isDesktopNotificationsEnabled === "function" && isDesktopNotificationsEnabled();
      const notifAvailable = typeof isNotificationApiAvailable === "function" ? isNotificationApiAvailable() : false;
      items.push({
        id: "action-toggle-desktop-notifications",
        group: "Session Actions",
        title: notifOn ? "Mute desktop notifications" : "Enable desktop notifications",
        shortcut: "",
        keywords: "desktop notifications bell mute unmute alerts attention away",
        disabled: false,
        hint: !notifAvailable ? "Unavailable" : (notifOn ? "On" : "Off"),
        run: () => {
          if (typeof toggleDesktopNotifications === "function") {
            toggleDesktopNotifications();
          }
        }
      });
      items.push({
        id: "action-keyboard-shortcuts",
        group: "Session Actions",
        title: "Keyboard shortcuts",
        shortcut: isMacPlatform() ? "Cmd+/" : "Ctrl+/",
        keywords: "keyboard shortcuts hotkeys keybindings cheat sheet help ?",
        disabled: false,
        hint: "",
        run: () => openShortcutsModal()
      });
      items.push({
        id: "action-welcome-tour",
        group: "Session Actions",
        title: "Welcome to blyte tour",
        shortcut: "",
        keywords: "welcome tour guide walkthrough onboarding help ui",
        disabled: false,
        hint: "",
        run: () => startWelcomeTour(0)
      });

      const recentShellCommands = typeof getRecentShellHistory === "function"
        ? getRecentShellHistory(PALETTE_RECENT_SHELL_LIMIT)
        : [];
      for (let i = 0; i < recentShellCommands.length; i++) {
        const entry = recentShellCommands[i];
        const quiet = typeof isQuietShellModeValue === "function"
          ? isQuietShellModeValue(entry)
          : entry.startsWith("!!");
        const command = typeof parseShellCommand === "function"
          ? parseShellCommand(entry)
          : entry.slice(quiet ? 2 : 1).trim();
        if (!command) continue;
        const displayTitle = entry.replace(/\s*\n+\s*/g, " ");
        items.push({
          id: "recent-shell-" + i,
          group: "Recent shell",
          title: displayTitle,
          shortcut: "",
          keywords: "recent shell command run " + (quiet ? "quiet !! " : "! ") + command,
          disabled: false,
          hint: quiet ? "quiet" : "shell",
          run: () => {
            if (typeof populateComposerShellCommand === "function") {
              populateComposerShellCommand(command, quiet);
            }
          }
        });
      }

      for (const s of cachedRunningSurfaces) {
        if (!isPlainObject(s) || isActiveSurfaceEntry(s)) continue;
        if (typeof s.url !== "string" || !s.url) continue;
        const name = typeof s.name === "string" && s.name ? s.name : s.url;
        const branch = typeof s.branch === "string" ? s.branch : "";
        const state = typeof s.state === "string" ? s.state : "";
        const targetUrl = s.url;
        const targetId = typeof s.id === "string" && s.id ? s.id : undefined;
        items.push({
          id: "surface-" + name,
          group: "Running Surfaces",
          title: name,
          sub: branch,
          badge: state,
          shortcut: "",
          keywords: "surface switch " + name + " " + branch + " " + state,
          disabled: false,
          hint: "",
          run: () => navigateToSurface(targetUrl, targetId)
        });
      }

      const recentStoppedSurfaces = getRecentStoppedSurfacesForPalette(PALETTE_STOPPED_SURFACES_LIMIT);
      const resumeDisabled = !surfaceToken || paletteResumeInFlight || surfaceStarting;
      let resumeHint = "";
      if (!surfaceToken) {
        resumeHint = "Token required";
      } else if (paletteResumeInFlight || surfaceStarting) {
        resumeHint = "Resuming...";
      }
      for (let i = 0; i < recentStoppedSurfaces.length; i++) {
        const s = recentStoppedSurfaces[i];
        const id = typeof s.id === "string" ? s.id.trim() : "";
        const name = typeof s.name === "string" && s.name.trim().length > 0 ? s.name.trim() : id;
        const folder = resolveStoppedSurfaceFolder(s);
        const lastMessage = typeof s.last_message === "string" ? s.last_message.trim() : "";
        const subHint = folder || lastMessage;
        const targetSurface = s;
        items.push({
          id: "resume-surface-" + (id || String(i)),
          group: "Resume surface",
          title: name,
          sub: subHint,
          badge: "Stopped",
          shortcut: "",
          keywords: "resume stopped surface " + name + " " + folder + (id ? " " + id : "") + (lastMessage ? " " + lastMessage : ""),
          disabled: resumeDisabled,
          hint: resumeHint,
          run: () => resumeStoppedSurfaceFromPalette(targetSurface)
        });
      }

      return items;
    }

    function filterCommandPaletteItems(items, query) {
      const q = String(query || "").trim().toLowerCase();
      if (!q) return items;
      const tokens = q.split(/\s+/).filter(Boolean);
      const scored = [];
      for (let i = 0; i < items.length; i++) {
        const item = items[i];
        const title = String(item.title || "").toLowerCase();
        const haystack = [
          item.group || "",
          item.title || "",
          item.sub || "",
          item.badge || "",
          item.keywords || ""
        ].join(" ").toLowerCase();
        if (!tokens.every(tok => haystack.includes(tok))) continue;
        let rank = 3;
        if (title === q) rank = 0;
        else if (title.startsWith(q)) rank = 1;
        else if (title.includes(q)) rank = 2;
        scored.push({ item, rank, index: i });
      }
      scored.sort((a, b) => (a.rank - b.rank) || (a.index - b.index));
      return scored.map(entry => entry.item);
    }

    function updateCommandPaletteActiveElement() {
      if (typeof document === "undefined") return;
      const input = document.getElementById("palette-input");
      const list = document.getElementById("palette-list");
      const activeId = commandPaletteActiveIndex >= 0 && commandPaletteActiveIndex < commandPaletteItems.length
        ? "palette-option-" + commandPaletteActiveIndex
        : "";
      if (input && typeof input.setAttribute === "function") {
        input.setAttribute("aria-activedescendant", activeId);
      }
      if (!list || typeof list.querySelectorAll !== "function") return;
      const optionEls = list.querySelectorAll("[data-palette-index]");
      for (const el of optionEls) {
        const idx = Number(el.dataset ? el.dataset.paletteIndex : el.getAttribute("data-palette-index"));
        const isActive = idx === commandPaletteActiveIndex;
        if (el.classList && typeof el.classList.toggle === "function") {
          el.classList.toggle("active", isActive);
        }
        if (typeof el.setAttribute === "function") {
          el.setAttribute("aria-selected", isActive ? "true" : "false");
        }
        if (isActive && typeof el.scrollIntoView === "function") {
          el.scrollIntoView({ block: "nearest" });
        }
      }
    }

    function renderCommandPalette() {
      const allItems = buildCommandPaletteItems();
      commandPaletteItems = filterCommandPaletteItems(allItems, commandPaletteQuery);
      if (commandPaletteItems.length === 0) {
        commandPaletteActiveIndex = -1;
      } else {
        if (commandPaletteActiveIndex < 0 || commandPaletteActiveIndex >= commandPaletteItems.length) {
          commandPaletteActiveIndex = 0;
        }
      }
      if (typeof document === "undefined") return;
      const list = document.getElementById("palette-list");
      const input = document.getElementById("palette-input");
      const activeId = commandPaletteActiveIndex >= 0 ? "palette-option-" + commandPaletteActiveIndex : "";
      if (input && typeof input.setAttribute === "function") {
        input.setAttribute("aria-activedescendant", activeId);
      }
      if (!list) return;
      if (commandPaletteItems.length === 0) {
        list.innerHTML = '<div class="palette-empty">No matching commands</div>';
        return;
      }
      let html = "";
      let lastGroup = null;
      for (let i = 0; i < commandPaletteItems.length; i++) {
        const item = commandPaletteItems[i];
        if (item.group !== lastGroup) {
          lastGroup = item.group;
          html += '<div class="palette-group-label">' + escapeHtml(item.group) + '</div>';
        }
        const isActive = i === commandPaletteActiveIndex;
        const optionId = "palette-option-" + i;
        const activeClass = isActive ? " active" : "";
        const disabledAttr = item.disabled ? ' aria-disabled="true"' : "";
        const subHtml = item.sub
          ? '<span class="palette-item-sub">' + escapeHtml(item.sub) + '</span>'
          : "";
        const hintHtml = item.hint
          ? '<span class="palette-item-hint">' + escapeHtml(item.hint) + '</span>'
          : "";
        const badgeClass = item.badge ? " palette-item-badge-" + escapeHtml(item.badge) : "";
        const badgeHtml = item.badge
          ? '<span class="palette-item-badge' + badgeClass + '">' + escapeHtml(item.badge) + '</span>'
          : "";
        const shortcutHtml = item.shortcut
          ? '<span class="palette-item-shortcut">' + escapeHtml(item.shortcut) + '</span>'
          : "";
        html += (
          '<button type="button" id="' + optionId + '" class="palette-item' + activeClass + '" role="option" aria-selected="' + (isActive ? "true" : "false") + '" data-palette-index="' + i + '" data-palette-cmd="' + escapeHtml(item.id) + '"' + disabledAttr + '>' +
            '<span class="palette-item-main">' +
              '<span class="palette-item-title">' + escapeHtml(item.title) + '</span>' +
              subHtml +
            '</span>' +
            '<span class="palette-item-right">' +
              hintHtml +
              badgeHtml +
              shortcutHtml +
            '</span>' +
          '</button>'
        );
      }
      list.innerHTML = html;
    }

    function openCommandPalette() {
      if (shortcutsModalOpen) {
        closeShortcutsModal(false);
      }
      if (typeof document !== "undefined" && document.activeElement) {
        commandPaletteReturnFocus = document.activeElement;
      } else {
        commandPaletteReturnFocus = null;
      }
      commandPaletteOpen = true;
      commandPaletteQuery = "";
      commandPaletteActiveIndex = 0;
      if (typeof document !== "undefined") {
        const backdrop = document.getElementById("palette-backdrop");
        const modal = document.getElementById("command-palette");
        const input = document.getElementById("palette-input");
        if (backdrop) backdrop.hidden = false;
        if (modal) modal.hidden = false;
        if (input) {
          input.value = "";
        }
        renderCommandPalette();
        if (input && typeof input.focus === "function") {
          input.focus();
        }
      } else {
        renderCommandPalette();
      }
      if (
        cachedRunningSurfaces.length === 0 ||
        !cachedStoppedSurfacesLoaded ||
        Date.now() - cachedSurfacesUpdatedAt >= SURFACES_POLL_MS
      ) {
        refreshSurfacesInBackground();
      }
    }

    function closeCommandPalette(restoreFocus) {
      if (!commandPaletteOpen) return;
      commandPaletteOpen = false;
      commandPaletteQuery = "";
      commandPaletteActiveIndex = 0;
      if (typeof document !== "undefined") {
        const backdrop = document.getElementById("palette-backdrop");
        const modal = document.getElementById("command-palette");
        const input = document.getElementById("palette-input");
        if (backdrop) backdrop.hidden = true;
        if (modal) modal.hidden = true;
        if (input && typeof input.setAttribute === "function") {
          input.setAttribute("aria-activedescendant", "");
        }
      }
      const prevFocus = commandPaletteReturnFocus;
      commandPaletteReturnFocus = null;
      if (restoreFocus && prevFocus && typeof prevFocus.focus === "function") {
        prevFocus.focus();
      }
    }

    function toggleCommandPalette() {
      if (commandPaletteOpen) {
        closeCommandPalette(true);
      } else {
        openCommandPalette();
      }
    }

    function moveCommandPaletteSelection(delta) {
      if (!commandPaletteOpen || commandPaletteItems.length === 0) return;
      const len = commandPaletteItems.length;
      const base = commandPaletteActiveIndex < 0 ? 0 : commandPaletteActiveIndex;
      commandPaletteActiveIndex = ((base + delta) % len + len) % len;
      updateCommandPaletteActiveElement();
    }

    function executeCommandPaletteItem(index) {
      const item = commandPaletteItems[index];
      if (!item || item.disabled) return false;
      closeCommandPalette(false);
      if (typeof item.run === "function") {
        item.run();
      }
      return true;
    }

    function preventEventDefault(e) {
      if (e && typeof e.preventDefault === "function") {
        e.preventDefault();
      }
    }

    function handleGlobalEscape(e) {
      if (shortcutsModalOpen) {
        preventEventDefault(e);
        closeShortcutsModal(true);
        return true;
      }
      if (commandPaletteOpen) {
        preventEventDefault(e);
        closeCommandPalette(true);
        return true;
      }
      if (welcomeTourOpen) {
        preventEventDefault(e);
        closeWelcomeTour(true);
        return true;
      }
      if (chatSearchOpen) {
        preventEventDefault(e);
        closeChatSearch(true);
        return true;
      }
      if (typeof slashCmdPopoverOpen !== "undefined" && slashCmdPopoverOpen) {
        preventEventDefault(e);
        if (typeof closeSlashCmdPopover === "function") {
          closeSlashCmdPopover();
        }
        return true;
      }
      if (typeof atFilePopoverOpen !== "undefined" && atFilePopoverOpen) {
        preventEventDefault(e);
        if (typeof closeAtFilePopover === "function") {
          closeAtFilePopover();
        }
        return true;
      }
      if (contextPopoverOpen) {
        preventEventDefault(e);
        closeContextPopover();
        return true;
      }
      if (moreMenuOpen) {
        preventEventDefault(e);
        closeMoreMenu();
        const moreBtn = typeof document !== "undefined" ? document.getElementById("more-menu-btn") : null;
        if (moreBtn && typeof moreBtn.focus === "function") {
          moreBtn.focus();
        }
        return true;
      }
      if (surfaceSwitcherOpen) {
        if (typeof folderCompleteOpen !== "undefined" && folderCompleteOpen) {
          preventEventDefault(e);
          if (typeof closeFolderCompletions === "function") {
            closeFolderCompletions();
          }
          return true;
        }
        preventEventDefault(e);
        closeSurfaceSwitcher();
        const btn = typeof document !== "undefined" ? document.getElementById("surface-switcher") : null;
        if (btn && typeof btn.focus === "function") {
          btn.focus();
        }
        return true;
      }
      if (typeof railStartFormOpen !== "undefined" && railStartFormOpen) {
        if (typeof folderCompleteOpen !== "undefined" && folderCompleteOpen) {
          preventEventDefault(e);
          if (typeof closeFolderCompletions === "function") {
            closeFolderCompletions();
          }
          return true;
        }
        preventEventDefault(e);
        if (typeof closeRailStartForm === "function") {
          closeRailStartForm(true);
        }
        return true;
      }
      if (mcpPanelOpen) {
        preventEventDefault(e);
        closeMcpPanel();
        return true;
      }
      if (openRunLogId !== null) {
        preventEventDefault(e);
        closeRunLog();
        return true;
      }
      if (openReportKey !== null) {
        preventEventDefault(e);
        closeReport();
        return true;
      }
      if (mapTab === "system" && selectedMapUnit !== null) {
        preventEventDefault(e);
        selectedMapUnit = null;
        applySystemHighlight();
        return true;
      }
      if (mapTab === "data" && selectedMapStructure !== null) {
        preventEventDefault(e);
        selectedMapStructure = null;
        renderAll(true);
        return true;
      }
      if (hasActiveSessionWork() && !cancelActiveInFlight && surfaceToken) {
        preventEventDefault(e);
        cancelActiveWork();
        return true;
      }
      return false;
    }

    function handleGlobalKeydown(e) {
      if (!e || e.isComposing || e.keyCode === 229) return;
      const key = typeof e.key === "string" ? e.key : "";
      const keyLower = key.toLowerCase();
      const code = typeof e.code === "string" ? e.code : "";

      if (key === "Escape") {
        handleGlobalEscape(e);
        return;
      }

      if ((key === "/" || code === "Slash") && !e.altKey && !e.shiftKey) {
        const isCmdSlash = Boolean(e.metaKey && !e.ctrlKey && isMacPlatform());
        const isCtrlSlash = Boolean(e.ctrlKey && !e.metaKey && !isMacPlatform());
        if (isCmdSlash || isCtrlSlash) {
          preventEventDefault(e);
          toggleShortcutsModal();
          return;
        }
      }

      if ((keyLower === "j" || code === "KeyJ") && !e.altKey && !e.shiftKey) {
        const isCmdJ = Boolean(e.metaKey && !e.ctrlKey && isMacPlatform());
        const isCtrlJ = Boolean(e.ctrlKey && !e.metaKey && !isMacPlatform());
        if (isCmdJ || isCtrlJ) {
          preventEventDefault(e);
          jumpToNextWaitingSurface();
          return;
        }
      }

      if ((keyLower === "o" || code === "KeyO") && e.shiftKey && !e.altKey) {
        const isCmdShiftO = Boolean(e.metaKey && !e.ctrlKey && isMacPlatform());
        const isCtrlShiftO = Boolean(e.ctrlKey && !e.metaKey && !isMacPlatform());
        if (isCmdShiftO || isCtrlShiftO) {
          preventEventDefault(e);
          openNewSurfaceFlow();
          return;
        }
      }

      if ((key === "." || code === "Period") && !e.altKey && !e.shiftKey) {
        const isCmdPeriod = Boolean(e.metaKey && !e.ctrlKey && isMacPlatform());
        const isCtrlPeriod = Boolean(e.ctrlKey && !e.metaKey && !isMacPlatform());
        if (isCmdPeriod || isCtrlPeriod) {
          preventEventDefault(e);
          toggleInspectorPane();
          return;
        }
      }

      if ((key === "\\" || code === "Backslash") && !e.altKey && !e.shiftKey && !isTextInputTarget(e.target)) {
        const isCmdBackslash = Boolean(e.metaKey && !e.ctrlKey && isMacPlatform());
        const isCtrlBackslash = Boolean(e.ctrlKey && !e.metaKey && !isMacPlatform());
        if (isCmdBackslash || isCtrlBackslash) {
          preventEventDefault(e);
          toggleWorkspaceRail();
          return;
        }
      }

      if ((keyLower === "f" || code === "KeyF") && e.shiftKey && !e.altKey) {
        const isCmdShiftF = Boolean(e.metaKey && !e.ctrlKey);
        const isCtrlShiftF = Boolean(e.ctrlKey && !e.metaKey);
        if (isCmdShiftF || isCtrlShiftF) {
          preventEventDefault(e);
          if (commandPaletteOpen) {
            closeCommandPalette(false);
          }
          openChatSearch();
          return;
        }
      }

      if (keyLower === "k" && !e.altKey && !e.shiftKey) {
        const isCmdK = Boolean(e.metaKey && !e.ctrlKey);
        const isCtrlK = Boolean(e.ctrlKey && !e.metaKey);
        if (isCmdK) {
          preventEventDefault(e);
          toggleCommandPalette();
          return;
        }
        if (isCtrlK) {
          const targetTag = e.target && typeof e.target.tagName === "string"
            ? e.target.tagName.toUpperCase()
            : "";
          if (isMacPlatform() && targetTag === "TEXTAREA") {
            return;
          }
          preventEventDefault(e);
          toggleCommandPalette();
          return;
        }
      }

      if (commandPaletteOpen) {
        if (key === "ArrowDown") {
          preventEventDefault(e);
          moveCommandPaletteSelection(1);
          return;
        }
        if (key === "ArrowUp") {
          preventEventDefault(e);
          moveCommandPaletteSelection(-1);
          return;
        }
        if (key === "Enter") {
          preventEventDefault(e);
          executeCommandPaletteItem(commandPaletteActiveIndex);
          return;
        }
        return;
      }

      if (key === "?" && !e.ctrlKey && !e.metaKey && !e.altKey && !isTextInputTarget(e.target) && !hasOtherModalOpen()) {
        preventEventDefault(e);
        toggleShortcutsModal();
        return;
      }

      if (shortcutsModalOpen) {
        return;
      }

      if (
        (keyLower === "b" || code === "KeyB") &&
        e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !e.shiftKey &&
        !hasOtherModalOpen() &&
        typeof canBackgroundActiveShell === "function" &&
        canBackgroundActiveShell()
      ) {
        preventEventDefault(e);
        if (typeof backgroundActiveShell === "function") {
          backgroundActiveShell();
        }
        return;
      }

      if (key === "/" && !e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && !isTextInputTarget(e.target) && !hasOtherModalOpen()) {
        preventEventDefault(e);
        focusComposerInput();
        return;
      }

      if (!e.ctrlKey && !e.metaKey && !e.altKey && !e.shiftKey && !isTextInputTarget(e.target) && !hasOtherModalOpen()) {
        if (key === "[" || code === "BracketLeft") {
          if (cycleRunningSurface(-1)) {
            preventEventDefault(e);
          }
          return;
        }
        if (key === "]" || code === "BracketRight") {
          if (cycleRunningSurface(1)) {
            preventEventDefault(e);
          }
          return;
        }
      }

      if (e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey && !hasOtherModalOpen()) {
        if (key === "ArrowUp" || code === "ArrowUp") {
          if (cycleRunningSurface(-1)) {
            preventEventDefault(e);
          }
          return;
        }
        if (key === "ArrowDown" || code === "ArrowDown") {
          if (cycleRunningSurface(1)) {
            preventEventDefault(e);
          }
          return;
        }
      }

      if (welcomeTourOpen && !e.altKey && !e.ctrlKey && !e.metaKey) {
        if (key === "ArrowRight") {
          preventEventDefault(e);
          stepWelcomeTour(1, false);
          return;
        }
        if (key === "ArrowLeft") {
          preventEventDefault(e);
          stepWelcomeTour(-1, false);
          return;
        }
        if (key === "Enter" && !isTextInputTarget(e.target)) {
          const targetId = e.target && typeof e.target.id === "string" ? e.target.id : "";
          if (targetId !== "tour-prev" && targetId !== "tour-close") {
            preventEventDefault(e);
            stepWelcomeTour(1, true);
            return;
          }
        }
      }

      if (e.altKey && !e.ctrlKey && !e.metaKey && !e.shiftKey && !isTextInputTarget(e.target)) {
        if (key === "1" || code === "Digit1") {
          preventEventDefault(e);
          switchMode("design");
          return;
        }
        if (key === "2" || code === "Digit2") {
          preventEventDefault(e);
          switchMode("review");
          return;
        }
        if (key === "3" || code === "Digit3") {
          preventEventDefault(e);
          switchMode("activity");
          return;
        }
        if (key === "4" || code === "Digit4") {
          preventEventDefault(e);
          navigateToRunsPane();
          return;
        }
        if (key === "5" || code === "Digit5") {
          preventEventDefault(e);
          navigateToChangesPane();
          return;
        }
        if (keyLower === "i" || code === "KeyI") {
          preventEventDefault(e);
          openMcpPanel();
          return;
        }
      }
    }

    function bindCommandPaletteEvents() {
      if (typeof document === "undefined") return;
      const backdrop = document.getElementById("palette-backdrop");
      if (backdrop && typeof backdrop.addEventListener === "function") {
        backdrop.addEventListener("click", (e) => {
          if (e.target === backdrop) {
            closeCommandPalette(true);
          }
        });
      }
      const input = document.getElementById("palette-input");
      if (input && typeof input.addEventListener === "function") {
        input.addEventListener("input", () => {
          commandPaletteQuery = input.value;
          commandPaletteActiveIndex = 0;
          renderCommandPalette();
        });
      }
      const list = document.getElementById("palette-list");
      if (list && typeof list.addEventListener === "function") {
        list.addEventListener("click", (e) => {
          const itemEl = e.target && typeof e.target.closest === "function"
            ? e.target.closest("[data-palette-index]")
            : null;
          if (!itemEl) return;
          const idx = Number(itemEl.dataset ? itemEl.dataset.paletteIndex : itemEl.getAttribute("data-palette-index"));
          if (Number.isInteger(idx)) {
            executeCommandPaletteItem(idx);
          }
        });
      }
    }

    function isLikelyAuthErrorText(msg) {
      if (typeof msg !== "string" || msg.length === 0) return false;
      const lower = msg.toLowerCase();
      return (
        lower.includes("auth") ||
        lower.includes("credential") ||
        lower.includes("invalid_grant") ||
        lower.includes("unauthenticated") ||
        lower.includes("reauth") ||
        lower.includes("gcloud") ||
        lower.includes("codex login") ||
        lower.includes("aws-sso") ||
        lower.includes("expiredtoken") ||
        lower.includes("token expired") ||
        lower.includes("401") ||
        lower.includes("403")
      );
    }

    function formatProviderHealthBadge(state) {
      const provider = state && typeof state.provider === "string" && state.provider.trim().length > 0
        ? state.provider.trim()
        : "";
      const scope = state && typeof state.scope === "string" ? state.scope.trim() : "";
      const label = provider
        ? (scope === "dispatch" ? "dispatch \u00b7 " + provider : provider)
        : (scope === "dispatch" ? "dispatch" : "");
      const status = state && typeof state.status === "string" ? state.status : "";
      if (status === "auth_expired") {
        return label ? label + " auth expired" : "Auth expired";
      }
      if (status === "connectivity_error") {
        return label ? label + " connectivity" : "Connectivity error";
      }
      if (status === "misconfigured") {
        return label ? label + " misconfigured" : "Misconfigured";
      }
      return label ? label + " health" : "Provider health";
    }

    function stopProviderReauthPolling() {
      if (providerReauthPollTimer !== null) {
        clearTimeout(providerReauthPollTimer);
        providerReauthPollTimer = null;
      }
    }

    function scheduleProviderReauthPoll() {
      if (pollingStopped || providerReauthPollTimer !== null) return;
      providerReauthPollTimer = setTimeout(async () => {
        providerReauthPollTimer = null;
        if (pollingStopped) return;
        const state = await checkProviderHealth(true);
        if (pollingStopped) return;
        if (state && state.reauth_in_progress) {
          scheduleProviderReauthPoll();
        }
      }, PROVIDER_REAUTH_POLL_MS);
    }

    function renderProviderHealthBanner() {
      if (typeof document === "undefined") return;
      const banner = document.getElementById("provider-health-banner");
      if (!banner) return;
      const badgeEl = document.getElementById("provider-health-badge");
      const msgEl = document.getElementById("provider-health-message");
      const cmdEl = document.getElementById("provider-health-remediation");
      const reauthErrEl = document.getElementById("provider-health-reauth-error");
      const reauthOutEl = document.getElementById("provider-health-reauth-output");
      const reauthBtn = document.getElementById("provider-health-reauth");
      const copyBtn = document.getElementById("provider-health-copy");
      const recheckBtn = document.getElementById("provider-health-recheck");
      const unhealthy = providerHealthState &&
        typeof providerHealthState.status === "string" &&
        providerHealthState.status !== "healthy";
      if (!unhealthy) {
        banner.hidden = true;
        if (banner.dataset) {
          banner.dataset.status = "";
          banner.dataset.scope = "";
        }
        if (badgeEl) badgeEl.textContent = "";
        if (msgEl) msgEl.textContent = "";
        if (cmdEl) {
          cmdEl.textContent = "";
          cmdEl.hidden = true;
        }
        if (reauthErrEl) {
          reauthErrEl.textContent = "";
          reauthErrEl.hidden = true;
        }
        if (reauthOutEl) {
          reauthOutEl.textContent = "";
          reauthOutEl.hidden = true;
        }
        if (reauthBtn) {
          reauthBtn.hidden = true;
          reauthBtn.disabled = false;
          reauthBtn.textContent = "Re-authenticate";
        }
        if (copyBtn) copyBtn.hidden = true;
        if (recheckBtn) {
          recheckBtn.disabled = false;
          recheckBtn.textContent = "Re-check";
        }
        return;
      }
      banner.hidden = false;
      if (banner.dataset) {
        banner.dataset.status = providerHealthState.status;
        banner.dataset.scope = typeof providerHealthState.scope === "string"
          ? providerHealthState.scope
          : "";
      }
      if (badgeEl) badgeEl.textContent = formatProviderHealthBadge(providerHealthState);
      if (msgEl) {
        const defaultMsg = providerHealthState.scope === "custom"
          ? "Authentication check failed."
          : "Provider health check failed.";
        msgEl.textContent = (typeof providerHealthState.message === "string" && providerHealthState.message.trim().length > 0)
          ? providerHealthState.message.trim()
          : defaultMsg;
      }
      const remediation = typeof providerHealthState.remediation === "string"
        ? providerHealthState.remediation.trim()
        : "";
      if (cmdEl) {
        cmdEl.textContent = remediation;
        cmdEl.hidden = remediation.length === 0;
      }
      const reauthError = typeof providerHealthState.reauth_error === "string"
        ? providerHealthState.reauth_error.trim()
        : "";
      if (reauthErrEl) {
        reauthErrEl.textContent = reauthError;
        reauthErrEl.hidden = reauthError.length === 0;
      }
      const reauthOutput = typeof providerHealthState.reauth_output === "string"
        ? providerHealthState.reauth_output.trim()
        : "";
      if (reauthOutEl) {
        if (reauthOutput.length > 0) {
          reauthOutEl.innerHTML = linkifyPlainText(reauthOutput);
          reauthOutEl.hidden = false;
        } else {
          reauthOutEl.textContent = "";
          reauthOutEl.hidden = true;
        }
      }
      const canReauth = Boolean(providerHealthState.can_reauth);
      const waitingForReauth = providerReauthStarting || Boolean(providerHealthState.reauth_in_progress);
      if (reauthBtn) {
        reauthBtn.hidden = !canReauth;
        reauthBtn.disabled = waitingForReauth;
        reauthBtn.textContent = waitingForReauth ? "Waiting for sign-in\u2026" : "Re-authenticate";
      }
      if (copyBtn) {
        copyBtn.hidden = remediation.length === 0;
      }
      if (recheckBtn) {
        recheckBtn.disabled = providerHealthInFlight;
        recheckBtn.textContent = providerHealthInFlight ? "Checking..." : "Re-check";
      }
    }

    async function startProviderReauth() {
      if (pollingStopped || !surfaceToken || typeof fetch !== "function") {
        return false;
      }
      if (providerReauthStarting || (providerHealthState && providerHealthState.reauth_in_progress)) {
        return false;
      }
      const reqGen = surfaceSwitchGeneration;
      const provider = providerHealthState && typeof providerHealthState.provider === "string"
        ? providerHealthState.provider.trim()
        : "";
      providerReauthStarting = true;
      if (providerHealthState) {
        providerHealthState = Object.assign({}, providerHealthState, {
          reauth_in_progress: true,
          reauth_error: null
        });
      }
      renderProviderHealthBanner();
      const body = provider ? { provider } : {};
      try {
        const res = await authFetch("/api/health/provider/reauth", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(body)
        });
        if (reqGen !== surfaceSwitchGeneration) return false;
        if (res.status === 409) {
          scheduleProviderReauthPoll();
          return true;
        }
        if (!res.ok) {
          let errMsg = "Re-authentication failed (" + res.status + ").";
          try {
            const payload = await res.json();
            if (payload && typeof payload.error === "string" && payload.error.trim().length > 0) {
              errMsg = payload.error.trim();
            }
          } catch (_err) {
          }
          if (reqGen !== surfaceSwitchGeneration) return false;
          if (providerHealthState) {
            providerHealthState = Object.assign({}, providerHealthState, {
              reauth_in_progress: false,
              reauth_error: errMsg
            });
          }
          stopProviderReauthPolling();
          return false;
        }
        scheduleProviderReauthPoll();
        return true;
      } catch (_err) {
        if (reqGen !== surfaceSwitchGeneration) return false;
        if (providerHealthState) {
          providerHealthState = Object.assign({}, providerHealthState, {
            reauth_in_progress: false,
            reauth_error: "Failed to start re-authentication."
          });
        }
        stopProviderReauthPolling();
        return false;
      } finally {
        if (reqGen === surfaceSwitchGeneration) {
          providerReauthStarting = false;
          renderProviderHealthBanner();
        }
      }
    }

    async function copyProviderHealthRemediation() {
      const remediation = providerHealthState && typeof providerHealthState.remediation === "string"
        ? providerHealthState.remediation.trim()
        : "";
      if (!remediation) return false;
      let copied = false;
      try {
        if (typeof navigator !== "undefined" && navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
          await navigator.clipboard.writeText(remediation);
          copied = true;
        }
      } catch (_err) {
        copied = false;
      }
      if (typeof document !== "undefined") {
        const copyBtn = document.getElementById("provider-health-copy");
        if (copyBtn && copied) {
          copyBtn.textContent = "Copied";
          if (providerHealthCopyTimer !== null) {
            clearTimeout(providerHealthCopyTimer);
          }
          providerHealthCopyTimer = setTimeout(() => {
            providerHealthCopyTimer = null;
            if (copyBtn) copyBtn.textContent = "Copy";
          }, 1500);
        }
      }
      return copied;
    }

    async function checkProviderHealth(force, options) {
      if (pollingStopped || !surfaceToken || typeof fetch !== "function") {
        return null;
      }
      const reqGen = surfaceSwitchGeneration;
      if (providerHealthInFlight && providerHealthGeneration === reqGen) {
        return providerHealthState;
      }
      providerHealthInFlight = true;
      providerHealthGeneration = reqGen;
      providerHealthLastCheckedAt = Date.now();
      renderProviderHealthBanner();
      const url = force ? "/api/health/provider?force=1" : "/api/health/provider";
      const reportCheckError = (errMsg) => {
        if (!force || reqGen !== surfaceSwitchGeneration) return;
        if (providerHealthState && providerHealthState.status !== "healthy") {
          providerHealthState = Object.assign({}, providerHealthState, {
            reauth_error: errMsg
          });
        }
        if (typeof showStatusToast === "function") {
          showStatusToast(errMsg);
        }
      };
      try {
        const res = await authFetch(url);
        if (reqGen !== surfaceSwitchGeneration || pollingStopped) {
          return providerHealthState;
        }
        if (res.status === 403) {
          clearSurfaceToken();
          reportCheckError("Provider health check failed: missing or invalid surface token");
          return providerHealthState;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, url);
          if (reqGen !== surfaceSwitchGeneration) return providerHealthState;
          reportCheckError(errMsg);
          return providerHealthState;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return providerHealthState;
          reportCheckError(url + " returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return providerHealthState;
        }
        if (reqGen !== surfaceSwitchGeneration) return providerHealthState;
        if (!isPlainObject(data) || typeof data.status !== "string") {
          reportCheckError(url + " returned an unexpected response");
          return providerHealthState;
        }
        providerHealthState = {
          status: data.status,
          provider: typeof data.provider === "string" ? data.provider : "",
          scope: typeof data.scope === "string" ? data.scope : "",
          message: typeof data.message === "string" ? data.message : "",
          remediation: typeof data.remediation === "string" ? data.remediation : "",
          can_reauth: Boolean(data.can_reauth),
          reauth_in_progress: Boolean(data.reauth_in_progress),
          reauth_error: typeof data.reauth_error === "string" && data.reauth_error.trim().length > 0
            ? data.reauth_error.trim()
            : null
        };
        if (providerHealthState.reauth_in_progress) {
          scheduleProviderReauthPoll();
        } else if (!providerReauthStarting) {
          stopProviderReauthPolling();
        }
        if (options && options.notifyHealthy && providerHealthState.status === "healthy") {
          const providerLabel = providerHealthState.provider || "provider";
          showStatusToast("Provider auth healthy (" + providerLabel + ")");
        }
        return providerHealthState;
      } catch (err) {
        if (reqGen === surfaceSwitchGeneration) {
          reportCheckError("Provider health check failed: " + (err && err.message ? err.message : String(err)));
        }
        return providerHealthState;
      } finally {
        if (providerHealthGeneration === reqGen) {
          providerHealthInFlight = false;
          providerHealthGeneration = null;
          renderProviderHealthBanner();
        }
      }
    }
