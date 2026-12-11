    let narrowPane = "chat";

    function renderNarrowPaneChrome() {
      if (typeof document === "undefined") return;
      const ws = typeof document.querySelector === "function"
        ? document.querySelector(".workspace")
        : null;
      if (ws && typeof ws.setAttribute === "function") {
        ws.setAttribute("data-narrow-pane", narrowPane);
      }
      const chatBtn = document.getElementById("narrow-pane-chat");
      if (chatBtn) {
        const isChat = narrowPane === "chat";
        if (chatBtn.classList && typeof chatBtn.classList.toggle === "function") {
          chatBtn.classList.toggle("active", isChat);
        }
        if (typeof chatBtn.setAttribute === "function") {
          chatBtn.setAttribute("aria-selected", isChat ? "true" : "false");
        }
      }
      const mapBtn = document.getElementById("narrow-pane-map");
      if (mapBtn) {
        const isMap = narrowPane === "map";
        if (mapBtn.classList && typeof mapBtn.classList.toggle === "function") {
          mapBtn.classList.toggle("active", isMap);
        }
        if (typeof mapBtn.setAttribute === "function") {
          mapBtn.setAttribute("aria-selected", isMap ? "true" : "false");
        }
      }
    }

    function setNarrowPane(nextPane) {
      const normalized = nextPane === "map" ? "map" : "chat";
      if (normalized === "map" && typeof expandInspectorPane === "function") {
        expandInspectorPane();
      }
      if (narrowPane === normalized) {
        renderNarrowPaneChrome();
        return;
      }
      narrowPane = normalized;
      renderNarrowPaneChrome();
      if (
        narrowPane === "map" &&
        mapTab === "system" &&
        mapState &&
        mapState.status === "ok" &&
        typeof requestAnimationFrame === "function"
      ) {
        requestAnimationFrame(() => drawSystemEdges(mapState.data));
      }
    }

    function bindEvents() {
      const narrowChatBtn = document.getElementById("narrow-pane-chat");
      if (narrowChatBtn) {
        narrowChatBtn.addEventListener("click", () => {
          setNarrowPane("chat");
        });
      }

      const narrowMapBtn = document.getElementById("narrow-pane-map");
      if (narrowMapBtn) {
        narrowMapBtn.addEventListener("click", () => {
          setNarrowPane("map");
        });
      }

      renderNarrowPaneChrome();

      document.getElementById("mode-design").addEventListener("click", () => {
        switchMode("design", null);
      });

      document.getElementById("mode-review").addEventListener("click", () => {
        switchMode("review", null);
      });

      document.getElementById("mode-activity").addEventListener("click", () => {
        switchMode("activity", null);
      });

      document.getElementById("focus-indicator").addEventListener("click", (e) => {
        if (e.target.closest("[data-clear-focus]")) {
          setFocusGroup(focusedGroup);
        }
      });

      const reauthHealthBtn = document.getElementById("provider-health-reauth");
      if (reauthHealthBtn) {
        reauthHealthBtn.addEventListener("click", () => {
          startProviderReauth();
        });
      }

      const recheckHealthBtn = document.getElementById("provider-health-recheck");
      if (recheckHealthBtn) {
        recheckHealthBtn.addEventListener("click", () => {
          checkProviderHealth(true);
        });
      }

      const copyHealthBtn = document.getElementById("provider-health-copy");
      if (copyHealthBtn) {
        copyHealthBtn.addEventListener("click", () => {
          copyProviderHealthRemediation();
        });
      }

      document.getElementById("model-select").addEventListener("change", (e) => {
        changeModel(e.target.value);
      });

      document.getElementById("effort-select").addEventListener("change", (e) => {
        changeEffort(e.target.value === "" ? null : e.target.value);
      });

      const attachBtn = document.getElementById("composer-attach");
      const fileInput = document.getElementById("composer-file-input");
      if (attachBtn && fileInput) {
        attachBtn.addEventListener("click", () => {
          if (attachBtn.disabled) return;
          fileInput.click();
        });
        fileInput.addEventListener("change", (e) => {
          const files = e.target && e.target.files ? Array.from(e.target.files) : [];
          if (files.length > 0) {
            uploadAttachmentFiles(files);
          }
          if (e.target) {
            e.target.value = "";
          }
        });
      }

      const contextRingWrap = document.getElementById("context-ring-wrap");
      const contextRingBtn = document.getElementById("context-ring");
      const contextResetBtn = document.getElementById("context-reset-btn");
      if (contextRingBtn) {
        contextRingBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") e.stopPropagation();
          if (contextPopoverOpen && contextPopoverPinned) {
            closeContextPopover();
          } else {
            openContextPopover(true);
          }
        });
      }
      if (contextRingWrap) {
        contextRingWrap.addEventListener("mouseenter", () => {
          if (!contextPopoverOpen) {
            openContextPopover(false);
          }
        });
        contextRingWrap.addEventListener("mouseleave", () => {
          if (!contextPopoverPinned) {
            closeContextPopover();
          }
        });
      }
      if (contextResetBtn) {
        contextResetBtn.addEventListener("click", () => {
          resetSessionContext();
        });
      }
      if (typeof document.addEventListener === "function") {
        document.addEventListener("click", (e) => {
          if (!contextPopoverOpen) return;
          const wrap = document.getElementById("context-ring-wrap");
          if (wrap && e.target && typeof wrap.contains === "function" && wrap.contains(e.target)) {
            return;
          }
          closeContextPopover();
        });
      }

      const moreMenuBtn = document.getElementById("more-menu-btn");
      if (moreMenuBtn) {
        moreMenuBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") e.stopPropagation();
          toggleMoreMenu();
        });
      }
      if (typeof document.addEventListener === "function") {
        document.addEventListener("click", (e) => {
          if (!moreMenuOpen) return;
          const wrap = document.getElementById("more-menu-wrap");
          if (wrap && e.target && typeof wrap.contains === "function" && wrap.contains(e.target)) {
            return;
          }
          closeMoreMenu();
        });
      }
      renderMoreMenu();

      const railToggleBtn = document.getElementById("workspace-rail-toggle");
      if (railToggleBtn) {
        railToggleBtn.addEventListener("click", () => {
          toggleWorkspaceRail();
        });
      }
      const railAddBtn = document.getElementById("workspace-rail-add");
      if (railAddBtn) {
        railAddBtn.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          if (typeof toggleRailStartForm === "function") {
            toggleRailStartForm();
          }
        });
      }
      const railStartForm = document.getElementById("rail-start-form");
      const railStartInput = document.getElementById("rail-start-folder");
      const railStartSubmit = document.getElementById("rail-start-submit");
      if (railStartForm && railStartInput) {
        railStartForm.addEventListener("submit", (e) => {
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
          const ctrl = getRailStartControls();
          if (ctrl) {
            surfaceStartControls = ctrl;
          }
          if (railStartSubmit && railStartSubmit.disabled) return;
          closeFolderCompletions();
          startSurfaceInFolder(railStartInput);
        });
        railStartInput.addEventListener("focus", () => {
          const ctrl = getRailStartControls();
          if (ctrl) {
            surfaceStartControls = ctrl;
          }
        });
        railStartInput.addEventListener("input", () => {
          const ctrl = getRailStartControls();
          if (ctrl) {
            surfaceStartControls = ctrl;
          }
          surfaceStartFolderValue = railStartInput.value;
          if (surfaceStartConfirmFolder !== null) {
            clearSurfaceStartConfirm();
            syncSurfaceStartControls();
          }
          scheduleFolderCompletions(railStartInput);
        });
        railStartInput.addEventListener("keydown", (e) => {
          const ctrl = getRailStartControls();
          if (ctrl) {
            surfaceStartControls = ctrl;
          }
          handleFolderInputKeydown(e, railStartInput, railStartSubmit, () => {
            closeRailStartForm(true);
          });
        });
      }
      if (railStartSubmit && railStartInput) {
        railStartSubmit.addEventListener("click", (e) => {
          if (e && typeof e.stopPropagation === "function") {
            e.stopPropagation();
          }
          if (railStartSubmit.disabled) return;
          const ctrl = getRailStartControls();
          if (ctrl) {
            surfaceStartControls = ctrl;
          }
          startSurfaceInFolder(railStartInput);
        });
      }
      const railListEl = document.getElementById("workspace-rail-list");
      if (railListEl) {
        railListEl.addEventListener("click", (e) => {
          const closeBtn = e.target && typeof e.target.closest === "function"
            ? e.target.closest("[data-rail-close-surface-id]")
            : null;
          if (closeBtn) {
            if (e && typeof e.stopPropagation === "function") {
              e.stopPropagation();
            }
            if (e && typeof e.preventDefault === "function") {
              e.preventDefault();
            }
            handleWorkspaceRailCloseClick(closeBtn);
            return;
          }
          if (surfaceStopStates.size > 0) {
            clearAllSurfaceStopStates();
            renderWorkspaceRail();
          }
          const item = e.target && typeof e.target.closest === "function"
            ? (e.target.closest("[data-rail-surface-url]") || e.target.closest("[data-rail-surface-id]"))
            : null;
          if (item && !item.disabled) {
            const targetUrl = (item.dataset && item.dataset.railSurfaceUrl) ||
              (typeof item.getAttribute === "function" ? item.getAttribute("data-rail-surface-url") : "") || "";
            const targetId = (item.dataset && (item.dataset.railSurfaceId || item.dataset.surfaceId)) ||
              (typeof item.getAttribute === "function"
                ? (item.getAttribute("data-rail-surface-id") || item.getAttribute("data-surface-id"))
                : "") || "";
            if (targetUrl || targetId) {
              navigateToSurface(targetUrl, targetId || undefined);
            }
          }
        });
      }
      if (typeof document.addEventListener === "function") {
        document.addEventListener("click", (e) => {
          if (surfaceSwitcherOpen || surfaceStopStates.size === 0) return;
          const listEl = document.getElementById("workspace-rail-list");
          if (listEl && e && e.target && typeof listEl.contains === "function" && listEl.contains(e.target)) {
            return;
          }
          if (e && e.target && typeof e.target.closest === "function" && e.target.closest("[data-rail-close-surface-id]")) {
            return;
          }
          clearAllSurfaceStopStates();
          renderWorkspaceRail();
        });
      }
      const railParam = consumeHashParam("rail");
      if (railParam === "1" || railParam === "0") {
        workspaceRailOpen = railParam === "1";
        workspaceRailTouched = true;
        writeWorkspaceRailPref(workspaceRailOpen);
      } else {
        workspaceRailOpen = readWorkspaceRailPref();
      }
      renderWorkspaceRail();

      const inspectorToggleBtn = document.getElementById("inspector-toggle");
      if (inspectorToggleBtn) {
        inspectorToggleBtn.addEventListener("click", () => {
          toggleInspectorPane();
        });
      }
      const inspectorParam = consumeHashParam("inspector");
      if (inspectorParam === "1" || inspectorParam === "0") {
        inspectorCollapsed = inspectorParam === "1";
        inspectorCollapsedTouched = true;
        writeInspectorCollapsedPref(inspectorCollapsed);
      } else {
        inspectorCollapsed = readInspectorCollapsedPref();
      }
      renderInspectorPane();

      const reloadBtn = document.getElementById("surface-reload");
      if (reloadBtn) {
        reloadBtn.addEventListener("click", () => {
          handleSurfaceReload();
        });
      }

      const reloadAllTopbarBtn = document.getElementById("reload-all-topbar-btn");
      if (reloadAllTopbarBtn) {
        reloadAllTopbarBtn.addEventListener("click", () => handleReloadAllStale());
      }

      bindChatSearchEvents();

      document.getElementById("conversation-form").addEventListener("submit", (e) => {
        e.preventDefault();
        submitMessage();
      });

      const convInput = document.getElementById("conversation-input");
      if (!convInput) {
        throw new Error("missing #conversation-input");
      }
      convInput.addEventListener("keydown", handleComposerKeydown);
      convInput.addEventListener("paste", handleComposerPaste);
      convInput.addEventListener("input", handleComposerInput);
      convInput.addEventListener("click", () => {
        if (atFilePopoverOpen && !detectAtFileToken(convInput)) {
          closeAtFilePopover();
        }
      });

      const slashCmdPopover = document.getElementById("slash-cmd-popover");
      if (slashCmdPopover) {
        slashCmdPopover.addEventListener("mousedown", (e) => {
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
        });
        slashCmdPopover.addEventListener("click", (e) => {
          const item = e.target && typeof e.target.closest === "function"
            ? e.target.closest("[data-slash-cmd-index]")
            : null;
          if (!item) return;
          const rawIdx = item.dataset && item.dataset.slashCmdIndex !== undefined
            ? item.dataset.slashCmdIndex
            : (typeof item.getAttribute === "function" ? item.getAttribute("data-slash-cmd-index") : null);
          const idx = Number(rawIdx);
          if (Number.isInteger(idx)) {
            executeSlashCommandByIndex(idx);
          }
        });
      }

      const atFilePopover = document.getElementById("at-file-popover");
      if (atFilePopover) {
        atFilePopover.addEventListener("mousedown", (e) => {
          if (e && typeof e.preventDefault === "function") {
            e.preventDefault();
          }
        });
        atFilePopover.addEventListener("click", (e) => {
          const item = e.target && typeof e.target.closest === "function"
            ? e.target.closest("[data-at-file-index]")
            : null;
          if (!item) return;
          const rawIdx = item.dataset && item.dataset.atFileIndex !== undefined
            ? item.dataset.atFileIndex
            : (typeof item.getAttribute === "function" ? item.getAttribute("data-at-file-index") : null);
          const idx = Number(rawIdx);
          if (Number.isInteger(idx)) {
            selectAtFileItem(idx);
          }
        });
      }

      if (typeof document.addEventListener === "function") {
        document.addEventListener("click", (e) => {
          const inputEl = document.getElementById("conversation-input");
          const clickedInput = Boolean(
            inputEl &&
            e.target &&
            (e.target === inputEl || (typeof inputEl.contains === "function" && inputEl.contains(e.target)))
          );
          if (slashCmdPopoverOpen) {
            const slashPop = document.getElementById("slash-cmd-popover");
            const clickedSlashPop = Boolean(
              slashPop && e.target && typeof slashPop.contains === "function" && slashPop.contains(e.target)
            );
            if (!clickedSlashPop && !clickedInput) {
              closeSlashCmdPopover();
            }
          }
          if (!atFilePopoverOpen) return;
          const popover = document.getElementById("at-file-popover");
          if (popover && e.target && typeof popover.contains === "function" && popover.contains(e.target)) {
            return;
          }
          if (clickedInput) {
            return;
          }
          closeAtFilePopover();
        });
      }

      if (typeof document.addEventListener === "function") {
        document.addEventListener("dragenter", (e) => {
          if (mode !== "design" || !eventHasFiles(e)) return;
          e.preventDefault();
          dragDepth += 1;
          setConversationDropActive(true);
        });
        document.addEventListener("dragover", (e) => {
          if (mode !== "design" || !eventHasFiles(e)) return;
          e.preventDefault();
          if (e.dataTransfer) e.dataTransfer.dropEffect = "copy";
          setConversationDropActive(true);
        });
        document.addEventListener("dragleave", () => {
          if (dragDepth <= 0) return;
          dragDepth -= 1;
          if (dragDepth === 0) setConversationDropActive(false);
        });
        document.addEventListener("drop", (e) => {
          dragDepth = 0;
          setConversationDropActive(false);
          if (mode !== "design") return;
          const files = extractFilesFromDataTransfer(e.dataTransfer);
          if (files.length === 0) return;
          e.preventDefault();
          uploadAttachmentFiles(files);
        });
        document.addEventListener("mousedown", handleChatPointerDown);
        document.addEventListener("mouseup", handleChatSelectionCopy);
      }

      const convThreadEl = document.getElementById("conversation-thread");
      convThreadEl.addEventListener("click", (e) => {
        if (e.target && typeof e.target.closest === "function" && e.target.closest("#load-earlier-btn")) {
          loadEarlierMessages();
          return;
        }
        if (e.target && typeof e.target.closest === "function" && e.target.closest("a[href]")) {
          return;
        }
        if (handleCodeBlockClick(e)) {
          return;
        }
        if (handleShellCardClick(e)) {
          return;
        }
        if (handleNoticeActionClick(e)) {
          return;
        }
        const markerBtn = e.target.closest(".msg-marker-btn[data-marker-kind]");
        if (markerBtn) {
          handleMessageMarkerClick(markerBtn);
          return;
        }
        const summaryBtn = e.target.closest(".activity-summary[data-activity-reply]");
        if (summaryBtn) {
          switchMode("activity", summaryBtn.dataset.activityReply);
          return;
        }
        const btn = e.target.closest("[data-approval-id][data-approval-answer]");
        if (!btn || btn.disabled) return;
        if (btn.dataset.approvalAnswer === "always") {
          submitMcpAlwaysAllowApproval(btn.dataset.approvalId, btn.dataset.mcpServer, btn.dataset.mcpTool);
          return;
        }
        submitApprovalAnswer(btn.dataset.approvalId, btn.dataset.approvalAnswer);
      });

      convThreadEl.addEventListener("dblclick", handleInlineCodeDblClick);
      convThreadEl.addEventListener("scroll", () => {
        updateChatJumpLatestFromScroll(convThreadEl);
      });

      const jumpLatestBtn = document.getElementById("chat-jump-latest");
      if (jumpLatestBtn) {
        jumpLatestBtn.addEventListener("click", () => {
          jumpChatToLatest();
        });
      }

      document.getElementById("attached-reports").addEventListener("click", (e) => {
        const detachAttBtn = e.target.closest("[data-attachment-detach]");
        if (detachAttBtn) {
          const attId = detachAttBtn.dataset.attachmentDetach;
          const attIdx = pendingAttachments.findIndex(item => item.id === attId);
          if (attIdx !== -1) {
            pendingAttachments.splice(attIdx, 1);
            renderAttachedReports();
          }
          return;
        }
        const detachBtn = e.target.closest("[data-report-detach]");
        if (!detachBtn) return;
        const key = detachBtn.dataset.reportDetach;
        const idx = attachedReports.findIndex(item => item.key === key);
        if (idx === -1) return;
        attachedReports.splice(idx, 1);
        renderAttachedReports();
      });

      document.getElementById("report-reader").addEventListener("click", (e) => {
        if (handleCodeBlockClick(e)) {
          return;
        }
        if (e.target.closest("#report-close")) {
          closeReport();
          return;
        }
        const useBtn = e.target.closest("[data-report-use]");
        if (useBtn) {
          useReportInConversation(useBtn.dataset.reportUse);
          setNarrowPane("chat");
          return;
        }
        const actionBtn = e.target.closest("[data-action][data-run-key]");
        if (actionBtn && !actionBtn.disabled) {
          const key = actionBtn.dataset.runKey;
          const action = actionBtn.dataset.action;
          if (action === "mark_read" || action === "unhold") {
            postDecision(key, action, "", true);
          } else if (action === "hold") {
            closeReport();
            setNarrowPane("chat");
            pendingNoteAction.set(key, "hold");
            noteErrors.delete(key);
            renderAll(true);
            const inp = document.getElementById("queue").querySelector('[data-note-input="' + CSS.escape(key) + '"]');
            if (inp) {
              inp.scrollIntoView({ block: "nearest" });
              inp.focus();
            }
          }
        }
      });

      document.getElementById("report-reader").addEventListener("dblclick", handleInlineCodeDblClick);

      document.getElementById("map").addEventListener("click", (e) => {
        const runningItem = e.target.closest("[data-map-running-key]");
        if (runningItem) {
          const runId = runningItem.dataset.mapRunId || runningItem.dataset.mapRunningKey;
          if (!runId) {
            throw new Error("running map item is missing data-map-run-id and data-map-running-key");
          }
          const runKey = runningItem.dataset.mapRunningKey || runId;
          const group = runningItem.dataset.mapGroup || "";
          openRunLog(runId, runKey, group);
          return;
        }
        const box = e.target.closest("[data-map-group]");
        if (!box) return;
        setFocusGroup(box.dataset.mapGroup);
      });

      const runLogDrawerEl = document.getElementById("run-log-drawer");
      if (runLogDrawerEl) {
        runLogDrawerEl.addEventListener("click", (e) => {
          if (e.target.closest("[data-run-log-close]")) {
            closeRunLog();
            return;
          }
          const filterBtn = e.target.closest("[data-run-log-filter-group]");
          if (filterBtn) {
            const group = filterBtn.dataset.runLogFilterGroup || "";
            focusedGroup = group || null;
            setNarrowPane("chat");
            if (mode !== "review") {
              switchMode("review", group || null);
            } else {
              renderAll(true);
              if (group) scrollQueueToGroup(group);
            }
            return;
          }
          if (e.target.closest("[data-run-log-view-review]")) {
            const runKey = openRunLogKey;
            const group = openRunLogGroup || "";
            closeRunLog(false);
            setNarrowPane("chat");
            openRunInReview(runKey, group);
          }
        });
      }

      document.getElementById("map-tabs").addEventListener("click", (e) => {
        const btn = e.target.closest("[data-map-tab], [data-tab]");
        if (!btn) return;
        const nextTab = (btn.dataset && (btn.dataset.mapTab || btn.dataset.tab)) ||
          (typeof btn.getAttribute === "function" ? (btn.getAttribute("data-map-tab") || btn.getAttribute("data-tab")) : "");
        if (nextTab) {
          setMapTab(nextTab);
        }
      });

      const mapViewSwitchEl = document.getElementById("map-view-switch");
      if (mapViewSwitchEl) {
        mapViewSwitchEl.addEventListener("click", (e) => {
          const btn = e.target && typeof e.target.closest === "function"
            ? e.target.closest("[data-map-view]")
            : null;
          if (!btn) return;
          const view = btn.dataset && btn.dataset.mapView !== undefined
            ? btn.dataset.mapView
            : (typeof btn.getAttribute === "function" ? btn.getAttribute("data-map-view") : "");
          if (view) {
            setMapView(view);
          }
        });
      }

      const runningPillEl = document.getElementById("running-pill");
      if (runningPillEl) {
        runningPillEl.addEventListener("click", () => {
          expandInspectorPane();
          if (openRunLogId !== null) {
            closeRunLog(true);
          }
          if (openReportKey !== null) {
            closeReport();
          }
          setMapTab("runs");
          setNarrowPane("map");
        });
      }

      const mapRefreshBtn = document.getElementById("map-refresh");
      if (mapRefreshBtn) {
        mapRefreshBtn.addEventListener("click", () => {
          if (mapTab === "changes") {
            fetchGitChanges();
          } else {
            refreshMap();
          }
        });
      }

      const summaryViewEl = document.getElementById("summary-view");
      if (summaryViewEl) {
        summaryViewEl.addEventListener("click", (e) => {
          if (!e.target || typeof e.target.closest !== "function") return;
          if (e.target.closest("[data-summary-refresh]")) {
            if (typeof refreshSurfaceSummary === "function") {
              refreshSurfaceSummary();
            }
            return;
          }
          if (e.target.closest("[data-summary-retry]")) {
            if (typeof fetchSurfaceSummary === "function") {
              fetchSurfaceSummary({ force: true });
            }
            return;
          }
          const navBtn = e.target.closest("[data-summary-nav]");
          if (navBtn) {
            const target = (navBtn.dataset && navBtn.dataset.summaryNav) ||
              (typeof navBtn.getAttribute === "function" ? navBtn.getAttribute("data-summary-nav") : "");
            if (target === "runs") {
              setMapTab("runs");
            } else if (target === "review") {
              setNarrowPane("chat");
              switchMode("review", null);
            } else if (target === "prs") {
              activeRequestsExpanded = true;
              if (typeof renderRequestsPanel === "function") {
                renderRequestsPanel(true);
              }
              setMapTab("runs");
            } else if (target === "changes") {
              setMapTab("changes");
            }
          }
        });
      }

      const mapChangesEl = document.getElementById("map-changes");
      if (mapChangesEl) {
        mapChangesEl.addEventListener("click", (e) => {
          if (e.target && typeof e.target.closest === "function") {
            if (e.target.closest("[data-changes-retry]")) {
              fetchGitChanges();
              return;
            }
            const fileRow = e.target.closest("[data-change-path]");
            if (fileRow) {
              const filePath = (fileRow.dataset && fileRow.dataset.changePath) ||
                (typeof fileRow.getAttribute === "function" ? fileRow.getAttribute("data-change-path") : "");
              if (filePath) {
                toggleGitChangeFile(filePath);
              }
            }
          }
        });
      }

      document.getElementById("map-wide").addEventListener("click", () => {
        mapWide = !mapWide;
        renderMapChrome();
        if (mapTab === "system" && mapState && mapState.status === "ok") {
          requestAnimationFrame(() => drawSystemEdges(mapState.data));
        }
      });

      document.getElementById("map-data-all").addEventListener("change", (e) => {
        showAllStructures = Boolean(e.target.checked);
        if (!showAllStructures && selectedMapStructure && mapState && mapState.status === "ok") {
          const s = mapState.data.structures.find(x => x.id === selectedMapStructure);
          if (s && !s.serialisable) {
            selectedMapStructure = null;
          }
        }
        renderAll(true);
      });

      document.getElementById("map-notes").addEventListener("click", (e) => {
        if (!e.target.closest("[data-toggle-notes]")) return;
        mapNotesOpen = !mapNotesOpen;
        renderAll(true);
      });

      document.getElementById("map-detail").addEventListener("click", (e) => {
        if (e.target.closest("[data-close-detail]")) {
          if (mapTab === "system") {
            selectedMapUnit = null;
            applySystemHighlight();
          } else if (mapTab === "data") {
            selectedMapStructure = null;
            renderAll(true);
          }
          return;
        }
        const diffBtn = e.target.closest("[data-map-change-diff-run-key]");
        if (diffBtn) {
          const runKey = diffBtn.dataset.mapChangeDiffRunKey;
          if (!runKey) {
            throw new Error("map change diff button is missing data-map-change-diff-run-key");
          }
          const filePath = diffBtn.dataset.mapChangeDiffFile;
          if (!filePath) {
            throw new Error("map change diff button is missing data-map-change-diff-file");
          }
          const toggleKey = runKey + "::" + normalizeMapFilePath(filePath);
          if (openMapDetailDiffs.has(toggleKey)) {
            openMapDetailDiffs.delete(toggleKey);
            if (mapState && mapState.status === "ok") {
              renderMapDetail(mapState.data);
            }
          } else {
            const runObj = findRunByKey(runKey);
            if (!runObj) {
              throw new Error("unknown run for map change diff: " + runKey);
            }
            openMapDetailDiffs.add(toggleKey);
            if (mapState && mapState.status === "ok") {
              renderMapDetail(mapState.data);
            }
            loadRunDiff(runObj).catch(err => {
              runDiffs.set(runKey, { error: "Failed to load diff: " + (err && err.message ? err.message : String(err)) });
              if (mapState && mapState.status === "ok") {
                renderMapDetail(mapState.data);
              }
            });
          }
          return;
        }
        const openReviewBtn = e.target.closest("[data-map-change-open-review-key]");
        if (openReviewBtn) {
          const runKey = openReviewBtn.dataset.mapChangeOpenReviewKey;
          if (!runKey) {
            throw new Error("map change review button is missing data-map-change-open-review-key");
          }
          const group = openReviewBtn.dataset.mapChangeOpenReviewGroup || "";
          setNarrowPane("chat");
          openRunInReview(runKey, group);
          return;
        }
        const openLogBtn = e.target.closest("[data-map-change-open-log-id]");
        if (openLogBtn) {
          const runId = openLogBtn.dataset.mapChangeOpenLogId;
          if (!runId) {
            throw new Error("map change log button is missing data-map-change-open-log-id");
          }
          const runKey = openLogBtn.dataset.mapChangeOpenLogKey || runId;
          const group = openLogBtn.dataset.mapChangeOpenLogGroup || "";
          openRunLog(runId, runKey, group);
        }
      });

      const sysEl = document.getElementById("map-system");
      sysEl.addEventListener("click", (e) => {
        if (e.target.closest("[data-map-retry]")) {
          refreshMap();
          return;
        }
        const unitBtn = e.target.closest("[data-unit-id]");
        if (unitBtn) {
          const uid = unitBtn.dataset.unitId;
          selectedMapUnit = selectedMapUnit === uid ? null : uid;
          applySystemHighlight();
          return;
        }
        const groupBtn = e.target.closest("[data-sys-group]");
        if (groupBtn) {
          const gid = groupBtn.dataset.sysGroup;
          openMapGroup = openMapGroup === gid ? null : gid;
          selectedMapUnit = null;
          const groupObj = mapState && mapState.status === "ok"
            ? mapState.data.groups.find(g => g.id === gid)
            : null;
          if (groupObj && allGroups.includes(groupObj.path)) {
            setFocusGroup(groupObj.path);
          } else {
            renderAll(true);
          }
          return;
        }
        if (selectedMapUnit !== null) {
          selectedMapUnit = null;
          applySystemHighlight();
        }
      });

      document.getElementById("map-data").addEventListener("click", (e) => {
        if (e.target.closest("[data-map-retry]")) {
          refreshMap();
          return;
        }
        const row = e.target.closest("[data-struct-id]");
        if (row) {
          const sid = row.dataset.structId;
          selectedMapStructure = selectedMapStructure === sid ? null : sid;
          renderAll(true);
          return;
        }
        if (!e.target.closest(".map-data-head") && selectedMapStructure !== null) {
          selectedMapStructure = null;
          renderAll(true);
        }
      });

      let resizeRafPending = false;
      window.addEventListener("resize", () => {
        if (resizeRafPending) return;
        const runResize = () => {
          resizeRafPending = false;
          resizeComposer();
          repositionWelcomeTourIfOpen();
          if (openReportKey !== null || openRunLogId !== null) return;
          if (mapTab === "system" && mapState && mapState.status === "ok") {
            drawSystemEdges(mapState.data);
          }
        };
        if (typeof requestAnimationFrame === "function") {
          resizeRafPending = true;
          requestAnimationFrame(runResize);
        } else {
          runResize();
        }
      });

      const handleSurfaceUnload = () => {
        disconnectSessionStream();
        revokeAllMessageObjectUrls();
      };
      window.addEventListener("beforeunload", handleSurfaceUnload);
      window.addEventListener("pagehide", handleSurfaceUnload);

      const switcherBtn = document.getElementById("surface-switcher");
      if (switcherBtn) {
        switcherBtn.addEventListener("click", () => {
          if (surfaceSwitcherOpen) {
            closeSurfaceSwitcher();
          } else {
            openSurfaceSwitcher();
          }
        });
      }

      const switcherList = document.getElementById("surface-switcher-list");
      if (switcherList) {
        switcherList.addEventListener("click", (e) => {
          const item = e.target.closest("[data-surface-url]");
          if (item && !item.disabled && item.dataset.surfaceUrl) {
            const targetId = (item.dataset && item.dataset.surfaceId) ||
              (typeof item.getAttribute === "function" ? item.getAttribute("data-surface-id") : "") || "";
            navigateToSurface(item.dataset.surfaceUrl, targetId || undefined);
          }
        });
      }

      document.addEventListener("visibilitychange", handleVisibilityChange);

      document.addEventListener("click", (e) => {
        if (!surfaceSwitcherOpen) return;
        const wrap = document.getElementById("surface-switcher-wrap");
        if (wrap && !wrap.contains(e.target)) {
          closeSurfaceSwitcher();
        }
      });

      document.addEventListener("keydown", handleGlobalKeydown);

      const queueEl = document.getElementById("queue");
      queueEl.addEventListener("click", (e) => {
        const dismissAllBtn = e.target.closest("[data-dismiss-all-merged]");
        if (dismissAllBtn) {
          e.preventDefault();
          e.stopPropagation();
          if (!dismissAllBtn.disabled) {
            dismissAllAlreadyMerged();
          }
          return;
        }

        const acceptAllBtn = e.target.closest("[data-accept-all-clean]");
        if (acceptAllBtn && !acceptAllBtn.disabled) {
          acceptAllCleanInGroup(acceptAllBtn.dataset.acceptAllClean);
          return;
        }

        const reportOpenBtn = e.target.closest("[data-report-open]");
        if (reportOpenBtn) {
          expandInspectorPane();
          openReport(reportOpenBtn.dataset.reportOpen);
          setNarrowPane("map");
          return;
        }

        const detailsBtn = e.target.closest("[data-toggle-details]");
        if (detailsBtn) {
          const key = detailsBtn.dataset.toggleDetails;
          if (openDetails.has(key)) {
            openDetails.delete(key);
            renderAll(true);
          } else {
            openDetails.add(key);
            const run = findRunByKey(key);
            renderAll(true);
            if (run && run.card !== "research") {
              loadRunDiff(run);
            }
          }
          return;
        }

        const cancelNoteBtn = e.target.closest("[data-cancel-note]");
        if (cancelNoteBtn) {
          const key = cancelNoteBtn.dataset.cancelNote;
          pendingNoteAction.delete(key);
          noteErrors.delete(key);
          renderAll(true);
          return;
        }

        const undoBtn = e.target.closest("[data-undo-run]");
        if (undoBtn && !undoBtn.disabled) {
          const key = undoBtn.dataset.undoRun;
          pendingUndoConfirm.add(key);
          undoResults.delete(key);
          renderAll(true);
          return;
        }

        const cancelUndoBtn = e.target.closest("[data-cancel-undo]");
        if (cancelUndoBtn && !cancelUndoBtn.disabled) {
          const key = cancelUndoBtn.dataset.cancelUndo;
          pendingUndoConfirm.delete(key);
          renderAll(true);
          return;
        }

        const confirmUndoBtn = e.target.closest("[data-confirm-undo]");
        if (confirmUndoBtn && !confirmUndoBtn.disabled) {
          const key = confirmUndoBtn.dataset.confirmUndo;
          postUndo(key);
          return;
        }

        const actionBtn = e.target.closest("[data-action][data-run-key]");
        if (actionBtn && !actionBtn.disabled) {
          const key = actionBtn.dataset.runKey;
          const action = actionBtn.dataset.action;
          if (action === "accept" || action === "mark_read" || action === "dismiss" || action === "unhold") {
            postDecision(key, action, "", true);
          } else if (action === "send_back" || action === "hold" || action === "redo") {
            if (action === "hold" && openReportKey === key) {
              closeReport();
            }
            pendingNoteAction.set(key, action);
            noteErrors.delete(key);
            renderAll(true);
            const inp = queueEl.querySelector('[data-note-input="' + CSS.escape(key) + '"]');
            if (inp) inp.focus();
          }
        }
      });

      queueEl.addEventListener("toggle", (e) => {
        const detailsEl = e.target && e.target.matches && e.target.matches("[data-already-merged-section]")
          ? e.target
          : null;
        if (detailsEl) {
          alreadyMergedOpen = Boolean(detailsEl.open);
        }
      }, true);

      queueEl.addEventListener("input", (e) => {
        const noteInp = e.target.closest("[data-note-input]");
        if (noteInp) {
          const key = noteInp.dataset.noteInput;
          noteDrafts.set(key, noteInp.value);
          noteErrors.delete(key);
        }
      });

      queueEl.addEventListener("submit", (e) => {
        const noteForm = e.target.closest("[data-note-form]");
        if (noteForm) {
          e.preventDefault();
          const key = noteForm.dataset.noteForm;
          const action = noteForm.dataset.noteAction;
          const val = noteDrafts.get(key) || "";
          postDecision(key, action, val, true);
        }
      });

      const activeRequestsToggle = document.getElementById("active-requests-toggle");
      if (activeRequestsToggle) {
        activeRequestsToggle.addEventListener("click", () => {
          activeRequestsExpanded = !activeRequestsExpanded;
          renderRequestsPanel(true);
        });
      }

      const requestsEl = document.getElementById("requests");
      if (requestsEl) {
        requestsEl.addEventListener("click", (e) => {
          const archiveBtn = e.target.closest("[data-request-archive]");
          if (archiveBtn && !archiveBtn.disabled) {
            postRequestArchive(archiveBtn.dataset.requestArchive);
            return;
          }

          const pushBtn = e.target.closest("[data-request-push]");
          if (pushBtn && !pushBtn.disabled) {
            postRequestPush(pushBtn.dataset.requestPush);
            return;
          }

          const openPrBtn = e.target.closest("[data-request-open-pr]");
          if (openPrBtn && !openPrBtn.disabled) {
            const reqId = openPrBtn.dataset.requestOpenPr;
            const req = liveRequests.find(r => isPlainObject(r) && r.request === reqId);
            requestPrFormOpen.add(reqId);
            if (!requestPrDrafts.has(reqId)) {
              const title = req && typeof req.suggested_title === "string" ? req.suggested_title : "";
              const body = req && typeof req.suggested_body === "string" ? req.suggested_body : "";
              requestPrDrafts.set(reqId, { title, body });
            }
            renderRequestsPanel(true);
            const inp = requestsEl.querySelector('[data-request-pr-title="' + escapeAttrSelector(reqId) + '"]');
            if (inp) inp.focus();
            return;
          }

          const cancelPrBtn = e.target.closest("[data-request-pr-cancel]");
          if (cancelPrBtn && !cancelPrBtn.disabled) {
            const reqId = cancelPrBtn.dataset.requestPrCancel;
            requestPrFormOpen.delete(reqId);
            requestPrDrafts.delete(reqId);
            requestCardErrors.delete(reqId);
            renderRequestsPanel(true);
          }
        });

        requestsEl.addEventListener("input", (e) => {
          const titleInp = e.target.closest("[data-request-pr-title]");
          if (titleInp) {
            const reqId = titleInp.dataset.requestPrTitle;
            const existing = requestPrDrafts.get(reqId) || { title: "", body: "" };
            existing.title = titleInp.value;
            requestPrDrafts.set(reqId, existing);
            const form = titleInp.closest("[data-request-pr-form]");
            const submitBtn = form ? form.querySelector("[data-request-pr-submit]") : null;
            if (submitBtn) {
              submitBtn.disabled = titleInp.value.trim().length === 0 || requestPrInFlight.has(reqId);
            }
            return;
          }

          const bodyInp = e.target.closest("[data-request-pr-body]");
          if (bodyInp) {
            const reqId = bodyInp.dataset.requestPrBody;
            const existing = requestPrDrafts.get(reqId) || { title: "", body: "" };
            existing.body = bodyInp.value;
            requestPrDrafts.set(reqId, existing);
          }
        });

        requestsEl.addEventListener("submit", (e) => {
          const prForm = e.target.closest("[data-request-pr-form]");
          if (prForm) {
            e.preventDefault();
            const reqId = prForm.dataset.requestPrForm;
            const titleInp = prForm.querySelector("[data-request-pr-title]");
            const bodyInp = prForm.querySelector("[data-request-pr-body]");
            const draft = requestPrDrafts.get(reqId) || { title: "", body: "" };
            const title = titleInp ? titleInp.value : draft.title;
            const body = bodyInp ? bodyInp.value : draft.body;
            requestPrDrafts.set(reqId, { title, body });
            postRequestPullRequest(reqId, title, body);
          }
        });
      }

      bindPermissionModeEvents();
      bindIntegrationsEvents();
      bindCommandPaletteEvents();
      bindShortcutsModalEvents();
      bindNotificationEvents();
      bindWelcomeTourEvents();
    }

    async function pollEvents() {
      const pollGen = surfaceSwitchGeneration;
      if (pollingStopped || (eventsPollRunning && eventsPollGeneration === pollGen)) {
        return;
      }
      eventsPollRunning = true;
      eventsPollGeneration = pollGen;
      if (!activeSurfaceAbortController && typeof AbortController === "function") {
        activeSurfaceAbortController = new AbortController();
      }
      const abortController = activeSurfaceAbortController;
      try {
        while (!pollingStopped && pollGen === surfaceSwitchGeneration) {
          const isInitial = !initialEventsLoaded;
          const url = isInitial
            ? "/api/session/events?tail=" + encodeURIComponent(String(EVENTS_TAIL_LIMIT))
            : "/api/session/events?after=" + encodeURIComponent(String(lastSeqSeen)) + "&wait_ms=25000";
          let res;
          try {
            const fetchOpts = abortController ? { signal: abortController.signal } : undefined;
            res = await fetchWithRetry(url, fetchOpts);
          } catch (err) {
            if (pollingStopped || pollGen !== surfaceSwitchGeneration) {
              return;
            }
            appendConversationError("Failed to fetch /api/session/events: " + (err && err.message ? err.message : String(err)));
            await new Promise(resolve => setTimeout(resolve, 2000));
            continue;
          }
          if (pollGen !== surfaceSwitchGeneration || res.status === 403 || pollingStopped) {
            return;
          }
          if (!res.ok) {
            const errMsg = await parseErrorPayload(res, "/api/session/events");
            if (pollGen !== surfaceSwitchGeneration) return;
            appendConversationError(errMsg);
            await new Promise(resolve => setTimeout(resolve, 2000));
            continue;
          }
          let data;
          try {
            data = await res.json();
          } catch (err) {
            if (pollGen !== surfaceSwitchGeneration) return;
            appendConversationError("/api/session/events returned invalid JSON: " + (err && err.message ? err.message : String(err)));
            await new Promise(resolve => setTimeout(resolve, 2000));
            continue;
          }
          if (pollGen !== surfaceSwitchGeneration) {
            return;
          }
          const validationErr = validateEvents(data);
          if (validationErr) {
            appendConversationError(validationErr);
            await new Promise(resolve => setTimeout(resolve, 2000));
            continue;
          }
          if (isInitial) {
            hasMoreEarlierEvents = Boolean(data.has_more);
            if (typeof data.oldest_seq === "number" && Number.isFinite(data.oldest_seq)) {
              oldestEventSeq = data.oldest_seq;
            } else if (data.entries.length > 0 && isPlainObject(data.entries[0]) && typeof data.entries[0].seq === "number") {
              oldestEventSeq = data.entries[0].seq;
            } else {
              oldestEventSeq = null;
            }
          }
          applyLogEntries(data.entries, { isReplay: isInitial });
          if (isInitial) {
            renderLoadEarlierButton();
          }
          if (data.last_seq > lastSeqSeen) {
            lastSeqSeen = data.last_seq;
          }
          initialEventsLoaded = true;
        }
      } finally {
        if (eventsPollGeneration === pollGen) {
          eventsPollRunning = false;
          eventsPollGeneration = null;
        }
      }
    }

    async function loadInitialSession() {
      const reqGen = surfaceSwitchGeneration;
      let res;
      try {
        res = await fetchWithRetry("/api/session");
      } catch (err) {
        if (pollingStopped || reqGen !== surfaceSwitchGeneration) {
          return;
        }
        appendConversationError("Failed to fetch /api/session: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || res.status === 403 || pollingStopped) {
        return;
      }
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
      if (reqGen !== surfaceSwitchGeneration) {
        return;
      }
      const err = validateSession(data, "/api/session");
      if (err) {
        appendConversationError(err);
        return;
      }
      applySessionState(data, true);
      if (isUserLookingAtCurrentSurface() && !sessionBusy) {
        reportSessionSeen();
      }
    }

    async function loadModels() {
      const reqGen = surfaceSwitchGeneration;
      let res;
      try {
        res = await fetchWithRetry("/api/models");
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        const msg = err && err.message ? err.message : String(err);
        modelsLoadError = msg;
        modelsList = [];
        modelsUnavailable = [];
        setHeaderError("/api/models failed: " + msg);
        renderContextRing();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration || res.status === 403) {
        return;
      }
      if (!res.ok) {
        const errMsg = await parseErrorPayload(res, "/api/models");
        if (reqGen !== surfaceSwitchGeneration) return;
        modelsLoadError = errMsg;
        modelsList = [];
        modelsUnavailable = [];
        setHeaderError(errMsg);
        renderContextRing();
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        if (reqGen !== surfaceSwitchGeneration) return;
        const errMsg = "/api/models returned invalid JSON: " + (err && err.message ? err.message : String(err));
        modelsLoadError = errMsg;
        modelsList = [];
        modelsUnavailable = [];
        setHeaderError(errMsg);
        renderContextRing();
        return;
      }
      if (reqGen !== surfaceSwitchGeneration) return;
      const err = validateModels(data);
      if (err) {
        modelsLoadError = err;
        modelsList = [];
        modelsUnavailable = [];
        setHeaderError(err);
        renderContextRing();
        return;
      }
      modelsLoadError = null;
      modelsList = data.models;
      modelsUnavailable = Array.isArray(data.unavailable) ? data.unavailable : [];
      renderModelsSelect();
      renderContextRing();
    }

    function ensureBackgroundPollTimers() {
      if (runsPollTimer === null) {
        runsPollTimer = setInterval(pollRunsIfVisible, RUNS_POLL_MS);
      }
      if (requestsPollTimer === null) {
        requestsPollTimer = setInterval(pollRequestsIfVisible, RUNS_POLL_MS);
      }
      if (surfacesPollTimer === null) {
        refreshSurfacesInBackground();
        surfacesPollTimer = setInterval(refreshSurfacesInBackground, SURFACES_POLL_MS);
      }
    }

    function startPolling() {
      pollingStopped = false;
      if (runsPollTimer === null) {
        fetchRuns();
        runsPollTimer = setInterval(pollRunsIfVisible, RUNS_POLL_MS);
      }
      if (requestsPollTimer === null) {
        fetchRequests();
        requestsPollTimer = setInterval(pollRequestsIfVisible, RUNS_POLL_MS);
      }
      if (surfacesPollTimer === null) {
        refreshSurfacesInBackground();
        surfacesPollTimer = setInterval(refreshSurfacesInBackground, SURFACES_POLL_MS);
      }
      connectSessionStream();
      pollEvents();
    }

    async function init() {
      const initialSurfaceTarget = readHashParam("surface");
      const openCode = readOpenCode();
      if (openCode !== null) {
        surfaceToken = await exchangeOpenCode(openCode);
      } else {
        openCodeRefused = false;
        surfaceToken = readSurfaceToken();
      }
      if (typeof window !== "undefined") {
        window.addEventListener("hashchange", async () => {
          const nextOpen = readOpenCode();
          if (nextOpen !== null) {
            const exchanged = await exchangeOpenCode(nextOpen);
            if (exchanged) {
              surfaceToken = exchanged;
              updateMissingTokenUI();
              if (pollingStopped) {
                await loadInitialSession();
                if (!pollingStopped) {
                  loadModels();
                  loadMcpServers();
                  checkProviderHealth(false);
                  if (typeof refreshGitChangesCount === "function") {
                    refreshGitChangesCount();
                  }
                  startPolling();
                }
              } else {
                disconnectSessionStream();
                connectSessionStream();
              }
            } else {
              surfaceToken = null;
              stopAllPolling();
              updateMissingTokenUI();
            }
            return;
          }
          const next = readSurfaceToken();
          if (next) {
            openCodeRefused = false;
            surfaceToken = next;
            updateMissingTokenUI();
            if (pollingStopped) {
              startPolling();
              if (typeof refreshGitChangesCount === "function") {
                refreshGitChangesCount();
              }
            } else {
              disconnectSessionStream();
              connectSessionStream();
            }
          }
        });
      }
      bindEvents();
      updateMissingTokenUI();
      renderAll(true);
      if (openCodeRefused) {
        stopAllPolling();
        return;
      }
      await loadInitialSession();
      if (pollingStopped) {
        return;
      }
      if (initialSurfaceTarget && hostSurfaceId && initialSurfaceTarget !== hostSurfaceId) {
        ensureBackgroundPollTimers();
        switchToSurfaceInPlace(initialSurfaceTarget);
        return;
      }
      loadModels();
      loadMcpServers();
      checkProviderHealth(false);
      if (typeof refreshGitChangesCount === "function") {
        refreshGitChangesCount();
      }
      startPolling();
    }

    if (typeof document !== "undefined") {
      init();
    }
