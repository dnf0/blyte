    const NO_FILES_GROUP = "no files changed";
    const RESEARCH_GROUP = "research reports";
    const IN_PROGRESS_GROUP = "in progress";
    const RETRY_DELAYS_MS = [1000, 2000, 4000, 8000];
    let DEFAULT_FETCH_TIMEOUT_MS = 15000;
    let LONG_POLL_FETCH_TIMEOUT_MS = 35000;
    let REFETCH_BACKOFF_MS = 1000;
    const RUNS_POLL_MS = 5000;
    const SURFACES_POLL_MS = 15000;
    const PROVIDER_HEALTH_POLL_MS = 60000;
    const OPTIMISTIC_SETTLED_TTL_MS = 30000;
    const MCP_POLL_MS = 2000;

    const MCP_PRESETS = {
      notion: { name: "notion", url: "https://mcp.notion.com/mcp", label: "Notion" },
      slack: { name: "slack", url: "https://mcp.slack.com/mcp", label: "Slack" },
    };

    const RELOAD_POLL_MS = 250;
    const RELOAD_TIMEOUT_MS = 20000;
    const VALID_SURFACE_STATES = new Set(["idle", "working", "approval", "replied"]);
    let sessionState = null;
    let hostSurfaceId = null;
    let activeSurfaceId = null;
    let surfaceSwitchGeneration = 0;
    let activeSurfaceAbortController = null;
    let hasAppliedInitialSession = false;
    let knownBootId = null;
    let knownVersion = null;
    let hostKnownBootId = null;
    let hostKnownVersion = null;
    let surfaceStale = false;
    let surfaceReloading = false;
    let pageReloadTriggered = false;
    let modelsList = [];
    let modelsLoadError = null;
    let modelsUnavailable = [];
    let lastTurnContext = null;
    const CONTEXT_RING_RADIUS = 7;
    const CONTEXT_RING_CIRCUMFERENCE = 2 * Math.PI * CONTEXT_RING_RADIUS;
    let sessionBusy = false;
    let cancelActiveInFlight = false;
    let waitingReplyUnseen = false;
    let pendingApprovalFromSession = false;
    let lastSeqSeen = 0;
    let initialEventsLoaded = false;
    let surfaceSwitcherOpen = false;
    let moreMenuOpen = false;
    const WORKSPACE_RAIL_STORAGE_KEY = "blyte.workspaceRailOpen";
    let workspaceRailOpen = false;
    let workspaceRailMemoryPref = false;
    let workspaceRailTouched = false;
    const INSPECTOR_COLLAPSED_STORAGE_KEY = "blyte.inspectorCollapsed";
    let inspectorCollapsed = false;
    let inspectorCollapsedMemoryPref = false;
    let inspectorCollapsedTouched = false;
    const CHAT_JUMP_LATEST_THRESHOLD_PX = 120;
    let chatJumpLatestVisible = false;
    let chatJumpLatestUnread = false;
    let surfaceSwitcherReqId = 0;
    let surfacesPollTimer = null;
    let surfaceStarting = false;
    let surfaceStartFolderValue = "";
    let surfaceStartError = "";
    let surfaceStartConfirmFolder = null;
    let surfaceStartConfirmPath = "";
    let surfaceStartControls = null;
    let railStartFormOpen = false;
    let railStartControls = null;
    const FOLDER_COMPLETE_DEBOUNCE_MS = 80;
    let folderCompleteReqId = 0;
    let folderCompleteDebounceTimer = null;
    let folderCompleteMatches = [];
    let folderCompleteCommonPrefix = null;
    let folderCompleteActiveIndex = -1;
    let folderCompleteOpen = false;
    let folderCompleteQuery = "";
    let folderCompleteExplicitSelection = false;
    let surfaceStopConfirming = false;
    const surfaceStopStates = new Map();
    let reloadAllStaleInFlight = false;
    let reloadAllStaleSummary = "";
    let cachedRunningSurfaces = [];
    let cachedSurfacesUpdatedAt = 0;
    let lastSurfaceSwitcherStopped = [];
    let lastSurfaceSwitcherFolders = [];
    const PEER_LINK_ACTIVE_SECS = 30 * 60;
    const PEER_LINK_RECENT_SECS = 4 * 60 * 60;
    let commandPaletteOpen = false;
    let commandPaletteQuery = "";
    let commandPaletteActiveIndex = 0;
    let commandPaletteItems = [];
    let commandPaletteReturnFocus = null;
    let shortcutsModalOpen = false;
    let shortcutsModalReturnFocus = null;
    let chatSearchOpen = false;
    let chatSearchQuery = "";
    let chatSearchMatches = [];
    let chatSearchActiveIndex = -1;
    let chatSearchReturnFocus = null;
    let statusToastTimer = null;
    const PERMISSION_MODES = ["ask", "trusted", "auto"];
    const PERMISSION_MODE_META = {
      ask: {
        label: "Ask",
        tooltip: "Ask: prompts before unsandboxed commands, writes, MCP tools, publish, and land (Shift+Tab to cycle)",
      },
      trusted: {
        label: "Trusted",
        tooltip: "Trusted: auto-approves workspace writes, repo commands, and read-only tools; still asks for publish, land, and risky actions (Shift+Tab to cycle)",
      },
      auto: {
        label: "Auto",
        tooltip: "Auto (YOLO): auto-approves unsandboxed commands, writes, MCP tools, publish, and land on direct user turns (Shift+Tab to cycle)",
      },
    };
    let surfacePermissionMode = "ask";
    let surfaceYoloEnabled = false;
    let permissionModeInFlight = false;
    let mcpServers = [];
    let mcpPanelOpen = false;
    let mcpError = "";
    let mcpPollTimer = null;
    let mcpFetchInFlight = false;
    const openMcpToolLists = new Set();
    const openMcpOAuthEditors = new Set();
    const mcpOAuthDrafts = new Map();
    const mcpBusyServers = new Set();
    const mcpPendingAuthUrls = new Map();
    let lastRenderedMcpListKey = null;
    const seenSeqs = new Set();
    const composerHistory = [];
    const composerHistorySeqs = new Set();
    let composerHistoryIndex = -1;
    let composerHistoryDraft = "";
    const SHELL_HISTORY_STORAGE_KEY = "blyte.shellHistory";
    const SHELL_HISTORY_MAX_ENTRIES = 50;
    const PALETTE_RECENT_SHELL_LIMIT = 8;
    let shellHistoryMemory = [];
    let composerHistorySeedLength = 0;
    const queuedUserSeqs = [];
    const openToolsByName = new Map();
    const approvalsById = new Map();
    let nextReplyId = 0;
    let activeReply = null;
    const queuedReplies = [];
    let liveRuns = { generated_at: 0, repo: "", running: [], runs: [], skipped: [] };
    let allGroups = [];
    let runsError = "";
    let runsFetchInFlight = false;
    let runsFetchGeneration = null;
    let runsRefetchNeeded = false;
    let runsRefetchTimer = null;
    let runsPollTimer = null;
    let eventsPollRunning = false;
    let eventsPollGeneration = null;
    let mcpFetchGeneration = null;
    let providerHealthGeneration = null;

    const state = {
      streamingDraft: null,
      streamingShell: null,
      backgroundShells: new Map(),
      surfacesList: [],
    };

    const STREAM_RECONNECT_DELAYS_MS = [500, 1000, 2000, 5000, 10000];
    let sessionStreamSource = null;
    let sessionStreamReconnectTimer = null;
    let sessionStreamReconnectAttempt = 0;
    let streamingDraftFrameId = null;
    let streamingDraftPendingRender = false;
    let streamingDraftEl = null;
    let streamingShellFrameId = null;
    let streamingShellThrottleTimer = null;
    let streamingShellLastRenderAt = 0;
    let streamingShellRenderedKey = null;
    let streamingShellRenderedOutput = "";
    let streamingShellPendingRender = false;
    let streamingShellEl = null;
    const backgroundShellEls = new Map();
    const backgroundShellRenderedKeys = new Map();
    const backgroundShellRenderedOutputs = new Map();
    let backgroundShellFrameId = null;
    let backgroundShellThrottleTimer = null;
    let backgroundShellLastRenderAt = 0;
    let backgroundShellPendingRender = false;
    let backgroundActiveShellInFlight = false;
    const killBackgroundShellInFlight = new Set();
    let streamingDraftTurnEndRefreshInFlight = false;
    let streamingDraftTurnEndRefreshGeneration = null;
    let streamingDraftTurnEndRefreshNeeded = false;
    let liveRequests = [];
    let requestsError = "";
    let requestsFetchInFlight = false;
    let requestsFetchGeneration = null;
    let requestsRefetchNeeded = false;
    let requestsRefetchTimer = null;
    let requestsPollTimer = null;
    const requestArchiveInFlight = new Set();
    const requestCardErrors = new Map();
    let activeRequestsExpanded = true;
    let lastRequestsSig = "";
    let serverLost = false;
    let mode = "design";
    let focusedGroup = null;
    const openDetails = new Set();
    const runDiffs = new Map();
    const REVIEW_ASK_TIMEOUT_MS = 90000;
    const reviewAskThreads = new Map();
    const reviewAskDrafts = new Map();
    const reviewAskInFlight = new Map();
    const reviewAskErrors = new Map();
    let reviewAskReqSeq = 0;
    const pendingNoteAction = new Map();
    const noteDrafts = new Map();
    const noteErrors = new Map();
    const cardErrors = new Map();
    const decisionInFlight = new Map();
    const acceptAllCleanInFlight = new Set();
    let alreadyMergedOpen = false;
    let dismissAllMergedInFlight = false;
    const pendingUndoConfirm = new Set();
    const undoInFlight = new Set();
    const undoResults = new Map();
    let lastQueueSig = "";
    let lastMapSig = "";
    let mapTab = "runs";
    let mapView = "system";
    let mapWide = false;
    let mapState = null;
    let mapLoadSeq = 0;
    let gitChangesState = null;
    let gitChangesLoadSeq = 0;
    let gitChangesLoadGeneration = null;
    let gitChangesRefreshPromise = null;
    let gitChangesRefreshGeneration = null;
    let gitChangesCount = null;
    const gitChangesExpandedPaths = new Set();
    const gitChangesDiffs = new Map();
    function createInitialSurfaceSummaryState() {
      return {
        status: "idle",
        data: null,
        error: "",
        inFlight: false,
        inFlightGen: null,
        refreshing: false,
        refreshQueued: false,
        refreshError: "",
        lastKnownUpdatedAt: null,
        loadSeq: 0,
      };
    }
    let surfaceSummaryState = createInitialSurfaceSummaryState();
    let openMapGroup = null;
    let selectedMapUnit = null;
    let selectedMapStructure = null;
    let showAllStructures = false;
    let mapNotesOpen = false;
    let lastSystemSig = "";
    let lastDataSig = "";
    let lastMetaSig = "";
    let renderedSysEdges = [];
    const openMapDetailDiffs = new Set();
    let openReportKey = null;
    let lastReportReaderKey = null;
    let reportReaderError = "";
    const RUN_LOG_POLL_MS = 1800;
    let openRunLogId = null;
    let openRunLogKey = null;
    let openRunLogGroup = null;
    let openRunLogMeta = null;
    let openRunLogSnapshot = null;
    let openRunLogError = "";
    let openRunLogLoading = false;
    let runLogPollTimer = null;
    let runLogRequestSeq = 0;
    let telemetryLastSeq = 0;

    let liveTelemetry = {
      cachedTokens: null,
      inputTokens: null,
      cacheHitPct: null,
      sessionInputTokens: 0,
      sessionCachedTokens: 0,
      sessionCacheHitPct: null,
      lastTtftMs: null,
      avgTtftMs: null,
      ttftSamples: 0,
      ttftSumMs: 0,
      hasData: false,
    };

    const optimisticDecisionKeys = new Map();
    let runsDecisionEpoch = 0;
    let decisionHeaderError = "";
    const PROVIDER_REAUTH_POLL_MS = 2000;
    let providerHealthState = null;
    let providerHealthInFlight = false;
    let providerHealthLastCheckedAt = 0;
    let providerHealthCopyTimer = null;
    let providerReauthStarting = false;
    let providerReauthPollTimer = null;
    const attachedReports = [];
    const pendingAttachments = [];
    const pendingPastes = new Map();
    let nextPasteNumber = 0;
    let uploadsInFlight = 0;
    let dragDepth = 0;
    const userMessageDataBySeq = new Map();
    const activeObjectUrlsBySeq = new Map();
    const imageLoadSeqByMsgSeq = new Map();

    function pasteLineCount(text) {
      if (typeof text !== "string" || text.length === 0) return 0;
      return text.split(/\r\n|\r|\n/).length;
    }

    function needsPasteMarker(text) {
      if (typeof text !== "string" || text.length === 0) return false;
      return text.length > 800 || pasteLineCount(text) >= 5;
    }

    function pasteMarker(n, text) {
      return "[Pasted text #" + n + " +" + pasteLineCount(text) + " lines]";
    }

    function imageMarker(n) {
      return "[Image #" + n + "]";
    }

    function fileMarker(name) {
      return "[File " + name + "]";
    }

    function formatAttachmentSize(bytes) {
      if (bytes < 1024) return bytes + " B";
      if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KiB";
      return (bytes / (1024 * 1024)).toFixed(1) + " MiB";
    }

    function isValidAttachmentMeta(item) {
      return (
        isPlainObject(item) &&
        typeof item.id === "string" && item.id.length > 0 &&
        typeof item.name === "string" && item.name.length > 0 &&
        typeof item.mime_type === "string" && item.mime_type.length > 0 &&
        typeof item.size === "number" && Number.isFinite(item.size) && item.size >= 0 &&
        typeof item.image === "boolean"
      );
    }

    function isValidPasteEntry(item) {
      return (
        isPlainObject(item) &&
        typeof item.n === "number" && Number.isInteger(item.n) && item.n >= 1 &&
        typeof item.text === "string"
      );
    }

    function isValidOptionalAttachments(entry) {
      if (!hasOwn(entry, "attachments") || entry.attachments === undefined) return true;
      return Array.isArray(entry.attachments) && entry.attachments.every(isValidAttachmentMeta);
    }

    function isValidOptionalPastes(entry) {
      if (!hasOwn(entry, "pastes") || entry.pastes === undefined) return true;
      return Array.isArray(entry.pastes) && entry.pastes.every(isValidPasteEntry);
    }

    function buildOutgoingMessageText(rawText, attachments) {
      let text = rawText;
      let imgIndex = 0;
      for (const att of attachments) {
        const marker = att.image ? imageMarker(++imgIndex) : fileMarker(att.name);
        if (!text.includes(marker)) {
          text = text.length > 0 ? text + "\n" + marker : marker;
        }
      }
      return text;
    }

    function escapeHtml(str) {
      return String(str)
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;")
        .replace(/>/g, "&gt;")
        .replace(/\x22/g, "&quot;")
        .replace(/\x27/g, "&#39;");
    }

    function isSafeLinkUrl(url) {
      if (typeof url !== "string") return false;
      if (!/^https?:\/\/[^\s/?#]+[^\s]*$/i.test(url)) return false;
      if (/[\u0000-\u001f\u007f<>]/.test(url)) return false;
      return true;
    }

    function isClosingUnmatched(str, openCh, closeCh) {
      let depth = 0;
      for (let k = str.length - 1; k >= 0; k--) {
        if (str[k] === closeCh) depth += 1;
        else if (str[k] === openCh) {
          depth -= 1;
          if (depth === 0) return false;
        }
      }
      return true;
    }

    function trimTrailingUrlPunctuation(candidate) {
      let url = candidate;
      while (url.length > 0) {
        const last = url[url.length - 1];
        if (
          last === "." ||
          last === "," ||
          last === ";" ||
          last === ":" ||
          last === "!" ||
          last === "?" ||
          last === "'"
        ) {
          url = url.slice(0, -1);
          continue;
        }
        if (last === ")" && isClosingUnmatched(url, "(", ")")) {
          url = url.slice(0, -1);
          continue;
        }
        if (last === "]" && isClosingUnmatched(url, "[", "]")) {
          url = url.slice(0, -1);
          continue;
        }
        if (last === "}" && isClosingUnmatched(url, "{", "}")) {
          url = url.slice(0, -1);
          continue;
        }
        break;
      }
      return url;
    }

    function renderExternalLink(url, labelHtml) {
      return '<a class="msg-link" href="' + escapeHtml(url) + '" target="_blank" rel="noopener noreferrer">' + labelHtml + "</a>";
    }

    function matchMarkdownLink(raw, startIdx) {
      if (raw[startIdx] !== "[" || (startIdx > 0 && raw[startIdx - 1] === "!")) {
        return null;
      }
      const closeBracket = raw.indexOf("]", startIdx + 1);
      if (closeBracket <= startIdx + 1 || raw[closeBracket + 1] !== "(") {
        return null;
      }
      let depth = 1;
      let p = closeBracket + 2;
      while (p < raw.length && depth > 0) {
        if (raw[p] === "(") depth += 1;
        else if (raw[p] === ")") depth -= 1;
        if (depth > 0) p += 1;
      }
      const closeParen = depth === 0 ? p : -1;
      if (closeParen <= closeBracket + 2) {
        return null;
      }
      const label = raw.slice(startIdx + 1, closeBracket);
      let url = raw.slice(closeBracket + 2, closeParen).trim();
      if (url.length === 0 || label.includes("[")) {
        return null;
      }
      if (url.startsWith("<") && url.endsWith(">") && url.length > 2) {
        url = url.slice(1, -1).trim();
      }
      return { label, url, nextIdx: closeParen + 1 };
    }

    function matchAngleAutolink(raw, startIdx) {
      if (raw[startIdx] !== "<") return null;
      const closeAngle = raw.indexOf(">", startIdx + 1);
      if (closeAngle <= startIdx + 1) return null;
      const candidate = raw.slice(startIdx + 1, closeAngle);
      if (!isSafeLinkUrl(candidate)) return null;
      return { url: candidate, nextIdx: closeAngle + 1 };
    }

    function matchBareUrl(raw, startIdx) {
      if (startIdx > 0 && /[A-Za-z0-9_]/.test(raw[startIdx - 1])) {
        return null;
      }
      const slice = raw.slice(startIdx);
      const m = /^https?:\/\/[^\s<>\x22\x60]+/i.exec(slice);
      if (!m) return null;
      const url = trimTrailingUrlPunctuation(m[0]);
      if (!isSafeLinkUrl(url)) return null;
      return { url, nextIdx: startIdx + url.length };
    }

    function linkifyPlainText(raw) {
      let out = "";
      let plain = "";
      const flush = () => {
        if (plain.length > 0) {
          out += escapeHtml(plain);
          plain = "";
        }
      };
      let i = 0;
      while (i < raw.length) {
        if ((i === 0 || raw[i - 1] === "\n") && raw.startsWith("```", i)) {
          const lineEnd = raw.indexOf("\n", i + 3);
          if (lineEnd !== -1) {
            let closeStart = -1;
            let scan = lineEnd + 1;
            while (scan < raw.length) {
              const nextNl = raw.indexOf("\n", scan);
              const segEnd = nextNl === -1 ? raw.length : nextNl;
              if (/^\x60{3}\s*$/.test(raw.slice(scan, segEnd))) {
                closeStart = segEnd;
                break;
              }
              if (nextNl === -1) break;
              scan = nextNl + 1;
            }
            const endIdx = closeStart === -1 ? raw.length : closeStart;
            flush();
            out += escapeHtml(raw.slice(i, endIdx));
            i = endIdx;
            continue;
          }
        }
        if (raw[i] === "`") {
          let tickEnd = i;
          while (tickEnd < raw.length && raw[tickEnd] === "`") tickEnd += 1;
          const fence = raw.slice(i, tickEnd);
          const closeIdx = raw.indexOf(fence, tickEnd);
          if (closeIdx > tickEnd) {
            flush();
            out += escapeHtml(raw.slice(i, closeIdx + fence.length));
            i = closeIdx + fence.length;
            continue;
          }
        }
        const mdLink = matchMarkdownLink(raw, i);
        if (mdLink) {
          flush();
          if (isSafeLinkUrl(mdLink.url)) {
            out += renderExternalLink(mdLink.url, escapeHtml(mdLink.label));
          } else {
            out += escapeHtml(raw.slice(i, mdLink.nextIdx));
          }
          i = mdLink.nextIdx;
          continue;
        }
        const autoLink = matchAngleAutolink(raw, i);
        if (autoLink) {
          flush();
          out += renderExternalLink(autoLink.url, escapeHtml(autoLink.url));
          i = autoLink.nextIdx;
          continue;
        }
        const bareLink = matchBareUrl(raw, i);
        if (bareLink) {
          flush();
          out += renderExternalLink(bareLink.url, escapeHtml(bareLink.url));
          i = bareLink.nextIdx;
          continue;
        }
        plain += raw[i];
        i += 1;
      }
      flush();
      return out;
    }

    function isPlainObject(v) {
      return v !== null && typeof v === "object" && !Array.isArray(v);
    }

    function hasOwn(obj, key) {
      return Object.prototype.hasOwnProperty.call(obj, key);
    }

    function isTimestamp(v) {
      return typeof v === "string" || (typeof v === "number" && Number.isFinite(v));
    }

    const TOKEN_HEADER = "X-Blyte-Token";
    const TOKEN_STORAGE_KEY = "blyte.surface.token";
    const MISSING_TOKEN_MSG = "Cannot send until this page is opened from the URL blyte printed.";
    const OPEN_CODE_REFUSED_MSG = "This link has been used or has expired. Run blyte open <name> to open this surface.";
    let surfaceToken = null;
    let openCodeRefused = false;

    function requireSessionStorage(op) {
      if (!window.sessionStorage) {
        throw new Error("window.sessionStorage is unavailable for " + op);
      }
      return window.sessionStorage;
    }

    function storeSurfaceToken(token) {
      if (typeof window === "undefined") return;
      requireSessionStorage("storeSurfaceToken").setItem(TOKEN_STORAGE_KEY, token);
      if (window.localStorage && typeof window.localStorage.setItem === "function") {
        window.localStorage.setItem(TOKEN_STORAGE_KEY, token);
      }
    }

    function readHashParam(name) {
      if (typeof window === "undefined") return null;
      try {
        const rawHash = window.location && window.location.hash
          ? window.location.hash.replace(/^#/, "")
          : "";
        if (!rawHash) return null;
        const params = new URLSearchParams(rawHash);
        if (!params.has(name)) return null;
        const value = params.get(name);
        return typeof value === "string" && value.trim() ? value.trim() : null;
      } catch (_) {
        return null;
      }
    }

    function updateSurfaceHash(surfaceId) {
      if (typeof window === "undefined" || !window.location) return;
      if (!window.history || typeof window.history.replaceState !== "function") return;
      try {
        const rawHash = window.location.hash ? window.location.hash.replace(/^#/, "") : "";
        const params = new URLSearchParams(rawHash);
        if (surfaceId && hostSurfaceId && surfaceId !== hostSurfaceId) {
          params.set("surface", surfaceId);
        } else {
          params.delete("surface");
        }
        const nextHash = params.toString();
        const pathname = window.location.pathname || "/";
        const search = window.location.search || "";
        const nextUrl = pathname + search + (nextHash ? "#" + nextHash : "");
        window.history.replaceState(null, "", nextUrl);
      } catch (_) {
      }
    }

    function getEffectiveActiveSurfaceId() {
      if (typeof activeSurfaceId === "string" && activeSurfaceId) return activeSurfaceId;
      if (typeof hostSurfaceId === "string" && hostSurfaceId) return hostSurfaceId;
      return null;
    }

    function isViewingProxiedSurface() {
      return Boolean(activeSurfaceId && hostSurfaceId && activeSurfaceId !== hostSurfaceId);
    }

    function isActiveSurfaceEntry(s) {
      if (!isPlainObject(s)) return false;
      const effId = getEffectiveActiveSurfaceId();
      if (effId && typeof s.id === "string" && s.id) {
        return s.id === effId;
      }
      return Boolean(s.current);
    }

    function normalizeSurfacesForActiveView(surfaces) {
      if (!Array.isArray(surfaces)) return [];
      const effId = getEffectiveActiveSurfaceId();
      if (!effId) {
        return surfaces.slice();
      }
      return surfaces.map(s => {
        if (!isPlainObject(s)) return s;
        return Object.assign({}, s, { current: isActiveSurfaceEntry(s) });
      });
    }

    function isHostGlobalApiPath(path) {
      if (typeof path !== "string") return true;
      const pathname = path.split("?")[0].split("#")[0];
      if (!pathname.startsWith("/api/")) return true;
      if (pathname === "/api/open") return true;
      if (pathname === "/api/surfaces" || pathname.startsWith("/api/surfaces/")) return true;
      if (pathname === "/api/folders" || pathname.startsWith("/api/folders/")) return true;
      if (pathname.startsWith("/api/proxy/")) return true;
      return false;
    }

    function apiUrl(path) {
      if (typeof path !== "string") return path;
      if (!activeSurfaceId || activeSurfaceId === hostSurfaceId) {
        return path;
      }
      if (isHostGlobalApiPath(path)) {
        return path;
      }
      return "/api/proxy/" + encodeURIComponent(activeSurfaceId) + path;
    }

    function buildAuthHeaders(extra, resolvedUrl) {
      const headers = Object.assign({}, extra || {});
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
        if (typeof resolvedUrl === "string" && resolvedUrl.startsWith("/api/proxy/")) {
          headers["Authorization"] = "Bearer " + surfaceToken;
        }
      }
      return headers;
    }

    function isPerSurfaceApiPath(resolvedUrl) {
      if (typeof resolvedUrl !== "string") return false;
      const pathname = resolvedUrl.split("?")[0].split("#")[0];
      if (!pathname.startsWith("/api/")) return false;
      if (pathname === "/api/open") return false;
      if (pathname === "/api/surfaces" || pathname.startsWith("/api/surfaces/")) return false;
      if (pathname === "/api/folders" || pathname.startsWith("/api/folders/")) return false;
      return true;
    }

    function shouldAttachSurfaceSignal(resolvedUrl, options) {
      if (options) {
        if (options.hostGlobal === true || options.perSurface === false) {
          return false;
        }
        if (options.perSurface === true) {
          return true;
        }
      }
      return isPerSurfaceApiPath(resolvedUrl);
    }

    function resolveFetchTimeoutMs(resolvedUrl, options) {
      if (options && typeof options.timeoutMs === "number" && Number.isFinite(options.timeoutMs)) {
        return options.timeoutMs > 0 ? options.timeoutMs : 0;
      }
      if (typeof resolvedUrl === "string" && resolvedUrl.includes("wait_ms=")) {
        const match = resolvedUrl.match(/[?&]wait_ms=(\d+)/);
        if (!match || Number(match[1]) > 0) {
          return LONG_POLL_FETCH_TIMEOUT_MS;
        }
      }
      return DEFAULT_FETCH_TIMEOUT_MS;
    }

    function ensureActiveSurfaceAbortController() {
      if (!activeSurfaceAbortController && typeof AbortController === "function") {
        activeSurfaceAbortController = new AbortController();
      }
      return activeSurfaceAbortController;
    }

    function getSurfaceAbortSignal(resolvedUrl, options) {
      if (!shouldAttachSurfaceSignal(resolvedUrl, options)) {
        return null;
      }
      const controller = pollingStopped
        ? activeSurfaceAbortController
        : ensureActiveSurfaceAbortController();
      return controller && controller.signal ? controller.signal : null;
    }

    function stripInternalFetchOptions(options) {
      if (!options || typeof options !== "object") return undefined;
      const clean = {};
      for (const key of Object.keys(options)) {
        if (key === "timeoutMs" || key === "hostGlobal" || key === "perSurface") continue;
        clean[key] = options[key];
      }
      return clean;
    }

    function createAbortError(message, code) {
      const err = new Error(message || "The operation was aborted");
      err.name = "AbortError";
      if (code) {
        err.code = code;
      }
      return err;
    }

    function createTimeoutAbortError(timeoutMs) {
      const err = createAbortError("Request timed out after " + String(timeoutMs) + "ms", "FETCH_TIMEOUT");
      err.isTimeout = true;
      return err;
    }

    function isTimeoutAbortError(err) {
      return Boolean(err && (err.isTimeout === true || err.code === "FETCH_TIMEOUT" || err.name === "TimeoutError"));
    }

    function isAbortTriggeredError(err) {
      return Boolean(err && (err.abortedBySurface === true || err.abortedByCaller === true));
    }

    function performFetchAttempt(resolvedUrl, baseReqOptions, meta) {
      const callerSignal = meta && meta.callerSignal ? meta.callerSignal : null;
      const surfaceSignal = meta && meta.surfaceSignal ? meta.surfaceSignal : null;
      const timeoutMs = meta && typeof meta.timeoutMs === "number" && meta.timeoutMs > 0 ? meta.timeoutMs : 0;

      if (surfaceSignal && surfaceSignal.aborted) {
        const err = createAbortError("Surface request aborted", "SURFACE_ABORT");
        err.abortedBySurface = true;
        return Promise.reject(err);
      }
      if (callerSignal && callerSignal.aborted) {
        const err = createAbortError("Request aborted", "CALLER_ABORT");
        err.abortedByCaller = true;
        return Promise.reject(err);
      }

      const needsAbortWrap = Boolean(timeoutMs > 0 || surfaceSignal || callerSignal);
      if (!needsAbortWrap) {
        return fetch(resolvedUrl, baseReqOptions);
      }

      const attemptController = typeof AbortController === "function" ? new AbortController() : null;
      let settled = false;
      let timedOut = false;
      let abortedBySurface = false;
      let abortedByCaller = false;
      let timeoutId = null;
      let rejectAbort = null;
      const abortPromise = new Promise((_, reject) => {
        rejectAbort = reject;
      });

      const triggerAbort = (kind) => {
        if (settled) return;
        settled = true;
        let err;
        if (kind === "timeout") {
          timedOut = true;
          err = createTimeoutAbortError(timeoutMs);
        } else if (kind === "surface") {
          abortedBySurface = true;
          err = createAbortError("Surface request aborted", "SURFACE_ABORT");
          err.abortedBySurface = true;
        } else {
          abortedByCaller = true;
          err = createAbortError("Request aborted", "CALLER_ABORT");
          err.abortedByCaller = true;
        }
        if (attemptController && !attemptController.signal.aborted) {
          try {
            attemptController.abort(err);
          } catch (_) {
            attemptController.abort();
          }
        }
        if (rejectAbort) {
          rejectAbort(err);
        }
      };

      const onSurfaceAbort = () => triggerAbort("surface");
      const onCallerAbort = () => triggerAbort("caller");

      if (surfaceSignal && typeof surfaceSignal.addEventListener === "function") {
        surfaceSignal.addEventListener("abort", onSurfaceAbort, { once: true });
      }
      if (callerSignal && callerSignal !== surfaceSignal && typeof callerSignal.addEventListener === "function") {
        callerSignal.addEventListener("abort", onCallerAbort, { once: true });
      }
      if (timeoutMs > 0) {
        timeoutId = setTimeout(() => triggerAbort("timeout"), timeoutMs);
      }

      const cleanup = () => {
        settled = true;
        if (timeoutId !== null) {
          clearTimeout(timeoutId);
          timeoutId = null;
        }
        if (surfaceSignal && typeof surfaceSignal.removeEventListener === "function") {
          surfaceSignal.removeEventListener("abort", onSurfaceAbort);
        }
        if (callerSignal && callerSignal !== surfaceSignal && typeof callerSignal.removeEventListener === "function") {
          callerSignal.removeEventListener("abort", onCallerAbort);
        }
      };

      const fetchOptions = attemptController
        ? Object.assign({}, baseReqOptions || {}, { signal: attemptController.signal })
        : baseReqOptions;

      let fetchPromise;
      try {
        fetchPromise = Promise.resolve(fetch(resolvedUrl, fetchOptions));
      } catch (syncErr) {
        cleanup();
        return Promise.reject(syncErr);
      }

      return Promise.race([fetchPromise, abortPromise]).then(
        (res) => {
          cleanup();
          return res;
        },
        (err) => {
          cleanup();
          if (timedOut) {
            throw isTimeoutAbortError(err) ? err : createTimeoutAbortError(timeoutMs);
          }
          if (abortedBySurface) {
            if (err && typeof err === "object") {
              err.abortedBySurface = true;
              throw err;
            }
            const abortErr = createAbortError("Surface request aborted", "SURFACE_ABORT");
            abortErr.abortedBySurface = true;
            throw abortErr;
          }
          if (abortedByCaller) {
            if (err && typeof err === "object") {
              err.abortedByCaller = true;
              throw err;
            }
            const abortErr = createAbortError("Request aborted", "CALLER_ABORT");
            abortErr.abortedByCaller = true;
            throw abortErr;
          }
          throw err;
        }
      );
    }

    function waitRetryDelay(delayMs, surfaceSignal, callerSignal) {
      if ((surfaceSignal && surfaceSignal.aborted) || (callerSignal && callerSignal.aborted)) {
        return Promise.resolve();
      }
      return new Promise((resolve) => {
        let done = false;
        let timerId = null;
        const finish = () => {
          if (done) return;
          done = true;
          if (timerId !== null) {
            clearTimeout(timerId);
            timerId = null;
          }
          if (surfaceSignal && typeof surfaceSignal.removeEventListener === "function") {
            surfaceSignal.removeEventListener("abort", finish);
          }
          if (callerSignal && callerSignal !== surfaceSignal && typeof callerSignal.removeEventListener === "function") {
            callerSignal.removeEventListener("abort", finish);
          }
          resolve();
        };
        if (surfaceSignal && typeof surfaceSignal.addEventListener === "function") {
          surfaceSignal.addEventListener("abort", finish, { once: true });
        }
        if (callerSignal && callerSignal !== surfaceSignal && typeof callerSignal.addEventListener === "function") {
          callerSignal.addEventListener("abort", finish, { once: true });
        }
        timerId = setTimeout(finish, delayMs);
      });
    }

    function authFetch(url, options) {
      const resolvedUrl = apiUrl(url);
      const isApi = typeof resolvedUrl === "string" && resolvedUrl.startsWith("/api/");
      let reqOptions = stripInternalFetchOptions(options);
      if (isApi) {
        const headers = buildAuthHeaders(options && options.headers, resolvedUrl);
        reqOptions = Object.assign({}, reqOptions || {}, { headers });
      }
      const callerSignal = options && options.signal ? options.signal : null;
      const surfaceSignal = getSurfaceAbortSignal(resolvedUrl, options);
      const timeoutMs = resolveFetchTimeoutMs(resolvedUrl, options);
      return performFetchAttempt(resolvedUrl, reqOptions, { callerSignal, surfaceSignal, timeoutMs });
    }

    function consumeHashParam(name) {
      if (typeof window === "undefined") return null;
      try {
        const rawHash = window.location && window.location.hash
          ? window.location.hash.replace(/^#/, "")
          : "";
        if (!rawHash) return null;
        const params = new URLSearchParams(rawHash);
        if (!params.has(name)) return null;
        const value = params.get(name);
        params.delete(name);
        const nextHash = params.toString();
        const nextUrl =
          window.location.pathname +
          window.location.search +
          (nextHash ? "#" + nextHash : "");
        if (window.history && typeof window.history.replaceState === "function") {
          window.history.replaceState(null, "", nextUrl);
        }
        return value;
      } catch (_) {
        return null;
      }
    }

    function readSurfaceToken() {
      if (typeof window === "undefined") return null;
      let token = null;
      const fromHash = consumeHashParam("token");
      if (fromHash) {
        token = fromHash;
        storeSurfaceToken(token);
      }
      if (!token) {
        const stored = requireSessionStorage("readSurfaceToken").getItem(TOKEN_STORAGE_KEY);
        if (stored) {
          token = stored;
          if (window.localStorage && typeof window.localStorage.setItem === "function") {
            window.localStorage.setItem(TOKEN_STORAGE_KEY, stored);
          }
        }
      }
      if (!token && window.localStorage && typeof window.localStorage.getItem === "function") {
        const persisted = window.localStorage.getItem(TOKEN_STORAGE_KEY);
        if (persisted) {
          token = persisted;
          requireSessionStorage("readSurfaceToken").setItem(TOKEN_STORAGE_KEY, persisted);
        }
      }
      return token;
    }

    function readOpenCode() {
      return consumeHashParam("open");
    }

    async function exchangeOpenCode(code) {
      let res;
      try {
        res = await fetch("/api/open", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ code }),
        });
      } catch (_) {
        openCodeRefused = true;
        return null;
      }
      if (!res || !res.ok) {
        openCodeRefused = true;
        return null;
      }
      let data;
      try {
        data = await res.json();
      } catch (_) {
        openCodeRefused = true;
        return null;
      }
      if (!data || typeof data.token !== "string" || !data.token) {
        openCodeRefused = true;
        return null;
      }
      openCodeRefused = false;
      storeSurfaceToken(data.token);
      return data.token;
    }

    function clearSurfaceToken() {
      surfaceToken = null;
      if (typeof window !== "undefined") {
        requireSessionStorage("clearSurfaceToken").removeItem(TOKEN_STORAGE_KEY);
        if (window.localStorage && typeof window.localStorage.removeItem === "function") {
          window.localStorage.removeItem(TOKEN_STORAGE_KEY);
        }
      }
      updateMissingTokenUI();
    }

    function updateMissingTokenUI() {
      if (typeof document === "undefined") return;
      const missing = !surfaceToken;
      const bar = document.getElementById("missing-token");
      if (bar) {
        bar.textContent = openCodeRefused ? OPEN_CODE_REFUSED_MSG : MISSING_TOKEN_MSG;
        bar.hidden = !missing;
      }
      const input = document.getElementById("conversation-input");
      if (input) {
        input.disabled = missing;
        input.placeholder = missing
          ? "Open this page from the URL blyte printed to send..."
          : "Message the conversation model... (Shift+Return for a new line, or start with ! to run a shell command)";
      }
      const sendBtn = document.getElementById("conversation-send");
      if (sendBtn) sendBtn.disabled = missing || uploadsInFlight > 0 || shellInFlight;
      const attachBtn = document.getElementById("composer-attach");
      if (attachBtn) attachBtn.disabled = missing || uploadsInFlight > 0;
      const modeBtn = document.getElementById("permission-mode-btn");
      if (modeBtn) modeBtn.disabled = missing || permissionModeInFlight;
      updateComposerMode();
      const modelEl = document.getElementById("model-select");
      if (modelEl) modelEl.disabled = missing;
      const effortDisabled = missing || !(sessionState && sessionState.effort_supported);
      const effortEl = document.getElementById("effort-select");
      if (effortEl) {
        effortEl.disabled = effortDisabled;
      }
      renderContextPopover();
      const approvalBtns = document.querySelectorAll(".entry-approval:not(.approval-answered) .approval-btn");
      for (const btn of approvalBtns) {
        const id = btn.dataset.approvalId;
        const rec = id ? approvalsById.get(id) : null;
        btn.disabled = missing || Boolean(rec && rec.inFlight);
      }
      if (typeof renderPendingApprovalBar === "function") {
        renderPendingApprovalBar();
      }
      updateSurfaceRuntimeUI();
    }

    function setServerLost(lost) {
      serverLost = lost;
      if (typeof document === "undefined") return;
      const bar = document.getElementById("lost-server");
      if (bar) bar.hidden = !lost;
      const queueEl = document.getElementById("queue");
      if (queueEl) queueEl.classList.toggle("queue-dimmed", lost);
    }

    let pollingStopped = false;

    function stopAllPolling() {
      pollingStopped = true;
      runsRefetchNeeded = false;
      requestsRefetchNeeded = false;
      if (runsRefetchTimer !== null) {
        clearTimeout(runsRefetchTimer);
        runsRefetchTimer = null;
      }
      if (requestsRefetchTimer !== null) {
        clearTimeout(requestsRefetchTimer);
        requestsRefetchTimer = null;
      }
      if (runsPollTimer !== null) {
        clearInterval(runsPollTimer);
        runsPollTimer = null;
      }
      if (requestsPollTimer !== null) {
        clearInterval(requestsPollTimer);
        requestsPollTimer = null;
      }
      if (surfacesPollTimer !== null) {
        clearInterval(surfacesPollTimer);
        surfacesPollTimer = null;
      }
      if (mcpPollTimer !== null) {
        clearInterval(mcpPollTimer);
        mcpPollTimer = null;
      }
      if (providerHealthCopyTimer !== null) {
        clearTimeout(providerHealthCopyTimer);
        providerHealthCopyTimer = null;
      }
      stopRunLogPolling();
      runLogRequestSeq += 1;
      stopProviderReauthPolling();
      if (activeSurfaceAbortController) {
        const controller = activeSurfaceAbortController;
        activeSurfaceAbortController = null;
        if (typeof controller.abort !== "function") {
          throw new Error("activeSurfaceAbortController is missing abort()");
        }
        controller.abort();
      }
      disconnectSessionStream();
      cancelStreamingDraftFrame();
      cancelStreamingShellFrame();
      if (typeof cancelBackgroundShellFrame === "function") {
        cancelBackgroundShellFrame();
      }
      if (typeof closeAtFilePopover === "function") {
        closeAtFilePopover();
      }
      if (typeof closeSlashCmdPopover === "function") {
        closeSlashCmdPopover();
      }
      if (typeof closeFolderCompletions === "function") {
        closeFolderCompletions();
      }
      if (typeof dismissAttentionToast === "function") {
        dismissAttentionToast();
      }
    }

    async function fetchWithRetry(url, options) {
      const startGen = surfaceSwitchGeneration;
      const resolvedUrl = apiUrl(url);
      const method = options && typeof options.method === "string"
        ? options.method.toUpperCase()
        : "GET";
      const isMutation = method === "POST" || method === "DELETE";
      const isApi = typeof resolvedUrl === "string" && resolvedUrl.startsWith("/api/");
      let reqOptions = stripInternalFetchOptions(options);
      if (isApi || isMutation) {
        const headers = buildAuthHeaders(options && options.headers, resolvedUrl);
        reqOptions = Object.assign({}, reqOptions || {}, { headers });
      }
      const callerSignal = options && options.signal ? options.signal : null;
      const surfaceSignal = getSurfaceAbortSignal(resolvedUrl, options);
      const timeoutMs = resolveFetchTimeoutMs(resolvedUrl, options);
      let attempt = 0;
      while (true) {
        try {
          const wasLost = serverLost;
          const res = await performFetchAttempt(resolvedUrl, reqOptions, {
            callerSignal,
            surfaceSignal,
            timeoutMs,
          });
          if (startGen !== surfaceSwitchGeneration || (surfaceSignal && surfaceSignal.aborted)) {
            return res;
          }
          setServerLost(false);
          if (res.status === 403 && (isApi || isMutation)) {
            if (!isMutation) {
              stopAllPolling();
            }
            clearSurfaceToken();
          } else if (wasLost && !surfaceReloading && !pollingStopped) {
            refreshSurfacesInBackground();
          }
          return res;
        } catch (err) {
          if (
            pollingStopped ||
            isMutation ||
            startGen !== surfaceSwitchGeneration ||
            isAbortTriggeredError(err) ||
            (surfaceSignal && surfaceSignal.aborted) ||
            (callerSignal && callerSignal.aborted)
          ) {
            throw err;
          }
          setServerLost(true);
          const delay = RETRY_DELAYS_MS[Math.min(attempt, RETRY_DELAYS_MS.length - 1)];
          attempt += 1;
          await waitRetryDelay(delay, surfaceSignal, callerSignal);
          if (
            pollingStopped ||
            startGen !== surfaceSwitchGeneration ||
            (surfaceSignal && surfaceSignal.aborted) ||
            (callerSignal && callerSignal.aborted)
          ) {
            throw err;
          }
        }
      }
    }

    async function parseErrorPayload(res, route) {
      if (typeof res.text === "function") {
        let raw = "";
        try {
          raw = await res.text();
        } catch (_) {
          return route + " failed with HTTP " + res.status;
        }
        try {
          const data = JSON.parse(raw);
          if (isPlainObject(data) && typeof data.error === "string") {
            return data.error;
          }
          return route + " failed with HTTP " + res.status + " (missing error field in response)";
        } catch (_) {
          const trimmed = raw.trim();
          if (trimmed) {
            return route + " failed with HTTP " + res.status + ": " + trimmed;
          }
          return route + " failed with HTTP " + res.status + " (response is not JSON with error field)";
        }
      }
      try {
        const data = await res.json();
        if (isPlainObject(data) && typeof data.error === "string") {
          return data.error;
        }
        return route + " failed with HTTP " + res.status + " (missing error field in response)";
      } catch (_) {
        return route + " failed with HTTP " + res.status + " (response is not JSON with error field)";
      }
    }

    function validateSession(data, route) {
      if (!isPlainObject(data)) return route + ": response must be a JSON object";
      const strFields = ["session_id", "repo", "model"];
      for (const f of strFields) {
        if (typeof data[f] !== "string") return route + ": missing or invalid field " + f;
      }
      if (!hasOwn(data, "started_at") || !isTimestamp(data.started_at)) {
        return route + ": missing or invalid field started_at";
      }
      if (!hasOwn(data, "effort") || (data.effort !== null && typeof data.effort !== "string")) {
        return route + ": missing or invalid field effort";
      }
      if (typeof data.effort_supported !== "boolean") {
        return route + ": missing or invalid field effort_supported";
      }
      if (typeof data.busy !== "boolean") {
        return route + ": missing or invalid field busy";
      }
      if (typeof data.queued !== "number" || !Number.isFinite(data.queued)) {
        return route + ": missing or invalid field queued";
      }
      if (typeof data.last_seq !== "number" || !Number.isFinite(data.last_seq)) {
        return route + ": missing or invalid field last_seq";
      }
      if (hasOwn(data, "surface_id") && data.surface_id !== undefined && typeof data.surface_id !== "string") {
        return route + ": invalid field surface_id";
      }
      if (hasOwn(data, "version") && data.version !== undefined && typeof data.version !== "string") {
        return route + ": invalid field version";
      }
      if (hasOwn(data, "boot_id") && data.boot_id !== undefined && typeof data.boot_id !== "string") {
        return route + ": invalid field boot_id";
      }
      if (hasOwn(data, "stale") && data.stale !== undefined && typeof data.stale !== "boolean") {
        return route + ": invalid field stale";
      }
      if (hasOwn(data, "yolo") && data.yolo !== undefined && typeof data.yolo !== "boolean") {
        return route + ": invalid field yolo";
      }
      if (
        hasOwn(data, "permission_mode") &&
        data.permission_mode !== undefined &&
        normalizePermissionMode(data.permission_mode) === null
      ) {
        return route + ": invalid field permission_mode";
      }
      if (
        hasOwn(data, "git_branch") &&
        data.git_branch !== null &&
        data.git_branch !== undefined &&
        typeof data.git_branch !== "string"
      ) {
        return route + ": invalid field git_branch";
      }
      if (hasOwn(data, "git_dirty") && data.git_dirty !== undefined && typeof data.git_dirty !== "boolean") {
        return route + ": invalid field git_dirty";
      }
      if (hasOwn(data, "streaming_draft") && data.streaming_draft !== null && data.streaming_draft !== undefined) {
        if (
          !isPlainObject(data.streaming_draft) ||
          typeof data.streaming_draft.turn_id !== "number" ||
          !Number.isFinite(data.streaming_draft.turn_id) ||
          typeof data.streaming_draft.text !== "string" ||
          (hasOwn(data.streaming_draft, "active_tool") &&
            data.streaming_draft.active_tool !== null &&
            data.streaming_draft.active_tool !== undefined &&
            typeof data.streaming_draft.active_tool !== "string")
        ) {
          return route + ": invalid field streaming_draft";
        }
      }
      const isValidShellSnap = (s) => (
        isPlainObject(s) &&
        typeof s.id === "number" &&
        Number.isFinite(s.id) &&
        (!hasOwn(s, "job_id") || s.job_id === undefined || s.job_id === null || typeof s.job_id === "string") &&
        typeof s.command === "string" &&
        typeof s.output === "string" &&
        (!hasOwn(s, "quiet") || typeof s.quiet === "boolean")
      );
      if (hasOwn(data, "streaming_shell") && data.streaming_shell !== null && data.streaming_shell !== undefined) {
        if (!isValidShellSnap(data.streaming_shell)) {
          return route + ": invalid field streaming_shell";
        }
      }
      if (hasOwn(data, "background_shells") && data.background_shells !== undefined) {
        if (!Array.isArray(data.background_shells) || !data.background_shells.every(isValidShellSnap)) {
          return route + ": invalid field background_shells";
        }
      }
      if (
        hasOwn(data, "summary_updated_at") &&
        data.summary_updated_at !== null &&
        data.summary_updated_at !== undefined &&
        !isTimestamp(data.summary_updated_at)
      ) {
        return route + ": invalid field summary_updated_at";
      }
      if (hasOwn(data, "peer_links") && data.peer_links !== undefined) {
        const isValidPeerLink = (p) => (
          isPlainObject(p) &&
          (!hasOwn(p, "surface_id") || p.surface_id === null || p.surface_id === undefined || typeof p.surface_id === "string") &&
          typeof p.name === "string" &&
          (p.direction === "sent" || p.direction === "received" || p.direction === "both") &&
          typeof p.last_at === "number" &&
          Number.isFinite(p.last_at) &&
          (p.last_direction === "sent" || p.last_direction === "received") &&
          typeof p.preview === "string"
        );
        if (!Array.isArray(data.peer_links) || !data.peer_links.every(isValidPeerLink)) {
          return route + ": invalid field peer_links";
        }
      }
      return null;
    }

    function validateModels(data) {
      if (!isPlainObject(data) || !Array.isArray(data.models)) {
        return "/api/models: missing models array";
      }
      for (let i = 0; i < data.models.length; i++) {
        const m = data.models[i];
        if (!isPlainObject(m) || typeof m.id !== "string" || typeof m.effort_supported !== "boolean") {
          return "/api/models: invalid models[" + i + "]";
        }
        if (hasOwn(m, "input_token_limit") && m.input_token_limit !== null && (typeof m.input_token_limit !== "number" || !Number.isFinite(m.input_token_limit) || m.input_token_limit < 0)) {
          return "/api/models: invalid input_token_limit at models[" + i + "]";
        }
      }
      return null;
    }

    function validateEvents(data) {
      if (!isPlainObject(data)) return "/api/session/events: response must be a JSON object";
      if (!Array.isArray(data.entries)) return "/api/session/events: missing entries array";
      if (typeof data.last_seq !== "number" || !Number.isFinite(data.last_seq)) {
        return "/api/session/events: missing or invalid field last_seq";
      }
      return null;
    }

    function validateRuns(data) {
      if (!isPlainObject(data)) return "/api/runs: response must be a JSON object";
      if (typeof data.generated_at !== "number" || !Number.isFinite(data.generated_at)) {
        return "/api/runs: missing or invalid field generated_at";
      }
      if (typeof data.repo !== "string") return "/api/runs: missing or invalid field repo";
      if (!Array.isArray(data.running)) return "/api/runs: missing running array";
      for (let i = 0; i < data.running.length; i++) {
        const r = data.running[i];
        if (!isPlainObject(r)) return "/api/runs: running[" + i + "] must be an object";
        for (const f of ["key", "id", "title", "task", "activity"]) {
          if (typeof r[f] !== "string") return "/api/runs: running[" + i + "] missing or invalid field " + f;
        }
        if (typeof r.research !== "boolean") return "/api/runs: running[" + i + "] missing or invalid field research";
        if (typeof r.gate_running !== "boolean") return "/api/runs: running[" + i + "] missing or invalid field gate_running";
        if (typeof r.turns !== "number" || !Number.isFinite(r.turns)) {
          return "/api/runs: running[" + i + "] missing or invalid field turns";
        }
        for (const f of ["plan_file", "plan_task"]) {
          if (!hasOwn(r, f) || (r[f] !== null && typeof r[f] !== "string")) {
            return "/api/runs: running[" + i + "] missing or invalid field " + f;
          }
        }
        if (!hasOwn(r, "started_at") || (r.started_at !== null && (typeof r.started_at !== "number" || !Number.isFinite(r.started_at)))) {
          return "/api/runs: running[" + i + "] missing or invalid field started_at";
        }
      }
      if (!Array.isArray(data.runs)) return "/api/runs: missing runs array";
      const reqStr = ["key", "id", "repo", "title", "task", "outcome"];
      const reqBool = ["research", "checks_recorded", "combined"];
      const reqNum = ["started_at", "finished_at", "turns"];
      const nullStr = ["plan_file", "plan_task", "final_message", "group", "verdict", "verdict_notes", "report"];
      const nullNum = ["cost_usd", "verdict_ts"];
      for (let i = 0; i < data.runs.length; i++) {
        const r = data.runs[i];
        if (!isPlainObject(r)) return "/api/runs: runs[" + i + "] must be an object";
        for (const f of reqStr) {
          if (typeof r[f] !== "string") return "/api/runs: runs[" + i + "] missing or invalid field " + f;
        }
        for (const f of reqBool) {
          if (typeof r[f] !== "boolean") return "/api/runs: runs[" + i + "] missing or invalid field " + f;
        }
        for (const f of reqNum) {
          if (typeof r[f] !== "number" || !Number.isFinite(r[f])) {
            return "/api/runs: runs[" + i + "] missing or invalid field " + f;
          }
        }
        for (const f of nullStr) {
          if (!hasOwn(r, f) || (r[f] !== null && typeof r[f] !== "string")) {
            return "/api/runs: runs[" + i + "] missing or invalid field " + f;
          }
        }
        for (const f of nullNum) {
          if (!hasOwn(r, f) || (r[f] !== null && (typeof r[f] !== "number" || !Number.isFinite(r[f])))) {
            return "/api/runs: runs[" + i + "] missing or invalid field " + f;
          }
        }
        if (r.card !== "clean" && r.card !== "exception" && r.card !== "research") {
          return "/api/runs: runs[" + i + "] invalid field card";
        }
        if (!Array.isArray(r.flags) || !r.flags.every(x => typeof x === "string")) {
          return "/api/runs: runs[" + i + "] invalid field flags";
        }
        if (!Array.isArray(r.changed_files) || !r.changed_files.every(x => typeof x === "string")) {
          return "/api/runs: runs[" + i + "] invalid field changed_files";
        }
        if (!Array.isArray(r.commits)) return "/api/runs: runs[" + i + "] invalid field commits";
        for (let j = 0; j < r.commits.length; j++) {
          const c = r.commits[j];
          if (!isPlainObject(c) || typeof c.sha !== "string" || typeof c.subject !== "string") {
            return "/api/runs: runs[" + i + "].commits[" + j + "] invalid";
          }
        }
        if (!hasOwn(r, "hold")) return "/api/runs: runs[" + i + "] missing field hold";
        if (r.hold !== null) {
          if (!isPlainObject(r.hold) || typeof r.hold.note !== "string" || !hasOwn(r.hold, "ts") || !isTimestamp(r.hold.ts)) {
            return "/api/runs: runs[" + i + "] invalid field hold";
          }
        }
        if (hasOwn(r, "in_place") && typeof r.in_place !== "boolean") {
          return "/api/runs: runs[" + i + "] invalid field in_place";
        }
        if (hasOwn(r, "undone") && typeof r.undone !== "boolean") {
          return "/api/runs: runs[" + i + "] invalid field undone";
        }
        if (hasOwn(r, "already_merged") && r.already_merged !== null && typeof r.already_merged !== "string") {
          return "/api/runs: runs[" + i + "] invalid field already_merged";
        }
      }
      if (!Array.isArray(data.skipped)) return "/api/runs: missing skipped array";
      for (let i = 0; i < data.skipped.length; i++) {
        const s = data.skipped[i];
        if (!isPlainObject(s) || typeof s.key !== "string" || typeof s.reason !== "string") {
          return "/api/runs: skipped[" + i + "] invalid";
        }
      }
      return null;
    }

    function validateDecisionResponse(data) {
      if (!isPlainObject(data)) return "decision response must be a JSON object";
      if (typeof data.seq !== "number" || !Number.isFinite(data.seq)) {
        return "decision response missing or invalid field seq";
      }
      if (!isPlainObject(data.decision)) return "decision response missing field decision";
      const d = data.decision;
      if (typeof d.run !== "string") return "decision response missing field decision.run";
      if (typeof d.action !== "string") return "decision response missing field decision.action";
      if (!hasOwn(d, "note") || (d.note !== null && typeof d.note !== "string")) {
        return "decision response missing field decision.note";
      }
      if (!hasOwn(d, "conversation_message") || (d.conversation_message !== null && typeof d.conversation_message !== "string")) {
        return "decision response missing field decision.conversation_message";
      }
      return null;
    }

    function runGroupName(run) {
      if (run.card === "research") {
        return RESEARCH_GROUP;
      }
      return run.group === null ? NO_FILES_GROUP : run.group;
    }

    function runningGroupName(run) {
      return run.research ? RESEARCH_GROUP : IN_PROGRESS_GROUP;
    }

    function isAlreadyMerged(run) {
      return Boolean(run && typeof run.already_merged === "string" && run.already_merged.length > 0);
    }

    function canAcceptRun(run) {
      if (!run || isAlreadyMerged(run) || run.undone) return false;
      if (run.outcome === "verified") return true;
      if (run.in_place === true && run.outcome === "finished") return true;
      return false;
    }

    function canDismissRun(run) {
      if (!run) return false;
      if (isAlreadyMerged(run)) return true;
      if (run.in_place === true && run.outcome === "finished") return Boolean(run.undone);
      return run.outcome !== "verified";
    }

    function isRunUndecidedOnServer(run) {
      if (!run) return false;
      return run.verdict === null && !(run.combined && run.card === "clean" && run.hold === null);
    }

    function isUndecided(run) {
      if (optimisticDecisionKeys.has(run.key)) return false;
      return isRunUndecidedOnServer(run);
    }

    function isHeld(run) {
      return isUndecided(run) && run.hold !== null;
    }

    function computeGroups() {
      const named = new Set();
      let hasNoFiles = false;
      let hasResearch = false;
      let hasInProgressCode = false;
      for (const r of liveRuns.running) {
        if (r.research) hasResearch = true;
        else hasInProgressCode = true;
      }
      for (const r of liveRuns.runs) {
        if (!isUndecided(r) || isAlreadyMerged(r)) continue;
        if (r.card === "research") hasResearch = true;
        else if (r.group === null) hasNoFiles = true;
        else named.add(r.group);
      }
      const list = Array.from(named).sort();
      if (hasResearch) list.push(RESEARCH_GROUP);
      if (hasNoFiles) list.push(NO_FILES_GROUP);
      if (hasInProgressCode && !list.includes(IN_PROGRESS_GROUP)) list.push(IN_PROGRESS_GROUP);
      return list;
    }

    function computeState() {
      const inProgress = liveRuns.running.slice();
      const undecidedArrived = [];
      const alreadyMergedArrived = [];

      for (const r of liveRuns.runs) {
        if (isUndecided(r)) {
          if (isAlreadyMerged(r)) {
            alreadyMergedArrived.push(r);
          } else {
            undecidedArrived.push(r);
          }
        }
      }

      return {
        inProgress,
        undecidedArrived,
        alreadyMergedArrived
      };
    }

    function updateReviewTabCounter(undecidedCount) {
      if (typeof document === "undefined") return;
      const reviewTab = document.getElementById("mode-review");
      if (!reviewTab) return;
      if (runsError) {
        reviewTab.textContent = "Review (" + undecidedCount + ") !";
        reviewTab.title = runsError;
      } else {
        reviewTab.textContent = "Review (" + undecidedCount + ")";
        reviewTab.title = "";
        if (typeof reviewTab.removeAttribute === "function") {
          reviewTab.removeAttribute("title");
        }
      }
      if (reviewTab.classList && typeof reviewTab.classList.toggle === "function") {
        reviewTab.classList.toggle("has-pending-review", undecidedCount > 0);
      }
    }

    function updateHeaderCounters(state) {
      const runningEl = document.getElementById("running-pill");
      if (runningEl) {
        const runningCount = state.inProgress.length;
        runningEl.hidden = runningCount === 0;
        const valEl = runningEl.querySelector(".metric-val");
        if (valEl) {
          valEl.textContent = runningCount > 0 ? runningCount + " running" : "";
        }
      }

      updateReviewTabCounter(state.undecidedArrived.length);
    }

    function isPageVisible() {
      return typeof document !== "undefined" && document.visibilityState === "visible";
    }

    function hasPendingApproval() {
      for (const rec of approvalsById.values()) {
        if (rec && rec.answer === null) return true;
      }
      return pendingApprovalFromSession;
    }

    function isCurrentSurfaceWaiting() {
      return hasPendingApproval() || waitingReplyUnseen;
    }

    function formatSurfaceTitle(surfaceName, busy, waiting, attentionCount) {
      const base = waiting
        ? surfaceName + ": waiting on you - blyte"
        : (busy ? surfaceName + ": working - blyte" : surfaceName + " - blyte");
      const count = typeof attentionCount === "number" && Number.isFinite(attentionCount) && attentionCount > 0
        ? Math.floor(attentionCount)
        : 0;
      if (count === 1) return "\u25cf " + base;
      if (count > 1) return "(" + count + ") " + base;
      return base;
    }

    function updateDocumentTitle(surfaceName) {
      if (typeof document === "undefined") return;
      const name = typeof surfaceName === "string" && surfaceName
        ? surfaceName
        : (sessionState && typeof sessionState.surface_name === "string" ? sessionState.surface_name : "");
      if (name) {
        const looking = typeof isUserLookingAtCurrentSurface === "function"
          ? isUserLookingAtCurrentSurface()
          : isPageVisible();
        const badgeCount = looking ? 0 : (typeof unreadAttentionCount === "number" ? unreadAttentionCount : 0);
        document.title = formatSurfaceTitle(name, sessionBusy, isCurrentSurfaceWaiting(), badgeCount);
      }
    }

    function reportSessionSeen() {
      const looking = typeof isUserLookingAtCurrentSurface === "function"
        ? isUserLookingAtCurrentSurface()
        : isPageVisible();
      if (pollingStopped || !looking || sessionBusy || typeof fetch !== "function") {
        return;
      }
      const reqGen = surfaceSwitchGeneration;
      Promise.resolve(authFetch("/api/session/seen", { method: "POST" })).then((res) => {
        if (reqGen !== surfaceSwitchGeneration) return;
        if (res && res.status === 403) {
          clearSurfaceToken();
        }
      }).catch(() => {});
    }

    function handleVisibilityChange() {
      if (!isPageVisible()) {
        return;
      }
      const looking = typeof isUserLookingAtCurrentSurface === "function"
        ? isUserLookingAtCurrentSurface()
        : true;
      if (looking) {
        if (!sessionBusy) {
          if (waitingReplyUnseen) {
            waitingReplyUnseen = false;
            updateWorkingState();
          }
          reportSessionSeen();
        }
        if (typeof clearCurrentSurfaceAttention === "function") {
          clearCurrentSurfaceAttention();
        }
      }
      if (!pollingStopped) {
        fetchRuns();
        fetchRequests();
        refreshSurfacesInBackground();
        if (shouldPollMcp()) {
          fetchMcpServers();
        }
        if (providerHealthLastCheckedAt > 0 && Date.now() - providerHealthLastCheckedAt >= PROVIDER_HEALTH_POLL_MS) {
          checkProviderHealth(false);
        }
        if (openRunLogId !== null && (!openRunLogSnapshot || openRunLogSnapshot.running !== false)) {
          pollRunLogNow();
        }
      }
    }

    function stateBadgeLabel(state) {
      if (state === "working") {
        return "working";
      }
      return "";
    }

    function currentSurfaceState() {
      if (sessionBusy) return "working";
      if (hasPendingApproval()) return "approval";
      if (waitingReplyUnseen) return "replied";
      return "idle";
    }

    function updateWorkingState() {
      if (typeof document === "undefined") return;
      const workingEl = document.getElementById("working-indicator");
      if (workingEl) {
        const label = cancelActiveInFlight
          ? "stopping\u2026"
          : stateBadgeLabel(currentSurfaceState());
        workingEl.textContent = label || "working";
        workingEl.hidden = !label;
      }
      updateComposerMode();
      if (typeof renderPendingApprovalBar === "function") {
        renderPendingApprovalBar();
      }
      updateDocumentTitle();
      renderContextPopover();
    }

    function isSurfaceWaiting(s) {
      return Boolean(s && (s.state === "approval" || s.state === "replied"));
    }

    function updateSwitcherWaitingDot(surfaces) {
      if (typeof document === "undefined") return;
      const dotEl = document.getElementById("surface-switcher-dot");
      if (!dotEl) return;
      const list = Array.isArray(surfaces) ? surfaces : [];
      const needsAttn = typeof isSurfaceNeedingAttention === "function"
        ? isSurfaceNeedingAttention
        : isSurfaceWaiting;
      const otherAttentionCount = list.filter(s => s && !isActiveSurfaceEntry(s) && needsAttn(s)).length;
      dotEl.setAttribute("aria-label", "another surface is waiting on you");
      dotEl.setAttribute("data-attention-count", String(otherAttentionCount));
      dotEl.hidden = otherAttentionCount === 0;
    }

    function validateSurfaces(data) {
      if (!isPlainObject(data) || !Array.isArray(data.surfaces)) {
        return "/api/surfaces: missing surfaces array";
      }
      for (let i = 0; i < data.surfaces.length; i++) {
        const s = data.surfaces[i];
        if (!isPlainObject(s)) {
          return "/api/surfaces: surfaces[" + i + "] must be an object";
        }
        for (const f of ["id", "name", "root", "doing"]) {
          if (typeof s[f] !== "string") {
            return "/api/surfaces: surfaces[" + i + "] missing or invalid field " + f;
          }
        }
        if (typeof s.state !== "string" || !VALID_SURFACE_STATES.has(s.state)) {
          return "/api/surfaces: surfaces[" + i + "] missing or invalid field state";
        }
        if (typeof s.current !== "boolean") {
          return "/api/surfaces: surfaces[" + i + "] missing or invalid field current";
        }
        for (const f of ["branch", "url", "error"]) {
          if (!hasOwn(s, f) || (s[f] !== null && typeof s[f] !== "string")) {
            return "/api/surfaces: surfaces[" + i + "] missing or invalid field " + f;
          }
        }
        if (hasOwn(s, "version") && s.version !== undefined && typeof s.version !== "string") {
          return "/api/surfaces: surfaces[" + i + "] invalid field version";
        }
        if (hasOwn(s, "boot_id") && s.boot_id !== undefined && typeof s.boot_id !== "string") {
          return "/api/surfaces: surfaces[" + i + "] invalid field boot_id";
        }
        if (hasOwn(s, "stale") && s.stale !== undefined && s.stale !== null && typeof s.stale !== "boolean") {
          return "/api/surfaces: surfaces[" + i + "] invalid field stale";
        }
        if (hasOwn(s, "attention_count") && s.attention_count !== undefined && s.attention_count !== null && (typeof s.attention_count !== "number" || !Number.isFinite(s.attention_count))) {
          return "/api/surfaces: surfaces[" + i + "] invalid field attention_count";
        }
        if (hasOwn(s, "attention_reason") && s.attention_reason !== undefined && s.attention_reason !== null && typeof s.attention_reason !== "string") {
          return "/api/surfaces: surfaces[" + i + "] invalid field attention_reason";
        }
        if (hasOwn(s, "attention_key") && s.attention_key !== undefined && s.attention_key !== null && typeof s.attention_key !== "string") {
          return "/api/surfaces: surfaces[" + i + "] invalid field attention_key";
        }
      }
      if (!Array.isArray(data.stopped)) {
        return "/api/surfaces: missing stopped array";
      }
      for (let i = 0; i < data.stopped.length; i++) {
        const s = data.stopped[i];
        if (!isPlainObject(s)) {
          return "/api/surfaces: stopped[" + i + "] must be an object";
        }
        for (const f of ["id", "name"]) {
          if (typeof s[f] !== "string") {
            return "/api/surfaces: stopped[" + i + "] missing or invalid field " + f;
          }
        }
        if (typeof s.last_used !== "number" || !Number.isFinite(s.last_used)) {
          return "/api/surfaces: stopped[" + i + "] missing or invalid field last_used";
        }
        if (!hasOwn(s, "last_message") || (s.last_message !== null && typeof s.last_message !== "string")) {
          return "/api/surfaces: stopped[" + i + "] missing or invalid field last_message";
        }
      }
      if (!Array.isArray(data.folders)) {
        return "/api/surfaces: missing folders array";
      }
      for (let i = 0; i < data.folders.length; i++) {
        if (typeof data.folders[i] !== "string") {
          return "/api/surfaces: folders[" + i + "] must be a string";
        }
      }
      return null;
    }

    function showSurfaceStopped(name) {
      if (typeof document === "undefined") return;
      const msg = "This surface has stopped. Resume it with: blyte --resume " + name;
      const lostEl = document.getElementById("lost-server");
      if (lostEl) lostEl.hidden = true;
      const stoppedEl = document.getElementById("surface-stopped");
      if (stoppedEl) {
        stoppedEl.textContent = msg;
        stoppedEl.hidden = false;
      }
    }

    function setSurfaceStopState(surfaceId, stateValue) {
      if (stateValue && stateValue !== "idle") {
        surfaceStopStates.set(surfaceId, stateValue);
      } else {
        surfaceStopStates.delete(surfaceId);
      }
      surfaceStopConfirming = surfaceStopStates.size > 0;
    }

    function clearAllSurfaceStopStates() {
      surfaceStopStates.clear();
      surfaceStopConfirming = false;
    }

    function isRailCloseButton(btn) {
      if (!btn) return false;
      if (btn.dataset && btn.dataset.railCloseSurfaceId !== undefined) return true;
      if (typeof btn.hasAttribute === "function" && btn.hasAttribute("data-rail-close-surface-id")) return true;
      if (typeof btn.getAttribute === "function" && btn.getAttribute("data-rail-close-surface-id") !== null) return true;
      if (typeof btn.className === "string" && btn.className.split(/\s+/).includes("workspace-rail-close")) return true;
      return false;
    }

    function applyStopButtonState(stopBtn, stateValue) {
      if (!stopBtn) return;
      if (isRailCloseButton(stopBtn)) {
        if (stateValue === "confirm") {
          stopBtn.disabled = false;
          stopBtn.textContent = "Close?";
          stopBtn.className = "workspace-rail-close is-confirm";
          if (typeof stopBtn.setAttribute === "function") {
            stopBtn.setAttribute("data-stop-state", "confirm");
          }
        } else if (stateValue === "force") {
          stopBtn.disabled = false;
          stopBtn.textContent = "Force close?";
          stopBtn.className = "workspace-rail-close is-force";
          if (typeof stopBtn.setAttribute === "function") {
            stopBtn.setAttribute("data-stop-state", "force");
          }
        } else {
          stopBtn.disabled = false;
          stopBtn.textContent = "\u00d7";
          stopBtn.className = "workspace-rail-close";
          if (typeof stopBtn.setAttribute === "function") {
            stopBtn.setAttribute("data-stop-state", "idle");
          }
        }
        return;
      }
      if (stateValue === "confirm") {
        stopBtn.disabled = false;
        stopBtn.textContent = "Close this surface?";
        stopBtn.className = "surface-switcher-stop-btn surface-switcher-stop-confirm";
        stopBtn.setAttribute("data-stop-state", "confirm");
      } else if (stateValue === "force") {
        stopBtn.disabled = false;
        stopBtn.textContent = "Force close?";
        stopBtn.className = "surface-switcher-stop-btn surface-switcher-stop-confirm";
        stopBtn.setAttribute("data-stop-state", "force");
      } else {
        stopBtn.disabled = false;
        stopBtn.textContent = "Close";
        stopBtn.className = "surface-switcher-stop-btn";
        stopBtn.setAttribute("data-stop-state", "idle");
      }
    }

    function readRailCloseAttr(closeBtn, datasetKey, attrName) {
      if (closeBtn.dataset && typeof closeBtn.dataset[datasetKey] === "string" && closeBtn.dataset[datasetKey] !== "") {
        return closeBtn.dataset[datasetKey];
      }
      if (typeof closeBtn.getAttribute === "function") {
        const val = closeBtn.getAttribute(attrName);
        if (typeof val === "string" && val !== "") {
          return val;
        }
        throw new Error("workspace rail close button is missing " + attrName);
      }
      throw new Error("workspace rail close button cannot read " + attrName + " (missing getAttribute)");
    }

    function handleWorkspaceRailCloseClick(closeBtn) {
      if (!closeBtn || closeBtn.disabled) return;
      const id = readRailCloseAttr(closeBtn, "railCloseSurfaceId", "data-rail-close-surface-id");
      const name = (closeBtn.dataset && closeBtn.dataset.railCloseSurfaceName) ||
        (typeof closeBtn.getAttribute === "function" ? closeBtn.getAttribute("data-rail-close-surface-name") : "") || id;
      const currentRaw = readRailCloseAttr(closeBtn, "railCloseCurrent", "data-rail-close-current");
      if (currentRaw !== "1" && currentRaw !== "0" && currentRaw !== "true" && currentRaw !== "false") {
        throw new Error("workspace rail close button has unknown data-rail-close-current: " + currentRaw);
      }
      const isCurrent = currentRaw === "1" || currentRaw === "true";
      const stateFromAttr = readRailCloseAttr(closeBtn, "stopState", "data-stop-state");
      if (stateFromAttr !== "idle" && stateFromAttr !== "confirm" && stateFromAttr !== "force") {
        throw new Error("workspace rail close button has unknown data-stop-state: " + stateFromAttr);
      }
      const stateFromMap = surfaceStopStates.get(id);
      if (stateFromMap !== undefined && stateFromMap !== "idle" && stateFromMap !== "confirm" && stateFromMap !== "force") {
        throw new Error("unknown surface stop state for " + id + ": " + stateFromMap);
      }
      const currentStopState = stateFromMap || stateFromAttr;
      if (currentStopState === "idle") {
        clearAllSurfaceStopStates();
        setSurfaceStopState(id, "confirm");
        applyStopButtonState(closeBtn, "confirm");
        renderWorkspaceRail();
        return;
      }
      const isForce = currentStopState === "force";
      closeBtn.disabled = true;
      closeBtn.textContent = "Closing\u2026";
      const renderedSurfaces = Array.isArray(state.surfacesList) && state.surfacesList.length > 0
        ? state.surfacesList
        : cachedRunningSurfaces;
      if (isCurrent) {
        stopCurrentSurface(id, name, closeBtn, null, isForce, renderedSurfaces);
      } else {
        stopOtherSurface(id, closeBtn, null, isForce);
      }
    }

    async function stopCurrentSurface(id, name, stopBtn, errorEl, force, renderedSurfaces) {
      const sourceList = Array.isArray(renderedSurfaces) && renderedSurfaces.length > 0
        ? renderedSurfaces
        : cachedRunningSurfaces;
      const stoppingNonHost = Boolean(hostSurfaceId && id && id !== hostSurfaceId);
      const nextRunning = sourceList.find(
        s => s && !isActiveSurfaceEntry(s) && s.id !== id && typeof s.url === "string" && s.url.length > 0
      ) || null;

      const headers = { "Content-Type": "application/json" };
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      const route = stoppingNonHost ? "/api/surfaces/stop" : "/api/stop";
      const payload = stoppingNonHost
        ? JSON.stringify({ id, force: Boolean(force) })
        : (force ? JSON.stringify({ force: true }) : "{}");
      let res;
      try {
        res = await fetch(route, {
          method: "POST",
          headers,
          body: payload,
        });
      } catch (err) {
        setSurfaceStopState(id, "idle");
        applyStopButtonState(stopBtn, "idle");
        if (isRailCloseButton(stopBtn)) {
          renderWorkspaceRail();
        }
        const errMsg = err && err.message ? err.message : String(err);
        if (errorEl) {
          errorEl.textContent = errMsg;
          errorEl.hidden = false;
        } else if (typeof showStatusToast === "function") {
          showStatusToast(errMsg);
        }
        return;
      }
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, route);
        if (res.status === 409 && !force) {
          setSurfaceStopState(id, "force");
          applyStopButtonState(stopBtn, "force");
          if (isRailCloseButton(stopBtn)) {
            renderWorkspaceRail();
          }
          if (errorEl) {
            errorEl.textContent = errMsg;
            errorEl.hidden = false;
          } else if (typeof showStatusToast === "function") {
            showStatusToast(errMsg);
          }
          return;
        }
        setSurfaceStopState(id, "idle");
        applyStopButtonState(stopBtn, "idle");
        if (isRailCloseButton(stopBtn)) {
          renderWorkspaceRail();
        }
        if (errorEl) {
          errorEl.textContent = errMsg;
          errorEl.hidden = false;
        } else if (typeof showStatusToast === "function") {
          showStatusToast(errMsg);
        }
        return;
      }
      clearAllSurfaceStopStates();
      if (stoppingNonHost) {
        cachedRunningSurfaces = cachedRunningSurfaces.filter(s => !s || String(s.id) !== id);
        state.surfacesList = cachedRunningSurfaces.slice();
        const fallbackHost = sourceList.find(s => s && s.id === hostSurfaceId) || null;
        const nextId = (fallbackHost && fallbackHost.id)
          || hostSurfaceId
          || (nextRunning && nextRunning.id ? nextRunning.id : null);
        if (nextId) {
          switchToSurfaceInPlace(nextId);
          refreshSurfacesInBackground({ force: true });
          return;
        }
      }
      stopAllPolling();
      if (nextRunning) {
        navigateToSurface(nextRunning.url, undefined, { forceFullNavigation: true });
      } else {
        closeSurfaceSwitcher();
        showSurfaceStopped(name);
      }
    }

    async function stopOtherSurface(id, stopBtn, errorEl, force) {
      const headers = { "Content-Type": "application/json" };
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      let res;
      try {
        res = await fetch("/api/surfaces/stop", {
          method: "POST",
          headers,
          body: JSON.stringify({ id, force: Boolean(force) }),
        });
      } catch (err) {
        setSurfaceStopState(id, "idle");
        applyStopButtonState(stopBtn, "idle");
        if (isRailCloseButton(stopBtn)) {
          renderWorkspaceRail();
        }
        const errMsg = err && err.message ? err.message : String(err);
        if (errorEl) {
          errorEl.textContent = errMsg;
          errorEl.hidden = false;
        } else if (typeof showStatusToast === "function") {
          showStatusToast(errMsg);
        }
        return;
      }
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/surfaces/stop");
        if (res.status === 409 && !force) {
          setSurfaceStopState(id, "force");
          applyStopButtonState(stopBtn, "force");
          if (isRailCloseButton(stopBtn)) {
            renderWorkspaceRail();
          }
          if (errorEl) {
            errorEl.textContent = errMsg;
            errorEl.hidden = false;
          } else if (typeof showStatusToast === "function") {
            showStatusToast(errMsg);
          }
          return;
        }
        setSurfaceStopState(id, "idle");
        applyStopButtonState(stopBtn, "idle");
        if (isRailCloseButton(stopBtn)) {
          renderWorkspaceRail();
        }
        if (errorEl) {
          errorEl.textContent = errMsg;
          errorEl.hidden = false;
        } else if (typeof showStatusToast === "function") {
          showStatusToast(errMsg);
        }
        return;
      }
      setSurfaceStopState(id, "idle");
      if (hostSurfaceId && id === hostSurfaceId) {
        const remaining = cachedRunningSurfaces.filter(s => s && String(s.id) !== id);
        const preferred = remaining.find(
          s => s && s.id === activeSurfaceId && typeof s.url === "string" && s.url.length > 0
        ) || remaining.find(
          s => s && typeof s.url === "string" && s.url.length > 0
        ) || null;
        clearAllSurfaceStopStates();
        stopAllPolling();
        if (preferred) {
          navigateToSurface(preferred.url, undefined, { forceFullNavigation: true });
        } else {
          closeSurfaceSwitcher();
          showSurfaceStopped(id);
        }
        return;
      }
      cachedRunningSurfaces = cachedRunningSurfaces.filter(s => !s || String(s.id) !== id);
      state.surfacesList = cachedRunningSurfaces.slice();
      renderWorkspaceRail();
      if (commandPaletteOpen) {
        renderCommandPalette();
      }
      await refreshSurfacesInBackground({ force: true });
    }

    function clearSurfaceStartConfirm() {
      surfaceStartConfirmFolder = null;
      surfaceStartConfirmPath = "";
    }

    function formatFolderCompleteLabel(fullPath) {
      if (typeof fullPath !== "string" || !fullPath) return "";
      if (fullPath === "~/" || fullPath === "/") return fullPath;
      const trimmed = fullPath.endsWith("/") ? fullPath.slice(0, -1) : fullPath;
      const lastSlash = trimmed.lastIndexOf("/");
      const seg = lastSlash >= 0 ? trimmed.slice(lastSlash + 1) : trimmed;
      return seg ? seg + "/" : fullPath;
    }

    function clearFolderCompleteTimer() {
      if (folderCompleteDebounceTimer !== null) {
        clearTimeout(folderCompleteDebounceTimer);
        folderCompleteDebounceTimer = null;
      }
    }

    function shouldFetchFolderCompletions(prefix) {
      if (typeof prefix !== "string" || prefix.length === 0) return false;
      return prefix.startsWith("/") || prefix === "~" || prefix.startsWith("~/");
    }

    function setFolderInputValueAndFocus(inputEl, nextValue) {
      inputEl.value = nextValue;
      surfaceStartFolderValue = nextValue;
      if (surfaceStartConfirmFolder !== null) {
        clearSurfaceStartConfirm();
        syncSurfaceStartControls();
      }
      if (typeof inputEl.focus === "function") {
        inputEl.focus();
      }
      if (typeof inputEl.setSelectionRange === "function") {
        try {
          inputEl.setSelectionRange(nextValue.length, nextValue.length);
        } catch (_) {
        }
      }
    }

    function renderFolderCompletions() {
      const listEl = surfaceStartControls && surfaceStartControls.completeListEl;
      const inputEl = surfaceStartControls && surfaceStartControls.inputEl;
      if (!listEl) return;
      listEl.textContent = "";
      if (!folderCompleteOpen || folderCompleteMatches.length === 0) {
        listEl.hidden = true;
        return;
      }
      for (let i = 0; i < folderCompleteMatches.length; i++) {
        const match = folderCompleteMatches[i];
        const isActive = i === folderCompleteActiveIndex;
        const item = document.createElement("button");
        item.type = "button";
        item.className = isActive
          ? "surface-switcher-complete-item mono is-active"
          : "surface-switcher-complete-item mono";
        item.setAttribute("role", "option");
        item.setAttribute("aria-selected", isActive ? "true" : "false");
        item.setAttribute("data-folder-match", match);
        item.setAttribute("data-folder-index", String(i));
        item.setAttribute("title", match);
        item.textContent = formatFolderCompleteLabel(match);
        if (item.dataset) {
          item.dataset.folderMatch = match;
          item.dataset.folderIndex = String(i);
        }
        item.addEventListener("mousedown", (e) => {
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
        });
        item.addEventListener("click", (e) => {
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          if (inputEl) {
            applyFolderCompletion(inputEl, match, true);
          }
        });
        listEl.appendChild(item);
        if (isActive && typeof item.scrollIntoView === "function") {
          item.scrollIntoView({ block: "nearest" });
        }
      }
      listEl.hidden = false;
    }

    function closeFolderCompletions() {
      clearFolderCompleteTimer();
      folderCompleteReqId += 1;
      folderCompleteMatches = [];
      folderCompleteCommonPrefix = null;
      folderCompleteActiveIndex = -1;
      folderCompleteOpen = false;
      folderCompleteQuery = "";
      folderCompleteExplicitSelection = false;
      renderFolderCompletions();
    }

    function applyFolderCompletion(inputEl, filledPath, refreshNextLevel) {
      clearFolderCompleteTimer();
      setFolderInputValueAndFocus(inputEl, filledPath);
      folderCompleteActiveIndex = -1;
      folderCompleteExplicitSelection = false;
      if (refreshNextLevel) {
        folderCompleteMatches = [];
        folderCompleteCommonPrefix = null;
        folderCompleteOpen = false;
        folderCompleteQuery = "";
        renderFolderCompletions();
        fetchFolderCompletions(inputEl, filledPath, "type");
      } else {
        folderCompleteQuery = filledPath;
        renderFolderCompletions();
      }
    }

    async function fetchFolderCompletions(inputEl, prefix, mode) {
      if (!inputEl || !shouldFetchFolderCompletions(prefix) || typeof fetch !== "function") {
        closeFolderCompletions();
        return;
      }
      const reqId = ++folderCompleteReqId;
      const url = "/api/folders/complete?prefix=" + encodeURIComponent(prefix);
      let res;
      try {
        res = await authFetch(url);
      } catch (_) {
        if (reqId === folderCompleteReqId) {
          closeFolderCompletions();
        }
        return;
      }
      if (
        reqId !== folderCompleteReqId ||
        !surfaceStartControls ||
        surfaceStartControls.inputEl !== inputEl ||
        inputEl.value !== prefix
      ) {
        return;
      }
      if (!res || !res.ok) {
        folderCompleteMatches = [];
        folderCompleteCommonPrefix = null;
        folderCompleteActiveIndex = -1;
        folderCompleteExplicitSelection = false;
        folderCompleteOpen = false;
        folderCompleteQuery = "";
        renderFolderCompletions();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (_) {
        if (reqId === folderCompleteReqId) {
          closeFolderCompletions();
        }
        return;
      }
      if (
        reqId !== folderCompleteReqId ||
        !surfaceStartControls ||
        surfaceStartControls.inputEl !== inputEl ||
        inputEl.value !== prefix
      ) {
        return;
      }
      const matches = isPlainObject(data) && Array.isArray(data.matches)
        ? data.matches.filter(m => typeof m === "string" && m.length > 0)
        : [];
      const commonPrefix = isPlainObject(data) && typeof data.common_prefix === "string"
        ? data.common_prefix
        : null;
      folderCompleteMatches = matches;
      folderCompleteCommonPrefix = commonPrefix;
      folderCompleteQuery = prefix;
      folderCompleteActiveIndex = -1;
      folderCompleteExplicitSelection = false;

      if (matches.length === 0) {
        folderCompleteOpen = false;
        renderFolderCompletions();
        return;
      }

      if (mode === "tab") {
        if (matches.length === 1) {
          applyFolderCompletion(inputEl, matches[0], true);
          return;
        }
        if (typeof commonPrefix === "string" && commonPrefix.length > prefix.length) {
          folderCompleteOpen = true;
          applyFolderCompletion(inputEl, commonPrefix, false);
          return;
        }
      }

      folderCompleteOpen = true;
      renderFolderCompletions();
    }

    function scheduleFolderCompletions(inputEl) {
      clearFolderCompleteTimer();
      folderCompleteActiveIndex = -1;
      folderCompleteExplicitSelection = false;
      const value = inputEl ? inputEl.value : "";
      if (!shouldFetchFolderCompletions(value)) {
        closeFolderCompletions();
        return;
      }
      folderCompleteDebounceTimer = setTimeout(() => {
        folderCompleteDebounceTimer = null;
        if (!surfaceStartControls || surfaceStartControls.inputEl !== inputEl) return;
        fetchFolderCompletions(inputEl, inputEl.value, "type");
      }, FOLDER_COMPLETE_DEBOUNCE_MS);
    }

    function handleFolderInputTab(inputEl, shiftKey) {
      const currentValue = inputEl ? inputEl.value : "";
      if (!shouldFetchFolderCompletions(currentValue)) {
        closeFolderCompletions();
        return;
      }
      if (folderCompleteOpen && folderCompleteQuery === currentValue && folderCompleteMatches.length > 0) {
        if (shiftKey) {
          if (folderCompleteActiveIndex <= 0) {
            folderCompleteActiveIndex = folderCompleteMatches.length - 1;
          } else {
            folderCompleteActiveIndex -= 1;
          }
          folderCompleteExplicitSelection = false;
          renderFolderCompletions();
          return;
        }
        if (folderCompleteActiveIndex >= 0 && folderCompleteActiveIndex < folderCompleteMatches.length) {
          applyFolderCompletion(inputEl, folderCompleteMatches[folderCompleteActiveIndex], true);
          return;
        }
        if (folderCompleteMatches.length === 1) {
          applyFolderCompletion(inputEl, folderCompleteMatches[0], true);
          return;
        }
        if (
          typeof folderCompleteCommonPrefix === "string" &&
          folderCompleteCommonPrefix.length > currentValue.length
        ) {
          applyFolderCompletion(inputEl, folderCompleteCommonPrefix, false);
          return;
        }
        folderCompleteActiveIndex = 0;
        folderCompleteExplicitSelection = false;
        renderFolderCompletions();
        return;
      }
      clearFolderCompleteTimer();
      fetchFolderCompletions(inputEl, currentValue, "tab");
    }

    function syncSurfaceStartControls() {
      if (!surfaceStartControls) return;
      const { inputEl, startBtn, hintEl, errEl } = surfaceStartControls;
      const confirming = !surfaceStarting && Boolean(surfaceStartConfirmFolder);
      if (startBtn) {
        startBtn.disabled = surfaceStarting;
        startBtn.textContent = surfaceStarting
          ? "Starting\u2026"
          : (confirming ? "Create & Start?" : "Start");
        const baseBtnClass = surfaceStartControls.kind === "rail"
          ? "surface-switcher-start-btn rail-start-btn"
          : "surface-switcher-start-btn";
        startBtn.className = confirming
          ? baseBtnClass + " surface-switcher-start-confirm"
          : baseBtnClass;
        if (confirming) {
          if (typeof startBtn.setAttribute === "function") {
            startBtn.setAttribute("data-start-confirm", "1");
          }
        } else if (typeof startBtn.removeAttribute === "function") {
          startBtn.removeAttribute("data-start-confirm");
        } else if (typeof startBtn.setAttribute === "function") {
          startBtn.setAttribute("data-start-confirm", "0");
        }
      }
      if (inputEl) {
        inputEl.disabled = surfaceStarting;
      }
      if (hintEl) {
        if (confirming) {
          const displayPath = surfaceStartConfirmPath || surfaceStartConfirmFolder;
          hintEl.textContent = 'Folder doesn\'t exist yet \u2014 click "Create & Start?" to create ' + displayPath;
          hintEl.hidden = false;
        } else {
          hintEl.textContent = "";
          hintEl.hidden = true;
        }
      }
      if (errEl) {
        errEl.textContent = surfaceStartError;
        errEl.hidden = !surfaceStartError;
      }
    }

    function getRailStartControls() {
      if (typeof document === "undefined") return null;
      const formEl = document.getElementById("rail-start-form");
      const inputEl = document.getElementById("rail-start-folder");
      const startBtn = document.getElementById("rail-start-submit");
      const completeListEl = document.getElementById("rail-start-completions");
      const hintEl = document.getElementById("rail-start-hint");
      const errEl = document.getElementById("rail-start-error");
      if (!formEl || !inputEl) return null;
      railStartControls = {
        kind: "rail",
        formEl,
        inputEl,
        startBtn,
        completeListEl,
        hintEl,
        errEl,
      };
      return railStartControls;
    }

    function openRailStartForm(options) {
      if (typeof document === "undefined") return false;
      if ((!options || options.ensureRailOpen !== false) && !workspaceRailOpen && typeof setWorkspaceRailOpen === "function") {
        setWorkspaceRailOpen(true);
      }
      const controls = getRailStartControls();
      if (!controls) return false;
      railStartFormOpen = true;
      surfaceStartControls = controls;
      clearSurfaceStartConfirm();
      surfaceStartError = "";
      closeFolderCompletions();
      controls.formEl.hidden = false;
      controls.inputEl.value = surfaceStartFolderValue;
      const addBtn = document.getElementById("workspace-rail-add");
      if (addBtn && typeof addBtn.setAttribute === "function") {
        addBtn.setAttribute("aria-expanded", "true");
      }
      syncSurfaceStartControls();
      if (typeof controls.inputEl.focus === "function") {
        controls.inputEl.focus();
      }
      return true;
    }

    function closeRailStartForm(restoreFocus) {
      const wasOpen = railStartFormOpen;
      railStartFormOpen = false;
      clearSurfaceStartConfirm();
      surfaceStartError = "";
      if (surfaceStartControls && surfaceStartControls.kind === "rail") {
        closeFolderCompletions();
      }
      if (typeof document !== "undefined") {
        const controls = getRailStartControls();
        if (controls) {
          controls.formEl.hidden = true;
          if (surfaceStartControls && surfaceStartControls.kind === "rail") {
            syncSurfaceStartControls();
          }
        }
        const addBtn = document.getElementById("workspace-rail-add");
        if (addBtn) {
          if (typeof addBtn.setAttribute === "function") {
            addBtn.setAttribute("aria-expanded", "false");
          }
          if (wasOpen && restoreFocus && typeof addBtn.focus === "function") {
            addBtn.focus();
          }
        }
      }
    }

    function toggleRailStartForm() {
      if (railStartFormOpen) {
        closeRailStartForm(false);
      } else {
        openRailStartForm({ ensureRailOpen: true });
      }
    }

    function handleFolderInputKeydown(e, inputEl, startBtn, onEscapeCollapse) {
      if (!e || e.isComposing || e.keyCode === 229) return;
      if (e.key === "Tab" && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (typeof e.preventDefault === "function") {
          e.preventDefault();
        }
        if (!inputEl.disabled) {
          handleFolderInputTab(inputEl, Boolean(e.shiftKey));
        }
        return;
      }
      if (e.key === "Escape") {
        if (folderCompleteOpen) {
          if (typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          if (typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          closeFolderCompletions();
          return;
        }
        if (typeof onEscapeCollapse === "function") {
          if (typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          if (typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          onEscapeCollapse();
          return;
        }
      }
      if (
        (e.key === "ArrowDown" || e.key === "ArrowUp") &&
        folderCompleteOpen &&
        folderCompleteMatches.length > 0 &&
        !e.shiftKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey
      ) {
        if (typeof e.preventDefault === "function") {
          e.preventDefault();
        }
        const len = folderCompleteMatches.length;
        if (e.key === "ArrowDown") {
          folderCompleteActiveIndex = folderCompleteActiveIndex < 0
            ? 0
            : (folderCompleteActiveIndex + 1) % len;
        } else {
          folderCompleteActiveIndex = folderCompleteActiveIndex < 0
            ? len - 1
            : (folderCompleteActiveIndex - 1 + len) % len;
        }
        folderCompleteExplicitSelection = true;
        renderFolderCompletions();
        return;
      }
      if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
        if (
          folderCompleteOpen &&
          folderCompleteExplicitSelection &&
          folderCompleteActiveIndex >= 0 &&
          folderCompleteActiveIndex < folderCompleteMatches.length
        ) {
          if (typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          applyFolderCompletion(inputEl, folderCompleteMatches[folderCompleteActiveIndex], true);
          return;
        }
        if (!startBtn || !startBtn.disabled) {
          if (typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          closeFolderCompletions();
          startSurfaceInFolder(inputEl);
        }
      }
    }

    async function startSurfaceInFolder(inputEl) {
      if (inputEl && inputEl.id === "rail-start-folder") {
        const railCtrl = getRailStartControls();
        if (railCtrl) {
          surfaceStartControls = railCtrl;
        }
      }
      closeFolderCompletions();
      const folder = String(inputEl ? inputEl.value : "").trim();
      surfaceStartFolderValue = folder;
      if (!folder) {
        clearSurfaceStartConfirm();
        surfaceStartError = "Enter a folder path.";
        syncSurfaceStartControls();
        return;
      }
      const createIfMissing = surfaceStartConfirmFolder !== null && surfaceStartConfirmFolder === folder;
      clearSurfaceStartConfirm();
      surfaceStarting = true;
      surfaceStartError = "";
      syncSurfaceStartControls();
      const headers = { "Content-Type": "application/json" };
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      const bodyPayload = createIfMissing
        ? { folder, create_if_missing: true }
        : { folder };
      let res;
      try {
        res = await fetch("/api/surfaces/start", {
          method: "POST",
          headers,
          body: JSON.stringify(bodyPayload),
        });
      } catch (err) {
        const errMsg = err && err.message ? err.message : String(err);
        surfaceStarting = false;
        surfaceStartError = errMsg;
        syncSurfaceStartControls();
        return;
      }
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
      }
      if (!res.ok) {
        let parsedErrBody = null;
        let rawErrText = null;
        if (typeof res.text === "function") {
          try {
            rawErrText = await res.text();
            parsedErrBody = JSON.parse(rawErrText);
          } catch (_) {
            parsedErrBody = null;
          }
        } else if (typeof res.json === "function") {
          try {
            parsedErrBody = await res.json();
          } catch (_) {
            parsedErrBody = null;
          }
        }
        if (
          res.status === 404 &&
          isPlainObject(parsedErrBody) &&
          parsedErrBody.code === "folder_not_found"
        ) {
          surfaceStarting = false;
          surfaceStartError = "";
          const isRail = Boolean(surfaceStartControls && surfaceStartControls.kind === "rail");
          if ((isRail && railStartFormOpen) || (!isRail && surfaceSwitcherOpen)) {
            surfaceStartConfirmFolder = folder;
            surfaceStartConfirmPath = typeof parsedErrBody.path === "string" && parsedErrBody.path
              ? parsedErrBody.path
              : folder;
          }
          syncSurfaceStartControls();
          return;
        }
        let errMsg;
        if (isPlainObject(parsedErrBody) && typeof parsedErrBody.error === "string") {
          errMsg = parsedErrBody.error;
        } else if (typeof rawErrText === "string" && rawErrText.trim()) {
          errMsg = "/api/surfaces/start failed with HTTP " + res.status + ": " + rawErrText.trim();
        } else {
          errMsg = "/api/surfaces/start failed with HTTP " + res.status + " (missing error field in response)";
        }
        surfaceStarting = false;
        surfaceStartError = errMsg;
        syncSurfaceStartControls();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        const errMsg = "/api/surfaces/start returned invalid JSON: " + (err && err.message ? err.message : String(err));
        surfaceStarting = false;
        surfaceStartError = errMsg;
        syncSurfaceStartControls();
        return;
      }
      if (!isPlainObject(data) || typeof data.url !== "string" || !data.url) {
        const errMsg = "/api/surfaces/start returned no surface address";
        surfaceStarting = false;
        surfaceStartError = errMsg;
        syncSurfaceStartControls();
        return;
      }
      surfaceStarting = false;
      surfaceStartError = "";
      surfaceStartFolderValue = "";
      clearSurfaceStartConfirm();
      syncSurfaceStartControls();
      if (railStartFormOpen) {
        closeRailStartForm(false);
      }
      navigateToSurface(data.url);
    }

    function formatStoppedLastUsed(ts) {
      return new Date(ts * 1000).toLocaleString();
    }

    function copyResumeCommand(cmd, btn) {
      if (typeof navigator !== "undefined" && navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
        navigator.clipboard.writeText(cmd).then(() => {
          if (btn) {
            btn.textContent = "Copied";
            setTimeout(() => {
              btn.textContent = "Copy";
            }, 1500);
          }
        }).catch(() => {});
      }
    }

    function getActivePeerLinks() {
      if (isPlainObject(sessionState) && Array.isArray(sessionState.peer_links)) {
        return sessionState.peer_links;
      }
      return [];
    }

    function getActiveSurfaceDisplayName() {
      if (isPlainObject(sessionState)) {
        if (typeof sessionState.surface_name === "string" && sessionState.surface_name.trim()) {
          return sessionState.surface_name.trim();
        }
        if (typeof sessionState.repo === "string" && sessionState.repo.trim()) {
          return sessionState.repo.trim();
        }
      }
      const list = Array.isArray(state.surfacesList) && state.surfacesList.length > 0
        ? state.surfacesList
        : cachedRunningSurfaces;
      if (Array.isArray(list)) {
        const current = list.find(s => isActiveSurfaceEntry(s));
        if (current && typeof current.name === "string" && current.name.trim()) {
          return current.name.trim();
        }
      }
      return "current";
    }

    function formatPeerLinkRelativeTime(ageSec) {
      const secs = Math.max(0, Math.floor(ageSec));
      if (secs < 60) {
        return "just now";
      }
      if (secs < 3600) {
        return String(Math.floor(secs / 60)) + "m ago";
      }
      const hours = Math.floor(secs / 3600);
      const mins = Math.floor((secs % 3600) / 60);
      return mins > 0 ? String(hours) + "h " + String(mins) + "m ago" : String(hours) + "h ago";
    }

    function peerLinkDirectionGlyph(direction) {
      if (direction === "sent") return "\u2192";
      if (direction === "received") return "\u2190";
      return "\u2194";
    }

    function formatPeerLinkTooltip(peerName, activeName, link, ageSec) {
      const rel = formatPeerLinkRelativeTime(ageSec);
      const glyph = peerLinkDirectionGlyph(link.direction);
      const pair = link.direction === "both"
        ? peerName + " " + glyph + " " + activeName
        : activeName + " " + glyph + " " + peerName;
      const preview = typeof link.preview === "string" ? link.preview.trim() : "";
      if (preview) {
        return pair + " \u00b7 " + rel + ' \u00b7 "' + preview + '"';
      }
      return pair + " \u00b7 " + rel;
    }

    function resolvePeerLinkForSurface(surface, peerLinks, nowMs) {
      if (!isPlainObject(surface) || isActiveSurfaceEntry(surface)) {
        return null;
      }
      const links = Array.isArray(peerLinks) ? peerLinks : getActivePeerLinks();
      if (links.length === 0) {
        return null;
      }
      const surfaceId = typeof surface.id === "string" && surface.id.trim() ? surface.id.trim() : "";
      const surfaceName = typeof surface.name === "string" && surface.name.trim() ? surface.name.trim() : "";
      let matched = null;
      if (surfaceId) {
        matched = links.find(
          l => isPlainObject(l) && typeof l.surface_id === "string" && l.surface_id.trim() === surfaceId
        ) || null;
      }
      if (!matched && surfaceName) {
        matched = links.find(
          l => isPlainObject(l) && typeof l.name === "string" && l.name.trim() === surfaceName
        ) || null;
      }
      if (!matched || typeof matched.last_at !== "number" || !Number.isFinite(matched.last_at)) {
        return null;
      }
      const nowSec = Math.floor((typeof nowMs === "number" && Number.isFinite(nowMs) ? nowMs : Date.now()) / 1000);
      const ageSec = Math.max(0, nowSec - matched.last_at);
      if (ageSec > PEER_LINK_RECENT_SECS) {
        return null;
      }
      const tier = ageSec < PEER_LINK_ACTIVE_SECS ? "active" : "recent";
      const tierClass = tier === "active" ? "surface-peer-active" : "surface-peer-recent";
      const badgeClass = tier === "active"
        ? "surface-peer-badge surface-peer-badge-active"
        : "surface-peer-badge surface-peer-badge-recent";
      const glyph = peerLinkDirectionGlyph(matched.direction);
      const peerLabel = surfaceName || matched.name || surfaceId;
      const activeLabel = getActiveSurfaceDisplayName();
      const tooltip = formatPeerLinkTooltip(peerLabel, activeLabel, matched, ageSec);
      return {
        link: matched,
        tier,
        tierClass,
        badgeClass,
        direction: matched.direction,
        glyph,
        ageSec,
        tooltip,
      };
    }

    function refreshOpenSurfaceSwitcherPeerHighlights() {
      if (
        !surfaceSwitcherOpen ||
        surfaceStarting ||
        surfaceStopConfirming ||
        surfaceStartConfirmFolder !== null ||
        typeof document === "undefined"
      ) {
        return;
      }
      const active = document.activeElement;
      if (active && active.id === "surface-start-folder") {
        return;
      }
      const list = document.getElementById("surface-switcher-list");
      const surfaces = Array.isArray(state.surfacesList) && state.surfacesList.length > 0
        ? state.surfacesList
        : cachedRunningSurfaces;
      if (list && Array.isArray(surfaces) && surfaces.length > 0) {
        renderSurfaceList(list, surfaces, lastSurfaceSwitcherStopped, lastSurfaceSwitcherFolders);
      }
    }

    function renderSurfaceList(container, surfaces, stopped, folders) {
      const needsAttn = typeof isSurfaceNeedingAttention === "function"
        ? isSurfaceNeedingAttention
        : isSurfaceWaiting;
      const list = Array.isArray(surfaces)
        ? surfaces.slice().sort((a, b) => (needsAttn(b) ? 1 : 0) - (needsAttn(a) ? 1 : 0))
        : [];
      const stoppedList = Array.isArray(stopped) ? stopped : [];
      const folderList = Array.isArray(folders) ? folders : [];
      lastSurfaceSwitcherStopped = stoppedList.slice();
      lastSurfaceSwitcherFolders = folderList.slice();
      container.textContent = "";

      const staleCount = list.filter(s => s && s.stale === true).length;
      if (staleCount > 0 || reloadAllStaleInFlight || reloadAllStaleSummary) {
        const staleBar = document.createElement("div");
        staleBar.className = "surface-switcher-stale-bar";

        const summaryEl = document.createElement("div");
        summaryEl.className = "surface-switcher-stale-summary";
        summaryEl.textContent = reloadAllStaleSummary;
        summaryEl.hidden = !reloadAllStaleSummary;

        if (staleCount > 0 || reloadAllStaleInFlight) {
          const reloadAllBtn = document.createElement("button");
          reloadAllBtn.type = "button";
          reloadAllBtn.className = "surface-switcher-reload-all-btn";
          reloadAllBtn.setAttribute("data-reload-all-stale", "true");
          reloadAllBtn.disabled = reloadAllStaleInFlight || !surfaceToken;
          reloadAllBtn.textContent = reloadAllStaleInFlight
            ? "Reloading\u2026"
            : "Reload all stale (" + staleCount + ")";
          reloadAllBtn.addEventListener("click", (e) => {
            if (e && typeof e.stopPropagation === "function") {
              e.stopPropagation();
            }
            handleReloadAllStale(reloadAllBtn, summaryEl);
          });
          staleBar.appendChild(reloadAllBtn);
        }

        staleBar.appendChild(summaryEl);
        container.appendChild(staleBar);
      }

      for (const s of list) {
        const isCurrent = isActiveSurfaceEntry(s);
        const hasUrl = Boolean(s && typeof s.url === "string" && s.url.length > 0);
        const idStr = s && s.id != null ? String(s.id) : "";
        const nameStr = s && s.name != null ? String(s.name) : "";
        const rootStr = s && s.root != null ? String(s.root) : "";
        const doingStr = s && s.doing != null ? String(s.doing) : "";
        const stateStr = s && typeof s.state === "string" ? s.state : "idle";

        const peerMatch = isCurrent ? null : resolvePeerLinkForSurface(s);
        let row;
        if (isCurrent) {
          row = document.createElement("div");
          row.className = "surface-switcher-row surface-switcher-current";
          row.setAttribute("role", "option");
          row.setAttribute("aria-selected", "true");
          row.setAttribute("aria-current", "true");
          row.setAttribute("data-surface-id", idStr);
        } else if (!hasUrl) {
          row = document.createElement("div");
          row.className = peerMatch
            ? "surface-switcher-row surface-switcher-disabled " + peerMatch.tierClass
            : "surface-switcher-row surface-switcher-disabled";
          row.setAttribute("role", "option");
          row.setAttribute("aria-selected", "false");
          row.setAttribute("aria-disabled", "true");
          row.disabled = true;
          row.setAttribute("data-surface-id", idStr);
        } else {
          row = document.createElement("div");
          row.className = peerMatch
            ? "surface-switcher-row surface-switcher-item " + peerMatch.tierClass
            : "surface-switcher-row surface-switcher-item";
          row.setAttribute("role", "option");
          row.setAttribute("tabindex", "0");
          row.setAttribute("aria-selected", "false");
          row.setAttribute("data-surface-id", idStr);
          row.setAttribute("data-surface-url", s.url);
          if (row.dataset) {
            row.dataset.surfaceId = idStr;
            row.dataset.surfaceUrl = s.url;
          }
          row.addEventListener("keydown", (e) => {
            if (!e || e.target !== row) return;
            if (e.key === "Enter" || e.key === " ") {
              if (typeof e.preventDefault === "function") e.preventDefault();
              navigateToSurface(s.url, idStr || undefined);
            }
          });
        }
        if (peerMatch) {
          row.setAttribute("title", peerMatch.tooltip);
        }

        const head = document.createElement("div");
        head.className = "surface-switcher-head";

        if (!isCurrent && needsAttn(s)) {
          const rowDot = document.createElement("span");
          rowDot.className = "surface-switcher-attention-dot";
          rowDot.setAttribute("aria-hidden", "true");
          head.appendChild(rowDot);
        }

        const nameEl = document.createElement("span");
        nameEl.className = "surface-switcher-name";
        nameEl.textContent = nameStr;
        head.appendChild(nameEl);

        if (s && s.branch !== null && s.branch !== undefined) {
          const branchEl = document.createElement("span");
          branchEl.className = "surface-switcher-branch";
          branchEl.textContent = String(s.branch);
          head.appendChild(branchEl);
        }

        const versionLabel = formatVersionLabel(s && s.version);
        if (versionLabel) {
          const versionEl = document.createElement("span");
          versionEl.className = "surface-switcher-version";
          versionEl.textContent = versionLabel;
          head.appendChild(versionEl);
        }

        if (s && s.stale === true) {
          const staleEl = document.createElement("span");
          staleEl.className = "surface-switcher-stale-badge";
          staleEl.textContent = "stale";
          head.appendChild(staleEl);
        }

        if (isCurrent) {
          const badgeEl = document.createElement("span");
          badgeEl.className = "surface-switcher-badge";
          badgeEl.textContent = "current";
          head.appendChild(badgeEl);
        }

        if (stateStr === "approval" || stateStr === "replied") {
          const stateBadge = document.createElement("span");
          stateBadge.className = "surface-switcher-state-badge surface-switcher-state-waiting";
          stateBadge.textContent = "waiting on you";
          head.appendChild(stateBadge);

          const detailEl = document.createElement("span");
          detailEl.className = "surface-switcher-state-detail";
          detailEl.textContent = stateStr === "approval" ? "needs your approval" : "replied";
          head.appendChild(detailEl);
        } else if (needsAttn(s) && s && typeof s.attention_reason === "string" && s.attention_reason.trim()) {
          const stateBadge = document.createElement("span");
          stateBadge.className = "surface-switcher-state-badge surface-switcher-state-waiting";
          stateBadge.textContent = s.attention_reason.trim();
          head.appendChild(stateBadge);
        } else if (stateStr === "working") {
          const stateBadge = document.createElement("span");
          stateBadge.className = "surface-switcher-state-badge surface-switcher-state-working";
          stateBadge.textContent = "working";
          head.appendChild(stateBadge);
        }

        if (peerMatch) {
          const peerBadge = document.createElement("span");
          peerBadge.className = peerMatch.badgeClass;
          peerBadge.textContent = peerMatch.glyph;
          peerBadge.setAttribute("title", peerMatch.tooltip);
          peerBadge.setAttribute("aria-label", peerMatch.tooltip);
          peerBadge.setAttribute("data-peer-direction", peerMatch.direction);
          peerBadge.setAttribute("data-peer-tier", peerMatch.tier);
          head.appendChild(peerBadge);
        }

        const stopErrorEl = document.createElement("div");
        stopErrorEl.className = "surface-switcher-row-error";
        stopErrorEl.setAttribute("role", "alert");
        stopErrorEl.hidden = true;

        const stopState = surfaceStopStates.get(idStr) || "idle";
        const stopBtn = document.createElement("button");
        stopBtn.type = "button";
        stopBtn.setAttribute("data-stop-surface-id", idStr);
        stopBtn.setAttribute("title", "Close surface (chat history stays saved)");
        applyStopButtonState(stopBtn, stopState);
        stopBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          if (stopBtn.disabled) return;
          const currentStopState = stopBtn.getAttribute("data-stop-state") || "idle";
          if (currentStopState === "idle") {
            setSurfaceStopState(idStr, "confirm");
            applyStopButtonState(stopBtn, "confirm");
            stopErrorEl.textContent = "";
            stopErrorEl.hidden = true;
            return;
          }
          const isForce = currentStopState === "force";
          stopBtn.disabled = true;
          stopBtn.textContent = "Closing\u2026";
          if (isCurrent) {
            stopCurrentSurface(idStr, nameStr, stopBtn, stopErrorEl, isForce, list);
          } else {
            stopOtherSurface(idStr, stopBtn, stopErrorEl, isForce);
          }
        });
        head.appendChild(stopBtn);

        row.appendChild(head);

        const rootEl = document.createElement("div");
        rootEl.className = "surface-switcher-root mono";
        rootEl.setAttribute("title", rootStr);
        rootEl.textContent = "\u200e" + rootStr;
        row.appendChild(rootEl);

        const doingEl = document.createElement("div");
        doingEl.className = "surface-switcher-doing";
        doingEl.textContent = doingStr;
        row.appendChild(doingEl);

        if (!hasUrl) {
          const errorEl = document.createElement("div");
          errorEl.className = "surface-switcher-row-error";
          errorEl.textContent = s && s.error != null ? String(s.error) : "surface unavailable";
          row.appendChild(errorEl);
        }

        if (stopErrorEl) {
          row.appendChild(stopErrorEl);
        }

        container.appendChild(row);
      }

      if (!list.some(s => !s || !isActiveSurfaceEntry(s))) {
        const emptyEl = document.createElement("div");
        emptyEl.className = "surface-switcher-empty";
        emptyEl.textContent = "No other surfaces are running.";
        container.appendChild(emptyEl);
      }

      const startRow = document.createElement("div");
      startRow.className = "surface-switcher-start";

      const startLabel = document.createElement("label");
      startLabel.className = "surface-switcher-start-label";
      startLabel.setAttribute("for", "surface-start-folder");
      startLabel.textContent = "Start a surface in another folder";
      startRow.appendChild(startLabel);

      const startControls = document.createElement("div");
      startControls.className = "surface-switcher-start-controls";

      const folderInput = document.createElement("input");
      folderInput.id = "surface-start-folder";
      folderInput.type = "text";
      folderInput.className = "surface-switcher-start-input mono";
      folderInput.setAttribute("list", "surface-start-folders-list");
      folderInput.setAttribute("placeholder", "/path/to/folder");
      folderInput.setAttribute("autocomplete", "off");
      folderInput.setAttribute("spellcheck", "false");
      folderInput.spellcheck = false;
      folderInput.value = surfaceStartFolderValue;
      folderInput.disabled = surfaceStarting;

      const dataList = document.createElement("datalist");
      dataList.id = "surface-start-folders-list";
      for (const folder of folderList) {
        const opt = document.createElement("option");
        opt.value = folder;
        opt.setAttribute("value", folder);
        dataList.appendChild(opt);
      }

      const startBtn = document.createElement("button");
      startBtn.type = "button";
      startBtn.className = "surface-switcher-start-btn";

      const completeListEl = document.createElement("div");
      completeListEl.id = "surface-start-completions";
      completeListEl.className = "surface-switcher-completions";
      completeListEl.setAttribute("role", "listbox");
      completeListEl.setAttribute("aria-label", "Matching folders");
      completeListEl.hidden = true;

      const startHintEl = document.createElement("div");
      startHintEl.className = "surface-switcher-start-hint";
      startHintEl.setAttribute("role", "status");

      const startErrEl = document.createElement("div");
      startErrEl.className = "surface-switcher-start-error";
      startErrEl.setAttribute("role", "alert");

      const switcherControls = {
        kind: "switcher",
        inputEl: folderInput,
        startBtn,
        hintEl: startHintEl,
        errEl: startErrEl,
        completeListEl,
      };
      folderInput.addEventListener("focus", () => {
        surfaceStartControls = switcherControls;
      });
      folderInput.addEventListener("input", () => {
        surfaceStartControls = switcherControls;
        surfaceStartFolderValue = folderInput.value;
        if (surfaceStartConfirmFolder !== null) {
          clearSurfaceStartConfirm();
          syncSurfaceStartControls();
        }
        scheduleFolderCompletions(folderInput);
      });
      folderInput.addEventListener("keydown", (e) => {
        surfaceStartControls = switcherControls;
        handleFolderInputKeydown(e, folderInput, startBtn, null);
      });
      startBtn.addEventListener("click", (e) => {
        if (e && typeof e.stopPropagation === "function") {
          e.stopPropagation();
        }
        if (startBtn.disabled) return;
        surfaceStartControls = switcherControls;
        startSurfaceInFolder(folderInput);
      });

      surfaceStartControls = switcherControls;
      syncSurfaceStartControls();

      startControls.appendChild(folderInput);
      startControls.appendChild(dataList);
      startControls.appendChild(startBtn);
      startRow.appendChild(startControls);
      startRow.appendChild(completeListEl);
      startRow.appendChild(startHintEl);
      startRow.appendChild(startErrEl);
      renderFolderCompletions();
      container.appendChild(startRow);

      if (stoppedList.length > 0) {
        const heading = document.createElement("div");
        heading.className = "surface-switcher-section-heading";
        heading.textContent = "Stopped in this folder";
        container.appendChild(heading);

        for (const s of stoppedList) {
          const idStr = s && s.id != null ? String(s.id) : "";
          const nameStr = s && s.name != null ? String(s.name) : "";
          const cmd = "blyte --resume " + nameStr;

          const row = document.createElement("div");
          row.className = "surface-switcher-row surface-switcher-stopped";
          row.setAttribute("data-stopped-surface-id", idStr);

          const head = document.createElement("div");
          head.className = "surface-switcher-head";

          const nameEl = document.createElement("span");
          nameEl.className = "surface-switcher-name";
          nameEl.textContent = nameStr;
          head.appendChild(nameEl);

          const lastUsedEl = document.createElement("span");
          lastUsedEl.className = "surface-switcher-last-used";
          lastUsedEl.textContent = formatStoppedLastUsed(s.last_used);
          head.appendChild(lastUsedEl);

          row.appendChild(head);

          if (typeof s.last_message === "string" && s.last_message.length > 0) {
            const msgEl = document.createElement("div");
            msgEl.className = "surface-switcher-stopped-message";
            msgEl.textContent = s.last_message;
            row.appendChild(msgEl);
          }

          const cmdRow = document.createElement("div");
          cmdRow.className = "surface-switcher-resume-row";

          const codeEl = document.createElement("code");
          codeEl.className = "surface-switcher-resume-cmd mono";
          codeEl.textContent = cmd;
          cmdRow.appendChild(codeEl);

          const copyBtn = document.createElement("button");
          copyBtn.type = "button";
          copyBtn.className = "surface-switcher-copy-btn";
          copyBtn.textContent = "Copy";
          copyBtn.addEventListener("click", () => {
            copyResumeCommand(cmd, copyBtn);
          });
          cmdRow.appendChild(copyBtn);

          row.appendChild(cmdRow);
          container.appendChild(row);
        }
      }
    }

    function renderSurfaceListError(message) {
      return '<div class="surface-switcher-error" role="alert">' + escapeHtml(message) + '</div>';
    }

    function closeSurfaceSwitcher() {
      surfaceSwitcherOpen = false;
      surfaceSwitcherReqId += 1;
      clearAllSurfaceStopStates();
      reloadAllStaleSummary = "";
      clearSurfaceStartConfirm();
      closeFolderCompletions();
      if (!surfaceStarting) {
        surfaceStartError = "";
      }
      syncSurfaceStartControls();
      if (typeof document === "undefined") return;
      const btn = document.getElementById("surface-switcher");
      if (btn) btn.setAttribute("aria-expanded", "false");
      const list = document.getElementById("surface-switcher-list");
      if (list) list.hidden = true;
    }

    function buildSurfaceNavigationUrl(url) {
      if (!workspaceRailOpen && !workspaceRailTouched && !inspectorCollapsed && !inspectorCollapsedTouched) {
        return url;
      }
      try {
        const parsed = new URL(url, window.location.href);
        const hashParams = new URLSearchParams(parsed.hash.replace(/^#/, ""));
        if (workspaceRailOpen || workspaceRailTouched) {
          hashParams.set("rail", workspaceRailOpen ? "1" : "0");
        }
        if (inspectorCollapsed || inspectorCollapsedTouched) {
          hashParams.set("inspector", inspectorCollapsed ? "1" : "0");
        }
        const nextHash = hashParams.toString();
        parsed.hash = nextHash ? "#" + nextHash : "";
        return parsed.toString();
      } catch (_) {
        return url;
      }
    }

    function resetPerSurfaceStateForSwitch() {
      const prevAbortController = activeSurfaceAbortController;
      activeSurfaceAbortController = typeof AbortController === "function" ? new AbortController() : null;
      if (prevAbortController) {
        if (typeof prevAbortController.abort !== "function") {
          throw new Error("activeSurfaceAbortController is missing abort()");
        }
        prevAbortController.abort();
      }

      if (typeof disconnectSessionStream === "function") {
        disconnectSessionStream();
      }
      sessionStreamReconnectAttempt = 0;

      if (typeof clearStreamingDraft === "function") clearStreamingDraft();
      if (typeof clearStreamingShell === "function") clearStreamingShell();
      if (typeof clearAllBackgroundShells === "function") clearAllBackgroundShells();
      if (typeof cancelStreamingDraftFrame === "function") cancelStreamingDraftFrame();
      if (typeof cancelStreamingShellFrame === "function") cancelStreamingShellFrame();
      if (typeof cancelBackgroundShellFrame === "function") cancelBackgroundShellFrame();
      backgroundActiveShellInFlight = false;
      killBackgroundShellInFlight.clear();
      if (typeof removePendingShellCard === "function") removePendingShellCard();
      if (typeof revokeAllMessageObjectUrls === "function") revokeAllMessageObjectUrls();
      if (typeof closeAtFilePopover === "function") closeAtFilePopover();

      sessionState = null;
      hasAppliedInitialSession = false;
      knownBootId = null;
      knownVersion = null;
      surfaceStale = false;
      surfaceReloading = false;
      modelsList = [];
      modelsLoadError = null;
      modelsUnavailable = [];
      lastTurnContext = null;
      sessionBusy = false;
      cancelActiveInFlight = false;
      waitingReplyUnseen = false;
      pendingApprovalFromSession = false;
      lastSeqSeen = 0;
      initialEventsLoaded = false;
      chatJumpLatestVisible = false;
      chatJumpLatestUnread = false;
      surfacePermissionMode = "ask";
      surfaceYoloEnabled = false;
      permissionModeInFlight = false;

      if (typeof shellInFlight !== "undefined") shellInFlight = false;
      if (typeof queuedShellCards !== "undefined") queuedShellCards.length = 0;
      if (typeof cancelledQueuedSeqs !== "undefined") cancelledQueuedSeqs.clear();
      if (typeof cancelQueuedInFlight !== "undefined") cancelQueuedInFlight.clear();
      if (typeof hasMoreEarlierEvents !== "undefined") hasMoreEarlierEvents = false;
      if (typeof oldestEventSeq !== "undefined") oldestEventSeq = null;
      if (typeof loadingEarlierEvents !== "undefined") loadingEarlierEvents = false;
      if (typeof answeredApprovalIds !== "undefined") answeredApprovalIds.clear();
      if (typeof lastPendingApprovalBarSig !== "undefined") lastPendingApprovalBarSig = "";
      if (typeof shellOutputsByKey !== "undefined") shellOutputsByKey.clear();
      if (typeof contextResetError !== "undefined") contextResetError = "";
      if (typeof contextResetInFlight !== "undefined") contextResetInFlight = false;
      streamingDraftTurnEndRefreshNeeded = false;

      mcpServers = [];
      mcpError = "";
      openMcpToolLists.clear();
      openMcpOAuthEditors.clear();
      mcpOAuthDrafts.clear();
      mcpBusyServers.clear();
      mcpPendingAuthUrls.clear();
      lastRenderedMcpListKey = null;

      seenSeqs.clear();
      composerHistory.length = 0;
      composerHistorySeqs.clear();
      composerHistoryIndex = -1;
      composerHistoryDraft = "";
      composerHistorySeedLength = 0;
      queuedUserSeqs.length = 0;
      openToolsByName.clear();
      approvalsById.clear();
      nextReplyId = 0;
      activeReply = null;
      queuedReplies.length = 0;

      liveRuns = { generated_at: 0, repo: "", running: [], runs: [], skipped: [] };
      allGroups = [];
      runsError = "";
      runsRefetchNeeded = false;
      if (runsRefetchTimer !== null) {
        clearTimeout(runsRefetchTimer);
        runsRefetchTimer = null;
      }
      liveRequests = [];
      requestsError = "";
      requestsRefetchNeeded = false;
      if (requestsRefetchTimer !== null) {
        clearTimeout(requestsRefetchTimer);
        requestsRefetchTimer = null;
      }
      requestArchiveInFlight.clear();
      requestCardErrors.clear();
      lastRequestsSig = "";

      focusedGroup = null;
      openDetails.clear();
      runDiffs.clear();
      reviewAskInFlight.clear();
      pendingNoteAction.clear();
      noteDrafts.clear();
      noteErrors.clear();
      cardErrors.clear();
      decisionInFlight.clear();
      acceptAllCleanInFlight.clear();
      pendingUndoConfirm.clear();
      undoInFlight.clear();
      undoResults.clear();
      lastQueueSig = "";
      lastMapSig = "";
      openMapGroup = null;
      selectedMapUnit = null;
      selectedMapStructure = null;
      openMapDetailDiffs.clear();
      if (typeof invalidateMapState === "function") {
        invalidateMapState();
      } else {
        mapState = null;
      }
      if (typeof invalidateGitChangesState === "function") {
        invalidateGitChangesState();
      } else {
        gitChangesLoadSeq += 1;
        gitChangesLoadGeneration = null;
        gitChangesRefreshPromise = null;
        gitChangesRefreshGeneration = null;
        gitChangesState = null;
        gitChangesCount = null;
        gitChangesExpandedPaths.clear();
        gitChangesDiffs.clear();
      }
      if (typeof resetSurfaceSummaryState === "function") {
        resetSurfaceSummaryState();
      } else {
        surfaceSummaryState = createInitialSurfaceSummaryState();
      }
      if (typeof closeSlashCmdPopover === "function") {
        closeSlashCmdPopover();
      }
      if (openReportKey !== null) {
        openReportKey = null;
        lastReportReaderKey = null;
        reportReaderError = "";
      }
      if (typeof closeRunLog === "function") {
        closeRunLog(false);
      }

      telemetryLastSeq = 0;
      if (typeof resetLiveTelemetry === "function") {
        resetLiveTelemetry();
      }
      optimisticDecisionKeys.clear();
      runsDecisionEpoch = 0;
      if (typeof clearDecisionHeaderError === "function") {
        clearDecisionHeaderError();
      }

      if (typeof stopProviderReauthPolling === "function") {
        stopProviderReauthPolling();
      }
      providerHealthState = null;
      providerHealthLastCheckedAt = 0;
      providerReauthStarting = false;
      if (typeof renderProviderHealthBanner === "function") {
        renderProviderHealthBanner();
      }

      attachedReports.length = 0;
      pendingAttachments.length = 0;
      pendingPastes.clear();
      nextPasteNumber = 0;
      uploadsInFlight = 0;
      userMessageDataBySeq.clear();
      imageLoadSeqByMsgSeq.clear();

      if (typeof awayAttentionRestoredForKey !== "undefined") awayAttentionRestoredForKey = null;
      if (typeof unreadAttentionCount !== "undefined") unreadAttentionCount = 0;
      if (typeof seenCurrentAttentionKeys !== "undefined") seenCurrentAttentionKeys.clear();
      if (typeof baselineRunsAttentionLoaded !== "undefined") baselineRunsAttentionLoaded = false;
      if (typeof seenRunAttentionKeys !== "undefined") seenRunAttentionKeys.clear();
      if (typeof baselineRequestsAttentionLoaded !== "undefined") baselineRequestsAttentionLoaded = false;
      if (typeof seenRequestAttentionKeys !== "undefined") seenRequestAttentionKeys.clear();

      if (typeof document !== "undefined") {
        const threadEl = document.getElementById("conversation-thread");
        if (threadEl) threadEl.innerHTML = "";
        const activityEl = document.getElementById("activity");
        if (activityEl) activityEl.innerHTML = "";
        const activityListEl = document.getElementById("activity-list");
        if (activityListEl) activityListEl.innerHTML = "";
        const readerEl = document.getElementById("report-reader");
        if (readerEl) readerEl.innerHTML = "";
        const summaryEl = document.getElementById("summary-view");
        if (summaryEl) summaryEl.innerHTML = "";
        const stoppedEl = document.getElementById("surface-stopped");
        if (stoppedEl) {
          stoppedEl.textContent = "";
          stoppedEl.hidden = true;
        }
        const noRepoEl = document.getElementById("no-repo-badge");
        if (noRepoEl) {
          noRepoEl.innerHTML = "";
          noRepoEl.title = "";
          if (typeof noRepoEl.removeAttribute === "function") {
            noRepoEl.removeAttribute("title");
          }
          noRepoEl.hidden = true;
        }
        renderSurfaceBranch(null, false);
        const jumpBtn = document.getElementById("chat-jump-latest");
        if (jumpBtn) jumpBtn.hidden = true;
        if (typeof setHeaderError === "function") setHeaderError("");
        if (typeof setComposerError === "function") setComposerError("");
        if (typeof setQueueError === "function") setQueueError("");
        const sendBtn = document.getElementById("conversation-send");
        if (sendBtn) sendBtn.disabled = !surfaceToken || uploadsInFlight > 0 || shellInFlight;
        const attachBtn = document.getElementById("composer-attach");
        if (attachBtn) attachBtn.disabled = !surfaceToken || uploadsInFlight > 0;
        if (typeof renderAttachedReports === "function") renderAttachedReports();
        if (typeof renderPendingApprovalBar === "function") renderPendingApprovalBar();
        if (typeof renderLoadEarlierButton === "function") renderLoadEarlierButton();
        if (typeof renderPermissionModeButton === "function") renderPermissionModeButton();
        if (typeof renderIntegrationsPanel === "function") renderIntegrationsPanel();
        if (typeof renderContextRing === "function") renderContextRing();
        if (typeof renderContextPopover === "function") renderContextPopover();
        if (typeof updateSurfaceRuntimeUI === "function") updateSurfaceRuntimeUI();
        if (typeof updateWorkingState === "function") updateWorkingState();
      }
    }

    const composerDraftsBySurface = new Map();

    function switchToSurfaceInPlace(surfaceId, options) {
      if (typeof surfaceId !== "string") return false;
      const targetId = surfaceId.trim();
      if (!targetId) return false;
      const force = Boolean(options && options.force);
      const prevSurfaceId = getEffectiveActiveSurfaceId();
      if (!force && targetId === prevSurfaceId) {
        closeSurfaceSwitcher();
        return true;
      }

      const composerEl = typeof document !== "undefined" ? document.getElementById("conversation-input") : null;
      if (composerEl && prevSurfaceId && prevSurfaceId !== targetId) {
        const currentDraft = typeof composerEl.value === "string" ? composerEl.value : "";
        if (currentDraft) {
          composerDraftsBySurface.set(prevSurfaceId, currentDraft);
        } else {
          composerDraftsBySurface.delete(prevSurfaceId);
        }
      }

      closeSurfaceSwitcher();
      if (typeof dismissAttentionToast === "function") {
        dismissAttentionToast();
      }
      if (chatSearchOpen && typeof closeChatSearch === "function") {
        closeChatSearch(false);
      }

      surfaceSwitchGeneration += 1;
      activeSurfaceId = targetId;
      if (surfaceToken) {
        pollingStopped = false;
      }

      resetPerSurfaceStateForSwitch();
      if (composerEl && prevSurfaceId !== targetId) {
        composerEl.value = composerDraftsBySurface.get(targetId) || "";
        if (typeof updateComposerMode === "function") updateComposerMode();
        if (typeof resizeComposer === "function") resizeComposer();
      }
      if (prevSurfaceId !== targetId) {
        shellHistoryMemory = [];
        if (typeof composerHistory !== "undefined" && Array.isArray(composerHistory)) {
          composerHistory.length = 0;
        }
        if (typeof composerHistoryIndex !== "undefined") {
          composerHistoryIndex = -1;
        }
        if (typeof composerHistoryDraft !== "undefined") {
          composerHistoryDraft = "";
        }
        if (typeof seedComposerHistoryFromPersistedShell === "function") {
          seedComposerHistoryFromPersistedShell();
        }
      }

      cachedRunningSurfaces = normalizeSurfacesForActiveView(cachedRunningSurfaces);
      state.surfacesList = normalizeSurfacesForActiveView(state.surfacesList);

      const runningList = getRunningSurfacesInRailOrder();
      const targetEntry = runningList.find(s => isPlainObject(s) && s.id === targetId) || null;
      const displayName = targetEntry && typeof targetEntry.name === "string" && targetEntry.name
        ? targetEntry.name
        : "";

      if (typeof document !== "undefined" && displayName) {
        const switcherEl = document.getElementById("surface-switcher");
        if (switcherEl) {
          const labelEl = typeof switcherEl.querySelector === "function"
            ? switcherEl.querySelector(".surface-switcher-label")
            : null;
          if (labelEl) {
            labelEl.textContent = displayName;
          } else {
            switcherEl.textContent = displayName;
          }
        }
        updateDocumentTitle(displayName);
      }
      if (targetEntry && typeof targetEntry.branch === "string" && targetEntry.branch.trim()) {
        renderSurfaceBranch(targetEntry.branch, targetEntry.git_dirty === true);
      } else {
        renderSurfaceBranch(null, false);
      }

      renderWorkspaceRail(state.surfacesList);
      updateSwitcherWaitingDot(runningList);
      if (commandPaletteOpen && typeof renderCommandPalette === "function") {
        renderCommandPalette();
      }
      if (typeof renderAll === "function") {
        renderAll(true);
      }
      updateSurfaceHash(targetId);

      if (!pollingStopped) {
        if (typeof loadInitialSession === "function") loadInitialSession();
        if (typeof pollEvents === "function") pollEvents();
        if (typeof connectSessionStream === "function") connectSessionStream();
        if (typeof loadModels === "function") loadModels();
        if (typeof fetchRuns === "function") fetchRuns();
        if (typeof fetchRequests === "function") fetchRequests();
        if (typeof fetchMcpServers === "function") fetchMcpServers();
        if (typeof checkProviderHealth === "function") checkProviderHealth(false);
        if ((mapTab === "system" || mapTab === "data") && typeof ensureMapLoaded === "function") {
          ensureMapLoaded();
        }
        if (mapTab === "summary" && typeof fetchSurfaceSummary === "function") {
          fetchSurfaceSummary();
        }
        if (mapTab === "changes" && typeof fetchGitChanges === "function") {
          fetchGitChanges();
        } else if (typeof refreshGitChangesCount === "function") {
          refreshGitChangesCount();
        }
      }
      return true;
    }

    function navigateToSurface(url, surfaceId, options) {
      closeSurfaceSwitcher();
      if (typeof dismissAttentionToast === "function") {
        dismissAttentionToast();
      }
      const forceFullNavigation = Boolean(options && options.forceFullNavigation);
      const targetId = typeof surfaceId === "string" && surfaceId.trim() ? surfaceId.trim() : "";
      if (!forceFullNavigation && hostSurfaceId && targetId) {
        const runningList = getRunningSurfacesInRailOrder();
        const isLiveTarget = targetId === hostSurfaceId
          || runningList.length === 0
          || runningList.some(s => isPlainObject(s) && s.id === targetId);
        if (isLiveTarget) {
          switchToSurfaceInPlace(targetId);
          return;
        }
      }
      if (typeof window === "undefined" || !window.location) return;
      const targetUrl = buildSurfaceNavigationUrl(url);
      let sameOrigin = false;
      try {
        const currentOrigin = window.location.origin;
        const nextOrigin = new URL(targetUrl, window.location.href).origin;
        sameOrigin = Boolean(currentOrigin) && nextOrigin === currentOrigin;
      } catch (_) {
        sameOrigin = false;
      }
      window.location.href = targetUrl;
      if (sameOrigin && typeof window.location.reload === "function") {
        window.location.reload();
      }
    }

    function getRunningSurfacesInRailOrder() {
      const sourceList = Array.isArray(state.surfacesList) && state.surfacesList.length > 0
        ? state.surfacesList
        : cachedRunningSurfaces;
      return Array.isArray(sourceList) ? sourceList.filter(s => isPlainObject(s)) : [];
    }

    function focusSurfaceStartFolderInput() {
      const input = (surfaceStartControls && surfaceStartControls.inputEl) ||
        (typeof document !== "undefined" ? document.getElementById("surface-start-folder") : null);
      if (input && typeof input.focus === "function") {
        if (typeof input.scrollIntoView === "function") {
          input.scrollIntoView({ block: "nearest" });
        }
        input.focus();
        return true;
      }
      return false;
    }

    async function openSurfaceSwitcher(options) {
      if (typeof document === "undefined") return;
      const btn = document.getElementById("surface-switcher");
      const list = document.getElementById("surface-switcher-list");
      if (!btn || !list) return;
      const focusStartFolder = Boolean(options && options.focusStartFolder);
      surfaceSwitcherOpen = true;
      clearSurfaceStartConfirm();
      const reqId = ++surfaceSwitcherReqId;
      btn.setAttribute("aria-expanded", "true");
      surfaceStartControls = null;
      list.hidden = false;
      if (focusStartFolder) {
        renderSurfaceList(list, getRunningSurfacesInRailOrder(), [], []);
        focusSurfaceStartFolderInput();
      } else {
        list.innerHTML = '<div class="surface-switcher-loading">Loading surfaces...</div>';
      }
      if (typeof fetch !== "function") {
        return;
      }
      const headers = {};
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      let res;
      try {
        res = await fetch("/api/surfaces", { headers });
      } catch (err) {
        if (!surfaceSwitcherOpen || reqId !== surfaceSwitcherReqId) return;
        if (!focusStartFolder) {
          list.innerHTML = renderSurfaceListError(
            "/api/surfaces failed: " + (err && err.message ? err.message : String(err))
          );
        }
        return;
      }
      if (!surfaceSwitcherOpen || reqId !== surfaceSwitcherReqId) return;
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/surfaces");
        if (!surfaceSwitcherOpen || reqId !== surfaceSwitcherReqId) return;
        if (!focusStartFolder) {
          list.innerHTML = renderSurfaceListError(errMsg);
        }
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (!surfaceSwitcherOpen || reqId !== surfaceSwitcherReqId) return;
        if (!focusStartFolder) {
          list.innerHTML = renderSurfaceListError(
            "/api/surfaces returned invalid JSON: " + (err && err.message ? err.message : String(err))
          );
        }
        return;
      }
      if (!surfaceSwitcherOpen || reqId !== surfaceSwitcherReqId) return;
      const err = validateSurfaces(data);
      if (err) {
        if (!focusStartFolder) {
          list.innerHTML = renderSurfaceListError(err);
        }
        return;
      }
      const rawSurfaces = Array.isArray(data.surfaces) ? data.surfaces : [];
      const hostEntry = hostSurfaceId
        ? rawSurfaces.find(s => isPlainObject(s) && s.id === hostSurfaceId)
        : rawSurfaces.find(s => isPlainObject(s) && s.current);
      if (hostEntry) {
        if (typeof hostEntry.boot_id === "string" && hostEntry.boot_id.trim()) {
          hostKnownBootId = hostEntry.boot_id.trim();
        }
        if (typeof hostEntry.version === "string" && hostEntry.version.trim()) {
          hostKnownVersion = hostEntry.version.trim();
        }
      }
      const normalizedSurfaces = normalizeSurfacesForActiveView(rawSurfaces);
      cachedRunningSurfaces = normalizedSurfaces.slice();
      state.surfacesList = normalizedSurfaces.slice();
      cachedSurfacesUpdatedAt = Date.now();
      renderWorkspaceRail(state.surfacesList);
      updateTopbarReloadAllUI(normalizedSurfaces);
      if (commandPaletteOpen) {
        renderCommandPalette();
      }
      updateSwitcherWaitingDot(normalizedSurfaces);
      if (typeof processCrossSurfaceAttention === "function") {
        processCrossSurfaceAttention(normalizedSurfaces);
      }
      const currentSurface = normalizedSurfaces.find(s => isActiveSurfaceEntry(s));
      if (currentSurface && syncSurfaceRuntime(currentSurface)) {
        return;
      }
      if (
        focusStartFolder &&
        surfaceStartFolderValue.length > 0 &&
        document.activeElement &&
        document.activeElement.id === "surface-start-folder"
      ) {
        return;
      }
      renderSurfaceList(list, normalizedSurfaces, data.stopped, data.folders);
      if (focusStartFolder) {
        focusSurfaceStartFolderInput();
      }
    }

    async function refreshSurfacesInBackground(options) {
      const force = Boolean(options && options.force);
      if ((!force && (pollingStopped || !isPageVisible())) || typeof fetch !== "function") {
        return;
      }
      const headers = {};
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      let res;
      try {
        res = await fetch("/api/surfaces", { headers });
      } catch (_) {
        return;
      }
      if (!force && pollingStopped) return;
      if (res.status === 403) {
        stopAllPolling();
        clearSurfaceToken();
        return;
      }
      if (!res.ok) {
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (_) {
        return;
      }
      if (validateSurfaces(data)) {
        return;
      }
      const rawSurfaces = Array.isArray(data.surfaces) ? data.surfaces : [];
      const hostEntry = hostSurfaceId
        ? rawSurfaces.find(s => isPlainObject(s) && s.id === hostSurfaceId)
        : rawSurfaces.find(s => isPlainObject(s) && s.current);
      if (hostEntry) {
        if (typeof hostEntry.boot_id === "string" && hostEntry.boot_id.trim()) {
          hostKnownBootId = hostEntry.boot_id.trim();
        }
        if (typeof hostEntry.version === "string" && hostEntry.version.trim()) {
          hostKnownVersion = hostEntry.version.trim();
        }
      }
      const normalizedSurfaces = normalizeSurfacesForActiveView(rawSurfaces);
      cachedRunningSurfaces = normalizedSurfaces.slice();
      state.surfacesList = normalizedSurfaces.slice();
      cachedSurfacesUpdatedAt = Date.now();
      renderWorkspaceRail(state.surfacesList);
      updateTopbarReloadAllUI(normalizedSurfaces);
      if (commandPaletteOpen) {
        renderCommandPalette();
      }
      updateSwitcherWaitingDot(normalizedSurfaces);
      if (typeof processCrossSurfaceAttention === "function") {
        processCrossSurfaceAttention(normalizedSurfaces);
      }
      const currentSurface = normalizedSurfaces.find(s => isActiveSurfaceEntry(s));
      if (currentSurface && syncSurfaceRuntime(currentSurface)) {
        return;
      }
      if (
        surfaceSwitcherOpen &&
        !surfaceStarting &&
        !surfaceStopConfirming &&
        surfaceStartConfirmFolder === null &&
        typeof document !== "undefined"
      ) {
        const active = document.activeElement;
        if (active && active.id === "surface-start-folder") {
          return;
        }
        const list = document.getElementById("surface-switcher-list");
        if (list) {
          renderSurfaceList(list, normalizedSurfaces, data.stopped, data.folders);
        }
      }
      if (providerHealthLastCheckedAt > 0 && Date.now() - providerHealthLastCheckedAt >= PROVIDER_HEALTH_POLL_MS) {
        checkProviderHealth(false);
      }
    }

    function formatVersionLabel(version) {
      if (typeof version !== "string") return "";
      const trimmed = version.trim();
      if (!trimmed) return "";
      return trimmed.startsWith("v") ? trimmed : "v" + trimmed;
    }

    function countStaleSurfaces(surfaces) {
      const list = Array.isArray(surfaces) ? surfaces : cachedRunningSurfaces;
      let count = 0;
      for (const s of list) {
        if (isPlainObject(s) && s.stale === true) {
          count += 1;
        }
      }
      return count;
    }

    function updateTopbarReloadAllUI(surfaces) {
      if (typeof document === "undefined") return;
      const btn = document.getElementById("reload-all-topbar-btn");
      if (!btn) return;
      const staleCount = countStaleSurfaces(surfaces);
      const show = staleCount >= 2;
      btn.hidden = !show;
      btn.disabled = !show || reloadAllStaleInFlight || surfaceReloading || !surfaceToken;
      if (!show) {
        btn.textContent = "";
      } else {
        btn.textContent = reloadAllStaleInFlight
          ? "Reloading..."
          : "Reload all (" + staleCount + ")";
      }
      if (typeof btn.setAttribute === "function") {
        btn.setAttribute("data-stale-count", String(staleCount));
        btn.setAttribute("data-reloading", reloadAllStaleInFlight ? "true" : "false");
      }
    }

    function updateSurfaceRuntimeUI() {
      if (typeof document === "undefined") return;
      const rawVersion = knownVersion || (sessionState && sessionState.version) || "";
      const label = formatVersionLabel(rawVersion);
      const brandEl = document.getElementById("brand");
      if (brandEl) {
        brandEl.title = label ? "blyte " + label : "blyte";
      }
      const versionEl = document.getElementById("surface-version");
      if (versionEl) {
        if (label) {
          versionEl.textContent = surfaceStale ? label + " (stale)" : label;
          versionEl.setAttribute("data-version", rawVersion);
          versionEl.setAttribute("data-stale", surfaceStale ? "true" : "false");
          if (versionEl.classList && typeof versionEl.classList.toggle === "function") {
            versionEl.classList.toggle("surface-version-stale", surfaceStale);
          }
          versionEl.hidden = !surfaceStale;
        } else {
          versionEl.textContent = "";
          versionEl.hidden = true;
        }
      }
      const reloadBtn = document.getElementById("surface-reload");
      if (reloadBtn) {
        reloadBtn.hidden = !surfaceStale && !surfaceReloading;
        reloadBtn.disabled = surfaceReloading || !surfaceToken;
        reloadBtn.textContent = surfaceReloading ? "Reloading…" : "Reload";
        reloadBtn.setAttribute("data-reloading", surfaceReloading ? "true" : "false");
      }
      updateTopbarReloadAllUI();
    }

    function triggerPageReload() {
      if (pageReloadTriggered) return;
      pageReloadTriggered = true;
      if (typeof persistAwayAttentionState === "function") {
        persistAwayAttentionState();
      }
      stopAllPolling();
      if (typeof window !== "undefined" && window.location && typeof window.location.reload === "function") {
        window.location.reload();
      }
    }

    function syncSurfaceRuntime(data) {
      if (!isPlainObject(data)) return false;
      const bootId = typeof data.boot_id === "string" && data.boot_id.trim() ? data.boot_id.trim() : null;
      const version = typeof data.version === "string" && data.version.trim() ? data.version.trim() : null;
      if (typeof data.stale === "boolean") {
        surfaceStale = data.stale;
      }
      let changed = false;
      if (bootId) {
        if (knownBootId !== null && knownBootId !== bootId) {
          changed = true;
        }
        knownBootId = bootId;
      }
      if (version) {
        if (knownVersion !== null && knownVersion !== version) {
          changed = true;
        }
        knownVersion = version;
      }
      updateSurfaceRuntimeUI();
      if (changed) {
        if (isViewingProxiedSurface()) {
          const targetId = activeSurfaceId;
          surfaceReloading = false;
          switchToSurfaceInPlace(targetId, { force: true });
          return true;
        }
        triggerPageReload();
        return true;
      }
      return false;
    }

    async function waitForSurfaceBack(previousBootId, previousVersion, options) {
      const forceHost = Boolean(options && options.forceHost);
      const expectedGen = options && typeof options.generation === "number" ? options.generation : null;
      const startedAt = Date.now();
      while (Date.now() - startedAt < RELOAD_TIMEOUT_MS) {
        await new Promise(resolve => setTimeout(resolve, RELOAD_POLL_MS));
        if (expectedGen !== null && expectedGen !== surfaceSwitchGeneration) {
          return false;
        }
        let res;
        try {
          if (forceHost) {
            const headers = buildAuthHeaders({}, "/api/session");
            res = await fetch("/api/session", { headers });
          } else {
            res = await authFetch("/api/session");
          }
        } catch (_) {
          continue;
        }
        if (expectedGen !== null && expectedGen !== surfaceSwitchGeneration) {
          return false;
        }
        if (!res.ok) {
          continue;
        }
        let data;
        try {
          data = await res.json();
        } catch (_) {
          continue;
        }
        const nextBootId = isPlainObject(data) && typeof data.boot_id === "string" ? data.boot_id.trim() : "";
        const nextVersion = isPlainObject(data) && typeof data.version === "string" ? data.version.trim() : "";
        if ((previousBootId && nextBootId && nextBootId !== previousBootId) ||
            (previousVersion && nextVersion && nextVersion !== previousVersion) ||
            (!previousBootId && !previousVersion && nextBootId)) {
          return true;
        }
      }
      return false;
    }

    async function waitForReloadAndRefresh(previousBootId, previousVersion, options) {
      const forceHost = Boolean(options && options.forceHost);
      if (!forceHost && isViewingProxiedSurface()) {
        const targetId = activeSurfaceId;
        const reqGen = surfaceSwitchGeneration;
        const prevAbortController = activeSurfaceAbortController;
        activeSurfaceAbortController = typeof AbortController === "function" ? new AbortController() : null;
        if (prevAbortController) {
          if (typeof prevAbortController.abort !== "function") {
            throw new Error("activeSurfaceAbortController is missing abort()");
          }
          prevAbortController.abort();
        }
        if (typeof disconnectSessionStream === "function") {
          disconnectSessionStream();
        }
        const cameBack = await waitForSurfaceBack(previousBootId, previousVersion, { generation: reqGen });
        if (reqGen !== surfaceSwitchGeneration || activeSurfaceId !== targetId) {
          return;
        }
        if (cameBack) {
          surfaceReloading = false;
          surfaceStale = false;
          switchToSurfaceInPlace(targetId, { force: true });
          refreshSurfacesInBackground({ force: true });
        } else {
          surfaceReloading = false;
          updateSurfaceRuntimeUI();
          setHeaderError("Surface did not come back up after reload.");
          if (typeof connectSessionStream === "function") connectSessionStream();
          if (typeof pollEvents === "function") pollEvents();
        }
        return;
      }
      stopAllPolling();
      const cameBack = await waitForSurfaceBack(previousBootId, previousVersion, { forceHost });
      if (cameBack) {
        triggerPageReload();
      } else {
        surfaceReloading = false;
        reloadAllStaleInFlight = false;
        updateSurfaceRuntimeUI();
        setHeaderError("Surface did not come back up after reload.");
        startPolling();
      }
    }

    async function handleSurfaceReload() {
      if (surfaceReloading || !surfaceToken || typeof fetch !== "function") {
        return;
      }
      const reqGen = surfaceSwitchGeneration;
      const previousBootId = knownBootId;
      const previousVersion = knownVersion;
      surfaceReloading = true;
      setHeaderError("");
      updateSurfaceRuntimeUI();

      let res;
      try {
        res = await authFetch("/api/reload", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}",
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        surfaceReloading = false;
        updateSurfaceRuntimeUI();
        setHeaderError("Failed to reload surface: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) {
        return;
      }
      if (res.status === 403) {
        surfaceReloading = false;
        stopAllPolling();
        clearSurfaceToken();
        updateSurfaceRuntimeUI();
        return;
      }
      if (!res.ok) {
        const msg = await parseErrorPayload(res, "/api/reload");
        if (reqGen !== surfaceSwitchGeneration) return;
        surfaceReloading = false;
        updateSurfaceRuntimeUI();
        setHeaderError(msg);
        return;
      }

      await waitForReloadAndRefresh(previousBootId, previousVersion);
    }

    async function handleReloadAllStale(btn, summaryEl) {
      if (reloadAllStaleInFlight || surfaceReloading || !surfaceToken || typeof fetch !== "function") {
        return;
      }
      const previousBootId = knownBootId;
      const previousVersion = knownVersion;
      reloadAllStaleInFlight = true;
      reloadAllStaleSummary = "";
      setHeaderError("");
      if (btn) {
        btn.disabled = true;
        btn.textContent = "Reloading\u2026";
      }
      if (summaryEl) {
        summaryEl.textContent = "";
        summaryEl.hidden = true;
      }
      updateTopbarReloadAllUI();
      if (commandPaletteOpen) {
        renderCommandPalette();
      }

      const headers = { "Content-Type": "application/json" };
      headers[TOKEN_HEADER] = surfaceToken;
      let res;
      try {
        res = await fetch("/api/surfaces/reload-all", {
          method: "POST",
          headers,
          body: "{}",
        });
      } catch (err) {
        const msg = "Failed to reload stale surfaces: " + (err && err.message ? err.message : String(err));
        reloadAllStaleInFlight = false;
        reloadAllStaleSummary = msg;
        if (btn) {
          btn.disabled = false;
        }
        if (summaryEl) {
          summaryEl.textContent = msg;
          summaryEl.hidden = false;
        }
        setHeaderError(msg);
        updateTopbarReloadAllUI();
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return;
      }
      if (res.status === 403) {
        reloadAllStaleInFlight = false;
        stopAllPolling();
        clearSurfaceToken();
        updateSurfaceRuntimeUI();
        return;
      }
      if (!res.ok) {
        const msg = await parseErrorPayload(res, "/api/surfaces/reload-all");
        reloadAllStaleInFlight = false;
        reloadAllStaleSummary = msg;
        if (btn) {
          btn.disabled = false;
        }
        if (summaryEl) {
          summaryEl.textContent = msg;
          summaryEl.hidden = false;
        }
        setHeaderError(msg);
        updateTopbarReloadAllUI();
        if (commandPaletteOpen) {
          renderCommandPalette();
        }
        return;
      }

      let data = {};
      try {
        data = await res.json();
      } catch (_) {
        data = {};
      }

      const skippedList = Array.isArray(data && data.skipped) ? data.skipped : [];
      const failedList = Array.isArray(data && data.failed) ? data.failed : [];
      const summaryParts = [];
      if (skippedList.length > 0) {
        summaryParts.push("Skipped " + skippedList.length + " busy");
      }
      if (failedList.length > 0) {
        summaryParts.push("Failed " + failedList.length);
      }
      reloadAllStaleSummary = summaryParts.join("; ");
      if (summaryEl) {
        summaryEl.textContent = reloadAllStaleSummary;
        summaryEl.hidden = !reloadAllStaleSummary;
      } else if (failedList.length > 0) {
        setHeaderError("Failed to reload " + failedList.length + " surface" + (failedList.length === 1 ? "" : "s"));
      }

      if (data && data.self_reloading === true) {
        surfaceReloading = true;
        updateSurfaceRuntimeUI();
        await waitForReloadAndRefresh(
          hostKnownBootId || previousBootId,
          hostKnownVersion || previousVersion,
          { forceHost: true }
        );
        return;
      }

      reloadAllStaleInFlight = false;
      await refreshSurfacesInBackground({ force: true });
      updateTopbarReloadAllUI();
      if (commandPaletteOpen) {
        renderCommandPalette();
      }
    }

    function renderModelsSelect() {
      if (typeof document === "undefined") return;
      const select = document.getElementById("model-select");
      if (!select) return;
      const ids = modelsList.map(m => m.id);
      if (sessionState && sessionState.model && !ids.includes(sessionState.model)) {
        ids.unshift(sessionState.model);
      }
      select.innerHTML = ids.map(id =>
        '<option value="' + escapeHtml(id) + '">' + escapeHtml(id) + '</option>'
      ).join("");
      if (sessionState && sessionState.model) {
        select.value = sessionState.model;
      }
    }

    const NO_REPO_NOTICE_TEXT = "not a git repository: runs edit this folder in place; combining and publishing are off";

    function renderNoRepoNotice(repository) {
      if (repository === false) {
        return escapeHtml(NO_REPO_NOTICE_TEXT);
      }
      return "";
    }

    function resetLiveTelemetry(seq) {
      liveTelemetry = {
        cachedTokens: null,
        inputTokens: null,
        cacheHitPct: null,
        sessionInputTokens: 0,
        sessionCachedTokens: 0,
        sessionCacheHitPct: null,
        lastTtftMs: null,
        avgTtftMs: null,
        ttftSamples: 0,
        ttftSumMs: 0,
        hasData: false,
      };
      if (typeof seq === "number" && Number.isFinite(seq) && seq > telemetryLastSeq) {
        telemetryLastSeq = seq;
      }
    }

    function zeroSessionContextTelemetry() {
      if (sessionState && isPlainObject(sessionState.context)) {
        sessionState.context.cached_tokens = null;
        sessionState.context.cache_hit_pct = null;
        sessionState.context.session_cache_hit_pct = null;
        sessionState.context.session_input_tokens = 0;
        sessionState.context.session_cached_tokens = 0;
        sessionState.context.last_ttft_ms = null;
        sessionState.context.avg_ttft_ms = null;
        sessionState.context.ttft_samples = 0;
      }
    }

    function syncTelemetryFromSession(data) {
      if (!isPlainObject(data)) return;
      const ctx = isPlainObject(data.context) ? data.context : null;
      const dataSeq = typeof data.last_seq === "number" && Number.isFinite(data.last_seq) ? data.last_seq : 0;
      if (!ctx) {
        if (dataSeq > telemetryLastSeq) {
          telemetryLastSeq = dataSeq;
        }
        return;
      }
      if (liveTelemetry.hasData && dataSeq < telemetryLastSeq) {
        return;
      }
      const inTok = typeof ctx.input_tokens === "number" && Number.isFinite(ctx.input_tokens) ? ctx.input_tokens : null;
      const cachedTok = typeof ctx.cached_tokens === "number" && Number.isFinite(ctx.cached_tokens) ? ctx.cached_tokens : null;
      const cacheHitPct = typeof ctx.cache_hit_pct === "number" && Number.isFinite(ctx.cache_hit_pct) ? ctx.cache_hit_pct : null;
      const sessIn = typeof ctx.session_input_tokens === "number" && Number.isFinite(ctx.session_input_tokens) ? ctx.session_input_tokens : 0;
      const sessCached = typeof ctx.session_cached_tokens === "number" && Number.isFinite(ctx.session_cached_tokens) ? ctx.session_cached_tokens : 0;
      const sessPct = typeof ctx.session_cache_hit_pct === "number" && Number.isFinite(ctx.session_cache_hit_pct) ? ctx.session_cache_hit_pct : null;
      const lastTtft = typeof ctx.last_ttft_ms === "number" && Number.isFinite(ctx.last_ttft_ms) ? ctx.last_ttft_ms : null;
      const avgTtft = typeof ctx.avg_ttft_ms === "number" && Number.isFinite(ctx.avg_ttft_ms) ? ctx.avg_ttft_ms : null;
      const ttftSamples = typeof ctx.ttft_samples === "number" && Number.isFinite(ctx.ttft_samples) ? ctx.ttft_samples : 0;
      liveTelemetry = {
        cachedTokens: cachedTok,
        inputTokens: inTok,
        cacheHitPct,
        sessionInputTokens: sessIn,
        sessionCachedTokens: sessCached,
        sessionCacheHitPct: sessPct,
        lastTtftMs: lastTtft,
        avgTtftMs: avgTtft,
        ttftSamples,
        ttftSumMs: avgTtft !== null && ttftSamples > 0 ? avgTtft * ttftSamples : 0,
        hasData: true,
      };
      if (dataSeq > telemetryLastSeq) {
        telemetryLastSeq = dataSeq;
      }
    }

    function recordTurnTelemetry(entry) {
      if (!isPlainObject(entry)) return;
      const seq = typeof entry.seq === "number" && Number.isFinite(entry.seq) ? entry.seq : null;
      if (seq !== null && seq <= telemetryLastSeq) {
        return;
      }
      if (seq !== null) {
        telemetryLastSeq = seq;
      }
      const inTok = typeof entry.input_tokens === "number" && Number.isFinite(entry.input_tokens) ? entry.input_tokens : 0;
      const cachedTok = typeof entry.cached_tokens === "number" && Number.isFinite(entry.cached_tokens) ? entry.cached_tokens : null;
      liveTelemetry.inputTokens = inTok;
      liveTelemetry.cachedTokens = cachedTok;
      liveTelemetry.sessionInputTokens += inTok;
      if (cachedTok !== null) {
        liveTelemetry.sessionCachedTokens += cachedTok;
        liveTelemetry.cacheHitPct = inTok > 0
          ? Math.min(100, Math.max(0, Math.round((cachedTok / inTok) * 100)))
          : null;
      } else {
        liveTelemetry.cacheHitPct = null;
      }
      liveTelemetry.sessionCacheHitPct = liveTelemetry.sessionInputTokens > 0
        ? Math.min(100, Math.max(0, Math.round((liveTelemetry.sessionCachedTokens / liveTelemetry.sessionInputTokens) * 100)))
        : null;
      const ttft = typeof entry.first_output_ms === "number" && Number.isFinite(entry.first_output_ms)
        ? entry.first_output_ms
        : (typeof entry.first_event_ms === "number" && Number.isFinite(entry.first_event_ms) ? entry.first_event_ms : null);
      if (ttft !== null) {
        liveTelemetry.lastTtftMs = ttft;
        liveTelemetry.ttftSamples += 1;
        liveTelemetry.ttftSumMs += ttft;
        liveTelemetry.avgTtftMs = Math.round(liveTelemetry.ttftSumMs / liveTelemetry.ttftSamples);
      }
      liveTelemetry.hasData = true;
    }

    function formatTtftSec(ms) {
      if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return null;
      if (ms >= 10000) return Math.round(ms / 1000) + "s";
      return (ms / 1000).toFixed(1) + "s";
    }

    function renderSurfaceBranch(gitBranch, gitDirty) {
      if (typeof document === "undefined") return;
      const branchEl = document.getElementById("surface-branch");
      if (!branchEl) return;
      const branch = typeof gitBranch === "string" ? gitBranch.trim() : "";
      if (!branch) {
        branchEl.hidden = true;
        branchEl.innerHTML = "";
        if (typeof branchEl.removeAttribute === "function") {
          branchEl.removeAttribute("title");
        }
        return;
      }
      const dirty = gitDirty === true;
      branchEl.hidden = false;
      const dirtyHtml = dirty
        ? '<span class="surface-branch-dirty" title="Uncommitted changes" aria-label="Uncommitted changes">*</span>'
        : "";
      branchEl.innerHTML =
        '<span class="surface-branch-name">' + escapeHtml(branch) + "</span>" + dirtyHtml;
      if (typeof branchEl.setAttribute === "function") {
        branchEl.setAttribute("title", dirty ? branch + " (uncommitted changes)" : branch);
      }
    }

    function applySessionState(data, syncBusy) {
      const prevBusy = sessionBusy;
      const wasPendingApproval = hasPendingApproval();
      const isFirstSync = !hasAppliedInitialSession;
      if (isPlainObject(data) && typeof data.surface_id === "string" && data.surface_id.trim()) {
        const sid = data.surface_id.trim();
        if (hostSurfaceId === null) {
          hostSurfaceId = sid;
        }
        if (activeSurfaceId === null) {
          activeSurfaceId = sid;
        }
      }
      if (!isViewingProxiedSurface() && isPlainObject(data)) {
        if (typeof data.boot_id === "string" && data.boot_id.trim()) {
          hostKnownBootId = data.boot_id.trim();
        }
        if (typeof data.version === "string" && data.version.trim()) {
          hostKnownVersion = data.version.trim();
        }
      }
      sessionState = data;
      syncTelemetryFromSession(data);
      if (typeof syncSummaryFromSession === "function") {
        syncSummaryFromSession(data);
      }
      if (syncBusy) {
        hasAppliedInitialSession = true;
        if (typeof restoreAwayAttentionState === "function") {
          restoreAwayAttentionState();
        }
        mergePersistedShellHistoryIntoComposer();
        sessionBusy = data.busy;
        pendingApprovalFromSession = data.state === "approval";
        waitingReplyUnseen = data.state === "replied";
        const looking = typeof isUserLookingAtCurrentSurface === "function"
          ? isUserLookingAtCurrentSurface()
          : isPageVisible();
        if (looking && !sessionBusy) {
          waitingReplyUnseen = false;
        }
        if (!isFirstSync && typeof notifyCurrentSurfaceAttention === "function") {
          if (prevBusy && !data.busy) {
            notifyCurrentSurfaceAttention(
              "turn:" + String(data.last_seq),
              currentSurfaceDisplayName() + " finished turn",
              "Turn completed"
            );
          }
          if (!wasPendingApproval && data.state === "approval" && approvalsById.size === 0) {
            notifyCurrentSurfaceAttention(
              "approval-session:" + String(data.last_seq),
              currentSurfaceDisplayName() + " needs approval",
              "Approval requested"
            );
          }
        }
      }
      if (typeof document === "undefined") return;
      const switcherEl = document.getElementById("surface-switcher");
      if (switcherEl) {
        const labelEl = typeof switcherEl.querySelector === "function"
          ? switcherEl.querySelector(".surface-switcher-label")
          : null;
        if (labelEl) {
          labelEl.textContent = data.repo;
        } else {
          switcherEl.textContent = data.repo;
        }
      }
      const noRepoEl = document.getElementById("no-repo-badge");
      if (noRepoEl) {
        const notice = renderNoRepoNotice(data.repository);
        noRepoEl.innerHTML = notice;
        if (notice) {
          noRepoEl.title = NO_REPO_NOTICE_TEXT;
          if (typeof noRepoEl.setAttribute === "function") {
            noRepoEl.setAttribute("title", NO_REPO_NOTICE_TEXT);
          }
        } else {
          noRepoEl.title = "";
          if (typeof noRepoEl.removeAttribute === "function") {
            noRepoEl.removeAttribute("title");
          }
        }
        noRepoEl.hidden = !notice;
      }
      renderSurfaceBranch(data.git_branch, data.git_dirty);
      if (typeof data.surface_name === "string" && data.surface_name) {
        updateDocumentTitle(data.surface_name);
      }
      if (lastTurnContext && !lastTurnContext.model && data.model) {
        lastTurnContext.model = data.model;
      }
      renderModelsSelect();
      renderContextRing();
      renderContextPopover();
      const syncedEffort = (isPlainObject(data.context) && hasOwn(data.context, "effort"))
        ? data.context.effort
        : data.effort;
      const effortValue = syncedEffort === null || syncedEffort === undefined ? "" : syncedEffort;
      const effortDisabled = !surfaceToken || !data.effort_supported;
      const effortEl = document.getElementById("effort-select");
      if (effortEl) {
        effortEl.value = effortValue;
        effortEl.disabled = effortDisabled;
      }
      syncSurfaceRuntime(data);
      if (typeof data.web_enabled === "boolean" && typeof syncSurfaceWebState === "function") {
        syncSurfaceWebState(data.web_enabled);
      }
      if (typeof data.browser_enabled === "boolean" && typeof syncSurfaceBrowserState === "function") {
        syncSurfaceBrowserState(data.browser_enabled);
      }
      const resolvedPermissionMode = resolveSessionPermissionMode(data);
      if (resolvedPermissionMode !== null) {
        syncSurfacePermissionMode(resolvedPermissionMode);
      }
      if (hasOwn(data, "streaming_draft")) {
        syncStreamingDraftFromSession(data.streaming_draft);
      }
      if (hasOwn(data, "streaming_shell")) {
        syncStreamingShellFromSession(data.streaming_shell);
      }
      if (hasOwn(data, "background_shells") && typeof syncBackgroundShellsFromSession === "function") {
        syncBackgroundShellsFromSession(data.background_shells);
      }
      renderWorkspaceRail();
      refreshOpenSurfaceSwitcherPeerHighlights();
      updateWorkingState();
    }

    function normalizePermissionMode(value) {
      if (typeof value !== "string") return null;
      const trimmed = value.trim().toLowerCase();
      if (trimmed === "ask" || trimmed === "trusted" || trimmed === "auto") {
        return trimmed;
      }
      return null;
    }

    function resolveSessionPermissionMode(data) {
      if (!isPlainObject(data)) return null;
      if (typeof data.permission_mode === "string") {
        const normalized = normalizePermissionMode(data.permission_mode);
        if (normalized !== null) {
          return normalized;
        }
      }
      if (typeof data.yolo === "boolean") {
        return data.yolo ? "auto" : "ask";
      }
      return null;
    }

    function nextPermissionMode(currentMode) {
      const idx = PERMISSION_MODES.indexOf(currentMode);
      const safeIdx = idx >= 0 ? idx : 0;
      return PERMISSION_MODES[(safeIdx + 1) % PERMISSION_MODES.length];
    }

    function renderPermissionModeButton() {
      if (typeof document === "undefined") {
        return;
      }
      const btn = document.getElementById("permission-mode-btn");
      if (!btn) {
        return;
      }
      const meta = PERMISSION_MODE_META[surfacePermissionMode] || PERMISSION_MODE_META.ask;
      const setAttr = typeof btn.setAttribute === "function"
        ? (k, v) => btn.setAttribute(k, v)
        : () => {};
      btn.disabled = !surfaceToken || permissionModeInFlight;
      setAttr("data-mode", surfacePermissionMode);
      setAttr("title", meta.tooltip);
      setAttr("aria-label", "Permission mode: " + meta.label);
      const labelEl = typeof btn.querySelector === "function"
        ? btn.querySelector(".permission-mode-label")
        : null;
      if (labelEl) {
        labelEl.textContent = meta.label;
      } else {
        btn.textContent = meta.label;
      }
    }

    function syncSurfacePermissionMode(nextMode) {
      const normalized = normalizePermissionMode(nextMode);
      if (!normalized) {
        return;
      }
      surfacePermissionMode = normalized;
      surfaceYoloEnabled = normalized === "auto";
      if (isPlainObject(sessionState)) {
        sessionState.permission_mode = normalized;
        sessionState.yolo = surfaceYoloEnabled;
      }
      renderPermissionModeButton();
      if (commandPaletteOpen && typeof renderCommandPaletteList === "function") {
        renderCommandPaletteList();
      }
    }

    async function postSurfacePermissionMode(nextMode) {
      const targetMode = normalizePermissionMode(nextMode);
      if (!targetMode || permissionModeInFlight) {
        return false;
      }
      if (!surfaceToken) {
        appendConversationError(MISSING_TOKEN_MSG);
        return false;
      }
      const prevMode = surfacePermissionMode;
      const reqGen = surfaceSwitchGeneration;
      permissionModeInFlight = true;
      surfacePermissionMode = targetMode;
      surfaceYoloEnabled = targetMode === "auto";
      renderPermissionModeButton();
      if (commandPaletteOpen && typeof renderCommandPaletteList === "function") {
        renderCommandPaletteList();
      }
      const rollback = () => {
        if (reqGen !== surfaceSwitchGeneration) return;
        surfacePermissionMode = prevMode;
        surfaceYoloEnabled = prevMode === "auto";
        if (isPlainObject(sessionState)) {
          sessionState.permission_mode = prevMode;
          sessionState.yolo = prevMode === "auto";
        }
      };
      try {
        let res;
        try {
          res = await fetchWithRetry("/api/surface/mode", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ mode: targetMode }),
          });
        } catch (err) {
          rollback();
          if (reqGen === surfaceSwitchGeneration) {
            appendConversationError("/api/surface/mode request failed: " + (err && err.message ? err.message : String(err)));
          }
          return false;
        }
        if (reqGen !== surfaceSwitchGeneration) {
          return false;
        }
        if (res.status === 403) {
          rollback();
          return false;
        }
        if (!res.ok) {
          rollback();
          appendConversationError(await parseErrorPayload(res, "/api/surface/mode"));
          return false;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          rollback();
          appendConversationError("/api/surface/mode returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return false;
        }
        if (reqGen !== surfaceSwitchGeneration) {
          return false;
        }
        const confirmedMode = resolveSessionPermissionMode(data) || targetMode;
        surfacePermissionMode = confirmedMode;
        surfaceYoloEnabled = isPlainObject(data) && typeof data.yolo === "boolean"
          ? data.yolo
          : (confirmedMode === "auto");
        if (isPlainObject(sessionState)) {
          sessionState.permission_mode = surfacePermissionMode;
          sessionState.yolo = surfaceYoloEnabled;
        }
        return true;
      } finally {
        if (reqGen === surfaceSwitchGeneration) {
          permissionModeInFlight = false;
          renderPermissionModeButton();
          if (commandPaletteOpen && typeof renderCommandPaletteList === "function") {
            renderCommandPaletteList();
          }
        }
      }
    }

    function cycleSurfacePermissionMode() {
      if (permissionModeInFlight) {
        return false;
      }
      return postSurfacePermissionMode(nextPermissionMode(surfacePermissionMode));
    }

    function bindPermissionModeEvents() {
      const btn = document.getElementById("permission-mode-btn");
      if (!btn) {
        return;
      }
      renderPermissionModeButton();
      if (typeof btn.addEventListener === "function") {
        btn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          cycleSurfacePermissionMode();
        });
      }
    }

    function updateFocusIndicator() {
      const holder = document.getElementById("focus-indicator");
      if (focusedGroup === null) {
        holder.innerHTML = "";
      } else {
        holder.innerHTML = '<span class="focus-chip">focus: ' + escapeHtml(focusedGroup) +
          ' <button type="button" data-clear-focus="1" aria-label="Clear focus">×</button></span>';
      }
    }

    function renderEntryError(seq, msg) {
      return '<div class="entry entry-error" data-seq="' + escapeHtml(String(seq == null ? "" : seq)) + '">' +
        escapeHtml(msg) + '</div>';
    }

    function formatWithCommas(n) {
      return String(n).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
    }

    function formatShortTokens(tokens) {
      if (tokens < 1000) return String(Math.round(tokens));
      return formatWithCommas(Math.round(tokens / 1000)) + "k";
    }

    function formatDurationSec(ms) {
      if (ms >= 10000) return Math.round(ms / 1000) + " s";
      return (ms / 1000).toFixed(1).replace(/\.0$/, "") + " s";
    }

    function normalizeProviderKey(raw) {
      if (typeof raw !== "string") return null;
      const s = raw.trim().toLowerCase();
      if (!s) return null;
      if (s === "gemini" || s === "vertex" || s.includes("gemini")) return "gemini";
      if (s === "anthropic" || s.includes("anthropic") || s.includes("claude")) return "anthropic";
      if (s === "ollama" || s.includes("ollama")) return "ollama";
      if (s === "openrouter" || s.includes("openrouter")) return "openrouter";
      if (s === "chatgpt" || s.includes("chatgpt")) return "chatgpt";
      if (s === "openai" || s.includes("openai")) return "openai";
      return s;
    }

    function inferModelProvider(modelId) {
      if (typeof modelId !== "string") return null;
      const m = modelId.trim().toLowerCase();
      if (!m) return null;
      if (m.startsWith("vertex/") || m === "vertex") return "gemini";
      if (m.startsWith("chatgpt/") || m === "chatgpt") return "chatgpt";
      if (m.startsWith("openai/") || m === "openai") return "openai";
      if (m.startsWith("openrouter/") || m === "openrouter") return "openrouter";
      if (m.startsWith("claude") || m.startsWith("anthropic/") || m === "anthropic") return "anthropic";
      if (m.startsWith("ollama/") || m === "ollama" || m.includes(":")) return "ollama";
      if (m.startsWith("gemini") || m.startsWith("gemini/")) return "gemini";
      return null;
    }

    function findUnavailableReasonForModel(modelId) {
      if (!Array.isArray(modelsUnavailable) || modelsUnavailable.length === 0) return null;
      const targetProvider = inferModelProvider(modelId);
      if (!targetProvider) return null;
      const match = modelsUnavailable.find(u =>
        isPlainObject(u) &&
        typeof u.provider === "string" &&
        typeof u.error === "string" &&
        u.error.trim().length > 0 &&
        normalizeProviderKey(u.provider) === targetProvider
      );
      return match ? match.provider + ": " + match.error : null;
    }

    function lookupModelInputTokenLimit(modelId) {
      if (!modelId) return { limit: null, reason: modelsLoadError };
      const found = modelsList.find(m => m.id === modelId);
      if (found) {
        if (typeof found.input_token_limit === "number" && Number.isFinite(found.input_token_limit) && found.input_token_limit > 0) {
          return { limit: found.input_token_limit, reason: null };
        }
        return { limit: null, reason: null };
      }
      if (modelsLoadError) {
        return { limit: null, reason: modelsLoadError };
      }
      const unavailableReason = findUnavailableReasonForModel(modelId);
      if (unavailableReason) {
        return { limit: null, reason: unavailableReason };
      }
      return { limit: null, reason: null };
    }

    async function refreshSessionState() {
      const reqGen = surfaceSwitchGeneration;
      let res;
      try {
        res = await fetchWithRetry("/api/session");
      } catch (err) {
        if (pollingStopped || reqGen !== surfaceSwitchGeneration) return;
        appendConversationError("Failed to fetch /api/session: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || res.status === 403 || pollingStopped) return;
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/session");
        if (reqGen !== surfaceSwitchGeneration) return;
        appendConversationError(errMsg);
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        appendConversationError("/api/session returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      const err = validateSession(data, "/api/session");
      if (err) {
        appendConversationError(err);
        return;
      }
      applySessionState(data, true);
    }

    function escapeAttrSelector(val) {
      if (typeof CSS !== "undefined" && typeof CSS.escape === "function") {
        return CSS.escape(val);
      }
      return String(val).replace(/[\x22\\]/g, "\\$&");
    }

    function renderModeChrome() {
      const designTab = document.getElementById("mode-design");
      const reviewTab = document.getElementById("mode-review");
      const activityTab = document.getElementById("mode-activity");
      const convEl = document.getElementById("conversation");
      const reviewWrap = document.getElementById("review-wrap");
      const activityEl = document.getElementById("activity");

      const isDesign = mode === "design";
      const isReview = mode === "review";
      const isActivity = mode === "activity";
      designTab.classList.toggle("active", isDesign);
      designTab.setAttribute("aria-selected", isDesign ? "true" : "false");
      reviewTab.classList.toggle("active", isReview);
      reviewTab.setAttribute("aria-selected", isReview ? "true" : "false");
      if (activityTab) {
        activityTab.classList.toggle("active", isActivity);
        activityTab.setAttribute("aria-selected", isActivity ? "true" : "false");
      }

      convEl.hidden = !isDesign;
      if (!isDesign) {
        dragDepth = 0;
        setConversationDropActive(false);
      }
      reviewWrap.hidden = !isReview;
      if (activityEl) activityEl.hidden = !isActivity;
    }

    function renderAll(force) {
      const state = computeState();
      updateHeaderCounters(state);
      renderModeChrome();
      updateFocusIndicator();
      renderMapPane(state, force);
      renderAttachedReports();
      renderQueue(state, force);
    }

    function switchMode(targetMode, scrollToTarget) {
      if (targetMode === mode) {
        if (targetMode === "review" && scrollToTarget) {
          scrollQueueToGroup(scrollToTarget);
        } else if (targetMode === "activity" && scrollToTarget) {
          scrollActivityToReply(scrollToTarget);
        }
        return;
      }
      mode = targetMode;
      renderAll(true);
      if (targetMode === "review") {
        const target = scrollToTarget || focusedGroup || null;
        if (target) scrollQueueToGroup(target);
      } else if (targetMode === "activity" && scrollToTarget) {
        scrollActivityToReply(scrollToTarget);
      }
    }

    function setFocusGroup(groupName) {
      focusedGroup = focusedGroup === groupName ? null : groupName;
      renderAll(true);
      if (focusedGroup !== null && mode === "review") {
        scrollQueueToGroup(focusedGroup);
      }
    }

    function setMapView(nextView) {
      const view = nextView === "data" ? "data" : "system";
      mapView = view;
      setMapTab(view);
    }

    function setMapTab(nextTab) {
      const resolved = nextTab === "map" ? mapView : nextTab;
      if (resolved === "system" || resolved === "data") {
        mapView = resolved;
      }
      if (typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      if (resolved === mapTab) {
        if (mapTab === "changes" && !gitChangesState && typeof fetchGitChanges === "function") {
          fetchGitChanges();
        }
        if (mapTab === "summary" && surfaceSummaryState.status === "idle" && typeof fetchSurfaceSummary === "function") {
          fetchSurfaceSummary();
        }
        if (typeof renderMapChrome === "function") {
          renderMapChrome();
        }
        return;
      }
      mapTab = resolved;
      if (mapTab === "system" || mapTab === "data") {
        ensureMapLoaded();
      } else if (mapTab === "changes" && typeof fetchGitChanges === "function") {
        fetchGitChanges();
      } else if (mapTab === "summary" && typeof fetchSurfaceSummary === "function") {
        fetchSurfaceSummary({ background: Boolean(surfaceSummaryState.data) });
      }
      renderAll(true);
    }

    function switchTab(nextTab) {
      if (nextTab === "design" || nextTab === "review" || nextTab === "activity") {
        switchMode(nextTab, null);
        return;
      }
      setMapTab(nextTab);
    }

    function setHeaderError(msg) {
      const el = document.getElementById("header-error");
      if (!el) return;
      if (!msg) {
        el.hidden = true;
        el.textContent = "";
      } else {
        el.hidden = false;
        el.textContent = msg;
      }
    }

    function setComposerError(msg) {
      const el = document.getElementById("composer-error");
      if (!el) return;
      if (!msg) {
        el.hidden = true;
        el.textContent = "";
      } else {
        el.hidden = false;
        el.textContent = msg;
      }
    }

    function setQueueError(msg) {
      if (typeof document === "undefined") return;
      const el = document.getElementById("queue-error");
      if (!el) return;
      if (!msg) {
        el.hidden = true;
        el.textContent = "";
      } else {
        el.hidden = false;
        el.textContent = msg;
      }
    }

    function setRunsError(msg) {
      runsError = msg || "";
      setQueueError(runsError);
      updateReviewTabCounter(computeState().undecidedArrived.length);
    }

    function pollRunsIfVisible() {
      if (!isPageVisible()) return;
      fetchRuns();
    }

    function pollRequestsIfVisible() {
      if (!isPageVisible()) return;
      fetchRequests();
    }

    function pollMcpServersIfVisible() {
      if (!isPageVisible()) return;
      fetchMcpServers();
    }

    const DESKTOP_NOTIF_STORAGE_KEY = "blyte.desktopNotifications";
    const AWAY_ATTENTION_STORAGE_PREFIX = "blyte.surface.awayAttention:";
    const AWAY_ATTENTION_MAX_KEYS = 100;
    const ATTENTION_TOAST_DURATION_MS = 8000;

    let desktopNotifMemoryPref = false;
    let unreadAttentionCount = 0;
    let awayAttentionRestoredForKey = null;
    const seenCurrentAttentionKeys = new Set();
    const seenCrossSurfaceAttentionKeys = new Map();
    const prevOtherSurfaceStates = new Map();
    let baselineRunsAttentionLoaded = false;
    const seenRunAttentionKeys = new Set();
    let baselineRequestsAttentionLoaded = false;
    const seenRequestAttentionKeys = new Set();
    let attentionToastTimer = null;
    let activeAttentionToast = null;

    function getAwayAttentionStorage() {
      try {
        if (
          typeof window !== "undefined" &&
          window &&
          window.sessionStorage &&
          typeof window.sessionStorage.getItem === "function" &&
          typeof window.sessionStorage.setItem === "function"
        ) {
          return window.sessionStorage;
        }
      } catch (_err) {
      }
      try {
        if (
          typeof sessionStorage !== "undefined" &&
          sessionStorage &&
          typeof sessionStorage.getItem === "function" &&
          typeof sessionStorage.setItem === "function"
        ) {
          return sessionStorage;
        }
      } catch (_err) {
      }
      return null;
    }

    function getAwayAttentionScope() {
      if (sessionState && typeof sessionState.surface_id === "string" && sessionState.surface_id.trim()) {
        return sessionState.surface_id.trim();
      }
      if (
        typeof window !== "undefined" &&
        window &&
        window.location &&
        typeof window.location.origin === "string" &&
        window.location.origin &&
        window.location.origin !== "null"
      ) {
        return window.location.origin;
      }
      if (sessionState && typeof sessionState.surface_name === "string" && sessionState.surface_name.trim()) {
        return sessionState.surface_name.trim();
      }
      return "default";
    }

    function getAwayAttentionStorageKey() {
      return AWAY_ATTENTION_STORAGE_PREFIX + getAwayAttentionScope();
    }

    function boundedKeyArray(set, maxKeys) {
      const limit = typeof maxKeys === "number" && maxKeys > 0 ? maxKeys : AWAY_ATTENTION_MAX_KEYS;
      const arr = [];
      for (const k of set) {
        if (typeof k === "string" && k.length > 0) {
          arr.push(k);
        }
      }
      return arr.length > limit ? arr.slice(arr.length - limit) : arr;
    }

    function recordSeenCurrentAttentionKey(eventKey) {
      if (seenCurrentAttentionKeys.has(eventKey)) {
        seenCurrentAttentionKeys.delete(eventKey);
      }
      seenCurrentAttentionKeys.add(eventKey);
      while (seenCurrentAttentionKeys.size > AWAY_ATTENTION_MAX_KEYS) {
        const oldest = seenCurrentAttentionKeys.values().next().value;
        seenCurrentAttentionKeys.delete(oldest);
      }
    }

    function recordSeenCrossSurfaceAttentionKey(surfaceId, eventKey) {
      let seenSet = seenCrossSurfaceAttentionKeys.get(surfaceId);
      if (!seenSet) {
        seenSet = new Set();
        seenCrossSurfaceAttentionKeys.set(surfaceId, seenSet);
      }
      if (seenSet.has(eventKey)) {
        seenSet.delete(eventKey);
      }
      seenSet.add(eventKey);
      while (seenSet.size > AWAY_ATTENTION_MAX_KEYS) {
        const oldest = seenSet.values().next().value;
        seenSet.delete(oldest);
      }
    }

    function persistAwayAttentionState() {
      const storage = getAwayAttentionStorage();
      if (!storage) return;
      const crossKeys = {};
      for (const [sid, keySet] of seenCrossSurfaceAttentionKeys.entries()) {
        if (typeof sid !== "string" || !sid || !(keySet instanceof Set)) continue;
        const arr = boundedKeyArray(keySet, AWAY_ATTENTION_MAX_KEYS);
        if (arr.length > 0) {
          crossKeys[sid] = arr;
        }
      }
      const payload = {
        unreadCount: typeof unreadAttentionCount === "number" && Number.isFinite(unreadAttentionCount) && unreadAttentionCount > 0
          ? Math.floor(unreadAttentionCount)
          : 0,
        notifiedEventKeys: boundedKeyArray(seenCurrentAttentionKeys, AWAY_ATTENTION_MAX_KEYS),
        crossSurfaceEventKeys: crossKeys,
      };
      try {
        storage.setItem(getAwayAttentionStorageKey(), JSON.stringify(payload));
      } catch (_err) {
      }
    }

    function restoreAwayAttentionState() {
      const storageKey = getAwayAttentionStorageKey();
      if (awayAttentionRestoredForKey === storageKey) {
        return;
      }
      awayAttentionRestoredForKey = storageKey;
      const storage = getAwayAttentionStorage();
      if (!storage) return;
      let raw = null;
      try {
        raw = storage.getItem(storageKey);
      } catch (_err) {
        return;
      }
      if (typeof raw !== "string" || !raw) {
        return;
      }
      let parsed = null;
      try {
        parsed = JSON.parse(raw);
      } catch (_err) {
        return;
      }
      if (!isPlainObject(parsed)) {
        return;
      }
      if (Array.isArray(parsed.notifiedEventKeys)) {
        const keys = parsed.notifiedEventKeys
          .filter(k => typeof k === "string" && k.length > 0)
          .slice(-AWAY_ATTENTION_MAX_KEYS);
        for (const k of keys) {
          recordSeenCurrentAttentionKey(k);
        }
      }
      if (isPlainObject(parsed.crossSurfaceEventKeys)) {
        for (const sid of Object.keys(parsed.crossSurfaceEventKeys)) {
          const list = parsed.crossSurfaceEventKeys[sid];
          if (!Array.isArray(list)) continue;
          const keys = list
            .filter(k => typeof k === "string" && k.length > 0)
            .slice(-AWAY_ATTENTION_MAX_KEYS);
          for (const k of keys) {
            recordSeenCrossSurfaceAttentionKey(sid, k);
          }
        }
      }
      const savedCount = typeof parsed.unreadCount === "number" && Number.isFinite(parsed.unreadCount) && parsed.unreadCount > 0
        ? Math.floor(parsed.unreadCount)
        : 0;
      if (isUserLookingAtCurrentSurface()) {
        unreadAttentionCount = 0;
        if (savedCount > 0) {
          persistAwayAttentionState();
        }
      } else if (savedCount > 0) {
        unreadAttentionCount = Math.max(unreadAttentionCount, savedCount);
      }
    }

    function getNotificationCtor() {
      if (typeof Notification === "function") return Notification;
      if (typeof window !== "undefined" && window && typeof window.Notification === "function") {
        return window.Notification;
      }
      return null;
    }

    function isNotificationApiAvailable() {
      return getNotificationCtor() !== null;
    }

    function getNotificationPermission() {
      const ctor = getNotificationCtor();
      if (!ctor) return "unsupported";
      return typeof ctor.permission === "string" ? ctor.permission : "default";
    }

    function normalizeShellHistoryEntry(value) {
      if (typeof value !== "string") return "";
      const trimmed = value.trim();
      if (!trimmed.startsWith("!")) return "";
      const quiet = trimmed.startsWith("!!");
      const cmd = trimmed.slice(quiet ? 2 : 1).trim();
      if (!cmd) return "";
      return (quiet ? "!! " : "! ") + cmd;
    }

    function dedupeShellHistoryEntries(entries, limit) {
      const maxEntries = typeof limit === "number" && limit > 0 ? limit : SHELL_HISTORY_MAX_ENTRIES;
      const list = Array.isArray(entries) ? entries : [];
      const seen = new Set();
      const out = [];
      for (let i = 0; i < list.length; i++) {
        const normalized = normalizeShellHistoryEntry(list[i]);
        if (!normalized || seen.has(normalized)) continue;
        seen.add(normalized);
        out.push(normalized);
        if (out.length >= maxEntries) break;
      }
      return out;
    }

    function getShellHistoryStorage() {
      try {
        if (
          typeof localStorage !== "undefined" &&
          localStorage &&
          typeof localStorage.getItem === "function" &&
          typeof localStorage.setItem === "function"
        ) {
          return localStorage;
        }
      } catch (_err) {
      }
      try {
        if (
          typeof window !== "undefined" &&
          window &&
          window.localStorage &&
          typeof window.localStorage.getItem === "function" &&
          typeof window.localStorage.setItem === "function"
        ) {
          return window.localStorage;
        }
      } catch (_err) {
      }
      return null;
    }

    function getShellHistoryStorageKey() {
      const sid = getEffectiveActiveSurfaceId();
      return sid ? SHELL_HISTORY_STORAGE_KEY + "." + sid : SHELL_HISTORY_STORAGE_KEY;
    }

    function readPersistedShellHistory() {
      const storage = getShellHistoryStorage();
      const key = getShellHistoryStorageKey();
      if (storage) {
        try {
          const raw = storage.getItem(key);
          if (raw === null || raw === undefined || raw === "") {
            shellHistoryMemory = [];
            return [];
          }
          const parsed = JSON.parse(raw);
          if (!Array.isArray(parsed)) {
            shellHistoryMemory = [];
            return [];
          }
          const cleaned = dedupeShellHistoryEntries(parsed, SHELL_HISTORY_MAX_ENTRIES);
          shellHistoryMemory = cleaned.slice();
          return cleaned;
        } catch (_err) {
          return shellHistoryMemory.slice();
        }
      }
      return shellHistoryMemory.slice();
    }

    function writePersistedShellHistory(entries) {
      const cleaned = dedupeShellHistoryEntries(entries, SHELL_HISTORY_MAX_ENTRIES);
      shellHistoryMemory = cleaned.slice();
      const storage = getShellHistoryStorage();
      const key = getShellHistoryStorageKey();
      if (storage) {
        try {
          storage.setItem(key, JSON.stringify(cleaned));
        } catch (_err) {
        }
      }
      return cleaned;
    }

    function recordShellHistoryCommand(entryText) {
      const normalized = normalizeShellHistoryEntry(entryText);
      if (!normalized) return readPersistedShellHistory();
      const existing = readPersistedShellHistory();
      const next = [normalized];
      for (let i = 0; i < existing.length; i++) {
        if (existing[i] !== normalized) {
          next.push(existing[i]);
        }
        if (next.length >= SHELL_HISTORY_MAX_ENTRIES) break;
      }
      return writePersistedShellHistory(next);
    }

    function mergePersistedShellHistoryIntoComposer() {
      if (composerHistorySeedLength > composerHistory.length) {
        composerHistorySeedLength = composerHistory.length;
      }
      const persisted = readPersistedShellHistory();
      if (persisted.length === 0) return;
      const existingSet = new Set(composerHistory);
      const toPrepend = [];
      for (let i = persisted.length - 1; i >= 0; i--) {
        const cmd = persisted[i];
        if (!existingSet.has(cmd)) {
          toPrepend.push(cmd);
          existingSet.add(cmd);
        }
      }
      if (toPrepend.length > 0) {
        composerHistory.unshift(...toPrepend);
        composerHistorySeedLength += toPrepend.length;
        if (composerHistoryIndex >= 0) {
          composerHistoryIndex += toPrepend.length;
        }
      }
    }

    function getRecentShellHistory(limit) {
      const maxEntries = typeof limit === "number" && limit > 0 ? limit : PALETTE_RECENT_SHELL_LIMIT;
      const combined = [];
      const persisted = readPersistedShellHistory();
      for (let i = 0; i < persisted.length; i++) {
        combined.push(persisted[i]);
      }
      for (let i = composerHistory.length - 1; i >= 0; i--) {
        const entry = normalizeShellHistoryEntry(composerHistory[i]);
        if (entry) {
          combined.push(entry);
        }
      }
      return dedupeShellHistoryEntries(combined, maxEntries);
    }

    function readDesktopNotifPref() {
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.getItem === "function") {
          const raw = localStorage.getItem(DESKTOP_NOTIF_STORAGE_KEY);
          if (raw === null) return false;
          return raw === "1" || raw === "true";
        }
      } catch (_err) {
      }
      return desktopNotifMemoryPref;
    }

    function writeDesktopNotifPref(enabled) {
      desktopNotifMemoryPref = Boolean(enabled);
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.setItem === "function") {
          localStorage.setItem(DESKTOP_NOTIF_STORAGE_KEY, desktopNotifMemoryPref ? "1" : "0");
        }
      } catch (_err) {
      }
    }

    function isDesktopNotificationsEnabled() {
      return readDesktopNotifPref() && getNotificationPermission() === "granted";
    }

    function isPageFocused() {
      if (typeof document === "undefined") return false;
      if (typeof document.hasFocus === "function") {
        try {
          return Boolean(document.hasFocus());
        } catch (_err) {
          return true;
        }
      }
      return true;
    }

    function isUserLookingAtCurrentSurface() {
      return isPageVisible() && isPageFocused();
    }

    function currentSurfaceDisplayName() {
      if (sessionState && typeof sessionState.surface_name === "string" && sessionState.surface_name) {
        return sessionState.surface_name;
      }
      if (sessionState && typeof sessionState.repo === "string" && sessionState.repo) {
        return sessionState.repo;
      }
      return "blyte";
    }

    function renderNotifToggle() {
      if (typeof document === "undefined") return;
      const btn = document.getElementById("notif-toggle");
      if (!btn) return;
      const ctor = getNotificationCtor();
      const perm = getNotificationPermission();
      const pref = readDesktopNotifPref();
      let stateVal = "off";
      let tooltip = "Desktop notifications when away: off";
      let pressed = "false";
      if (!ctor) {
        stateVal = "unsupported";
        tooltip = "Desktop notifications unavailable";
      } else if (pref && perm === "granted") {
        stateVal = "on";
        tooltip = "Desktop notifications when away: on";
        pressed = "true";
      } else if (perm === "denied") {
        stateVal = "denied";
        tooltip = "Desktop notifications when away: blocked by browser";
      }
      if (typeof btn.setAttribute === "function") {
        btn.setAttribute("data-notif", stateVal);
        btn.setAttribute("aria-pressed", pressed);
        btn.setAttribute("aria-label", tooltip);
        btn.setAttribute("title", tooltip);
      }
      btn.title = tooltip;
    }

    async function toggleDesktopNotifications() {
      const currentlyPrefOn = readDesktopNotifPref();
      if (currentlyPrefOn && getNotificationPermission() === "granted") {
        writeDesktopNotifPref(false);
        renderNotifToggle();
        if (commandPaletteOpen && typeof renderCommandPalette === "function") {
          renderCommandPalette();
        }
        if (typeof showStatusToast === "function") {
          showStatusToast("Desktop notifications muted");
        }
        return false;
      }
      const ctor = getNotificationCtor();
      if (!ctor) {
        writeDesktopNotifPref(false);
        renderNotifToggle();
        if (commandPaletteOpen && typeof renderCommandPalette === "function") {
          renderCommandPalette();
        }
        if (typeof showStatusToast === "function") {
          showStatusToast("Desktop notifications unavailable in this browser");
        }
        return false;
      }
      let perm = getNotificationPermission();
      if (perm === "denied") {
        writeDesktopNotifPref(false);
        renderNotifToggle();
        if (commandPaletteOpen && typeof renderCommandPalette === "function") {
          renderCommandPalette();
        }
        if (typeof showStatusToast === "function") {
          showStatusToast("Desktop notifications blocked by browser");
        }
        return false;
      }
      if (perm !== "granted") {
        if (typeof ctor.requestPermission === "function") {
          try {
            perm = await Promise.resolve(ctor.requestPermission());
          } catch (_err) {
            perm = "denied";
          }
        } else {
          perm = "denied";
        }
      }
      if (perm === "granted") {
        writeDesktopNotifPref(true);
        renderNotifToggle();
        if (commandPaletteOpen && typeof renderCommandPalette === "function") {
          renderCommandPalette();
        }
        if (typeof showStatusToast === "function") {
          showStatusToast("Desktop notifications enabled");
        }
        return true;
      }
      writeDesktopNotifPref(false);
      renderNotifToggle();
      if (commandPaletteOpen && typeof renderCommandPalette === "function") {
        renderCommandPalette();
      }
      if (typeof showStatusToast === "function") {
        showStatusToast("Desktop notifications permission not granted");
      }
      return false;
    }

    function fireDesktopNotification(title, body, tag, onClick) {
      if (!isDesktopNotificationsEnabled()) return false;
      const ctor = getNotificationCtor();
      if (!ctor) return false;
      try {
        const notif = new ctor(title, { body: String(body || ""), tag: String(tag || "") });
        if (notif && typeof onClick === "function") {
          notif.onclick = () => {
            try {
              onClick();
            } finally {
              if (typeof notif.close === "function") {
                notif.close();
              }
            }
          };
        }
        return true;
      } catch (_err) {
        return false;
      }
    }

    function notifyCurrentSurfaceAttention(eventKey, title, body) {
      if (typeof eventKey !== "string" || !eventKey) return false;
      if (seenCurrentAttentionKeys.has(eventKey)) {
        return false;
      }
      recordSeenCurrentAttentionKey(eventKey);

      if (isUserLookingAtCurrentSurface()) {
        persistAwayAttentionState();
        return false;
      }

      unreadAttentionCount += 1;
      persistAwayAttentionState();
      updateDocumentTitle();

      const notifTitle = title || (currentSurfaceDisplayName() + " \u2014 blyte");
      fireDesktopNotification(notifTitle, body || "", "blyte-current:" + eventKey, () => {
        if (typeof window !== "undefined" && typeof window.focus === "function") {
          window.focus();
        }
        clearCurrentSurfaceAttention();
      });
      return true;
    }

    function dismissAttentionToast() {
      if (attentionToastTimer !== null) {
        clearTimeout(attentionToastTimer);
        attentionToastTimer = null;
      }
      activeAttentionToast = null;
      if (typeof document === "undefined") return;
      const toastEl = document.getElementById("attention-toast");
      if (toastEl) {
        toastEl.hidden = true;
      }
      const textEl = document.getElementById("attention-toast-text");
      if (textEl) {
        textEl.textContent = "";
      }
      const openBtn = document.getElementById("attention-toast-open");
      if (openBtn) {
        openBtn.hidden = true;
      }
    }

    function showAttentionToast(payload) {
      if (!payload || typeof document === "undefined") return;
      const toastEl = document.getElementById("attention-toast");
      if (!toastEl) return;
      const textEl = document.getElementById("attention-toast-text");
      const openBtn = document.getElementById("attention-toast-open");
      const label = payload.surfaceName + " " + payload.reason;
      activeAttentionToast = payload;
      if (textEl) {
        textEl.textContent = label;
      }
      if (openBtn) {
        openBtn.hidden = !(typeof payload.url === "string" && payload.url.length > 0);
      }
      toastEl.hidden = false;
      if (attentionToastTimer !== null) {
        clearTimeout(attentionToastTimer);
        attentionToastTimer = null;
      }
      attentionToastTimer = setTimeout(() => {
        attentionToastTimer = null;
        dismissAttentionToast();
      }, ATTENTION_TOAST_DURATION_MS);
    }

    function clearCurrentSurfaceAttention() {
      const hadUnread = unreadAttentionCount > 0;
      unreadAttentionCount = 0;
      if (hadUnread) {
        persistAwayAttentionState();
        updateDocumentTitle();
      }
      dismissAttentionToast();
    }

    function handleWindowFocus() {
      if (!isUserLookingAtCurrentSurface()) {
        return;
      }
      if (!sessionBusy) {
        if (waitingReplyUnseen) {
          waitingReplyUnseen = false;
          updateWorkingState();
        }
        reportSessionSeen();
      }
      clearCurrentSurfaceAttention();
      updateDocumentTitle();
    }

    function checkCurrentSurfaceRunsAttention(runs) {
      const list = Array.isArray(runs) ? runs : [];
      if (!baselineRunsAttentionLoaded) {
        baselineRunsAttentionLoaded = true;
        for (const r of list) {
          if (!r || !isUndecided(r) || isAlreadyMerged(r)) continue;
          const isFailure = r.card === "exception" || (r.outcome !== "verified" && r.outcome !== "finished");
          seenRunAttentionKeys.add("run:" + r.key + ":" + (isFailure ? "failed" : "review"));
        }
        return;
      }
      for (const r of list) {
        if (!r || !isUndecided(r) || isAlreadyMerged(r)) continue;
        const isFailure = r.card === "exception" || (r.outcome !== "verified" && r.outcome !== "finished");
        const key = "run:" + r.key + ":" + (isFailure ? "failed" : "review");
        if (seenRunAttentionKeys.has(key)) continue;
        seenRunAttentionKeys.add(key);
        const title = currentSurfaceDisplayName() + (isFailure ? " run failed" : " ready for review");
        const body = r.title || r.id || r.key;
        notifyCurrentSurfaceAttention(key, title, body);
      }
    }

    function checkCurrentSurfaceRequestsAttention(requests) {
      const list = Array.isArray(requests) ? requests : [];
      if (!baselineRequestsAttentionLoaded) {
        baselineRequestsAttentionLoaded = true;
        for (const r of list) {
          if (!isPlainObject(r)) continue;
          if (r.state === "conflict" || r.state === "check_failed" || r.state === "error") {
            seenRequestAttentionKeys.add("request:" + r.request + ":" + r.state);
          }
        }
        return;
      }
      for (const r of list) {
        if (!isPlainObject(r)) continue;
        if (r.state !== "conflict" && r.state !== "check_failed" && r.state !== "error") continue;
        const key = "request:" + r.request + ":" + r.state;
        if (seenRequestAttentionKeys.has(key)) continue;
        seenRequestAttentionKeys.add(key);
        const reason = r.state === "conflict"
          ? "combine conflict"
          : (r.state === "check_failed" ? "combine check failed" : "combine error");
        const detail = typeof r.error === "string" && r.error ? (r.request + ": " + r.error) : r.request;
        notifyCurrentSurfaceAttention(key, currentSurfaceDisplayName() + " " + reason, detail);
      }
    }

    function isSurfaceNeedingAttention(s) {
      if (!isPlainObject(s)) return false;
      if (isSurfaceWaiting(s)) return true;
      if (typeof s.attention_count === "number" && Number.isFinite(s.attention_count) && s.attention_count > 0) {
        return true;
      }
      if (typeof s.attention_reason === "string" && s.attention_reason.trim().length > 0) {
        return true;
      }
      return false;
    }

    function extractCrossSurfaceAttention(s, prevState) {
      const surfaceId = typeof s.id === "string" && s.id ? s.id : (typeof s.name === "string" ? s.name : "");
      if (!surfaceId) return null;
      const doingStr = typeof s.doing === "string" ? s.doing : "";
      if (isSurfaceNeedingAttention(s)) {
        const reason = typeof s.attention_reason === "string" && s.attention_reason.trim()
          ? s.attention_reason.trim()
          : (s.state === "approval" ? "needs approval" : (s.state === "replied" ? "replied" : "needs attention"));
        const key = typeof s.attention_key === "string" && s.attention_key.trim()
          ? s.attention_key.trim()
          : (surfaceId + ":" + s.state + ":" + doingStr);
        return { key, reason };
      }
      if (prevState === "working" && s.state === "idle") {
        return {
          key: surfaceId + ":working->idle:" + doingStr,
          reason: "finished working",
        };
      }
      return null;
    }

    function processCrossSurfaceAttention(surfaces) {
      if (!Array.isArray(surfaces)) return;
      const activeIds = new Set();
      for (const s of surfaces) {
        if (!isPlainObject(s) || isActiveSurfaceEntry(s)) continue;
        const surfaceId = typeof s.id === "string" && s.id ? s.id : (typeof s.name === "string" ? s.name : "");
        if (!surfaceId) continue;
        activeIds.add(surfaceId);
        const surfaceName = typeof s.name === "string" && s.name ? s.name : surfaceId;
        const url = typeof s.url === "string" && s.url ? s.url : null;
        const prevState = prevOtherSurfaceStates.get(surfaceId);

        if (s.state === "working") {
          const seenSet = seenCrossSurfaceAttentionKeys.get(surfaceId);
          if (seenSet) {
            let pruned = false;
            for (const k of Array.from(seenSet)) {
              if (k.includes(":working->idle:")) {
                seenSet.delete(k);
                pruned = true;
              }
            }
            if (pruned) {
              persistAwayAttentionState();
            }
          }
        }

        const attn = extractCrossSurfaceAttention(s, prevState);
        prevOtherSurfaceStates.set(surfaceId, s.state);

        if (!attn) {
          if (activeAttentionToast && activeAttentionToast.surfaceId === surfaceId) {
            dismissAttentionToast();
          }
          continue;
        }

        const existingSeenSet = seenCrossSurfaceAttentionKeys.get(surfaceId);
        if (existingSeenSet && existingSeenSet.has(attn.key)) {
          continue;
        }
        recordSeenCrossSurfaceAttentionKey(surfaceId, attn.key);
        persistAwayAttentionState();

        if (!isUserLookingAtCurrentSurface()) {
          fireDesktopNotification(
            surfaceName + " \u2014 blyte",
            surfaceName + " " + attn.reason,
            "blyte-surface:" + attn.key,
            () => {
              if (typeof window !== "undefined" && typeof window.focus === "function") {
                window.focus();
              }
              if (url) {
                navigateToSurface(url, surfaceId);
              }
            }
          );
        }
      }

      for (const knownId of Array.from(prevOtherSurfaceStates.keys())) {
        if (!activeIds.has(knownId)) {
          prevOtherSurfaceStates.delete(knownId);
          if (activeAttentionToast && activeAttentionToast.surfaceId === knownId) {
            dismissAttentionToast();
          }
        }
      }
    }

    function renderMoreMenu() {
      if (typeof document === "undefined") return;
      const btn = document.getElementById("more-menu-btn");
      const popover = document.getElementById("more-menu-popover");
      if (btn && typeof btn.setAttribute === "function") {
        btn.setAttribute("aria-expanded", moreMenuOpen ? "true" : "false");
      }
      if (popover) {
        popover.hidden = !moreMenuOpen;
      }
    }

    function openMoreMenu() {
      moreMenuOpen = true;
      renderMoreMenu();
    }

    function closeMoreMenu() {
      if (!moreMenuOpen) {
        renderMoreMenu();
        return;
      }
      moreMenuOpen = false;
      renderMoreMenu();
    }

    function toggleMoreMenu() {
      if (moreMenuOpen) {
        closeMoreMenu();
      } else {
        openMoreMenu();
      }
    }

    function readWorkspaceRailPref() {
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.getItem === "function") {
          const raw = localStorage.getItem(WORKSPACE_RAIL_STORAGE_KEY);
          if (raw === null) return false;
          return raw === "1" || raw === "true";
        }
      } catch (_err) {
      }
      return workspaceRailMemoryPref;
    }

    function writeWorkspaceRailPref(open) {
      workspaceRailMemoryPref = Boolean(open);
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.setItem === "function") {
          localStorage.setItem(WORKSPACE_RAIL_STORAGE_KEY, workspaceRailMemoryPref ? "1" : "0");
        }
      } catch (_err) {
      }
    }

    function workspaceRailStateMeta(surfaceState) {
      if (surfaceState === "working") {
        return { key: "working", label: "working" };
      }
      if (surfaceState === "approval") {
        return { key: "approval", label: "approval waiting" };
      }
      if (surfaceState === "replied") {
        return { key: "replied", label: "waiting on you" };
      }
      return { key: "idle", label: "idle" };
    }

    function renderWorkspaceRail(surfaces) {
      if (typeof document === "undefined") return;
      const railEl = document.getElementById("workspace-rail");
      const toggleBtn = document.getElementById("workspace-rail-toggle");
      if (railEl) {
        railEl.hidden = !workspaceRailOpen;
      }
      if (toggleBtn && typeof toggleBtn.setAttribute === "function") {
        toggleBtn.setAttribute("aria-pressed", workspaceRailOpen ? "true" : "false");
      }
      const listEl = document.getElementById("workspace-rail-list");
      if (!listEl) return;
      const sourceList = Array.isArray(surfaces)
        ? surfaces
        : (Array.isArray(state.surfacesList) && state.surfacesList.length > 0
          ? state.surfacesList
          : cachedRunningSurfaces);
      const valid = Array.isArray(sourceList) ? sourceList.filter(s => isPlainObject(s)) : [];
      if (valid.length === 0) {
        listEl.innerHTML = '<div class="workspace-rail-empty">No running surfaces</div>';
        return;
      }
      let html = "";
      for (const s of valid) {
        const name = typeof s.name === "string" && s.name ? s.name : (typeof s.id === "string" ? s.id : "surface");
        const idStr = typeof s.id === "string" && s.id ? s.id : "";
        const closeId = idStr || name;
        const idAttr = idStr
          ? ' data-surface-id="' + escapeHtml(idStr) + '" data-rail-surface-id="' + escapeHtml(idStr) + '"'
          : "";
        const isCurrent = isActiveSurfaceEntry(s);
        const url = typeof s.url === "string" && s.url ? s.url : "";
        const peerMatch = isCurrent ? null : resolvePeerLinkForSurface(s);
        const meta = workspaceRailStateMeta(typeof s.state === "string" ? s.state : "idle");
        const dotHtml =
          '<span class="workspace-rail-dot workspace-rail-dot-' + meta.key + '"' +
          ' data-surface-state="' + meta.key + '"' +
          ' title="' + escapeHtml(meta.label) + '"' +
          ' aria-label="' + escapeHtml(meta.label) + '"></span>';
        const nameHtml = '<span class="workspace-rail-name">' + escapeHtml(name) + '</span>';
        const peerBadgeHtml = peerMatch
          ? '<span class="' + peerMatch.badgeClass + '"' +
              ' data-peer-direction="' + escapeHtml(peerMatch.direction) + '"' +
              ' data-peer-tier="' + escapeHtml(peerMatch.tier) + '"' +
              ' title="' + escapeHtml(peerMatch.tooltip) + '"' +
              ' aria-label="' + escapeHtml(peerMatch.tooltip) + '">' +
              peerMatch.glyph +
            '</span>'
          : "";
        const peerTitleAttr = peerMatch ? ' title="' + escapeHtml(peerMatch.tooltip) + '"' : "";
        const stopState = surfaceStopStates.get(closeId) || "idle";
        const stopStateAttr = stopState === "confirm" || stopState === "force" ? stopState : "idle";
        const closeClass = stopStateAttr === "confirm"
          ? "workspace-rail-close is-confirm"
          : (stopStateAttr === "force" ? "workspace-rail-close is-force" : "workspace-rail-close");
        const closeLabel = stopStateAttr === "confirm"
          ? "Close?"
          : (stopStateAttr === "force" ? "Force close?" : "\u00d7");
        const baseRowClass = isCurrent
          ? "workspace-rail-row is-active"
          : (url ? "workspace-rail-row" : "workspace-rail-row is-disabled");
        const rowClass = peerMatch ? baseRowClass + " " + peerMatch.tierClass : baseRowClass;
        let itemHtml;
        if (isCurrent) {
          itemHtml =
            '<button type="button" class="workspace-rail-item is-active" aria-current="page" disabled' + idAttr + '>' +
              dotHtml +
              nameHtml +
            '</button>';
        } else if (url) {
          itemHtml =
            '<button type="button" class="workspace-rail-item" data-rail-surface-url="' + escapeHtml(url) + '"' + idAttr + peerTitleAttr + '>' +
              dotHtml +
              nameHtml +
              peerBadgeHtml +
            '</button>';
        } else {
          itemHtml =
            '<button type="button" class="workspace-rail-item is-disabled" disabled' + idAttr + peerTitleAttr + '>' +
              dotHtml +
              nameHtml +
              peerBadgeHtml +
            '</button>';
        }
        const closeHtml =
          '<button type="button" class="' + closeClass + '"' +
            ' data-rail-close-surface-id="' + escapeHtml(closeId) + '"' +
            ' data-rail-close-surface-name="' + escapeHtml(name) + '"' +
            ' data-rail-close-current="' + (isCurrent ? "1" : "0") + '"' +
            ' data-stop-state="' + stopStateAttr + '"' +
            ' title="Close surface (chat history stays saved)"' +
            ' aria-label="Close ' + escapeHtml(name) + '">' +
            closeLabel +
          '</button>';
        html += '<div class="' + rowClass + '" role="listitem"' + peerTitleAttr + '>' + itemHtml + closeHtml + '</div>';
      }
      listEl.innerHTML = html;
    }

    function setWorkspaceRailOpen(open, options) {
      workspaceRailOpen = Boolean(open);
      workspaceRailTouched = true;
      if (!options || options.persist !== false) {
        writeWorkspaceRailPref(workspaceRailOpen);
      }
      renderWorkspaceRail();
      if (commandPaletteOpen && typeof renderCommandPalette === "function") {
        renderCommandPalette();
      }
      if (
        workspaceRailOpen &&
        state.surfacesList.length === 0 &&
        cachedRunningSurfaces.length === 0 &&
        typeof refreshSurfacesInBackground === "function"
      ) {
        refreshSurfacesInBackground();
      }
      if (
        mapTab === "system" &&
        mapState &&
        mapState.status === "ok" &&
        typeof requestAnimationFrame === "function"
      ) {
        requestAnimationFrame(() => drawSystemEdges(mapState.data));
      }
    }

    function toggleWorkspaceRail() {
      setWorkspaceRailOpen(!workspaceRailOpen);
    }

    function readInspectorCollapsedPref() {
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.getItem === "function") {
          const raw = localStorage.getItem(INSPECTOR_COLLAPSED_STORAGE_KEY);
          if (raw === null) return false;
          return raw === "1" || raw === "true";
        }
      } catch (_err) {
      }
      return inspectorCollapsedMemoryPref;
    }

    function writeInspectorCollapsedPref(collapsed) {
      inspectorCollapsedMemoryPref = Boolean(collapsed);
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.setItem === "function") {
          localStorage.setItem(INSPECTOR_COLLAPSED_STORAGE_KEY, inspectorCollapsedMemoryPref ? "1" : "0");
        }
      } catch (_err) {
      }
    }

    function renderInspectorPane() {
      if (typeof document === "undefined") return;
      const appEl = document.getElementById("app");
      const shellEl = typeof document.querySelector === "function" ? document.querySelector(".shell") : null;
      if (appEl && appEl.classList && typeof appEl.classList.toggle === "function") {
        appEl.classList.toggle("inspector-collapsed", inspectorCollapsed);
      }
      if (shellEl && shellEl !== appEl && shellEl.classList && typeof shellEl.classList.toggle === "function") {
        shellEl.classList.toggle("inspector-collapsed", inspectorCollapsed);
      }
      const mapPaneEl = document.getElementById("map-pane");
      const rightPaneEl = typeof document.querySelector === "function" ? document.querySelector(".pane-right") : null;
      if (mapPaneEl) {
        mapPaneEl.hidden = inspectorCollapsed;
      }
      if (rightPaneEl && rightPaneEl !== mapPaneEl) {
        rightPaneEl.hidden = inspectorCollapsed;
      }
      const toggleBtn = document.getElementById("inspector-toggle");
      if (toggleBtn && typeof toggleBtn.setAttribute === "function") {
        toggleBtn.setAttribute("aria-pressed", inspectorCollapsed ? "false" : "true");
      }
    }

    function setInspectorCollapsed(collapsed, options) {
      inspectorCollapsed = Boolean(collapsed);
      inspectorCollapsedTouched = true;
      if (!options || options.persist !== false) {
        writeInspectorCollapsedPref(inspectorCollapsed);
      }
      renderInspectorPane();
      if (commandPaletteOpen && typeof renderCommandPalette === "function") {
        renderCommandPalette();
      }
      if (
        !inspectorCollapsed &&
        mapTab === "system" &&
        mapState &&
        mapState.status === "ok" &&
        typeof requestAnimationFrame === "function"
      ) {
        requestAnimationFrame(() => drawSystemEdges(mapState.data));
      }
    }

    function toggleInspectorPane() {
      setInspectorCollapsed(!inspectorCollapsed);
    }

    function expandInspectorPane() {
      if (inspectorCollapsed) {
        setInspectorCollapsed(false);
      }
    }

    function bindNotificationEvents() {
      if (typeof document === "undefined") return;
      renderNotifToggle();
      const toggleBtn = document.getElementById("notif-toggle");
      if (toggleBtn && typeof toggleBtn.addEventListener === "function") {
        toggleBtn.addEventListener("click", () => {
          toggleDesktopNotifications();
        });
      }
      const openBtn = document.getElementById("attention-toast-open");
      if (openBtn && typeof openBtn.addEventListener === "function") {
        openBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          const targetUrl = activeAttentionToast && activeAttentionToast.url ? activeAttentionToast.url : null;
          const targetSurfaceId = activeAttentionToast && activeAttentionToast.surfaceId
            ? activeAttentionToast.surfaceId
            : undefined;
          dismissAttentionToast();
          if (targetUrl) {
            navigateToSurface(targetUrl, targetSurfaceId);
          }
        });
      }
      const dismissBtn = document.getElementById("attention-toast-dismiss");
      if (dismissBtn && typeof dismissBtn.addEventListener === "function") {
        dismissBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          dismissAttentionToast();
        });
      }
      if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
        window.addEventListener("focus", handleWindowFocus);
      }
    }
