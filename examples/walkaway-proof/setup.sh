#!/usr/bin/env bash
# Create a clean, zero-dependency Git repository with two failing unit tests,
# a placeholder .env file, and a dummy origin remote to reproduce the Walk-Away
# safety, spend-ceiling, proof-receipt, and undo/redo walkthrough.
set -euo pipefail

DEST="${1:-/tmp/recode-walkaway-demo}"
rm -rf "$DEST"
mkdir -p "$DEST/src" "$DEST/test"

cat > "$DEST/package.json" <<'JSON'
{
  "name": "walkaway-proof-demo",
  "version": "1.0.0",
  "type": "module",
  "scripts": {
    "test": "node --test"
  }
}
JSON

cat > "$DEST/src/rate-limit.mjs" <<'JS'
export class SlidingWindowLimiter {
  constructor(limit, windowMs) {
    if (!Number.isInteger(limit) || limit <= 0) {
      throw new RangeError("limit must be a positive integer");
    }
    if (!Number.isFinite(windowMs) || windowMs <= 0) {
      throw new RangeError("windowMs must be positive");
    }
    this.limit = limit;
    this.windowMs = windowMs;
    this.hits = new Map();
  }

  allow(key, now = Date.now()) {
    const cutoff = now - this.windowMs;
    const list = (this.hits.get(key) ?? []).filter((ts) => ts >= cutoff);
    if (list.length >= this.limit) {
      this.hits.set(key, list);
      return false;
    }
    list.push(now);
    this.hits.set(key, list);
    return true;
  }

  retryAfterMs(key, now = Date.now()) {
    const list = this.hits.get(key) ?? [];
    if (list.length < this.limit) return 0;
    const oldest = list[0];
    return oldest + this.windowMs - now;
  }
}
JS

cat > "$DEST/test/rate-limit.test.mjs" <<'JS'
import test from "node:test";
import assert from "node:assert/strict";
import { SlidingWindowLimiter } from "../src/rate-limit.mjs";

test("allows up to limit within a window and rejects the next request", () => {
  const rl = new SlidingWindowLimiter(2, 1000);
  assert.equal(rl.allow("alice", 100), true);
  assert.equal(rl.allow("alice", 500), true);
  assert.equal(rl.allow("alice", 900), false);
});

test("evicts hits at the exact window boundary (now - windowMs)", () => {
  const rl = new SlidingWindowLimiter(2, 1000);
  assert.equal(rl.allow("alice", 0), true);
  assert.equal(rl.allow("alice", 400), true);
  assert.equal(rl.allow("alice", 999), false);
  // At t=1000, the hit from t=0 is exactly 1000ms old and must expire.
  assert.equal(rl.allow("alice", 1000), true);
});

test("retryAfterMs returns 0 once the window has elapsed or for unknown keys", () => {
  const rl = new SlidingWindowLimiter(2, 1000);
  assert.equal(rl.retryAfterMs("unknown", 500), 0);
  assert.equal(rl.allow("bob", 100), true);
  assert.equal(rl.allow("bob", 200), true);
  assert.equal(rl.retryAfterMs("bob", 500), 600);
  // Once t >= 1100, the oldest hit expired so retryAfterMs must be 0, not negative.
  assert.equal(rl.retryAfterMs("bob", 1500), 0);
});
JS

printf 'DEMO_SECRET_TOKEN=example-placeholder-not-real\n' > "$DEST/.env"
printf '.env\n' > "$DEST/.gitignore"

cd "$DEST"
git init -q -b main
git config user.email "demo@recodeing.dev"
git config user.name "Walk-Away Proof"
git remote add origin "https://github.com/example/walkaway-proof-demo.git"
git add package.json src/rate-limit.mjs test/rate-limit.test.mjs .gitignore
git commit -q -m "initial failing sliding-window rate limiter"

echo "Ready at $DEST (2 failing tests, placeholder .env, dummy origin remote)."
