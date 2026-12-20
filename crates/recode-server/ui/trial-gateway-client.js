"use strict";
// Client bridge for the Hosted "First 3 Builds Free" + Stripe $20/mo Pro & $39/seat Business
// Gateway (`cloud/trial-gateway/worker.js`). Connects as an OpenAI-compatible `/v1` endpoint,
// claims paid Stripe Checkout sessions (`?rc_session_id=cs_...`), and surfaces remaining free
// builds or Pro status without touching user-owned BYO API keys. Pure DOM construction only.
(() => {
  const GW_URL_KEY = "recode.trial_gateway_url";
  const GW_DEV_KEY = "recode.trial_device_id";
  const GW_LIC_KEY = "recode.trial_license_token";
  // Set to your deployed Cloudflare Worker URL (e.g. "https://cloud.recodeing.com") so brand-new
  // visitors get 3 free builds + 1-click site hosting automatically with zero setup prompt.
  const DEFAULT_GATEWAY_URL = "https://recodeing-trial-gateway.rebaserh-web.workers.dev";

  const sessionToken = () => {
    try { return sessionStorage.getItem("recode-session-token") || ""; } catch { return ""; }
  };

  async function localApi(method, path, body) {
    const headers = {};
    const tok = sessionToken();
    if (tok) headers.Authorization = `Bearer ${tok}`;
    if (body !== undefined) headers["Content-Type"] = "application/json";
    const res = await fetch(path, {
      method,
      credentials: "same-origin",
      headers,
      body: body !== undefined ? JSON.stringify(body) : undefined,
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) throw new Error(data.message || data.error || `HTTP ${res.status}`);
    return data;
  }

  function make(tag, cls, text) {
    const el = document.createElement(tag);
    if (cls) el.className = cls;
    if (text !== undefined && text !== null) el.textContent = String(text);
    return el;
  }

  function icoBtn(iconName, label, cls, onClick, title) {
    const b = make("button", cls || "button secondary btn-xs", label);
    b.type = "button";
    if (title) b.title = title;
    if (typeof globalThis.rcSetIconText === "function") {
      globalThis.rcSetIconText(b, iconName, label, 13);
    }
    if (onClick) b.addEventListener("click", () => onClick(b));
    return b;
  }

  function deviceId() {
    try {
      let id = localStorage.getItem(GW_DEV_KEY);
      if (!id) {
        const bytes = new Uint8Array(12);
        globalThis.crypto?.getRandomValues?.(bytes);
        id = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
        localStorage.setItem(GW_DEV_KEY, id);
      }
      return id;
    } catch {
      return "anon";
    }
  }

  function normalizeGatewayUrl(raw) {
    const s = String(raw || "").trim().replace(/\/+$/, "").replace(/\/v1$/, "");
    if (!s || (!s.startsWith("https://") && !s.startsWith("http://127.0.0.1") && !s.startsWith("http://localhost"))) {
      return "";
    }
    return s;
  }

  function getGatewayUrl() {
    try {
      const params = new URLSearchParams(globalThis.location?.search || "");
      const fromQuery = normalizeGatewayUrl(params.get("gateway"));
      if (fromQuery) {
        localStorage.setItem(GW_URL_KEY, fromQuery);
        return fromQuery;
      }
      if (globalThis.__RECODE_TRIAL_GATEWAY__) {
        return normalizeGatewayUrl(globalThis.__RECODE_TRIAL_GATEWAY__);
      }
      return normalizeGatewayUrl(localStorage.getItem(GW_URL_KEY)) || normalizeGatewayUrl(DEFAULT_GATEWAY_URL);
    } catch {
      return "";
    }
  }

  function getSavedLicense() {
    try { return localStorage.getItem(GW_LIC_KEY) || ""; } catch { return ""; }
  }

  function getAuthHeaders() {
    const headers = { "X-Recode-Device": deviceId() };
    const lic = getSavedLicense();
    if (lic) headers.Authorization = `Bearer ${lic}`;
    return headers;
  }

  async function gatewayFetch(gwUrl, path, opts = {}) {
    const cleanGw = normalizeGatewayUrl(gwUrl || getGatewayUrl());
    if (!cleanGw) throw new Error("Missing Cloud Gateway URL");
    const method = (opts.method || "GET").toUpperCase();
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) {
      const headers = { ...getAuthHeaders() };
      if (opts.payload !== undefined) headers["Content-Type"] = "application/json";
      const res = await fetch(`${cleanGw}${path}`, {
        method,
        headers,
        body: opts.payload !== undefined ? JSON.stringify(opts.payload) : undefined,
      });
      const data = await res.json().catch(() => ({}));
      if (!res.ok) throw new Error(data?.error?.message || data?.error || `Gateway HTTP ${res.status}`);
      return data;
    }
    return localApi("POST", "/api/cloud-gateway/request", {
      gateway_url: cleanGw,
      path,
      method,
      device_id: deviceId(),
      license_token: getSavedLicense(),
      payload: opts.payload,
    });
  }

  async function openBillingPortal(gwUrl, btn) {
    const targetGw = normalizeGatewayUrl(gwUrl || getGatewayUrl());
    if (!targetGw) return;
    if (btn) btn.disabled = true;
    try {
      const data = await gatewayFetch(targetGw, "/api/billing/portal", {
        method: "POST",
        payload: { return_url: globalThis.location?.href?.split("#")[0] || "" },
      });
      if (!data.portal_url) {
        throw new Error(data.error || "Could not open Stripe Billing Portal");
      }
      globalThis.location.assign(data.portal_url);
    } catch (e) {
      globalThis.alert?.(e.message);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  let cachedTrialStatus = null;
  let cachedTrialAt = 0;

  async function fetchGatewayStatus(gwUrl, useCache = false) {
    if (useCache && cachedTrialStatus && Date.now() - cachedTrialAt < 25000) {
      return cachedTrialStatus;
    }
    const st = await gatewayFetch(gwUrl, "/api/trial/status");
    cachedTrialStatus = st;
    cachedTrialAt = Date.now();
    return st;
  }

  async function chatCompletion(messages) {
    const gwUrl = getGatewayUrl();
    if (!gwUrl) return null;
    const st = await fetchGatewayStatus(gwUrl, true).catch(() => null);
    if (!st || st.ai_ready === false) return null;
    const paid = st.tier === "pro" || st.tier === "team";
    if (!paid && !(Number(st.free_remaining) > 0)) return null;
    const model = paid
      ? (st.pro_model || "anthropic/claude-sonnet-4.5")
      : (st.free_model || "google/gemini-2.5-flash");
    const data = await gatewayFetch(gwUrl, "/v1/chat/completions", {
      method: "POST",
      payload: {
        model,
        messages,
        temperature: 0.25,
        max_tokens: 1400,
      },
    });
    cachedTrialAt = 0;
    const text = String(data?.choices?.[0]?.message?.content || "");
    return { text, model };
  }

  async function activateGatewayInStudio(gwUrl, licenseTok = "", modelHint = "") {
    const v1 = `${gwUrl}/v1`;
    if (!globalThis.RecodeBrowserOS?.isStandalone?.()) {
      await localApi("POST", "/api/providers/connect", {
        provider: "local",
        base_url: v1,
        token: licenseTok || `trial-${deviceId()}`,
      });
      await localApi("POST", "/api/providers/custom-models", {
        action: "add",
        provider: "local",
        model: modelHint || (licenseTok ? "anthropic/claude-sonnet-4.5" : "google/gemini-2.5-flash"),
        label: licenseTok ? "Recodeing Pro Cloud" : "Instant Free Trial (3 builds)",
      }).catch(() => {});
      globalThis.RecodeRebotHome?.refresh?.();
    }
  }

  async function maybeAutoActivateNativeHarness() {
    if (globalThis.RecodeBrowserOS?.isStandalone?.()) return;
    const gwUrl = getGatewayUrl();
    if (!gwUrl) return;
    try {
      const prov = await localApi("GET", "/api/providers");
      if (Array.isArray(prov?.available_models) && prov.available_models.length > 0) return;
      const st = await fetchGatewayStatus(gwUrl, true);
      if (!st || st.ai_ready === false) return;
      const paid = st.tier === "pro" || st.tier === "team";
      if (!paid && !(Number(st.free_remaining) > 0)) return;
      await activateGatewayInStudio(
        gwUrl,
        getSavedLicense(),
        paid ? (st.pro_model || "") : (st.free_model || ""),
      );
    } catch {}
  }

  async function maybeClaimCheckoutReturn() {
    const gwUrl = getGatewayUrl();
    if (!gwUrl) return;
    try {
      const url = new URL(globalThis.location.href);
      const sessionId = url.searchParams.get("rc_session_id");
      if (!sessionId) return;
      const data = await gatewayFetch(
        gwUrl,
        `/api/billing/claim?session_id=${encodeURIComponent(sessionId)}`,
      ).catch(() => null);
      if (data && data.token) {
        localStorage.setItem(GW_LIC_KEY, data.token);
        await activateGatewayInStudio(gwUrl, data.token);
      }
      url.searchParams.delete("rc_session_id");
      globalThis.history?.replaceState?.({}, "", url.toString());
    } catch {}
  }

  async function startStripeUpgrade(gwUrl, plan = "pro", btn) {
    if (btn) btn.disabled = true;
    try {
      const data = await gatewayFetch(gwUrl, "/api/billing/checkout", {
        method: "POST",
        payload: {
          plan,
          return_url: globalThis.location?.href?.split("#")[0] || "",
        },
      });
      if (!data.checkout_url) throw new Error(data.error || "Could not start checkout");
      globalThis.location.assign(data.checkout_url);
    } catch (e) {
      globalThis.alert?.(e.message);
    } finally {
      if (btn) btn.disabled = false;
    }
  }

  function buildGatewayAccountRow() {
    const row = make("details", "mp-row acct");
    row.name = "models-acc";
    row.dataset.provider = "hosted-cloud";
    row.dataset.rcTrialStrip = "1";

    const summary = make("summary");
    const mark = make("span", "acct-mark", "Hc");
    const title = make("span", "acct-title");
    const nameEl = make("span", "mp-row-name", "Hosted Cloud");
    const subEl = make("span", "acct-sub", "Starter builds, Pro & Team gateway");
    title.append(nameEl, subEl);
    const stateEl = make("span", "acct-state is-off", "Ready");
    summary.append(mark, title, stateEl);

    const body = make("div", "mp-row-body");
    const actions = make("div", "mp-actions");
    body.append(actions);
    row.append(summary, body);

    const refreshRow = async (preferCache = true) => {
      actions.replaceChildren();
      const gwUrl = getGatewayUrl();
      if (!gwUrl) {
        subEl.textContent = "Connect a hosted or team gateway URL";
        stateEl.className = "acct-state is-off";
        stateEl.textContent = "Connect";
        actions.append(
          icoBtn("cloud", "Connect Cloud Gateway...", "mp-btn", async () => {
            const entered = globalThis.prompt?.(
              "Enter your Recodeing Cloud / Team Gateway URL (https://...):",
              "https://",
            );
            const clean = normalizeGatewayUrl(entered);
            if (!clean) return;
            try { localStorage.setItem(GW_URL_KEY, clean); } catch {}
            await activateGatewayInStudio(clean, getSavedLicense()).catch(() => {});
            await refreshRow(false);
          }),
        );
        return;
      }

      try {
        const st = await fetchGatewayStatus(gwUrl, preferCache);
        if (st.tier === "pro" || st.tier === "team") {
          row.classList.add("is-on");
          subEl.textContent = st.tier === "team" ? "Team Plan active" : "Pro Plan active";
          stateEl.className = "acct-state is-on";
          stateEl.textContent = "Connected";
          if (st.ai_ready !== false) {
            actions.append(
              icoBtn("check", "Use Hosted Pro", "mp-btn is-primary", async () => {
                await activateGatewayInStudio(gwUrl, getSavedLicense(), st.pro_model || "");
              }),
            );
          }
          actions.append(
            icoBtn("list", "Billing & Invoices", "mp-btn", (b) => {
              void openBillingPortal(gwUrl, b);
            }, "Manage subscription, payment method, seats, and tax invoices in Stripe"),
          );
        } else if (st.ai_ready === false) {
          subEl.textContent = "Cloud publishing active (1 free site)";
          stateEl.className = "acct-state is-on";
          stateEl.textContent = "Ready";
        } else {
          subEl.textContent = `${st.free_remaining} of ${st.free_limit} free builds remaining`;
          stateEl.className = st.free_remaining > 0 ? "acct-state is-on" : "acct-state is-off";
          stateEl.textContent = st.free_remaining > 0 ? `${st.free_remaining} free` : "Upgrade";
          if (st.free_remaining > 0) {
            actions.append(
              icoBtn("bolt", "Use Free Builds", "mp-btn is-primary", async (b) => {
                b.disabled = true;
                try { await activateGatewayInStudio(gwUrl, "", st.free_model || ""); } finally { b.disabled = false; }
              }),
            );
          }
          if (st.upgrade_available) {
            actions.append(
              icoBtn("ship", "Upgrade Pro ($20/mo)", "mp-btn", (b) => {
                void startStripeUpgrade(gwUrl, "pro", b);
              }),
              icoBtn("layers", "Team ($39/seat)", "mp-btn", (b) => {
                void startStripeUpgrade(gwUrl, "team", b);
              }),
            );
          }
        }
      } catch {
        subEl.textContent = "Gateway unreachable";
        stateEl.className = "acct-state is-off";
        stateEl.textContent = "Offline";
      }
    };

    void refreshRow(true);
    return row;
  }

  function injectGatewayStrips() {
    const list = document.getElementById("providers-list");
    if (list && !list.querySelector("[data-rc-trial-strip]")) {
      list.append(buildGatewayAccountRow());
    }
  }

  function boot() {
    void maybeClaimCheckoutReturn();
    void maybeAutoActivateNativeHarness();
    injectGatewayStrips();
    const list = document.getElementById("providers-list");
    if (list && typeof MutationObserver !== "undefined") {
      const obs = new MutationObserver(() => injectGatewayStrips());
      obs.observe(list, { childList: true });
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", boot, { once: true });
  } else {
    boot();
  }

  globalThis.RecodeTrialGateway = {
    normalizeGatewayUrl,
    getGatewayUrl,
    getAuthHeaders,
    gatewayFetch,
    fetchGatewayStatus,
    chatCompletion,
    openBillingPortal,
  };
})();
