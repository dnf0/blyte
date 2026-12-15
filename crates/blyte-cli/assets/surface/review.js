    function findRunByKey(runKey) {
      if (!liveRuns || !Array.isArray(liveRuns.runs)) {
        return null;
      }
      return liveRuns.runs.find(r => r.key === runKey) || null;
    }

    function getReviewAskSurfaceId() {
      if (typeof getEffectiveActiveSurfaceId === "function") {
        const eff = getEffectiveActiveSurfaceId();
        if (eff) return eff;
      }
      if (typeof activeSurfaceId === "string" && activeSurfaceId) return activeSurfaceId;
      if (typeof hostSurfaceId === "string" && hostSurfaceId) return hostSurfaceId;
      return "default";
    }

    function reviewAskThreadKey(runOrId) {
      const runId = typeof runOrId === "string"
        ? runOrId
        : (runOrId && typeof runOrId.id === "string" && runOrId.id
          ? runOrId.id
          : (runOrId && typeof runOrId.key === "string" ? runOrId.key : ""));
      return getReviewAskSurfaceId() + ":" + runId;
    }

    function getReviewAskThread(threadKey) {
      const list = reviewAskThreads.get(threadKey);
      return Array.isArray(list) ? list : [];
    }

    function getReviewAskSig(run) {
      const threadKey = reviewAskThreadKey(run);
      const msgs = getReviewAskThread(threadKey);
      const last = msgs.length > 0 ? msgs[msgs.length - 1] : null;
      const lastSig = last
        ? last.role + ":" + String(last.content.length) + ":" + (last.model || "")
        : "";
      const busyId = reviewAskInFlight.get(threadKey) || "";
      const err = reviewAskErrors.get(threadKey) || "";
      const hasTok = surfaceToken ? "1" : "0";
      return [threadKey, String(msgs.length), lastSig, String(busyId), err, hasTok].join("~");
    }

    function isReviewAskRunActive(runKey, runId, wasReportReader) {
      const run = findRunByKey(runKey);
      if (!run || (runId && run.id !== runId)) return false;
      if (wasReportReader) {
        return openReportKey === runKey;
      }
      return mode === "review" && openDetails.has(runKey);
    }

    function renderReviewAskPanelHtml(run) {
      const threadKey = reviewAskThreadKey(run);
      const messages = getReviewAskThread(threadKey);
      const draft = reviewAskDrafts.get(threadKey) || "";
      const busy = reviewAskInFlight.has(threadKey);
      const askErr = reviewAskErrors.get(threadKey) || "";
      const noToken = !surfaceToken;
      const disabledAttr = busy || noToken ? " disabled" : "";
      const hasFlags = Array.isArray(run.flags) && run.flags.length > 0;
      const clearBtnHtml = messages.length > 0 || askErr
        ? '<button type="button" class="btn btn-ghost review-ask-clear" data-review-ask-clear="' + escapeHtml(run.key) + '">Clear</button>'
        : "";

      let chipsHtml = "";
      if (messages.length === 0) {
        const chips = ["Summarize changes"];
        if (hasFlags) {
          chips.push("Explain flags");
        }
        chips.push("Any risks?");
        chipsHtml = '<div class="review-ask-chips">' +
          chips.map(label =>
            '<button type="button" class="review-ask-chip" data-review-ask-chip="' + escapeHtml(label) + '" data-run-key="' + escapeHtml(run.key) + '"' + disabledAttr + '>' +
              escapeHtml(label) +
            '</button>'
          ).join("") +
        '</div>';
      }

      let threadHtml = "";
      if (messages.length > 0 || busy) {
        const itemsHtml = messages.map((msg, idx) => {
          if (msg.role === "user") {
            return '<div class="review-ask-msg review-ask-msg-user">' +
              '<div class="review-ask-msg-head"><span class="review-ask-msg-role">you</span></div>' +
              '<div class="review-ask-msg-body">' + escapeHtml(msg.content) + '</div>' +
            '</div>';
          }
          const modelBadge = msg.model
            ? '<span class="review-ask-model mono">' + escapeHtml(msg.model) + '</span>'
            : "";
          return '<div class="review-ask-msg review-ask-msg-assistant">' +
            '<div class="review-ask-msg-head">' +
              '<span class="review-ask-msg-role">review assistant</span>' +
              modelBadge +
            '</div>' +
            '<div class="review-ask-msg-body details-markdown">' + renderReportMarkdown(msg.content) + '</div>' +
            '<div class="review-ask-msg-actions">' +
              '<button type="button" class="btn btn-ghost review-ask-handoff-btn" data-review-ask-handoff="' + escapeHtml(run.key) + '" data-review-ask-idx="' + String(idx) + '">Send to chat to fix</button>' +
            '</div>' +
          '</div>';
        }).join("");
        const loadingHtml = busy
          ? '<div class="review-ask-loading" role="status" aria-live="polite">Asking\u2026</div>'
          : "";
        threadHtml = '<div class="review-ask-thread">' + itemsHtml + loadingHtml + '</div>';
      }

      const errHtml = askErr
        ? '<div class="card-error review-ask-error" role="alert">' + escapeHtml(askErr) + '</div>'
        : "";

      return '<div class="review-ask-panel" data-review-ask-panel="' + escapeHtml(run.key) + '" data-review-ask-run-id="' + escapeHtml(run.id) + '">' +
        '<div class="review-ask-head">' +
          '<span class="details-label review-ask-title">Ask about this review</span>' +
          clearBtnHtml +
        '</div>' +
        chipsHtml +
        threadHtml +
        errHtml +
        '<form class="review-ask-form" data-review-ask-form="' + escapeHtml(run.key) + '">' +
          '<textarea class="review-ask-input" rows="2" data-review-ask-input="' + escapeHtml(run.key) + '" data-preserve-id="review-ask:' + escapeHtml(run.key) + '" placeholder="Ask about this diff, checks, or flags\u2026 (Enter sends, Shift+Enter newline)"' + disabledAttr + '>' +
            escapeHtml(draft) +
          '</textarea>' +
          '<button type="submit" class="btn btn-primary review-ask-send" data-review-ask-send="' + escapeHtml(run.key) + '"' + disabledAttr + '>' +
            (busy ? "Asking\u2026" : "Send") +
          '</button>' +
        '</form>' +
      '</div>';
    }

    function clearReviewAsk(runKey) {
      const run = findRunByKey(runKey);
      const threadKey = reviewAskThreadKey(run || runKey);
      reviewAskThreads.delete(threadKey);
      reviewAskErrors.delete(threadKey);
      reviewAskInFlight.delete(threadKey);
      renderAll(true);
    }

    function buildReviewAskHandoffPrompt(runId, answerText) {
      const cleaned = typeof answerText === "string"
        ? answerText.replace(/\r\n?/g, "\n").replace(/\n{3,}/g, "\n\n").trim()
        : "";
      if (!cleaned) {
        return "Follow-up on run " + runId + ": ";
      }
      const maxLen = 600;
      const excerpt = cleaned.length > maxLen
        ? cleaned.slice(0, maxLen).trimEnd() + "\u2026"
        : cleaned;
      return "Follow-up on run " + runId + ":\n" + excerpt + "\n\nPlease fix this issue.";
    }

    function handoffReviewAskToChat(runKey, messageIndex) {
      const run = findRunByKey(runKey);
      const runId = run && typeof run.id === "string" && run.id ? run.id : runKey;
      const threadKey = reviewAskThreadKey(run || runKey);
      const messages = getReviewAskThread(threadKey);
      let targetMsg = null;
      if (typeof messageIndex === "number" && Number.isInteger(messageIndex) && messageIndex >= 0 && messageIndex < messages.length) {
        if (messages[messageIndex] && messages[messageIndex].role === "assistant") {
          targetMsg = messages[messageIndex];
        }
      }
      if (!targetMsg) {
        for (let i = messages.length - 1; i >= 0; i -= 1) {
          if (messages[i] && messages[i].role === "assistant") {
            targetMsg = messages[i];
            break;
          }
        }
      }
      const prompt = buildReviewAskHandoffPrompt(runId, targetMsg ? targetMsg.content : "");
      if (openReportKey !== null) {
        closeReport();
      }
      if (typeof openRunLogId !== "undefined" && openRunLogId !== null && typeof closeRunLog === "function") {
        closeRunLog(false);
      }
      if (typeof commandPaletteOpen !== "undefined" && commandPaletteOpen && typeof closeCommandPalette === "function") {
        closeCommandPalette(false);
      }
      if (typeof shortcutsModalOpen !== "undefined" && shortcutsModalOpen && typeof closeShortcutsModal === "function") {
        closeShortcutsModal(false);
      }
      if (typeof mcpPanelOpen !== "undefined" && mcpPanelOpen && typeof closeIntegrationsPanel === "function") {
        closeIntegrationsPanel();
      }
      if (typeof switchMode === "function") {
        switchMode("design", null);
      }
      if (typeof setNarrowPane === "function") {
        setNarrowPane("chat");
      }
      if (typeof document === "undefined") return prompt;
      const input = document.getElementById("conversation-input");
      if (input) {
        const existing = typeof input.value === "string" ? input.value.trim() : "";
        input.value = existing ? existing + "\n\n" + prompt : prompt;
        if (typeof updateComposerMode === "function") {
          updateComposerMode();
        }
        if (typeof resizeComposer === "function") {
          try {
            resizeComposer();
          } catch (_) {
          }
        }
        if (typeof input.focus === "function") {
          input.focus();
        }
        if (typeof input.setSelectionRange === "function") {
          const end = input.value.length;
          input.setSelectionRange(end, end);
        }
      }
      return prompt;
    }

    async function submitReviewAsk(runKey, explicitQuestion) {
      const run = findRunByKey(runKey);
      if (!run) return false;
      const threadKey = reviewAskThreadKey(run);
      if (reviewAskInFlight.has(threadKey)) return false;
      const hadExplicit = typeof explicitQuestion === "string";
      const rawQuestion = hadExplicit ? explicitQuestion : (reviewAskDrafts.get(threadKey) || "");
      const question = rawQuestion.trim();
      if (!question) return false;
      if (!surfaceToken) {
        reviewAskErrors.set(threadKey, MISSING_TOKEN_MSG);
        renderAll(true);
        return false;
      }

      const reqGen = surfaceSwitchGeneration;
      const reqId = ++reviewAskReqSeq;
      const runId = run.id;
      const wasReportReader = openReportKey === run.key;
      const prevMessages = getReviewAskThread(threadKey);
      const historyPayload = prevMessages.map(m => ({ role: m.role, content: m.content }));
      const nextMessages = prevMessages.concat([{ role: "user", content: question }]);

      reviewAskThreads.set(threadKey, nextMessages);
      reviewAskInFlight.set(threadKey, reqId);
      reviewAskErrors.delete(threadKey);
      if (!hadExplicit) {
        reviewAskDrafts.delete(threadKey);
      }
      renderAll(true);

      const rollbackPending = (restoreDraft) => {
        if (reviewAskThreads.get(threadKey) === nextMessages) {
          if (prevMessages.length > 0) {
            reviewAskThreads.set(threadKey, prevMessages);
          } else {
            reviewAskThreads.delete(threadKey);
          }
        }
        if (restoreDraft && !hadExplicit && !(reviewAskDrafts.get(threadKey) || "").trim()) {
          reviewAskDrafts.set(threadKey, question);
        }
      };

      const isStale = () => {
        if (reqGen !== surfaceSwitchGeneration) return true;
        if (reviewAskInFlight.get(threadKey) !== reqId) return true;
        if (!isReviewAskRunActive(run.key, runId, wasReportReader)) return true;
        return false;
      };

      const cleanupIfStale = () => {
        if (!isStale()) return false;
        rollbackPending(false);
        if (reviewAskInFlight.get(threadKey) === reqId) {
          reviewAskInFlight.delete(threadKey);
        }
        return true;
      };

      const url = "/api/runs/" + encodeURIComponent(runId) + "/ask";
      let res;
      try {
        res = await fetchWithRetry(url, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ question, history: historyPayload }),
          timeoutMs: REVIEW_ASK_TIMEOUT_MS,
        });
      } catch (err) {
        if (cleanupIfStale() || (err && err.abortedBySurface)) {
          rollbackPending(false);
          if (reviewAskInFlight.get(threadKey) === reqId) {
            reviewAskInFlight.delete(threadKey);
          }
          return false;
        }
        rollbackPending(true);
        reviewAskInFlight.delete(threadKey);
        reviewAskErrors.set(threadKey, url + " failed: " + (err && err.message ? err.message : String(err)));
        renderAll(true);
        return false;
      }

      if (cleanupIfStale()) return false;

      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, url);
        if (cleanupIfStale()) return false;
        rollbackPending(true);
        reviewAskInFlight.delete(threadKey);
        reviewAskErrors.set(threadKey, errMsg);
        renderAll(true);
        return false;
      }

      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (cleanupIfStale()) return false;
        rollbackPending(true);
        reviewAskInFlight.delete(threadKey);
        reviewAskErrors.set(threadKey, url + " returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        renderAll(true);
        return false;
      }

      if (cleanupIfStale()) return false;

      if (!isPlainObject(data) || typeof data.answer !== "string") {
        rollbackPending(true);
        reviewAskInFlight.delete(threadKey);
        reviewAskErrors.set(threadKey, url + " returned unexpected payload");
        renderAll(true);
        return false;
      }

      const modelName = typeof data.model === "string" ? data.model : "";
      reviewAskThreads.set(
        threadKey,
        nextMessages.concat([{ role: "assistant", content: data.answer, model: modelName }])
      );
      reviewAskInFlight.delete(threadKey);
      reviewAskErrors.delete(threadKey);
      renderAll(true);
      return true;
    }

    function handleReviewAskClick(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const chipBtn = e.target.closest("[data-review-ask-chip]");
      if (chipBtn) {
        if (!chipBtn.disabled) {
          const prompt = (chipBtn.dataset && chipBtn.dataset.reviewAskChip) ||
            (typeof chipBtn.getAttribute === "function" ? chipBtn.getAttribute("data-review-ask-chip") : "");
          const runKey = (chipBtn.dataset && chipBtn.dataset.runKey) ||
            (typeof chipBtn.getAttribute === "function" ? chipBtn.getAttribute("data-run-key") : "");
          if (runKey && prompt) {
            submitReviewAsk(runKey, prompt);
          }
        }
        return true;
      }
      const clearBtn = e.target.closest("[data-review-ask-clear]");
      if (clearBtn) {
        if (!clearBtn.disabled) {
          const runKey = (clearBtn.dataset && clearBtn.dataset.reviewAskClear) ||
            (typeof clearBtn.getAttribute === "function" ? clearBtn.getAttribute("data-review-ask-clear") : "");
          if (runKey) {
            clearReviewAsk(runKey);
          }
        }
        return true;
      }
      const handoffBtn = e.target.closest("[data-review-ask-handoff]");
      if (handoffBtn) {
        if (!handoffBtn.disabled) {
          const runKey = (handoffBtn.dataset && handoffBtn.dataset.reviewAskHandoff) ||
            (typeof handoffBtn.getAttribute === "function" ? handoffBtn.getAttribute("data-review-ask-handoff") : "");
          const rawIdx = (handoffBtn.dataset && handoffBtn.dataset.reviewAskIdx !== undefined)
            ? handoffBtn.dataset.reviewAskIdx
            : (typeof handoffBtn.getAttribute === "function" ? handoffBtn.getAttribute("data-review-ask-idx") : null);
          const idx = rawIdx !== null && rawIdx !== "" ? Number(rawIdx) : undefined;
          if (runKey) {
            handoffReviewAskToChat(runKey, Number.isInteger(idx) ? idx : undefined);
          }
        }
        return true;
      }
      return false;
    }

    function handleReviewAskInput(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const askInp = e.target.closest("[data-review-ask-input]");
      if (!askInp) return false;
      const runKey = (askInp.dataset && askInp.dataset.reviewAskInput) ||
        (typeof askInp.getAttribute === "function" ? askInp.getAttribute("data-review-ask-input") : "");
      if (!runKey) return false;
      const run = findRunByKey(runKey);
      const threadKey = reviewAskThreadKey(run || runKey);
      reviewAskDrafts.set(threadKey, typeof askInp.value === "string" ? askInp.value : "");
      return true;
    }

    function handleReviewAskKeydown(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const askInp = e.target.closest("[data-review-ask-input]");
      if (!askInp) return false;
      if (e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
        if (typeof e.preventDefault === "function") {
          e.preventDefault();
        }
        const runKey = (askInp.dataset && askInp.dataset.reviewAskInput) ||
          (typeof askInp.getAttribute === "function" ? askInp.getAttribute("data-review-ask-input") : "");
        if (runKey) {
          const run = findRunByKey(runKey);
          const threadKey = reviewAskThreadKey(run || runKey);
          if (typeof askInp.value === "string") {
            reviewAskDrafts.set(threadKey, askInp.value);
          }
          submitReviewAsk(runKey);
        }
        return true;
      }
      return false;
    }

    function handleReviewAskSubmit(e) {
      if (!e || !e.target || typeof e.target.closest !== "function") return false;
      const askForm = e.target.closest("[data-review-ask-form]");
      if (!askForm) return false;
      if (typeof e.preventDefault === "function") {
        e.preventDefault();
      }
      const runKey = (askForm.dataset && askForm.dataset.reviewAskForm) ||
        (typeof askForm.getAttribute === "function" ? askForm.getAttribute("data-review-ask-form") : "");
      if (runKey) {
        if (typeof askForm.querySelector === "function") {
          const inp = askForm.querySelector("[data-review-ask-input]");
          if (inp && typeof inp.value === "string") {
            const run = findRunByKey(runKey);
            reviewAskDrafts.set(reviewAskThreadKey(run || runKey), inp.value);
          }
        }
        submitReviewAsk(runKey);
      }
      return true;
    }

    function renderReportReader() {
      const readerEl = document.getElementById("report-reader");
      if (openReportKey === null) {
        if (lastReportReaderKey !== null) {
          readerEl.innerHTML = "";
          lastReportReaderKey = null;
        }
        return;
      }
      const run = findRunByKey(openReportKey);
      if (!run) {
        openReportKey = null;
        lastReportReaderKey = null;
        reportReaderError = "";
        readerEl.innerHTML = "";
        return;
      }
      const pending = pendingNoteAction.get(run.key) || null;
      const draft = noteDrafts.get(run.key) || "";
      const noteErr = noteErrors.get(run.key) || "";
      const err = reportReaderError || cardErrors.get(run.key) || "";
      const held = isHeld(run);
      const inFlightAction = decisionInFlight.get(run.key) || null;
      const busy = inFlightAction !== null;
      const sig = [
        run.key,
        pending || "",
        noteErr,
        err,
        run.hold ? run.hold.note : "",
        inFlightAction || "",
        getReviewAskSig(run),
      ].join("|");
      if (sig === lastReportReaderKey) return;
      lastReportReaderKey = sig;

      const activeInput = typeof document !== "undefined" ? document.activeElement : null;
      const activeInputId = activeInput && activeInput.dataset ? activeInput.dataset.preserveId : null;
      const activeSelStart = activeInput && typeof activeInput.selectionStart === "number" ? activeInput.selectionStart : null;

      const hasReport = run.report !== null && run.report.trim().length > 0;
      const bodyHtml = hasReport
        ? '<div class="report-body">' + renderReportMarkdown(run.report) + '</div>'
        : '<div class="report-body">' +
            '<div class="report-missing">No report file was recorded for this run.</div>' +
            (run.final_message !== null && run.final_message.length > 0
              ? '<pre class="report-fallback-msg">' + escapeHtml(run.final_message) + '</pre>'
              : "") +
          '</div>';

      const flagsHtml = run.flags.length > 0
        ? '<div class="report-flags">' +
            '<div class="details-label">flags (' + run.flags.length + ')</div>' +
            '<ul class="details-list">' +
              run.flags.map(fl => '<li>' + escapeHtml(fl) + '</li>').join("") +
            '</ul>' +
          '</div>'
        : "";

      const questionHtml = '<details class="report-question">' +
        '<summary>Question</summary>' +
        '<pre class="report-question-body">' + escapeHtml(run.task) + '</pre>' +
      '</details>';

      const holdPromptHtml = pending === "hold"
        ? '<form class="note-prompt" data-note-form="' + escapeHtml(run.key) + '" data-note-action="hold">' +
            '<input type="text" data-note-input="' + escapeHtml(run.key) + '" value="' + escapeHtml(draft) + '" placeholder="One-line note required for Hold..." autocomplete="off"' + (busy ? " disabled" : "") + '>' +
            '<button type="submit" class="btn btn-primary"' + (busy ? " disabled" : "") + '>' + (inFlightAction === "hold" ? "Holding..." : "Hold") + '</button>' +
            '<button type="button" class="btn btn-ghost" data-cancel-note="' + escapeHtml(run.key) + '"' + (busy ? " disabled" : "") + '>Cancel</button>' +
            (noteErr ? '<div class="note-error">' + escapeHtml(noteErr) + '</div>' : "") +
          '</form>'
        : "";

      const errHtml = err ? '<div class="card-error">' + escapeHtml(err) + '</div>' : "";
      const holdActionBtnHtml = held
        ? '<button type="button" class="btn" data-action="unhold" data-run-key="' + escapeHtml(run.key) + '"' + (busy ? " disabled" : "") + '>' + (inFlightAction === "unhold" ? "Releasing..." : "Release hold") + '</button>'
        : '<button type="button" class="btn" data-action="hold" data-run-key="' + escapeHtml(run.key) + '"' + (busy ? " disabled" : "") + '>' + (inFlightAction === "hold" ? "Holding..." : "Hold") + '</button>';

      readerEl.innerHTML =
        '<div class="report-reader-head">' +
          '<div class="report-reader-title-row">' +
            '<div class="report-reader-ident">' +
              '<span class="run-id">' + escapeHtml(run.id) + '</span>' +
              '<span class="report-reader-title">' + escapeHtml(run.title) + '</span>' +
            '</div>' +
            '<span class="research-pill">research</span>' +
          '</div>' +
          '<div class="report-reader-actions">' +
            '<button type="button" class="btn btn-pass" data-action="mark_read" data-run-key="' + escapeHtml(run.key) + '"' + (busy ? " disabled" : "") + '>' + (inFlightAction === "mark_read" ? "Marking read..." : "Mark read") + '</button>' +
            holdActionBtnHtml +
            '<button type="button" class="btn btn-primary" data-report-use="' + escapeHtml(run.key) + '"' + (hasReport ? "" : " disabled") + '>Use in conversation</button>' +
            '<button type="button" id="report-close" class="btn btn-ghost">Close</button>' +
          '</div>' +
          holdPromptHtml +
          errHtml +
        '</div>' +
        '<div class="report-reader-scroll">' +
          '<div class="report-reader-col">' +
            questionHtml +
            bodyHtml +
            flagsHtml +
            renderReviewAskPanelHtml(run) +
          '</div>' +
        '</div>';

      if (activeInputId && typeof readerEl.querySelector === "function") {
        const escId = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(activeInputId) : activeInputId;
        const restored = readerEl.querySelector('[data-preserve-id="' + escId + '"]');
        if (restored && typeof restored.focus === "function") {
          restored.focus();
          if (activeSelStart !== null && typeof restored.setSelectionRange === "function") {
            restored.setSelectionRange(activeSelStart, activeSelStart);
          }
        }
      }
    }

    function openReport(runKey) {
      const run = findRunByKey(runKey);
      if (!run || openReportKey === run.key) return;
      if (openRunLogId !== null) {
        closeRunLog(false);
      }
      openReportKey = run.key;
      lastReportReaderKey = null;
      reportReaderError = "";
      renderAll(true);
    }

    function closeReport() {
      if (openReportKey === null) return;
      openReportKey = null;
      lastReportReaderKey = null;
      reportReaderError = "";
      const readerEl = document.getElementById("report-reader");
      if (readerEl) readerEl.innerHTML = "";
      renderAll(true);
    }

    async function loadRunDiff(run) {
      const existing = runDiffs.get(run.key);
      if (existing && (existing.loading || typeof existing.text === "string")) return;
      const reqGen = surfaceSwitchGeneration;
      runDiffs.set(run.key, { loading: true });
      renderAll(true);
      const url = "/api/runs/" + encodeURIComponent(run.id) + "/diff";
      const res = await fetchWithRetry(url);
      if (reqGen !== surfaceSwitchGeneration) return;
      if (!res.ok) {
        const msg = await parseErrorPayload(res, url);
        if (reqGen !== surfaceSwitchGeneration) return;
        runDiffs.set(run.key, { error: msg });
        renderAll(true);
        return;
      }
      const text = await res.text();
      if (reqGen !== surfaceSwitchGeneration) return;
      runDiffs.set(run.key, { text });
      renderAll(true);
    }

    function renderDetailsHtml(run) {
      if (run.card === "research") return "";
      if (!openDetails.has(run.key)) return "";
      const finalMsg = run.final_message !== null ? run.final_message : "(not recorded)";
      const filesHtml = run.changed_files.length > 0
        ? '<ul class="details-list">' + run.changed_files.map(f => '<li>' + escapeHtml(f) + '</li>').join("") + '</ul>'
        : '<div class="mono" style="color: var(--color-muted);">None</div>';
      const commitsHtml = run.commits.length > 0
        ? '<ul class="details-list">' + run.commits.map(c => '<li><strong>' + escapeHtml(c.sha.slice(0, 7)) + '</strong> ' + escapeHtml(c.subject) + '</li>').join("") + '</ul>'
        : '<div class="mono" style="color: var(--color-muted);">None</div>';
      const extraFlagsHtml = run.checks_recorded && run.flags.length > 3
        ? '<div><div class="details-label">all flags (' + run.flags.length + ')</div><ul class="details-list">' +
          run.flags.map(fl => '<li>' + escapeHtml(fl) + '</li>').join("") + '</ul></div>'
        : "";
      const diffState = runDiffs.get(run.key);
      let diffHtml = '<div class="mono" style="color: var(--color-muted);">Loading diff...</div>';
      if (diffState && diffState.error) {
        diffHtml = '<div class="card-error">' + escapeHtml(diffState.error) + '</div>';
      } else if (diffState && typeof diffState.text === "string") {
        diffHtml = diffState.text.length > 0
          ? renderUnifiedDiffLinesHtml(diffState.text)
          : '<div class="mono" style="color: var(--color-muted);">(empty diff)</div>';
      }
      const finalMsgHtml = finalMsg && finalMsg !== "(no final message)"
        ? '<div class="details-markdown">' + renderReportMarkdown(finalMsg) + '</div>'
        : '<div class="mono" style="color: var(--color-muted);">(no final message)</div>';
      const taskHtml = run.task && String(run.task).trim().length > 0
        ? '<div class="details-markdown">' + renderReportMarkdown(String(run.task)) + '</div>'
        : '<div class="mono" style="color: var(--color-muted);">(no task)</div>';
      return '<div class="details-box">' +
        '<div><div class="details-label">diff</div>' + diffHtml + '</div>' +
        renderReviewAskPanelHtml(run) +
        '<div><div class="details-label">final_message</div>' + finalMsgHtml + '</div>' +
        '<div><div class="details-label">task</div>' + taskHtml + '</div>' +
        extraFlagsHtml +
        '<div><div class="details-label">changed_files</div>' + filesHtml + '</div>' +
        '<div><div class="details-label">commits</div>' + commitsHtml + '</div>' +
        '</div>';
    }

    function renderResearchPreviewHtml(run) {
      const trimmedMsg = run.final_message !== null ? run.final_message.trim() : "";
      if (trimmedMsg.length > 0) {
        const firstLine = trimmedMsg.split(/\r?\n/)[0].trim();
        return '<div class="research-summary" title="' + escapeHtml(firstLine) + '">' + escapeHtml(firstLine) + '</div>';
      }
      if (run.flags.length > 0) {
        const shown = run.flags.slice(0, 3).map(fl =>
          '<div class="exc-flag-item" title="' + escapeHtml(fl) + '">• ' + escapeHtml(fl) + '</div>'
        ).join("");
        const more = run.flags.length > 3
          ? '<div class="exc-flag-more">+' + (run.flags.length - 3) + ' more</div>'
          : "";
        return '<div class="exc-flags">' + shown + more + '</div>';
      }
      const hint = run.report !== null && run.report.length > 0
        ? "Report ready to read"
        : "No report file recorded";
      return '<div class="research-hint">' + hint + '</div>';
    }

    function renderExceptionFlagsHtml(run) {
      if (!run.checks_recorded) {
        return '<div class="exc-not-recorded">checks not recorded</div>';
      }
      if (run.flags.length === 0) {
        return '<div class="exc-flag-item">outcome: ' + escapeHtml(run.outcome) + '</div>';
      }
      const shown = run.flags.slice(0, 3).map(fl =>
        '<div class="exc-flag-item" title="' + escapeHtml(fl) + '">• ' + escapeHtml(fl) + '</div>'
      ).join("");
      const more = run.flags.length > 3
        ? '<div class="exc-flag-more">+' + (run.flags.length - 3) + ' more</div>'
        : "";
      return shown + more;
    }

    function canUndoRun(r) {
      return Boolean(
        r &&
        r.in_place === true &&
        !r.research &&
        r.card !== "research" &&
        !r.undone &&
        Array.isArray(r.changed_files) &&
        r.changed_files.length > 0
      );
    }

    function renderUndoButtonHtml(r) {
      if (!canUndoRun(r)) return "";
      const busy = undoInFlight.has(r.key);
      return '<button type="button" class="btn btn-danger" data-undo-run="' + escapeHtml(r.key) + '"' + (busy ? " disabled" : "") + '>Undo</button>';
    }

    function renderUndoConfirmHtml(r) {
      if (!pendingUndoConfirm.has(r.key) || !canUndoRun(r)) return "";
      const busy = undoInFlight.has(r.key);
      return '<div class="undo-confirm" data-undo-confirm="' + escapeHtml(r.key) + '">' +
        '<span>Undo changes from ' + escapeHtml(r.id) + '? This restores the files it edited.</span>' +
        '<div class="row-actions">' +
          '<button type="button" class="btn btn-danger" data-confirm-undo="' + escapeHtml(r.key) + '"' + (busy ? " disabled" : "") + '>' + (busy ? "Undoing..." : "Confirm undo") + '</button>' +
          '<button type="button" class="btn btn-ghost" data-cancel-undo="' + escapeHtml(r.key) + '"' + (busy ? " disabled" : "") + '>Cancel</button>' +
        '</div>' +
      '</div>';
    }

    function renderUndoFeedbackHtml(r) {
      const res = undoResults.get(r.key);
      if (!res) return "";
      if (res.ok) {
        return '<div class="undo-result" data-undo-result="' + escapeHtml(r.key) + '">' + escapeHtml(res.message) + '</div>';
      }
      return '<div class="card-error" data-undo-error="' + escapeHtml(r.key) + '">' + escapeHtml(res.message) + '</div>';
    }

    function extractRunDiffstat(r) {
      if (!r) return null;
      if (isPlainObject(r.diffstat)) {
        const ins = typeof r.diffstat.insertions === "number" && Number.isFinite(r.diffstat.insertions)
          ? r.diffstat.insertions
          : (typeof r.diffstat.added === "number" && Number.isFinite(r.diffstat.added) ? r.diffstat.added : null);
        const del = typeof r.diffstat.deletions === "number" && Number.isFinite(r.diffstat.deletions)
          ? r.diffstat.deletions
          : (typeof r.diffstat.removed === "number" && Number.isFinite(r.diffstat.removed) ? r.diffstat.removed : null);
        if (ins !== null || del !== null) {
          return { insertions: ins || 0, deletions: del || 0 };
        }
      }
      const topIns = typeof r.insertions === "number" && Number.isFinite(r.insertions) ? r.insertions : null;
      const topDel = typeof r.deletions === "number" && Number.isFinite(r.deletions) ? r.deletions : null;
      if (topIns !== null || topDel !== null) {
        return { insertions: topIns || 0, deletions: topDel || 0 };
      }
      if (typeof r.diffstat === "string" && r.diffstat.trim()) {
        const insMatch = r.diffstat.match(/\+(\d+)/);
        const delMatch = r.diffstat.match(/-(\d+)/);
        if (insMatch || delMatch) {
          return {
            insertions: insMatch ? Number(insMatch[1]) : 0,
            deletions: delMatch ? Number(delMatch[1]) : 0,
          };
        }
        return { raw: r.diffstat.trim() };
      }
      return null;
    }

    function formatRunCostUsd(cost) {
      if (typeof cost !== "number" || !Number.isFinite(cost) || cost < 0) return "";
      if (cost === 0) return "$0.00";
      if (cost < 0.01) return "$" + cost.toFixed(4);
      return "$" + cost.toFixed(2);
    }

    function renderRunMetaStripHtml(r) {
      const parts = [];
      const diffstat = extractRunDiffstat(r);
      if (diffstat) {
        if (typeof diffstat.raw === "string") {
          parts.push('<span class="run-meta-item run-meta-diffstat nums" data-meta="diffstat">' + escapeHtml(diffstat.raw) + '</span>');
        } else {
          parts.push(
            '<span class="run-meta-item run-meta-diffstat nums" data-meta="diffstat">' +
              '<span class="diffstat-ins">+' + escapeHtml(String(diffstat.insertions)) + '</span>' +
              '<span class="diffstat-del">-' + escapeHtml(String(diffstat.deletions)) + '</span>' +
            '</span>'
          );
        }
      }
      if (typeof r.model === "string" && r.model.trim()) {
        parts.push('<span class="run-meta-item run-meta-model" data-meta="model" title="' + escapeHtml(r.model) + '">' + escapeHtml(r.model) + '</span>');
      }
      if (typeof r.gate_attempts === "number" && Number.isFinite(r.gate_attempts) && r.gate_attempts > 0) {
        const gateLabel = r.gate_attempts === 1 ? "1 gate attempt" : String(r.gate_attempts) + " gate attempts";
        parts.push('<span class="run-meta-item run-meta-gates nums" data-meta="gate_attempts">' + escapeHtml(gateLabel) + '</span>');
      }
      if (typeof r.cost_usd === "number" && Number.isFinite(r.cost_usd)) {
        const costStr = formatRunCostUsd(r.cost_usd);
        if (costStr) {
          parts.push('<span class="run-meta-item run-meta-cost nums" data-meta="cost">' + escapeHtml(costStr) + '</span>');
        }
      }
      if (parts.length === 0) return "";
      return '<div class="run-meta-strip">' + parts.join("") + '</div>';
    }

    function renderRunCard(r) {
      const held = isHeld(r);
      const alreadyMerged = isAlreadyMerged(r);
      const holdNote = held ? r.hold.note : "";
      const cardErr = cardErrors.get(r.key) || "";
      const cardErrHtml = cardErr ? '<div class="card-error">' + escapeHtml(cardErr) + '</div>' : "";
      const pending = pendingNoteAction.get(r.key) || null;
      const draft = noteDrafts.get(r.key) || "";
      const noteErr = noteErrors.get(r.key) || "";
      const inFlightAction = decisionInFlight.get(r.key) || null;
      const busy = inFlightAction !== null;
      const disabledAttr = busy ? " disabled" : "";

      if (r.card === "research") {
        const isReading = openReportKey === r.key;
        const outcomeClass = r.outcome === "verified" ? "verified" : "failed";
        const cardClass = "research-card" + (held ? " is-held" : "") + (isReading ? " is-reading" : "") + (busy ? " is-busy" : "");
        const promptHtml = pending === "hold"
          ? '<form class="note-prompt" data-note-form="' + escapeHtml(r.key) + '" data-note-action="hold">' +
              '<input type="text" data-note-input="' + escapeHtml(r.key) + '" data-preserve-id="note:' + escapeHtml(r.key) + '" value="' + escapeHtml(draft) + '" placeholder="One-line note required for Hold..." autocomplete="off"' + disabledAttr + '>' +
              '<button type="submit" class="btn btn-primary"' + disabledAttr + '>' + (inFlightAction === "hold" ? "Holding..." : "Hold") + '</button>' +
              '<button type="button" class="btn btn-ghost" data-cancel-note="' + escapeHtml(r.key) + '"' + disabledAttr + '>Cancel</button>' +
              (noteErr ? '<div class="note-error">' + escapeHtml(noteErr) + '</div>' : "") +
            '</form>'
          : "";
        const holdBtnHtml = held
          ? '<button type="button" class="btn" data-action="unhold" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "unhold" ? "Releasing..." : "Release hold") + '</button>'
          : '<button type="button" class="btn" data-action="hold" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "hold" ? "Holding..." : "Hold") + '</button>';
        const dismissBtnHtml = canDismissRun(r)
          ? '<button type="button" class="btn btn-ghost" data-action="dismiss" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "dismiss" ? "Dismissing..." : "Dismiss") + '</button>'
          : "";

        return '<div class="research-wrap">' +
          '<div class="' + cardClass + '">' +
            (held ? '<div class="hold-note-first" title="' + escapeHtml(holdNote) + '">Held: ' + escapeHtml(holdNote) + '</div>' : "") +
            '<div class="exc-top">' +
              '<div class="exc-title-group">' +
                '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
                '<span class="run-title" title="' + escapeHtml(r.title) + '">' + escapeHtml(r.title) + '</span>' +
              '</div>' +
              '<div class="row-actions">' +
                '<span class="research-pill">research</span>' +
                '<span class="outcome-pill ' + outcomeClass + '">' + escapeHtml(r.outcome) + '</span>' +
              '</div>' +
            '</div>' +
            renderRunMetaStripHtml(r) +
            renderResearchPreviewHtml(r) +
            '<div class="exc-footer">' +
              '<div class="row-actions">' +
                '<button type="button" class="btn btn-pass" data-action="mark_read" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "mark_read" ? "Marking read..." : "Mark read") + '</button>' +
                holdBtnHtml +
                dismissBtnHtml +
              '</div>' +
              '<div class="row-actions">' +
                '<button type="button" class="btn btn-ghost" data-report-open="' + escapeHtml(r.key) + '"' + (isReading ? " disabled" : "") + '>' + (isReading ? "Reading" : "Read report") + '</button>' +
              '</div>' +
            '</div>' +
            cardErrHtml +
          '</div>' +
          promptHtml +
        '</div>';
      }

      if (r.card === "clean" && !held && !alreadyMerged) {
        const isOpen = openDetails.has(r.key);
        const acceptBtnHtml = canAcceptRun(r)
          ? '<button type="button" class="btn btn-pass" data-action="accept" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "accept" ? "Accepting..." : "Accept") + '</button>'
          : "";
        const dismissBtnHtml = !canAcceptRun(r) && canDismissRun(r)
          ? '<button type="button" class="btn btn-ghost" data-action="dismiss" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "dismiss" ? "Dismissing..." : "Dismiss") + '</button>'
          : "";
        return '<div>' +
          '<div class="clean-row' + (busy ? " is-busy" : "") + '">' +
            '<div class="clean-main-stack">' +
              '<div class="clean-main">' +
                '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
                '<span class="run-title" title="' + escapeHtml(r.title) + '">' + escapeHtml(r.title) + '</span>' +
              '</div>' +
              renderRunMetaStripHtml(r) +
            '</div>' +
            '<div class="row-actions">' +
              '<button type="button" class="btn btn-ghost" data-review-ask-open="' + escapeHtml(r.key) + '">Ask</button>' +
              '<button type="button" class="btn btn-ghost" data-toggle-details="' + escapeHtml(r.key) + '">' + (isOpen ? "Hide details" : "Details") + '</button>' +
              renderUndoButtonHtml(r) +
              acceptBtnHtml +
              dismissBtnHtml +
            '</div>' +
          '</div>' +
          renderUndoConfirmHtml(r) +
          renderUndoFeedbackHtml(r) +
          cardErrHtml +
          renderDetailsHtml(r) +
        '</div>';
      }

      const isOpen = openDetails.has(r.key);
      const outcomeClass = r.outcome === "verified" ? "verified" : "failed";
      const cardClass = "exception-card" + (held ? " is-held" : (!alreadyMerged && r.outcome !== "verified" ? " is-failed" : "")) + (busy ? " is-busy" : "");
      let promptHtml = "";
      if (pending === "send_back" || pending === "hold" || pending === "redo") {
        const isRedo = pending === "redo";
        const label = pending === "send_back" ? "Send back" : (isRedo ? "Confirm Redo" : "Hold");
        const placeholder = isRedo
          ? "Optional reason..."
          : "One-line note required for " + label + "...";
        const submitClass = isRedo ? "btn btn-danger" : "btn btn-primary";
        const busySubmitLabel = inFlightAction === "send_back" ? "Sending back..."
          : (inFlightAction === "hold" ? "Holding..." : (inFlightAction === "redo" ? "Redoing..." : label));
        promptHtml = '<form class="note-prompt" data-note-form="' + escapeHtml(r.key) + '" data-note-action="' + pending + '">' +
          '<input type="text" data-note-input="' + escapeHtml(r.key) + '" data-preserve-id="note:' + escapeHtml(r.key) + '" value="' + escapeHtml(draft) + '" placeholder="' + placeholder + '" autocomplete="off"' + disabledAttr + '>' +
          '<button type="submit" class="' + submitClass + '"' + disabledAttr + '>' + (busy ? busySubmitLabel : label) + '</button>' +
          '<button type="button" class="btn btn-ghost" data-cancel-note="' + escapeHtml(r.key) + '"' + disabledAttr + '>Cancel</button>' +
          (noteErr ? '<div class="note-error">' + escapeHtml(noteErr) + '</div>' : "") +
          '</form>';
      }

      const acceptBtnHtml = canAcceptRun(r)
        ? '<button type="button" class="btn btn-pass" data-action="accept" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "accept" ? "Accepting..." : "Accept") + '</button>'
        : "";
      const sendBackBtnHtml = !alreadyMerged
        ? '<button type="button" class="btn btn-warn" data-action="send_back" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "send_back" ? "Sending back..." : "Send back") + '</button>'
        : "";
      const redoBtnHtml = !alreadyMerged
        ? '<button type="button" class="btn btn-danger" data-action="redo" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "redo" ? "Redoing..." : "Redo") + '</button>'
        : "";
      const holdBtnHtml = held
        ? '<button type="button" class="btn" data-action="unhold" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "unhold" ? "Releasing..." : "Release hold") + '</button>'
        : (!alreadyMerged
          ? '<button type="button" class="btn" data-action="hold" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "hold" ? "Holding..." : "Hold") + '</button>'
          : "");
      const dismissBtnHtml = canDismissRun(r)
        ? '<button type="button" class="btn btn-ghost" data-action="dismiss" data-run-key="' + escapeHtml(r.key) + '"' + disabledAttr + '>' + (inFlightAction === "dismiss" ? "Dismissing..." : "Dismiss") + '</button>'
        : "";
      const pillsHtml = '<div class="row-actions">' +
        (alreadyMerged ? '<span class="merged-pill" title="Merged via ' + escapeHtml(r.already_merged) + '">already in main</span>' : "") +
        '<span class="outcome-pill ' + outcomeClass + '">' + escapeHtml(r.outcome) + '</span>' +
      '</div>';

      return '<div class="exception-wrap">' +
        '<div class="' + cardClass + '">' +
          (held ? '<div class="hold-note-first" title="' + escapeHtml(holdNote) + '">Held: ' + escapeHtml(holdNote) + '</div>' : "") +
          '<div class="exc-top">' +
            '<div class="exc-title-group">' +
              '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
              '<span class="run-title" title="' + escapeHtml(r.title) + '">' + escapeHtml(r.title) + '</span>' +
            '</div>' +
            pillsHtml +
          '</div>' +
          renderRunMetaStripHtml(r) +
          (alreadyMerged ? "" : '<div class="exc-flags">' + renderExceptionFlagsHtml(r) + '</div>') +
          '<div class="exc-footer">' +
            '<div class="row-actions">' +
              acceptBtnHtml +
              sendBackBtnHtml +
              redoBtnHtml +
              holdBtnHtml +
              dismissBtnHtml +
              renderUndoButtonHtml(r) +
            '</div>' +
            '<div class="row-actions">' +
              '<button type="button" class="btn btn-ghost" data-review-ask-open="' + escapeHtml(r.key) + '">Ask</button>' +
              '<button type="button" class="btn btn-ghost" data-toggle-details="' + escapeHtml(r.key) + '">' + (isOpen ? "Hide details" : "Details") + '</button>' +
            '</div>' +
          '</div>' +
          cardErrHtml +
        '</div>' +
        renderUndoConfirmHtml(r) +
        renderUndoFeedbackHtml(r) +
        promptHtml +
        renderDetailsHtml(r) +
      '</div>';
    }

    function renderQueue(state, force) {
      if (mode !== "review") return;

      const mergedArrived = Array.isArray(state.alreadyMergedArrived) ? state.alreadyMergedArrived : [];
      const runningSig = state.inProgress.map(r => r.key + ":" + r.turns + ":" + r.activity + ":" + (r.gate_running ? "1" : "0")).join(",");
      const runsSig = state.undecidedArrived.map(r => {
        const ds = extractRunDiffstat(r);
        const dsSig = ds ? (ds.raw || (String(ds.insertions) + ":" + String(ds.deletions))) : "";
        return r.key + ":" + (r.hold ? r.hold.note : "") + ":" + (r.undone ? "1" : "0") + ":" + (r.already_merged || "") + ":" + (r.model || "") + ":" + (r.gate_attempts || "") + ":" + (r.cost_usd == null ? "" : r.cost_usd) + ":" + dsSig;
      }).join(",");
      const mergedSig = mergedArrived.map(r => r.key + ":" + (r.hold ? r.hold.note : "") + ":" + (r.already_merged || "")).join(",");
      const detailsSig = Array.from(openDetails).map(k => {
        const d = runDiffs.get(k);
        const runObj = findRunByKey(k);
        const askSig = runObj ? getReviewAskSig(runObj) : "";
        return k + ":" + (d ? (d.loading ? "L" : (d.error ? "E" : "T")) : "N") + ":" + askSig;
      }).join(",");
      const pendingSig = Array.from(pendingNoteAction.entries()).map(([k, v]) => k + ":" + v).join(",");
      const noteErrSig = Array.from(noteErrors.entries()).map(([k, v]) => k + ":" + v).join(",");
      const cardErrSig = Array.from(cardErrors.entries()).map(([k, v]) => k + ":" + v).join(",");
      const decisionFlightSig = Array.from(decisionInFlight.entries()).map(([k, v]) => k + ":" + v).join(",");
      const acceptAllFlightSig = Array.from(acceptAllCleanInFlight).join(",");
      const undoConfirmSig = Array.from(pendingUndoConfirm).join(",");
      const undoFlightSig = Array.from(undoInFlight).join(",");
      const undoResSig = Array.from(undoResults.entries()).map(([k, v]) => k + ":" + (v.ok ? "1" : "0") + ":" + v.message).join(",");
      const sig = [
        runningSig,
        runsSig,
        mergedSig,
        detailsSig,
        pendingSig,
        noteErrSig,
        cardErrSig,
        decisionFlightSig,
        acceptAllFlightSig,
        alreadyMergedOpen ? "1" : "0",
        dismissAllMergedInFlight ? "1" : "0",
        undoConfirmSig,
        undoFlightSig,
        undoResSig,
        focusedGroup || "",
        openReportKey || ""
      ].join("||");

      if (!force && sig === lastQueueSig) return;
      lastQueueSig = sig;

      const queueEl = document.getElementById("queue");
      queueEl.hidden = false;

      const activeInput = document.activeElement;
      const activeInputId = activeInput && activeInput.dataset ? activeInput.dataset.preserveId : null;
      const activeSelStart = activeInput && typeof activeInput.selectionStart === "number" ? activeInput.selectionStart : null;

      let runningHtml = "";
      if (state.inProgress.length > 0) {
        const rows = state.inProgress.map(r =>
          '<div class="running-row">' +
            '<span class="run-id">' + escapeHtml(r.id) + '</span>' +
            '<span class="run-title" title="' + escapeHtml(r.title) + '">' + escapeHtml(r.title) + '</span>' +
            '<span class="running-turns">' + escapeHtml(String(r.turns)) + ' turns</span>' +
            '<span class="running-activity" title="' + escapeHtml(r.activity) + '">' + escapeHtml(r.activity) + '</span>' +
            (r.gate_running ? '<span class="running-gate">gate</span>' : "") +
          '</div>'
        ).join("");
        runningHtml = '<section class="running-section">' +
          '<div class="running-head">In progress (' + state.inProgress.length + ')</div>' +
          '<div class="running-list">' + rows + '</div>' +
        '</section>';
      }

      const byGroup = new Map();
      for (const r of state.undecidedArrived) {
        const g = runGroupName(r);
        if (!byGroup.has(g)) byGroup.set(g, { active: [], held: [] });
        if (isHeld(r)) {
          byGroup.get(g).held.push(r);
        } else {
          byGroup.get(g).active.push(r);
        }
      }

      if (state.inProgress.length === 0 && byGroup.size === 0 && mergedArrived.length === 0) {
        queueEl.innerHTML = '<div class="thread-empty">No runs in progress or waiting for review.</div>';
        return;
      }

      const orderedGroups = allGroups.filter(g => byGroup.has(g));
      for (const g of byGroup.keys()) {
        if (!orderedGroups.includes(g)) orderedGroups.push(g);
      }

      const groupsHtml = orderedGroups.map(groupName => {
        const bucket = byGroup.get(groupName);
        const active = bucket.active;
        const held = bucket.held;
        const totalUndecided = active.length + held.length;
        const researchRuns = active.filter(r => r.card === "research");
        const exceptionRuns = active.filter(r => r.card === "exception");
        const cleanRuns = active.filter(r => r.card === "clean");
        const acceptableCleanRuns = cleanRuns.filter(canAcceptRun);
        const isFocused = focusedGroup === groupName;
        const acceptAllBusy = acceptAllCleanInFlight.has(groupName);

        let headActions = '<span class="group-count">' + totalUndecided + ' undecided</span>';
        if (acceptableCleanRuns.length >= 2) {
          headActions = '<button type="button" class="btn btn-pass" data-accept-all-clean="' + escapeHtml(groupName) + '"' + (acceptAllBusy ? " disabled" : "") + '>' + (acceptAllBusy ? "Accepting..." : "Accept all clean (" + acceptableCleanRuns.length + ")") + '</button>' + headActions;
        }

        const activeHtml = researchRuns.map(renderRunCard).join("") +
          exceptionRuns.map(renderRunCard).join("") +
          cleanRuns.map(renderRunCard).join("");

        const heldHtml = held.length > 0
          ? '<div class="held-heading">Held</div>' + held.map(renderRunCard).join("")
          : "";

        return '<section class="queue-group' + (isFocused ? " focused" : "") + '" data-group="' + escapeHtml(groupName) + '">' +
          '<div class="group-head">' +
            '<span class="group-name">' + escapeHtml(groupName) + '</span>' +
            '<div class="group-meta">' + headActions + '</div>' +
          '</div>' +
          '<div class="group-body">' +
            activeHtml +
            heldHtml +
          '</div>' +
        '</section>';
      }).join("");

      let mergedHtml = "";
      if (mergedArrived.length > 0) {
        mergedHtml = '<details class="queue-group already-merged-section" data-already-merged-section' + (alreadyMergedOpen ? " open" : "") + '>' +
          '<summary class="group-head already-merged-head">' +
            '<span class="group-name">Already in main (' + mergedArrived.length + ')</span>' +
            '<div class="group-meta">' +
              '<button type="button" class="btn btn-ghost" data-dismiss-all-merged' + (dismissAllMergedInFlight ? " disabled" : "") + '>' + (dismissAllMergedInFlight ? "Dismissing..." : "Dismiss all") + '</button>' +
            '</div>' +
          '</summary>' +
          '<div class="group-body">' +
            mergedArrived.map(renderRunCard).join("") +
          '</div>' +
        '</details>';
      }

      queueEl.innerHTML = groupsHtml + runningHtml + mergedHtml;

      if (activeInputId) {
        const escId = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(activeInputId) : activeInputId;
        const restored = queueEl.querySelector('[data-preserve-id="' + escId + '"]');
        if (restored && typeof restored.focus === "function") {
          restored.focus();
          if (activeSelStart !== null && typeof restored.setSelectionRange === "function") {
            restored.setSelectionRange(activeSelStart, activeSelStart);
          }
        }
      }
    }

    function scrollQueueToGroup(groupName) {
      if (mode !== "review") return;
      const queueEl = document.getElementById("queue");
      const target = queueEl.querySelector('[data-group="' + CSS.escape(groupName) + '"]');
      if (target) {
        target.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    }

    function validateRequestCard(req) {
      const errors = [];
      if (!isPlainObject(req)) {
        return ["invalid request entry: expected object"];
      }
      if (!hasOwn(req, "request") || typeof req.request !== "string" || req.request.length === 0) {
        errors.push("missing or invalid field: request");
      }
      if (!hasOwn(req, "runs") || !Array.isArray(req.runs) || req.runs.some(r => typeof r !== "string")) {
        errors.push("missing or invalid field: runs");
      }
      if (
        !hasOwn(req, "started_by") ||
        (req.started_by !== null && (typeof req.started_by !== "string" || req.started_by.length === 0))
      ) {
        errors.push("missing or invalid field: started_by");
      }
      if (!hasOwn(req, "state") || typeof req.state !== "string" || req.state.length === 0) {
        errors.push("missing or invalid field: state");
        return errors;
      }
      switch (req.state) {
        case "waiting":
          if (
            !hasOwn(req, "waiting_reasons") ||
            !Array.isArray(req.waiting_reasons) ||
            req.waiting_reasons.length === 0 ||
            req.waiting_reasons.some(r => typeof r !== "string")
          ) {
            errors.push("missing or invalid field: waiting_reasons");
          }
          break;
        case "combining":
          break;
        case "combined":
          if (!hasOwn(req, "branch") || typeof req.branch !== "string" || req.branch.length === 0) {
            errors.push("missing or invalid field: branch");
          }
          if (!hasOwn(req, "commits") || !Array.isArray(req.commits)) {
            errors.push("missing or invalid field: commits");
          } else {
            for (const c of req.commits) {
              if (!isPlainObject(c) || typeof c.sha !== "string" || c.sha.length === 0) {
                errors.push("missing or invalid field: commits.sha");
                break;
              }
              if (typeof c.subject !== "string") {
                errors.push("missing or invalid field: commits.subject");
                break;
              }
            }
          }
          if (!hasOwn(req, "pushed") || typeof req.pushed !== "boolean") {
            errors.push("missing or invalid field: pushed");
          }
          if (!hasOwn(req, "pull_request_url") || (req.pull_request_url !== null && typeof req.pull_request_url !== "string")) {
            errors.push("missing or invalid field: pull_request_url");
          }
          if (hasOwn(req, "suggested_title") && req.suggested_title !== null && typeof req.suggested_title !== "string") {
            errors.push("missing or invalid field: suggested_title");
          }
          if (hasOwn(req, "suggested_body") && req.suggested_body !== null && typeof req.suggested_body !== "string") {
            errors.push("missing or invalid field: suggested_body");
          }
          if (hasOwn(req, "landing") && typeof req.landing !== "boolean") {
            errors.push("missing or invalid field: landing");
          }
          break;
        case "done":
        case "landed":
        case "archived":
          if (hasOwn(req, "branch") && req.branch !== null && (typeof req.branch !== "string" || req.branch.length === 0)) {
            errors.push("missing or invalid field: branch");
          }
          if (hasOwn(req, "commits")) {
            if (!Array.isArray(req.commits)) {
              errors.push("missing or invalid field: commits");
            } else {
              for (const c of req.commits) {
                if (!isPlainObject(c) || typeof c.sha !== "string" || c.sha.length === 0) {
                  errors.push("missing or invalid field: commits.sha");
                  break;
                }
                if (typeof c.subject !== "string") {
                  errors.push("missing or invalid field: commits.subject");
                  break;
                }
              }
            }
          }
          if (hasOwn(req, "pushed") && typeof req.pushed !== "boolean") {
            errors.push("missing or invalid field: pushed");
          }
          if (hasOwn(req, "landed") && typeof req.landed !== "boolean") {
            errors.push("missing or invalid field: landed");
          }
          if (hasOwn(req, "pull_request_url") && req.pull_request_url !== null && typeof req.pull_request_url !== "string") {
            errors.push("missing or invalid field: pull_request_url");
          }
          break;
        case "redone":
          break;
        case "conflict":
          if (!hasOwn(req, "conflicting_run") || typeof req.conflicting_run !== "string" || req.conflicting_run.length === 0) {
            errors.push("missing or invalid field: conflicting_run");
          }
          if (
            !hasOwn(req, "conflicting_files") ||
            !Array.isArray(req.conflicting_files) ||
            req.conflicting_files.length === 0 ||
            req.conflicting_files.some(f => typeof f !== "string")
          ) {
            errors.push("missing or invalid field: conflicting_files");
          }
          break;
        case "check_failed":
          if (!hasOwn(req, "failing_step") || typeof req.failing_step !== "string" || req.failing_step.length === 0) {
            errors.push("missing or invalid field: failing_step");
          }
          if (!hasOwn(req, "output_tail") || typeof req.output_tail !== "string" || req.output_tail.length === 0) {
            errors.push("missing or invalid field: output_tail");
          }
          break;
        case "error":
          if (!hasOwn(req, "error") || typeof req.error !== "string" || req.error.length === 0) {
            errors.push("missing or invalid field: error");
          }
          break;
        default:
          errors.push("unknown state: " + req.state);
          break;
      }
      return errors;
    }

    function renderPullRequestLink(url) {
      if (typeof url === "string" && url.startsWith("https://")) {
        const escaped = escapeHtml(url);
        return '<a class="request-pr-link" href="' + escaped + '" target="_blank" rel="noopener noreferrer">' + escaped + '</a>';
      }
      return '<span class="request-pr-url-text">' + escapeHtml(url) + '</span>';
    }

    function renderRequestCard(req, uiState) {
      const ui = isPlainObject(uiState) ? uiState : {};
      const archiveInFlight = Boolean(ui.archiveInFlight);
      const cardError = typeof ui.cardError === "string" ? ui.cardError : "";

      const validationErrors = validateRequestCard(req);
      const reqId = isPlainObject(req) && typeof req.request === "string" ? req.request : "";
      const stateName = isPlainObject(req) && typeof req.state === "string" ? req.state : "error";
      const validRuns = isPlainObject(req) && Array.isArray(req.runs) && req.runs.every(r => typeof r === "string")
        ? req.runs
        : null;

      const isLanding = isPlainObject(req) && req.landing === true && stateName !== "landed" && stateName !== "archived";
      let pillClass = "outcome-pill";
      let cardStateClass = "request-state-error";
      let stateLabel = stateName;
      if (isLanding) {
        pillClass += " request-landing";
        cardStateClass = "request-state-landing";
        stateLabel = "Landing\u2026";
      } else if (stateName === "waiting") {
        pillClass += " request-waiting";
        cardStateClass = "request-state-waiting";
      } else if (stateName === "combining") {
        pillClass += " request-combining";
        cardStateClass = "request-state-combining";
      } else if (stateName === "combined") {
        pillClass += " verified";
        cardStateClass = "request-state-combined";
      } else if (stateName === "done") {
        pillClass += " request-done";
        cardStateClass = "request-state-done";
        stateLabel = "Done";
      } else if (stateName === "landed") {
        pillClass += " request-landed";
        cardStateClass = "request-state-landed";
        stateLabel = "landed";
      } else if (stateName === "archived") {
        pillClass += " request-archived";
        cardStateClass = "request-state-archived";
        stateLabel = "archived";
      } else if (stateName === "redone") {
        pillClass += " request-redone";
        cardStateClass = "request-state-redone";
        stateLabel = "redone";
      } else if (stateName === "conflict" || stateName === "check_failed" || stateName === "error") {
        pillClass += " failed";
        cardStateClass = "request-state-" + stateName;
      }

      const showArchiveBtn = validationErrors.length === 0 && reqId.length > 0 && isActiveRequest(req);
      const archiveBtnHtml = showArchiveBtn
        ? '<button type="button" class="btn btn-ghost request-archive-btn" data-request-archive="' + escapeHtml(reqId) + '"' + (archiveInFlight ? ' disabled' : '') + '>' + (archiveInFlight ? 'Archiving...' : 'Archive') + '</button>'
        : "";

      const headerHtml = '<div class="request-top">' +
        (reqId ? '<span class="run-id request-id">' + escapeHtml(reqId) + '</span>' : '<span class="run-id request-id">invalid request</span>') +
        '<div class="row-actions">' +
          '<span class="' + pillClass + '">' + escapeHtml(stateLabel) + '</span>' +
          archiveBtnHtml +
        '</div>' +
      '</div>';

      const startedByHtml = isPlainObject(req) && typeof req.started_by === "string" && req.started_by.length > 0
        ? '<div class="request-started-by">started by surface ' + escapeHtml(req.started_by) + '</div>'
        : "";

      const runsHtml = validRuns !== null
        ? '<div class="request-runs"><span>runs</span>' +
            validRuns.map(id => '<span class="request-run-id">' + escapeHtml(id) + '</span>').join("") +
          '</div>'
        : "";

      let bodyHtml = "";
      if (validationErrors.length > 0) {
        bodyHtml = '<div class="request-error-box request-validation-error">' + escapeHtml(validationErrors.join("; ")) + '</div>';
      } else if (stateName === "waiting") {
        bodyHtml = '<div class="request-reasons">' +
          req.waiting_reasons.map(r => '<div class="request-reason">' + escapeHtml(r) + '</div>').join("") +
        '</div>';
      } else if (stateName === "combining") {
        bodyHtml = '<div class="request-combining-msg">Combining runs and running checks…</div>';
      } else if (stateName === "combined") {
        const commitsHtml = req.commits.length > 0
          ? '<div class="request-commits">' +
              req.commits.map(c =>
                '<div class="request-commit">' +
                  '<span class="request-sha mono">' + escapeHtml(c.sha.slice(0, 7)) + '</span>' +
                  '<span class="request-subject">' + escapeHtml(c.subject) + '</span>' +
                '</div>'
              ).join("") +
            '</div>'
          : '<div class="request-muted mono">No commits.</div>';

        const prLinkHtml = typeof req.pull_request_url === "string" && req.pull_request_url.length > 0
          ? '<div class="row-actions request-actions">' + renderPullRequestLink(req.pull_request_url) + '</div>'
          : "";

        bodyHtml = '<div class="request-meta-row">' +
            '<span class="request-branch mono">' + escapeHtml(req.branch) + '</span>' +
            '<span class="request-check-passed">check passed</span>' +
          '</div>' +
          commitsHtml +
          prLinkHtml;
      } else if (stateName === "done") {
        const metaRowHtml = typeof req.branch === "string" && req.branch.length > 0
          ? '<div class="request-meta-row"><span class="request-branch mono">' + escapeHtml(req.branch) + '</span></div>'
          : "";
        const commitsHtml = Array.isArray(req.commits) && req.commits.length > 0
          ? '<div class="request-commits">' +
              req.commits.map(c =>
                '<div class="request-commit">' +
                  '<span class="request-sha mono">' + escapeHtml(c.sha.slice(0, 7)) + '</span>' +
                  '<span class="request-subject">' + escapeHtml(c.subject) + '</span>' +
                '</div>'
              ).join("") +
            '</div>'
          : "";
        const prLinkHtml = typeof req.pull_request_url === "string" && req.pull_request_url.length > 0
          ? '<div class="row-actions request-actions">' + renderPullRequestLink(req.pull_request_url) + '</div>'
          : "";
        bodyHtml = metaRowHtml + commitsHtml + prLinkHtml;
      } else if (stateName === "landed") {
        const metaRowHtml = typeof req.branch === "string" && req.branch.length > 0
          ? '<div class="request-meta-row"><span class="request-branch mono">' + escapeHtml(req.branch) + '</span></div>'
          : "";
        const commitsHtml = Array.isArray(req.commits) && req.commits.length > 0
          ? '<div class="request-commits">' +
              req.commits.map(c =>
                '<div class="request-commit">' +
                  '<span class="request-sha mono">' + escapeHtml(c.sha.slice(0, 7)) + '</span>' +
                  '<span class="request-subject">' + escapeHtml(c.subject) + '</span>' +
                '</div>'
              ).join("") +
            '</div>'
          : "";
        const prLinkHtml = typeof req.pull_request_url === "string" && req.pull_request_url.length > 0
          ? renderPullRequestLink(req.pull_request_url)
          : "";
        const actionsHtml = '<div class="row-actions request-actions">' +
            '<span class="request-landed-label">Landed</span>' +
            prLinkHtml +
          '</div>';
        bodyHtml = metaRowHtml + commitsHtml + actionsHtml;
      } else if (stateName === "redone") {
        bodyHtml = '<div class="request-muted">Every run was redone.</div>';
      } else if (stateName === "conflict") {
        const filesHtml = '<ul class="details-list">' +
            req.conflicting_files.map(f => '<li>' + escapeHtml(f) + '</li>').join("") +
          '</ul>';
        bodyHtml = '<div class="request-detail-line">' +
            '<span class="details-label">Conflicting run</span>' +
            '<span class="run-id">' + escapeHtml(req.conflicting_run) + '</span>' +
          '</div>' +
          '<div class="request-detail-block">' +
            '<div class="details-label">Conflicting files</div>' +
            filesHtml +
          '</div>';
      } else if (stateName === "check_failed") {
        bodyHtml = '<div class="request-detail-line">' +
            '<span class="details-label">Failing step</span>' +
            '<span class="mono">' + escapeHtml(req.failing_step) + '</span>' +
          '</div>' +
          '<pre class="details-pre request-output-tail">' + escapeHtml(req.output_tail) + '</pre>';
      } else if (stateName === "error") {
        bodyHtml = '<div class="request-error-box request-state-error">' + escapeHtml(req.error) + '</div>';
      }

      const actionErrorHtml = cardError
        ? '<div class="request-error-box request-action-error">' + escapeHtml(cardError) + '</div>'
        : "";

      return '<article class="request-card ' + cardStateClass + '" data-request-id="' + escapeHtml(reqId) + '">' +
        headerHtml +
        startedByHtml +
        runsHtml +
        bodyHtml +
        actionErrorHtml +
      '</article>';
    }

    function lookupStateEntry(collection, key) {
      if (!collection) return undefined;
      if (collection instanceof Map) return collection.get(key);
      if (isPlainObject(collection) && hasOwn(collection, key)) return collection[key];
      return undefined;
    }

    function hasStateEntry(collection, key) {
      if (!collection) return false;
      if (collection instanceof Set) return collection.has(key);
      if (Array.isArray(collection)) return collection.includes(key);
      if (isPlainObject(collection)) return Boolean(collection[key]);
      return false;
    }

    function isTerminalRequestState(state) {
      return state === "done" || state === "landed" || state === "redone" || state === "archived";
    }

    function isActiveRequest(req) {
      if (!isPlainObject(req) || typeof req.state !== "string") return false;
      if (isTerminalRequestState(req.state)) return false;
      if (req.state === "waiting") return false;
      if (req.landed === true) return false;
      return req.state === "combining" ||
        req.state === "combined" ||
        req.state === "conflict" ||
        req.state === "check_failed" ||
        req.state === "error";
    }

    function renderRequestsList(requests, panelState) {
      const state = isPlainObject(panelState) ? panelState : {};
      const errText = typeof state.error === "string" ? state.error : "";
      let html = "";
      if (errText) {
        html += '<div class="map-error">' + escapeHtml(errText) + '</div>';
      }
      if (!Array.isArray(requests) || requests.length === 0) {
        if (!errText) {
          html += '<div class="thread-empty">No requests.</div>';
        }
        return html;
      }
      const ordered = requests.slice().sort((a, b) => {
        const aTerminal = isPlainObject(a) && isTerminalRequestState(a.state) ? 1 : 0;
        const bTerminal = isPlainObject(b) && isTerminalRequestState(b.state) ? 1 : 0;
        return aTerminal - bTerminal;
      });
      const cardsHtml = ordered.map(req => {
        const reqId = isPlainObject(req) && typeof req.request === "string" ? req.request : "";
        return renderRequestCard(req, {
          archiveInFlight: hasStateEntry(state.archiveInFlight, reqId),
          cardError: lookupStateEntry(state.cardErrors, reqId) || ""
        });
      }).join("");
      return html + cardsHtml;
    }

    function renderRequestsPanel(force) {
      if (typeof document === "undefined") return;
      const stripEl = document.getElementById("active-requests-strip");
      const toggleEl = document.getElementById("active-requests-toggle");
      const el = document.getElementById("requests");
      const activeReqs = Array.isArray(liveRequests) ? liveRequests.filter(isActiveRequest) : [];
      const hasStripContent = activeReqs.length > 0 || Boolean(requestsError);
      const readerOpen = openReportKey !== null || openRunLogId !== null;

      if (stripEl) {
        stripEl.hidden = readerOpen || !hasStripContent;
      }
      if (toggleEl) {
        toggleEl.textContent = requestsError && activeReqs.length === 0
          ? "Active PRs & Requests !"
          : "Active PRs & Requests (" + activeReqs.length + ")";
        toggleEl.setAttribute("aria-expanded", activeRequestsExpanded ? "true" : "false");
      }
      if (!el) return;
      el.hidden = !activeRequestsExpanded;

      const sig = JSON.stringify({
        requests: activeReqs,
        error: requestsError,
        expanded: activeRequestsExpanded,
        archiveInFlight: Array.from(requestArchiveInFlight),
        cardErrors: Array.from(requestCardErrors.entries())
      });
      if (!force && sig === lastRequestsSig) return;
      lastRequestsSig = sig;

      if (!hasStripContent) {
        el.innerHTML = "";
        return;
      }

      const activeInput = document.activeElement;
      const activeInputId = activeInput && activeInput.dataset ? activeInput.dataset.preserveId : null;
      const activeSelStart = activeInput && typeof activeInput.selectionStart === "number" ? activeInput.selectionStart : null;
      const activeSelEnd = activeInput && typeof activeInput.selectionEnd === "number" ? activeInput.selectionEnd : null;

      el.innerHTML = renderRequestsList(activeReqs, {
        error: requestsError,
        archiveInFlight: requestArchiveInFlight,
        cardErrors: requestCardErrors
      });

      if (activeInputId) {
        const restored = el.querySelector('[data-preserve-id="' + escapeAttrSelector(activeInputId) + '"]');
        if (restored) {
          restored.focus();
          if (activeSelStart !== null) {
            restored.setSelectionRange(activeSelStart, activeSelEnd !== null ? activeSelEnd : activeSelStart);
          }
        }
      }
    }

    function scrollActivityToReply(replyId) {
      const activityEl = document.getElementById("activity");
      if (!activityEl || !replyId) return;
      const heading = activityEl.querySelector('[data-activity-reply="' + String(replyId) + '"]');
      if (heading && typeof heading.scrollIntoView === "function") {
        heading.scrollIntoView({ behavior: "smooth", block: "start" });
      }
    }

    async function fetchRuns() {
      if (pollingStopped) {
        return;
      }
      const reqGen = surfaceSwitchGeneration;
      if (runsFetchInFlight && runsFetchGeneration === reqGen) {
        runsRefetchNeeded = true;
        return;
      }
      if (runsRefetchTimer !== null) {
        clearTimeout(runsRefetchTimer);
        runsRefetchTimer = null;
      }
      runsFetchInFlight = true;
      runsFetchGeneration = reqGen;
      const fetchStartEpoch = runsDecisionEpoch;
      try {
        const res = await fetchWithRetry("/api/runs");
        if (reqGen !== surfaceSwitchGeneration || pollingStopped || res.status === 403) {
          return;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/runs");
          if (reqGen !== surfaceSwitchGeneration) return;
          setRunsError(errMsg);
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return;
          setRunsError("/api/runs returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (reqGen !== surfaceSwitchGeneration) return;
        const err = validateRuns(data);
        if (err) {
          setRunsError(err);
          return;
        }
        runsError = "";
        setQueueError("");
        liveRuns = data;
        const runsByKey = new Map();
        for (const r of liveRuns.runs) {
          runsByKey.set(r.key, r);
        }
        const nowMs = Date.now();
        for (const [k, entry] of optimisticDecisionKeys.entries()) {
          if (entry && typeof entry === "object" && entry.status === "settled") {
            if (fetchStartEpoch >= entry.epoch) {
              const serverRun = runsByKey.get(k);
              if (!isRunUndecidedOnServer(serverRun) || (nowMs - entry.settledAt >= OPTIMISTIC_SETTLED_TTL_MS)) {
                optimisticDecisionKeys.delete(k);
              }
            }
          }
        }
        allGroups = computeGroups();
        if (focusedGroup !== null && !allGroups.includes(focusedGroup)) {
          focusedGroup = null;
        }
        if (openReportKey !== null) {
          const stillExists = liveRuns.runs.some(r => r.key === openReportKey && isUndecided(r));
          if (!stillExists) {
            closeReport();
          }
        }
        renderAll(false);
        if (typeof checkCurrentSurfaceRunsAttention === "function") {
          checkCurrentSurfaceRunsAttention(liveRuns.runs);
        }
      } catch (err) {
        if (pollingStopped || reqGen !== surfaceSwitchGeneration || (err && err.abortedBySurface)) return;
        setRunsError("/api/runs failed: " + (err && err.message ? err.message : String(err)));
      } finally {
        if (runsFetchGeneration === reqGen) {
          runsFetchInFlight = false;
          runsFetchGeneration = null;
          if (runsRefetchNeeded && !pollingStopped && reqGen === surfaceSwitchGeneration) {
            runsRefetchNeeded = false;
            if (runsRefetchTimer === null) {
              runsRefetchTimer = setTimeout(() => {
                runsRefetchTimer = null;
                if (reqGen === surfaceSwitchGeneration && !pollingStopped) {
                  fetchRuns();
                }
              }, REFETCH_BACKOFF_MS);
            }
          }
        }
      }
    }

    async function fetchRequests() {
      if (pollingStopped) {
        return;
      }
      const reqGen = surfaceSwitchGeneration;
      if (requestsFetchInFlight && requestsFetchGeneration === reqGen) {
        requestsRefetchNeeded = true;
        return;
      }
      if (requestsRefetchTimer !== null) {
        clearTimeout(requestsRefetchTimer);
        requestsRefetchTimer = null;
      }
      requestsFetchInFlight = true;
      requestsFetchGeneration = reqGen;
      try {
        const res = await fetchWithRetry("/api/requests");
        if (reqGen !== surfaceSwitchGeneration || pollingStopped || res.status === 403) {
          return;
        }
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, "/api/requests");
          if (reqGen !== surfaceSwitchGeneration) return;
          requestsError = errMsg;
          renderRequestsPanel(false);
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen !== surfaceSwitchGeneration) return;
          requestsError = "/api/requests returned invalid JSON: " + (err && err.message ? err.message : String(err));
          renderRequestsPanel(false);
          return;
        }
        if (reqGen !== surfaceSwitchGeneration) return;
        if (!Array.isArray(data)) {
          requestsError = "/api/requests: response must be a JSON array";
          renderRequestsPanel(false);
          return;
        }
        requestsError = "";
        liveRequests = data;
        renderRequestsPanel(false);
        if (typeof checkCurrentSurfaceRequestsAttention === "function") {
          checkCurrentSurfaceRequestsAttention(liveRequests);
        }
      } catch (err) {
        if (pollingStopped || reqGen !== surfaceSwitchGeneration || (err && err.abortedBySurface)) return;
        requestsError = "/api/requests failed: " + (err && err.message ? err.message : String(err));
        renderRequestsPanel(false);
      } finally {
        if (requestsFetchGeneration === reqGen) {
          requestsFetchInFlight = false;
          requestsFetchGeneration = null;
          if (requestsRefetchNeeded && !pollingStopped && reqGen === surfaceSwitchGeneration) {
            requestsRefetchNeeded = false;
            if (requestsRefetchTimer === null) {
              requestsRefetchTimer = setTimeout(() => {
                requestsRefetchTimer = null;
                if (reqGen === surfaceSwitchGeneration && !pollingStopped) {
                  fetchRequests();
                }
              }, REFETCH_BACKOFF_MS);
            }
          }
        }
      }
    }

    async function postRequestArchive(requestId) {
      if (requestArchiveInFlight.has(requestId)) {
        return false;
      }
      if (!surfaceToken) {
        requestCardErrors.set(requestId, MISSING_TOKEN_MSG);
        renderRequestsPanel(true);
        return false;
      }
      requestArchiveInFlight.add(requestId);
      requestCardErrors.delete(requestId);
      renderRequestsPanel(true);
      const route = "/api/requests/" + encodeURIComponent(requestId) + "/archive";
      try {
        const res = await fetchWithRetry(route, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}"
        });
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, route);
          requestCardErrors.set(requestId, errMsg);
          return false;
        }
        requestCardErrors.delete(requestId);
        await fetchRequests();
        return true;
      } catch (err) {
        const msg = route + " failed: " + (err && err.message ? err.message : String(err));
        requestCardErrors.set(requestId, msg);
        return false;
      } finally {
        requestArchiveInFlight.delete(requestId);
        renderRequestsPanel(true);
      }
    }

    function clearDecisionHeaderError() {
      if (!decisionHeaderError) return;
      const el = typeof document !== "undefined" ? document.getElementById("header-error") : null;
      if (el && el.textContent === decisionHeaderError) {
        setHeaderError("");
      }
      decisionHeaderError = "";
    }

    async function postDecision(runKey, action, note, shouldRefresh) {
      if (decisionInFlight.has(runKey)) {
        return false;
      }
      const run = findRunByKey(runKey);
      if (!run) {
        cardErrors.set(runKey, "run not found in queue");
        renderAll(true);
        return false;
      }
      const trimmedNote = (note || "").trim();
      if ((action === "send_back" || action === "hold") && trimmedNote.length === 0) {
        noteErrors.set(runKey, "A one-line note is required.");
        renderAll(true);
        return false;
      }
      if (!surfaceToken) {
        cardErrors.set(runKey, MISSING_TOKEN_MSG);
        if (openReportKey === runKey) {
          reportReaderError = MISSING_TOKEN_MSG;
        }
        renderAll(true);
        return false;
      }
      const isOptimisticDismiss = action === "mark_read" || action === "accept" || action === "redo" || action === "dismiss";
      const prevPendingNoteAction = pendingNoteAction.has(runKey) ? pendingNoteAction.get(runKey) : undefined;
      const prevNoteDraft = noteDrafts.has(runKey) ? noteDrafts.get(runKey) : undefined;
      if (isOptimisticDismiss && optimisticDecisionKeys.get(runKey) === "pending") {
        return false;
      }
      decisionInFlight.set(runKey, action);
      if (isOptimisticDismiss) {
        optimisticDecisionKeys.set(runKey, "pending");
        pendingNoteAction.delete(runKey);
        noteDrafts.delete(runKey);
        noteErrors.delete(runKey);
        cardErrors.delete(runKey);
        clearDecisionHeaderError();
        allGroups = computeGroups();
        if (focusedGroup !== null && !allGroups.includes(focusedGroup)) {
          focusedGroup = null;
        }
        if (openReportKey === runKey) {
          closeReport();
        } else {
          renderAll(true);
        }
      } else {
        cardErrors.delete(runKey);
        noteErrors.delete(runKey);
        renderAll(true);
      }
      const failDecision = async (errMsg) => {
        decisionInFlight.delete(runKey);
        if (isOptimisticDismiss) {
          optimisticDecisionKeys.delete(runKey);
          if (prevPendingNoteAction !== undefined) {
            pendingNoteAction.set(runKey, prevPendingNoteAction);
          }
          if (prevNoteDraft !== undefined) {
            noteDrafts.set(runKey, prevNoteDraft);
          }
          allGroups = computeGroups();
          decisionHeaderError = errMsg;
          setHeaderError(errMsg);
        }
        cardErrors.set(runKey, errMsg);
        if (openReportKey === runKey) {
          reportReaderError = errMsg;
        }
        renderAll(true);
        if (isOptimisticDismiss && shouldRefresh) {
          await fetchRuns();
        }
        return false;
      };
      const url = "/api/runs/" + encodeURIComponent(run.id) + "/decision";
      let res;
      try {
        res = await fetchWithRetry(url, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify({ action, note: trimmedNote })
        });
      } catch (err) {
        const msg = url + " failed: " + (err && err.message ? err.message : String(err));
        return await failDecision(msg);
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, url);
        return await failDecision(errMsg);
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        const msg = url + " returned invalid JSON: " + (err && err.message ? err.message : String(err));
        return await failDecision(msg);
      }
      const validationErr = validateDecisionResponse(data);
      if (validationErr) {
        return await failDecision(validationErr);
      }
      decisionInFlight.delete(runKey);
      pendingNoteAction.delete(runKey);
      noteDrafts.delete(runKey);
      noteErrors.delete(runKey);
      cardErrors.delete(runKey);
      if (openReportKey === runKey) {
        reportReaderError = "";
      }
      if (action === "accept" || action === "redo") {
        if (typeof invalidateMapState === "function") {
          invalidateMapState();
        } else {
          mapState = null;
        }
      }
      if (isOptimisticDismiss) {
        clearDecisionHeaderError();
        const currentRun = findRunByKey(runKey);
        if (currentRun) {
          currentRun.verdict = action === "redo"
            ? "redone"
            : (action === "dismiss" ? "dismissed" : "accepted");
        }
        runsDecisionEpoch += 1;
        optimisticDecisionKeys.set(runKey, {
          status: "settled",
          epoch: runsDecisionEpoch,
          settledAt: Date.now()
        });
        if (shouldRefresh) {
          await fetchRuns();
        }
      } else {
        const currentRun = findRunByKey(runKey);
        if (currentRun && action === "unhold") {
          currentRun.hold = null;
        }
        renderAll(true);
        if (shouldRefresh) {
          await fetchRuns();
        }
      }
      return true;
    }

    async function postUndo(runKey) {
      const run = findRunByKey(runKey);
      if (!run) {
        undoResults.set(runKey, { ok: false, message: "run not found in queue" });
        pendingUndoConfirm.delete(runKey);
        renderAll(true);
        return false;
      }
      if (!surfaceToken) {
        undoResults.set(runKey, { ok: false, message: MISSING_TOKEN_MSG });
        pendingUndoConfirm.delete(runKey);
        renderAll(true);
        return false;
      }
      undoInFlight.add(runKey);
      undoResults.delete(runKey);
      renderAll(true);
      const url = "/api/runs/" + encodeURIComponent(run.id) + "/undo";
      try {
        const res = await fetchWithRetry(url, {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: "{}"
        });
        if (!res.ok) {
          const errMsg = await parseErrorPayload(res, url);
          pendingUndoConfirm.delete(runKey);
          undoResults.set(runKey, { ok: false, message: errMsg });
          return false;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          const msg = url + " returned invalid JSON: " + (err && err.message ? err.message : String(err));
          pendingUndoConfirm.delete(runKey);
          undoResults.set(runKey, { ok: false, message: msg });
          return false;
        }
        const lines = isPlainObject(data) && Array.isArray(data.lines) && data.lines.every(x => typeof x === "string")
          ? data.lines
          : null;
        if (!lines) {
          pendingUndoConfirm.delete(runKey);
          undoResults.set(runKey, { ok: false, message: url + " returned unexpected payload" });
          return false;
        }
        pendingUndoConfirm.delete(runKey);
        run.undone = true;
        undoResults.set(runKey, { ok: true, message: lines.length > 0 ? lines.join("\n") : "Undone." });
        await fetchRuns();
        return true;
      } catch (err) {
        const msg = url + " failed: " + (err && err.message ? err.message : String(err));
        pendingUndoConfirm.delete(runKey);
        undoResults.set(runKey, { ok: false, message: msg });
        return false;
      } finally {
        undoInFlight.delete(runKey);
        renderAll(true);
      }
    }

    async function acceptAllCleanInGroup(groupName) {
      if (acceptAllCleanInFlight.has(groupName)) {
        return;
      }
      acceptAllCleanInFlight.add(groupName);
      const state = computeState();
      const targets = state.undecidedArrived.filter(
        r => r.card === "clean" && !isHeld(r) && canAcceptRun(r) && runGroupName(r) === groupName
      );
      if (surfaceToken && targets.length > 0) {
        for (const r of targets) {
          if (!optimisticDecisionKeys.has(r.key)) {
            optimisticDecisionKeys.set(r.key, "queued");
          }
        }
        allGroups = computeGroups();
        if (focusedGroup !== null && !allGroups.includes(focusedGroup)) {
          focusedGroup = null;
        }
      }
      renderAll(true);
      try {
        for (let i = 0; i < targets.length; i += 1) {
          const r = targets[i];
          const ok = await postDecision(r.key, "accept", "", false);
          if (!ok) {
            for (let j = i + 1; j < targets.length; j += 1) {
              if (optimisticDecisionKeys.get(targets[j].key) === "queued") {
                optimisticDecisionKeys.delete(targets[j].key);
              }
            }
            allGroups = computeGroups();
            renderAll(true);
            break;
          }
        }
        await fetchRuns();
      } finally {
        for (const r of targets) {
          if (optimisticDecisionKeys.get(r.key) === "queued") {
            optimisticDecisionKeys.delete(r.key);
          }
        }
        acceptAllCleanInFlight.delete(groupName);
        allGroups = computeGroups();
        renderAll(true);
      }
    }

    async function dismissAllAlreadyMerged() {
      if (dismissAllMergedInFlight) {
        return;
      }
      dismissAllMergedInFlight = true;
      const state = computeState();
      const targets = Array.isArray(state.alreadyMergedArrived) ? state.alreadyMergedArrived.slice() : [];
      if (surfaceToken && targets.length > 0) {
        for (const r of targets) {
          if (!optimisticDecisionKeys.has(r.key)) {
            optimisticDecisionKeys.set(r.key, "queued");
          }
        }
        allGroups = computeGroups();
      }
      renderAll(true);
      try {
        for (let i = 0; i < targets.length; i += 1) {
          const r = targets[i];
          const ok = await postDecision(r.key, "dismiss", "", false);
          if (!ok) {
            for (let j = i + 1; j < targets.length; j += 1) {
              if (optimisticDecisionKeys.get(targets[j].key) === "queued") {
                optimisticDecisionKeys.delete(targets[j].key);
              }
            }
            allGroups = computeGroups();
            renderAll(true);
            break;
          }
        }
        await fetchRuns();
      } finally {
        for (const r of targets) {
          if (optimisticDecisionKeys.get(r.key) === "queued") {
            optimisticDecisionKeys.delete(r.key);
          }
        }
        dismissAllMergedInFlight = false;
        allGroups = computeGroups();
        renderAll(true);
      }
    }
