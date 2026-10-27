// Browser/Node client. Commands require a control-enabled host and explicit caller intent.
export class ImOrbClient {
  constructor(baseUrl, token) {
    this.baseUrl = baseUrl.replace(/\/$/, "");
    this.token = token;
  }

  async get(path, signal) {
    const response = await fetch(`${this.baseUrl}/api/v1/${path}`, {
      headers: { Authorization: `Bearer ${this.token}` },
      cache: "no-store",
      redirect: "error",
      signal,
    });
    if (!response.ok) {
      const error = new Error(response.status === 401 ? "Access token expired or invalid. Reconnect with the current host token." : `Journal request failed (${response.status}). No actions taken.`);
      error.status = response.status;
      throw error;
    }
    return response.json();
  }

  runs({ limit = 200, signal } = {}) {
    return this.get(`runs?limit=${limit}`, signal);
  }

  run(id, { signal } = {}) {
    return this.get(`runs/${encodeURIComponent(id)}`, signal);
  }

  goals({ signal } = {}) { return this.get("goals", signal); }

  goal(id, { signal } = {}) { return this.get(`goals/${encodeURIComponent(id)}`, signal); }

  events(id, { after = 0, limit = 100, signal } = {}) {
    return this.get(`runs/${encodeURIComponent(id)}/events?after=${after}&limit=${limit}`, signal);
  }

  evidence(id, { signal } = {}) {
    return this.get(`runs/${encodeURIComponent(id)}/evidence`, signal);
  }

  options({ signal } = {}) { return this.get("config", signal); }

  messages(id, { after = 0, limit = 100, signal } = {}) {
    return this.get(`runs/${encodeURIComponent(id)}/messages?after=${after}&limit=${limit}`, signal);
  }

  // Secret-bearing requests bypass the command ledger. Never echo server bodies/errors.
  async setup(action, body) {
    if (!["models", "provider"].includes(action)) throw new Error("Unsupported setup action.");
    return this.privatePost(`setup/${action}`, body, true);
  }

  connectCode(code) { return this.privatePost("connect", {code}, false); }

  async privatePost(path, body, authenticated) {
    let response;
    try {
      response = await fetch(`${this.baseUrl}/api/v1/${path}`, {
        method: "POST", redirect: "error", cache: "no-store", credentials: "same-origin",
        headers: {"Content-Type":"application/json", Origin:new URL(this.baseUrl).origin,
          ...(authenticated ? {Authorization:`Bearer ${this.token}`} : {})},
        body: JSON.stringify(body),
      });
    } catch {
      throw new Error("Connection failed. Delivery is unknown; nothing will be retried automatically. Check the current setup before trying again.");
    }
    if (!response.ok) {
      const error = new Error(`Setup request refused (${response.status}). Check your access and inputs, then try again.`);
      error.status = response.status;
      throw error;
    }
    try { return await response.json(); }
    catch { throw new Error("Invalid host response. Check the current setup before trying again."); }
  }

  // Never retry automatically. Keep the same id AND body when checking a lost response.
  async command(command, id) {
    const response = await fetch(`${this.baseUrl}/api/v1/commands`, {
      method: "POST", redirect: "error", cache: "no-store",
      headers: { Authorization: `Bearer ${this.token}`, "Content-Type": "application/json",
        Origin: new URL(this.baseUrl).origin, "Idempotency-Key": id },
      body: JSON.stringify(command),
    });
    const value = await response.json();
    if (!response.ok) {
      const error = new Error(value.error ?? `Command refused (${response.status})`);
      error.status = response.status;
      error.deliveryUnknown = value.retry_same_id === true || value.outcome_unknown === true;
      throw error;
    }
    return value;
  }
}
