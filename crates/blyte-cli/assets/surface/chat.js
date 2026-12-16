    function isShellModeValue(value) {
      return typeof value === "string" && value.startsWith("!");
    }

    function isQuietShellModeValue(value) {
      return typeof value === "string" && value.startsWith("!!");
    }

    function parseShellCommand(value) {
      if (!isShellModeValue(value)) return "";
      return value.slice(isQuietShellModeValue(value) ? 2 : 1).trim();
    }

    let shellInFlight = false;
    let shellRequestSeq = 0;
    let pendingShellCardEl = null;
    let pendingShellTimer = null;
    const queuedShellCards = [];
    const cancelledQueuedSeqs = new Set();
    const cancelQueuedInFlight = new Set();
    const queuedEditableItemsBySeq = new Map();
    const EVENTS_TAIL_LIMIT = 120;
    const EVENTS_BEFORE_LIMIT = 120;
    let hasMoreEarlierEvents = false;
    let oldestEventSeq = null;
    let loadingEarlierEvents = false;
    const answeredApprovalIds = new Map();
    let lastPendingApprovalBarSig = "";

    function validateBeforeEvents(data) {
      if (!isPlainObject(data)) return "/api/session/events: response must be a JSON object";
      if (!Array.isArray(data.entries)) return "/api/session/events: missing entries array";
      if (typeof data.has_more !== "boolean") {
        return "/api/session/events: missing or invalid field has_more";
      }
      if (
        hasOwn(data, "oldest_seq") &&
        data.oldest_seq !== null &&
        data.oldest_seq !== undefined &&
        (typeof data.oldest_seq !== "number" || !Number.isFinite(data.oldest_seq))
      ) {
        return "/api/session/events: invalid field oldest_seq";
      }
      return null;
    }

    function findLoadEarlierButton(threadEl) {
      if (threadEl && typeof threadEl.querySelector === "function") {
        const found = threadEl.querySelector("#load-earlier-btn");
        if (found) return found;
      }
      if (threadEl && Array.isArray(threadEl.children)) {
        const found = threadEl.children.find(c => c && c.id === "load-earlier-btn");
        if (found) return found;
      }
      if (typeof document !== "undefined" && typeof document.getElementById === "function") {
        return document.getElementById("load-earlier-btn");
      }
      return null;
    }

    function renderLoadEarlierButton() {
      if (typeof document === "undefined") return;
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return;
      let btn = findLoadEarlierButton(threadEl);
      if (!hasMoreEarlierEvents) {
        if (btn) {
          btn.hidden = true;
          btn.disabled = false;
          btn.textContent = "Load earlier messages";
        }
        return;
      }
      if (!btn && typeof document.createElement === "function") {
        btn = document.createElement("button");
        btn.type = "button";
        btn.id = "load-earlier-btn";
        btn.className = "load-earlier-btn";
        if (typeof btn.setAttribute === "function") {
          btn.setAttribute("id", "load-earlier-btn");
        }
        if (typeof btn.addEventListener === "function") {
          btn.addEventListener("click", (e) => {
            if (e && typeof e.stopPropagation === "function") {
              e.stopPropagation();
            }
            loadEarlierMessages();
          });
        }
        const firstChild = threadEl.firstElementChild || (threadEl.children && threadEl.children.length > 0 ? threadEl.children[0] : null);
        if (firstChild && typeof threadEl.insertBefore === "function") {
          threadEl.insertBefore(btn, firstChild);
        } else if (typeof threadEl.appendChild === "function") {
          threadEl.appendChild(btn);
        }
      }
      if (!btn) return;
      btn.hidden = false;
      btn.disabled = loadingEarlierEvents;
      btn.textContent = loadingEarlierEvents ? "Loading earlier messages\u2026" : "Load earlier messages";
      const firstChild = threadEl.firstElementChild || (threadEl.children && threadEl.children.length > 0 ? threadEl.children[0] : null);
      if (firstChild && firstChild !== btn && typeof threadEl.insertBefore === "function") {
        threadEl.insertBefore(btn, firstChild);
      }
    }

    async function loadEarlierMessages() {
      if (loadingEarlierEvents || !hasMoreEarlierEvents || oldestEventSeq === null || pollingStopped) {
        return;
      }
      if (typeof fetch !== "function") return;
      const reqGen = surfaceSwitchGeneration;
      const threadEl = typeof document !== "undefined" ? document.getElementById("conversation-thread") : null;
      loadingEarlierEvents = true;
      renderLoadEarlierButton();
      const url =
        "/api/session/events?before=" +
        encodeURIComponent(String(oldestEventSeq)) +
        "&limit=" +
        encodeURIComponent(String(EVENTS_BEFORE_LIMIT));
      try {
        const res = await fetchWithRetry(url);
        if (reqGen !== surfaceSwitchGeneration || !res || res.status === 403 || pollingStopped) {
          return;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/session/events");
          if (reqGen !== surfaceSwitchGeneration) return;
          appendConversationError(errMsg);
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return;
          appendConversationError("/api/session/events returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (reqGen !== surfaceSwitchGeneration) return;
        const validationErr = validateBeforeEvents(data);
        if (validationErr) {
          appendConversationError(validationErr);
          return;
        }
        const prevScrollHeight = threadEl && typeof threadEl.scrollHeight === "number" ? threadEl.scrollHeight : 0;
        const prevScrollTop = threadEl && typeof threadEl.scrollTop === "number" ? threadEl.scrollTop : 0;

        hasMoreEarlierEvents = Boolean(data.has_more);
        if (typeof data.oldest_seq === "number" && Number.isFinite(data.oldest_seq)) {
          oldestEventSeq = data.oldest_seq;
        } else if (data.entries.length > 0 && isPlainObject(data.entries[0]) && typeof data.entries[0].seq === "number") {
          oldestEventSeq = data.entries[0].seq;
        } else if (!hasMoreEarlierEvents) {
          oldestEventSeq = null;
        }

        applyLogEntries(data.entries, { isReplay: true, prepend: true });
        loadingEarlierEvents = false;
        renderLoadEarlierButton();

        if (threadEl && typeof threadEl.scrollHeight === "number" && typeof threadEl.scrollTop === "number") {
          const delta = threadEl.scrollHeight - prevScrollHeight;
          if (delta > 0) {
            threadEl.scrollTop = prevScrollTop + delta;
          }
          updateChatJumpLatestFromScroll(threadEl);
        }
      } catch (err) {
        if (!pollingStopped && reqGen === surfaceSwitchGeneration) {
          appendConversationError("Failed to fetch /api/session/events: " + (err && err.message ? err.message : String(err)));
        }
      } finally {
        if (reqGen === surfaceSwitchGeneration && loadingEarlierEvents) {
          loadingEarlierEvents = false;
          renderLoadEarlierButton();
        }
      }
    }

    function authHeaders(extra) {
      const headers = Object.assign({}, extra || {});
      if (surfaceToken) {
        headers[TOKEN_HEADER] = surfaceToken;
      }
      return headers;
    }

    function isQueuedCancelledEntry(entry) {
      if (!isPlainObject(entry)) return false;
      if (entry.kind === "queued_cancelled") return true;
      if (isPlainObject(entry.body) && entry.body.kind === "queued_cancelled") return true;
      return false;
    }

    function extractQueuedCancelledTargetSeq(entry) {
      if (!isQueuedCancelledEntry(entry)) return null;
      if (typeof entry.target_seq === "number" && Number.isFinite(entry.target_seq)) {
        return entry.target_seq;
      }
      if (isPlainObject(entry.body)) {
        if (typeof entry.body.target_seq === "number" && Number.isFinite(entry.body.target_seq)) {
          return entry.body.target_seq;
        }
        if (typeof entry.body.seq === "number" && Number.isFinite(entry.body.seq)) {
          return entry.body.seq;
        }
      }
      return null;
    }

    function escapeHtmlAttrValue(str) {
      return escapeHtml(str).replace(/\r/g, "&#13;").replace(/\n/g, "&#10;");
    }

    function renderQueuedCancelButtonHtml(seq) {
      if (typeof seq !== "number" || !Number.isFinite(seq)) return "";
      return '<button type="button" class="queued-cancel-btn" data-cancel-seq="' + escapeHtml(String(seq)) + '" title="Cancel queued item">Cancel</button>';
    }

    function renderQueuedEditButtonHtml(seq, kind, text, quiet) {
      if (typeof seq !== "number" || !Number.isFinite(seq)) return "";
      const normalizedKind = kind === "shell" ? "shell" : "message";
      const normalizedText = typeof text === "string" ? text : "";
      const isQuiet = normalizedKind === "shell" && Boolean(quiet);
      queuedEditableItemsBySeq.set(seq, {
        gen: surfaceSwitchGeneration,
        kind: normalizedKind,
        text: normalizedText,
        quiet: isQuiet,
      });
      const quietAttr = normalizedKind === "shell"
        ? ' data-edit-queued-quiet="' + (isQuiet ? "1" : "0") + '"'
        : "";
      return (
        '<button type="button" class="queued-edit-btn"' +
        ' data-edit-queued-seq="' + escapeHtml(String(seq)) + '"' +
        ' data-edit-queued-kind="' + escapeHtml(normalizedKind) + '"' +
        quietAttr +
        ' data-edit-queued-text="' + escapeHtmlAttrValue(normalizedText) + '"' +
        ' title="Edit queued item">Edit</button>'
      );
    }

    function removeNodeSafe(node) {
      if (!node) return;
      if (typeof node.remove === "function") {
        node.remove();
      } else if (node.parentNode && typeof node.parentNode.removeChild === "function") {
        node.parentNode.removeChild(node);
      }
    }

    function findQueuedCardBySeq(threadEl, seq) {
      if (typeof seq !== "number" || !Number.isFinite(seq)) return null;
      const seqStr = String(seq);
      if (threadEl && typeof threadEl.querySelector === "function") {
        const found = threadEl.querySelector('[data-seq="' + seqStr + '"]');
        if (found) return found;
      }
      const shellRec = queuedShellCards.find(item => item && item.seq === seq);
      if (shellRec && shellRec.el) return shellRec.el;
      return null;
    }

    function clearQueuedControlsOnCard(cardEl) {
      if (!cardEl) return;
      if (typeof cardEl.querySelectorAll === "function") {
        for (const el of cardEl.querySelectorAll(".msg-queued-badge, .shell-exit-queued, .queued-edit-btn, .queued-cancel-btn, .queued-cancel-error")) {
          removeNodeSafe(el);
        }
      } else if (typeof cardEl.querySelector === "function") {
        removeNodeSafe(cardEl.querySelector(".msg-queued-badge"));
        removeNodeSafe(cardEl.querySelector(".shell-exit-queued"));
        removeNodeSafe(cardEl.querySelector(".queued-edit-btn"));
        removeNodeSafe(cardEl.querySelector(".queued-cancel-btn"));
        removeNodeSafe(cardEl.querySelector(".queued-cancel-error"));
      }
      if (cardEl.classList && typeof cardEl.classList.remove === "function") {
        cardEl.classList.remove("shell-queued");
      }
      if (typeof cardEl.removeAttribute === "function") {
        cardEl.removeAttribute("data-shell-queued");
      }
    }

    function setQueuedCancelError(cardEl, btnEl, msg) {
      let errEl = cardEl && typeof cardEl.querySelector === "function"
        ? cardEl.querySelector(".queued-cancel-error")
        : null;
      if (!msg) {
        if (errEl) {
          errEl.textContent = "";
          errEl.hidden = true;
        }
        return;
      }
      if (!errEl && typeof document !== "undefined" && typeof document.createElement === "function") {
        errEl = document.createElement("span");
        errEl.className = "queued-cancel-error";
        if (typeof errEl.setAttribute === "function") {
          errEl.setAttribute("role", "alert");
        }
        const host =
          (btnEl && btnEl.parentNode && typeof btnEl.parentNode.appendChild === "function" ? btnEl.parentNode : null) ||
          (cardEl && typeof cardEl.querySelector === "function"
            ? (cardEl.querySelector(".shell-meta") || cardEl.querySelector(".msg-meta") || cardEl.querySelector(".harness-head"))
            : null) ||
          cardEl;
        if (host && typeof host.appendChild === "function") {
          host.appendChild(errEl);
        }
      }
      if (errEl) {
        errEl.textContent = msg;
        errEl.hidden = false;
      }
    }

    function markQueuedCardCancelled(threadEl, seq, fallbackCardEl) {
      const cardEl = fallbackCardEl || findQueuedCardBySeq(threadEl, seq);
      if (!cardEl) return;
      const isShell = Boolean(
        (cardEl.classList && typeof cardEl.classList.contains === "function" && cardEl.classList.contains("entry-shell")) ||
        (typeof cardEl.className === "string" && cardEl.className.includes("entry-shell")) ||
        (typeof cardEl.hasAttribute === "function" && cardEl.hasAttribute("data-shell-command"))
      );
      if (cardEl.classList) {
        if (typeof cardEl.classList.add === "function") {
          cardEl.classList.add("entry-queued-cancelled");
          if (isShell) cardEl.classList.add("shell-cancelled");
        }
        if (typeof cardEl.classList.remove === "function") {
          cardEl.classList.remove("shell-queued");
        }
      }
      if (typeof cardEl.removeAttribute === "function") {
        cardEl.removeAttribute("data-shell-queued");
      }
      if (typeof cardEl.setAttribute === "function") {
        cardEl.setAttribute("data-queued-cancelled", "1");
      }
      if (typeof cardEl.querySelectorAll === "function") {
        for (const el of cardEl.querySelectorAll(".queued-edit-btn, .queued-cancel-btn, .queued-cancel-error")) {
          removeNodeSafe(el);
        }
      } else if (typeof cardEl.querySelector === "function") {
        removeNodeSafe(cardEl.querySelector(".queued-edit-btn"));
        removeNodeSafe(cardEl.querySelector(".queued-cancel-btn"));
        removeNodeSafe(cardEl.querySelector(".queued-cancel-error"));
      }
      const existingCancelled = typeof cardEl.querySelector === "function"
        ? (cardEl.querySelector(".msg-cancelled-badge") || cardEl.querySelector(".shell-exit-cancelled"))
        : null;
      if (existingCancelled) {
        if (typeof cardEl.querySelector === "function") {
          removeNodeSafe(cardEl.querySelector(".msg-queued-badge"));
          removeNodeSafe(cardEl.querySelector(".shell-exit-queued"));
        }
        return;
      }
      const queuedBadge = typeof cardEl.querySelector === "function"
        ? (cardEl.querySelector(isShell ? ".shell-exit-queued" : ".msg-queued-badge") ||
            cardEl.querySelector(".msg-queued-badge") ||
            cardEl.querySelector(".shell-exit-queued"))
        : null;
      if (queuedBadge) {
        if (isShell) {
          queuedBadge.className = "shell-exit-pill shell-exit-cancelled";
          if (queuedBadge.classList) {
            if (typeof queuedBadge.classList.remove === "function") queuedBadge.classList.remove("shell-exit-queued");
            if (typeof queuedBadge.classList.add === "function") queuedBadge.classList.add("shell-exit-cancelled");
          }
        } else {
          queuedBadge.className = "msg-cancelled-badge";
          if (queuedBadge.classList) {
            if (typeof queuedBadge.classList.remove === "function") queuedBadge.classList.remove("msg-queued-badge");
            if (typeof queuedBadge.classList.add === "function") queuedBadge.classList.add("msg-cancelled-badge");
          }
        }
        queuedBadge.textContent = "cancelled";
        return;
      }
      if (typeof document !== "undefined" && typeof document.createElement === "function") {
        const badge = document.createElement("span");
        badge.className = isShell ? "shell-exit-pill shell-exit-cancelled" : "msg-cancelled-badge";
        badge.textContent = "cancelled";
        const host = typeof cardEl.querySelector === "function"
          ? (cardEl.querySelector(isShell ? ".shell-meta" : ".msg-meta") || cardEl.querySelector(".harness-head") || cardEl)
          : cardEl;
        if (host && typeof host.appendChild === "function") {
          host.appendChild(badge);
        }
      }
    }

    function removeSeqFromQueuedTracking(seq) {
      if (typeof seq !== "number" || !Number.isFinite(seq)) return;
      queuedEditableItemsBySeq.delete(seq);
      const seqIdx = queuedUserSeqs.indexOf(seq);
      if (seqIdx !== -1) {
        queuedUserSeqs.splice(seqIdx, 1);
      }
      const replyIdx = queuedReplies.findIndex(r => r && r.userSeq === seq);
      if (replyIdx !== -1) {
        queuedReplies.splice(replyIdx, 1);
      }
      const shellIdx = queuedShellCards.findIndex(item => item && item.seq === seq);
      if (shellIdx !== -1) {
        queuedShellCards.splice(shellIdx, 1);
      }
    }

    function readButtonAttr(btnEl, attrName, datasetKey) {
      if (!btnEl) return null;
      if (btnEl.dataset && datasetKey && btnEl.dataset[datasetKey] !== undefined) {
        return String(btnEl.dataset[datasetKey]);
      }
      if (typeof btnEl.getAttribute === "function") {
        const attr = btnEl.getAttribute(attrName);
        if (attr !== null && attr !== undefined) return String(attr);
      }
      return null;
    }

    function extractQueuedEditPayload(btnEl, seq, cardEl) {
      const stored = queuedEditableItemsBySeq.get(seq);
      const validStored = stored && stored.gen === surfaceSwitchGeneration ? stored : null;
      const rawKind = readButtonAttr(btnEl, "data-edit-queued-kind", "editQueuedKind");
      const kind = rawKind === "shell" || rawKind === "message"
        ? rawKind
        : (validStored ? validStored.kind : "message");
      const rawQuiet = readButtonAttr(btnEl, "data-edit-queued-quiet", "editQueuedQuiet");
      const quiet = kind === "shell"
        ? (rawQuiet !== null ? (rawQuiet === "1" || rawQuiet === "true") : Boolean(validStored && validStored.quiet))
        : false;
      const rawText = readButtonAttr(btnEl, "data-edit-queued-text", "editQueuedText");
      let text;
      if (rawText !== null) {
        text = rawText;
      } else if (validStored && typeof validStored.text === "string") {
        text = validStored.text;
      } else if (kind === "shell" && cardEl && typeof cardEl.getAttribute === "function") {
        const shellCommand = cardEl.getAttribute("data-shell-command");
        if (typeof shellCommand !== "string" || shellCommand.trim().length === 0) {
          throw new Error("queued shell card is missing data-shell-command");
        }
        text = shellCommand;
      } else {
        text = "";
      }
      return { kind, text, quiet };
    }

    function formatQueuedEditComposerText(payload) {
      if (!payload) return "";
      if (payload.kind === "shell") {
        if (typeof payload.text !== "string" || payload.text.trim().length === 0) {
          throw new Error("queued shell edit payload is missing payload.text");
        }
        const cmd = payload.text.trim();
        return (payload.quiet ? "!! " : "! ") + cmd;
      }
      return typeof payload.text === "string" ? payload.text : "";
    }

    function populateComposerFromQueuedEdit(textToInsert) {
      if (typeof document === "undefined") return;
      if (typeof mode !== "undefined" && mode !== "design" && typeof switchMode === "function") {
        switchMode("design");
      }
      const input = document.getElementById("conversation-input");
      if (!input) return;
      const existing = typeof input.value === "string" ? input.value : "";
      let nextValue;
      if (existing.trim().length === 0) {
        nextValue = textToInsert;
      } else if (!textToInsert) {
        nextValue = existing;
      } else {
        nextValue = existing.replace(/\s+$/, "") + "\n\n" + textToInsert;
      }
      input.value = nextValue;
      if (typeof resetComposerHistoryNavigation === "function") {
        resetComposerHistoryNavigation(false);
      }
      if (typeof setComposerError === "function") {
        setComposerError("");
      }
      if (typeof resizeComposer === "function") {
        resizeComposer();
      }
      if (typeof updateComposerMode === "function") {
        updateComposerMode();
      }
      if (typeof input.focus === "function") {
        input.focus();
      }
      if (typeof setComposerSelection === "function") {
        setComposerSelection(input, input.value.length);
      }
    }

    function findQueuedActionButtons(cardEl, triggerBtnEl) {
      const cancelBtn =
        (cardEl && typeof cardEl.querySelector === "function" ? cardEl.querySelector(".queued-cancel-btn") : null) ||
        (triggerBtnEl && triggerBtnEl.classList && typeof triggerBtnEl.classList.contains === "function" && triggerBtnEl.classList.contains("queued-cancel-btn")
          ? triggerBtnEl
          : null);
      const editBtn =
        (cardEl && typeof cardEl.querySelector === "function" ? cardEl.querySelector(".queued-edit-btn") : null) ||
        (triggerBtnEl && triggerBtnEl.classList && typeof triggerBtnEl.classList.contains === "function" && triggerBtnEl.classList.contains("queued-edit-btn")
          ? triggerBtnEl
          : null);
      return { cancelBtn, editBtn };
    }

    function setQueuedActionButtonsBusy(buttons, actionKind) {
      if (!buttons) return;
      if (buttons.cancelBtn) {
        buttons.cancelBtn.disabled = true;
        if (actionKind === "cancel") {
          buttons.cancelBtn.textContent = "Cancelling\u2026";
        }
      }
      if (buttons.editBtn) {
        buttons.editBtn.disabled = true;
        if (actionKind === "edit") {
          buttons.editBtn.textContent = "Editing\u2026";
        }
      }
    }

    function restoreQueuedActionButtons(buttons) {
      if (!buttons) return;
      if (buttons.cancelBtn) {
        buttons.cancelBtn.disabled = false;
        buttons.cancelBtn.textContent = "Cancel";
      }
      if (buttons.editBtn) {
        buttons.editBtn.disabled = false;
        buttons.editBtn.textContent = "Edit";
      }
    }

    async function performQueuedItemCancel(seq, btnEl, actionKind) {
      if (typeof seq !== "number" || !Number.isFinite(seq)) return false;
      if (cancelQueuedInFlight.has(seq)) return false;
      const isEdit = actionKind === "edit";
      const failPrefix = isEdit ? "Edit failed" : "Cancel failed";
      const unavailableMsg = isEdit ? "Edit unavailable" : "Cancel unavailable";
      const threadEl = typeof document !== "undefined" ? document.getElementById("conversation-thread") : null;
      const cardEl =
        (btnEl && typeof btnEl.closest === "function" ? btnEl.closest(".entry") : null) ||
        findQueuedCardBySeq(threadEl, seq);
      const buttons = findQueuedActionButtons(cardEl, btnEl);
      const editPayload = isEdit ? extractQueuedEditPayload(buttons.editBtn || btnEl, seq, cardEl) : null;
      if (!surfaceToken) {
        setQueuedCancelError(cardEl, btnEl, MISSING_TOKEN_MSG);
        return false;
      }
      if (typeof fetch !== "function") {
        setQueuedCancelError(cardEl, btnEl, unavailableMsg);
        return false;
      }
      cancelQueuedInFlight.add(seq);
      setQueuedCancelError(cardEl, btnEl, "");
      setQueuedActionButtonsBusy(buttons, isEdit ? "edit" : "cancel");
      const reqGen = surfaceSwitchGeneration;
      const route = "/api/session/queue/" + encodeURIComponent(String(seq)) + "/cancel";
      try {
        const res = await authFetch(route, {
          method: "POST",
        });
        if (reqGen !== surfaceSwitchGeneration) return false;
        if (!res) {
          restoreQueuedActionButtons(buttons);
          setQueuedCancelError(cardEl, btnEl, failPrefix);
          return false;
        }
        if (res.status === 200 || res.ok) {
          cancelledQueuedSeqs.add(seq);
          markQueuedCardCancelled(threadEl, seq, cardEl);
          removeSeqFromQueuedTracking(seq);
          let data = null;
          if (typeof res.json === "function") {
            try {
              data = await res.json();
            } catch (_) {
              data = null;
            }
          }
          if (reqGen !== surfaceSwitchGeneration) return false;
          if (sessionState && isPlainObject(data) && typeof data.queued === "number" && Number.isFinite(data.queued)) {
            sessionState.queued = data.queued;
          }
          if (typeof updateWorkingState === "function") {
            updateWorkingState();
          }
          if (typeof refreshSessionState === "function" && !pollingStopped) {
            refreshSessionState();
          }
          if (isEdit) {
            populateComposerFromQueuedEdit(formatQueuedEditComposerText(editPayload));
          }
          return true;
        }
        if (res.status === 409) {
          removeSeqFromQueuedTracking(seq);
          clearQueuedControlsOnCard(cardEl);
          if (typeof updateWorkingState === "function") {
            updateWorkingState();
          }
          if (typeof refreshSessionState === "function" && !pollingStopped) {
            refreshSessionState();
          }
          return false;
        }
        if (res.status === 403 && typeof clearSurfaceToken === "function") {
          clearSurfaceToken();
        }
        const errMsg = await parseErrorPayload(res, route);
        restoreQueuedActionButtons(buttons);
        setQueuedCancelError(cardEl, btnEl, errMsg);
        return false;
      } catch (err) {
        restoreQueuedActionButtons(buttons);
        setQueuedCancelError(cardEl, btnEl, failPrefix + ": " + (err && err.message ? err.message : String(err)));
        return false;
      } finally {
        cancelQueuedInFlight.delete(seq);
      }
    }

    async function cancelQueuedItem(seq, btnEl) {
      return performQueuedItemCancel(seq, btnEl, "cancel");
    }

    async function editQueuedItem(seq, btnEl) {
      return performQueuedItemCancel(seq, btnEl, "edit");
    }

    function handleQueuedCancelClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const cancelBtn = e.target.closest("[data-cancel-seq]");
      if (!cancelBtn) return false;
      if (typeof e.preventDefault === "function") e.preventDefault();
      if (typeof e.stopPropagation === "function") e.stopPropagation();
      if (cancelBtn.disabled) return true;
      const rawSeq = readButtonAttr(cancelBtn, "data-cancel-seq", "cancelSeq");
      const seq = Number(rawSeq);
      if (!Number.isFinite(seq)) return true;
      cancelQueuedItem(seq, cancelBtn);
      return true;
    }

    function handleQueuedEditClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const editBtn = e.target.closest("[data-edit-queued-seq]");
      if (!editBtn) return false;
      if (typeof e.preventDefault === "function") e.preventDefault();
      if (typeof e.stopPropagation === "function") e.stopPropagation();
      if (editBtn.disabled) return true;
      const rawSeq = readButtonAttr(editBtn, "data-edit-queued-seq", "editQueuedSeq");
      const seq = Number(rawSeq);
      if (!Number.isFinite(seq)) return true;
      editQueuedItem(seq, editBtn);
      return true;
    }

    function renderQueuedShellCardHtml(command, quiet, seq, opts) {
      const hasSeq = typeof seq === "number" && Number.isFinite(seq);
      const isCancelled = (opts && typeof opts.cancelled === "boolean")
        ? opts.cancelled
        : (hasSeq && cancelledQueuedSeqs.has(seq));
      const stillQueued = isCancelled
        ? false
        : ((opts && typeof opts.stillQueued === "boolean") ? opts.stillQueued : true);
      const seqAttr = hasSeq ? ' data-seq="' + escapeHtml(String(seq)) + '"' : "";
      const quietPill = quiet
        ? '<span class="shell-exit-pill shell-exit-quiet">quiet</span>'
        : "";
      let statusControls = "";
      if (isCancelled) {
        statusControls = '<span class="shell-exit-pill shell-exit-cancelled">cancelled</span>';
      } else if (stillQueued) {
        statusControls =
          '<span class="shell-exit-pill shell-exit-queued">queued</span>' +
          renderQueuedCancelButtonHtml(seq) +
          renderQueuedEditButtonHtml(seq, "shell", command, Boolean(quiet));
      }
      const cardClass = isCancelled
        ? "entry entry-shell shell-cancelled entry-queued-cancelled"
        : (stillQueued ? "entry entry-shell shell-queued" : "entry entry-shell");
      const queuedAttr = stillQueued ? ' data-shell-queued="1"' : "";
      const cancelledAttr = isCancelled ? ' data-queued-cancelled="1"' : "";
      return (
        '<div class="' + cardClass + '"' + seqAttr + queuedAttr + cancelledAttr + ' data-shell-command="' + escapeHtml(command) + '">' +
          '<div class="shell-header">' +
            '<span class="shell-cmd">' + escapeHtml(command) + '</span>' +
            '<span class="shell-meta">' +
              quietPill +
              statusControls +
            '</span>' +
          '</div>' +
        '</div>'
      );
    }
    const SHELL_INDICATOR_DEFAULT_BADGE = "$ shell";
    const SHELL_INDICATOR_QUIET_BADGE = "Shell (quiet)";
    const SHELL_INDICATOR_DEFAULT_NOTE = "Runs in the repository root and triggers a model response when finished";
    const SHELL_INDICATOR_QUIET_NOTE = "Runs in the repository root without triggering a model response";
    const SHELL_INDICATOR_BUSY_NOTE = "Will queue to run after the current turn finishes (Ctrl+Enter to interrupt)";
    const SHELL_INDICATOR_BUSY_QUIET_NOTE = "Will queue to run quietly after the current turn finishes (Ctrl+Enter to interrupt)";
    const SHELL_OUTPUT_COLLAPSE_THRESHOLD = 15;
    const SHELL_OUTPUT_TAIL_LINES = 10;
    const shellOutputsByKey = new Map();
    let nextShellOutputFallbackId = 0;

    function splitShellOutputLines(output) {
      if (typeof output !== "string" || output.length === 0) {
        return { lines: [], totalLines: 0 };
      }
      const normalized = output.replace(/\r\n?/g, "\n");
      const trimmed = normalized.endsWith("\n") ? normalized.slice(0, -1) : normalized;
      const lines = trimmed.length > 0 ? trimmed.split("\n") : [];
      return { lines, totalLines: lines.length };
    }

    function getShellOutputKeyFromElements(outEl, btnEl) {
      if (btnEl && btnEl.dataset && btnEl.dataset.shellOutputKey) {
        return btnEl.dataset.shellOutputKey;
      }
      if (btnEl && typeof btnEl.getAttribute === "function") {
        const attr = btnEl.getAttribute("data-shell-output-key");
        if (attr) return attr;
      }
      if (outEl && outEl.dataset && outEl.dataset.shellOutputKey) {
        return outEl.dataset.shellOutputKey;
      }
      if (outEl && typeof outEl.getAttribute === "function") {
        const attr = outEl.getAttribute("data-shell-output-key");
        if (attr) return attr;
      }
      return "";
    }

    function removePendingShellCard() {
      if (pendingShellTimer !== null) {
        clearInterval(pendingShellTimer);
        pendingShellTimer = null;
      }
      if (pendingShellCardEl) {
        if (typeof pendingShellCardEl.remove === "function") {
          pendingShellCardEl.remove();
        } else if (pendingShellCardEl.parentNode && typeof pendingShellCardEl.parentNode.removeChild === "function") {
          pendingShellCardEl.parentNode.removeChild(pendingShellCardEl);
        }
        pendingShellCardEl = null;
      }
      if (typeof document !== "undefined") {
        const threadEl = document.getElementById("conversation-thread");
        if (threadEl && typeof threadEl.querySelectorAll === "function") {
          for (const el of threadEl.querySelectorAll('[data-shell-pending="1"]')) {
            if (typeof el.remove === "function") {
              el.remove();
            } else if (el.parentNode && typeof el.parentNode.removeChild === "function") {
              el.parentNode.removeChild(el);
            }
          }
        }
      }
    }

    function insertPendingShellCard(command) {
      removePendingShellCard();
      if (typeof document === "undefined") return null;
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return null;
      if (typeof threadEl.querySelector === "function") {
        const empty = threadEl.querySelector(".thread-empty");
        if (empty && typeof empty.remove === "function") {
          empty.remove();
        }
      }
      const startedAt = Date.now();
      const cardHtml =
        '<div class="entry entry-shell shell-running" data-shell-pending="1">' +
          '<div class="shell-header">' +
            '<span class="shell-cmd">' + escapeHtml(command) + '</span>' +
            '<span class="shell-meta">' +
              '<span class="shell-exit-pill shell-exit-running">running</span>' +
              '<span class="shell-duration" data-shell-elapsed="1">0.0s</span>' +
            '</span>' +
          '</div>' +
        '</div>';
      let cardEl = null;
      if (typeof document.createElement === "function" && typeof threadEl.appendChild === "function") {
        const wrap = document.createElement("div");
        wrap.innerHTML = cardHtml;
        cardEl = wrap.firstElementChild || (Array.isArray(wrap.children) ? wrap.children[0] : null);
        if (cardEl) {
          threadEl.appendChild(cardEl);
        }
      } else if (typeof threadEl.insertAdjacentHTML === "function") {
        threadEl.insertAdjacentHTML("beforeend", cardHtml);
        if (typeof threadEl.querySelector === "function") {
          cardEl = threadEl.querySelector('[data-shell-pending="1"]');
        }
      }
      pendingShellCardEl = cardEl;
      if (typeof threadEl.scrollHeight === "number") {
        threadEl.scrollTop = threadEl.scrollHeight;
      }
      pendingShellTimer = setInterval(() => {
        const elapsedSec = ((Date.now() - startedAt) / 1000).toFixed(1) + "s";
        const target = pendingShellCardEl && typeof pendingShellCardEl.querySelector === "function"
          ? pendingShellCardEl.querySelector('[data-shell-elapsed="1"]')
          : (typeof threadEl.querySelector === "function" ? threadEl.querySelector('[data-shell-elapsed="1"]') : null);
        if (target) {
          target.textContent = elapsedSec;
        }
      }, 200);
      return cardEl;
    }

    function insertQueuedShellCard(command, quiet, seq) {
      if (typeof document === "undefined") return null;
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return null;
      if (typeof threadEl.querySelector === "function") {
        const empty = threadEl.querySelector(".thread-empty");
        if (empty && typeof empty.remove === "function") {
          empty.remove();
        }
      }
      const hasSeq = typeof seq === "number" && Number.isFinite(seq);
      const isCancelled = hasSeq && cancelledQueuedSeqs.has(seq);
      const cardHtml = renderQueuedShellCardHtml(command, quiet, hasSeq ? seq : null, {
        cancelled: isCancelled,
        stillQueued: !isCancelled,
      });
      let cardEl = null;
      if (typeof document.createElement === "function" && typeof threadEl.appendChild === "function") {
        const wrap = document.createElement("div");
        wrap.innerHTML = cardHtml;
        cardEl = wrap.firstElementChild || (Array.isArray(wrap.children) ? wrap.children[0] : null);
        if (cardEl) {
          threadEl.appendChild(cardEl);
        }
      } else if (typeof threadEl.insertAdjacentHTML === "function") {
        threadEl.insertAdjacentHTML("beforeend", cardHtml);
        if (typeof threadEl.querySelectorAll === "function") {
          const all = threadEl.querySelectorAll('[data-shell-queued="1"]');
          cardEl = all.length > 0 ? all[all.length - 1] : null;
        }
      }
      if (cardEl && !isCancelled) {
        queuedShellCards.push({ command, seq: hasSeq ? seq : null, el: cardEl });
      }
      if (typeof threadEl.scrollHeight === "number") {
        threadEl.scrollTop = threadEl.scrollHeight;
      }
      return cardEl;
    }

    function removeQueuedShellCard(command) {
      let idx = -1;
      if (typeof command === "string") {
        idx = queuedShellCards.findIndex(item => item.command === command);
      }
      if (idx === -1 && queuedShellCards.length > 0) {
        idx = 0;
      }
      if (idx !== -1) {
        const [item] = queuedShellCards.splice(idx, 1);
        if (item && item.el) {
          if (typeof item.el.remove === "function") {
            item.el.remove();
          } else if (item.el.parentNode && typeof item.el.parentNode.removeChild === "function") {
            item.el.parentNode.removeChild(item.el);
          }
        }
        return;
      }
      if (typeof document !== "undefined") {
        const threadEl = document.getElementById("conversation-thread");
        if (threadEl && typeof threadEl.querySelector === "function") {
          const el = threadEl.querySelector('[data-shell-queued="1"]');
          if (el) {
            if (typeof el.remove === "function") {
              el.remove();
            } else if (el.parentNode && typeof el.parentNode.removeChild === "function") {
              el.parentNode.removeChild(el);
            }
          }
        }
      }
    }

    function syncShellOutputExpandButtons(rootEl) {
      if (!rootEl || typeof rootEl.querySelectorAll !== "function") return;
      const cards = rootEl.querySelectorAll(".entry-shell");
      for (const card of cards) {
        if (!card || typeof card.querySelector !== "function") continue;
        const pre = card.querySelector(".shell-output");
        const btn = card.querySelector("[data-shell-toggle-output]");
        if (!pre || !btn) continue;
        const outputKey = getShellOutputKeyFromElements(pre, btn);
        if (outputKey && shellOutputsByKey.has(outputKey)) {
          btn.hidden = false;
          continue;
        }
        if (btn.classList && typeof btn.classList.contains === "function" && btn.classList.contains("shell-output-toggle")) {
          btn.hidden = false;
          continue;
        }
        if (typeof pre.clientHeight === "number" && pre.clientHeight > 0 && typeof pre.scrollHeight === "number") {
          const expanded = Boolean(pre.classList && pre.classList.contains("shell-output-expanded"));
          const overflows = pre.scrollHeight > pre.clientHeight + 2;
          btn.hidden = !expanded && !overflows;
        }
      }
    }

    function updateComposerMode() {
      if (typeof document === "undefined") return;
      const input = document.getElementById("conversation-input");
      const form = document.getElementById("conversation-form");
      const indicator = document.getElementById("composer-shell-indicator");
      const sendBtn = document.getElementById("conversation-send");
      const shellMode = Boolean(input && isShellModeValue(input.value));
      const shellQuiet = Boolean(input && isQuietShellModeValue(input.value));
      const shellBusy = shellMode && sessionBusy;
      if (form && form.classList && typeof form.classList.toggle === "function") {
        form.classList.toggle("shell-mode", shellMode);
        form.classList.toggle("shell-quiet", shellQuiet);
      }
      if (indicator) {
        indicator.hidden = !shellMode;
        if (indicator.classList && typeof indicator.classList.toggle === "function") {
          indicator.classList.toggle("shell-busy", shellBusy);
          indicator.classList.toggle("shell-quiet", shellQuiet);
        }
        const badgeEl = typeof indicator.querySelector === "function"
          ? indicator.querySelector(".composer-shell-badge")
          : null;
        if (badgeEl) {
          badgeEl.textContent = shellQuiet ? SHELL_INDICATOR_QUIET_BADGE : SHELL_INDICATOR_DEFAULT_BADGE;
        }
        const noteEl = typeof indicator.querySelector === "function"
          ? indicator.querySelector(".composer-shell-note")
          : null;
        if (noteEl) {
          if (shellBusy && shellQuiet) {
            noteEl.textContent = SHELL_INDICATOR_BUSY_QUIET_NOTE;
          } else if (shellBusy) {
            noteEl.textContent = SHELL_INDICATOR_BUSY_NOTE;
          } else if (shellQuiet) {
            noteEl.textContent = SHELL_INDICATOR_QUIET_NOTE;
          } else {
            noteEl.textContent = SHELL_INDICATOR_DEFAULT_NOTE;
          }
        }
      }
      if (sendBtn) {
        sendBtn.textContent = shellMode ? (shellBusy ? "Queue" : "Run") : (sessionBusy ? "Queue" : "Send");
        sendBtn.disabled = !surfaceToken || uploadsInFlight > 0 || shellInFlight;
      }
      if (shellMode && atFilePopoverOpen) {
        closeAtFilePopover();
      }
      if (shellMode && typeof slashCmdPopoverOpen !== "undefined" && slashCmdPopoverOpen) {
        closeSlashCmdPopover();
      }
    }

    function formatShellDuration(ms) {
      if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) return "0ms";
      if (ms < 1000) return Math.round(ms) + "ms";
      if (ms < 60000) return (ms / 1000).toFixed(1) + "s";
      const mins = Math.floor(ms / 60000);
      const secs = Math.round((ms % 60000) / 1000);
      return mins + "m " + secs + "s";
    }

    let copyIndicatorTimer = null;

    function isEditableNode(node) {
      let cur = node;
      while (cur) {
        const tag = typeof cur.tagName === "string" ? cur.tagName.toUpperCase() : "";
        if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
          return true;
        }
        if (cur.isContentEditable) {
          return true;
        }
        if (cur.id === "conversation-form" || cur.id === "conversation-input") {
          return true;
        }
        if (typeof cur.closest === "function") {
          if (cur.closest("input, textarea, select, [contenteditable], #conversation-form")) {
            return true;
          }
        }
        cur = cur.parentNode || cur.parentElement || null;
      }
      return false;
    }

    function nodeInsideContainer(node, container) {
      if (!node || !container) return false;
      if (node === container) return true;
      if (typeof container.contains === "function") {
        if (container.contains(node)) return true;
      }
      let cur = node.parentNode || node.parentElement || null;
      while (cur) {
        if (cur === container) return true;
        cur = cur.parentNode || cur.parentElement || null;
      }
      return false;
    }

    function showCopyIndicator() {
      const el = document.getElementById("copy-indicator");
      if (!el) return;
      el.textContent = "Copied";
      el.hidden = false;
      if (copyIndicatorTimer !== null) {
        clearTimeout(copyIndicatorTimer);
      }
      copyIndicatorTimer = setTimeout(() => {
        el.hidden = true;
        copyIndicatorTimer = null;
      }, 1400);
    }

    let chatPointerDown = null;

    function handleChatPointerDown(e) {
      if (e && typeof e.clientX === "number" && typeof e.clientY === "number") {
        chatPointerDown = { x: e.clientX, y: e.clientY };
      } else {
        chatPointerDown = null;
      }
    }

    function isInteractiveNode(node) {
      let cur = node;
      while (cur) {
        const tag = typeof cur.tagName === "string" ? cur.tagName.toUpperCase() : "";
        if (
          tag === "A" ||
          tag === "BUTTON" ||
          tag === "SUMMARY" ||
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          tag === "OPTION" ||
          tag === "LABEL"
        ) {
          return true;
        }
        if (typeof cur.getAttribute === "function" && cur.getAttribute("role") === "button") {
          return true;
        }
        if (typeof cur.closest === "function") {
          if (cur.closest('a[href], button, summary, [role="button"], input, textarea, select')) {
            return true;
          }
        }
        cur = cur.parentNode || cur.parentElement || null;
      }
      return false;
    }

    function copyTextToClipboard(text) {
      if (
        typeof navigator === "undefined" ||
        !navigator.clipboard ||
        typeof navigator.clipboard.writeText !== "function"
      ) {
        return Promise.resolve(false);
      }
      try {
        const result = navigator.clipboard.writeText(String(text));
        if (result && typeof result.then === "function") {
          return result.then(() => true).catch(() => false);
        }
        return Promise.resolve(true);
      } catch (_) {
        return Promise.resolve(false);
      }
    }

    function flashButtonLabel(btn, tempLabel, origLabel, ms) {
      if (!btn) return;
      const restore = typeof origLabel === "string" ? origLabel : (btn.dataset && btn.dataset.origLabel ? btn.dataset.origLabel : btn.textContent);
      if (btn.dataset && !btn.dataset.origLabel) {
        btn.dataset.origLabel = restore;
      }
      if (btn._flashTimer !== undefined && btn._flashTimer !== null) {
        clearTimeout(btn._flashTimer);
      }
      btn.textContent = tempLabel;
      btn._flashTimer = setTimeout(() => {
        btn.textContent = restore;
        btn._flashTimer = null;
      }, typeof ms === "number" ? ms : 1500);
    }

    function isQuietRunnableShellCode(rawCode) {
      if (typeof rawCode !== "string") return false;
      const lines = rawCode.replace(/\r\n?/g, "\n").split("\n");
      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        return trimmed.startsWith("!!");
      }
      return false;
    }

    function extractRunnableShellCommand(rawCode) {
      const lines = String(rawCode || "").replace(/\r\n?/g, "\n").split("\n");
      const cleaned = [];
      for (const line of lines) {
        const trimmed = line.trim();
        if (!trimmed) continue;
        cleaned.push(trimmed.replace(/^(?:!!\s*|!\s*|\$\s+)/, ""));
      }
      return cleaned.join("\n").trim();
    }

    function populateComposerShellCommand(cmd, quiet) {
      if (typeof document === "undefined") return;
      const trimmed = String(cmd || "").trim();
      if (!trimmed) return;
      if (mode !== "design" && typeof switchMode === "function") {
        switchMode("design");
      }
      const input = document.getElementById("conversation-input");
      if (!input) return;
      input.value = (quiet ? "!! " : "! ") + trimmed;
      resetComposerHistoryNavigation(false);
      setComposerError("");
      resizeComposer();
      updateComposerMode();
      if (typeof input.focus === "function") {
        input.focus();
      }
      setComposerSelection(input, input.value.length);
    }

    function handleCodeBlockClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const copyBtn = e.target.closest("[data-copy-code]");
      if (copyBtn) {
        const block = typeof copyBtn.closest === "function" ? copyBtn.closest(".code-block") : null;
        const codeEl = block && typeof block.querySelector === "function" ? block.querySelector("pre code") : null;
        const raw = codeEl ? (codeEl.textContent || "") : "";
        copyTextToClipboard(raw).then((ok) => {
          if (ok) {
            flashButtonLabel(copyBtn, "Copied", "Copy", 1500);
          }
        });
        return true;
      }
      const runBtn = e.target.closest("[data-run-code]");
      if (runBtn) {
        const block = typeof runBtn.closest === "function" ? runBtn.closest(".code-block") : null;
        const codeEl = block && typeof block.querySelector === "function" ? block.querySelector("pre code") : null;
        const rawText = codeEl ? codeEl.textContent : "";
        const cmd = extractRunnableShellCommand(rawText);
        if (cmd) {
          populateComposerShellCommand(cmd, isQuietRunnableShellCode(rawText));
        }
        return true;
      }
      return false;
    }

    function handleShellCardClick(e) {
      if (handleQueuedCancelClick(e)) {
        return true;
      }
      if (handleQueuedEditClick(e)) {
        return true;
      }
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const bgBtn = e.target.closest("[data-shell-background]");
      if (bgBtn) {
        if (typeof e.preventDefault === "function") e.preventDefault();
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        if (!bgBtn.disabled) {
          backgroundActiveShell();
        }
        return true;
      }
      const killBtn = e.target.closest("[data-shell-kill]");
      if (killBtn) {
        if (typeof e.preventDefault === "function") e.preventDefault();
        if (typeof e.stopPropagation === "function") e.stopPropagation();
        if (!killBtn.disabled) {
          const jobId =
            (killBtn.dataset && typeof killBtn.dataset.shellKill === "string" && killBtn.dataset.shellKill)
              ? killBtn.dataset.shellKill
              : (typeof killBtn.getAttribute === "function" ? killBtn.getAttribute("data-shell-kill") : "");
          if (jobId) {
            killBackgroundShell(jobId, killBtn);
          }
        }
        return true;
      }
      const copyCmdBtn = e.target.closest("[data-shell-copy-cmd]");
      if (copyCmdBtn) {
        const card = typeof copyCmdBtn.closest === "function" ? copyCmdBtn.closest(".entry-shell") : null;
        const cmdEl = card && typeof card.querySelector === "function" ? card.querySelector(".shell-cmd") : null;
        const cmd = cmdEl ? (cmdEl.textContent || "") : "";
        copyTextToClipboard(cmd).then((ok) => {
          if (ok) {
            flashButtonLabel(copyCmdBtn, "Copied", "Copy cmd", 1500);
          }
        });
        return true;
      }
      const copyOutBtn = e.target.closest("[data-shell-copy-output]");
      if (copyOutBtn) {
        const card = typeof copyOutBtn.closest === "function" ? copyOutBtn.closest(".entry-shell") : null;
        if (!card) {
          throw new Error("shell copy output button is missing .entry-shell card");
        }
        const outEl = typeof card.querySelector === "function" ? card.querySelector(".shell-output") : null;
        if (!outEl) {
          throw new Error("shell card is missing .shell-output element");
        }
        const outputKey = getShellOutputKeyFromElements(outEl, null);
        const stored = outputKey ? shellOutputsByKey.get(outputKey) : null;
        if (outputKey && (!stored || typeof stored.full !== "string" || stored.full.length === 0)) {
          throw new Error("missing stored shell output for key: " + outputKey);
        }
        let out;
        if (stored) {
          out = stored.full;
        } else {
          if (typeof outEl.textContent !== "string" || outEl.textContent.length === 0) {
            throw new Error("shell output element is missing textContent");
          }
          out = outEl.textContent;
        }
        copyTextToClipboard(out).then((ok) => {
          if (ok) {
            flashButtonLabel(copyOutBtn, "Copied", "Copy output", 1500);
          }
        });
        return true;
      }
      const rerunBtn = e.target.closest("[data-shell-rerun]");
      if (rerunBtn) {
        const card = typeof rerunBtn.closest === "function" ? rerunBtn.closest(".entry-shell") : null;
        const cmdEl = card && typeof card.querySelector === "function" ? card.querySelector(".shell-cmd") : null;
        const cmd = cmdEl ? (cmdEl.textContent || "").trim() : "";
        if (cmd) {
          populateComposerShellCommand(cmd);
        }
        return true;
      }
      const toggleBtn = e.target.closest("[data-shell-toggle-output]");
      if (toggleBtn) {
        const card = typeof toggleBtn.closest === "function" ? toggleBtn.closest(".entry-shell") : null;
        const outEl = card && typeof card.querySelector === "function" ? card.querySelector(".shell-output") : null;
        const outputKey = getShellOutputKeyFromElements(outEl, toggleBtn);
        const stored = outputKey ? shellOutputsByKey.get(outputKey) : null;
        if (outEl && outEl.classList && typeof outEl.classList.toggle === "function") {
          const expanded = outEl.classList.toggle("shell-output-expanded");
          if (stored) {
            outEl.classList.toggle("shell-output-collapsed", !expanded);
            outEl.textContent = expanded ? stored.full : stored.tail;
            toggleBtn.textContent = expanded ? "Show less" : "Show all " + String(stored.totalLines) + " lines";
          } else {
            toggleBtn.textContent = expanded ? "Collapse" : "Expand";
          }
          toggleBtn.setAttribute("aria-expanded", expanded ? "true" : "false");
        }
        return true;
      }
      const approvalCmdToggle = e.target.closest("[data-toggle-approval-cmd]");
      if (approvalCmdToggle) {
        const card = typeof approvalCmdToggle.closest === "function" ? approvalCmdToggle.closest(".entry-approval") : null;
        const cmdEl = card && typeof card.querySelector === "function" ? card.querySelector(".approval-command") : null;
        if (cmdEl && cmdEl.classList && typeof cmdEl.classList.toggle === "function") {
          const expanded = cmdEl.classList.toggle("is-expanded");
          const totalLines = approvalCmdToggle.getAttribute("data-approval-lines");
          approvalCmdToggle.textContent = expanded
            ? "Collapse"
            : (totalLines ? "Expand (" + totalLines + " lines)" : "Expand");
          approvalCmdToggle.setAttribute("aria-expanded", expanded ? "true" : "false");
        }
        return true;
      }
      return false;
    }

    function handleInlineCodeDblClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return;
      const targetEl = e.target.closest("code") || e.target.closest("a");
      if (!targetEl) return;
      if (typeof targetEl.closest === "function" && targetEl.closest("pre")) return;
      const sel =
        typeof window !== "undefined" && typeof window.getSelection === "function"
          ? window.getSelection()
          : typeof document !== "undefined" && typeof document.getSelection === "function"
            ? document.getSelection()
            : null;
      if (!sel || typeof document === "undefined" || typeof document.createRange !== "function") return;
      const range = document.createRange();
      range.selectNodeContents(targetEl);
      if (typeof sel.removeAllRanges === "function") sel.removeAllRanges();
      if (typeof sel.addRange === "function") sel.addRange(range);
      const selectedText = String(targetEl.textContent || "").trim();
      if (selectedText) {
        copyTextToClipboard(selectedText);
      }
      if (typeof e.preventDefault === "function") e.preventDefault();
    }

    function handleChatSelectionCopy(e) {
      if (e && typeof e.button === "number" && e.button !== 0) {
        chatPointerDown = null;
        return;
      }
      if (e && e.target && (isEditableNode(e.target) || isInteractiveNode(e.target))) {
        chatPointerDown = null;
        return;
      }
      const down = chatPointerDown;
      chatPointerDown = null;
      if (down && e && typeof e.clientX === "number" && typeof e.clientY === "number") {
        const dist = Math.hypot(e.clientX - down.x, e.clientY - down.y);
        const detail = typeof e.detail === "number" ? e.detail : 1;
        if (dist < 4 && detail < 2) {
          return;
        }
      }
      const thread = document.getElementById("conversation-thread");
      if (!thread) return;
      const sel =
        typeof window !== "undefined" && typeof window.getSelection === "function"
          ? window.getSelection()
          : typeof document !== "undefined" && typeof document.getSelection === "function"
            ? document.getSelection()
            : null;
      if (!sel || sel.isCollapsed) return;
      const text = typeof sel.toString === "function" ? sel.toString() : "";
      if (!text || !text.trim()) return;
      const anchor = sel.anchorNode || null;
      const focus = sel.focusNode || null;
      if (anchor && isEditableNode(anchor)) return;
      if (focus && isEditableNode(focus)) return;
      if (anchor && focus) {
        if (!nodeInsideContainer(anchor, thread) || !nodeInsideContainer(focus, thread)) return;
      } else if (anchor) {
        if (!nodeInsideContainer(anchor, thread)) return;
      } else if (!e || !e.target || !nodeInsideContainer(e.target, thread)) {
        return;
      }
      if (
        typeof navigator === "undefined" ||
        !navigator.clipboard ||
        typeof navigator.clipboard.writeText !== "function"
      ) {
        return;
      }
      const result = navigator.clipboard.writeText(text);
      if (result && typeof result.then === "function") {
        result.then(() => {
          showCopyIndicator();
        }).catch(() => {});
      } else {
        showCopyIndicator();
      }
    }

    let contextPopoverOpen = false;
    let contextPopoverPinned = false;
    let contextResetInFlight = false;
    let contextResetError = "";

    function formatContextTokens(tokens) {
      if (typeof tokens !== "number" || !Number.isFinite(tokens) || tokens < 0) return "0";
      if (tokens >= 1000000) {
        return (tokens / 1000000).toFixed(1) + "M";
      }
      if (tokens >= 1000) {
        return Math.round(tokens / 1000) + "k";
      }
      return String(Math.round(tokens));
    }

    function resolveContextBreakdown() {
      const ctx = sessionState && isPlainObject(sessionState.context) ? sessionState.context : null;
      const modelId = (ctx && typeof ctx.model === "string" && ctx.model)
        ? ctx.model
        : ((lastTurnContext && lastTurnContext.model) || (sessionState && sessionState.model ? sessionState.model : ""));
      const effort = (ctx && hasOwn(ctx, "effort"))
        ? ctx.effort
        : (sessionState && hasOwn(sessionState, "effort") ? sessionState.effort : null);
      const sessionSeq = sessionState && typeof sessionState.last_seq === "number" && Number.isFinite(sessionState.last_seq)
        ? sessionState.last_seq
        : -1;
      const preferLiveTelemetry = liveTelemetry.hasData && telemetryLastSeq > sessionSeq;
      const hasCtxTokens = Boolean(ctx && typeof ctx.input_tokens === "number" && Number.isFinite(ctx.input_tokens));
      const inputTokens = (preferLiveTelemetry && lastTurnContext && typeof lastTurnContext.inputTokens === "number")
        ? lastTurnContext.inputTokens
        : (hasCtxTokens
          ? ctx.input_tokens
          : (lastTurnContext ? lastTurnContext.inputTokens : null));
      const ctxWindow = ctx && typeof ctx.context_window === "number" && Number.isFinite(ctx.context_window) && ctx.context_window > 0
        ? ctx.context_window
        : null;
      const info = ctxWindow !== null
        ? { limit: ctxWindow, reason: null }
        : lookupModelInputTokenLimit(modelId);
      const foldBudget = ctx && typeof ctx.fold_budget === "number" && Number.isFinite(ctx.fold_budget) && ctx.fold_budget > 0
        ? ctx.fold_budget
        : null;
      const messageCount = ctx && typeof ctx.message_count === "number" && Number.isFinite(ctx.message_count)
        ? ctx.message_count
        : null;
      const foldedCount = ctx && typeof ctx.folded_count === "number" && Number.isFinite(ctx.folded_count)
        ? ctx.folded_count
        : null;
      const mcpToolCount = ctx && typeof ctx.mcp_tool_count === "number" && Number.isFinite(ctx.mcp_tool_count)
        ? ctx.mcp_tool_count
        : null;
      const pickNum = (ctxKey, liveVal) => {
        if (preferLiveTelemetry) {
          return typeof liveVal === "number" && Number.isFinite(liveVal) ? liveVal : null;
        }
        if (ctx && typeof ctx[ctxKey] === "number" && Number.isFinite(ctx[ctxKey])) {
          return ctx[ctxKey];
        }
        return liveTelemetry.hasData && typeof liveVal === "number" && Number.isFinite(liveVal) ? liveVal : null;
      };
      const cachedTokens = pickNum("cached_tokens", liveTelemetry.cachedTokens);
      let cacheHitPct = pickNum("cache_hit_pct", liveTelemetry.cacheHitPct);
      if (cacheHitPct === null && cachedTokens !== null && inputTokens !== null && inputTokens > 0) {
        cacheHitPct = Math.min(100, Math.max(0, Math.round((cachedTokens / inputTokens) * 100)));
      }
      const sessionInputTokens = pickNum("session_input_tokens", liveTelemetry.sessionInputTokens);
      const sessionCachedTokens = pickNum("session_cached_tokens", liveTelemetry.sessionCachedTokens);
      let sessionCacheHitPct = pickNum("session_cache_hit_pct", liveTelemetry.sessionCacheHitPct);
      if (sessionCacheHitPct === null && sessionCachedTokens !== null && sessionInputTokens !== null && sessionInputTokens > 0) {
        sessionCacheHitPct = Math.min(100, Math.max(0, Math.round((sessionCachedTokens / sessionInputTokens) * 100)));
      }
      const lastTtftMs = pickNum("last_ttft_ms", liveTelemetry.lastTtftMs);
      const avgTtftMs = pickNum("avg_ttft_ms", liveTelemetry.avgTtftMs);
      const ttftSamples = pickNum("ttft_samples", liveTelemetry.ttftSamples);
      return {
        hasContextObj: Boolean(ctx),
        inputTokens,
        contextWindow: info.limit,
        limitReason: info.reason,
        foldBudget,
        messageCount,
        foldedCount,
        mcpToolCount,
        modelId,
        effort,
        cachedTokens,
        cacheHitPct,
        sessionCacheHitPct,
        sessionInputTokens,
        sessionCachedTokens,
        lastTtftMs,
        avgTtftMs,
        ttftSamples,
      };
    }

    function computeContextRingState() {
      const info = resolveContextBreakdown();
      if (info.inputTokens === null) {
        return {
          state: "empty",
          level: "normal",
          ratio: 0,
          pct: 0,
          dashOffset: CONTEXT_RING_CIRCUMFERENCE,
          label: "Context: no model call yet",
        };
      }
      const tokens = info.inputTokens;
      if (info.contextWindow !== null) {
        const rawRatio = tokens / info.contextWindow;
        const ratio = Math.min(1, Math.max(0, rawRatio));
        const pct = Math.round(rawRatio * 100);
        let level = "normal";
        if (rawRatio >= 0.9) {
          level = "danger";
        } else if (rawRatio >= 0.7) {
          level = "warning";
        }
        return {
          state: "known",
          level,
          ratio,
          pct,
          dashOffset: CONTEXT_RING_CIRCUMFERENCE * (1 - ratio),
          label: "Context: " + formatShortTokens(tokens) + " of " + formatShortTokens(info.contextWindow) + " tokens (" + pct + "%), last model call",
        };
      }
      const suffix = info.limitReason
        ? "limit unknown: " + info.limitReason
        : "limit unknown for " + (info.modelId || "unknown model");
      return {
        state: "unknown",
        level: "normal",
        ratio: 0,
        pct: null,
        dashOffset: CONTEXT_RING_CIRCUMFERENCE,
        label: "Context: " + formatShortTokens(tokens) + " tokens (" + suffix + ")",
      };
    }

    function renderContextRing() {
      if (typeof document === "undefined") return;
      const el = document.getElementById("context-ring");
      if (!el) return;
      const ring = computeContextRingState();
      el.setAttribute("data-state", ring.state);
      el.setAttribute("data-level", ring.level);
      el.setAttribute("aria-label", ring.label);
      el.setAttribute("title", ring.label);
      const fillEl = typeof el.querySelector === "function" ? el.querySelector(".context-ring-fill") : null;
      if (fillEl) {
        fillEl.setAttribute("stroke-dasharray", CONTEXT_RING_CIRCUMFERENCE.toFixed(3));
        fillEl.setAttribute("stroke-dashoffset", ring.dashOffset.toFixed(3));
      }
      renderContextPopover();
    }

    function renderContextPopover() {
      if (typeof document === "undefined") return;
      const popover = document.getElementById("context-popover");
      const ringBtn = document.getElementById("context-ring");
      if (ringBtn) {
        ringBtn.setAttribute("aria-expanded", contextPopoverOpen ? "true" : "false");
      }
      if (!popover) return;
      popover.hidden = !contextPopoverOpen;

      const info = resolveContextBreakdown();
      const ring = computeContextRingState();

      const pctEl = document.getElementById("context-popover-pct");
      if (pctEl) {
        pctEl.textContent = ring.state === "known"
          ? String(ring.pct) + "%"
          : (ring.state === "empty" ? "0%" : "—");
      }

      const rowsEl = document.getElementById("context-popover-rows");
      if (rowsEl) {
        const rows = [];
        let tokensText;
        if (info.inputTokens === null) {
          tokensText = "No model call yet";
        } else if (info.contextWindow !== null) {
          tokensText = formatContextTokens(info.inputTokens) + " / " + formatContextTokens(info.contextWindow) + " (" + ring.pct + "%)";
        } else {
          tokensText = formatContextTokens(info.inputTokens) + " tokens";
        }
        rows.push({ key: "tokens", label: "Active tokens", value: tokensText });
        if (info.foldBudget !== null) {
          rows.push({ key: "fold_budget", label: "Fold budget", value: formatContextTokens(info.foldBudget) });
        }
        if (info.messageCount !== null || info.foldedCount !== null) {
          const activeCount = info.messageCount !== null ? info.messageCount : 0;
          const folded = info.foldedCount !== null ? info.foldedCount : 0;
          const msgText = folded > 0
            ? String(activeCount) + " active · " + String(folded) + " folded"
            : String(activeCount) + " active";
          rows.push({ key: "messages", label: "Messages", value: msgText });
        }
        if (info.mcpToolCount !== null) {
          rows.push({ key: "mcp_tools", label: "MCP tools", value: String(info.mcpToolCount) });
        }
        let promptCacheText = "—";
        if (info.cacheHitPct !== null && info.cachedTokens !== null && info.inputTokens !== null && info.inputTokens > 0) {
          promptCacheText = Math.round(info.cacheHitPct) + "% cached (" +
            formatContextTokens(info.cachedTokens) + " / " + formatContextTokens(info.inputTokens) + ")";
          if (info.sessionCacheHitPct !== null) {
            promptCacheText += " · " + Math.round(info.sessionCacheHitPct) + "% session";
          }
        } else if (info.sessionCacheHitPct !== null) {
          promptCacheText = Math.round(info.sessionCacheHitPct) + "% session";
        }
        rows.push({ key: "prompt_cache", label: "Prompt cache", value: promptCacheText });

        let ttftText = "—";
        const lastTtftStr = formatTtftSec(info.lastTtftMs);
        const avgTtftStr = formatTtftSec(info.avgTtftMs);
        if (lastTtftStr !== null) {
          ttftText = lastTtftStr + " last" + (avgTtftStr !== null ? " · " + avgTtftStr + " avg" : "");
        } else if (avgTtftStr !== null) {
          ttftText = avgTtftStr + " avg";
        }
        rows.push({ key: "ttft", label: "TTFT latency", value: ttftText });

        rows.push({ key: "model", label: "Model", value: info.modelId || "—" });
        rows.push({ key: "effort", label: "Thinking effort", value: info.effort ? String(info.effort) : "default" });

        rowsEl.innerHTML = rows.map(row =>
          '<div class="context-popover-row" data-context-field="' + escapeHtml(row.key) + '">' +
            '<span class="context-popover-label">' + escapeHtml(row.label) + '</span>' +
            '<span class="context-popover-val" title="' + escapeHtml(row.value) + '">' + escapeHtml(row.value) + '</span>' +
          '</div>'
        ).join("");
      }

      const errEl = document.getElementById("context-reset-error");
      if (errEl) {
        errEl.textContent = contextResetError;
        errEl.hidden = !contextResetError;
      }

      const busyNoteEl = document.getElementById("context-reset-busy-note");
      if (busyNoteEl) {
        busyNoteEl.hidden = !sessionBusy;
      }

      const resetBtn = document.getElementById("context-reset-btn");
      if (resetBtn) {
        resetBtn.disabled = !surfaceToken || sessionBusy || contextResetInFlight;
        resetBtn.textContent = contextResetInFlight ? "Resetting..." : "Reset context";
        if (sessionBusy) {
          resetBtn.setAttribute("title", "Busy — wait or stop turn");
        } else if (!surfaceToken) {
          resetBtn.setAttribute("title", MISSING_TOKEN_MSG);
        } else {
          resetBtn.setAttribute("title", "Clear model context while keeping chat scrollback");
        }
      }
    }

    function openContextPopover(pinned) {
      contextPopoverOpen = true;
      if (pinned) contextPopoverPinned = true;
      renderContextPopover();
    }

    function closeContextPopover() {
      contextPopoverOpen = false;
      contextPopoverPinned = false;
      renderContextPopover();
    }

    async function resetSessionContext() {
      if (contextResetInFlight || sessionBusy) return;
      if (!surfaceToken) {
        contextResetError = MISSING_TOKEN_MSG;
        renderContextPopover();
        return;
      }
      contextResetInFlight = true;
      contextResetError = "";
      renderContextPopover();
      try {
        const res = await fetchWithRetry("/api/session/clear", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({})
        });
        if (!res.ok) {
          contextResetError = await parseErrorPayload(res, "/api/session/clear");
          return;
        }
        lastTurnContext = null;
        resetLiveTelemetry();
        if (sessionState && isPlainObject(sessionState.context)) {
          sessionState.context.input_tokens = 0;
          sessionState.context.message_count = 0;
          sessionState.context.folded_count = 0;
          zeroSessionContextTelemetry();
        }
        try {
          const data = await res.json();
          if (isPlainObject(data) && !validateSession(data, "/api/session/clear")) {
            applySessionState(data, true);
          } else {
            await refreshSessionState();
          }
        } catch (_) {
          await refreshSessionState();
        }
        renderContextRing();
        mergePersistedShellHistoryIntoComposer();
      } catch (err) {
        contextResetError = "Failed to reset context: " + (err && err.message ? err.message : String(err));
      } finally {
        contextResetInFlight = false;
        renderContextPopover();
      }
    }

    function isOptionalNonNegativeNumber(entry, field) {
      if (!hasOwn(entry, field) || entry[field] === null || entry[field] === undefined) return true;
      return typeof entry[field] === "number" && Number.isFinite(entry[field]) && entry[field] >= 0;
    }

    function isValidTurnEntry(entry) {
      if (typeof entry.n !== "number" || !Number.isFinite(entry.n)) return false;
      if (typeof entry.text !== "string") return false;
      if (typeof entry.input_tokens !== "number" || !Number.isFinite(entry.input_tokens)) return false;
      if (typeof entry.output_tokens !== "number" || !Number.isFinite(entry.output_tokens)) return false;
      if (!hasOwn(entry, "cost_usd") || (entry.cost_usd !== null && (typeof entry.cost_usd !== "number" || !Number.isFinite(entry.cost_usd)))) return false;
      for (const f of ["cached_tokens", "thinking_tokens", "first_event_ms", "first_output_ms", "total_ms", "retries", "retry_wait_ms"]) {
        if (!isOptionalNonNegativeNumber(entry, f)) return false;
      }
      return true;
    }

    function parseEntryTimestamp(ts) {
      if (typeof ts === "number") {
        if (!Number.isFinite(ts) || ts <= 0) return null;
        const ms = ts >= 1e12 ? ts : ts * 1000;
        const d = new Date(ms);
        return Number.isNaN(d.getTime()) ? null : d;
      }
      if (typeof ts === "string") {
        const trimmed = ts.trim();
        if (!trimmed) return null;
        if (/^\d+(?:\.\d+)?$/.test(trimmed)) {
          const num = Number(trimmed);
          if (!Number.isFinite(num) || num <= 0) return null;
          const ms = num >= 1e12 ? num : num * 1000;
          const d = new Date(ms);
          return Number.isNaN(d.getTime()) ? null : d;
        }
        const d = new Date(trimmed);
        return Number.isNaN(d.getTime()) ? null : d;
      }
      return null;
    }

    function formatLocalTimeHHMM(ts) {
      const d = parseEntryTimestamp(ts);
      if (!d) return "";
      const hh = String(d.getHours()).padStart(2, "0");
      const mm = String(d.getMinutes()).padStart(2, "0");
      return hh + ":" + mm;
    }

    function formatIdleFooter(entry) {
      const costStr = entry.cost_usd === null ? "cost not known" : "USD " + entry.cost_usd.toFixed(2);
      const parts = [];
      const timeStr = hasOwn(entry, "ts") ? formatLocalTimeHHMM(entry.ts) : "";
      if (timeStr) {
        parts.push(timeStr);
      }
      parts.push(entry.turns + " turns");
      parts.push(costStr);
      const hasSeconds = hasOwn(entry, "seconds") && entry.seconds !== null && entry.seconds !== undefined;
      if (hasSeconds) {
        let timing = entry.seconds.toFixed(1) + " s";
        const hasFirstOutput = hasOwn(entry, "first_output_seconds") && entry.first_output_seconds !== null && entry.first_output_seconds !== undefined;
        if (hasFirstOutput) {
          timing += " (first output " + entry.first_output_seconds.toFixed(1) + " s)";
        }
        parts.push(timing);
      }
      return parts.join(" · ");
    }

    function formatTurnFooter(entry) {
      let line = "conversation model · turn " + String(entry.n);
      const hasTotalMs = hasOwn(entry, "total_ms") && typeof entry.total_ms === "number" && Number.isFinite(entry.total_ms);
      if (!hasTotalMs) {
        return line;
      }
      let timingPart = formatDurationSec(entry.total_ms);
      if (hasOwn(entry, "first_output_ms") && typeof entry.first_output_ms === "number" && Number.isFinite(entry.first_output_ms)) {
        timingPart += " (first output " + formatDurationSec(entry.first_output_ms) + ")";
      }
      line += " · " + timingPart;
      if (hasOwn(entry, "retries") && typeof entry.retries === "number" && entry.retries > 0) {
        line += " · " + entry.retries + (entry.retries === 1 ? " retry" : " retries");
      }
      const totalIn = entry.input_tokens;
      const hasCached = hasOwn(entry, "cached_tokens") && typeof entry.cached_tokens === "number" && Number.isFinite(entry.cached_tokens);
      if (totalIn > 0 || (hasCached && entry.cached_tokens > 0)) {
        let tokPart = formatShortTokens(totalIn) + " in";
        if (hasCached && entry.cached_tokens > 0) {
          tokPart += ", " + formatShortTokens(entry.cached_tokens) + " cached";
        }
        line += " · " + tokPart;
      }
      return line;
    }

    function renderTurnActivityLabel(entry) {
      return '<div class="entry activity-turn-label msg-meta" data-seq="' + escapeHtml(String(entry.seq)) + '">' +
        escapeHtml(formatTurnFooter(entry)) +
        '</div>';
    }

    function renderTurn(entry) {
      if (typeof entry.n !== "number" || !Number.isFinite(entry.n)) {
        return renderEntryError(entry.seq, "turn entry missing or invalid field n");
      }
      if (typeof entry.text !== "string") {
        return renderEntryError(entry.seq, "turn entry missing or invalid field text");
      }
      if (typeof entry.input_tokens !== "number" || !Number.isFinite(entry.input_tokens)) {
        return renderEntryError(entry.seq, "turn entry missing or invalid field input_tokens");
      }
      if (typeof entry.output_tokens !== "number" || !Number.isFinite(entry.output_tokens)) {
        return renderEntryError(entry.seq, "turn entry missing or invalid field output_tokens");
      }
      if (!hasOwn(entry, "cost_usd") || (entry.cost_usd !== null && (typeof entry.cost_usd !== "number" || !Number.isFinite(entry.cost_usd)))) {
        return renderEntryError(entry.seq, "turn entry missing or invalid field cost_usd");
      }
      return '<div class="entry msg-line assistant" data-seq="' + escapeHtml(String(entry.seq)) + '">' +
        '<div class="turn-body report-body">' + renderReportMarkdown(entry.text) + '</div>' +
        '</div>';
    }

    function formatBlyteArg(arg) {
      if (arg.length === 0 || /[\s\x22\x27]/.test(arg)) {
        return JSON.stringify(arg);
      }
      return arg;
    }

    function parseBlyteToolInput(input) {
      let obj = null;
      if (isPlainObject(input)) {
        obj = input;
      } else if (typeof input === "string") {
        const trimmed = input.trim();
        if (trimmed.startsWith("{")) {
          try {
            const parsed = JSON.parse(trimmed);
            if (isPlainObject(parsed)) obj = parsed;
          } catch (_) {
            obj = null;
          }
        }
      }
      if (!obj || !Array.isArray(obj.args) || !obj.args.every(a => typeof a === "string")) {
        return null;
      }
      return {
        args: obj.args,
        background: obj.background === true,
      };
    }

    function formatBlyteCommand(parsed) {
      const parts = ["blyte"].concat(parsed.args.map(formatBlyteArg));
      const cmd = parts.join(" ");
      return parsed.background ? cmd + " (background)" : cmd;
    }

    function isBlyteWaitCall(name, input) {
      if (name !== "blyte") return false;
      const parsed = parseBlyteToolInput(input);
      if (parsed) {
        return parsed.args.length > 0 && parsed.args[0] === "wait";
      }
      if (typeof input === "string") {
        return /^blyte\s+wait(?:\s|$)/.test(input.trim());
      }
      return false;
    }

    function resolveToolStatus(name, input, finish) {
      const trimmed = finish.summary.trim();
      const isWait = isBlyteWaitCall(name, input);
      if (isWait && ((finish.is_error && /^exit 2(?:\s|$)/.test(trimmed)) || (!finish.is_error && trimmed === "still waiting"))) {
        return { className: "tool-waiting", label: "still waiting" };
      }
      return {
        className: finish.is_error ? "tool-error" : "tool-done",
        label: finish.summary,
      };
    }

    function formatToolInput(input, name) {
      if (name === "blyte") {
        const parsed = parseBlyteToolInput(input);
        if (parsed) return formatBlyteCommand(parsed);
      }
      if (typeof input === "string") return input;
      return JSON.stringify(input, null, 2);
    }

    function buildUserMessageLookup(attachments, pastes) {
      const pastesByN = new Map();
      for (const p of pastes) {
        pastesByN.set(p.n, p);
      }
      const imagesByN = new Map();
      const filesByName = new Map();
      const attachmentsById = new Map();
      let imgIdx = 0;
      for (const att of attachments) {
        attachmentsById.set(att.id, att);
        if (att.image) {
          imgIdx += 1;
          imagesByN.set(imgIdx, att);
        } else {
          if (!filesByName.has(att.name)) filesByName.set(att.name, []);
          filesByName.get(att.name).push(att);
        }
      }
      return { attachments, pastes, pastesByN, imagesByN, filesByName, attachmentsById };
    }

    function renderUserMessageBody(seq, text, lookup) {
      const seqAttr = escapeHtml(String(seq));
      const usedFileCounts = new Map();
      const renderedAttachmentIds = new Set();
      let out = "";
      let plainBuf = "";
      const flushPlain = () => {
        if (plainBuf.length > 0) {
          out += linkifyPlainText(plainBuf);
          plainBuf = "";
        }
      };
      let pos = 0;
      while (pos < text.length) {
        const bracket = text.indexOf("[", pos);
        if (bracket === -1) {
          plainBuf += text.slice(pos);
          break;
        }
        if (bracket > pos) {
          plainBuf += text.slice(pos, bracket);
        }
        const rest = text.slice(bracket);
        const pasteMatch = /^\[Pasted text #(\d+) \+(\d+) lines\]/.exec(rest);
        if (pasteMatch) {
          const n = Number(pasteMatch[1]);
          if (lookup.pastesByN.has(n)) {
            flushPlain();
            out += '<button type="button" class="msg-marker-btn msg-marker-paste" data-msg-seq="' + seqAttr +
              '" data-marker-kind="paste" data-paste-n="' + escapeHtml(String(n)) +
              '" aria-expanded="false">' + escapeHtml(pasteMatch[0]) + '</button>';
            pos = bracket + pasteMatch[0].length;
            continue;
          }
        }
        const imgMatch = /^\[Image #(\d+)\]/.exec(rest);
        if (imgMatch) {
          const n = Number(imgMatch[1]);
          const att = lookup.imagesByN.get(n);
          if (att) {
            renderedAttachmentIds.add(att.id);
            flushPlain();
            out += '<button type="button" class="msg-marker-btn msg-marker-image" data-msg-seq="' + seqAttr +
              '" data-marker-kind="image" data-attachment-id="' + escapeHtml(att.id) +
              '" data-image-n="' + escapeHtml(String(n)) +
              '" aria-expanded="false">' + escapeHtml(imgMatch[0]) + '</button>';
            pos = bracket + imgMatch[0].length;
            continue;
          }
        }
        const fileMatch = /^\[File ([^\]]+)\]/.exec(rest);
        if (fileMatch) {
          const name = fileMatch[1];
          const list = lookup.filesByName.get(name);
          if (list && list.length > 0) {
            const idx = usedFileCounts.get(name) || 0;
            const att = list[Math.min(idx, list.length - 1)];
            usedFileCounts.set(name, idx + 1);
            renderedAttachmentIds.add(att.id);
            flushPlain();
            out += '<button type="button" class="msg-marker-btn msg-marker-file" data-msg-seq="' + seqAttr +
              '" data-marker-kind="file" data-attachment-id="' + escapeHtml(att.id) +
              '" aria-expanded="false">' + escapeHtml(fileMatch[0]) + '</button>';
            pos = bracket + fileMatch[0].length;
            continue;
          }
        }
        plainBuf += "[";
        pos = bracket + 1;
      }
      flushPlain();

      let extraMarkers = "";
      let imgIdx = 0;
      for (const att of lookup.attachments) {
        if (att.image) imgIdx += 1;
        if (renderedAttachmentIds.has(att.id)) continue;
        if (att.image) {
          extraMarkers += '<button type="button" class="msg-marker-btn msg-marker-image" data-msg-seq="' + seqAttr +
            '" data-marker-kind="image" data-attachment-id="' + escapeHtml(att.id) +
            '" data-image-n="' + escapeHtml(String(imgIdx)) +
            '" aria-expanded="false">' + escapeHtml(imageMarker(imgIdx)) + '</button>';
        } else {
          extraMarkers += '<button type="button" class="msg-marker-btn msg-marker-file" data-msg-seq="' + seqAttr +
            '" data-marker-kind="file" data-attachment-id="' + escapeHtml(att.id) +
            '" aria-expanded="false">' + escapeHtml(fileMarker(att.name)) + '</button>';
        }
      }
      const extraHtml = extraMarkers ? '<div>' + extraMarkers + '</div>' : "";
      return '<div>' + out + '</div>' + extraHtml + '<div class="msg-attachment-preview" hidden></div>';
    }

    const LEGACY_HARNESS_PATTERNS = [
      { re: /^Request .+ is combined on branch /, kind: "combine_ok" },
      { re: /^Combine failed for request /, kind: "combine_failed" },
      { re: /^Run .+ passed its check but review flagged it:/, kind: "review_flagged" },
      { re: /^Run .+ did not pass:/, kind: "run_failed" },
      { re: /^Research run .+ finished:/, kind: "research_done" },
    ];

    function detectLegacyHarnessKind(text) {
      if (typeof text !== "string" || !text) return null;
      for (const item of LEGACY_HARNESS_PATTERNS) {
        if (item.re.test(text)) {
          return item.kind;
        }
      }
      return null;
    }

    function isHarnessUserMessageEntry(entry) {
      if (!isPlainObject(entry) || entry.kind !== "user_message") return false;
      if (entry.source === "harness") return true;
      if (isPlainObject(entry.body) && entry.body.origin === "harness") return true;
      if (entry.source === undefined || entry.source === null) {
        return detectLegacyHarnessKind(entry.text) !== null;
      }
      return false;
    }

    function isReviewActionUserMessageEntry(entry) {
      if (!isPlainObject(entry) || entry.kind !== "user_message") return false;
      return entry.source === "review_action";
    }

    function harnessAccentClass(eventKind) {
      switch (eventKind) {
        case "combine_ok":
        case "land_ok":
        case "bash_ok":
          return "harness-pass";
        case "review_flagged":
        case "land_declined":
          return "harness-warn";
        case "combine_failed":
        case "land_failed":
        case "run_failed":
        case "bash_failed":
          return "harness-fail";
        case "research_done":
          return "harness-research";
        default:
          return "";
      }
    }

    function harnessSummaryText(text, eventKind) {
      const firstLine = String(text || "")
        .split(/\r?\n/)
        .map(l => l.trim())
        .find(Boolean) || "";
      if (eventKind === "combine_ok") {
        const sentence = firstLine.match(/^(Request .+? is combined on branch [^\s.]+\.?)/);
        if (sentence) return sentence[1];
      }
      if (firstLine.length > 180) {
        return firstLine.slice(0, 177) + "...";
      }
      return firstLine;
    }

    function extractFlaggedRunId(text, eventKind) {
      if (typeof text !== "string" || !text) return null;
      const flaggedMatch = /\bRun\s+([A-Za-z0-9_.-]+)\s+passed its check but review flagged it\b/.exec(text);
      if (flaggedMatch && flaggedMatch[1]) {
        return flaggedMatch[1];
      }
      if (eventKind === "review_flagged") {
        const fallback = /\bRun\s+([A-Za-z0-9_.-]+)\b/.exec(text);
        if (fallback && fallback[1]) {
          return fallback[1];
        }
      }
      return null;
    }

    function extractGithubPullRequests(text) {
      if (typeof text !== "string" || !text) return [];
      const matches = [];
      const seen = new Set();
      const re = /https:\/\/github\.com\/[^\s<>\x22\x60)]+\/pull\/(\d+)(?:[^\s<>\x22\x60)]*)/gi;
      let m;
      while ((m = re.exec(text)) !== null) {
        const url = trimTrailingUrlPunctuation(m[0]);
        if (!isSafeLinkUrl(url) || seen.has(url)) continue;
        seen.add(url);
        matches.push({ url, number: m[1] });
      }
      return matches;
    }

    function renderNoticeActionsHtml(text, eventKind) {
      const chips = [];
      const flaggedRunId = extractFlaggedRunId(text, eventKind);
      if (flaggedRunId) {
        const idAttr = escapeHtml(flaggedRunId);
        chips.push(
          '<button type="button" class="notice-chip" data-notice-action="review" data-notice-run-id="' + idAttr + '">Review</button>'
        );
        chips.push(
          '<button type="button" class="notice-chip notice-chip-accept" data-notice-action="accept" data-notice-run-id="' + idAttr + '">Accept</button>'
        );
      }
      const prs = extractGithubPullRequests(text);
      for (const pr of prs) {
        chips.push(
          '<a class="notice-chip notice-chip-link" href="' + escapeHtml(pr.url) + '" target="_blank" rel="noopener noreferrer" data-notice-pr="' + escapeHtml(pr.number) + '">Open PR #' + escapeHtml(pr.number) + '</a>'
        );
      }
      if (chips.length === 0) return "";
      return '<div class="notice-actions">' + chips.join("") + '</div>';
    }

    function findRunByIdOrKey(runId) {
      if (typeof runId !== "string" || !runId) return null;
      if (typeof findRunByKey === "function") {
        const byKey = findRunByKey(runId);
        if (byKey) return byKey;
      }
      const runs = liveRuns && Array.isArray(liveRuns.runs) ? liveRuns.runs : [];
      return runs.find(r => r && (r.id === runId || r.key === runId)) || null;
    }

    function highlightReviewCardForRun(runKey, runId) {
      if (typeof document === "undefined") return;
      const queueEl = document.getElementById("queue");
      if (!queueEl) return;
      if (typeof queueEl.querySelectorAll === "function") {
        for (const prev of queueEl.querySelectorAll(".review-card-highlight")) {
          if (prev && prev.classList && typeof prev.classList.remove === "function") {
            prev.classList.remove("review-card-highlight");
          }
        }
      }
      if (typeof queueEl.querySelector !== "function") return;
      const candidates = [runKey, runId].filter(v => typeof v === "string" && v.length > 0);
      let target = null;
      for (const key of candidates) {
        const esc = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(key) : key;
        target = queueEl.querySelector('[data-run-key="' + esc + '"]') ||
          queueEl.querySelector('[data-toggle-details="' + esc + '"]');
        if (target) break;
      }
      if (!target) return;
      const card = typeof target.closest === "function"
        ? (target.closest(".exception-card, .clean-row, .research-card") || target)
        : target;
      if (card && card.classList && typeof card.classList.add === "function") {
        card.classList.add("review-card-highlight");
      }
      if (card && typeof card.scrollIntoView === "function") {
        card.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      if (typeof target.focus === "function") {
        target.focus();
      }
    }

    async function handleNoticeAcceptClick(btn, runId) {
      if (!btn || btn.disabled || (btn.dataset && btn.dataset.noticeDone === "1")) return;
      btn.disabled = true;
      btn.textContent = "Accepting\u2026";
      if (btn.classList) {
        btn.classList.remove("is-error");
        btn.classList.add("is-loading");
      }
      let ok = false;
      try {
        const run = findRunByIdOrKey(runId);
        if (run && typeof postDecision === "function") {
          ok = Boolean(await postDecision(run.key, "accept", "", true));
        } else if (surfaceToken && typeof fetchWithRetry === "function") {
          const res = await fetchWithRetry("/api/runs/" + encodeURIComponent(runId) + "/decision", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ action: "accept", note: "" }),
          });
          ok = Boolean(res && res.ok);
          if (ok && typeof fetchRuns === "function") {
            fetchRuns();
          }
        }
      } catch (_) {
        ok = false;
      }
      if (btn.classList) {
        btn.classList.remove("is-loading");
      }
      if (ok) {
        if (btn.dataset) btn.dataset.noticeDone = "1";
        if (btn.classList) btn.classList.add("is-done");
        btn.disabled = true;
        btn.textContent = "Accepted";
      } else {
        if (btn.classList) btn.classList.add("is-error");
        btn.disabled = false;
        btn.textContent = "Accept";
      }
    }

    function handleNoticeActionClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const chipBtn = e.target.closest("[data-notice-action]");
      if (!chipBtn) return false;
      const action = chipBtn.dataset ? chipBtn.dataset.noticeAction : chipBtn.getAttribute("data-notice-action");
      const runId = chipBtn.dataset ? chipBtn.dataset.noticeRunId : chipBtn.getAttribute("data-notice-run-id");
      if (!runId) return true;
      if (action === "review") {
        const run = findRunByIdOrKey(runId);
        const runKey = run ? run.key : runId;
        const groupName = run
          ? (typeof runGroup === "function" ? runGroup(run) : (run.group || null))
          : null;
        if (typeof expandInspectorPane === "function") {
          expandInspectorPane();
        }
        if (typeof setNarrowPane === "function") {
          setNarrowPane("chat");
        }
        if (typeof openRunInReview === "function") {
          openRunInReview(runKey, groupName);
        } else if (typeof switchMode === "function") {
          switchMode("review", groupName);
        }
        highlightReviewCardForRun(runKey, runId);
        return true;
      }
      if (action === "accept") {
        handleNoticeAcceptClick(chipBtn, runId);
        return true;
      }
      return false;
    }

    function renderHarnessEntry(seqAttr, entry, queuedBadge, cancelledClass, cancelledAttr) {
      const eventKind = typeof entry.event_kind === "string" && entry.event_kind.length > 0
        ? entry.event_kind
        : (detectLegacyHarnessKind(entry.text) || "");
      const accent = harnessAccentClass(eventKind);
      const cls = (accent ? "entry entry-harness " + accent : "entry entry-harness") + (cancelledClass || "");
      const kindAttr = eventKind ? ' data-event-kind="' + escapeHtml(eventKind) + '"' : "";
      const summary = harnessSummaryText(entry.text, eventKind);
      const actionsHtml = renderNoticeActionsHtml(entry.text, eventKind);
      return (
        '<div class="' + cls + '" data-seq="' + seqAttr + '"' + (cancelledAttr || "") + kindAttr + '>' +
          '<div class="harness-head">' +
            '<span class="harness-badge">blyte</span>' +
            '<span class="harness-summary">' + escapeHtml(summary) + '</span>' +
            queuedBadge +
          '</div>' +
          actionsHtml +
          '<details class="harness-details">' +
            '<summary>Details</summary>' +
            '<pre class="harness-raw">' + escapeHtml(entry.text) + '</pre>' +
          '</details>' +
        '</div>'
      );
    }

    function formatReviewActionPillText(entry) {
      const firstLine = String(entry.text || "")
        .split(/\r?\n/)
        .map(l => l.trim())
        .find(Boolean) || "";
      const kind = typeof entry.event_kind === "string" ? entry.event_kind : "";
      if (kind === "send_back") {
        return firstLine ? "you · sent back — " + firstLine : "you · sent back";
      }
      if (kind === "redo") {
        return firstLine ? "you · redid — " + firstLine : "you · redid";
      }
      return firstLine ? "you · " + firstLine : "you · " + (kind || "review action");
    }

    function renderReviewActionEntry(seqAttr, entry, queuedBadge, cancelledClass, cancelledAttr) {
      const pill = formatReviewActionPillText(entry);
      return (
        '<div class="entry entry-review-action' + (cancelledClass || "") + '" data-seq="' + seqAttr + '"' + (cancelledAttr || "") + '>' +
          '<span class="review-action-text">' + escapeHtml(pill) + '</span>' +
          queuedBadge +
        '</div>'
      );
    }

    function isNeutralRestartNotice(message) {
      if (typeof message !== "string") return false;
      return (
        message === "blyte restarted: the model remembers the conversation above" ||
        message === "blyte restarted on a different kind of model: the model has a summary of the conversation above"
      );
    }

    function renderErrorEntryInnerHtml(message, count) {
      const badgeHtml = count > 1
        ? ' <span class="entry-error-count" title="Repeated ' + String(count) + ' times">\u00d7' + String(count) + '</span>'
        : "";
      return escapeHtml(message) + badgeHtml;
    }

    function readErrorNodeMessage(node) {
      if (!node) return null;
      if (node.dataset && typeof node.dataset.errorMessage === "string") {
        return node.dataset.errorMessage;
      }
      if (typeof node.getAttribute === "function") {
        const attr = node.getAttribute("data-error-message");
        if (typeof attr === "string") return attr;
      }
      return null;
    }

    function readErrorNodeCount(node) {
      if (!node) return NaN;
      const raw = node.dataset && node.dataset.errorCount !== undefined
        ? node.dataset.errorCount
        : (typeof node.getAttribute === "function" ? node.getAttribute("data-error-count") : null);
      return Number.parseInt(raw, 10);
    }

    function findLastNonEphemeralEntryNode(threadEl) {
      if (!threadEl) return null;
      let prev = threadEl.lastElementChild || null;
      while (prev && (prev.id === "streaming-draft-card" || prev.id === "streaming-shell-card" || isEphemeralStreamNode(prev))) {
        prev = prev.previousElementSibling || null;
      }
      return prev;
    }

    function findPrecedingEntryNode(threadEl, seq) {
      if (!threadEl || !threadEl.children || typeof seq !== "number" || !Number.isFinite(seq)) {
        return null;
      }
      const children = threadEl.children;
      for (let i = children.length - 1; i >= 0; i--) {
        const child = children[i];
        if (isEphemeralStreamNode(child)) continue;
        const rawSeq = typeof child.getAttribute === "function"
          ? child.getAttribute("data-seq")
          : (child && child.dataset ? child.dataset.seq : null);
        const existingSeq = rawSeq !== null && rawSeq !== undefined && rawSeq !== "" ? Number(rawSeq) : NaN;
        if (Number.isFinite(existingSeq) && existingSeq <= seq) {
          return child;
        }
      }
      return null;
    }

    function collapseIntoErrorNode(targetNode, message, seq, deltaCount) {
      if (!targetNode || readErrorNodeMessage(targetNode) !== message) {
        return false;
      }
      const curCount = readErrorNodeCount(targetNode);
      if (!Number.isInteger(curCount) || curCount < 1) {
        return false;
      }
      const nextCount = curCount + deltaCount;
      if (targetNode.dataset) {
        targetNode.dataset.errorCount = String(nextCount);
      }
      if (typeof targetNode.setAttribute === "function") {
        targetNode.setAttribute("data-error-count", String(nextCount));
      }
      if (typeof seq === "number" && Number.isFinite(seq)) {
        const existingRaw = targetNode.dataset && targetNode.dataset.seq !== undefined
          ? targetNode.dataset.seq
          : (typeof targetNode.getAttribute === "function" ? targetNode.getAttribute("data-seq") : null);
        const existingSeq = existingRaw !== null && existingRaw !== undefined && existingRaw !== "" ? Number(existingRaw) : NaN;
        if (!Number.isFinite(existingSeq) || seq > existingSeq) {
          if (targetNode.dataset) {
            targetNode.dataset.seq = String(seq);
          }
          if (typeof targetNode.setAttribute === "function") {
            targetNode.setAttribute("data-seq", String(seq));
          }
        }
      }
      targetNode.innerHTML = renderErrorEntryInnerHtml(message, nextCount);
      return true;
    }

    const APPROVAL_COMMAND_COLLAPSE_LINES = 8;
    const APPROVAL_COMMAND_COLLAPSE_CHARS = 600;

    function renderApprovalCommandBlock(rawText) {
      const text = typeof rawText === "string" ? rawText : "";
      const lineCount = text ? text.split("\n").length : 0;
      const showToggle = lineCount > APPROVAL_COMMAND_COLLAPSE_LINES || text.length > APPROVAL_COMMAND_COLLAPSE_CHARS;
      const toggleHtml = showToggle
        ? '<button type="button" class="approval-command-toggle" data-toggle-approval-cmd="1" data-approval-lines="' + String(lineCount) + '" aria-expanded="false">Expand (' + String(lineCount) + ' lines)</button>'
        : "";
      return '<pre class="approval-command">' + escapeHtml(text) + '</pre>' + toggleHtml;
    }

    function renderEntry(entry, opts) {
      if (!isPlainObject(entry)) {
        return renderEntryError("", "invalid entry: expected object");
      }
      if (isQueuedCancelledEntry(entry)) {
        return "";
      }
      if (typeof entry.seq !== "number" || !Number.isFinite(entry.seq)) {
        return renderEntryError("", "entry missing or invalid field seq");
      }
      if (typeof entry.kind !== "string") {
        return renderEntryError(entry.seq, "entry missing or invalid field kind");
      }
      if (entry.kind !== "idle" && (!hasOwn(entry, "ts") || !isTimestamp(entry.ts))) {
        return renderEntryError(entry.seq, "entry missing or invalid field ts");
      }
      const seqAttr = escapeHtml(String(entry.seq));
      switch (entry.kind) {
        case "user_message": {
          if (typeof entry.text !== "string") {
            return renderEntryError(entry.seq, "user_message entry missing or invalid field text");
          }
          if (!Array.isArray(entry.reports) || !entry.reports.every(r => typeof r === "string")) {
            return renderEntryError(entry.seq, "user_message entry missing or invalid field reports");
          }
          if (typeof entry.queued !== "boolean") {
            return renderEntryError(entry.seq, "user_message entry missing or invalid field queued");
          }
          if (!isValidOptionalAttachments(entry)) {
            return renderEntryError(entry.seq, "user_message entry has invalid field attachments");
          }
          if (!isValidOptionalPastes(entry)) {
            return renderEntryError(entry.seq, "user_message entry has invalid field pastes");
          }
          const isCancelled = (opts && typeof opts.cancelled === "boolean")
            ? opts.cancelled
            : cancelledQueuedSeqs.has(entry.seq);
          const stillQueued = isCancelled
            ? false
            : ((opts && typeof opts.stillQueued === "boolean") ? opts.stillQueued : entry.queued);
          const queuedBadge = isCancelled
            ? '<span class="msg-cancelled-badge">cancelled</span>'
            : (stillQueued
                ? '<span class="msg-queued-badge">queued</span>' +
                  renderQueuedCancelButtonHtml(entry.seq) +
                  renderQueuedEditButtonHtml(entry.seq, "message", entry.text, false)
                : "");
          const cancelledClass = isCancelled ? " entry-queued-cancelled" : "";
          const cancelledAttr = isCancelled ? ' data-queued-cancelled="1"' : "";
          if (isHarnessUserMessageEntry(entry)) {
            return renderHarnessEntry(seqAttr, entry, queuedBadge, cancelledClass, cancelledAttr);
          }
          if (isReviewActionUserMessageEntry(entry)) {
            return renderReviewActionEntry(seqAttr, entry, queuedBadge, cancelledClass, cancelledAttr);
          }
          const reportsHtml = entry.reports.length > 0
            ? '<div>' + entry.reports.map(id => '<span class="msg-report-tag">with report ' + escapeHtml(id) + '</span>').join("") + '</div>'
            : "";
          const entryAttachments = Array.isArray(entry.attachments) ? entry.attachments : [];
          const entryPastes = Array.isArray(entry.pastes) ? entry.pastes : [];
          let bodyHtml;
          if (entryAttachments.length > 0 || entryPastes.length > 0) {
            const lookup = buildUserMessageLookup(entryAttachments, entryPastes);
            userMessageDataBySeq.set(entry.seq, lookup);
            bodyHtml = renderUserMessageBody(entry.seq, entry.text, lookup);
          } else {
            bodyHtml = '<div>' + linkifyPlainText(entry.text) + '</div>';
          }
          return '<div class="entry msg-line user' + cancelledClass + '" data-seq="' + seqAttr + '"' + cancelledAttr + '>' +
            '<div class="msg-meta">you' + queuedBadge + '</div>' +
            bodyHtml +
            reportsHtml +
            '</div>';
        }
        case "peer_message": {
          if (typeof entry.from_name !== "string" || entry.from_name.length === 0) {
            return renderEntryError(entry.seq, "peer_message entry missing or invalid field from_name");
          }
          if (typeof entry.from_repository !== "string" || entry.from_repository.length === 0) {
            return renderEntryError(entry.seq, "peer_message entry missing or invalid field from_repository");
          }
          if (typeof entry.text !== "string") {
            return renderEntryError(entry.seq, "peer_message entry missing or invalid field text");
          }
          if (typeof entry.queued !== "boolean") {
            return renderEntryError(entry.seq, "peer_message entry missing or invalid field queued");
          }
          if (typeof entry.held !== "boolean") {
            return renderEntryError(entry.seq, "peer_message entry missing or invalid field held");
          }
          const isCancelled = (opts && typeof opts.cancelled === "boolean")
            ? opts.cancelled
            : cancelledQueuedSeqs.has(entry.seq);
          const stillQueued = isCancelled
            ? false
            : ((opts && typeof opts.stillQueued === "boolean") ? opts.stillQueued : entry.queued);
          const queuedBadge = isCancelled
            ? '<span class="msg-cancelled-badge">cancelled</span>'
            : (stillQueued ? '<span class="msg-queued-badge">queued</span>' : "");
          const cancelledClass = isCancelled ? " entry-queued-cancelled" : "";
          const cancelledAttr = isCancelled ? ' data-queued-cancelled="1"' : "";
          const heldHtml = entry.held
            ? '<div class="msg-held-note">held: this surface has run five turns from other surfaces since you last wrote. It runs after your next message.</div>'
            : "";
          const heading = "from surface " + entry.from_name + " (" + entry.from_repository + ")";
          return '<div class="entry msg-line peer' + cancelledClass + '" data-seq="' + seqAttr + '"' + cancelledAttr + '>' +
            '<div class="msg-meta">' + escapeHtml(heading) + queuedBadge + '</div>' +
            '<div>' + linkifyPlainText(entry.text) + '</div>' +
            heldHtml +
            '</div>';
        }
        case "turn":
          return renderTurn(entry);
        case "tool_started": {
          if (typeof entry.name !== "string") {
            return renderEntryError(entry.seq, "tool_started entry missing or invalid field name");
          }
          if (!hasOwn(entry, "input")) {
            return renderEntryError(entry.seq, "tool_started entry missing field input");
          }
          const fullInput = formatToolInput(entry.input, entry.name);
          const firstLine = fullInput.split(/\r?\n/)[0];
          const matched = opts && opts.matchedFinish;
          let statusHtml;
          if (matched) {
            const status = resolveToolStatus(entry.name, entry.input, matched);
            statusHtml = '<span class="tool-status ' + status.className + '">' + escapeHtml(status.label) + '</span>';
          } else {
            statusHtml = '<span class="tool-status tool-running">running</span>';
          }
          const matchedPreviewsHtml = matched ? renderToolScreenshotPreviews(matched.attachments) : "";
          return '<div class="entry entry-tool" data-seq="' + seqAttr + '" data-tool-name="' + escapeHtml(entry.name) + '">' +
            '<details class="tool-details">' +
              '<summary class="tool-summary">' +
                '<span class="tool-name">' + escapeHtml(entry.name) + '</span>' +
                '<span class="tool-input-first">' + escapeHtml(firstLine) + '</span>' +
                statusHtml +
              '</summary>' +
              '<pre class="tool-input-full">' + escapeHtml(fullInput) + '</pre>' +
            '</details>' +
            matchedPreviewsHtml +
            '</div>';
        }
        case "tool_finished": {
          if (typeof entry.name !== "string") {
            return renderEntryError(entry.seq, "tool_finished entry missing or invalid field name");
          }
          if (typeof entry.summary !== "string") {
            return renderEntryError(entry.seq, "tool_finished entry missing or invalid field summary");
          }
          if (typeof entry.is_error !== "boolean") {
            return renderEntryError(entry.seq, "tool_finished entry missing or invalid field is_error");
          }
          if (!isValidOptionalAttachments(entry)) {
            return renderEntryError(entry.seq, "tool_finished entry invalid field attachments");
          }
          if (opts && opts.matched) {
            return '<div class="entry entry-tool-matched" data-seq="' + seqAttr + '" hidden></div>';
          }
          const isUnmatchedWaiting = !entry.is_error && entry.name === "blyte" && entry.summary.trim() === "still waiting";
          const cls = isUnmatchedWaiting ? "tool-waiting" : (entry.is_error ? "tool-error" : "tool-done");
          const previewsHtml = renderToolScreenshotPreviews(entry.attachments);
          return '<div class="entry entry-tool entry-tool-finished" data-seq="' + seqAttr + '">' +
            '<div class="tool-summary">' +
              '<span class="tool-name">' + escapeHtml(entry.name) + '</span>' +
              '<span class="tool-status ' + cls + '">' + escapeHtml(entry.summary) + '</span>' +
            '</div>' +
            previewsHtml +
            '</div>';
        }
        case "retry": {
          if (typeof entry.attempt !== "number" || !Number.isFinite(entry.attempt)) {
            return renderEntryError(entry.seq, "retry entry missing or invalid field attempt");
          }
          if (typeof entry.max !== "number" || !Number.isFinite(entry.max)) {
            return renderEntryError(entry.seq, "retry entry missing or invalid field max");
          }
          if (typeof entry.wait_ms !== "number" || !Number.isFinite(entry.wait_ms)) {
            return renderEntryError(entry.seq, "retry entry missing or invalid field wait_ms");
          }
          if (typeof entry.reason !== "string") {
            return renderEntryError(entry.seq, "retry entry missing or invalid field reason");
          }
          const seconds = entry.wait_ms % 1000 === 0
            ? String(entry.wait_ms / 1000)
            : String(Math.round(entry.wait_ms / 100) / 10);
          const msg = "model call failed (" + entry.reason + "); retry " + entry.attempt + " of " + entry.max + " in " + seconds + " s";
          return '<div class="entry entry-retry" data-seq="' + seqAttr + '">' + escapeHtml(msg) + '</div>';
        }
        case "error": {
          if (typeof entry.message !== "string") {
            return renderEntryError(entry.seq, "error entry missing or invalid field message");
          }
          if (isNeutralRestartNotice(entry.message)) {
            const actionsHtml = renderNoticeActionsHtml(entry.message, "");
            return '<div class="entry entry-notice" data-seq="' + seqAttr + '" data-restart-notice="1" data-restart-count="1" data-restart-message="' + escapeHtml(entry.message) + '">' + escapeHtml(entry.message) + actionsHtml + '</div>';
          }
          return '<div class="entry entry-error" data-seq="' + seqAttr + '" data-error-count="1" data-error-message="' + escapeHtmlAttrValue(entry.message) + '">' + escapeHtml(entry.message) + '</div>';
        }
        case "idle": {
          if (typeof entry.turns !== "number" || !Number.isFinite(entry.turns)) {
            return renderEntryError(entry.seq, "idle entry missing or invalid field turns");
          }
          if (!hasOwn(entry, "cost_usd") || (entry.cost_usd !== null && (typeof entry.cost_usd !== "number" || !Number.isFinite(entry.cost_usd)))) {
            return renderEntryError(entry.seq, "idle entry missing or invalid field cost_usd");
          }
          const hasSeconds = hasOwn(entry, "seconds") && entry.seconds !== null && entry.seconds !== undefined;
          if (hasSeconds && (typeof entry.seconds !== "number" || !Number.isFinite(entry.seconds))) {
            return renderEntryError(entry.seq, "idle entry invalid field seconds");
          }
          const hasFirstOutput = hasOwn(entry, "first_output_seconds") && entry.first_output_seconds !== null && entry.first_output_seconds !== undefined;
          if (hasFirstOutput && (typeof entry.first_output_seconds !== "number" || !Number.isFinite(entry.first_output_seconds))) {
            return renderEntryError(entry.seq, "idle entry invalid field first_output_seconds");
          }
          const line = formatIdleFooter(entry);
          const tsDate = hasOwn(entry, "ts") ? parseEntryTimestamp(entry.ts) : null;
          const titleAttr = tsDate ? ' title="' + escapeHtml(tsDate.toLocaleString()) + '"' : "";
          return '<div class="entry entry-quiet" data-seq="' + seqAttr + '"' + titleAttr + '>' + escapeHtml(line) + '</div>';
        }
        case "model_changed": {
          if (typeof entry.model !== "string") {
            return renderEntryError(entry.seq, "model_changed entry missing or invalid field model");
          }
          return '<div class="entry entry-quiet" data-seq="' + seqAttr + '">' + escapeHtml("model changed to " + entry.model) + '</div>';
        }
        case "effort_changed": {
          if (!hasOwn(entry, "effort") || (entry.effort !== null && typeof entry.effort !== "string")) {
            return renderEntryError(entry.seq, "effort_changed entry missing or invalid field effort");
          }
          const label = entry.effort === null ? "default" : entry.effort;
          return '<div class="entry entry-quiet" data-seq="' + seqAttr + '">' + escapeHtml("effort changed to " + label) + '</div>';
        }
        case "decision": {
          if (typeof entry.run !== "string") {
            return renderEntryError(entry.seq, "decision entry missing or invalid field run");
          }
          if (typeof entry.action !== "string") {
            return renderEntryError(entry.seq, "decision entry missing or invalid field action");
          }
          if (!hasOwn(entry, "note") || (entry.note !== null && typeof entry.note !== "string")) {
            return renderEntryError(entry.seq, "decision entry missing or invalid field note");
          }
          const suffix = entry.note ? " — " + entry.note : "";
          const line = "decision on " + entry.run + ": " + entry.action + suffix;
          return '<div class="entry entry-quiet" data-seq="' + seqAttr + '">' + escapeHtml(line) + '</div>';
        }
        case "approval_requested": {
          if (typeof entry.id !== "string" || !entry.id) {
            return renderEntryError(entry.seq, "approval_requested entry missing or invalid field id");
          }
          if (typeof entry.command !== "string") {
            return renderEntryError(entry.seq, "approval_requested entry missing or invalid field command");
          }
          if (typeof entry.reason !== "string") {
            return renderEntryError(entry.seq, "approval_requested entry missing or invalid field reason");
          }
          const idAttr = escapeHtml(entry.id);
          const disabledAttr = surfaceToken ? "" : " disabled";
          if (hasOwn(entry, "publish") && entry.publish !== undefined && entry.publish !== null) {
            if (!isValidPublishDetails(entry.publish)) {
              return renderEntryError(entry.seq, "approval_requested entry has invalid field publish");
            }
            const p = entry.publish;
            const shortCommit = p.commit.slice(0, 7);
            const commitsHtml = p.commits.length > 0
              ? '<ul class="approval-publish-commits">' +
                  p.commits.map(subject => '<li>' + escapeHtml(subject) + '</li>').join("") +
                '</ul>'
              : '<div class="approval-publish-commits-empty">No commits.</div>';
            return (
              '<div class="entry entry-approval entry-approval-publish" data-seq="' + seqAttr + '" data-approval-card="' + idAttr + '">' +
                '<div class="approval-header">' +
                  '<span class="approval-title">Publish request ' + escapeHtml(p.request) + '?</span>' +
                  '<span class="approval-badge approval-badge-pending">Waiting for approval</span>' +
                '</div>' +
                '<div class="approval-publish-meta">' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">Remote</span><span class="approval-publish-value mono">' + escapeHtml(p.remote_url) + '</span></div>' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">Branch</span><span class="approval-publish-value mono">' + escapeHtml(p.branch) + ' &#8594; ' + escapeHtml(p.base) + '</span></div>' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">Commit</span><span class="approval-publish-value mono">' + escapeHtml(shortCommit) + '</span></div>' +
                '</div>' +
                commitsHtml +
                '<div class="approval-publish-title">' + escapeHtml(p.title) + '</div>' +
                '<pre class="approval-publish-body">' + escapeHtml(p.body) + '</pre>' +
                '<div class="approval-actions">' +
                  '<button type="button" class="btn approval-btn approval-btn-yes" data-approval-id="' + idAttr + '" data-approval-answer="yes"' + disabledAttr + '>Approve once</button>' +
                  '<button type="button" class="btn approval-btn approval-btn-no" data-approval-id="' + idAttr + '" data-approval-answer="no"' + disabledAttr + '>Refuse</button>' +
                '</div>' +
                '<div class="approval-error" hidden></div>' +
              '</div>'
            );
          }
          if (hasOwn(entry, "land") && entry.land !== undefined && entry.land !== null) {
            if (!isValidLandDetails(entry.land)) {
              return renderEntryError(entry.seq, "approval_requested entry has invalid field land");
            }
            const l = entry.land;
            const shortCommit = l.commit.slice(0, 12);
            return (
              '<div class="entry entry-approval entry-approval-land" data-seq="' + seqAttr + '" data-approval-card="' + idAttr + '">' +
                '<div class="approval-header">' +
                  '<span class="approval-title">Merge pull request #' + escapeHtml(String(l.number)) + '</span>' +
                  '<span class="approval-badge approval-badge-pending">Waiting for approval</span>' +
                '</div>' +
                '<div class="approval-publish-title">' + escapeHtml(l.title) + '</div>' +
                '<div class="approval-publish-meta">' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">URL</span><span class="approval-publish-value mono">' + escapeHtml(l.pull_request_url) + '</span></div>' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">Branch</span><span class="approval-publish-value mono">' + escapeHtml(l.branch) + ' → ' + escapeHtml(l.base) + '</span></div>' +
                  '<div class="approval-publish-row"><span class="approval-publish-label">Commit</span><span class="approval-publish-value mono">' + escapeHtml(shortCommit) + '</span></div>' +
                  '<div class="approval-publish-row"><span class="approval-publish-value mono">Landing check passed: ' + escapeHtml(l.check_command) + '</span></div>' +
                '</div>' +
                '<div class="approval-actions">' +
                  '<button type="button" class="btn approval-btn approval-btn-yes" data-approval-id="' + idAttr + '" data-approval-answer="yes"' + disabledAttr + '>Approve once</button>' +
                  '<button type="button" class="btn approval-btn approval-btn-no" data-approval-id="' + idAttr + '" data-approval-answer="no"' + disabledAttr + '>Refuse</button>' +
                '</div>' +
                '<div class="approval-error" hidden></div>' +
              '</div>'
            );
          }
          if (hasOwn(entry, "mcp_tool") && entry.mcp_tool !== undefined && entry.mcp_tool !== null) {
            if (!isValidMcpToolDetails(entry.mcp_tool)) {
              return renderEntryError(entry.seq, "approval_requested entry has invalid field mcp_tool");
            }
            const m = entry.mcp_tool;
            const serverAttr = escapeHtml(m.server);
            const toolAttr = escapeHtml(m.tool);
            return (
              '<div class="entry entry-approval entry-approval-mcp" data-seq="' + seqAttr + '" data-approval-card="' + idAttr + '">' +
                '<div class="approval-header">' +
                  '<span class="approval-title">MCP tool: ' + serverAttr + '/' + toolAttr + '</span>' +
                  '<span class="approval-badge approval-badge-pending">Waiting for approval</span>' +
                '</div>' +
                '<div class="approval-reason">' + escapeHtml(entry.reason) + '</div>' +
                renderApprovalCommandBlock(m.args_summary) +
                '<div class="approval-actions">' +
                  '<button type="button" class="btn approval-btn approval-btn-yes" data-approval-id="' + idAttr + '" data-approval-answer="yes"' + disabledAttr + '>Approve once</button>' +
                  '<button type="button" class="btn approval-btn approval-btn-always" data-approval-id="' + idAttr + '" data-approval-answer="always" data-mcp-server="' + serverAttr + '" data-mcp-tool="' + toolAttr + '"' + disabledAttr + '>Always allow this tool</button>' +
                  '<button type="button" class="btn approval-btn approval-btn-no" data-approval-id="' + idAttr + '" data-approval-answer="no"' + disabledAttr + '>Refuse</button>' +
                '</div>' +
                '<div class="approval-error" hidden></div>' +
              '</div>'
            );
          }
          return (
            '<div class="entry entry-approval" data-seq="' + seqAttr + '" data-approval-card="' + idAttr + '">' +
              '<div class="approval-header">' +
                '<span class="approval-title">Command outside the sandbox</span>' +
                '<span class="approval-badge approval-badge-pending">Waiting for approval</span>' +
              '</div>' +
              '<div class="approval-reason">' + escapeHtml(entry.reason) + '</div>' +
              renderApprovalCommandBlock(entry.command) +
              '<div class="approval-actions">' +
                '<button type="button" class="btn approval-btn approval-btn-yes" data-approval-id="' + idAttr + '" data-approval-answer="yes"' + disabledAttr + '>Approve once</button>' +
                '<button type="button" class="btn approval-btn approval-btn-no" data-approval-id="' + idAttr + '" data-approval-answer="no"' + disabledAttr + '>Refuse</button>' +
              '</div>' +
              '<div class="approval-error" hidden></div>' +
            '</div>'
          );
        }
        case "approval_answered": {
          if (typeof entry.id !== "string" || !entry.id) {
            return renderEntryError(entry.seq, "approval_answered entry missing or invalid field id");
          }
          if (typeof entry.command !== "string") {
            return renderEntryError(entry.seq, "approval_answered entry missing or invalid field command");
          }
          if (entry.answer !== "yes" && entry.answer !== "no") {
            return renderEntryError(entry.seq, "approval_answered entry missing or invalid field answer");
          }
          if (opts && opts.matched) {
            return '<div class="entry entry-approval-matched" data-seq="' + seqAttr + '" hidden></div>';
          }
          const approved = entry.answer === "yes";
          const label = approved ? "Approved" : "Refused";
          const badgeClass = approved ? "approval-badge-yes" : "approval-badge-no";
          return (
            '<div class="entry entry-approval approval-answered" data-seq="' + seqAttr + '" data-approval-card="' + escapeHtml(entry.id) + '">' +
              '<div class="approval-header">' +
                '<span class="approval-title">Command outside the sandbox</span>' +
                '<span class="approval-badge ' + badgeClass + '">' + label + '</span>' +
              '</div>' +
              renderApprovalCommandBlock(entry.command) +
            '</div>'
          );
        }
        case "shell_command": {
          if (typeof entry.command !== "string") {
            return renderEntryError(entry.seq, "shell_command entry missing or invalid field command");
          }
          if (entry.queued === true) {
            const isCancelled = (opts && typeof opts.cancelled === "boolean")
              ? opts.cancelled
              : cancelledQueuedSeqs.has(entry.seq);
            const stillQueued = isCancelled
              ? false
              : ((opts && typeof opts.stillQueued === "boolean") ? opts.stillQueued : true);
            const hasFinishedFields =
              typeof entry.exit_code === "number" && Number.isFinite(entry.exit_code) &&
              typeof entry.output === "string" &&
              typeof entry.duration_ms === "number" && Number.isFinite(entry.duration_ms);
            if (isCancelled || stillQueued || !hasFinishedFields) {
              return renderQueuedShellCardHtml(entry.command, Boolean(entry.quiet), entry.seq, {
                cancelled: isCancelled,
                stillQueued,
              });
            }
          }
          if (typeof entry.exit_code !== "number" || !Number.isFinite(entry.exit_code)) {
            return renderEntryError(entry.seq, "shell_command entry missing or invalid field exit_code");
          }
          if (typeof entry.output !== "string") {
            return renderEntryError(entry.seq, "shell_command entry missing or invalid field output");
          }
          if (typeof entry.duration_ms !== "number" || !Number.isFinite(entry.duration_ms)) {
            return renderEntryError(entry.seq, "shell_command entry missing or invalid field duration_ms");
          }
          const ok = entry.exit_code === 0 && !entry.timed_out;
          const exitClass = ok ? "shell-exit-ok" : "shell-exit-err";
          const exitLabel = entry.timed_out
            ? "timed out (exit " + String(entry.exit_code) + ")"
            : "exit " + String(entry.exit_code);
          const hasOutput = entry.output.length > 0;
          const { lines: outputLines, totalLines } = splitShellOutputLines(entry.output);
          const collapseByLines = hasOutput && totalLines > SHELL_OUTPUT_COLLAPSE_THRESHOLD;
          let outputHtml;
          if (!hasOutput) {
            outputHtml = '<div class="shell-output-empty">(no output)</div>';
          } else if (collapseByLines) {
            const tailOutput = outputLines.slice(-SHELL_OUTPUT_TAIL_LINES).join("\n");
            const outputKey = typeof entry.seq === "number" && Number.isFinite(entry.seq)
              ? "seq-" + String(entry.seq)
              : "tmp-" + String(++nextShellOutputFallbackId);
            shellOutputsByKey.set(outputKey, {
              full: entry.output,
              tail: tailOutput,
              totalLines,
            });
            const keyAttr = escapeHtml(outputKey);
            const totalAttr = escapeHtml(String(totalLines));
            outputHtml =
              '<pre class="shell-output shell-output-collapsed" data-shell-output-key="' + keyAttr + '" data-shell-total-lines="' + totalAttr + '">' +
                escapeHtml(tailOutput) +
              '</pre>' +
              '<button type="button" class="shell-expand-btn shell-output-toggle" data-shell-toggle-output="1" data-shell-output-key="' + keyAttr + '" data-shell-total-lines="' + totalAttr + '" aria-expanded="false">Show all ' + totalAttr + ' lines</button>';
          } else {
            const likelyOverflows = entry.output.length > 1200;
            outputHtml =
              '<pre class="shell-output">' + escapeHtml(entry.output) + '</pre>' +
              '<button type="button" class="shell-expand-btn" data-shell-toggle-output="1" aria-expanded="false"' + (likelyOverflows ? "" : " hidden") + '>Expand</button>';
          }
          const copyOutputBtn = hasOutput
            ? '<button type="button" class="shell-action-btn" data-shell-copy-output="1">Copy output</button>'
            : "";
          const truncatedHtml = entry.truncated
            ? '<div class="shell-truncated">Output truncated</div>'
            : "";
          return (
            '<div class="entry entry-shell" data-seq="' + seqAttr + '" data-exit-code="' + escapeHtml(String(entry.exit_code)) + '">' +
              '<div class="shell-header">' +
                '<span class="shell-cmd">' + escapeHtml(entry.command) + '</span>' +
                '<span class="shell-meta">' +
                  '<span class="shell-actions">' +
                    '<button type="button" class="shell-action-btn" data-shell-copy-cmd="1">Copy cmd</button>' +
                    copyOutputBtn +
                    '<button type="button" class="shell-action-btn" data-shell-rerun="1">Re-run</button>' +
                  '</span>' +
                  '<span class="shell-exit-pill ' + exitClass + '">' + escapeHtml(exitLabel) + '</span>' +
                  '<span class="shell-duration">' + escapeHtml(formatShellDuration(entry.duration_ms)) + '</span>' +
                '</span>' +
              '</div>' +
              outputHtml +
              truncatedHtml +
            '</div>'
          );
        }
        case "context_reset": {
          const timeText = isTimestamp(entry.ts) ? formatActivityTime(entry.ts) : "";
          const timeHtml = timeText
            ? '<span class="context-reset-time">' + escapeHtml(timeText) + '</span>'
            : "";
          return (
            '<div class="entry entry-context-reset" data-seq="' + seqAttr + '" data-kind="context_reset" role="separator" aria-label="Context reset">' +
              '<span class="context-reset-line" aria-hidden="true"></span>' +
              '<span class="context-reset-label">Context reset' + timeHtml + '</span>' +
              '<span class="context-reset-line" aria-hidden="true"></span>' +
            '</div>'
          );
        }
        case "queued_cancelled":
          return "";
        default:
          return renderEntryError(entry.seq, "unknown entry kind " + entry.kind);
      }
    }

    function isValidPublishDetails(p) {
      if (!isPlainObject(p)) return false;
      if (typeof p.request !== "string" || !p.request) return false;
      if (typeof p.remote_url !== "string") return false;
      if (typeof p.branch !== "string") return false;
      if (typeof p.base !== "string") return false;
      if (typeof p.commit !== "string") return false;
      if (!Array.isArray(p.commits) || !p.commits.every(c => typeof c === "string")) return false;
      if (typeof p.title !== "string") return false;
      if (typeof p.body !== "string") return false;
      return true;
    }

    function isValidLandDetails(l) {
      if (!isPlainObject(l)) return false;
      if (typeof l.request !== "string" || !l.request) return false;
      if (typeof l.pull_request_url !== "string") return false;
      if (typeof l.number !== "number" || !Number.isInteger(l.number) || l.number < 0) return false;
      if (typeof l.title !== "string") return false;
      if (typeof l.branch !== "string") return false;
      if (typeof l.base !== "string") return false;
      if (typeof l.commit !== "string") return false;
      if (typeof l.check_command !== "string") return false;
      return true;
    }

    function isValidMcpToolDetails(m) {
      if (!isPlainObject(m)) return false;
      if (typeof m.server !== "string" || !m.server) return false;
      if (typeof m.tool !== "string" || !m.tool) return false;
      if (typeof m.args_summary !== "string") return false;
      if (typeof m.policy !== "string") return false;
      return true;
    }

    function findApprovalCard(threadEl, id) {
      if (!threadEl) return null;
      const cards = threadEl.querySelectorAll("[data-approval-card]");
      for (const card of cards) {
        if (card.getAttribute("data-approval-card") === id) {
          return card;
        }
      }
      return null;
    }

    function getPendingApprovals() {
      const pending = [];
      for (const [id, rec] of approvalsById.entries()) {
        if (!rec || rec.answer !== null || answeredApprovalIds.has(id)) continue;
        pending.push({ id, rec });
      }
      pending.sort((a, b) => {
        const sa = typeof a.rec.seq === "number" && Number.isFinite(a.rec.seq) ? a.rec.seq : Number.MAX_SAFE_INTEGER;
        const sb = typeof b.rec.seq === "number" && Number.isFinite(b.rec.seq) ? b.rec.seq : Number.MAX_SAFE_INTEGER;
        return sa - sb;
      });
      return pending;
    }

    function formatPendingApprovalLabel(rec) {
      if (!rec) return "Approval requested";
      if (rec.land && typeof rec.land.number === "number") {
        const title = typeof rec.land.title === "string" && rec.land.title.trim()
          ? " \u2014 " + rec.land.title.trim()
          : "";
        return "land PR #" + String(rec.land.number) + title;
      }
      if (rec.publish && typeof rec.publish.request === "string") {
        const req = rec.publish.request.trim();
        const title = typeof rec.publish.title === "string" && rec.publish.title.trim()
          ? " \u2014 " + rec.publish.title.trim()
          : "";
        const base = req ? "publish " + req : "publish";
        return base + title;
      }
      if (rec.mcp_tool && typeof rec.mcp_tool.server === "string" && typeof rec.mcp_tool.tool === "string") {
        const server = rec.mcp_tool.server.trim();
        const tool = rec.mcp_tool.tool.trim();
        if (server && tool) {
          return "MCP " + server + "/" + tool;
        }
      }
      if (typeof rec.command === "string" && rec.command.trim()) {
        return rec.command.trim();
      }
      if (typeof rec.reason === "string" && rec.reason.trim()) {
        return rec.reason.trim();
      }
      return "Approval requested";
    }

    function renderPendingApprovalBar() {
      if (typeof document === "undefined") return;
      const barEl = document.getElementById("pending-approval-bar");
      if (!barEl) return;
      const pending = getPendingApprovals();
      if (pending.length === 0) {
        lastPendingApprovalBarSig = "";
        barEl.hidden = true;
        barEl.innerHTML = "";
        if (typeof barEl.removeAttribute === "function") {
          barEl.removeAttribute("data-approval-id");
        }
        return;
      }
      const first = pending[0];
      const fullLabel = formatPendingApprovalLabel(first.rec);
      const shortLabel = truncateOneLine(fullLabel, 96);
      const moreCount = pending.length - 1;
      const disabled = !surfaceToken || Boolean(first.rec.inFlight);
      const errMsg = typeof first.rec.error === "string" ? first.rec.error : "";
      const sig = JSON.stringify([first.id, moreCount, shortLabel, disabled, errMsg]);
      if (!barEl.hidden && barEl.innerHTML && lastPendingApprovalBarSig === sig) {
        return;
      }
      lastPendingApprovalBarSig = sig;
      const idAttr = escapeHtml(first.id);
      const disabledAttr = disabled ? " disabled" : "";
      const moreHtml = moreCount > 0
        ? '<span class="pending-approval-more mono">(+' + String(moreCount) + ' more)</span>'
        : "";
      const errHtml = errMsg
        ? '<div class="pending-approval-error">' + escapeHtml(errMsg) + '</div>'
        : '<div class="pending-approval-error" hidden></div>';
      barEl.innerHTML =
        '<div class="pending-approval-row">' +
          '<div class="pending-approval-info">' +
            '<span class="pending-approval-badge">Needs approval:</span>' +
            '<span class="pending-approval-label" title="' + escapeHtml(fullLabel) + '">' + escapeHtml(shortLabel) + '</span>' +
            moreHtml +
          '</div>' +
          '<div class="pending-approval-actions">' +
            '<button type="button" class="btn btn-ghost pending-approval-jump" data-approval-jump="' + idAttr + '">Jump</button>' +
            '<button type="button" class="btn approval-btn approval-btn-yes" data-approval-id="' + idAttr + '" data-approval-answer="yes"' + disabledAttr + '>Approve</button>' +
            '<button type="button" class="btn approval-btn approval-btn-no" data-approval-id="' + idAttr + '" data-approval-answer="no"' + disabledAttr + '>Deny</button>' +
          '</div>' +
        '</div>' +
        errHtml;
      if (typeof barEl.setAttribute === "function") {
        barEl.setAttribute("data-approval-id", first.id);
      }
      barEl.hidden = false;
    }

    function jumpToApprovalCard(id) {
      if (typeof document === "undefined" || !id) return false;
      const threadEl = document.getElementById("conversation-thread");
      const card = findApprovalCard(threadEl, id);
      if (!card) return false;
      if (typeof card.scrollIntoView === "function") {
        card.scrollIntoView({ behavior: "smooth", block: "center" });
      }
      if (card.classList && typeof card.classList.add === "function") {
        card.classList.add("approval-card-highlight");
        if (typeof setTimeout === "function") {
          setTimeout(() => {
            if (card.classList && typeof card.classList.remove === "function") {
              card.classList.remove("approval-card-highlight");
            }
          }, 1600);
        }
      }
      return true;
    }

    function markApprovalCardAnswered(threadEl, id, answer) {
      const rec = approvalsById.get(id);
      if (rec) {
        rec.answer = answer;
        rec.inFlight = false;
        rec.error = "";
      }
      const card = findApprovalCard(threadEl, id);
      if (card) {
        const approved = answer === "yes";
        card.classList.add("approval-answered");
        const badge = card.querySelector(".approval-badge");
        if (badge) {
          badge.className = "approval-badge " + (approved ? "approval-badge-yes" : "approval-badge-no");
          badge.textContent = approved ? "Approved" : "Refused";
        }
        const actions = card.querySelector(".approval-actions");
        if (actions) {
          actions.hidden = true;
        }
        const btns = card.querySelectorAll(".approval-btn");
        for (const btn of btns) {
          btn.disabled = true;
        }
        const errEl = card.querySelector(".approval-error");
        if (errEl) {
          errEl.textContent = "";
          errEl.hidden = true;
        }
      }
      renderPendingApprovalBar();
      updateDocumentTitle();
    }

    function appendConversationError(msg) {
      if (typeof document === "undefined") return;
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return;
      const atBottom = threadEl.scrollHeight - threadEl.scrollTop - threadEl.clientHeight < 40;
      const emptyEl = threadEl.querySelector(".thread-empty");
      if (emptyEl) emptyEl.remove();
      const wrap = document.createElement("div");
      wrap.className = "entry entry-error";
      wrap.textContent = msg;
      threadEl.appendChild(wrap);
      if (atBottom) {
        threadEl.scrollTop = threadEl.scrollHeight;
        updateChatJumpLatestFromScroll(threadEl);
      } else {
        markChatJumpLatestUnreadIfVisible();
      }
    }

    function truncateOneLine(str, maxLen) {
      const single = String(str == null ? "" : str).replace(/\s+/g, " ").trim();
      if (single.length <= maxLen) return single;
      return single.slice(0, Math.max(0, maxLen - 1)) + "…";
    }

    function activityHeadingPreview(text) {
      const cleaned = String(text == null ? "" : text).replace(/\s+/g, " ").trim();
      if (cleaned.length <= 80) return cleaned;
      return cleaned.slice(0, 80) + "…";
    }

    function formatActivityTime(ts) {
      if (typeof ts === "number" && Number.isFinite(ts)) {
        const ms = ts > 1e12 ? ts : ts * 1000;
        const d = new Date(ms);
        if (!Number.isNaN(d.getTime())) {
          return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
        }
        return String(ts);
      }
      if (typeof ts === "string") {
        const d = new Date(ts);
        if (!Number.isNaN(d.getTime())) {
          return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
        }
        return ts;
      }
      return "";
    }

    function formatWorkingToolLabel(entry) {
      if (entry.kind === "tool_started") {
        const fullInput = formatToolInput(entry.input, entry.name);
        const firstLine = fullInput.split(/\r?\n/)[0].trim();
        let combined;
        if (!firstLine) {
          combined = entry.name;
        } else if (firstLine === entry.name || firstLine.startsWith(entry.name + " ")) {
          combined = firstLine;
        } else {
          combined = entry.name + " " + firstLine;
        }
        return "working · " + truncateOneLine(combined, 80);
      }
      const summary = typeof entry.summary === "string" ? entry.summary.trim() : "";
      const combined = summary ? entry.name + " " + summary : entry.name;
      return "working · " + truncateOneLine(combined, 80);
    }

    function activitySummaryText(entries) {
      if (!Array.isArray(entries) || entries.length === 0) return "";
      let commands = 0;
      let filesRead = 0;
      let filesChanged = 0;
      const otherCounts = new Map();
      const otherOrder = [];
      let failed = 0;
      const openByName = new Map();

      const countTool = (name) => {
        if (name === "bash") {
          commands += 1;
        } else if (name === "read") {
          filesRead += 1;
        } else if (name === "write" || name === "edit") {
          filesChanged += 1;
        } else {
          if (!otherCounts.has(name)) {
            otherCounts.set(name, 0);
            otherOrder.push(name);
          }
          otherCounts.set(name, otherCounts.get(name) + 1);
        }
      };

      for (const entry of entries) {
        if (!isPlainObject(entry) || typeof entry.name !== "string") continue;
        if (entry.kind === "tool_started") {
          countTool(entry.name);
          if (!openByName.has(entry.name)) openByName.set(entry.name, []);
          openByName.get(entry.name).push(entry);
        } else if (entry.kind === "tool_finished") {
          const queue = openByName.get(entry.name);
          let matchedStart = null;
          if (queue && queue.length > 0) {
            matchedStart = queue.shift();
          } else {
            countTool(entry.name);
          }
          if (matchedStart) {
            const status = resolveToolStatus(entry.name, matchedStart.input, entry);
            if (status.className === "tool-error") failed += 1;
          } else if (entry.is_error) {
            failed += 1;
          }
        }
      }

      const parts = [];
      if (commands > 0) parts.push(commands + (commands === 1 ? " command" : " commands"));
      if (filesRead > 0) parts.push(filesRead + (filesRead === 1 ? " file read" : " files read"));
      if (filesChanged > 0) parts.push(filesChanged + (filesChanged === 1 ? " file changed" : " files changed"));
      for (const name of otherOrder) {
        const count = otherCounts.get(name);
        if (count > 0) parts.push(count + " " + name);
      }
      if (failed > 0) parts.push(failed + " failed");
      return parts.join(" · ");
    }

    function createReply(text, ts, sourceSeq) {
      nextReplyId += 1;
      return {
        id: "reply-" + nextReplyId,
        headingText: activityHeadingPreview(text),
        ts,
        sourceSeq,
        headingInserted: false,
        headingEl: null,
        summaryEl: null,
        summarySeq: null,
        firstTurnSeq: null,
        toolEntries: [],
        latestToolLabel: "",
        running: true,
      };
    }

    function renderActivityHeading(reply, headingSeq) {
      const label = reply.headingText || "Activity";
      const timeStr = formatActivityTime(reply.ts);
      const timeHtml = timeStr ? '<span class="activity-heading-time">' + escapeHtml(timeStr) + '</span>' : "";
      return '<div class="activity-heading" data-activity-reply="' + escapeHtml(reply.id) + '" data-seq="' + escapeHtml(String(headingSeq)) + '">' +
        '<span class="activity-heading-text">' + escapeHtml(label) + '</span>' +
        timeHtml +
        '</div>';
    }

    function renderActivitySummaryButton(reply, summarySeq, text) {
      const runningCls = reply.running ? " activity-summary-running" : "";
      return '<button type="button" class="entry activity-summary' + runningCls + '" data-activity-reply="' + escapeHtml(reply.id) + '" data-seq="' + escapeHtml(String(summarySeq)) + '">' +
        escapeHtml(text) +
        '</button>';
    }

    function ensureActiveReply(ts) {
      if (!activeReply) {
        activeReply = createReply("", ts, null);
      }
      return activeReply;
    }

    function ensureActivityHeading(activityEl, reply, entrySeq) {
      if (!activityEl || !reply || reply.headingInserted) return;
      reply.headingInserted = true;
      const headingSeq = typeof entrySeq === "number" && Number.isFinite(entrySeq)
        ? entrySeq - 0.5
        : null;
      reply.headingEl = insertActivityEntryHtml(
        activityEl,
        headingSeq,
        renderActivityHeading(reply, headingSeq == null ? "" : headingSeq),
        null
      );
    }

    function syncReplySummary(threadEl, reply, entrySeq) {
      if (!threadEl || !reply || reply.toolEntries.length === 0) return;
      const text = reply.running
        ? (reply.latestToolLabel || activitySummaryText(reply.toolEntries))
        : activitySummaryText(reply.toolEntries);
      if (!text) return;
      if (!reply.summaryEl) {
        const summarySeq = reply.firstTurnSeq !== null
          ? reply.firstTurnSeq - 0.5
          : (typeof entrySeq === "number" && Number.isFinite(entrySeq) ? entrySeq : null);
        reply.summarySeq = summarySeq;
        reply.summaryEl = insertEntryHtml(
          threadEl,
          summarySeq,
          renderActivitySummaryButton(reply, summarySeq == null ? "" : summarySeq, text)
        );
      } else {
        reply.summaryEl.textContent = text;
        if (reply.summaryEl.classList) {
          reply.summaryEl.classList.toggle("activity-summary-running", reply.running);
        }
      }
    }

    function finalizeReply(threadEl, reply) {
      if (!reply || !reply.running) return;
      reply.running = false;
      syncReplySummary(threadEl, reply, null);
    }

    function isStreamingDraftNode(node) {
      return Boolean(
        node &&
        typeof node.getAttribute === "function" &&
        node.getAttribute("data-streaming-draft") === "1"
      );
    }

    function isStreamingShellNode(node) {
      return Boolean(
        node &&
        typeof node.getAttribute === "function" &&
        node.getAttribute("data-streaming-shell") === "1"
      );
    }

    function isBackgroundShellNode(node) {
      return Boolean(
        node &&
        typeof node.getAttribute === "function" &&
        node.getAttribute("data-background-shell") === "1"
      );
    }

    function isEphemeralStreamNode(node) {
      return isStreamingDraftNode(node) || isStreamingShellNode(node) || isBackgroundShellNode(node);
    }

    function detachNodeFromParent(node, fallbackParent) {
      if (!node) return;
      if (typeof node.remove === "function") {
        node.remove();
        return;
      }
      const parent = node.parentNode || fallbackParent;
      if (parent && typeof parent.removeChild === "function") {
        parent.removeChild(node);
        return;
      }
      if (parent && Array.isArray(parent.children)) {
        const idx = parent.children.indexOf(node);
        if (idx !== -1) {
          parent.children.splice(idx, 1);
        }
      }
    }

    function getThreadDistanceFromBottom(threadEl) {
      if (!threadEl) return 0;
      if (
        typeof threadEl.scrollHeight !== "number" ||
        typeof threadEl.scrollTop !== "number" ||
        typeof threadEl.clientHeight !== "number"
      ) {
        return 0;
      }
      return Math.max(0, threadEl.scrollHeight - threadEl.scrollTop - threadEl.clientHeight);
    }

    function renderChatJumpLatest() {
      if (typeof document === "undefined") return;
      const btn = document.getElementById("chat-jump-latest");
      if (!btn) return;
      btn.hidden = !chatJumpLatestVisible;
      const showUnread = chatJumpLatestVisible && chatJumpLatestUnread;
      if (btn.classList && typeof btn.classList.toggle === "function") {
        btn.classList.toggle("has-unread", showUnread);
      }
      btn.textContent = showUnread ? "\u2193 New output" : "\u2193 Latest";
    }

    function updateChatJumpLatestFromScroll(threadEl) {
      const el = threadEl || (typeof document !== "undefined" ? document.getElementById("conversation-thread") : null);
      const dist = getThreadDistanceFromBottom(el);
      const shouldShow = dist > CHAT_JUMP_LATEST_THRESHOLD_PX;
      chatJumpLatestVisible = shouldShow;
      if (!shouldShow) {
        chatJumpLatestUnread = false;
      }
      renderChatJumpLatest();
    }

    function markChatJumpLatestUnreadIfVisible() {
      const el = typeof document !== "undefined" ? document.getElementById("conversation-thread") : null;
      if (!chatJumpLatestVisible && getThreadDistanceFromBottom(el) > CHAT_JUMP_LATEST_THRESHOLD_PX) {
        chatJumpLatestVisible = true;
      }
      if (!chatJumpLatestVisible) return;
      chatJumpLatestUnread = true;
      renderChatJumpLatest();
    }

    function jumpChatToLatest() {
      const el = typeof document !== "undefined" ? document.getElementById("conversation-thread") : null;
      if (el) {
        if (typeof el.scrollTo === "function") {
          el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
        } else if (typeof el.scrollHeight === "number") {
          el.scrollTop = el.scrollHeight;
        }
      }
      chatJumpLatestUnread = false;
      chatJumpLatestVisible = false;
      renderChatJumpLatest();
    }

    function isNearThreadBottom(threadEl) {
      if (!threadEl) return false;
      if (
        typeof threadEl.scrollHeight !== "number" ||
        typeof threadEl.scrollTop !== "number" ||
        typeof threadEl.clientHeight !== "number"
      ) {
        return false;
      }
      return threadEl.scrollHeight - threadEl.scrollTop - threadEl.clientHeight < 40;
    }

    const STREAMING_DRAFT_RENDER_INTERVAL_MS = 100;
    let streamingDraftThrottleTimer = null;
    let streamingDraftLastMarkdownAt = 0;
    let streamingDraftRenderedText = null;
    let streamingDraftRenderedStatus = null;
    let streamingDraftFrameAllowThrottle = false;

    function cancelStreamingDraftThrottleTimer() {
      if (streamingDraftThrottleTimer !== null) {
        clearTimeout(streamingDraftThrottleTimer);
        streamingDraftThrottleTimer = null;
      }
    }

    function cancelStreamingDraftFrame() {
      cancelStreamingDraftThrottleTimer();
      if (streamingDraftFrameId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(streamingDraftFrameId);
      }
      streamingDraftFrameId = null;
      streamingDraftPendingRender = false;
      streamingDraftFrameAllowThrottle = false;
    }

    function removeStreamingDraftBubble() {
      const threadEl = typeof document !== "undefined"
        ? document.getElementById("conversation-thread")
        : null;
      if (streamingDraftEl) {
        detachNodeFromParent(streamingDraftEl, threadEl);
        streamingDraftEl = null;
      }
      streamingDraftRenderedText = null;
      streamingDraftRenderedStatus = null;
      if (threadEl && typeof threadEl.querySelectorAll === "function") {
        for (const el of threadEl.querySelectorAll('[data-streaming-draft="1"]')) {
          detachNodeFromParent(el, threadEl);
        }
      }
      if (threadEl && Array.isArray(threadEl.children)) {
        for (let i = threadEl.children.length - 1; i >= 0; i--) {
          if (isStreamingDraftNode(threadEl.children[i])) {
            detachNodeFromParent(threadEl.children[i], threadEl);
          }
        }
      }
    }

    function clearStreamingDraft() {
      state.streamingDraft = null;
      streamingDraftLastMarkdownAt = 0;
      cancelStreamingDraftFrame();
      removeStreamingDraftBubble();
    }

    function formatStreamingDraftStatus(draft) {
      return draft && draft.activeTool
        ? "Running " + draft.activeTool + "\u2026"
        : "Streaming\u2026";
    }

    function renderStreamingDraftInnerHtml(draft) {
      const bodyHtml = draft.text ? renderReportMarkdown(draft.text) : "";
      const statusText = formatStreamingDraftStatus(draft);
      return (
        '<div class="turn-body report-body streaming-draft-body">' + bodyHtml + '</div>' +
        '<div class="streaming-draft-meta">' +
          '<span class="streaming-draft-status">' + escapeHtml(statusText) + '</span>' +
          '<span class="streaming-draft-cursor" aria-hidden="true"></span>' +
        '</div>'
      );
    }

    function ensureStreamingDraftElement(threadEl) {
      if (!threadEl) return null;
      if (streamingDraftEl) {
        const inThread = streamingDraftEl.parentNode === threadEl ||
          (threadEl.children && Array.prototype.indexOf.call(threadEl.children, streamingDraftEl) !== -1);
        if (inThread) {
          return streamingDraftEl;
        }
      }
      if (typeof threadEl.querySelector === "function") {
        const existing = threadEl.querySelector('[data-streaming-draft="1"]');
        if (existing) {
          streamingDraftEl = existing;
          return existing;
        }
      }
      if (typeof document === "undefined" || typeof document.createElement !== "function") {
        return null;
      }
      const el = document.createElement("div");
      el.className = "entry msg-line assistant streaming-draft";
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-streaming-draft", "1");
      }
      streamingDraftEl = el;
      return el;
    }

    function scheduleStreamingDraftFrameNow(allowThrottleBody) {
      if (streamingDraftPendingRender) {
        if (!allowThrottleBody) {
          streamingDraftFrameAllowThrottle = false;
        }
        return;
      }
      streamingDraftPendingRender = true;
      streamingDraftFrameAllowThrottle = Boolean(allowThrottleBody);
      const runFrame = () => {
        const allowThrottle = streamingDraftFrameAllowThrottle;
        streamingDraftFrameId = null;
        streamingDraftPendingRender = false;
        streamingDraftFrameAllowThrottle = false;
        renderStreamingDraftNow({ allowThrottleBody: allowThrottle });
      };
      if (typeof requestAnimationFrame === "function") {
        streamingDraftFrameId = requestAnimationFrame(runFrame);
      } else {
        Promise.resolve().then(() => {
          if (!streamingDraftPendingRender) return;
          runFrame();
        });
      }
    }

    function scheduleStreamingDraftTrailing(waitMs) {
      if (streamingDraftThrottleTimer !== null) return;
      if (typeof setTimeout !== "function") {
        scheduleStreamingDraftFrameNow(false);
        return;
      }
      streamingDraftThrottleTimer = setTimeout(() => {
        streamingDraftThrottleTimer = null;
        scheduleStreamingDraftFrameNow(false);
      }, Math.max(1, waitMs));
    }

    function renderStreamingDraftNow(options) {
      if (typeof document === "undefined") return;
      const allowThrottleBody = Boolean(options && options.allowThrottleBody);
      const draft = state.streamingDraft;
      const hasVisibleContent = Boolean(
        draft &&
        ((typeof draft.text === "string" && draft.text.length > 0) ||
          (typeof draft.activeTool === "string" && draft.activeTool.length > 0))
      );
      if (!hasVisibleContent) {
        removeStreamingDraftBubble();
        return;
      }
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return;
      const atBottom = isNearThreadBottom(threadEl);
      if (typeof threadEl.querySelector === "function") {
        const emptyEl = threadEl.querySelector(".thread-empty");
        if (emptyEl) {
          detachNodeFromParent(emptyEl, threadEl);
        }
      }
      const el = ensureStreamingDraftElement(threadEl);
      if (!el) return;
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-streaming-draft", "1");
        if (draft.turnId !== null && draft.turnId !== undefined) {
          el.setAttribute("data-turn-id", String(draft.turnId));
        } else if (typeof el.removeAttribute === "function") {
          el.removeAttribute("data-turn-id");
        }
      }
      const draftText = typeof draft.text === "string" ? draft.text : "";
      const statusText = formatStreamingDraftStatus(draft);
      const bodyEl = typeof el.querySelector === "function"
        ? el.querySelector(".streaming-draft-body")
        : null;
      const statusEl = typeof el.querySelector === "function"
        ? el.querySelector(".streaming-draft-status")
        : null;
      const now = Date.now();
      const textChanged = draftText !== streamingDraftRenderedText;
      const statusChanged = statusText !== streamingDraftRenderedStatus;
      if (bodyEl && statusEl) {
        if (textChanged) {
          const elapsed = streamingDraftLastMarkdownAt > 0
            ? now - streamingDraftLastMarkdownAt
            : STREAMING_DRAFT_RENDER_INTERVAL_MS;
          if (
            allowThrottleBody &&
            elapsed < STREAMING_DRAFT_RENDER_INTERVAL_MS &&
            typeof setTimeout === "function"
          ) {
            scheduleStreamingDraftTrailing(STREAMING_DRAFT_RENDER_INTERVAL_MS - elapsed);
          } else {
            bodyEl.innerHTML = draftText ? renderReportMarkdown(draftText) : "";
            streamingDraftRenderedText = draftText;
            if (draftText.length > 0) {
              streamingDraftLastMarkdownAt = now;
            }
          }
        }
        if (statusChanged) {
          statusEl.textContent = statusText;
          streamingDraftRenderedStatus = statusText;
        }
      } else if (textChanged || statusChanged || streamingDraftRenderedText === null) {
        const elapsed = streamingDraftLastMarkdownAt > 0
          ? now - streamingDraftLastMarkdownAt
          : STREAMING_DRAFT_RENDER_INTERVAL_MS;
        if (
          allowThrottleBody &&
          textChanged &&
          !statusChanged &&
          streamingDraftRenderedText !== null &&
          elapsed < STREAMING_DRAFT_RENDER_INTERVAL_MS &&
          typeof setTimeout === "function"
        ) {
          scheduleStreamingDraftTrailing(STREAMING_DRAFT_RENDER_INTERVAL_MS - elapsed);
        } else {
          el.innerHTML = renderStreamingDraftInnerHtml(draft);
          streamingDraftRenderedText = draftText;
          streamingDraftRenderedStatus = statusText;
          if (textChanged && draftText.length > 0) {
            streamingDraftLastMarkdownAt = now;
          }
        }
      }
      const children = threadEl.children;
      const isLast = Boolean(children && children.length > 0 && children[children.length - 1] === el);
      if (!isLast && typeof threadEl.appendChild === "function") {
        if (children && Array.prototype.indexOf.call(children, el) !== -1) {
          detachNodeFromParent(el, threadEl);
        }
        threadEl.appendChild(el);
      }
      if (atBottom) {
        threadEl.scrollTop = threadEl.scrollHeight;
        updateChatJumpLatestFromScroll(threadEl);
      } else if (textChanged || statusChanged) {
        markChatJumpLatestUnreadIfVisible();
      }
    }

    function scheduleStreamingDraftRender(options) {
      const immediate = Boolean(options && options.immediate);
      const draft = state.streamingDraft;
      if (!draft) {
        scheduleStreamingDraftFrameNow(false);
        return;
      }
      const draftText = typeof draft.text === "string" ? draft.text : "";
      const statusText = formatStreamingDraftStatus(draft);
      const textChanged = draftText !== streamingDraftRenderedText;
      const statusChanged = statusText !== streamingDraftRenderedStatus;
      const isInitialOrFirstText =
        !streamingDraftEl ||
        streamingDraftRenderedText === null ||
        (streamingDraftRenderedText === "" && draftText.length > 0);
      if (immediate || isInitialOrFirstText || !textChanged) {
        scheduleStreamingDraftFrameNow(!isInitialOrFirstText && textChanged);
        return;
      }
      const now = Date.now();
      const elapsed = streamingDraftLastMarkdownAt > 0
        ? now - streamingDraftLastMarkdownAt
        : STREAMING_DRAFT_RENDER_INTERVAL_MS;
      if (elapsed >= STREAMING_DRAFT_RENDER_INTERVAL_MS || typeof setTimeout !== "function") {
        cancelStreamingDraftThrottleTimer();
        scheduleStreamingDraftFrameNow(false);
        return;
      }
      if (statusChanged) {
        scheduleStreamingDraftFrameNow(true);
      }
      scheduleStreamingDraftTrailing(STREAMING_DRAFT_RENDER_INTERVAL_MS - elapsed);
    }

    function syncStreamingDraftFromSession(rawDraft) {
      if (isPlainObject(rawDraft) && typeof rawDraft.text === "string") {
        const turnId = typeof rawDraft.turn_id === "number" && Number.isFinite(rawDraft.turn_id)
          ? rawDraft.turn_id
          : null;
        let activeTool = null;
        if (hasOwn(rawDraft, "active_tool")) {
          if (typeof rawDraft.active_tool === "string" && rawDraft.active_tool.trim().length > 0) {
            activeTool = rawDraft.active_tool.trim();
          }
        } else if (state.streamingDraft && state.streamingDraft.turnId === turnId) {
          activeTool = state.streamingDraft.activeTool;
        }
        state.streamingDraft = {
          turnId,
          text: rawDraft.text,
          activeTool,
        };
        streamingDraftLastMarkdownAt = 0;
        cancelStreamingDraftFrame();
        renderStreamingDraftNow();
      } else if (rawDraft === null) {
        clearStreamingDraft();
      }
    }

    const STREAMING_SHELL_MAX_CHARS = 256 * 1024;
    const STREAMING_SHELL_TRUNCATION_PREFIX = "[...earlier live output truncated...]\n";
    const STREAMING_SHELL_RENDER_INTERVAL_MS = 80;

    function capStreamingShellOutput(text) {
      if (typeof text !== "string" || text.length <= STREAMING_SHELL_MAX_CHARS) {
        return typeof text === "string" ? text : "";
      }
      const keep = Math.max(0, STREAMING_SHELL_MAX_CHARS - STREAMING_SHELL_TRUNCATION_PREFIX.length);
      return STREAMING_SHELL_TRUNCATION_PREFIX + text.slice(text.length - keep);
    }

    function cancelStreamingShellFrame() {
      if (streamingShellThrottleTimer !== null) {
        clearTimeout(streamingShellThrottleTimer);
        streamingShellThrottleTimer = null;
      }
      if (streamingShellFrameId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(streamingShellFrameId);
      }
      streamingShellFrameId = null;
      streamingShellPendingRender = false;
    }

    function removeStreamingShellCard() {
      const threadEl = typeof document !== "undefined"
        ? document.getElementById("conversation-thread")
        : null;
      if (streamingShellEl) {
        detachNodeFromParent(streamingShellEl, threadEl);
        streamingShellEl = null;
      }
      streamingShellRenderedKey = null;
      streamingShellRenderedOutput = "";
      if (threadEl && typeof threadEl.querySelectorAll === "function") {
        for (const el of threadEl.querySelectorAll('[data-streaming-shell="1"]')) {
          detachNodeFromParent(el, threadEl);
        }
      }
      if (threadEl && Array.isArray(threadEl.children)) {
        for (let i = threadEl.children.length - 1; i >= 0; i--) {
          if (isStreamingShellNode(threadEl.children[i])) {
            detachNodeFromParent(threadEl.children[i], threadEl);
          }
        }
      }
    }

    function clearStreamingShell() {
      state.streamingShell = null;
      streamingShellLastRenderAt = 0;
      backgroundActiveShellInFlight = false;
      cancelStreamingShellFrame();
      removeStreamingShellCard();
    }

    function cancelBackgroundShellFrame() {
      if (backgroundShellThrottleTimer !== null) {
        clearTimeout(backgroundShellThrottleTimer);
        backgroundShellThrottleTimer = null;
      }
      if (backgroundShellFrameId !== null && typeof cancelAnimationFrame === "function") {
        cancelAnimationFrame(backgroundShellFrameId);
      }
      backgroundShellFrameId = null;
      backgroundShellPendingRender = false;
    }

    function removeBackgroundShellCard(jobId) {
      const threadEl = typeof document !== "undefined"
        ? document.getElementById("conversation-thread")
        : null;
      const el = backgroundShellEls.get(jobId);
      if (el) {
        detachNodeFromParent(el, threadEl);
        backgroundShellEls.delete(jobId);
      }
      backgroundShellRenderedKeys.delete(jobId);
      backgroundShellRenderedOutputs.delete(jobId);
      if (threadEl && typeof threadEl.querySelectorAll === "function") {
        for (const node of threadEl.querySelectorAll('[data-background-shell="1"]')) {
          if (typeof node.getAttribute === "function" && node.getAttribute("data-shell-job-id") === jobId) {
            detachNodeFromParent(node, threadEl);
          }
        }
      }
    }

    function clearAllBackgroundShells() {
      const threadEl = typeof document !== "undefined"
        ? document.getElementById("conversation-thread")
        : null;
      for (const el of backgroundShellEls.values()) {
        detachNodeFromParent(el, threadEl);
      }
      backgroundShellEls.clear();
      backgroundShellRenderedKeys.clear();
      backgroundShellRenderedOutputs.clear();
      state.backgroundShells.clear();
      killBackgroundShellInFlight.clear();
      backgroundShellLastRenderAt = 0;
      cancelBackgroundShellFrame();
      if (threadEl && typeof threadEl.querySelectorAll === "function") {
        for (const node of threadEl.querySelectorAll('[data-background-shell="1"]')) {
          detachNodeFromParent(node, threadEl);
        }
      }
      if (threadEl && Array.isArray(threadEl.children)) {
        for (let i = threadEl.children.length - 1; i >= 0; i--) {
          if (isBackgroundShellNode(threadEl.children[i])) {
            detachNodeFromParent(threadEl.children[i], threadEl);
          }
        }
      }
    }

    function renderStreamingShellInnerHtml(shell) {
      const quietPill = shell.quiet
        ? '<span class="shell-exit-pill shell-exit-quiet">quiet</span>'
        : "";
      const bgDisabled = !surfaceToken || backgroundActiveShellInFlight;
      const bgLabel = backgroundActiveShellInFlight ? "Moving\u2026" : "Background";
      const bgBtn =
        '<button type="button" class="shell-action-btn shell-bg-btn" data-shell-background="1"' +
        ' title="Move to background so you can keep chatting (Ctrl+B)"' +
        (bgDisabled ? " disabled" : "") + ">" + bgLabel + "</button>";
      const outputHtml = shell.output.length > 0
        ? '<pre class="shell-output shell-output-live">' + escapeHtml(shell.output) + '</pre>'
        : '<pre class="shell-output shell-output-live" hidden></pre>';
      return (
        '<div class="shell-header">' +
          '<span class="shell-cmd">' + escapeHtml(shell.command) + '</span>' +
          '<span class="shell-meta">' +
            quietPill +
            '<span class="shell-exit-pill shell-exit-running">Running\u2026</span>' +
            bgBtn +
          '</span>' +
        '</div>' +
        outputHtml
      );
    }

    function renderBackgroundShellInnerHtml(shell) {
      const quietPill = shell.quiet
        ? '<span class="shell-exit-pill shell-exit-quiet">quiet</span>'
        : "";
      const killing = killBackgroundShellInFlight.has(shell.jobId);
      const killDisabled = !surfaceToken || killing;
      const killLabel = killing ? "Killing\u2026" : "Kill";
      const killBtn =
        '<button type="button" class="shell-action-btn shell-kill-btn" data-shell-kill="' +
        escapeHtml(shell.jobId) +
        '" title="Terminate background shell command"' +
        (killDisabled ? " disabled" : "") + ">" + killLabel + "</button>";
      const outputHtml = shell.output.length > 0
        ? '<pre class="shell-output shell-output-live">' + escapeHtml(shell.output) + '</pre>'
        : '<pre class="shell-output shell-output-live" hidden></pre>';
      return (
        '<div class="shell-header">' +
          '<span class="shell-cmd">' + escapeHtml(shell.command) + '</span>' +
          '<span class="shell-meta">' +
            quietPill +
            '<span class="shell-exit-pill shell-exit-background">Background</span>' +
            killBtn +
          '</span>' +
        '</div>' +
        outputHtml
      );
    }

    function ensureStreamingShellElement(threadEl) {
      if (!threadEl) return null;
      if (streamingShellEl) {
        const inThread = streamingShellEl.parentNode === threadEl ||
          (threadEl.children && Array.prototype.indexOf.call(threadEl.children, streamingShellEl) !== -1);
        if (inThread) {
          return streamingShellEl;
        }
      }
      if (typeof threadEl.querySelector === "function") {
        const existing = threadEl.querySelector('[data-streaming-shell="1"]');
        if (existing) {
          streamingShellEl = existing;
          return existing;
        }
      }
      if (typeof document === "undefined" || typeof document.createElement !== "function") {
        return null;
      }
      const el = document.createElement("div");
      el.id = "streaming-shell-card";
      el.className = "entry entry-shell shell-running shell-streaming";
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-streaming-shell", "1");
      }
      streamingShellEl = el;
      return el;
    }

    function ensureBackgroundShellElement(threadEl, jobId) {
      if (!threadEl || !jobId) return null;
      const cached = backgroundShellEls.get(jobId);
      if (cached) {
        const inThread = cached.parentNode === threadEl ||
          (threadEl.children && Array.prototype.indexOf.call(threadEl.children, cached) !== -1);
        if (inThread) {
          return cached;
        }
      }
      if (typeof threadEl.querySelectorAll === "function") {
        for (const node of threadEl.querySelectorAll('[data-background-shell="1"]')) {
          if (typeof node.getAttribute === "function" && node.getAttribute("data-shell-job-id") === jobId) {
            backgroundShellEls.set(jobId, node);
            return node;
          }
        }
      }
      if (typeof document === "undefined" || typeof document.createElement !== "function") {
        return null;
      }
      const el = document.createElement("div");
      el.className = "entry entry-shell shell-background shell-streaming";
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-background-shell", "1");
        el.setAttribute("data-shell-job-id", jobId);
      }
      backgroundShellEls.set(jobId, el);
      return el;
    }

    function updateShellLiveOutputIncremental(preEl, prevOutput, output) {
      if (!preEl) return;
      if (output.length === 0) {
        preEl.hidden = true;
        preEl.textContent = "";
        return;
      }
      preEl.hidden = false;
      if (output === prevOutput) {
        return;
      }
      if (prevOutput.length > 0 && output.startsWith(prevOutput)) {
        const delta = output.slice(prevOutput.length);
        if (
          preEl.firstChild &&
          preEl.firstChild.nodeType === 3 &&
          typeof preEl.firstChild.appendData === "function"
        ) {
          preEl.firstChild.appendData(delta);
        } else if (typeof document.createTextNode === "function" && typeof preEl.appendChild === "function") {
          preEl.appendChild(document.createTextNode(delta));
        } else {
          preEl.textContent = output;
        }
      } else {
        preEl.textContent = output;
      }
    }

    function updateStreamingShellLiveOutput(preEl, output) {
      updateShellLiveOutputIncremental(preEl, streamingShellRenderedOutput, output);
    }

    function renderStreamingShellNow() {
      if (typeof document === "undefined") return;
      const shell = state.streamingShell;
      if (!shell) {
        removeStreamingShellCard();
        return;
      }
      removePendingShellCard();
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return;
      const atBottom = isNearThreadBottom(threadEl);
      if (typeof threadEl.querySelector === "function") {
        const emptyEl = threadEl.querySelector(".thread-empty");
        if (emptyEl) {
          detachNodeFromParent(emptyEl, threadEl);
        }
      }
      const el = ensureStreamingShellElement(threadEl);
      if (!el) return;
      let prevPreAtBottom = true;
      let prevPreScrollTop = 0;
      const prevPre = typeof el.querySelector === "function"
        ? el.querySelector(".shell-output-live")
        : null;
      if (
        prevPre &&
        typeof prevPre.scrollHeight === "number" &&
        typeof prevPre.scrollTop === "number" &&
        typeof prevPre.clientHeight === "number"
      ) {
        prevPreScrollTop = prevPre.scrollTop;
        prevPreAtBottom = prevPre.scrollHeight - prevPre.scrollTop - prevPre.clientHeight < 40;
      }
      el.id = "streaming-shell-card";
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-streaming-shell", "1");
        if (shell.id !== null && shell.id !== undefined) {
          el.setAttribute("data-shell-id", String(shell.id));
        } else if (typeof el.removeAttribute === "function") {
          el.removeAttribute("data-shell-id");
        }
        if (shell.jobId) {
          el.setAttribute("data-shell-job-id", String(shell.jobId));
        } else if (typeof el.removeAttribute === "function") {
          el.removeAttribute("data-shell-job-id");
        }
      }
      const headerKey =
        String(shell.id === null || shell.id === undefined ? "" : shell.id) +
        "\0" +
        String(shell.jobId || "") +
        "\0" +
        (shell.quiet ? "1" : "0") +
        "\0" +
        (backgroundActiveShellInFlight ? "1" : "0") +
        "\0" +
        shell.command;
      if (streamingShellRenderedKey === headerKey && prevPre) {
        updateStreamingShellLiveOutput(prevPre, shell.output);
        streamingShellRenderedOutput = shell.output;
      } else {
        el.innerHTML = renderStreamingShellInnerHtml(shell);
        streamingShellRenderedKey = headerKey;
        streamingShellRenderedOutput = shell.output;
      }
      const children = threadEl.children;
      const isLast = Boolean(children && children.length > 0 && children[children.length - 1] === el);
      if (!isLast && typeof threadEl.appendChild === "function") {
        if (children && Array.prototype.indexOf.call(children, el) !== -1) {
          detachNodeFromParent(el, threadEl);
        }
        threadEl.appendChild(el);
      }
      if (typeof el.querySelector === "function") {
        const nextPre = el.querySelector(".shell-output-live");
        if (nextPre && typeof nextPre.scrollHeight === "number") {
          nextPre.scrollTop = prevPreAtBottom ? nextPre.scrollHeight : prevPreScrollTop;
        }
      }
      if (atBottom) {
        threadEl.scrollTop = threadEl.scrollHeight;
        updateChatJumpLatestFromScroll(threadEl);
      } else {
        markChatJumpLatestUnreadIfVisible();
      }
    }

    function renderBackgroundShellNow(jobId) {
      if (typeof document === "undefined") return;
      const shell = state.backgroundShells.get(jobId);
      if (!shell) {
        removeBackgroundShellCard(jobId);
        return;
      }
      const threadEl = document.getElementById("conversation-thread");
      if (!threadEl) return;
      const atBottom = isNearThreadBottom(threadEl);
      if (typeof threadEl.querySelector === "function") {
        const emptyEl = threadEl.querySelector(".thread-empty");
        if (emptyEl) {
          detachNodeFromParent(emptyEl, threadEl);
        }
      }
      const el = ensureBackgroundShellElement(threadEl, jobId);
      if (!el) return;
      let prevPreAtBottom = true;
      let prevPreScrollTop = 0;
      const prevPre = typeof el.querySelector === "function"
        ? el.querySelector(".shell-output-live")
        : null;
      if (
        prevPre &&
        typeof prevPre.scrollHeight === "number" &&
        typeof prevPre.scrollTop === "number" &&
        typeof prevPre.clientHeight === "number"
      ) {
        prevPreScrollTop = prevPre.scrollTop;
        prevPreAtBottom = prevPre.scrollHeight - prevPre.scrollTop - prevPre.clientHeight < 40;
      }
      el.className = "entry entry-shell shell-background shell-streaming";
      if (typeof el.removeAttribute === "function") {
        el.removeAttribute("data-streaming-shell");
      }
      if (el.id === "streaming-shell-card") {
        el.id = "";
      }
      if (typeof el.setAttribute === "function") {
        el.setAttribute("data-background-shell", "1");
        el.setAttribute("data-shell-job-id", shell.jobId);
        if (shell.id !== null && shell.id !== undefined) {
          el.setAttribute("data-shell-id", String(shell.id));
        }
      }
      const killing = killBackgroundShellInFlight.has(shell.jobId);
      const headerKey =
        String(shell.id === null || shell.id === undefined ? "" : shell.id) +
        "\0" +
        shell.jobId +
        "\0" +
        (shell.quiet ? "1" : "0") +
        "\0" +
        (killing ? "1" : "0") +
        "\0" +
        shell.command;
      const prevRenderedKey = backgroundShellRenderedKeys.get(jobId);
      const prevRenderedOutput = backgroundShellRenderedOutputs.get(jobId) || "";
      if (prevRenderedKey === headerKey && prevPre) {
        updateShellLiveOutputIncremental(prevPre, prevRenderedOutput, shell.output);
        backgroundShellRenderedOutputs.set(jobId, shell.output);
      } else {
        el.innerHTML = renderBackgroundShellInnerHtml(shell);
        backgroundShellRenderedKeys.set(jobId, headerKey);
        backgroundShellRenderedOutputs.set(jobId, shell.output);
      }
      const children = threadEl.children;
      const inThread = el.parentNode === threadEl ||
        Boolean(children && Array.prototype.indexOf.call(children, el) !== -1);
      if (!inThread && typeof threadEl.appendChild === "function") {
        threadEl.appendChild(el);
      }
      if (typeof el.querySelector === "function") {
        const nextPre = el.querySelector(".shell-output-live");
        if (nextPre && typeof nextPre.scrollHeight === "number") {
          nextPre.scrollTop = prevPreAtBottom ? nextPre.scrollHeight : prevPreScrollTop;
        }
      }
      if (atBottom) {
        threadEl.scrollTop = threadEl.scrollHeight;
        updateChatJumpLatestFromScroll(threadEl);
      }
    }

    function renderAllBackgroundShellsNow() {
      for (const jobId of state.backgroundShells.keys()) {
        renderBackgroundShellNow(jobId);
      }
    }

    function scheduleBackgroundShellFrameNow() {
      if (typeof requestAnimationFrame === "function") {
        backgroundShellFrameId = requestAnimationFrame(() => {
          backgroundShellFrameId = null;
          backgroundShellPendingRender = false;
          backgroundShellLastRenderAt = Date.now();
          renderAllBackgroundShellsNow();
        });
      } else {
        Promise.resolve().then(() => {
          if (!backgroundShellPendingRender) return;
          backgroundShellPendingRender = false;
          backgroundShellLastRenderAt = Date.now();
          renderAllBackgroundShellsNow();
        });
      }
    }

    function scheduleBackgroundShellRender() {
      if (backgroundShellPendingRender) return;
      backgroundShellPendingRender = true;
      const now = Date.now();
      const elapsed = backgroundShellLastRenderAt > 0 ? now - backgroundShellLastRenderAt : STREAMING_SHELL_RENDER_INTERVAL_MS;
      if (elapsed >= STREAMING_SHELL_RENDER_INTERVAL_MS || typeof setTimeout !== "function") {
        scheduleBackgroundShellFrameNow();
      } else {
        const waitMs = Math.max(1, STREAMING_SHELL_RENDER_INTERVAL_MS - elapsed);
        backgroundShellThrottleTimer = setTimeout(() => {
          backgroundShellThrottleTimer = null;
          if (!backgroundShellPendingRender) return;
          scheduleBackgroundShellFrameNow();
        }, waitMs);
      }
    }

    function findBackgroundShellByPayload(payload) {
      if (!isPlainObject(payload)) return null;
      if (typeof payload.job_id === "string" && payload.job_id && state.backgroundShells.has(payload.job_id)) {
        return state.backgroundShells.get(payload.job_id);
      }
      if (typeof payload.id === "number" && Number.isFinite(payload.id)) {
        for (const bg of state.backgroundShells.values()) {
          if (bg.id === payload.id) return bg;
        }
      }
      return null;
    }

    function transitionStreamingShellToBackground(jobId, payload) {
      const p = isPlainObject(payload) ? payload : {};
      const resolvedJobId =
        (typeof jobId === "string" && jobId)
          ? jobId
          : ((typeof p.job_id === "string" && p.job_id)
            ? p.job_id
            : (state.streamingShell && state.streamingShell.jobId
              ? state.streamingShell.jobId
              : (typeof p.id === "number" && Number.isFinite(p.id) ? "sh-" + String(p.id) : null)));
      if (!resolvedJobId) return;

      const fg = state.streamingShell;
      const fgMatches = Boolean(
        fg &&
        (
          (fg.jobId && fg.jobId === resolvedJobId) ||
          (typeof p.id === "number" && Number.isFinite(p.id) && fg.id === p.id) ||
          (!fg.jobId && typeof p.id !== "number")
        )
      );

      if (state.backgroundShells.has(resolvedJobId)) {
        const existing = state.backgroundShells.get(resolvedJobId);
        if (!existing.command && typeof p.command === "string" && p.command) {
          existing.command = p.command;
        }
        if (existing.id === null && typeof p.id === "number" && Number.isFinite(p.id)) {
          existing.id = p.id;
        }
        if (fgMatches) {
          clearStreamingShell();
        }
        renderBackgroundShellNow(resolvedJobId);
        updateWorkingState();
        updateComposerMode();
        return;
      }

      if (fgMatches) {
        const bgShell = {
          id: fg.id !== null ? fg.id : (typeof p.id === "number" && Number.isFinite(p.id) ? p.id : null),
          jobId: resolvedJobId,
          command: fg.command || (typeof p.command === "string" ? p.command : ""),
          output: fg.output || "",
          quiet: typeof fg.quiet === "boolean" ? fg.quiet : Boolean(p.quiet),
        };
        const reusedEl = streamingShellEl;
        streamingShellEl = null;
        streamingShellRenderedKey = null;
        streamingShellRenderedOutput = "";
        state.streamingShell = null;
        streamingShellLastRenderAt = 0;
        backgroundActiveShellInFlight = false;
        cancelStreamingShellFrame();
        if (reusedEl) {
          backgroundShellEls.set(resolvedJobId, reusedEl);
          backgroundShellRenderedKeys.delete(resolvedJobId);
          backgroundShellRenderedOutputs.delete(resolvedJobId);
        }
        state.backgroundShells.set(resolvedJobId, bgShell);
        renderBackgroundShellNow(resolvedJobId);
      } else {
        const bgShell = {
          id: typeof p.id === "number" && Number.isFinite(p.id) ? p.id : null,
          jobId: resolvedJobId,
          command: typeof p.command === "string" ? p.command : "",
          output: typeof p.output === "string" ? capStreamingShellOutput(p.output) : "",
          quiet: Boolean(p.quiet),
        };
        state.backgroundShells.set(resolvedJobId, bgShell);
        renderBackgroundShellNow(resolvedJobId);
      }
      updateWorkingState();
      updateComposerMode();
    }

    function syncBackgroundShellsFromSession(rawList) {
      if (!Array.isArray(rawList)) return;
      const nextIds = new Set();
      for (const raw of rawList) {
        if (!isPlainObject(raw) || typeof raw.command !== "string" || typeof raw.output !== "string") {
          continue;
        }
        const id = typeof raw.id === "number" && Number.isFinite(raw.id) ? raw.id : null;
        const jobId = (typeof raw.job_id === "string" && raw.job_id)
          ? raw.job_id
          : (id !== null ? "sh-" + String(id) : null);
        if (!jobId) continue;
        nextIds.add(jobId);
        const quiet = Boolean(raw.quiet);
        const cappedOutput = capStreamingShellOutput(raw.output);
        if (
          state.streamingShell &&
          ((state.streamingShell.jobId && state.streamingShell.jobId === jobId) ||
            (id !== null && state.streamingShell.id === id))
        ) {
          transitionStreamingShellToBackground(jobId, raw);
        }
        const existing = state.backgroundShells.get(jobId);
        if (existing && existing.output.length > cappedOutput.length) {
          if (!existing.command && raw.command) {
            existing.command = raw.command;
            renderBackgroundShellNow(jobId);
          }
          continue;
        }
        state.backgroundShells.set(jobId, {
          id,
          jobId,
          command: raw.command,
          output: cappedOutput,
          quiet,
        });
        renderBackgroundShellNow(jobId);
      }
      for (const existingJobId of Array.from(state.backgroundShells.keys())) {
        if (!nextIds.has(existingJobId)) {
          state.backgroundShells.delete(existingJobId);
          killBackgroundShellInFlight.delete(existingJobId);
          removeBackgroundShellCard(existingJobId);
        }
      }
    }

    function canBackgroundActiveShell() {
      return Boolean(state.streamingShell && !backgroundActiveShellInFlight && surfaceToken);
    }

    async function backgroundActiveShell() {
      if (!state.streamingShell || backgroundActiveShellInFlight || !surfaceToken || typeof fetch !== "function") {
        return false;
      }
      const reqGen = surfaceSwitchGeneration;
      backgroundActiveShellInFlight = true;
      renderStreamingShellNow();
      try {
        const res = await authFetch("/api/session/shell/background", {
          method: "POST",
        });
        if (reqGen !== surfaceSwitchGeneration || !res) {
          return false;
        }
        if (res.status === 403) {
          clearSurfaceToken();
          return false;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/session/shell/background");
          if (reqGen !== surfaceSwitchGeneration) return false;
          if (res.status !== 409 && typeof showStatusToast === "function") {
            showStatusToast(errMsg);
          }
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
        const jobId = isPlainObject(data) && typeof data.job_id === "string" && data.job_id
          ? data.job_id
          : (state.streamingShell && state.streamingShell.jobId ? state.streamingShell.jobId : null);
        if (jobId) {
          transitionStreamingShellToBackground(jobId, { job_id: jobId });
        }
        return true;
      } catch (err) {
        if (reqGen === surfaceSwitchGeneration && typeof showStatusToast === "function") {
          showStatusToast("Failed to background shell command: " + (err && err.message ? err.message : String(err)));
        }
        return false;
      } finally {
        if (reqGen === surfaceSwitchGeneration) {
          backgroundActiveShellInFlight = false;
          if (state.streamingShell) {
            renderStreamingShellNow();
          }
        }
      }
    }

    async function killBackgroundShell(jobId, _btnEl) {
      if (!jobId || killBackgroundShellInFlight.has(jobId) || !surfaceToken || typeof fetch !== "function") {
        return false;
      }
      const reqGen = surfaceSwitchGeneration;
      killBackgroundShellInFlight.add(jobId);
      renderBackgroundShellNow(jobId);
      const route = "/api/session/shell/" + encodeURIComponent(jobId) + "/kill";
      try {
        const res = await authFetch(route, {
          method: "POST",
        });
        if (reqGen !== surfaceSwitchGeneration || !res) {
          return false;
        }
        if (res.status === 403) {
          clearSurfaceToken();
          return false;
        }
        if (res.status === 404) {
          state.backgroundShells.delete(jobId);
          killBackgroundShellInFlight.delete(jobId);
          removeBackgroundShellCard(jobId);
          refreshAfterTurnEnd();
          return false;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, route);
          if (reqGen !== surfaceSwitchGeneration) return false;
          killBackgroundShellInFlight.delete(jobId);
          renderBackgroundShellNow(jobId);
          if (typeof showStatusToast === "function") {
            showStatusToast(errMsg);
          }
          return false;
        }
        return true;
      } catch (err) {
        if (reqGen === surfaceSwitchGeneration) {
          killBackgroundShellInFlight.delete(jobId);
          renderBackgroundShellNow(jobId);
          if (typeof showStatusToast === "function") {
            showStatusToast("Failed to kill background shell: " + (err && err.message ? err.message : String(err)));
          }
        }
        return false;
      }
    }

    function scheduleStreamingShellFrameNow() {
      if (typeof requestAnimationFrame === "function") {
        streamingShellFrameId = requestAnimationFrame(() => {
          streamingShellFrameId = null;
          streamingShellPendingRender = false;
          streamingShellLastRenderAt = Date.now();
          renderStreamingShellNow();
        });
      } else {
        Promise.resolve().then(() => {
          if (!streamingShellPendingRender) return;
          streamingShellPendingRender = false;
          streamingShellLastRenderAt = Date.now();
          renderStreamingShellNow();
        });
      }
    }

    function scheduleStreamingShellRender() {
      if (streamingShellPendingRender) return;
      streamingShellPendingRender = true;
      const now = Date.now();
      const elapsed = streamingShellLastRenderAt > 0 ? now - streamingShellLastRenderAt : STREAMING_SHELL_RENDER_INTERVAL_MS;
      if (elapsed >= STREAMING_SHELL_RENDER_INTERVAL_MS || typeof setTimeout !== "function") {
        scheduleStreamingShellFrameNow();
      } else {
        const waitMs = Math.max(1, STREAMING_SHELL_RENDER_INTERVAL_MS - elapsed);
        streamingShellThrottleTimer = setTimeout(() => {
          streamingShellThrottleTimer = null;
          if (!streamingShellPendingRender) return;
          scheduleStreamingShellFrameNow();
        }, waitMs);
      }
    }

    function syncStreamingShellFromSession(rawShell) {
      if (
        isPlainObject(rawShell) &&
        typeof rawShell.command === "string" &&
        typeof rawShell.output === "string"
      ) {
        const id = typeof rawShell.id === "number" && Number.isFinite(rawShell.id)
          ? rawShell.id
          : null;
        const jobId = typeof rawShell.job_id === "string" && rawShell.job_id
          ? rawShell.job_id
          : (id !== null ? "sh-" + String(id) : null);
        const quiet = Boolean(rawShell.quiet);
        const cappedOutput = capStreamingShellOutput(rawShell.output);
        if (
          state.streamingShell &&
          id !== null &&
          state.streamingShell.id === id &&
          state.streamingShell.output.length > cappedOutput.length
        ) {
          if (!state.streamingShell.command && rawShell.command) {
            state.streamingShell.command = rawShell.command;
            scheduleStreamingShellRender();
          }
          if (!state.streamingShell.jobId && jobId) {
            state.streamingShell.jobId = jobId;
          }
          return;
        }
        removePendingShellCard();
        removeQueuedShellCard(rawShell.command);
        state.streamingShell = {
          id,
          jobId,
          command: rawShell.command,
          output: cappedOutput,
          quiet,
        };
        streamingShellLastRenderAt = 0;
        cancelStreamingShellFrame();
        renderStreamingShellNow();
      } else if (rawShell === null) {
        clearStreamingShell();
      }
    }

    function handleStreamShellStart(payload) {
      if (!isPlainObject(payload) || typeof payload.command !== "string") return;
      const id = typeof payload.id === "number" && Number.isFinite(payload.id)
        ? payload.id
        : null;
      const jobId = typeof payload.job_id === "string" && payload.job_id
        ? payload.job_id
        : (id !== null ? "sh-" + String(id) : null);
      const quiet = Boolean(payload.quiet);
      removePendingShellCard();
      removeQueuedShellCard(payload.command);
      state.streamingShell = {
        id,
        jobId,
        command: payload.command,
        output: "",
        quiet,
      };
      streamingShellLastRenderAt = 0;
      backgroundActiveShellInFlight = false;
      cancelStreamingShellFrame();
      renderStreamingShellNow();
    }

    function handleStreamShellBackgrounded(payload) {
      if (!isPlainObject(payload)) return;
      transitionStreamingShellToBackground(payload.job_id, payload);
    }

    function handleStreamShellDelta(payload) {
      if (!isPlainObject(payload) || typeof payload.chunk !== "string" || payload.chunk.length === 0) return;
      const bg = findBackgroundShellByPayload(payload);
      if (bg) {
        bg.output = capStreamingShellOutput(bg.output + payload.chunk);
        scheduleBackgroundShellRender();
        return;
      }
      const id = typeof payload.id === "number" && Number.isFinite(payload.id)
        ? payload.id
        : (state.streamingShell ? state.streamingShell.id : null);
      const jobId = typeof payload.job_id === "string" && payload.job_id
        ? payload.job_id
        : (state.streamingShell && state.streamingShell.jobId
          ? state.streamingShell.jobId
          : (id !== null ? "sh-" + String(id) : null));
      if (
        !state.streamingShell ||
        (id !== null && state.streamingShell.id !== null && state.streamingShell.id !== id)
      ) {
        state.streamingShell = {
          id,
          jobId,
          command: "",
          output: "",
          quiet: false,
        };
        streamingShellLastRenderAt = 0;
      } else {
        if (id !== null && state.streamingShell.id === null) {
          state.streamingShell.id = id;
        }
        if (jobId && !state.streamingShell.jobId) {
          state.streamingShell.jobId = jobId;
        }
      }
      state.streamingShell.output = capStreamingShellOutput(state.streamingShell.output + payload.chunk);
      scheduleStreamingShellRender();
    }

    function handleStreamShellEnd(payload) {
      const bg = findBackgroundShellByPayload(payload);
      if (bg) {
        state.backgroundShells.delete(bg.jobId);
        killBackgroundShellInFlight.delete(bg.jobId);
        removeBackgroundShellCard(bg.jobId);
        refreshAfterTurnEnd();
        if (typeof refreshGitChangesCount === "function") {
          refreshGitChangesCount();
        }
        return;
      }
      const id = isPlainObject(payload) && typeof payload.id === "number" && Number.isFinite(payload.id)
        ? payload.id
        : null;
      const jobId = isPlainObject(payload) && typeof payload.job_id === "string" && payload.job_id
        ? payload.job_id
        : null;
      if (
        state.streamingShell &&
        (
          (jobId !== null && state.streamingShell.jobId !== null && state.streamingShell.jobId === jobId) ||
          id === null ||
          state.streamingShell.id === null ||
          state.streamingShell.id === id
        )
      ) {
        clearStreamingShell();
      }
      removePendingShellCard();
      refreshAfterTurnEnd();
      if (typeof refreshGitChangesCount === "function") {
        refreshGitChangesCount();
      }
    }

    function parseSseJson(event) {
      if (!event || typeof event.data !== "string") return null;
      try {
        const parsed = JSON.parse(event.data);
        return isPlainObject(parsed) ? parsed : null;
      } catch (_) {
        return null;
      }
    }

    function handleStreamTurnStart(payload) {
      const turnId = isPlainObject(payload) && typeof payload.turn_id === "number" && Number.isFinite(payload.turn_id)
        ? payload.turn_id
        : null;
      state.streamingDraft = {
        turnId,
        text: "",
        activeTool: null,
      };
      streamingDraftLastMarkdownAt = 0;
      cancelStreamingDraftFrame();
      removeStreamingDraftBubble();
    }

    function handleStreamTextDelta(payload) {
      if (!isPlainObject(payload)) return;
      const turnId = typeof payload.turn_id === "number" && Number.isFinite(payload.turn_id)
        ? payload.turn_id
        : (state.streamingDraft ? state.streamingDraft.turnId : null);
      if (
        !state.streamingDraft ||
        (turnId !== null && state.streamingDraft.turnId !== null && state.streamingDraft.turnId !== turnId)
      ) {
        state.streamingDraft = {
          turnId,
          text: "",
          activeTool: null,
        };
        streamingDraftLastMarkdownAt = 0;
      } else if (turnId !== null && state.streamingDraft.turnId === null) {
        state.streamingDraft.turnId = turnId;
      }
      if (typeof payload.text === "string") {
        state.streamingDraft.text = payload.text;
        state.streamingDraft.activeTool = null;
      } else if (typeof payload.delta === "string") {
        state.streamingDraft.text += payload.delta;
        state.streamingDraft.activeTool = null;
      }
      scheduleStreamingDraftRender();
    }

    function handleStreamToolStart(payload) {
      if (!isPlainObject(payload)) return;
      const tool = typeof payload.tool === "string" ? payload.tool.trim() : "";
      if (!tool) return;
      const turnId = typeof payload.turn_id === "number" && Number.isFinite(payload.turn_id)
        ? payload.turn_id
        : (state.streamingDraft ? state.streamingDraft.turnId : null);
      if (
        !state.streamingDraft ||
        (turnId !== null && state.streamingDraft.turnId !== null && state.streamingDraft.turnId !== turnId)
      ) {
        state.streamingDraft = {
          turnId,
          text: "",
          activeTool: tool,
        };
        streamingDraftLastMarkdownAt = 0;
      } else {
        if (turnId !== null && state.streamingDraft.turnId === null) {
          state.streamingDraft.turnId = turnId;
        }
        state.streamingDraft.activeTool = tool;
      }
      scheduleStreamingDraftRender({ immediate: true });
    }

    async function fetchSessionEventsOnce() {
      if (pollingStopped || typeof fetch !== "function") return;
      const reqGen = surfaceSwitchGeneration;
      const url = "/api/session/events?after=" + encodeURIComponent(String(lastSeqSeen)) + "&wait_ms=0";
      let res;
      try {
        res = await fetchWithRetry(url);
      } catch (err) {
        if (pollingStopped || reqGen !== surfaceSwitchGeneration) return;
        appendConversationError("Failed to fetch /api/session/events: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || !res || res.status === 403 || pollingStopped) return;
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/session/events");
        if (reqGen !== surfaceSwitchGeneration) return;
        appendConversationError(errMsg);
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        appendConversationError("/api/session/events returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      const validationErr = validateEvents(data);
      if (validationErr) {
        appendConversationError(validationErr);
        return;
      }
      applyLogEntries(data.entries, { isReplay: false });
      if (data.last_seq > lastSeqSeen) {
        lastSeqSeen = data.last_seq;
      }
      initialEventsLoaded = true;
    }

    async function refreshAfterTurnEnd() {
      if (pollingStopped || typeof fetch !== "function") return;
      const reqGen = surfaceSwitchGeneration;
      if (streamingDraftTurnEndRefreshInFlight && streamingDraftTurnEndRefreshGeneration === reqGen) {
        streamingDraftTurnEndRefreshNeeded = true;
        return;
      }
      streamingDraftTurnEndRefreshInFlight = true;
      streamingDraftTurnEndRefreshGeneration = reqGen;
      try {
        do {
          streamingDraftTurnEndRefreshNeeded = false;
          await Promise.all([
            fetchSessionEventsOnce(),
            refreshSessionState(),
          ]);
        } while (streamingDraftTurnEndRefreshNeeded && !pollingStopped && reqGen === surfaceSwitchGeneration);
      } finally {
        if (streamingDraftTurnEndRefreshGeneration === reqGen) {
          streamingDraftTurnEndRefreshInFlight = false;
          streamingDraftTurnEndRefreshGeneration = null;
        }
      }
    }

    function handleStreamTurnEnd(payload) {
      const turnId = isPlainObject(payload) && typeof payload.turn_id === "number" && Number.isFinite(payload.turn_id)
        ? payload.turn_id
        : null;
      if (
        state.streamingDraft &&
        (turnId === null || state.streamingDraft.turnId === null || state.streamingDraft.turnId === turnId)
      ) {
        clearStreamingDraft();
      }
      refreshAfterTurnEnd();
      if (typeof refreshGitChangesCount === "function") {
        refreshGitChangesCount();
      }
    }

    function buildSessionStreamUrl() {
      const base = surfaceToken
        ? "/api/session/stream?token=" + encodeURIComponent(surfaceToken)
        : "/api/session/stream";
      return apiUrl(base);
    }

    function disconnectSessionStream() {
      if (sessionStreamReconnectTimer !== null) {
        clearTimeout(sessionStreamReconnectTimer);
        sessionStreamReconnectTimer = null;
      }
      if (sessionStreamSource) {
        const es = sessionStreamSource;
        sessionStreamSource = null;
        if (typeof es.close === "function") {
          es.close();
        }
      }
    }

    function connectSessionStream() {
      if (pollingStopped || typeof EventSource === "undefined") {
        return null;
      }
      if (sessionStreamSource && sessionStreamSource.readyState !== 2) {
        return sessionStreamSource;
      }
      if (sessionStreamReconnectTimer !== null) {
        clearTimeout(sessionStreamReconnectTimer);
        sessionStreamReconnectTimer = null;
      }
      const streamGen = surfaceSwitchGeneration;
      const es = new EventSource(buildSessionStreamUrl());
      sessionStreamSource = es;
      const bindListener = (name, fn) => {
        if (typeof es.addEventListener === "function") {
          es.addEventListener(name, fn);
        }
      };
      bindListener("open", () => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        const wasReconnect = sessionStreamReconnectAttempt > 0;
        sessionStreamReconnectAttempt = 0;
        if (wasReconnect && !pollingStopped) {
          refreshSessionState();
          fetchSessionEventsOnce();
        }
      });
      bindListener("turn_start", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamTurnStart(parseSseJson(event));
      });
      bindListener("text_delta", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamTextDelta(parseSseJson(event));
      });
      bindListener("tool_start", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamToolStart(parseSseJson(event));
      });
      bindListener("turn_end", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamTurnEnd(parseSseJson(event));
      });
      bindListener("shell_start", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamShellStart(parseSseJson(event));
      });
      bindListener("shell_delta", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamShellDelta(parseSseJson(event));
      });
      bindListener("shell_backgrounded", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamShellBackgrounded(parseSseJson(event));
      });
      bindListener("shell_end", (event) => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        handleStreamShellEnd(parseSseJson(event));
      });
      bindListener("peer_links_updated", () => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        if (typeof refreshSessionState === "function" && !pollingStopped) {
          refreshSessionState();
        }
      });
      bindListener("error", () => {
        if (sessionStreamSource !== es || streamGen !== surfaceSwitchGeneration) return;
        sessionStreamSource = null;
        if (typeof es.close === "function") {
          es.close();
        }
        if (pollingStopped) return;
        const delay = STREAM_RECONNECT_DELAYS_MS[
          Math.min(sessionStreamReconnectAttempt, STREAM_RECONNECT_DELAYS_MS.length - 1)
        ];
        sessionStreamReconnectAttempt += 1;
        sessionStreamReconnectTimer = setTimeout(() => {
          sessionStreamReconnectTimer = null;
          if (!pollingStopped && streamGen === surfaceSwitchGeneration) {
            connectSessionStream();
          }
        }, delay);
      });
      return es;
    }

    function insertEntryHtml(threadEl, seq, html) {
      if (!threadEl) return null;
      const emptyEl = threadEl.querySelector(".thread-empty");
      if (emptyEl) emptyEl.remove();
      const tpl = document.createElement("template");
      tpl.innerHTML = html.trim();
      const node = tpl.content.firstElementChild;
      if (!node) return null;
      const children = threadEl.children;
      if (typeof seq === "number" && Number.isFinite(seq)) {
        for (let i = children.length - 1; i >= 0; i--) {
          if (isEphemeralStreamNode(children[i])) continue;
          const rawSeq = typeof children[i].getAttribute === "function"
            ? children[i].getAttribute("data-seq")
            : null;
          const existingSeq = rawSeq !== null && rawSeq !== "" ? Number(rawSeq) : NaN;
          if (Number.isFinite(existingSeq) && existingSeq <= seq) {
            if (i === children.length - 1) {
              threadEl.appendChild(node);
            } else {
              threadEl.insertBefore(node, children[i + 1]);
            }
            return node;
          }
        }
        for (let i = 0; i < children.length; i++) {
          if (isEphemeralStreamNode(children[i])) continue;
          const rawSeq = typeof children[i].getAttribute === "function"
            ? children[i].getAttribute("data-seq")
            : null;
          const existingSeq = rawSeq !== null && rawSeq !== "" ? Number(rawSeq) : NaN;
          if (Number.isFinite(existingSeq)) {
            threadEl.insertBefore(node, children[i]);
            return node;
          }
        }
      }
      const ephemeralNode = children.length > 0 && isEphemeralStreamNode(children[children.length - 1])
        ? children[children.length - 1]
        : null;
      if (ephemeralNode && typeof threadEl.insertBefore === "function") {
        threadEl.insertBefore(node, ephemeralNode);
        return node;
      }
      threadEl.appendChild(node);
      return node;
    }

    function insertActivityEntryHtml(activityEl, seq, html, reply) {
      if (!activityEl) return null;
      const emptyEl = activityEl.querySelector(".thread-empty");
      if (emptyEl) emptyEl.remove();
      const tpl = document.createElement("template");
      tpl.innerHTML = html.trim();
      const node = tpl.content.firstElementChild;
      if (!node) return null;
      const children = activityEl.children;
      let startIndex = 0;
      if (reply && reply.headingEl) {
        const headingIdx = Array.prototype.indexOf.call(children, reply.headingEl);
        if (headingIdx !== -1) {
          startIndex = headingIdx + 1;
        }
      }
      if (typeof seq === "number" && Number.isFinite(seq)) {
        for (let i = startIndex; i < children.length; i++) {
          if (reply && reply.headingEl && children[i].hasAttribute && children[i].hasAttribute("data-activity-reply")) {
            activityEl.insertBefore(node, children[i]);
            return node;
          }
          const rawSeq = children[i].getAttribute("data-seq");
          const existingSeq = rawSeq !== null && rawSeq !== "" ? Number(rawSeq) : NaN;
          if (Number.isFinite(existingSeq) && existingSeq <= seq) {
            activityEl.insertBefore(node, children[i]);
            return node;
          }
        }
        activityEl.appendChild(node);
        return node;
      }
      if (startIndex < children.length) {
        activityEl.insertBefore(node, children[startIndex]);
        return node;
      }
      activityEl.appendChild(node);
      return node;
    }

    function applyLogEntries(entries, options) {
      const isReplay = Boolean(options && options.isReplay);
      const isPrepend = Boolean(options && options.prepend);
      if (isReplay && !isPrepend) {
        mergePersistedShellHistoryIntoComposer();
      }
      const wasBusyBeforeReplay = isReplay && !isPrepend && sessionBusy;
      const threadEl = document.getElementById("conversation-thread");
      const activityEl = document.getElementById("activity");
      const atBottom = threadEl
        ? threadEl.scrollHeight - threadEl.scrollTop - threadEl.clientHeight < 40
        : false;
      const activityAtTop = activityEl ? activityEl.scrollTop < 40 : false;
      const sorted = entries.slice().sort((a, b) => {
        const sa = isPlainObject(a) && typeof a.seq === "number" ? a.seq : Number.MAX_SAFE_INTEGER;
        const sb = isPlainObject(b) && typeof b.seq === "number" ? b.seq : Number.MAX_SAFE_INTEGER;
        return sa - sb;
      });
      for (const entry of sorted) {
        const cancelledTarget = extractQueuedCancelledTargetSeq(entry);
        if (cancelledTarget !== null) {
          cancelledQueuedSeqs.add(cancelledTarget);
        }
        if (
          isPlainObject(entry) &&
          entry.kind === "approval_answered" &&
          typeof entry.id === "string" &&
          entry.id &&
          (entry.answer === "yes" || entry.answer === "no")
        ) {
          answeredApprovalIds.set(entry.id, entry.answer);
        }
      }
      let batchReply = null;
      const batchOpenTools = isPrepend ? new Map() : openToolsByName;
      const batchQueuedReplies = [];
      const getReplyForEntry = (ts) => {
        if (!isPrepend) {
          return ensureActiveReply(ts);
        }
        if (!batchReply) {
          batchReply = createReply("", ts, null);
        }
        return batchReply;
      };
      let sawDecision = false;
      let sawRunsTrigger = false;
      let sawGitChangeTrigger = false;
      let sawPeerLinkTrigger = false;
      let sawPendingApproval = false;
      let sawActivityEntry = false;
      let sawNewThreadEntry = false;
      let lastPrependedThreadNode = null;
      for (const entry of sorted) {
        const hasValidSeq = isPlainObject(entry) && typeof entry.seq === "number" && Number.isFinite(entry.seq);
        if (hasValidSeq) {
          if (seenSeqs.has(entry.seq)) continue;
          seenSeqs.add(entry.seq);
          if (entry.seq > lastSeqSeen) lastSeqSeen = entry.seq;
        }

        if (isQueuedCancelledEntry(entry)) {
          const targetSeq = extractQueuedCancelledTargetSeq(entry);
          if (targetSeq !== null) {
            cancelledQueuedSeqs.add(targetSeq);
            markQueuedCardCancelled(threadEl, targetSeq, null);
            if (!isPrepend) {
              removeSeqFromQueuedTracking(targetSeq);
              updateWorkingState();
            }
          }
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "tool_started" && typeof entry.name === "string" && hasOwn(entry, "input") && hasValidSeq && isTimestamp(entry.ts)) {
          const reply = getReplyForEntry(entry.ts);
          ensureActivityHeading(activityEl, reply, entry.seq);
          if (!batchOpenTools.has(entry.name)) batchOpenTools.set(entry.name, []);
          batchOpenTools.get(entry.name).push({ seq: entry.seq, input: entry.input, reply });
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          sawActivityEntry = true;
          reply.toolEntries.push(entry);
          reply.latestToolLabel = formatWorkingToolLabel(entry);
          syncReplySummary(threadEl, reply, entry.seq);
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "tool_finished" && typeof entry.name === "string" && typeof entry.summary === "string" && typeof entry.is_error === "boolean" && isValidOptionalAttachments(entry) && hasValidSeq && isTimestamp(entry.ts)) {
          if (!isPrepend && !isReplay && (entry.name === "blyte" || entry.name === "publish" || entry.name === "land")) {
            sawRunsTrigger = true;
          }
          if (!isPrepend && !isReplay && entry.name === "tell" && !entry.is_error) {
            sawPeerLinkTrigger = true;
          }
          const queue = batchOpenTools.get(entry.name);
          if (queue && queue.length > 0) {
            const started = queue.shift();
            if (activityEl) {
              const startedEl = activityEl.querySelector('[data-seq="' + String(started.seq) + '"]');
              if (startedEl) {
                const statusEl = startedEl.querySelector(".tool-status");
                if (statusEl) {
                  const status = resolveToolStatus(entry.name, started.input, entry);
                  statusEl.className = "tool-status " + status.className;
                  statusEl.textContent = status.label;
                }
                const previewsHtml = renderToolScreenshotPreviews(entry.attachments);
                if (previewsHtml) {
                  const tmpl = document.createElement("template");
                  tmpl.innerHTML = previewsHtml;
                  const previewNode = tmpl.content && tmpl.content.firstElementChild;
                  if (previewNode && typeof startedEl.appendChild === "function") {
                    startedEl.appendChild(previewNode);
                    hydrateToolScreenshotPreviews(previewNode);
                  }
                }
              }
            }
            insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry, { matched: true }), started.reply);
            sawActivityEntry = true;
            if (started.reply) {
              started.reply.toolEntries.push(entry);
              syncReplySummary(threadEl, started.reply, entry.seq);
            }
            continue;
          }
          const reply = getReplyForEntry(entry.ts);
          ensureActivityHeading(activityEl, reply, entry.seq);
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          if (activityEl && getImageAttachments(entry.attachments).length > 0) {
            const finishedEl = activityEl.querySelector('[data-seq="' + String(entry.seq) + '"]');
            if (finishedEl) {
              hydrateToolScreenshotPreviews(finishedEl);
            }
          }
          sawActivityEntry = true;
          reply.toolEntries.push(entry);
          reply.latestToolLabel = formatWorkingToolLabel(entry);
          syncReplySummary(threadEl, reply, entry.seq);
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "turn" && isValidTurnEntry(entry) && hasValidSeq && isTimestamp(entry.ts)) {
          if (!isPrepend) {
            lastTurnContext = {
              inputTokens: entry.input_tokens,
              model: sessionState && sessionState.model ? sessionState.model : null,
            };
            recordTurnTelemetry(entry);
            if (sessionState && isPlainObject(sessionState.context)) {
              sessionState.context.input_tokens = entry.input_tokens;
            }
            renderContextRing();
            renderContextPopover();
          }
          const reply = getReplyForEntry(entry.ts);
          ensureActivityHeading(activityEl, reply, entry.seq);
          insertActivityEntryHtml(activityEl, entry.seq, renderTurnActivityLabel(entry), reply);
          sawActivityEntry = true;
          if (entry.text.trim().length > 0) {
            let preservedActiveTool = false;
            if (!isReplay && !isPrepend && state.streamingDraft) {
              const entryTurnId = typeof entry.turn_id === "number" && Number.isFinite(entry.turn_id)
                ? entry.turn_id
                : null;
              const sameTurnId =
                entryTurnId === null ||
                state.streamingDraft.turnId === null ||
                state.streamingDraft.turnId === entryTurnId;
              const hasActiveTool =
                typeof state.streamingDraft.activeTool === "string" &&
                state.streamingDraft.activeTool.length > 0;
              if (sameTurnId && hasActiveTool) {
                state.streamingDraft.text = "";
                streamingDraftLastMarkdownAt = 0;
                preservedActiveTool = true;
              } else {
                clearStreamingDraft();
              }
            }
            if (reply.firstTurnSeq === null) reply.firstTurnSeq = entry.seq;
            insertEntryHtml(threadEl, entry.seq, renderTurn(entry));
            sawNewThreadEntry = true;
            if (preservedActiveTool) {
              cancelStreamingDraftFrame();
              renderStreamingDraftNow();
            }
          }
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "retry" && typeof entry.attempt === "number" && Number.isFinite(entry.attempt) && typeof entry.max === "number" && Number.isFinite(entry.max) && typeof entry.wait_ms === "number" && Number.isFinite(entry.wait_ms) && typeof entry.reason === "string" && hasValidSeq && isTimestamp(entry.ts)) {
          const reply = getReplyForEntry(entry.ts);
          ensureActivityHeading(activityEl, reply, entry.seq);
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          sawActivityEntry = true;
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "model_changed" && typeof entry.model === "string" && hasValidSeq && isTimestamp(entry.ts)) {
          const curReply = isPrepend ? batchReply : activeReply;
          const reply = curReply && curReply.running && curReply.headingInserted ? curReply : null;
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          sawActivityEntry = true;
          if (!isPrepend && sessionState) {
            sessionState.model = entry.model;
            const found = modelsList.find(m => m.id === entry.model);
            if (found) sessionState.effort_supported = found.effort_supported;
            applySessionState(sessionState, false);
          }
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "effort_changed" && hasOwn(entry, "effort") && (entry.effort === null || typeof entry.effort === "string") && hasValidSeq && isTimestamp(entry.ts)) {
          const curReply = isPrepend ? batchReply : activeReply;
          const reply = curReply && curReply.running && curReply.headingInserted ? curReply : null;
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          sawActivityEntry = true;
          if (!isPrepend && sessionState) {
            sessionState.effort = entry.effort;
            applySessionState(sessionState, false);
          }
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "decision" && typeof entry.run === "string" && typeof entry.action === "string" && hasOwn(entry, "note") && (entry.note === null || typeof entry.note === "string") && hasValidSeq && isTimestamp(entry.ts)) {
          const curReply = isPrepend ? batchReply : activeReply;
          const reply = curReply && curReply.running && curReply.headingInserted ? curReply : null;
          insertActivityEntryHtml(activityEl, entry.seq, renderEntry(entry), reply);
          sawActivityEntry = true;
          sawDecision = true;
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "approval_requested" && typeof entry.id === "string" && entry.id && typeof entry.command === "string" && typeof entry.reason === "string" && (!hasOwn(entry, "publish") || entry.publish === undefined || entry.publish === null || isValidPublishDetails(entry.publish)) && (!hasOwn(entry, "land") || entry.land === undefined || entry.land === null || isValidLandDetails(entry.land)) && (!hasOwn(entry, "mcp_tool") || entry.mcp_tool === undefined || entry.mcp_tool === null || isValidMcpToolDetails(entry.mcp_tool)) && hasValidSeq && isTimestamp(entry.ts)) {
          if (!isPrepend) {
            pendingApprovalFromSession = false;
          }
          const knownAnswer = answeredApprovalIds.get(entry.id) || null;
          approvalsById.set(entry.id, {
            seq: entry.seq,
            command: entry.command,
            reason: entry.reason,
            publish: hasOwn(entry, "publish") ? entry.publish : null,
            land: hasOwn(entry, "land") ? entry.land : null,
            mcp_tool: hasOwn(entry, "mcp_tool") ? entry.mcp_tool : null,
            answer: knownAnswer,
            inFlight: false,
            error: ""
          });
          insertEntryHtml(threadEl, entry.seq, renderEntry(entry));
          if (knownAnswer !== null) {
            markApprovalCardAnswered(threadEl, entry.id, knownAnswer);
          } else if (!isPrepend) {
            sawPendingApproval = true;
            if (!isReplay && typeof notifyCurrentSurfaceAttention === "function") {
              notifyCurrentSurfaceAttention(
                "approval:" + entry.id,
                currentSurfaceDisplayName() + " needs approval",
                entry.command || entry.reason || "Approval requested"
              );
            }
          }
          renderPendingApprovalBar();
          if (!isPrepend) {
            updateWorkingState();
          }
          continue;
        }

        if (isPlainObject(entry) && entry.kind === "approval_answered" && typeof entry.id === "string" && entry.id && typeof entry.command === "string" && (entry.answer === "yes" || entry.answer === "no") && hasValidSeq && isTimestamp(entry.ts)) {
          answeredApprovalIds.set(entry.id, entry.answer);
          if (!isPrepend) {
            pendingApprovalFromSession = false;
          }
          if (approvalsById.has(entry.id)) {
            markApprovalCardAnswered(threadEl, entry.id, entry.answer);
            insertEntryHtml(threadEl, entry.seq, renderEntry(entry, { matched: true }));
            if (!isPrepend) {
              updateWorkingState();
            }
            continue;
          }
          renderPendingApprovalBar();
          if (!isPrepend) {
            updateWorkingState();
          }
        }

        if (isPlainObject(entry) && entry.kind === "context_reset" && !isPrepend) {
          lastTurnContext = null;
          if (typeof entry.seq === "number" && Number.isFinite(entry.seq) && entry.seq > telemetryLastSeq) {
            resetLiveTelemetry(entry.seq);
            liveTelemetry.hasData = true;
            if (sessionState && isPlainObject(sessionState.context)) {
              sessionState.context.input_tokens = 0;
              sessionState.context.message_count = 0;
              sessionState.context.folded_count = 0;
              zeroSessionContextTelemetry();
            }
          } else if (sessionState && isPlainObject(sessionState.context)) {
            sessionState.context.input_tokens = 0;
            sessionState.context.message_count = 0;
            sessionState.context.folded_count = 0;
          }
          renderContextRing();
          renderContextPopover();
          mergePersistedShellHistoryIntoComposer();
        }
        if (isPlainObject(entry) && entry.kind === "shell_command" && entry.queued !== true && !isPrepend) {
          if (!isReplay && state.streamingShell && state.streamingShell.command === entry.command) {
            clearStreamingShell();
          }
          removePendingShellCard();
          removeQueuedShellCard(entry.command);
        }
        if (isPlainObject(entry) && entry.kind === "error" && isNeutralRestartNotice(entry.message) && !isPrepend) {
          let prev = threadEl && threadEl.lastElementChild ? threadEl.lastElementChild : null;
          while (prev && (prev.id === "streaming-draft-card" || prev.id === "streaming-shell-card")) {
            prev = prev.previousElementSibling || null;
          }
          if (
            prev &&
            prev.dataset &&
            prev.dataset.restartNotice === "1" &&
            prev.dataset.restartMessage === entry.message
          ) {
            const curCount = Number.parseInt(prev.dataset.restartCount, 10);
            if (Number.isInteger(curCount) && curCount >= 1) {
              const nextCount = curCount + 1;
              prev.dataset.restartCount = String(nextCount);
              if (hasValidSeq) {
                prev.dataset.seq = String(entry.seq);
              }
              const actionsHtml = renderNoticeActionsHtml(entry.message, "");
              prev.innerHTML = escapeHtml(entry.message + " (\u00d7" + nextCount + ")") + actionsHtml;
              sawNewThreadEntry = true;
              continue;
            }
          }
        }
        if (
          isPlainObject(entry) &&
          entry.kind === "error" &&
          typeof entry.message === "string" &&
          !isNeutralRestartNotice(entry.message)
        ) {
          const prev = isPrepend
            ? findPrecedingEntryNode(threadEl, hasValidSeq ? entry.seq : null)
            : findLastNonEphemeralEntryNode(threadEl);
          if (collapseIntoErrorNode(prev, entry.message, hasValidSeq ? entry.seq : null, 1)) {
            if (isPrepend) {
              lastPrependedThreadNode = prev;
            }
            sawNewThreadEntry = true;
            continue;
          }
        }
        const renderOpts = isPrepend ? { stillQueued: false } : undefined;
        const insertedNode = insertEntryHtml(threadEl, hasValidSeq ? entry.seq : null, renderEntry(entry, renderOpts));
        if (isPrepend && insertedNode) {
          lastPrependedThreadNode = insertedNode;
        }
        sawNewThreadEntry = true;
        if (isPlainObject(entry) && entry.kind === "shell_command" && entry.queued !== true) {
          syncShellOutputExpandButtons(threadEl);
        }

        if (!isPlainObject(entry) || typeof entry.kind !== "string") continue;
        if (
          entry.kind === "user_message" &&
          typeof entry.text === "string" &&
          Array.isArray(entry.reports) && entry.reports.every(r => typeof r === "string") &&
          typeof entry.queued === "boolean" &&
          isValidOptionalAttachments(entry) &&
          isValidOptionalPastes(entry) &&
          isTimestamp(entry.ts)
        ) {
          if (!isPrepend && !isReplay && isHarnessUserMessageEntry(entry) && (entry.event_kind === "land_ok" || entry.event_kind === "land_failed" || entry.event_kind === "land_declined")) {
            sawRunsTrigger = true;
          }
          if (!isPrepend && isHumanUserMessageEntry(entry) && !(hasValidSeq && composerHistorySeqs.has(entry.seq))) {
            pushComposerHistory(entry.text);
            if (hasValidSeq) composerHistorySeqs.add(entry.seq);
          }
          const isCancelledQueued = entry.queued && hasValidSeq && cancelledQueuedSeqs.has(entry.seq);
          const nextReply = createReply(entry.text, entry.ts, hasValidSeq ? entry.seq : null);
          if (isPrepend) {
            if (entry.queued) {
              if (!isCancelledQueued) {
                if (entry.interrupt === true) {
                  batchQueuedReplies.unshift(nextReply);
                } else {
                  batchQueuedReplies.push(nextReply);
                }
              }
            } else {
              finalizeReply(threadEl, batchReply);
              batchReply = nextReply;
            }
          } else {
            if (entry.queued) {
              if (!isCancelledQueued) {
                if (entry.interrupt === true) {
                  if (hasValidSeq) queuedUserSeqs.unshift(entry.seq);
                  queuedReplies.unshift(nextReply);
                } else {
                  if (hasValidSeq) queuedUserSeqs.push(entry.seq);
                  queuedReplies.push(nextReply);
                }
              }
            } else {
              finalizeReply(threadEl, activeReply);
              activeReply = nextReply;
            }
            if (!isReplay) {
              waitingReplyUnseen = false;
            }
            if (!isCancelledQueued) {
              sessionBusy = true;
            }
            updateWorkingState();
          }
        } else if (
          entry.kind === "peer_message" &&
          typeof entry.from_name === "string" && entry.from_name.length > 0 &&
          typeof entry.from_repository === "string" && entry.from_repository.length > 0 &&
          typeof entry.text === "string" &&
          typeof entry.queued === "boolean" &&
          typeof entry.held === "boolean" &&
          isTimestamp(entry.ts)
        ) {
          if (!isPrepend && !isReplay) {
            sawPeerLinkTrigger = true;
          }
          if (!entry.held) {
            const isCancelledQueued = entry.queued && hasValidSeq && cancelledQueuedSeqs.has(entry.seq);
            const nextReply = createReply("from " + entry.from_name + ": " + entry.text, entry.ts, hasValidSeq ? entry.seq : null);
            if (isPrepend) {
              if (entry.queued) {
                if (!isCancelledQueued) {
                  batchQueuedReplies.push(nextReply);
                }
              } else {
                finalizeReply(threadEl, batchReply);
                batchReply = nextReply;
              }
            } else {
              if (entry.queued) {
                if (!isCancelledQueued) {
                  if (hasValidSeq) queuedUserSeqs.push(entry.seq);
                  queuedReplies.push(nextReply);
                }
              } else {
                finalizeReply(threadEl, activeReply);
                activeReply = nextReply;
              }
              if (!isReplay) {
                waitingReplyUnseen = false;
              }
              if (!isCancelledQueued) {
                sessionBusy = true;
              }
              updateWorkingState();
            }
          }
        } else if (
          entry.kind === "shell_command" &&
          typeof entry.command === "string" &&
          typeof entry.exit_code === "number" && Number.isFinite(entry.exit_code) &&
          typeof entry.output === "string" &&
          typeof entry.duration_ms === "number" && Number.isFinite(entry.duration_ms) &&
          typeof entry.truncated === "boolean" &&
          typeof entry.timed_out === "boolean" &&
          isTimestamp(entry.ts)
        ) {
          if (!isPrepend && !(hasValidSeq && composerHistorySeqs.has(entry.seq))) {
            const cmd = entry.command.trim();
            if (cmd.length > 0) {
              pushComposerHistory((entry.quiet ? "!! " : "! ") + cmd);
            }
            if (hasValidSeq) composerHistorySeqs.add(entry.seq);
          }
          if (!isPrepend && !isReplay && entry.queued !== true) {
            sawGitChangeTrigger = true;
          }
        } else if (entry.kind === "error" && typeof entry.message === "string") {
          if (isPrepend) {
            finalizeReply(threadEl, batchReply);
          } else {
            if (!isReplay && state.streamingDraft) {
              clearStreamingDraft();
            }
            finalizeReply(threadEl, activeReply);
            if (!isReplay && typeof notifyCurrentSurfaceAttention === "function") {
              notifyCurrentSurfaceAttention(
                "error:" + (hasValidSeq ? String(entry.seq) : entry.message),
                currentSurfaceDisplayName() + " error",
                entry.message
              );
            }
            if (!isReplay && isLikelyAuthErrorText(entry.message)) {
              checkProviderHealth(true);
            }
          }
        } else if (entry.kind === "idle" && typeof entry.turns === "number") {
          if (isPrepend) {
            finalizeReply(threadEl, batchReply);
            batchReply = batchQueuedReplies.length > 0 ? batchQueuedReplies.shift() : null;
          } else {
            if (!isReplay) {
              sawGitChangeTrigger = true;
            }
            if (!isReplay && state.streamingDraft) {
              clearStreamingDraft();
            }
            pendingApprovalFromSession = false;
            finalizeReply(threadEl, activeReply);
            activeReply = queuedReplies.length > 0 ? queuedReplies.shift() : null;
            if (queuedUserSeqs.length > 0) {
              const startedSeq = queuedUserSeqs.shift();
              if (threadEl) {
                const userEl = threadEl.querySelector('[data-seq="' + String(startedSeq) + '"]');
                if (userEl) {
                  clearQueuedControlsOnCard(userEl);
                }
              }
              sessionBusy = true;
              if (!isReplay) {
                waitingReplyUnseen = false;
              }
            } else {
              const wasBusyBeforeIdle = sessionBusy;
              sessionBusy = false;
              if (!isReplay) {
                if (isPageVisible()) {
                  waitingReplyUnseen = false;
                  reportSessionSeen();
                } else {
                  waitingReplyUnseen = true;
                }
                if (wasBusyBeforeIdle && typeof notifyCurrentSurfaceAttention === "function") {
                  notifyCurrentSurfaceAttention(
                    "turn:" + (hasValidSeq ? String(entry.seq) : "idle"),
                    currentSurfaceDisplayName() + " finished turn",
                    "Turn completed"
                  );
                }
              }
            }
            updateWorkingState();
          }
        }
      }
      if (isPrepend) {
        if (threadEl && lastPrependedThreadNode && threadEl.children) {
          const prependMsg = readErrorNodeMessage(lastPrependedThreadNode);
          const prependCount = readErrorNodeCount(lastPrependedThreadNode);
          if (prependMsg !== null && Number.isInteger(prependCount) && prependCount >= 1) {
            const idx = Array.prototype.indexOf.call(threadEl.children, lastPrependedThreadNode);
            const nextSibling = idx !== -1 && idx + 1 < threadEl.children.length
              ? threadEl.children[idx + 1]
              : null;
            if (collapseIntoErrorNode(nextSibling, prependMsg, null, prependCount)) {
              detachNodeFromParent(lastPrependedThreadNode, threadEl);
            }
          }
        }
        finalizeReply(threadEl, batchReply);
      } else if (isReplay) {
        pendingApprovalFromSession = false;
        if (!sessionBusy && state.streamingDraft) {
          clearStreamingDraft();
        }
        if (!sessionBusy && state.streamingShell) {
          clearStreamingShell();
        }
        if (wasBusyBeforeReplay && !sessionBusy) {
          if (isPageVisible()) {
            waitingReplyUnseen = false;
            reportSessionSeen();
          } else {
            waitingReplyUnseen = true;
          }
        }
        updateDocumentTitle();
      }
      if (threadEl) {
        if (threadEl.children.length === 0) {
          threadEl.innerHTML = '<div class="thread-empty">Conversation with the conversation model will appear here.</div>';
        }
        if (chatSearchOpen && chatSearchQuery.trim()) {
          runChatSearch(chatSearchQuery, { preserveActive: true, skipScroll: true });
        }
        if (!isPrepend) {
          if (atBottom || sawPendingApproval) {
            threadEl.scrollTop = threadEl.scrollHeight;
            updateChatJumpLatestFromScroll(threadEl);
          } else if (!isReplay && sawNewThreadEntry) {
            markChatJumpLatestUnreadIfVisible();
          }
        }
      }
      if (activityEl) {
        if (activityEl.children.length === 0) {
          activityEl.innerHTML = '<div class="thread-empty">Model activity will appear here.</div>';
        }
        if (!isPrepend && activityAtTop && sawActivityEntry) {
          activityEl.scrollTop = 0;
        }
      }
      if (!isPrepend && initialEventsLoaded && (sawDecision || (!isReplay && sawRunsTrigger))) {
        fetchRuns();
      }
      if (!isPrepend && !isReplay && sawGitChangeTrigger && typeof refreshGitChangesCount === "function") {
        refreshGitChangesCount();
      }
      if (!isPrepend && !isReplay && sawPeerLinkTrigger && typeof refreshSessionState === "function" && !pollingStopped) {
        refreshSessionState();
      }
    }

    function getChatSearchContainer() {
      if (typeof document === "undefined") return null;
      return document.getElementById("conversation-thread") || document.getElementById("chat");
    }

    function setSearchClass(el, className, present) {
      if (!el) return;
      if (el.classList && typeof el.classList.add === "function" && typeof el.classList.remove === "function") {
        if (present) {
          el.classList.add(className);
        } else {
          el.classList.remove(className);
        }
        return;
      }
      const existing = typeof el.className === "string"
        ? el.className.split(/\s+/).filter(Boolean)
        : [];
      const has = existing.includes(className);
      if (present && !has) {
        existing.push(className);
        el.className = existing.join(" ");
      } else if (!present && has) {
        el.className = existing.filter(c => c !== className).join(" ");
      }
    }

    function collectSearchableChatEntries(container) {
      if (!container) return [];
      let candidates = [];
      if (Array.isArray(container.children) || (container.children && typeof container.children.length === "number")) {
        candidates = Array.from(container.children);
      } else if (typeof container.querySelectorAll === "function") {
        candidates = Array.from(container.querySelectorAll(".entry"));
      }
      return candidates.filter(el => {
        if (!el || el.hidden) return false;
        if (el.classList && typeof el.classList.contains === "function") {
          if (el.classList.contains("thread-empty")) return false;
        } else if (typeof el.className === "string" && /\bthread-empty\b/.test(el.className)) {
          return false;
        }
        return true;
      });
    }

    function clearChatSearchHighlights() {
      for (const el of chatSearchMatches) {
        setSearchClass(el, "search-match", false);
        setSearchClass(el, "search-match-active", false);
      }
      const container = getChatSearchContainer();
      if (container) {
        const entries = collectSearchableChatEntries(container);
        for (const el of entries) {
          setSearchClass(el, "search-match", false);
          setSearchClass(el, "search-match-active", false);
        }
      }
      chatSearchMatches = [];
      chatSearchActiveIndex = -1;
    }

    function updateChatSearchUI() {
      if (typeof document === "undefined") return;
      const countEl = document.getElementById("chat-search-count");
      const prevBtn = document.getElementById("chat-search-prev");
      const nextBtn = document.getElementById("chat-search-next");
      const hasQuery = chatSearchQuery.trim().length > 0;
      const total = chatSearchMatches.length;
      if (countEl) {
        if (!hasQuery) {
          countEl.textContent = "";
        } else if (total === 0) {
          countEl.textContent = "0 matches";
        } else {
          countEl.textContent = String(chatSearchActiveIndex + 1) + " / " + String(total);
        }
      }
      const navDisabled = total === 0;
      if (prevBtn) prevBtn.disabled = navDisabled;
      if (nextBtn) nextBtn.disabled = navDisabled;
    }

    function applyChatSearchActiveMatch(scroll) {
      for (let i = 0; i < chatSearchMatches.length; i++) {
        const isActive = i === chatSearchActiveIndex;
        setSearchClass(chatSearchMatches[i], "search-match-active", isActive);
        if (isActive && scroll && typeof chatSearchMatches[i].scrollIntoView === "function") {
          chatSearchMatches[i].scrollIntoView({ behavior: "smooth", block: "center" });
        }
      }
      updateChatSearchUI();
    }

    function runChatSearch(query, options) {
      const nextQuery = String(query == null ? "" : query);
      chatSearchQuery = nextQuery;
      const prevActiveEl = chatSearchActiveIndex >= 0 && chatSearchActiveIndex < chatSearchMatches.length
        ? chatSearchMatches[chatSearchActiveIndex]
        : null;
      clearChatSearchHighlights();
      const needle = nextQuery.trim().toLowerCase();
      if (!needle) {
        updateChatSearchUI();
        return;
      }
      const container = getChatSearchContainer();
      const entries = collectSearchableChatEntries(container);
      for (const el of entries) {
        const text = String(el.textContent || "").toLowerCase();
        if (text.includes(needle)) {
          setSearchClass(el, "search-match", true);
          chatSearchMatches.push(el);
        }
      }
      if (chatSearchMatches.length === 0) {
        chatSearchActiveIndex = -1;
        updateChatSearchUI();
        return;
      }
      if (options && options.preserveActive && prevActiveEl) {
        const idx = chatSearchMatches.indexOf(prevActiveEl);
        chatSearchActiveIndex = idx >= 0 ? idx : 0;
      } else {
        chatSearchActiveIndex = 0;
      }
      applyChatSearchActiveMatch(!(options && options.skipScroll));
    }

    function stepChatSearch(delta) {
      if (chatSearchMatches.length === 0) return;
      const len = chatSearchMatches.length;
      const base = chatSearchActiveIndex < 0 ? 0 : chatSearchActiveIndex;
      chatSearchActiveIndex = ((base + delta) % len + len) % len;
      applyChatSearchActiveMatch(true);
    }

    function openChatSearch() {
      if (mode !== "design" && typeof switchMode === "function") {
        switchMode("design", null);
      }
      if (!chatSearchOpen && typeof document !== "undefined") {
        const active = document.activeElement;
        if (active && active.id !== "palette-input" && active.id !== "chat-search-input") {
          chatSearchReturnFocus = active;
        } else {
          chatSearchReturnFocus = document.getElementById("conversation-input") || null;
        }
      }
      chatSearchOpen = true;
      if (typeof document !== "undefined") {
        const bar = document.getElementById("chat-search-bar");
        const input = document.getElementById("chat-search-input");
        if (bar) bar.hidden = false;
        if (input) {
          if (typeof input.focus === "function") {
            input.focus();
          }
          if (typeof input.select === "function") {
            input.select();
          }
          if (input.value) {
            runChatSearch(input.value, { preserveActive: true });
          } else {
            updateChatSearchUI();
          }
        } else {
          updateChatSearchUI();
        }
      }
    }

    function closeChatSearch(restoreFocus) {
      if (!chatSearchOpen) return;
      chatSearchOpen = false;
      chatSearchQuery = "";
      clearChatSearchHighlights();
      if (typeof document !== "undefined") {
        const bar = document.getElementById("chat-search-bar");
        const input = document.getElementById("chat-search-input");
        if (bar) bar.hidden = true;
        if (input) input.value = "";
      }
      updateChatSearchUI();
      const prevFocus = chatSearchReturnFocus;
      chatSearchReturnFocus = null;
      if (restoreFocus !== false) {
        if (prevFocus && typeof prevFocus.focus === "function" && !prevFocus.hidden) {
          prevFocus.focus();
        } else if (typeof document !== "undefined") {
          const composer = document.getElementById("conversation-input");
          if (composer && typeof composer.focus === "function") {
            composer.focus();
          }
        }
      }
    }

    function bindChatSearchEvents() {
      mergePersistedShellHistoryIntoComposer();
      if (typeof document === "undefined") return;
      const input = document.getElementById("chat-search-input");
      if (input && typeof input.addEventListener === "function") {
        input.addEventListener("input", () => {
          runChatSearch(input.value);
        });
        input.addEventListener("keydown", (e) => {
          if (!e || e.isComposing || e.keyCode === 229) return;
          if (e.key === "Enter") {
            preventEventDefault(e);
            stepChatSearch(e.shiftKey ? -1 : 1);
          }
        });
      }
      const prevBtn = document.getElementById("chat-search-prev");
      if (prevBtn && typeof prevBtn.addEventListener === "function") {
        prevBtn.addEventListener("click", () => {
          stepChatSearch(-1);
        });
      }
      const nextBtn = document.getElementById("chat-search-next");
      if (nextBtn && typeof nextBtn.addEventListener === "function") {
        nextBtn.addEventListener("click", () => {
          stepChatSearch(1);
        });
      }
      const closeBtn = document.getElementById("chat-search-close");
      if (closeBtn && typeof closeBtn.addEventListener === "function") {
        closeBtn.addEventListener("click", () => {
          closeChatSearch(true);
        });
      }
    }

    function renderReportMarkdown(text) {
      const renderInline = (raw, allowLinks = true) => {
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
          if (raw[i] === "`") {
            let tickEnd = i;
            while (tickEnd < raw.length && raw[tickEnd] === "`") tickEnd += 1;
            const fence = raw.slice(i, tickEnd);
            const closeIdx = raw.indexOf(fence, tickEnd);
            if (closeIdx > tickEnd) {
              flush();
              out += "<code>" + escapeHtml(raw.slice(tickEnd, closeIdx)) + "</code>";
              i = closeIdx + fence.length;
              continue;
            }
          }
          if (raw[i] === "<") {
            const brMatch = raw.slice(i).match(/^<br\s*\/?>/i);
            if (brMatch) {
              flush();
              out += "<br>";
              i += brMatch[0].length;
              continue;
            }
          }
          if (raw[i] === "*" && raw[i + 1] === "*") {
            const end = raw.indexOf("**", i + 2);
            if (end > i + 2) {
              flush();
              out += "<strong>" + renderInline(raw.slice(i + 2, end), allowLinks) + "</strong>";
              i = end + 2;
              continue;
            }
          }
          const mdLink = matchMarkdownLink(raw, i);
          if (mdLink) {
            flush();
            if (allowLinks && isSafeLinkUrl(mdLink.url)) {
              out += renderExternalLink(mdLink.url, renderInline(mdLink.label, false));
            } else {
              out += renderInline(mdLink.label, false) + ' <span class="report-link-url">(' + escapeHtml(mdLink.url) + ")</span>";
            }
            i = mdLink.nextIdx;
            continue;
          }
          if (allowLinks) {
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
          }
          plain += raw[i];
          i += 1;
        }
        flush();
        return out;
      };

      const splitTableRow = (line) => {
        let trimmed = line.trim();
        if (trimmed.startsWith("|")) trimmed = trimmed.slice(1);
        if (trimmed.endsWith("|")) trimmed = trimmed.slice(0, -1);
        return trimmed.split("|").map(cell => cell.trim());
      };

      const isTableSep = (line) => {
        if (!line || !line.includes("|")) return false;
        const cells = splitTableRow(line);
        return cells.length > 0 && cells.every(c => /^:?-{1,}:?$/.test(c));
      };

      const isTableStart = (lines, idx) => {
        if (idx + 1 >= lines.length) return false;
        const head = lines[idx];
        const sep = lines[idx + 1];
        if (!head.includes("|") || !isTableSep(sep)) return false;
        return splitTableRow(head).length > 0;
      };

      const isHeading = (line) => /^(#{1,4})\s+(.+)$/.test(line);
      const isFence = (line) => /^[ \t]*\x60{3}/.test(line);
      const isUl = (line) => /^ {0,3}[-*+]\s+(.+)$/.test(line);
      const isOl = (line) => /^ {0,3}\d+\.\s+(.+)$/.test(line);

      const parseListItem = (line) => {
        const ulMatch = line.match(/^([ \t]*)[-*+]\s+(.+)$/);
        if (ulMatch) {
          return {
            indent: ulMatch[1].replace(/\t/g, "    ").length,
            kind: "ul",
            start: 1,
            content: ulMatch[2],
          };
        }
        const olMatch = line.match(/^([ \t]*)(\d+)\.\s+(.+)$/);
        if (olMatch) {
          return {
            indent: olMatch[1].replace(/\t/g, "    ").length,
            kind: "ol",
            start: parseInt(olMatch[2], 10),
            content: olMatch[3],
          };
        }
        return null;
      };

      const lines = String(text).replace(/\r\n?/g, "\n").split("\n");
      const blocks = [];
      let i = 0;

      const peekNextNonBlank = (startIdx) => {
        let j = startIdx;
        while (j < lines.length && lines[j].trim() === "") {
          j += 1;
        }
        return j;
      };

      const parseList = (baseIndent, listKind) => {
        const items = [];
        let startNum = 1;
        let first = true;
        while (i < lines.length) {
          let lineIdx = i;
          if (lines[lineIdx].trim() === "") {
            const nextIdx = peekNextNonBlank(lineIdx);
            if (nextIdx >= lines.length) break;
            const nextItem = parseListItem(lines[nextIdx]);
            if (!nextItem || nextItem.indent !== baseIndent || nextItem.kind !== listKind) {
              break;
            }
            i = nextIdx;
            lineIdx = nextIdx;
          }
          const item = parseListItem(lines[lineIdx]);
          if (!item || item.indent !== baseIndent || item.kind !== listKind) {
            break;
          }
          if (first) {
            startNum = item.start;
            first = false;
          }
          i += 1;
          const nested = [];
          while (i < lines.length) {
            let subIdx = i;
            if (lines[subIdx].trim() === "") {
              const nextIdx = peekNextNonBlank(subIdx);
              if (nextIdx >= lines.length) break;
              const nextItem = parseListItem(lines[nextIdx]);
              if (!nextItem || nextItem.indent <= baseIndent) {
                break;
              }
              i = nextIdx;
              subIdx = nextIdx;
            }
            const subItem = parseListItem(lines[subIdx]);
            if (!subItem || subItem.indent <= baseIndent) {
              break;
            }
            nested.push(parseList(subItem.indent, subItem.kind));
          }
          items.push("<li>" + renderInline(item.content) + nested.join("") + "</li>");
        }
        if (listKind === "ol") {
          const openTag = Number.isFinite(startNum) && startNum !== 1
            ? '<ol start="' + startNum + '">'
            : "<ol>";
          return openTag + items.join("") + "</ol>";
        }
        return "<ul>" + items.join("") + "</ul>";
      };

      while (i < lines.length) {
        const line = lines[i];

        if (line.trim() === "") {
          i += 1;
          continue;
        }

        if (isFence(line)) {
          const indentMatch = line.match(/^([ \t]*)\x60{3}(.*)$/);
          const fenceIndent = indentMatch ? indentMatch[1] : "";
          const rawLang = (indentMatch ? indentMatch[2] : line.slice(3)).trim().split(/\s+/)[0] || "";
          const langLabel = rawLang || "code";
          const langLower = rawLang.toLowerCase();
          i += 1;
          const codeLines = [];
          while (i < lines.length && !/^[ \t]*\x60{3}\s*$/.test(lines[i])) {
            const rawLine = lines[i];
            const dedented = fenceIndent && rawLine.startsWith(fenceIndent)
              ? rawLine.slice(fenceIndent.length)
              : rawLine;
            codeLines.push(dedented);
            i += 1;
          }
          if (i < lines.length) i += 1;
          const rawCode = codeLines.join("\n");
          const isShellLang =
            langLower === "sh" ||
            langLower === "bash" ||
            langLower === "shell" ||
            langLower === "zsh";
          const nonEmptyLines = codeLines.map(l => l.trim()).filter(Boolean);
          const isSingleBangCmd = nonEmptyLines.length === 1 && /^!\s*\S/.test(nonEmptyLines[0]);
          const showRunBtn = (isShellLang && nonEmptyLines.length > 0) || isSingleBangCmd;
          const runBtnHtml = showRunBtn
            ? '<button type="button" class="code-block-btn" data-run-code="1">Run !</button>'
            : "";
          blocks.push(
            '<div class="code-block" data-code-lang="' + escapeHtml(langLabel) + '">' +
              '<div class="code-block-head">' +
                '<span class="code-block-lang">' + escapeHtml(langLabel) + '</span>' +
                '<span class="code-block-actions">' +
                  runBtnHtml +
                  '<button type="button" class="code-block-btn" data-copy-code="1">Copy</button>' +
                '</span>' +
              '</div>' +
              '<pre class="report-code"><code>' + escapeHtml(rawCode) + '</code></pre>' +
            '</div>'
          );
          continue;
        }

        const headingMatch = line.match(/^(#{1,4})\s+(.+)$/);
        if (headingMatch) {
          const level = headingMatch[1].length;
          const content = headingMatch[2].replace(/\s+#+\s*$/, "").trim();
          blocks.push("<h" + level + ">" + renderInline(content) + "</h" + level + ">");
          i += 1;
          continue;
        }

        if (isTableStart(lines, i)) {
          const headers = splitTableRow(lines[i]);
          i += 2;
          const rows = [];
          while (i < lines.length && lines[i].trim() !== "" && lines[i].includes("|") && !isFence(lines[i])) {
            rows.push(splitTableRow(lines[i]));
            i += 1;
          }
          const headHtml = "<thead><tr>" +
            headers.map(h => "<th>" + renderInline(h) + "</th>").join("") +
            "</tr></thead>";
          const bodyHtml = rows.length > 0
            ? "<tbody>" + rows.map(row => {
                const cells = [];
                for (let c = 0; c < headers.length; c++) {
                  cells.push("<td>" + renderInline(c < row.length ? row[c] : "") + "</td>");
                }
                return "<tr>" + cells.join("") + "</tr>";
              }).join("") + "</tbody>"
            : "";
          blocks.push('<div class="report-table-wrap md-table-wrap"><table>' + headHtml + bodyHtml + "</table></div>");
          continue;
        }

        if (isUl(line) || isOl(line)) {
          const firstItem = parseListItem(line);
          blocks.push(parseList(firstItem.indent, firstItem.kind));
          continue;
        }

        const paraLines = [];
        while (
          i < lines.length &&
          lines[i].trim() !== "" &&
          !isFence(lines[i]) &&
          !isHeading(lines[i]) &&
          !isTableStart(lines, i) &&
          !isUl(lines[i]) &&
          !isOl(lines[i])
        ) {
          paraLines.push(lines[i].trim());
          i += 1;
        }
        blocks.push("<p>" + renderInline(paraLines.join(" ")) + "</p>");
      }

      return blocks.join("");
    }

    function useReportInConversation(runKey) {
      const run = findRunByKey(runKey);
      if (!run || run.report === null || run.report.trim().length === 0) return;
      if (!attachedReports.some(item => item.key === run.key)) {
        attachedReports.push({ key: run.key, id: run.id });
      }
      closeReport();
      switchMode("design", null);
      renderAttachedReports();
      const input = document.getElementById("conversation-input");
      if (input) input.focus();
    }

    function renderAttachedReports() {
      const el = document.getElementById("attached-reports");
      if (!el) return;
      if (attachedReports.length === 0 && pendingAttachments.length === 0) {
        el.hidden = true;
        el.innerHTML = "";
        return;
      }
      el.hidden = false;
      const reportChips = attachedReports.map(item =>
        '<span class="attached-report-chip">report ' + escapeHtml(item.id) +
          ' <button type="button" data-report-detach="' + escapeHtml(item.key) + '" aria-label="Remove report ' + escapeHtml(item.id) + '">×</button>' +
        '</span>'
      );
      let imgIndex = 0;
      const fileChips = pendingAttachments.map(att => {
        const label = att.image ? imageMarker(++imgIndex) : fileMarker(att.name);
        const title = att.name + " (" + formatAttachmentSize(att.size) + ")";
        return '<span class="attached-file-chip" title="' + escapeHtml(title) + '">' + escapeHtml(label) +
          ' <button type="button" data-attachment-detach="' + escapeHtml(att.id) + '" aria-label="Remove ' + escapeHtml(label) + '">×</button>' +
        '</span>';
      });
      el.innerHTML = reportChips.concat(fileChips).join("");
    }

    function defaultAttachmentName(file) {
      const mime = file && typeof file.type === "string" ? file.type.toLowerCase() : "";
      if (mime === "image/png") return "pasted-image.png";
      if (mime === "image/jpeg") return "pasted-image.jpg";
      if (mime === "image/webp") return "pasted-image.webp";
      if (mime === "image/gif") return "pasted-image.gif";
      return "pasted-file";
    }

    function extractFilesFromDataTransfer(dt) {
      if (!dt) return [];
      const out = [];
      if (dt.files && dt.files.length > 0) {
        for (let i = 0; i < dt.files.length; i++) {
          if (dt.files[i]) out.push(dt.files[i]);
        }
        return out;
      }
      if (dt.items && dt.items.length > 0) {
        for (let i = 0; i < dt.items.length; i++) {
          const item = dt.items[i];
          if (item && item.kind === "file" && typeof item.getAsFile === "function") {
            const f = item.getAsFile();
            if (f) out.push(f);
          }
        }
      }
      return out;
    }

    function eventHasFiles(e) {
      const dt = e && e.dataTransfer;
      if (!dt) return false;
      if (dt.types) {
        for (let i = 0; i < dt.types.length; i++) {
          if (dt.types[i] === "Files") return true;
        }
      }
      return Boolean(dt.files && dt.files.length > 0);
    }

    function setConversationDropActive(active) {
      const convEl = document.getElementById("conversation");
      if (convEl && convEl.classList) {
        convEl.classList.toggle("drop-active", Boolean(active));
      }
    }

    function pruneDeletedPastes(text) {
      const current = typeof text === "string" ? text : "";
      for (const [n, entry] of pendingPastes.entries()) {
        if (!current.includes(entry.marker)) {
          pendingPastes.delete(n);
        }
      }
    }

    function insertAtCursor(input, snippet) {
      const value = typeof input.value === "string" ? input.value : "";
      const start = typeof input.selectionStart === "number" ? input.selectionStart : value.length;
      const end = typeof input.selectionEnd === "number" ? input.selectionEnd : start;
      input.value = value.slice(0, start) + snippet + value.slice(end);
      const nextPos = start + snippet.length;
      if (typeof input.setSelectionRange === "function") {
        input.setSelectionRange(nextPos, nextPos);
      }
    }

    async function uploadAttachmentFile(file) {
      if (!surfaceToken) {
        setComposerError(MISSING_TOKEN_MSG);
        return false;
      }
      const reqGen = surfaceSwitchGeneration;
      const rawName = file && typeof file.name === "string" && file.name.trim()
        ? file.name.trim()
        : defaultAttachmentName(file);
      const url = "/api/session/attachments?name=" + encodeURIComponent(rawName);
      const sendBtn = document.getElementById("conversation-send");
      const attachBtn = document.getElementById("composer-attach");
      uploadsInFlight += 1;
      if (sendBtn) sendBtn.disabled = true;
      if (attachBtn) attachBtn.disabled = true;
      try {
        let res;
        try {
          res = await fetchWithRetry(url, {
            method: "POST",
            body: file
          });
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return false;
          if (isTimeoutAbortError(err)) {
            setComposerError("Attachment upload timed out \u2014 please try again");
          } else {
            setComposerError("/api/session/attachments failed: " + (err && err.message ? err.message : String(err)));
          }
          return false;
        }
        if (reqGen !== surfaceSwitchGeneration) return false;
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/session/attachments");
          if (reqGen !== surfaceSwitchGeneration) return false;
          setComposerError(errMsg);
          return false;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return false;
          setComposerError("/api/session/attachments returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return false;
        }
        if (reqGen !== surfaceSwitchGeneration) return false;
        if (!isValidAttachmentMeta(data)) {
          setComposerError("/api/session/attachments: invalid attachment metadata");
          return false;
        }
        pendingAttachments.push(data);
        renderAttachedReports();
        return true;
      } finally {
        if (reqGen === surfaceSwitchGeneration) {
          uploadsInFlight = Math.max(0, uploadsInFlight - 1);
          if (attachBtn) attachBtn.disabled = !surfaceToken || uploadsInFlight > 0;
          updateComposerMode();
        }
      }
    }

    async function uploadAttachmentFiles(files) {
      if (!files || files.length === 0) return;
      const reqGen = surfaceSwitchGeneration;
      setComposerError("");
      for (const file of files) {
        if (reqGen !== surfaceSwitchGeneration) return;
        await uploadAttachmentFile(file);
      }
    }

    function resizeComposer() {
      const input = document.getElementById("conversation-input");
      if (!input) {
        throw new Error("missing #conversation-input");
      }
      const cap = Math.floor(window.innerHeight * 0.4);
      input.style.height = "auto";
      const scrollHeight = input.scrollHeight;
      input.style.height = Math.min(scrollHeight, cap) + "px";
      input.style.overflowY = scrollHeight > cap ? "auto" : "hidden";
    }

    function pushComposerHistory(text) {
      if (typeof text !== "string") return;
      if (text.trim().length === 0) return;
      if (composerHistorySeedLength > composerHistory.length) {
        composerHistorySeedLength = composerHistory.length;
      }
      if (composerHistorySeedLength > 0) {
        const seedIdx = composerHistory.indexOf(text);
        if (seedIdx !== -1 && seedIdx < composerHistorySeedLength) {
          composerHistory.splice(seedIdx, 1);
          composerHistorySeedLength -= 1;
          if (composerHistoryIndex > seedIdx) {
            composerHistoryIndex -= 1;
          } else if (composerHistoryIndex === seedIdx) {
            composerHistoryIndex = -1;
          }
        }
      }
      if (composerHistory.length > 0 && composerHistory[composerHistory.length - 1] === text) {
        return;
      }
      composerHistory.push(text);
    }

    function resetComposerHistoryNavigation(clearDraft) {
      composerHistoryIndex = -1;
      if (clearDraft) {
        composerHistoryDraft = "";
      }
    }

    function isHumanUserMessageEntry(entry) {
      if (!isPlainObject(entry) || entry.kind !== "user_message") return false;
      if (entry.peer === true) return false;
      if (entry.source === "peer" || entry.origin === "peer" || entry.role === "peer") return false;
      if (entry.source === "harness" || entry.source === "review_action") return false;
      if (isPlainObject(entry.body) && entry.body.origin === "harness") return false;
      if (isHarnessUserMessageEntry(entry)) return false;
      if (typeof entry.from_name === "string" && entry.from_name.length > 0) return false;
      if (entry.human === false) return false;
      return true;
    }

    function setComposerSelection(input, pos) {
      if (typeof input.setSelectionRange === "function") {
        input.setSelectionRange(pos, pos);
      } else {
        input.selectionStart = pos;
        input.selectionEnd = pos;
      }
    }

    function applyComposerHistoryValue(input, nextValue, caretPos) {
      input.value = nextValue;
      setComposerSelection(input, caretPos);
      pruneDeletedPastes(input.value);
      resizeComposer();
      updateComposerMode();
    }

    function handleComposerHistoryKeydown(e) {
      const input = document.getElementById("conversation-input");
      if (!input) {
        throw new Error("missing #conversation-input");
      }
      const value = typeof input.value === "string" ? input.value : "";
      const start = typeof input.selectionStart === "number" ? input.selectionStart : value.length;
      const end = typeof input.selectionEnd === "number" ? input.selectionEnd : start;
      if (start !== end) return;

      if (e.key === "ArrowUp") {
        if (composerHistory.length === 0) {
          mergePersistedShellHistoryIntoComposer();
        }
        if (composerHistory.length === 0) return;
        if (value.slice(0, start).indexOf("\n") !== -1) return;
        e.preventDefault();
        if (composerHistoryIndex === -1) {
          composerHistoryDraft = value;
          composerHistoryIndex = composerHistory.length - 1;
        } else if (composerHistoryIndex > 0) {
          composerHistoryIndex -= 1;
        }
        applyComposerHistoryValue(input, composerHistory[composerHistoryIndex], 0);
        return;
      }

      if (e.key === "ArrowDown") {
        if (composerHistoryIndex < 0) return;
        if (value.indexOf("\n", end) !== -1) return;
        e.preventDefault();
        if (composerHistoryIndex < composerHistory.length - 1) {
          composerHistoryIndex += 1;
          const nextValue = composerHistory[composerHistoryIndex];
          applyComposerHistoryValue(input, nextValue, nextValue.length);
        } else {
          composerHistoryIndex = -1;
          const nextValue = composerHistoryDraft;
          applyComposerHistoryValue(input, nextValue, nextValue.length);
        }
      }
    }

    const AT_FILE_DEBOUNCE_MS = 80;
    const AT_FILE_LIMIT = 12;
    let atFilePopoverOpen = false;
    let atFileQuery = "";
    let atFileRange = null;
    let atFileItems = [];
    let atFileActiveIndex = 0;
    let atFileDebounceTimer = null;
    let atFileRequestSeq = 0;

    function detectAtFileToken(input) {
      if (!input) return null;
      const value = typeof input.value === "string" ? input.value : "";
      if (isShellModeValue(value)) return null;
      const caretStart = typeof input.selectionStart === "number" ? input.selectionStart : value.length;
      const caretEnd = typeof input.selectionEnd === "number" ? input.selectionEnd : caretStart;
      if (caretStart !== caretEnd) return null;
      const before = value.slice(0, caretStart);
      const match = /(?:^|\s)@([^\s]*)$/.exec(before);
      if (!match) return null;
      const token = match[1];
      const atIndex = caretStart - token.length - 1;
      return { token, start: atIndex, end: caretStart };
    }

    function splitFilePathForDisplay(filePath) {
      const str = String(filePath || "");
      const slashIdx = str.lastIndexOf("/");
      if (slashIdx === -1) {
        return { dir: "", name: str };
      }
      return {
        dir: str.slice(0, slashIdx + 1),
        name: str.slice(slashIdx + 1),
      };
    }

    function closeAtFilePopover() {
      if (atFileDebounceTimer !== null) {
        clearTimeout(atFileDebounceTimer);
        atFileDebounceTimer = null;
      }
      atFileRequestSeq += 1;
      atFilePopoverOpen = false;
      atFileQuery = "";
      atFileRange = null;
      atFileItems = [];
      atFileActiveIndex = 0;
      if (typeof document === "undefined") return;
      const popover = document.getElementById("at-file-popover");
      if (popover) {
        popover.hidden = true;
        popover.innerHTML = "";
      }
      const input = document.getElementById("conversation-input");
      if (input && typeof input.removeAttribute === "function") {
        input.removeAttribute("aria-activedescendant");
      }
    }

    function renderAtFilePopover() {
      if (typeof document === "undefined") return;
      const popover = document.getElementById("at-file-popover");
      if (!popover) return;
      if (!atFilePopoverOpen || atFileItems.length === 0) {
        popover.hidden = true;
        popover.innerHTML = "";
        const input = document.getElementById("conversation-input");
        if (input && typeof input.removeAttribute === "function") {
          input.removeAttribute("aria-activedescendant");
        }
        return;
      }
      if (atFileActiveIndex < 0) atFileActiveIndex = 0;
      if (atFileActiveIndex >= atFileItems.length) atFileActiveIndex = atFileItems.length - 1;
      let html = "";
      for (let i = 0; i < atFileItems.length; i++) {
        const path = atFileItems[i];
        const parts = splitFilePathForDisplay(path);
        const active = i === atFileActiveIndex;
        const dirHtml = parts.dir
          ? '<span class="at-file-dir">' + escapeHtml(parts.dir) + "</span>"
          : "";
        const nameHtml = '<span class="at-file-name">' + escapeHtml(parts.name) + "</span>";
        html +=
          '<button type="button" id="at-file-option-' + String(i) + '"' +
            ' class="at-file-item' + (active ? " active" : "") + '"' +
            ' role="option" aria-selected="' + (active ? "true" : "false") + '"' +
            ' data-at-file-index="' + String(i) + '"' +
            ' data-at-file-path="' + escapeHtml(path) + '">' +
            dirHtml +
            nameHtml +
          "</button>";
      }
      popover.innerHTML = html;
      popover.hidden = false;
      const input = document.getElementById("conversation-input");
      if (input && typeof input.setAttribute === "function") {
        input.setAttribute("aria-activedescendant", "at-file-option-" + String(atFileActiveIndex));
      }
      if (typeof popover.querySelector === "function") {
        const activeEl = popover.querySelector(".at-file-item.active");
        if (activeEl && typeof activeEl.scrollIntoView === "function") {
          activeEl.scrollIntoView({ block: "nearest" });
        }
      }
    }

    function moveAtFileSelection(delta) {
      if (!atFilePopoverOpen || atFileItems.length === 0) return;
      atFileActiveIndex = ((atFileActiveIndex + delta) % atFileItems.length + atFileItems.length) % atFileItems.length;
      renderAtFilePopover();
    }

    function selectAtFileItem(index) {
      if (!Number.isInteger(index) || index < 0 || index >= atFileItems.length) {
        return false;
      }
      const chosenPath = atFileItems[index];
      const input = typeof document !== "undefined" ? document.getElementById("conversation-input") : null;
      const range = detectAtFileToken(input) || atFileRange;
      if (!input || !range) {
        closeAtFilePopover();
        return false;
      }
      const value = typeof input.value === "string" ? input.value : "";
      const before = value.slice(0, range.start);
      const after = value.slice(range.end);
      const needsSpace = !after.startsWith(" ");
      const nextValue = before + chosenPath + (needsSpace ? " " : "") + after;
      const nextCaret = before.length + chosenPath.length + 1;
      input.value = nextValue;
      setComposerSelection(input, nextCaret);
      closeAtFilePopover();
      pruneDeletedPastes(input.value);
      if (typeof window !== "undefined") {
        resizeComposer();
      }
      updateComposerMode();
      if (typeof input.focus === "function") {
        input.focus();
      }
      return true;
    }

    async function fetchAtFileSuggestions(token, reqSeq, reqGen) {
      if (reqSeq !== atFileRequestSeq || reqGen !== surfaceSwitchGeneration || pollingStopped) {
        return;
      }
      if (typeof fetch !== "function") {
        return;
      }
      const route = apiUrl("/api/files?q=" + encodeURIComponent(token) + "&limit=" + String(AT_FILE_LIMIT));
      let res;
      try {
        res = await authFetch(route);
      } catch (_) {
        if (reqSeq === atFileRequestSeq) {
          closeAtFilePopover();
        }
        return;
      }
      if (reqSeq !== atFileRequestSeq || reqGen !== surfaceSwitchGeneration || pollingStopped) {
        return;
      }
      if (!res || !res.ok) {
        closeAtFilePopover();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (_) {
        if (reqSeq === atFileRequestSeq) {
          closeAtFilePopover();
        }
        return;
      }
      if (reqSeq !== atFileRequestSeq || reqGen !== surfaceSwitchGeneration || pollingStopped) {
        return;
      }
      const input = typeof document !== "undefined" ? document.getElementById("conversation-input") : null;
      const currentMatch = detectAtFileToken(input);
      if (!currentMatch) {
        closeAtFilePopover();
        return;
      }
      const files = isPlainObject(data) && Array.isArray(data.files)
        ? data.files.filter(f => typeof f === "string" && f.length > 0)
        : [];
      if (files.length === 0) {
        atFilePopoverOpen = false;
        atFileItems = [];
        atFileActiveIndex = 0;
        renderAtFilePopover();
        return;
      }
      atFileRange = { start: currentMatch.start, end: currentMatch.end };
      atFileQuery = currentMatch.token;
      atFileItems = files;
      atFileActiveIndex = 0;
      atFilePopoverOpen = true;
      renderAtFilePopover();
    }

    function updateAtFileAutocomplete() {
      if (typeof document === "undefined") return;
      const input = document.getElementById("conversation-input");
      const match = detectAtFileToken(input);
      if (!match) {
        if (atFilePopoverOpen || atFileDebounceTimer !== null || atFileRange !== null) {
          closeAtFilePopover();
        }
        return;
      }
      atFileRange = { start: match.start, end: match.end };
      atFileQuery = match.token;
      if (atFileDebounceTimer !== null) {
        clearTimeout(atFileDebounceTimer);
        atFileDebounceTimer = null;
      }
      const reqSeq = ++atFileRequestSeq;
      const reqGen = surfaceSwitchGeneration;
      atFileDebounceTimer = setTimeout(() => {
        atFileDebounceTimer = null;
        fetchAtFileSuggestions(match.token, reqSeq, reqGen);
      }, AT_FILE_DEBOUNCE_MS);
    }

    const SLASH_COMMANDS = [
      {
        name: "clear",
        argHint: "",
        takesArg: false,
        description: "Reset context window (keeps scrollback)",
        run() {
          if (sessionBusy && typeof showStatusToast === "function") {
            showStatusToast("Busy \u2014 wait or stop turn");
          }
          return resetSessionContext();
        },
      },
      {
        name: "model",
        argHint: "[name]",
        takesArg: true,
        description: "Switch model or focus model selector",
        run(arg) {
          const query = String(arg || "").trim();
          const select = typeof document !== "undefined" ? document.getElementById("model-select") : null;
          if (!query) {
            if (select && !select.disabled && typeof select.focus === "function") {
              select.focus();
              return true;
            }
            if (typeof openCommandPalette === "function") {
              openCommandPalette();
              return true;
            }
            return false;
          }
          const needle = query.toLowerCase();
          const candidates = Array.isArray(modelsList) && modelsList.length > 0
            ? modelsList.map(m => ({
                id: typeof m.id === "string" ? m.id : "",
                label: typeof m.label === "string" ? m.label : (typeof m.id === "string" ? m.id : ""),
              }))
            : (select && select.options
                ? Array.from(select.options).map(opt => {
                    if (!opt || typeof opt.value !== "string" || !opt.value) {
                      throw new Error("#model-select option is missing value");
                    }
                    if (typeof opt.textContent !== "string" || !opt.textContent) {
                      throw new Error("#model-select option is missing textContent");
                    }
                    return {
                      id: opt.value,
                      label: opt.textContent,
                    };
                  })
                : []);
          const exact = candidates.find(
            c => c.id.toLowerCase() === needle || c.label.toLowerCase() === needle
          );
          const partial = exact || candidates.find(
            c => c.id.toLowerCase().includes(needle) || c.label.toLowerCase().includes(needle)
          );
          if (partial && partial.id) {
            return changeModel(partial.id);
          }
          if (typeof showStatusToast === "function") {
            showStatusToast("Unknown model: " + query);
          }
          if (select && !select.disabled && typeof select.focus === "function") {
            select.focus();
          }
          return false;
        },
      },
      {
        name: "effort",
        argHint: "[low|medium|high|default]",
        takesArg: true,
        description: "Switch thinking effort or focus selector",
        run(arg) {
          const query = String(arg || "").trim().toLowerCase();
          const select = typeof document !== "undefined" ? document.getElementById("effort-select") : null;
          if (!query) {
            if (select && !select.disabled && typeof select.focus === "function") {
              select.focus();
              return true;
            }
            if (typeof showStatusToast === "function") {
              showStatusToast("Effort is not supported for this model");
            }
            return false;
          }
          if (query === "default") {
            return changeEffort(null);
          }
          if (query === "low" || query === "medium" || query === "high" || query === "max") {
            return changeEffort(query);
          }
          if (typeof showStatusToast === "function") {
            showStatusToast("Unknown effort: " + query + " (use low, medium, high, or default)");
          }
          return false;
        },
      },
      {
        name: "mode",
        argHint: "[ask|trusted|auto]",
        takesArg: true,
        description: "Cycle or set permission mode (ask, trusted, auto)",
        run(arg) {
          const query = String(arg || "").trim().toLowerCase();
          if (!query) {
            if (typeof cycleSurfacePermissionMode === "function") {
              return cycleSurfacePermissionMode();
            }
            return false;
          }
          const target = typeof normalizePermissionMode === "function"
            ? normalizePermissionMode(query)
            : null;
          if (target && typeof postSurfacePermissionMode === "function") {
            return postSurfacePermissionMode(target);
          }
          if (typeof showStatusToast === "function") {
            showStatusToast("Unknown mode: " + query + " (use ask, trusted, or auto)");
          }
          return false;
        },
      },
      {
        name: "yolo",
        argHint: "",
        takesArg: false,
        description: "Toggle Auto (YOLO) permission mode",
        run() {
          if (typeof postSurfacePermissionMode === "function") {
            return postSurfacePermissionMode(surfacePermissionMode === "auto" ? "ask" : "auto");
          }
          return false;
        },
      },
      {
        name: "reload",
        argHint: "[all]",
        takesArg: true,
        description: "Reload active surface (or /reload all)",
        run(arg) {
          const query = String(arg || "").trim().toLowerCase();
          if (query === "all") {
            if (typeof handleReloadAllStale === "function") {
              return handleReloadAllStale();
            }
            return false;
          }
          if (typeof handleSurfaceReload === "function") {
            return handleSurfaceReload();
          }
          return false;
        },
      },
      {
        name: "cost",
        argHint: "",
        takesArg: false,
        description: "Open Usage & Cost panel",
        run() {
          const usageLink = typeof document !== "undefined" ? document.getElementById("usage-link") : null;
          if (!usageLink) {
            throw new Error("missing #usage-link");
          }
          if (typeof usageLink.click === "function") {
            usageLink.click();
            return true;
          }
          const href = typeof usageLink.getAttribute === "function" ? usageLink.getAttribute("href") : null;
          if (!href) {
            throw new Error("#usage-link is missing href attribute");
          }
          if (typeof window !== "undefined" && window.location) {
            window.location.href = href;
            return true;
          }
          return false;
        },
      },
      {
        name: "new",
        argHint: "",
        takesArg: false,
        description: "Open inline new-surface folder input",
        run() {
          if (typeof openRailStartForm === "function") {
            return openRailStartForm({ ensureRailOpen: true });
          }
          if (typeof openNewSurfaceFlow === "function") {
            openNewSurfaceFlow();
            return true;
          }
          return false;
        },
      },
      {
        name: "shortcuts",
        argHint: "",
        takesArg: false,
        description: "Open Keyboard Shortcuts",
        run() {
          if (typeof openShortcutsModal === "function") {
            openShortcutsModal();
            return true;
          }
          return false;
        },
      },
    ];

    let slashCmdPopoverOpen = false;
    let slashCmdItems = [];
    let slashCmdActiveIndex = 0;

    function parseSlashInput(value) {
      if (typeof value !== "string" || !value.startsWith("/")) return null;
      if (isShellModeValue(value)) return null;
      if (value.includes("\n") || value.includes("\r")) return null;
      const m = /^\/([^\s]*)(?:\s+(.*))?$/.exec(value);
      if (!m) return null;
      const hasSpace = /\s/.test(value);
      return {
        token: m[1].toLowerCase(),
        hasSpace,
        arg: typeof m[2] === "string" ? m[2].trim() : "",
      };
    }

    function findExactSlashCommand(name) {
      if (typeof name !== "string" || !name) {
        throw new Error("findExactSlashCommand requires a non-empty command name");
      }
      const lower = name.toLowerCase();
      return SLASH_COMMANDS.find(c => c.name === lower) || null;
    }

    function filterSlashCommands(token) {
      const q = String(token || "").toLowerCase();
      if (!q) return SLASH_COMMANDS.slice();
      const exact = [];
      const prefix = [];
      const contains = [];
      for (const cmd of SLASH_COMMANDS) {
        if (cmd.name === q) {
          exact.push(cmd);
        } else if (cmd.name.startsWith(q)) {
          prefix.push(cmd);
        } else if (cmd.name.includes(q) || cmd.description.toLowerCase().includes(q)) {
          contains.push(cmd);
        }
      }
      return exact.concat(prefix, contains);
    }

    function closeSlashCmdPopover() {
      slashCmdPopoverOpen = false;
      slashCmdItems = [];
      slashCmdActiveIndex = 0;
      if (typeof document === "undefined") return;
      const popover = document.getElementById("slash-cmd-popover");
      if (popover) {
        popover.hidden = true;
        popover.innerHTML = "";
      }
      const input = document.getElementById("conversation-input");
      if (input && !atFilePopoverOpen && typeof input.removeAttribute === "function") {
        input.removeAttribute("aria-activedescendant");
      }
    }

    function renderSlashCmdPopover() {
      if (typeof document === "undefined") return;
      const popover = document.getElementById("slash-cmd-popover");
      if (!popover) return;
      if (!slashCmdPopoverOpen || slashCmdItems.length === 0) {
        popover.hidden = true;
        popover.innerHTML = "";
        const input = document.getElementById("conversation-input");
        if (input && !atFilePopoverOpen && typeof input.removeAttribute === "function") {
          input.removeAttribute("aria-activedescendant");
        }
        return;
      }
      if (slashCmdActiveIndex < 0) slashCmdActiveIndex = 0;
      if (slashCmdActiveIndex >= slashCmdItems.length) slashCmdActiveIndex = slashCmdItems.length - 1;
      let html = "";
      for (let i = 0; i < slashCmdItems.length; i++) {
        const cmd = slashCmdItems[i];
        const active = i === slashCmdActiveIndex;
        const argHtml = cmd.argHint
          ? '<span class="slash-cmd-arg">' + escapeHtml(cmd.argHint) + "</span>"
          : "";
        html +=
          '<button type="button" id="slash-cmd-option-' + String(i) + '"' +
            ' class="slash-cmd-item' + (active ? " active" : "") + '"' +
            ' role="option" aria-selected="' + (active ? "true" : "false") + '"' +
            ' data-slash-cmd-index="' + String(i) + '"' +
            ' data-slash-cmd-name="' + escapeHtml(cmd.name) + '">' +
            '<span class="slash-cmd-main">' +
              '<span class="slash-cmd-name">/' + escapeHtml(cmd.name) + "</span>" +
              argHtml +
            "</span>" +
            '<span class="slash-cmd-desc">' + escapeHtml(cmd.description) + "</span>" +
          "</button>";
      }
      popover.innerHTML = html;
      popover.hidden = false;
      const input = document.getElementById("conversation-input");
      if (input && typeof input.setAttribute === "function") {
        input.setAttribute("aria-activedescendant", "slash-cmd-option-" + String(slashCmdActiveIndex));
      }
      if (typeof popover.querySelector === "function") {
        const activeEl = popover.querySelector(".slash-cmd-item.active");
        if (activeEl && typeof activeEl.scrollIntoView === "function") {
          activeEl.scrollIntoView({ block: "nearest" });
        }
      }
    }

    function moveSlashCmdSelection(delta) {
      if (!slashCmdPopoverOpen || slashCmdItems.length === 0) return;
      slashCmdActiveIndex = ((slashCmdActiveIndex + delta) % slashCmdItems.length + slashCmdItems.length) % slashCmdItems.length;
      renderSlashCmdPopover();
    }

    function completeSlashCommandByIndex(index) {
      if (!Number.isInteger(index) || index < 0 || index >= slashCmdItems.length) {
        return false;
      }
      const cmd = slashCmdItems[index];
      const input = typeof document !== "undefined" ? document.getElementById("conversation-input") : null;
      if (!input) {
        closeSlashCmdPopover();
        return false;
      }
      const nextValue = "/" + cmd.name + (cmd.takesArg ? " " : "");
      input.value = nextValue;
      setComposerSelection(input, nextValue.length);
      if (typeof window !== "undefined") {
        resizeComposer();
      }
      updateComposerMode();
      updateSlashCmdAutocomplete();
      if (typeof input.focus === "function") {
        input.focus();
      }
      return true;
    }

    function runSlashCommandAndClear(cmd, arg) {
      closeSlashCmdPopover();
      const input = typeof document !== "undefined" ? document.getElementById("conversation-input") : null;
      if (input) {
        input.value = "";
        if (typeof window !== "undefined") {
          resizeComposer();
        }
      }
      resetComposerHistoryNavigation(true);
      setComposerError("");
      updateComposerMode();
      cmd.run(arg || "");
      return true;
    }

    function executeSlashCommandByIndex(index) {
      if (!Number.isInteger(index) || index < 0 || index >= slashCmdItems.length) {
        return false;
      }
      const cmd = slashCmdItems[index];
      return runSlashCommandAndClear(cmd, "");
    }

    function tryExecuteSlashCommand(rawValue) {
      if (typeof rawValue !== "string") {
        throw new Error("tryExecuteSlashCommand requires a string rawValue");
      }
      const parsed = parseSlashInput(rawValue.trim());
      if (!parsed || !parsed.token) return false;
      const cmd = findExactSlashCommand(parsed.token);
      if (!cmd) return false;
      return runSlashCommandAndClear(cmd, parsed.arg);
    }

    function updateSlashCmdAutocomplete() {
      if (typeof document === "undefined") return;
      const input = document.getElementById("conversation-input");
      if (!input) return;
      const parsed = parseSlashInput(typeof input.value === "string" ? input.value : "");
      if (!parsed || parsed.hasSpace) {
        if (slashCmdPopoverOpen) {
          closeSlashCmdPopover();
        }
        return;
      }
      const matches = filterSlashCommands(parsed.token);
      if (matches.length === 0) {
        closeSlashCmdPopover();
        return;
      }
      if (atFilePopoverOpen) {
        closeAtFilePopover();
      }
      const prevActiveName = slashCmdItems[slashCmdActiveIndex] ? slashCmdItems[slashCmdActiveIndex].name : "";
      slashCmdItems = matches;
      const preservedIdx = prevActiveName ? matches.findIndex(c => c.name === prevActiveName) : -1;
      slashCmdActiveIndex = preservedIdx >= 0 ? preservedIdx : 0;
      slashCmdPopoverOpen = true;
      renderSlashCmdPopover();
    }

    function handleComposerInput() {
      const input = document.getElementById("conversation-input");
      if (!input) {
        throw new Error("missing #conversation-input");
      }
      resetComposerHistoryNavigation(false);
      pruneDeletedPastes(input.value);
      resizeComposer();
      updateComposerMode();
      updateSlashCmdAutocomplete();
      if (!slashCmdPopoverOpen) {
        updateAtFileAutocomplete();
      }
    }

    function handleComposerKeydown(e) {
      if (e.isComposing || e.keyCode === 229) return;
      if (slashCmdPopoverOpen && slashCmdItems.length > 0) {
        if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          moveSlashCmdSelection(e.key === "ArrowDown" ? 1 : -1);
          return;
        }
        if (e.key === "Tab" && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          completeSlashCommandByIndex(slashCmdActiveIndex);
          return;
        }
        if (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          executeSlashCommandByIndex(slashCmdActiveIndex);
          return;
        }
        if (e.key === "Escape") {
          e.preventDefault();
          if (typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          closeSlashCmdPopover();
          return;
        }
      }
      if (atFilePopoverOpen && atFileItems.length > 0) {
        if ((e.key === "ArrowDown" || e.key === "ArrowUp") && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) {
          e.preventDefault();
          moveAtFileSelection(e.key === "ArrowDown" ? 1 : -1);
          return;
        }
        if (
          (e.key === "Enter" && !e.shiftKey && !e.ctrlKey && !e.metaKey && !e.altKey) ||
          (e.key === "Tab" && !e.ctrlKey && !e.metaKey && !e.altKey)
        ) {
          e.preventDefault();
          selectAtFileItem(atFileActiveIndex);
          return;
        }
        if (e.key === "Escape") {
          e.preventDefault();
          if (typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          closeAtFilePopover();
          return;
        }
      }
      if (
        e.key === "Tab" &&
        e.shiftKey &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !slashCmdPopoverOpen &&
        !atFilePopoverOpen
      ) {
        e.preventDefault();
        if (typeof cycleSurfacePermissionMode === "function") {
          cycleSurfacePermissionMode();
        }
        return;
      }
      if (e.key === "Enter") {
        const isInterruptShortcut =
          ((e.ctrlKey && !e.metaKey) || (e.metaKey && !e.ctrlKey)) &&
          !e.shiftKey &&
          !e.altKey;
        if (isInterruptShortcut) {
          e.preventDefault();
          submitMessage({ interrupt: true });
          return;
        }
        if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) return;
        e.preventDefault();
        const form = document.getElementById("conversation-form");
        if (!form) {
          throw new Error("missing #conversation-form");
        }
        form.requestSubmit();
        return;
      }
      if (e.key === "ArrowUp" || e.key === "ArrowDown") {
        if (e.shiftKey || e.ctrlKey || e.metaKey || e.altKey) return;
        handleComposerHistoryKeydown(e);
      }
    }

    function handleComposerPaste(e) {
      const input = document.getElementById("conversation-input");
      const dt = e && e.clipboardData;
      if (!dt) return;
      const files = extractFilesFromDataTransfer(dt);
      if (files.length > 0) {
        e.preventDefault();
        uploadAttachmentFiles(files);
        return;
      }
      const text = typeof dt.getData === "function" ? dt.getData("text/plain") : "";
      if (!needsPasteMarker(text)) return;
      e.preventDefault();
      nextPasteNumber += 1;
      const n = nextPasteNumber;
      const marker = pasteMarker(n, text);
      pendingPastes.set(n, { n, text, marker });
      if (!input) {
        throw new Error("missing #conversation-input");
      }
      insertAtCursor(input, marker);
      resetComposerHistoryNavigation(false);
      pruneDeletedPastes(input.value);
      resizeComposer();
      updateComposerMode();
    }

    const activeToolObjectUrls = new Map();

    function attachmentUrl(id) {
      return apiUrl("/api/session/attachments/" + encodeURIComponent(id));
    }

    function getImageAttachments(attachments) {
      if (!Array.isArray(attachments) || attachments.length === 0) return [];
      return attachments.filter(att => isValidAttachmentMeta(att) && att.image);
    }

    function renderToolScreenshotPreviews(attachments) {
      const images = getImageAttachments(attachments);
      if (images.length === 0) return "";
      let html = '<div class="tool-screenshot-previews">';
      for (const att of images) {
        const url = attachmentUrl(att.id);
        const safeId = escapeHtml(att.id);
        const safeName = escapeHtml(att.name);
        const safeUrl = escapeHtml(url);
        const sizeLabel = formatAttachmentSize(att.size);
        html +=
          '<a class="tool-screenshot-preview" href="' + safeUrl + '" target="_blank" rel="noopener noreferrer" data-attachment-id="' + safeId + '" data-attachment-url="' + safeUrl + '" title="' + safeName + ' (' + escapeHtml(sizeLabel) + ') — open full size in new tab">' +
            '<img class="tool-screenshot-thumb" alt="' + safeName + '" data-attachment-id="' + safeId + '" loading="lazy">' +
            '<span class="tool-screenshot-caption">' + safeName + ' (' + escapeHtml(sizeLabel) + ')</span>' +
          '</a>';
      }
      html += '</div>';
      return html;
    }

    async function loadToolScreenshotPreview(linkEl, attId, startGen) {
      if (!surfaceToken) return;
      const img = typeof linkEl.querySelector === "function" ? linkEl.querySelector(".tool-screenshot-thumb") : null;
      const cached = activeToolObjectUrls.get(attId);
      if (cached) {
        linkEl.href = cached;
        if (img) img.src = cached;
        return;
      }
      const url = "/api/session/attachments/" + encodeURIComponent(attId);
      let res;
      try {
        res = await fetchWithRetry(url);
      } catch (_) {
        return;
      }
      if (startGen !== surfaceSwitchGeneration) return;
      if (!res || !res.ok || typeof res.blob !== "function") return;
      let blob;
      try {
        blob = await res.blob();
      } catch (_) {
        return;
      }
      if (startGen !== surfaceSwitchGeneration) return;
      if (typeof URL === "undefined" || typeof URL.createObjectURL !== "function") return;
      const objectUrl = URL.createObjectURL(blob);
      const prev = activeToolObjectUrls.get(attId);
      if (prev && prev !== objectUrl) {
        if (typeof URL.revokeObjectURL !== "function") {
          throw new Error(
            "URL is missing revokeObjectURL() while replacing screenshot preview " + attId
          );
        }
        URL.revokeObjectURL(prev);
      }
      activeToolObjectUrls.set(attId, objectUrl);
      linkEl.href = objectUrl;
      if (img) img.src = objectUrl;
    }

    function hydrateToolScreenshotPreviews(rootEl) {
      if (!rootEl || typeof rootEl.querySelectorAll !== "function") return;
      const links = rootEl.querySelectorAll(".tool-screenshot-preview[data-attachment-id]");
      if (!links || links.length === 0) return;
      const startGen = surfaceSwitchGeneration;
      for (const link of links) {
        if (!link || (link.dataset && link.dataset.loaded === "1")) continue;
        const attId = link.dataset
          ? link.dataset.attachmentId
          : (typeof link.getAttribute === "function" ? link.getAttribute("data-attachment-id") : null);
        if (!attId) continue;
        if (link.dataset) link.dataset.loaded = "1";
        loadToolScreenshotPreview(link, attId, startGen);
      }
    }

    function revokeMessageObjectUrl(seq) {
      const prev = activeObjectUrlsBySeq.get(seq);
      if (prev) {
        if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
          URL.revokeObjectURL(prev);
        }
        activeObjectUrlsBySeq.delete(seq);
      }
    }

    function revokeAllMessageObjectUrls() {
      for (const seq of Array.from(activeObjectUrlsBySeq.keys())) {
        revokeMessageObjectUrl(seq);
      }
      for (const [attId, objectUrl] of Array.from(activeToolObjectUrls.entries())) {
        if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
          URL.revokeObjectURL(objectUrl);
        }
        activeToolObjectUrls.delete(attId);
      }
    }

    function resetAttachmentMarkerButtons(entryEl, exceptBtn) {
      if (!entryEl || typeof entryEl.querySelectorAll !== "function") return;
      const btns = entryEl.querySelectorAll(".msg-marker-image, .msg-marker-file");
      for (const other of btns) {
        if (other === exceptBtn) continue;
        other.setAttribute("aria-expanded", "false");
        other.classList.remove("expanded");
      }
    }

    async function handleMessageMarkerClick(btn) {
      const seq = Number(btn.dataset.msgSeq);
      const kind = btn.dataset.markerKind;
      const lookup = userMessageDataBySeq.get(seq);
      if (!lookup) return;

      if (kind === "paste") {
        const n = Number(btn.dataset.pasteN);
        const paste = lookup.pastesByN.get(n);
        if (!paste) return;
        const isExpanded = btn.getAttribute("aria-expanded") === "true";
        const next = btn.nextElementSibling;
        if (isExpanded) {
          btn.setAttribute("aria-expanded", "false");
          btn.classList.remove("expanded");
          if (next && next.classList && next.classList.contains("msg-paste-body")) {
            next.remove();
          }
          return;
        }
        btn.setAttribute("aria-expanded", "true");
        btn.classList.add("expanded");
        if (next && next.classList && next.classList.contains("msg-paste-body")) {
          next.textContent = paste.text;
        } else {
          const pre = document.createElement("pre");
          pre.className = "msg-paste-body";
          pre.textContent = paste.text;
          if (typeof btn.insertAdjacentElement === "function") {
            btn.insertAdjacentElement("afterend", pre);
          } else if (btn.parentNode && typeof btn.parentNode.insertBefore === "function") {
            btn.parentNode.insertBefore(pre, btn.nextSibling || null);
          }
        }
        return;
      }

      const entryEl = typeof btn.closest === "function" ? btn.closest(".entry.msg-line.user") : null;
      const previewEl = entryEl && typeof entryEl.querySelector === "function"
        ? entryEl.querySelector(".msg-attachment-preview")
        : null;
      if (!previewEl) return;

      const attId = btn.dataset.attachmentId;
      const att = lookup.attachmentsById.get(attId);
      if (!att) return;

      const alreadyOpen = btn.getAttribute("aria-expanded") === "true";
      const loadToken = (imageLoadSeqByMsgSeq.get(seq) || 0) + 1;
      imageLoadSeqByMsgSeq.set(seq, loadToken);

      if (alreadyOpen) {
        btn.setAttribute("aria-expanded", "false");
        btn.classList.remove("expanded");
        revokeMessageObjectUrl(seq);
        previewEl.hidden = true;
        previewEl.textContent = "";
        return;
      }

      resetAttachmentMarkerButtons(entryEl, btn);
      btn.setAttribute("aria-expanded", "true");
      btn.classList.add("expanded");
      revokeMessageObjectUrl(seq);

      if (kind === "file") {
        previewEl.hidden = false;
        previewEl.textContent = "";
        const info = document.createElement("div");
        info.className = "msg-preview-file";
        info.textContent = att.name + " (" + formatAttachmentSize(att.size) + ")";
        previewEl.appendChild(info);
        return;
      }

      if (kind === "image") {
        previewEl.hidden = false;
        previewEl.textContent = "";
        if (!surfaceToken) {
          const errEl = document.createElement("div");
          errEl.className = "msg-preview-error";
          errEl.textContent = MISSING_TOKEN_MSG;
          previewEl.appendChild(errEl);
          return;
        }
        const loadingEl = document.createElement("div");
        loadingEl.className = "msg-preview-meta";
        loadingEl.textContent = "Loading " + att.name + "...";
        previewEl.appendChild(loadingEl);

        const url = "/api/session/attachments/" + encodeURIComponent(att.id);
        let res;
        try {
          res = await fetchWithRetry(url);
        } catch (err) {
          if (imageLoadSeqByMsgSeq.get(seq) !== loadToken) return;
          previewEl.textContent = "";
          const errEl = document.createElement("div");
          errEl.className = "msg-preview-error";
          errEl.textContent = url + " failed: " + (err && err.message ? err.message : String(err));
          previewEl.appendChild(errEl);
          return;
        }
        if (imageLoadSeqByMsgSeq.get(seq) !== loadToken) return;
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, url);
          if (imageLoadSeqByMsgSeq.get(seq) !== loadToken) return;
          previewEl.textContent = "";
          const errEl = document.createElement("div");
          errEl.className = "msg-preview-error";
          errEl.textContent = errMsg;
          previewEl.appendChild(errEl);
          return;
        }
        const blob = await res.blob();
        if (imageLoadSeqByMsgSeq.get(seq) !== loadToken) return;
        const objectUrl = URL.createObjectURL(blob);
        revokeMessageObjectUrl(seq);
        activeObjectUrlsBySeq.set(seq, objectUrl);
        previewEl.textContent = "";
        const img = document.createElement("img");
        img.className = "msg-preview-img";
        img.src = objectUrl;
        img.alt = att.name;
        previewEl.appendChild(img);
        const caption = document.createElement("div");
        caption.className = "msg-preview-meta";
        caption.textContent = att.name + " (" + formatAttachmentSize(att.size) + ")";
        previewEl.appendChild(caption);
      }
    }

    async function submitApprovalAnswer(id, answer) {
      const reqGen = surfaceSwitchGeneration;
      const threadEl = document.getElementById("conversation-thread");
      const card = findApprovalCard(threadEl, id);
      const errEl = card ? card.querySelector(".approval-error") : null;
      const rec = approvalsById.get(id);
      const setErr = (msg) => {
        if (rec) rec.error = msg || "";
        if (errEl) {
          errEl.textContent = msg;
          errEl.hidden = !msg;
        }
        renderPendingApprovalBar();
      };
      if (!surfaceToken) {
        setErr(MISSING_TOKEN_MSG);
        return;
      }
      if (rec && (rec.answer !== null || rec.inFlight)) {
        return;
      }
      if (rec) {
        rec.inFlight = true;
        rec.error = "";
      }
      if (errEl) {
        errEl.textContent = "";
        errEl.hidden = true;
      }
      const btns = card ? card.querySelectorAll(".approval-btn") : [];
      for (const btn of btns) {
        btn.disabled = true;
      }
      renderPendingApprovalBar();
      const route = "/api/session/approvals/" + encodeURIComponent(id);
      let res;
      try {
        res = await fetchWithRetry(route, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ answer })
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        if (rec) rec.inFlight = false;
        if (surfaceToken && (!rec || rec.answer === null)) {
          for (const btn of btns) {
            btn.disabled = false;
          }
        }
        setErr(route + " failed: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      if (res.status === 404) {
        answeredApprovalIds.set(id, "no");
        markApprovalCardAnswered(threadEl, id, "no");
        return;
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, route);
        if (reqGen !== surfaceSwitchGeneration) return;
        if (rec) rec.inFlight = false;
        if (res.status !== 409 && surfaceToken && (!rec || rec.answer === null)) {
          for (const btn of btns) {
            btn.disabled = false;
          }
        }
        setErr(errMsg);
        return;
      }
      markApprovalCardAnswered(threadEl, id, answer);
    }

    async function submitMcpAlwaysAllowApproval(id, server, tool) {
      const reqGen = surfaceSwitchGeneration;
      const threadEl = document.getElementById("conversation-thread");
      const card = findApprovalCard(threadEl, id);
      const errEl = card ? card.querySelector(".approval-error") : null;
      const rec = approvalsById.get(id);
      const setErr = (msg) => {
        if (rec) rec.error = msg || "";
        if (errEl) {
          errEl.textContent = msg;
          errEl.hidden = !msg;
        }
        renderPendingApprovalBar();
      };
      if (!surfaceToken) {
        setErr(MISSING_TOKEN_MSG);
        return;
      }
      if (rec && (rec.answer !== null || rec.inFlight)) {
        return;
      }
      const resolvedServer = server || (rec && rec.mcp_tool ? rec.mcp_tool.server : "");
      const resolvedTool = tool || (rec && rec.mcp_tool ? rec.mcp_tool.tool : "");
      if (!resolvedServer || !resolvedTool) {
        setErr("Missing MCP tool metadata");
        return;
      }
      if (rec) {
        rec.inFlight = true;
        rec.error = "";
      }
      if (errEl) {
        errEl.textContent = "";
        errEl.hidden = true;
      }
      const btns = card ? card.querySelectorAll(".approval-btn") : [];
      for (const btn of btns) {
        btn.disabled = true;
      }
      renderPendingApprovalBar();
      const reenableIfPending = () => {
        if (rec) rec.inFlight = false;
        if (surfaceToken && (!rec || rec.answer === null)) {
          for (const btn of btns) {
            btn.disabled = false;
          }
        }
        renderPendingApprovalBar();
      };
      const ruleRoute = "/api/mcp/servers/" + encodeURIComponent(resolvedServer) + "/tools/" + encodeURIComponent(resolvedTool) + "/approval";
      let ruleRes;
      try {
        ruleRes = await fetchWithRetry(ruleRoute, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ approval: "auto" })
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        reenableIfPending();
        setErr(ruleRoute + " failed: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      if (!ruleRes.ok) {
        const errMsg = await parseErrorPayload(ruleRes, ruleRoute);
        if (reqGen !== surfaceSwitchGeneration) return;
        reenableIfPending();
        setErr(errMsg);
        return;
      }
      let ruleData = null;
      try {
        ruleData = await ruleRes.json();
      } catch (_) {
        ruleData = null;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      if (isPlainObject(ruleData) && isPlainObject(ruleData.server)) {
        upsertMcpServer(ruleData.server);
        renderIntegrationsPanel();
      }
      const answerRoute = "/api/session/approvals/" + encodeURIComponent(id);
      let answerRes;
      try {
        answerRes = await fetchWithRetry(answerRoute, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ answer: "yes" })
        });
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        reenableIfPending();
        setErr(answerRoute + " failed: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      if (answerRes.status === 404) {
        answeredApprovalIds.set(id, "no");
        markApprovalCardAnswered(threadEl, id, "no");
        return;
      }
      if (answerRes.status === 409) {
        const resolvedAnswer = (rec && rec.answer !== null) ? rec.answer : "yes";
        markApprovalCardAnswered(threadEl, id, resolvedAnswer);
        return;
      }
      if (!answerRes.ok) {
        const errMsg = await parseErrorPayload(answerRes, answerRoute);
        if (reqGen !== surfaceSwitchGeneration) return;
        reenableIfPending();
        setErr(errMsg);
        return;
      }
      markApprovalCardAnswered(threadEl, id, "yes");
    }

    function hasActiveSessionWork() {
      return Boolean(
        (sessionState && sessionState.busy) ||
        sessionBusy ||
        shellInFlight ||
        state.streamingShell ||
        hasPendingApproval()
      );
    }

    async function cancelActiveWork() {
      if (!hasActiveSessionWork() || cancelActiveInFlight || !surfaceToken || typeof fetch !== "function") {
        return false;
      }
      const reqGen = surfaceSwitchGeneration;
      cancelActiveInFlight = true;
      updateWorkingState();
      if (commandPaletteOpen && typeof renderCommandPaletteList === "function") {
        renderCommandPaletteList();
      }
      try {
        const res = await authFetch("/api/session/cancel", {
          method: "POST",
        });
        if (reqGen !== surfaceSwitchGeneration || !res) {
          return false;
        }
        if (res.status === 403) {
          clearSurfaceToken();
          return false;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/session/cancel");
          if (reqGen !== surfaceSwitchGeneration) return false;
          if (typeof showStatusToast === "function") {
            showStatusToast(errMsg);
          }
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
        if (isPlainObject(data) && data.cancelled) {
          if (data.kind === "approval") {
            const threadEl = document.getElementById("conversation-thread");
            pendingApprovalFromSession = false;
            for (const item of getPendingApprovals()) {
              answeredApprovalIds.set(item.id, "no");
              markApprovalCardAnswered(threadEl, item.id, "no");
            }
            renderPendingApprovalBar();
          }
          if (typeof showStatusToast === "function") {
            const label = data.kind === "shell"
              ? "Stopping shell command\u2026"
              : (data.kind === "approval" ? "Dismissed pending approval" : "Stopping turn\u2026");
            showStatusToast(label);
          }
        }
        return Boolean(isPlainObject(data) && data.cancelled);
      } catch (err) {
        if (reqGen === surfaceSwitchGeneration && typeof showStatusToast === "function") {
          showStatusToast("Cancel request failed: " + (err && err.message ? err.message : String(err)));
        }
        return false;
      } finally {
        if (reqGen === surfaceSwitchGeneration) {
          cancelActiveInFlight = false;
          updateWorkingState();
          if (commandPaletteOpen && typeof renderCommandPaletteList === "function") {
            renderCommandPaletteList();
          }
        }
      }
    }

    async function submitMessage(options) {
      if (atFilePopoverOpen) {
        closeAtFilePopover();
      }
      if (slashCmdPopoverOpen) {
        closeSlashCmdPopover();
      }
      const input = document.getElementById("conversation-input");
      const rawInput = input ? input.value : "";
      if (!isShellModeValue(rawInput) && tryExecuteSlashCommand(rawInput)) {
        return;
      }
      const interrupt = Boolean(options && options.interrupt);
      if (!surfaceToken) {
        setComposerError(MISSING_TOKEN_MSG);
        return;
      }
      if (uploadsInFlight > 0) return;
      const reqGen = surfaceSwitchGeneration;
      const sendBtn = document.getElementById("conversation-send");
      if (isShellModeValue(rawInput)) {
        if (shellInFlight && !interrupt) return;
        const quiet = isQuietShellModeValue(rawInput);
        const command = parseShellCommand(rawInput);
        if (!command) {
          setComposerError(quiet ? "Enter a shell command after !!" : "Enter a shell command after !");
          return;
        }
        const willQueue = sessionBusy && !interrupt;
        const shellReqId = ++shellRequestSeq;
        const restoreShellInput = () => {
          if (reqGen !== surfaceSwitchGeneration || shellReqId !== shellRequestSeq) return;
          if (input.value === "") {
            input.value = rawInput;
            resizeComposer();
            updateComposerMode();
          }
        };
        shellInFlight = true;
        setComposerError("");
        input.value = "";
        resizeComposer();
        updateComposerMode();
        if (!willQueue) {
          insertPendingShellCard(command);
        }
        sendBtn.disabled = true;
        const payload = { command, quiet };
        if (interrupt) {
          payload.interrupt = true;
        }
        try {
          const res = await fetchWithRetry("/api/shell", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(payload),
            timeoutMs: 0
          });
          if (reqGen !== surfaceSwitchGeneration) return;
          if (!res.ok) {
            const errMsg = await parseErrorPayload(res, "/api/shell");
            if (reqGen !== surfaceSwitchGeneration || shellReqId !== shellRequestSeq) return;
            setComposerError(errMsg);
            restoreShellInput();
            return;
          }
          let data;
          try {
            data = await res.json();
          } catch (err) {
            if (reqGen !== surfaceSwitchGeneration || shellReqId !== shellRequestSeq) return;
            setComposerError("/api/shell returned invalid JSON: " + (err && err.message ? err.message : String(err)));
            restoreShellInput();
            return;
          }
          if (reqGen !== surfaceSwitchGeneration) return;
          const historyText = (quiet ? "!! " : "! ") + command;
          if (isPlainObject(data) && data.backgrounded === true) {
            if (shellReqId === shellRequestSeq) {
              removePendingShellCard();
            }
            if (typeof data.job_id === "string" && data.job_id) {
              transitionStreamingShellToBackground(data.job_id, {
                job_id: data.job_id,
                command: typeof data.command === "string" ? data.command : command,
                quiet: typeof data.quiet === "boolean" ? data.quiet : quiet,
              });
            }
            pushComposerHistory(historyText);
            recordShellHistoryCommand(historyText);
            resetComposerHistoryNavigation(true);
            if (shellReqId === shellRequestSeq) {
              setComposerError("");
            }
            return;
          }
          if (res.status === 202 || (isPlainObject(data) && data.queued === true)) {
            if (shellReqId === shellRequestSeq) {
              removePendingShellCard();
            }
            const queuedSeq = isPlainObject(data) && typeof data.seq === "number" && Number.isFinite(data.seq)
              ? data.seq
              : null;
            insertQueuedShellCard(command, quiet, queuedSeq);
            pushComposerHistory(historyText);
            recordShellHistoryCommand(historyText);
            resetComposerHistoryNavigation(true);
            if (shellReqId === shellRequestSeq) {
              setComposerError("");
            }
            return;
          }
          if (!isPlainObject(data) || typeof data.seq !== "number" || !Number.isFinite(data.seq)) {
            if (shellReqId === shellRequestSeq) {
              setComposerError("/api/shell: missing or invalid field seq");
              restoreShellInput();
            }
            return;
          }
          composerHistorySeqs.add(data.seq);
          pushComposerHistory(historyText);
          recordShellHistoryCommand(historyText);
          resetComposerHistoryNavigation(true);
          if (shellReqId === shellRequestSeq) {
            setComposerError("");
          }
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration || shellReqId !== shellRequestSeq) return;
          setComposerError("/api/shell failed: " + (err && err.message ? err.message : String(err)));
          restoreShellInput();
        } finally {
          if (reqGen === surfaceSwitchGeneration && shellReqId === shellRequestSeq) {
            shellInFlight = false;
            removePendingShellCard();
            updateComposerMode();
          }
        }
        return;
      }
      const rawText = rawInput.trim();
      pruneDeletedPastes(rawText);
      if (!rawText && pendingAttachments.length === 0) {
        if (interrupt && hasActiveSessionWork()) {
          await cancelActiveWork();
        }
        return;
      }
      const text = buildOutgoingMessageText(rawText, pendingAttachments);
      const reports = attachedReports.map(r => r.id);
      const attachments = pendingAttachments.map(a => a.id);
      const pastes = Array.from(pendingPastes.values()).map(p => ({ n: p.n, text: p.text }));
      const payload = { text, reports, attachments, pastes };
      if (interrupt) {
        payload.interrupt = true;
      }
      sendBtn.disabled = true;
      try {
        const res = await fetchWithRetry("/api/session/messages", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload)
        });
        if (reqGen !== surfaceSwitchGeneration) return;
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/session/messages");
          if (reqGen !== surfaceSwitchGeneration) return;
          setComposerError(errMsg);
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return;
          setComposerError("/api/session/messages returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (reqGen !== surfaceSwitchGeneration) return;
        if (!isPlainObject(data) || typeof data.seq !== "number" || !Number.isFinite(data.seq)) {
          setComposerError("/api/session/messages: missing or invalid field seq");
          return;
        }
        composerHistorySeqs.add(data.seq);
        pushComposerHistory(rawText);
        resetComposerHistoryNavigation(true);
        setComposerError("");
        input.value = "";
        resizeComposer();
        updateComposerMode();
        attachedReports.length = 0;
        pendingAttachments.length = 0;
        pendingPastes.clear();
        nextPasteNumber = 0;
        renderAttachedReports();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        if (isTimeoutAbortError(err)) {
          setComposerError("Sending timed out \u2014 please try again");
        } else {
          setComposerError("/api/session/messages failed: " + (err && err.message ? err.message : String(err)));
        }
      } finally {
        if (reqGen === surfaceSwitchGeneration && sendBtn) {
          sendBtn.disabled = !surfaceToken || uploadsInFlight > 0 || shellInFlight;
        }
      }
    }

    async function changeModel(nextModel) {
      const select = document.getElementById("model-select");
      const prevModel = sessionState ? sessionState.model : "";
      if (!surfaceToken) {
        setHeaderError(MISSING_TOKEN_MSG);
        if (prevModel) select.value = prevModel;
        return;
      }
      let res;
      try {
        res = await fetchWithRetry("/api/session/model", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ model: nextModel })
        });
      } catch (err) {
        setHeaderError("/api/session/model failed: " + (err && err.message ? err.message : String(err)));
        if (prevModel) select.value = prevModel;
        return;
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/session/model");
        setHeaderError(errMsg);
        if (prevModel) select.value = prevModel;
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        setHeaderError("/api/session/model returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        if (prevModel) select.value = prevModel;
        return;
      }
      const err = validateSession(data, "/api/session/model");
      if (err) {
        setHeaderError(err);
        if (prevModel) select.value = prevModel;
        return;
      }
      setHeaderError("");
      applySessionState(data, false);
      checkProviderHealth(true);
    }

    async function changeEffort(nextEffort) {
      const select = document.getElementById("effort-select");
      const prevEffort = sessionState
        ? ((isPlainObject(sessionState.context) && hasOwn(sessionState.context, "effort")) ? sessionState.context.effort : sessionState.effort)
        : null;
      const prevValue = prevEffort === null || prevEffort === undefined ? "" : prevEffort;
      const revertSelect = () => {
        if (select) select.value = prevValue;
      };
      if (!surfaceToken) {
        setHeaderError(MISSING_TOKEN_MSG);
        revertSelect();
        return;
      }
      let res;
      try {
        res = await fetchWithRetry("/api/session/effort", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ effort: nextEffort })
        });
      } catch (err) {
        setHeaderError("/api/session/effort failed: " + (err && err.message ? err.message : String(err)));
        revertSelect();
        return;
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/session/effort");
        setHeaderError(errMsg);
        revertSelect();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        setHeaderError("/api/session/effort returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        revertSelect();
        return;
      }
      const err = validateSession(data, "/api/session/effort");
      if (err) {
        setHeaderError(err);
        revertSelect();
        return;
      }
      setHeaderError("");
      applySessionState(data, false);
    }
