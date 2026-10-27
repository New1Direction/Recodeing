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
