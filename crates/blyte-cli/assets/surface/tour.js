    const WELCOME_TOUR_STORAGE_KEY = "blyte.welcomeTourSeen";

    const WELCOME_TOUR_STEPS = [
      {
        id: "composer",
        selector: "#conversation-form",
        title: "Composer & shell mode",
        what: "Talk to the surface model, attach files or screenshots, run repo commands with ! <cmd> (or !! <cmd> quietly), press Ctrl+Enter to interrupt & send, or press Escape to stop active work.",
        why: "Keeps design discussion, direct shell verification, and fast interrupts in one input without breaking your flow."
      },
      {
        id: "context-model",
        selector: "#context-ring-wrap",
        title: "Context window, Model & Effort",
        what: "Click the ring to inspect token usage, cache hit %, and TTFT telemetry or reset context while keeping scrollback; switch models and thinking effort mid-session.",
        why: "Makes prompt budget and latency transparent while letting you dial reasoning depth up or down turn by turn."
      },
      {
        id: "review-activity",
        selector: "#map-tabs",
        title: "Design, Review & Activity",
        what: "Monitor delegated runs across Runs, System, and Data while Design, Review, and Activity organize chat, diffstat cards with one-click Accept/Redo, and live logs.",
        why: "Delegated implementers run in isolated, sandboxed git worktrees with sealed gates; actionable Review cards surface at the top and clicking any running job tails its live log."
      },
      {
        id: "surface-switcher",
        selector: "#surface-switcher-wrap",
        title: "Surface Switcher",
        what: "Run multiple repos side by side, jump straight to any surface waiting on you, and reload stale surfaces in one click after updates.",
        why: "Lets you coordinate work across repositories without missing approvals or running outdated binaries."
      },
      {
        id: "integrations",
        selector: "#integrations-btn",
        title: "Integrations",
        what: "Connect MCP tools (Notion, Slack, or custom servers) and configure Web Access from one drawer.",
        why: "External tools stay isolated strictly to the surface conversation and are never exposed to offline worktree runs."
      },
      {
        id: "permission-mode",
        selector: "#permission-mode-btn",
        title: "Permission modes & safety boundaries",
        what: "Click the composer mode pill (or press Shift+Tab) to cycle between Ask, Trusted, and Auto (YOLO) for direct user turns.",
        why: "Lets you dial approval friction up or down per session while keeping sealed gates, landing checks, OS sandboxes, and tell isolation enforced."
      },
      {
        id: "shortcuts",
        selector: "#bar",
        title: "Keyboard shortcuts",
        what: "Press Cmd+K (or Ctrl+K) for the Command Palette, Cmd+Shift+F to search chat history, and Alt+1..4 to switch views.",
        why: "Keeps navigation, history search, and session actions reachable from the keyboard without reaching for the mouse."
      }
    ];

    let welcomeTourOpen = false;
    let welcomeTourStepIndex = 0;
    let welcomeTourHighlightedEl = null;
    let welcomeTourReturnFocus = null;
    let welcomeTourSeenMemory = false;

    function isWelcomeTourSeen() {
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.getItem === "function") {
          return localStorage.getItem(WELCOME_TOUR_STORAGE_KEY) === "1";
        }
      } catch (_err) {
      }
      return welcomeTourSeenMemory;
    }

    function markWelcomeTourSeen() {
      welcomeTourSeenMemory = true;
      try {
        if (typeof localStorage !== "undefined" && localStorage && typeof localStorage.setItem === "function") {
          localStorage.setItem(WELCOME_TOUR_STORAGE_KEY, "1");
        }
      } catch (_err) {
      }
    }

    function renderWelcomeTourBanner() {
      if (typeof document === "undefined") return;
      const banner = document.getElementById("welcome-tour-banner");
      if (!banner) return;
      banner.hidden = welcomeTourOpen || isWelcomeTourSeen();
    }

    function dismissWelcomeTourBanner() {
      markWelcomeTourSeen();
      renderWelcomeTourBanner();
    }

    function findWelcomeTourTarget(selector) {
      if (typeof document === "undefined" || typeof selector !== "string" || !selector) {
        return null;
      }
      const effectiveSelector = (selector === "#tour-btn" || selector === "#notif-toggle")
        ? "#more-menu-btn"
        : selector;
      if (effectiveSelector.startsWith("#") && typeof document.getElementById === "function") {
        const byId = document.getElementById(effectiveSelector.slice(1));
        if (byId) return byId;
      }
      if (typeof document.querySelector === "function") {
        try {
          return document.querySelector(effectiveSelector);
        } catch (_err) {
          return null;
        }
      }
      return null;
    }

    function positionWelcomeTourSpotlight(target) {
      if (typeof document === "undefined") return;
      const spotlight = document.getElementById("tour-spotlight");
      if (!spotlight) return;
      if (!isTourTargetVisible(target)) {
        spotlight.hidden = true;
        return;
      }
      const rect = target.getBoundingClientRect();
      const vw = typeof window !== "undefined" && Number(window.innerWidth) > 0 ? Number(window.innerWidth) : 1024;
      const vh = typeof window !== "undefined" && Number(window.innerHeight) > 0 ? Number(window.innerHeight) : 768;
      const pad = 4;
      const left = Math.max(2, rect.left - pad);
      const top = Math.max(2, rect.top - pad);
      const right = Math.min(vw - 2, rect.right + pad);
      const bottom = Math.min(vh - 2, rect.bottom + pad);
      const width = Math.max(0, right - left);
      const height = Math.max(0, bottom - top);
      if (width <= 0 || height <= 0) {
        spotlight.hidden = true;
        return;
      }
      if (spotlight.style) {
        spotlight.style.left = Math.round(left) + "px";
        spotlight.style.top = Math.round(top) + "px";
        spotlight.style.width = Math.round(width) + "px";
        spotlight.style.height = Math.round(height) + "px";
      }
      spotlight.hidden = false;
    }

    function clearWelcomeTourHighlight() {
      if (
        welcomeTourHighlightedEl &&
        welcomeTourHighlightedEl.classList &&
        typeof welcomeTourHighlightedEl.classList.remove === "function"
      ) {
        welcomeTourHighlightedEl.classList.remove("tour-highlight");
      }
      welcomeTourHighlightedEl = null;
      if (typeof document !== "undefined") {
        const spotlight = document.getElementById("tour-spotlight");
        if (spotlight) spotlight.hidden = true;
      }
    }

    function isTourTargetVisible(el) {
      if (!el || el.hidden) return false;
      if (el.style && (el.style.display === "none" || el.style.visibility === "hidden")) {
        return false;
      }
      if (typeof el.getBoundingClientRect !== "function") return false;
      const rect = el.getBoundingClientRect();
      if (!rect) return false;
      const w = Number(rect.width);
      const h = Number(rect.height);
      return Number.isFinite(w) && Number.isFinite(h) && w > 0 && h > 0;
    }

    function positionWelcomeTourPopover(target) {
      if (typeof document === "undefined") return;
      positionWelcomeTourSpotlight(target);
      const popover = document.getElementById("tour-popover");
      if (!popover) return;
      const hasClassList = Boolean(popover.classList && typeof popover.classList.toggle === "function");
      if (!isTourTargetVisible(target)) {
        if (hasClassList) popover.classList.toggle("tour-popover-centered", true);
        if (popover.style) {
          popover.style.left = "";
          popover.style.top = "";
        }
        return;
      }
      if (hasClassList) popover.classList.toggle("tour-popover-centered", false);
      const rect = target.getBoundingClientRect();
      const vw = typeof window !== "undefined" && Number(window.innerWidth) > 0 ? Number(window.innerWidth) : 1024;
      const vh = typeof window !== "undefined" && Number(window.innerHeight) > 0 ? Number(window.innerHeight) : 768;
      const popRect = typeof popover.getBoundingClientRect === "function" ? popover.getBoundingClientRect() : null;
      const popW = popRect && Number(popRect.width) > 0 ? Number(popRect.width) : 340;
      const popH = popRect && Number(popRect.height) > 0 ? Number(popRect.height) : 220;
      const gap = 12;
      const edge = 12;

      const maxTop = Math.max(edge, vh - popH - edge);
      const spaceBelow = vh - rect.bottom - gap - edge;
      const spaceAbove = rect.top - gap - edge;
      let top;
      if (spaceBelow >= popH) {
        top = rect.bottom + gap;
      } else if (spaceAbove >= popH) {
        top = rect.top - gap - popH;
      } else if (spaceBelow >= spaceAbove) {
        top = Math.min(maxTop, Math.max(edge, rect.bottom + gap));
      } else {
        top = Math.min(maxTop, Math.max(edge, rect.top - gap - popH));
      }
      top = Math.min(maxTop, Math.max(edge, top));

      const maxLeft = Math.max(edge, vw - popW - edge);
      const desiredLeft = rect.width > popW
        ? rect.left + (rect.width - popW) / 2
        : rect.left;
      const left = Math.min(maxLeft, Math.max(edge, desiredLeft));

      if (popover.style) {
        popover.style.left = Math.round(left) + "px";
        popover.style.top = Math.round(top) + "px";
      }
    }

    function renderWelcomeTourStep() {
      if (typeof document === "undefined") return;
      const popover = document.getElementById("tour-popover");
      const tourBtn = document.getElementById("tour-btn");
      if (tourBtn && typeof tourBtn.setAttribute === "function") {
        tourBtn.setAttribute("aria-expanded", welcomeTourOpen ? "true" : "false");
      }
      if (!popover) return;
      if (!welcomeTourOpen) {
        popover.hidden = true;
        clearWelcomeTourHighlight();
        return;
      }
      const total = WELCOME_TOUR_STEPS.length;
      const idx = Math.max(0, Math.min(total - 1, welcomeTourStepIndex));
      welcomeTourStepIndex = idx;
      const step = WELCOME_TOUR_STEPS[idx];

      const counterEl = document.getElementById("tour-step-counter");
      const titleEl = document.getElementById("tour-title");
      const whatEl = document.getElementById("tour-what");
      const whyEl = document.getElementById("tour-why");
      const prevBtn = document.getElementById("tour-prev");
      const nextBtn = document.getElementById("tour-next");

      if (counterEl) counterEl.textContent = (idx + 1) + " / " + total;
      if (titleEl) titleEl.textContent = step.title;
      if (whatEl) whatEl.textContent = step.what;
      if (whyEl) whyEl.textContent = step.why;
      if (prevBtn) prevBtn.disabled = idx === 0;
      if (nextBtn) nextBtn.textContent = idx === total - 1 ? "Done" : "Next";
      if (popover.dataset) {
        popover.dataset.step = String(idx + 1);
        popover.dataset.target = step.selector;
      }

      popover.hidden = false;
      clearWelcomeTourHighlight();
      const target = findWelcomeTourTarget(step.selector);
      if (isTourTargetVisible(target)) {
        if (target.classList && typeof target.classList.add === "function") {
          target.classList.add("tour-highlight");
        }
        welcomeTourHighlightedEl = target;
        if (typeof target.scrollIntoView === "function") {
          target.scrollIntoView({ block: "nearest", inline: "nearest" });
        }
        positionWelcomeTourPopover(target);
      } else {
        positionWelcomeTourPopover(null);
      }
    }

    function startWelcomeTour(stepIndex) {
      if (typeof document !== "undefined") {
        welcomeTourReturnFocus = document.activeElement || null;
      }
      markWelcomeTourSeen();
      welcomeTourOpen = true;
      welcomeTourStepIndex = typeof stepIndex === "number" && Number.isFinite(stepIndex)
        ? Math.max(0, Math.min(WELCOME_TOUR_STEPS.length - 1, Math.floor(stepIndex)))
        : 0;
      renderWelcomeTourBanner();
      renderWelcomeTourStep();
      if (typeof document !== "undefined") {
        const nextBtn = document.getElementById("tour-next");
        if (nextBtn && typeof nextBtn.focus === "function") {
          nextBtn.focus();
        }
      }
    }

    function closeWelcomeTour(restoreFocus) {
      if (!welcomeTourOpen) return;
      welcomeTourOpen = false;
      clearWelcomeTourHighlight();
      renderWelcomeTourStep();
      renderWelcomeTourBanner();
      const prevFocus = welcomeTourReturnFocus;
      welcomeTourReturnFocus = null;
      if (restoreFocus && prevFocus && typeof prevFocus.focus === "function") {
        prevFocus.focus();
      }
    }

    function stepWelcomeTour(delta, closeOnEnd) {
      if (!welcomeTourOpen) return;
      const nextIdx = welcomeTourStepIndex + delta;
      if (nextIdx >= WELCOME_TOUR_STEPS.length) {
        if (closeOnEnd) {
          closeWelcomeTour(true);
        }
        return;
      }
      if (nextIdx < 0) return;
      welcomeTourStepIndex = nextIdx;
      renderWelcomeTourStep();
    }

    function repositionWelcomeTourIfOpen() {
      if (!welcomeTourOpen) return;
      const step = WELCOME_TOUR_STEPS[welcomeTourStepIndex];
      if (!step) return;
      const target = findWelcomeTourTarget(step.selector);
      positionWelcomeTourPopover(isTourTargetVisible(target) ? target : null);
    }

    function bindWelcomeTourEvents() {
      if (typeof document === "undefined") return;
      const tourBtn = document.getElementById("tour-btn");
      if (tourBtn && typeof tourBtn.addEventListener === "function") {
        tourBtn.addEventListener("click", () => {
          if (typeof closeMoreMenu === "function") {
            closeMoreMenu();
          }
          if (welcomeTourOpen) {
            closeWelcomeTour(true);
          } else {
            startWelcomeTour(0);
          }
        });
      }
      const startBtn = document.getElementById("welcome-tour-start");
      if (startBtn && typeof startBtn.addEventListener === "function") {
        startBtn.addEventListener("click", () => {
          startWelcomeTour(0);
        });
      }
      const dismissBtn = document.getElementById("welcome-tour-dismiss");
      if (dismissBtn && typeof dismissBtn.addEventListener === "function") {
        dismissBtn.addEventListener("click", () => {
          dismissWelcomeTourBanner();
        });
      }
      const prevBtn = document.getElementById("tour-prev");
      if (prevBtn && typeof prevBtn.addEventListener === "function") {
        prevBtn.addEventListener("click", () => {
          stepWelcomeTour(-1, false);
        });
      }
      const nextBtn = document.getElementById("tour-next");
      if (nextBtn && typeof nextBtn.addEventListener === "function") {
        nextBtn.addEventListener("click", () => {
          stepWelcomeTour(1, true);
        });
      }
      const closeBtn = document.getElementById("tour-close");
      if (closeBtn && typeof closeBtn.addEventListener === "function") {
        closeBtn.addEventListener("click", () => {
          closeWelcomeTour(true);
        });
      }
      renderWelcomeTourBanner();
    }
