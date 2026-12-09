    let surfaceWebEnabled = true;
    let surfaceWebBusy = false;
    let surfaceBrowserEnabled = true;
    let surfaceBrowserBusy = false;

    function syncSurfaceWebState(enabled) {
      surfaceWebEnabled = Boolean(enabled);
      if (mcpPanelOpen) {
        renderSurfaceWebCard();
      }
    }

    function syncSurfaceBrowserState(enabled) {
      surfaceBrowserEnabled = Boolean(enabled);
      if (mcpPanelOpen) {
        renderSurfaceBrowserCard();
      }
    }

    function buildSurfaceWebCard() {
      const card = document.createElement("div");
      card.className = "mcp-server-card surface-web-card";
      card.setAttribute("data-surface-web-card", "true");

      const head = document.createElement("div");
      head.className = "mcp-server-head";

      const idWrap = document.createElement("div");
      idWrap.className = "mcp-server-id";

      const nameEl = document.createElement("span");
      nameEl.className = "mcp-server-name";
      nameEl.textContent = "Web access";
      idWrap.appendChild(nameEl);

      const statusEl = document.createElement("span");
      statusEl.className = "mcp-status-pill " + (surfaceWebEnabled ? "mcp-status-connected" : "mcp-status-disabled");
      statusEl.setAttribute("data-surface-web-status", surfaceWebEnabled ? "enabled" : "disabled");
      statusEl.textContent = surfaceWebEnabled ? "Enabled" : "Disabled";
      idWrap.appendChild(statusEl);

      const toggleLabel = document.createElement("label");
      toggleLabel.className = "mcp-toggle-wrap";
      const toggleInput = document.createElement("input");
      toggleInput.type = "checkbox";
      toggleInput.className = "mcp-toggle-input";
      toggleInput.checked = Boolean(surfaceWebEnabled);
      toggleInput.disabled = surfaceWebBusy;
      toggleInput.setAttribute("data-surface-web-toggle", "true");
      toggleInput.setAttribute("aria-label", "Toggle Web access");
      if (typeof toggleInput.addEventListener === "function") {
        toggleInput.addEventListener("change", () => {
          toggleSurfaceWeb(Boolean(toggleInput.checked));
        });
      }
      const toggleText = document.createElement("span");
      toggleText.textContent = surfaceWebEnabled ? "on" : "off";
      toggleLabel.appendChild(toggleInput);
      toggleLabel.appendChild(toggleText);

      head.appendChild(idWrap);
      head.appendChild(toggleLabel);
      card.appendChild(head);

      const descEl = document.createElement("div");
      descEl.className = "mcp-server-target";
      descEl.textContent = "Built-in web_fetch & web_search for this surface";
      card.appendChild(descEl);

      return card;
    }

    function renderSurfaceWebCard() {
      const container = document.getElementById("surface-web-card");
      if (!container) return;
      container.replaceChildren(buildSurfaceWebCard());
    }

    async function toggleSurfaceWeb(enabled) {
      if (!surfaceToken) {
        setMcpError(MISSING_TOKEN_MSG);
        renderSurfaceWebCard();
        return;
      }
      setMcpError("");
      surfaceWebBusy = true;
      renderSurfaceWebCard();
      try {
        let res;
        try {
          res = await fetchWithRetry("/api/surface/web", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ enabled: Boolean(enabled) }),
          });
        } catch (err) {
          setMcpError("/api/surface/web request failed: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (!res.ok) {
          setMcpError(await parseErrorPayload(res, "/api/surface/web"));
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          setMcpError("/api/surface/web returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (isPlainObject(data) && typeof data.web_enabled === "boolean") {
          surfaceWebEnabled = data.web_enabled;
        } else {
          surfaceWebEnabled = Boolean(enabled);
        }
      } finally {
        surfaceWebBusy = false;
        renderIntegrationsPanel();
      }
    }

    function buildSurfaceBrowserCard() {
      const card = document.createElement("div");
      card.className = "mcp-server-card surface-browser-card";
      card.setAttribute("data-surface-browser-card", "true");

      const head = document.createElement("div");
      head.className = "mcp-server-head";

      const idWrap = document.createElement("div");
      idWrap.className = "mcp-server-id";

      const nameEl = document.createElement("span");
      nameEl.className = "mcp-server-name";
      nameEl.textContent = "Browser access";
      idWrap.appendChild(nameEl);

      const statusEl = document.createElement("span");
      statusEl.className = "mcp-status-pill " + (surfaceBrowserEnabled ? "mcp-status-connected" : "mcp-status-disabled");
      statusEl.setAttribute("data-surface-browser-status", surfaceBrowserEnabled ? "enabled" : "disabled");
      statusEl.textContent = surfaceBrowserEnabled ? "Enabled" : "Disabled";
      idWrap.appendChild(statusEl);

      const toggleLabel = document.createElement("label");
      toggleLabel.className = "mcp-toggle-wrap";
      const toggleInput = document.createElement("input");
      toggleInput.type = "checkbox";
      toggleInput.className = "mcp-toggle-input";
      toggleInput.checked = Boolean(surfaceBrowserEnabled);
      toggleInput.disabled = surfaceBrowserBusy;
      toggleInput.setAttribute("data-surface-browser-toggle", "true");
      toggleInput.setAttribute("aria-label", "Toggle Browser access");
      if (typeof toggleInput.addEventListener === "function") {
        toggleInput.addEventListener("change", () => {
          toggleSurfaceBrowser(Boolean(toggleInput.checked));
        });
      }
      const toggleText = document.createElement("span");
      toggleText.textContent = surfaceBrowserEnabled ? "on" : "off";
      toggleLabel.appendChild(toggleInput);
      toggleLabel.appendChild(toggleText);

      head.appendChild(idWrap);
      head.appendChild(toggleLabel);
      card.appendChild(head);

      const descEl = document.createElement("div");
      descEl.className = "mcp-server-target";
      descEl.textContent = "Built-in Chrome CDP browser tool for this surface";
      card.appendChild(descEl);

      return card;
    }

    function renderSurfaceBrowserCard() {
      const container = document.getElementById("surface-browser-card");
      if (!container) return;
      container.replaceChildren(buildSurfaceBrowserCard());
    }

    async function toggleSurfaceBrowser(enabled) {
      if (!surfaceToken) {
        setMcpError(MISSING_TOKEN_MSG);
        renderSurfaceBrowserCard();
        return;
      }
      setMcpError("");
      surfaceBrowserBusy = true;
      renderSurfaceBrowserCard();
      try {
        let res;
        try {
          res = await fetchWithRetry("/api/surface/browser", {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({ enabled: Boolean(enabled) }),
          });
        } catch (err) {
          setMcpError("/api/surface/browser request failed: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (!res.ok) {
          setMcpError(await parseErrorPayload(res, "/api/surface/browser"));
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          setMcpError("/api/surface/browser returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return;
        }
        if (isPlainObject(data) && typeof data.browser_enabled === "boolean") {
          surfaceBrowserEnabled = data.browser_enabled;
        } else {
          surfaceBrowserEnabled = Boolean(enabled);
        }
      } finally {
        surfaceBrowserBusy = false;
        renderIntegrationsPanel();
      }
    }

    function mcpStatusLabel(status) {
      switch (status) {
        case "connected":
          return "connected";
        case "needs_auth":
          return "needs auth";
        case "auth_in_progress":
          return "authorizing…";
        case "disabled":
          return "disabled";
        case "untrusted_project":
          return "untrusted";
        case "error":
          return "error";
        default:
          return String(status || "unknown");
      }
    }

    function shouldPollMcp() {
      if (pollingStopped) return false;
      if (mcpPanelOpen) return true;
      return mcpServers.some(s => isPlainObject(s) && s.status === "auth_in_progress");
    }

    function syncMcpPolling() {
      if (shouldPollMcp()) {
        if (mcpPollTimer === null) {
          mcpPollTimer = setInterval(pollMcpServersIfVisible, MCP_POLL_MS);
        }
      } else if (mcpPollTimer !== null) {
        clearInterval(mcpPollTimer);
        mcpPollTimer = null;
      }
    }

    function setMcpError(msg) {
      mcpError = msg || "";
      const errEl = document.getElementById("integrations-error");
      if (errEl) {
        errEl.textContent = mcpError;
        errEl.hidden = !mcpError;
      }
    }

    function setMcpAddError(msg) {
      const errEl = document.getElementById("mcp-add-error");
      if (errEl) {
        errEl.textContent = msg || "";
        errEl.hidden = !msg;
      }
    }

    function isSafeExternalUrl(url) {
      return typeof url === "string" && (url.startsWith("https://") || url.startsWith("http://"));
    }

    function pruneMcpPendingAuthUrls() {
      for (const name of Array.from(mcpPendingAuthUrls.keys())) {
        const srv = mcpServers.find(s => isPlainObject(s) && s.name === name);
        if (!srv || srv.status !== "auth_in_progress") {
          mcpPendingAuthUrls.delete(name);
        }
      }
    }

    function upsertMcpServer(server) {
      if (!isPlainObject(server) || typeof server.name !== "string") return;
      const idx = mcpServers.findIndex(s => isPlainObject(s) && s.name === server.name);
      if (idx === -1) {
        mcpServers.push(server);
      } else {
        mcpServers[idx] = server;
      }
      mcpServers.sort((a, b) => String(a.name).localeCompare(String(b.name)));
      pruneMcpPendingAuthUrls();
    }

    function removeMcpServerFromState(name) {
      mcpServers = mcpServers.filter(s => !isPlainObject(s) || s.name !== name);
      openMcpToolLists.delete(name);
      openMcpOAuthEditors.delete(name);
      mcpOAuthDrafts.delete(name);
      mcpBusyServers.delete(name);
      mcpPendingAuthUrls.delete(name);
    }

    function formatMcpOAuthCallbackHint(portRaw) {
      const trimmed = typeof portRaw === "string" ? portRaw.trim() : (portRaw != null ? String(portRaw).trim() : "");
      if (trimmed) {
        return "Callback URL: http://127.0.0.1:" + trimmed + "/callback";
      }
      return "Callback URL: http://127.0.0.1:<port>/callback";
    }

    function parseMcpOAuthFields(rawClientId, rawClientSecret, rawCallbackPort, rawScopes, clearClientSecret) {
      const clientId = typeof rawClientId === "string" ? rawClientId.trim() : "";
      const clientSecret = typeof rawClientSecret === "string" ? rawClientSecret.trim() : "";
      const portText = typeof rawCallbackPort === "string" ? rawCallbackPort.trim() : (rawCallbackPort != null ? String(rawCallbackPort).trim() : "");
      const scopesText = typeof rawScopes === "string" ? rawScopes.trim() : "";

      let callbackPort = null;
      if (portText) {
        const parsed = Number(portText);
        if (!Number.isInteger(parsed) || parsed < 1 || parsed > 65535) {
          return { oauth: null, error: "Callback port must be an integer between 1 and 65535." };
        }
        callbackPort = parsed;
      }

      const scopes = scopesText
        ? scopesText.split(/[\s,]+/).map(s => s.trim()).filter(Boolean)
        : [];

      const oauth = {
        client_id: clientId || null,
        callback_port: callbackPort,
        scopes: scopes.length > 0 ? scopes : null,
      };
      if (clearClientSecret) {
        oauth.clear_client_secret = true;
      } else if (clientSecret) {
        oauth.client_secret = clientSecret;
      }

      const hasAny = Boolean(clientId || clientSecret || clearClientSecret || callbackPort !== null || scopes.length > 0);
      return { oauth: hasAny ? oauth : null, payload: oauth, error: null };
    }

    function updateMcpAddOAuthHint() {
      const portEl = document.getElementById("mcp-add-oauth-callback-port");
      const hintEl = document.getElementById("mcp-add-oauth-callback-hint");
      if (hintEl) {
        hintEl.textContent = formatMcpOAuthCallbackHint(portEl ? portEl.value : "");
      }
    }

    function renderIntegrationsButton() {
      const connectedCount = mcpServers.filter(s => isPlainObject(s) && s.status === "connected").length;
      const hasError = mcpServers.some(s => isPlainObject(s) && s.enabled && s.status === "error");
      const hasAttention = mcpServers.some(
        s => isPlainObject(s) && s.enabled && (s.status === "needs_auth" || s.status === "error" || s.status === "untrusted_project")
      );
      const hasAuthorizing = mcpServers.some(s => isPlainObject(s) && s.status === "auth_in_progress");

      const btn = document.getElementById("integrations-btn");
      if (btn) {
        btn.setAttribute("aria-expanded", mcpPanelOpen ? "true" : "false");
        btn.classList.toggle("is-authorizing", hasAuthorizing);
      }
      const badge = document.getElementById("integrations-badge");
      if (badge) {
        badge.textContent = String(connectedCount);
        badge.classList.toggle("has-connected", connectedCount > 0);
      }
      const dot = document.getElementById("integrations-alert-dot");
      if (dot) {
        dot.hidden = !hasAttention;
        dot.classList.toggle("is-error", hasError);
      }
      const summary = document.getElementById("integrations-summary");
      if (summary) {
        summary.textContent = connectedCount + " connected";
      }
    }

    function buildMcpServerCard(srv) {
      const busy = mcpBusyServers.has(srv.name);
      const card = document.createElement("div");
      card.className = "mcp-server-card";
      card.setAttribute("data-mcp-server", srv.name);

      const head = document.createElement("div");
      head.className = "mcp-server-head";

      const idWrap = document.createElement("div");
      idWrap.className = "mcp-server-id";

      const nameEl = document.createElement("span");
      nameEl.className = "mcp-server-name mono";
      nameEl.textContent = srv.name;
      idWrap.appendChild(nameEl);

      const sourceEl = document.createElement("span");
      sourceEl.className = "mcp-source-badge";
      sourceEl.textContent = srv.source === "project" ? "project" : "user";
      idWrap.appendChild(sourceEl);

      const statusEl = document.createElement("span");
      statusEl.className = "mcp-status-pill mcp-status-" + srv.status;
      statusEl.textContent = mcpStatusLabel(srv.status);
      idWrap.appendChild(statusEl);

      const toggleLabel = document.createElement("label");
      toggleLabel.className = "mcp-toggle-wrap";
      const toggleInput = document.createElement("input");
      toggleInput.type = "checkbox";
      toggleInput.className = "mcp-toggle-input";
      toggleInput.checked = Boolean(srv.enabled);
      toggleInput.disabled = busy;
      toggleInput.setAttribute("data-mcp-toggle", srv.name);
      toggleInput.setAttribute("aria-label", "Enable " + srv.name);
      toggleInput.addEventListener("change", () => {
        toggleMcpServer(srv.name, Boolean(toggleInput.checked));
      });
      const toggleText = document.createElement("span");
      toggleText.textContent = srv.enabled ? "on" : "off";
      toggleLabel.appendChild(toggleInput);
      toggleLabel.appendChild(toggleText);

      head.appendChild(idWrap);
      head.appendChild(toggleLabel);
      card.appendChild(head);

      const targetEl = document.createElement("div");
      targetEl.className = "mcp-server-target mono";
      targetEl.textContent = srv.target || "";
      card.appendChild(targetEl);

      if (srv.last_error) {
        const errEl = document.createElement("div");
        errEl.className = "mcp-server-error mono";
        errEl.textContent = srv.last_error;
        card.appendChild(errEl);
      }

      const pendingAuth = srv.status === "auth_in_progress" ? mcpPendingAuthUrls.get(srv.name) : null;
      if (pendingAuth && isSafeExternalUrl(pendingAuth.url)) {
        const authFallback = document.createElement("div");
        authFallback.className = "mcp-auth-fallback";
        authFallback.setAttribute("data-mcp-auth-fallback", srv.name);
        const authMsg = document.createElement("span");
        authMsg.textContent = pendingAuth.blocked
          ? "Popup blocked. Complete sign-in here:"
          : "Waiting for browser sign-in:";
        const authLink = document.createElement("a");
        authLink.className = "mcp-auth-link";
        authLink.href = pendingAuth.url;
        authLink.setAttribute("href", pendingAuth.url);
        authLink.target = "_blank";
        authLink.rel = "noopener noreferrer";
        authLink.setAttribute("data-mcp-auth-link", srv.name);
        authLink.textContent = "Open sign-in page";
        authFallback.appendChild(authMsg);
        authFallback.appendChild(authLink);
        card.appendChild(authFallback);
      }

      const controls = document.createElement("div");
      controls.className = "mcp-server-controls";

      const approvalWrap = document.createElement("label");
      approvalWrap.className = "mcp-approval-wrap";
      const approvalText = document.createElement("span");
      approvalText.textContent = "approval";
      const approvalSelect = document.createElement("select");
      approvalSelect.className = "ctrl-select mcp-approval-select";
      approvalSelect.disabled = busy;
      approvalSelect.setAttribute("data-mcp-approval", srv.name);
      approvalSelect.setAttribute("aria-label", "Approval mode for " + srv.name);
      for (const policy of ["read_only", "auto", "ask"]) {
        const opt = document.createElement("option");
        opt.value = policy;
        opt.textContent = policy;
        opt.selected = srv.approval === policy;
        approvalSelect.appendChild(opt);
      }
      approvalSelect.value = srv.approval || "read_only";
      approvalSelect.addEventListener("change", () => {
        changeMcpApproval(srv.name, approvalSelect.value);
      });
      approvalWrap.appendChild(approvalText);
      approvalWrap.appendChild(approvalSelect);
      controls.appendChild(approvalWrap);

      const actions = document.createElement("div");
      actions.className = "mcp-server-actions";

      if (srv.status === "untrusted_project") {
        const trustBtn = document.createElement("button");
        trustBtn.type = "button";
        trustBtn.className = "btn btn-primary mcp-trust-btn";
        trustBtn.textContent = "Trust & Connect";
        trustBtn.disabled = busy;
        trustBtn.setAttribute("data-mcp-action", "trust");
        trustBtn.setAttribute("data-mcp-name", srv.name);
        trustBtn.addEventListener("click", () => {
          trustMcpServer(srv.name);
        });
        actions.appendChild(trustBtn);
      }

      if (srv.transport === "http" && srv.enabled && srv.trusted) {
        if (srv.status === "needs_auth" || srv.status === "auth_in_progress") {
          const authBtn = document.createElement("button");
          authBtn.type = "button";
          authBtn.className = "btn btn-primary mcp-connect-btn";
          authBtn.textContent = srv.status === "auth_in_progress" ? "Authorizing…" : "Connect";
          authBtn.disabled = busy || srv.status === "auth_in_progress";
          authBtn.setAttribute("data-mcp-action", "auth");
          authBtn.setAttribute("data-mcp-name", srv.name);
          authBtn.addEventListener("click", () => {
            startMcpAuth(srv.name);
          });
          actions.appendChild(authBtn);
        } else if (srv.has_oauth_tokens || srv.status === "error") {
          const reauthBtn = document.createElement("button");
          reauthBtn.type = "button";
          reauthBtn.className = "btn mcp-connect-btn";
          reauthBtn.textContent = "Re-auth";
          reauthBtn.disabled = busy;
          reauthBtn.setAttribute("data-mcp-action", "auth");
          reauthBtn.setAttribute("data-mcp-name", srv.name);
          reauthBtn.addEventListener("click", () => {
            startMcpAuth(srv.name);
          });
          actions.appendChild(reauthBtn);
        }
      }

      if (srv.enabled && srv.trusted) {
        const reconnectBtn = document.createElement("button");
        reconnectBtn.type = "button";
        reconnectBtn.className = "btn mcp-reconnect-btn";
        reconnectBtn.textContent = "Reconnect";
        reconnectBtn.disabled = busy;
        reconnectBtn.setAttribute("data-mcp-action", "reconnect");
        reconnectBtn.setAttribute("data-mcp-name", srv.name);
        reconnectBtn.addEventListener("click", () => {
          reconnectMcpServer(srv.name);
        });
        actions.appendChild(reconnectBtn);
      }

      if (srv.has_oauth_tokens) {
        const logoutBtn = document.createElement("button");
        logoutBtn.type = "button";
        logoutBtn.className = "btn mcp-logout-btn";
        logoutBtn.textContent = "Sign out";
        logoutBtn.disabled = busy;
        logoutBtn.setAttribute("data-mcp-action", "logout");
        logoutBtn.setAttribute("data-mcp-name", srv.name);
        logoutBtn.addEventListener("click", () => {
          logoutMcpServer(srv.name);
        });
        actions.appendChild(logoutBtn);
      }

      if (srv.source === "user") {
        const removeBtn = document.createElement("button");
        removeBtn.type = "button";
        removeBtn.className = "btn btn-danger mcp-remove-btn";
        removeBtn.textContent = "Remove";
        removeBtn.disabled = busy;
        removeBtn.setAttribute("data-mcp-action", "remove");
        removeBtn.setAttribute("data-mcp-name", srv.name);
        removeBtn.addEventListener("click", () => {
          removeMcpServer(srv.name);
        });
        actions.appendChild(removeBtn);
      }

      controls.appendChild(actions);
      card.appendChild(controls);

      const tools = Array.isArray(srv.tools) ? srv.tools : [];
      const isToolsOpen = openMcpToolLists.has(srv.name);
      const canConfigureOAuth = srv.transport === "http" && srv.source === "user";
      const showOAuthToggle = canConfigureOAuth && (
        srv.status === "needs_auth"
        || srv.status === "error"
        || Boolean(srv.oauth)
        || openMcpOAuthEditors.has(srv.name)
      );
      const isOAuthOpen = showOAuthToggle && openMcpOAuthEditors.has(srv.name);

      const togglesRow = document.createElement("div");
      togglesRow.className = "mcp-card-toggles";

      const toolsToggle = document.createElement("button");
      toolsToggle.type = "button";
      toolsToggle.className = "mcp-tools-toggle";
      toolsToggle.textContent = "Tools (" + tools.length + ")";
      toolsToggle.setAttribute("data-mcp-tools-toggle", srv.name);
      toolsToggle.setAttribute("aria-expanded", isToolsOpen ? "true" : "false");
      toolsToggle.addEventListener("click", () => {
        if (openMcpToolLists.has(srv.name)) {
          openMcpToolLists.delete(srv.name);
        } else {
          openMcpToolLists.add(srv.name);
        }
        renderIntegrationsList();
      });
      togglesRow.appendChild(toolsToggle);

      if (showOAuthToggle) {
        const oauthToggle = document.createElement("button");
        oauthToggle.type = "button";
        oauthToggle.className = "btn mcp-oauth-toggle";
        oauthToggle.textContent = srv.oauth && srv.oauth.client_id ? "OAuth config (configured)" : "OAuth config";
        oauthToggle.disabled = busy;
        oauthToggle.setAttribute("data-mcp-oauth-toggle", srv.name);
        oauthToggle.setAttribute("aria-expanded", isOAuthOpen ? "true" : "false");
        oauthToggle.addEventListener("click", () => {
          if (openMcpOAuthEditors.has(srv.name)) {
            openMcpOAuthEditors.delete(srv.name);
          } else {
            openMcpOAuthEditors.add(srv.name);
          }
          renderIntegrationsList();
        });
        togglesRow.appendChild(oauthToggle);
      }

      card.appendChild(togglesRow);

      if (showOAuthToggle) {
        const existingOAuth = isPlainObject(srv.oauth) ? srv.oauth : {};
        const draft = mcpOAuthDrafts.get(srv.name) || {
          clientId: typeof existingOAuth.client_id === "string" ? existingOAuth.client_id : "",
          clientSecret: "",
          clearClientSecret: false,
          callbackPort: existingOAuth.callback_port != null ? String(existingOAuth.callback_port) : "",
          scopes: Array.isArray(existingOAuth.scopes) ? existingOAuth.scopes.join(" ") : "",
        };

        const oauthForm = document.createElement("div");
        oauthForm.className = "mcp-oauth-box";
        oauthForm.hidden = !isOAuthOpen;
        oauthForm.setAttribute("data-mcp-oauth-form", srv.name);

        const oauthGrid = document.createElement("div");
        oauthGrid.className = "mcp-oauth-grid";

        const cidLabel = document.createElement("label");
        cidLabel.className = "mcp-field";
        const cidSpan = document.createElement("span");
        cidSpan.className = "mcp-field-label";
        cidSpan.textContent = "Client ID";
        const cidInput = document.createElement("input");
        cidInput.type = "text";
        cidInput.value = draft.clientId;
        cidInput.placeholder = "Pre-registered client ID or ${CLIENT_ID}";
        cidInput.disabled = busy;
        cidInput.setAttribute("data-mcp-oauth-client-id", srv.name);
        cidInput.addEventListener("input", () => {
          const cur = mcpOAuthDrafts.get(srv.name) || { ...draft };
          cur.clientId = cidInput.value;
          mcpOAuthDrafts.set(srv.name, cur);
        });
        cidLabel.appendChild(cidSpan);
        cidLabel.appendChild(cidInput);
        oauthGrid.appendChild(cidLabel);

        const secLabel = document.createElement("label");
        secLabel.className = "mcp-field";
        const secSpan = document.createElement("span");
        secSpan.className = "mcp-field-label";
        secSpan.textContent = existingOAuth.has_client_secret ? "Client Secret (saved)" : "Client Secret";
        const secInput = document.createElement("input");
        secInput.type = "password";
        secInput.value = draft.clientSecret;
        secInput.placeholder = existingOAuth.has_client_secret
          ? "Leave blank to keep saved secret"
          : "Optional secret or ${CLIENT_SECRET}";
        secInput.disabled = busy;
        secInput.setAttribute("data-mcp-oauth-client-secret", srv.name);
        secInput.addEventListener("input", () => {
          const cur = mcpOAuthDrafts.get(srv.name) || { ...draft };
          cur.clientSecret = secInput.value;
          mcpOAuthDrafts.set(srv.name, cur);
        });
        secLabel.appendChild(secSpan);
        secLabel.appendChild(secInput);
        oauthGrid.appendChild(secLabel);

        const portLabel = document.createElement("label");
        portLabel.className = "mcp-field";
        const portSpan = document.createElement("span");
        portSpan.className = "mcp-field-label";
        portSpan.textContent = "Callback Port";
        const portInput = document.createElement("input");
        portInput.type = "number";
        portInput.value = draft.callbackPort;
        portInput.placeholder = "e.g. 8765";
        portInput.disabled = busy;
        portInput.setAttribute("data-mcp-oauth-callback-port", srv.name);
        portLabel.appendChild(portSpan);
        portLabel.appendChild(portInput);
        oauthGrid.appendChild(portLabel);

        const scopesLabel = document.createElement("label");
        scopesLabel.className = "mcp-field";
        const scopesSpan = document.createElement("span");
        scopesSpan.className = "mcp-field-label";
        scopesSpan.textContent = "Scopes";
        const scopesInput = document.createElement("input");
        scopesInput.type = "text";
        scopesInput.value = draft.scopes;
        scopesInput.placeholder = "e.g. search:read channels:read";
        scopesInput.disabled = busy;
        scopesInput.setAttribute("data-mcp-oauth-scopes", srv.name);
        scopesInput.addEventListener("input", () => {
          const cur = mcpOAuthDrafts.get(srv.name) || { ...draft };
          cur.scopes = scopesInput.value;
          mcpOAuthDrafts.set(srv.name, cur);
        });
        scopesLabel.appendChild(scopesSpan);
        scopesLabel.appendChild(scopesInput);
        oauthGrid.appendChild(scopesLabel);

        oauthForm.appendChild(oauthGrid);

        const hintEl = document.createElement("div");
        hintEl.className = "mcp-oauth-hint mono";
        hintEl.setAttribute("data-mcp-oauth-hint", srv.name);
        hintEl.textContent = formatMcpOAuthCallbackHint(draft.callbackPort);
        portInput.addEventListener("input", () => {
          const cur = mcpOAuthDrafts.get(srv.name) || { ...draft };
          cur.callbackPort = portInput.value;
          mcpOAuthDrafts.set(srv.name, cur);
          hintEl.textContent = formatMcpOAuthCallbackHint(portInput.value);
        });
        oauthForm.appendChild(hintEl);

        let clearSecretInput = null;
        if (existingOAuth.has_client_secret) {
          const clearWrap = document.createElement("label");
          clearWrap.className = "mcp-oauth-clear-wrap";
          clearSecretInput = document.createElement("input");
          clearSecretInput.type = "checkbox";
          clearSecretInput.checked = Boolean(draft.clearClientSecret);
          clearSecretInput.disabled = busy;
          clearSecretInput.setAttribute("data-mcp-oauth-clear-secret", srv.name);
          clearSecretInput.addEventListener("change", () => {
            const cur = mcpOAuthDrafts.get(srv.name) || { ...draft };
            cur.clearClientSecret = Boolean(clearSecretInput.checked);
            mcpOAuthDrafts.set(srv.name, cur);
          });
          const clearText = document.createElement("span");
          clearText.textContent = "Clear saved client secret";
          clearWrap.appendChild(clearSecretInput);
          clearWrap.appendChild(clearText);
          oauthForm.appendChild(clearWrap);
        }

        const oauthActions = document.createElement("div");
        oauthActions.className = "mcp-oauth-actions";
        const saveOAuthBtn = document.createElement("button");
        saveOAuthBtn.type = "button";
        saveOAuthBtn.className = "btn btn-primary mcp-save-oauth-btn";
        saveOAuthBtn.textContent = "Save OAuth config";
        saveOAuthBtn.disabled = busy;
        saveOAuthBtn.setAttribute("data-mcp-action", "save-oauth");
        saveOAuthBtn.setAttribute("data-mcp-name", srv.name);
        saveOAuthBtn.addEventListener("click", () => {
          saveMcpOAuthConfig(srv.name, {
            clientId: cidInput.value,
            clientSecret: secInput.value,
            callbackPort: portInput.value,
            scopes: scopesInput.value,
            clearClientSecret: clearSecretInput ? Boolean(clearSecretInput.checked) : false,
          });
        });
        oauthActions.appendChild(saveOAuthBtn);
        oauthForm.appendChild(oauthActions);

        card.appendChild(oauthForm);
      }

      const toolsList = document.createElement("div");
      toolsList.className = "mcp-tools-list";
      toolsList.hidden = !isToolsOpen;
      if (tools.length === 0) {
        const emptyTools = document.createElement("div");
        emptyTools.className = "mcp-tool-desc";
        emptyTools.textContent = "No tools discovered.";
        toolsList.appendChild(emptyTools);
      } else {
        for (const tool of tools) {
          const row = document.createElement("div");
          row.className = "mcp-tool-row";

          const rowHead = document.createElement("div");
          rowHead.className = "mcp-tool-head";

          const tName = document.createElement("span");
          tName.className = "mcp-tool-name mono";
          tName.textContent = tool.name || "";
          rowHead.appendChild(tName);

          const tBadge = document.createElement("span");
          const isReadOnly = Boolean(tool.read_only);
          tBadge.className = "mcp-tool-badge " + (isReadOnly ? "mcp-tool-readonly" : "mcp-tool-approval");
          tBadge.textContent = isReadOnly ? "read-only" : "approval required";
          rowHead.appendChild(tBadge);

          row.appendChild(rowHead);

          if (tool.description) {
            const tDesc = document.createElement("div");
            tDesc.className = "mcp-tool-desc";
            tDesc.textContent = tool.description;
            row.appendChild(tDesc);
          }
          toolsList.appendChild(row);
        }
      }
      card.appendChild(toolsList);

      return card;
    }

    function computeMcpListRenderKey() {
      return JSON.stringify({
        servers: Array.isArray(mcpServers) ? mcpServers : [],
        busy: Array.from(mcpBusyServers).sort(),
        openTools: Array.from(openMcpToolLists).sort(),
        openOAuth: Array.from(openMcpOAuthEditors).sort(),
        authUrls: Array.from(mcpPendingAuthUrls.entries()).sort((a, b) => a[0].localeCompare(b[0])),
      });
    }

    function renderIntegrationsList() {
      const listEl = document.getElementById("integrations-list");
      if (!listEl) return;
      const renderKey = computeMcpListRenderKey();
      if (renderKey === lastRenderedMcpListKey && listEl.children.length > 0) {
        return;
      }
      lastRenderedMcpListKey = renderKey;
      if (!Array.isArray(mcpServers) || mcpServers.length === 0) {
        const empty = document.createElement("div");
        empty.className = "integrations-empty";
        empty.textContent = "No MCP integrations configured yet. Use a preset above or add a custom server.";
        listEl.replaceChildren(empty);
        return;
      }
      const cards = mcpServers.map(srv => buildMcpServerCard(srv));
      listEl.replaceChildren(...cards);
    }

    function renderIntegrationsPanel() {
      const panel = document.getElementById("integrations-panel");
      const backdrop = document.getElementById("integrations-backdrop");
      if (panel) panel.hidden = !mcpPanelOpen;
      if (backdrop) backdrop.hidden = !mcpPanelOpen;
      renderIntegrationsButton();
      if (mcpPanelOpen) {
        renderSurfaceWebCard();
        renderSurfaceBrowserCard();
        renderIntegrationsList();
      }
      const errEl = document.getElementById("integrations-error");
      if (errEl) {
        errEl.textContent = mcpError;
        errEl.hidden = !mcpError;
      }
    }

    async function openMcpPanel() {
      mcpPanelOpen = true;
      setMcpError("");
      renderIntegrationsPanel();
      syncMcpPolling();
      await fetchMcpServers();
    }

    function closeMcpPanel() {
      mcpPanelOpen = false;
      renderIntegrationsPanel();
      syncMcpPolling();
    }

    async function fetchMcpServers() {
      const reqGen = surfaceSwitchGeneration;
      if ((mcpFetchInFlight && mcpFetchGeneration === reqGen) || pollingStopped || typeof fetch !== "function") return;
      mcpFetchInFlight = true;
      mcpFetchGeneration = reqGen;
      try {
        let res;
        try {
          res = await authFetch("/api/mcp/servers");
        } catch (err) {
          if (reqGen === surfaceSwitchGeneration && mcpPanelOpen) {
            setMcpError("Failed to load integrations: " + (err && err.message ? err.message : String(err)));
          }
          return;
        }
        if (reqGen !== surfaceSwitchGeneration || pollingStopped) return;
        if (res.status === 403) {
          stopAllPolling();
          clearSurfaceToken();
          return;
        }
        if (!res.ok) {
          if (mcpPanelOpen) {
            const errMsg = await parseErrorPayload(res, "/api/mcp/servers");
            if (reqGen === surfaceSwitchGeneration) {
              setMcpError(errMsg);
            }
          }
          return;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          if (reqGen === surfaceSwitchGeneration && mcpPanelOpen) {
            setMcpError("/api/mcp/servers returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          }
          return;
        }
        if (reqGen !== surfaceSwitchGeneration) return;
        if (!isPlainObject(data) || !Array.isArray(data.servers)) {
          if (mcpPanelOpen) {
            setMcpError("/api/mcp/servers returned invalid payload");
          }
          return;
        }
        mcpServers = data.servers;
        if (typeof data.web_enabled === "boolean") {
          surfaceWebEnabled = data.web_enabled;
        }
        if (typeof data.browser_enabled === "boolean") {
          surfaceBrowserEnabled = data.browser_enabled;
        }
        pruneMcpPendingAuthUrls();
        setMcpError("");
        renderIntegrationsPanel();
        syncMcpPolling();
      } finally {
        if (mcpFetchGeneration === reqGen) {
          mcpFetchInFlight = false;
          mcpFetchGeneration = null;
        }
      }
    }

    async function loadMcpServers() {
      await fetchMcpServers();
    }

    async function postMcpAction(name, route, body) {
      if (!surfaceToken) {
        setMcpError(MISSING_TOKEN_MSG);
        return null;
      }
      setMcpError("");
      if (name) mcpBusyServers.add(name);
      renderIntegrationsPanel();
      try {
        let res;
        try {
          res = await fetchWithRetry(route, {
            method: "POST",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify(body || {}),
          });
        } catch (err) {
          setMcpError(route + " request failed: " + (err && err.message ? err.message : String(err)));
          return null;
        }
        if (!res.ok) {
          setMcpError(await parseErrorPayload(res, route));
          return null;
        }
        let data;
        try {
          data = await res.json();
        } catch (err) {
          setMcpError(route + " returned invalid JSON: " + (err && err.message ? err.message : String(err)));
          return null;
        }
        if (isPlainObject(data) && isPlainObject(data.server)) {
          upsertMcpServer(data.server);
        }
        return data;
      } finally {
        if (name) mcpBusyServers.delete(name);
        renderIntegrationsPanel();
        syncMcpPolling();
      }
    }

    async function toggleMcpServer(name, enabled) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/toggle";
      await postMcpAction(name, route, { enabled: Boolean(enabled) });
    }

    async function changeMcpApproval(name, approval) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/approval";
      await postMcpAction(name, route, { approval });
    }

    async function saveMcpOAuthConfig(name, fields) {
      const parsed = parseMcpOAuthFields(
        fields && fields.clientId,
        fields && fields.clientSecret,
        fields && fields.callbackPort,
        fields && fields.scopes,
        Boolean(fields && fields.clearClientSecret)
      );
      if (parsed.error) {
        setMcpError(parsed.error);
        renderIntegrationsPanel();
        return null;
      }
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/oauth";
      const data = await postMcpAction(name, route, parsed.payload);
      if (data && isPlainObject(data.server)) {
        mcpOAuthDrafts.delete(name);
        lastRenderedMcpListKey = null;
        renderIntegrationsPanel();
      }
      return data;
    }

    async function trustMcpServer(name) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/trust";
      await postMcpAction(name, route, {});
    }

    async function reconnectMcpServer(name) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/reconnect";
      await postMcpAction(name, route, {});
    }

    async function startMcpAuth(name) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/auth";
      const data = await postMcpAction(name, route, {});
      if (isPlainObject(data) && isSafeExternalUrl(data.authorize_url)) {
        let popup = null;
        if (typeof window !== "undefined" && typeof window.open === "function") {
          popup = window.open(data.authorize_url, "_blank", "noopener,noreferrer");
        }
        mcpPendingAuthUrls.set(name, {
          url: data.authorize_url,
          blocked: !popup,
        });
        renderIntegrationsPanel();
      }
      return data;
    }

    async function logoutMcpServer(name) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/logout";
      await postMcpAction(name, route, {});
    }

    async function removeMcpServer(name) {
      const route = "/api/mcp/servers/" + encodeURIComponent(name) + "/remove";
      const data = await postMcpAction(name, route, {});
      if (data) {
        removeMcpServerFromState(name);
        renderIntegrationsPanel();
        syncMcpPolling();
      }
    }

    async function quickAddMcpPreset(presetKey) {
      const preset = MCP_PRESETS[presetKey];
      if (!preset) return;
      if (!surfaceToken) {
        setMcpError(MISSING_TOKEN_MSG);
        return;
      }
      setMcpError("");
      let server = mcpServers.find(s => isPlainObject(s) && s.name === preset.name);
      if (!server) {
        const added = await postMcpAction(preset.name, "/api/mcp/servers", {
          name: preset.name,
          url: preset.url,
          approval: "read_only",
        });
        if (!added || !isPlainObject(added.server)) {
          return;
        }
        server = added.server;
      } else if (!server.enabled) {
        const toggled = await postMcpAction(
          preset.name,
          "/api/mcp/servers/" + encodeURIComponent(preset.name) + "/toggle",
          { enabled: true }
        );
        if (!toggled || !isPlainObject(toggled.server)) {
          return;
        }
        server = toggled.server;
      }
      if (server.status !== "connected" && server.status !== "auth_in_progress") {
        await startMcpAuth(preset.name);
      }
    }

    function parseHeaderLines(raw) {
      const headers = {};
      if (typeof raw !== "string" || raw.trim() === "") {
        return { headers, error: null };
      }
      const lines = raw.split(/\r\n|\r|\n/);
      for (const rawLine of lines) {
        const line = rawLine.trim();
        if (!line) continue;
        const colon = line.indexOf(":");
        if (colon <= 0) {
          return { headers: null, error: "Each header must use 'Key: Value' format." };
        }
        const key = line.slice(0, colon).trim();
        const value = line.slice(colon + 1).trim();
        if (!key) {
          return { headers: null, error: "Header name cannot be empty." };
        }
        headers[key] = value;
      }
      return { headers, error: null };
    }

    function parseArgsString(raw) {
      if (typeof raw !== "string" || raw.trim() === "") return [];
      const args = [];
      let current = "";
      let quote = null;
      for (let i = 0; i < raw.length; i += 1) {
        const ch = raw[i];
        if (quote) {
          if (ch === quote) {
            quote = null;
          } else {
            current += ch;
          }
        } else if (ch === "\"" || ch === "'") {
          quote = ch;
        } else if (/\s/.test(ch)) {
          if (current.length > 0) {
            args.push(current);
            current = "";
          }
        } else {
          current += ch;
        }
      }
      if (current.length > 0) {
        args.push(current);
      }
      return args;
    }

    function updateMcpAddTransportFields() {
      const transportEl = document.getElementById("mcp-add-transport");
      const httpEl = document.getElementById("mcp-add-http-fields");
      const stdioEl = document.getElementById("mcp-add-stdio-fields");
      if (!transportEl) return;
      const isStdio = transportEl.value === "stdio";
      if (httpEl) httpEl.hidden = isStdio;
      if (stdioEl) stdioEl.hidden = !isStdio;
    }

    async function submitAddMcpForm() {
      setMcpAddError("");
      if (!surfaceToken) {
        setMcpAddError(MISSING_TOKEN_MSG);
        return;
      }
      const nameEl = document.getElementById("mcp-add-name");
      const transportEl = document.getElementById("mcp-add-transport");
      const approvalEl = document.getElementById("mcp-add-approval");
      const urlEl = document.getElementById("mcp-add-url");
      const headersEl = document.getElementById("mcp-add-headers");
      const oauthClientIdEl = document.getElementById("mcp-add-oauth-client-id");
      const oauthClientSecretEl = document.getElementById("mcp-add-oauth-client-secret");
      const oauthCallbackPortEl = document.getElementById("mcp-add-oauth-callback-port");
      const oauthScopesEl = document.getElementById("mcp-add-oauth-scopes");
      const commandEl = document.getElementById("mcp-add-command");
      const argsEl = document.getElementById("mcp-add-args");

      const name = nameEl ? nameEl.value.trim() : "";
      if (!name) {
        setMcpAddError("Server name is required.");
        return;
      }
      const transport = transportEl ? transportEl.value : "http";
      const approval = approvalEl ? approvalEl.value : "read_only";
      const payload = { name, approval };

      if (transport === "stdio") {
        const command = commandEl ? commandEl.value.trim() : "";
        if (!command) {
          setMcpAddError("Command is required for local stdio servers.");
          return;
        }
        payload.command = command;
        payload.args = parseArgsString(argsEl ? argsEl.value : "");
      } else {
        const url = urlEl ? urlEl.value.trim() : "";
        if (!url) {
          setMcpAddError("URL is required for remote HTTP servers.");
          return;
        }
        const parsed = parseHeaderLines(headersEl ? headersEl.value : "");
        if (parsed.error) {
          setMcpAddError(parsed.error);
          return;
        }
        const parsedOAuth = parseMcpOAuthFields(
          oauthClientIdEl ? oauthClientIdEl.value : "",
          oauthClientSecretEl ? oauthClientSecretEl.value : "",
          oauthCallbackPortEl ? oauthCallbackPortEl.value : "",
          oauthScopesEl ? oauthScopesEl.value : "",
          false
        );
        if (parsedOAuth.error) {
          setMcpAddError(parsedOAuth.error);
          return;
        }
        payload.url = url;
        if (Object.keys(parsed.headers).length > 0) {
          payload.headers = parsed.headers;
        }
        if (parsedOAuth.oauth) {
          payload.oauth = parsedOAuth.oauth;
        }
      }

      let res;
      try {
        res = await fetchWithRetry("/api/mcp/servers", {
          method: "POST",
          headers: { "Content-Type": "application/json" },
          body: JSON.stringify(payload),
        });
      } catch (err) {
        setMcpAddError("Failed to add integration: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (!res.ok) {
        setMcpAddError(await parseErrorPayload(res, "/api/mcp/servers"));
        return;
      }
      let data;
      try {
        data = await res.json();
      } catch (err) {
        setMcpAddError("/api/mcp/servers returned invalid JSON: " + (err && err.message ? err.message : String(err)));
        return;
      }
      if (isPlainObject(data) && isPlainObject(data.server)) {
        upsertMcpServer(data.server);
      }
      if (nameEl) nameEl.value = "";
      if (urlEl) urlEl.value = "";
      if (headersEl) headersEl.value = "";
      if (oauthClientIdEl) oauthClientIdEl.value = "";
      if (oauthClientSecretEl) oauthClientSecretEl.value = "";
      if (oauthCallbackPortEl) oauthCallbackPortEl.value = "";
      if (oauthScopesEl) oauthScopesEl.value = "";
      updateMcpAddOAuthHint();
      if (commandEl) commandEl.value = "";
      if (argsEl) argsEl.value = "";
      renderIntegrationsPanel();
      syncMcpPolling();
    }

    function bindIntegrationsEvents() {
      const openBtn = document.getElementById("integrations-btn");
      if (openBtn) {
        openBtn.addEventListener("click", () => {
          if (mcpPanelOpen) {
            closeMcpPanel();
          } else {
            openMcpPanel();
          }
        });
      }
      const closeBtn = document.getElementById("integrations-close");
      if (closeBtn) {
        closeBtn.addEventListener("click", () => {
          closeMcpPanel();
        });
      }
      const backdrop = document.getElementById("integrations-backdrop");
      if (backdrop) {
        backdrop.addEventListener("click", () => {
          closeMcpPanel();
        });
      }
      const refreshBtn = document.getElementById("integrations-refresh");
      if (refreshBtn) {
        refreshBtn.addEventListener("click", () => {
          fetchMcpServers();
        });
      }
      for (const presetKey of Object.keys(MCP_PRESETS)) {
        const presetBtn = document.getElementById("mcp-preset-" + presetKey);
        if (presetBtn) {
          presetBtn.addEventListener("click", () => {
            quickAddMcpPreset(presetKey);
          });
        }
      }
      const transportEl = document.getElementById("mcp-add-transport");
      if (transportEl) {
        transportEl.addEventListener("change", () => {
          updateMcpAddTransportFields();
        });
        updateMcpAddTransportFields();
      }
      const addOAuthPortEl = document.getElementById("mcp-add-oauth-callback-port");
      if (addOAuthPortEl) {
        addOAuthPortEl.addEventListener("input", () => {
          updateMcpAddOAuthHint();
        });
        updateMcpAddOAuthHint();
      }
      const addForm = document.getElementById("mcp-add-form");
      if (addForm) {
        addForm.addEventListener("submit", (e) => {
          e.preventDefault();
          submitAddMcpForm();
        });
      }
    }
