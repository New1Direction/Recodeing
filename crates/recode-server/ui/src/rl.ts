/**
 * RL Studio & Protein Pareto Canvas Renderer.
 * Compiled to ../rl.js via scripts/build-ui.sh (`bun build`).
 * Zero innerHTML, zero eval, strict CSP compliant.
 */

export interface EntityPos {
  readonly x: number;
  readonly y: number;
  readonly kind: string;
  readonly value: number;
}

export interface CartPoleSnapshot {
  readonly x: number;
  readonly theta: number;
  readonly x_dot: number;
  readonly theta_dot: number;
}

export interface RlFrame {
  readonly env_id: string;
  readonly grid_w: number;
  readonly grid_h: number;
  readonly entities: readonly EntityPos[];
  readonly snake: readonly (readonly [number, number])[];
  readonly cartpole: CartPoleSnapshot | null;
  readonly episode_return: number;
  readonly episode_step: number;
  readonly last_action: string;
  readonly status_note: string;
}

export interface RlMetricPoint {
  readonly total_steps: number;
  readonly sps: number;
  readonly mean_return: number;
  readonly best_return: number;
  readonly policy_loss: number;
  readonly value_loss: number;
  readonly entropy: number;
  readonly episodes: number;
}

export interface ProteinTrialView {
  readonly id: number;
  readonly label: string;
  readonly score: number;
  readonly pass_rate_pct: number;
  readonly cost_ms: number;
  readonly is_pareto: boolean;
  readonly source: string;
  readonly params: {
    readonly confidence_threshold: number;
    readonly verify_retries: number;
    readonly handoff_pct: number;
    readonly mode: string;
    readonly prefer_sandbox: boolean;
  };
}

export interface ProteinStateView {
  readonly trials: readonly ProteinTrialView[];
  readonly pareto_ids: readonly number[];
}

export interface RecodeRlApi {
  parseFrame(raw: unknown): RlFrame | null;
  drawEnvCanvas(canvas: HTMLCanvasElement, frame: RlFrame | null): void;
  drawMetricsChart(
    canvas: HTMLCanvasElement,
    history: readonly RlMetricPoint[],
  ): void;
  drawParetoCanvas(
    canvas: HTMLCanvasElement,
    state: ProteinStateView | null,
    selectedId: number | null,
  ): void;
  hitTestPareto(
    canvas: HTMLCanvasElement,
    state: ProteinStateView | null,
    offsetX: number,
    offsetY: number,
  ): number | null;
  buildRewardDebugPrompt(status: Record<string, unknown> | null): string;
}

declare global {
  var RecodeRL: RecodeRlApi | undefined;
}

function isPlainRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

function isEntityPos(val: unknown): val is EntityPos {
  return (
    isPlainRecord(val) &&
    typeof val.x === "number" &&
    typeof val.y === "number" &&
    typeof val.kind === "string" &&
    typeof val.value === "number"
  );
}

function isCartPoleSnapshot(val: unknown): val is CartPoleSnapshot {
  return (
    isPlainRecord(val) &&
    typeof val.x === "number" &&
    typeof val.theta === "number" &&
    typeof val.x_dot === "number" &&
    typeof val.theta_dot === "number"
  );
}

export function parseFrame(raw: unknown): RlFrame | null {
  if (!isPlainRecord(raw)) return null;
  if (
    typeof raw.env_id !== "string" ||
    typeof raw.grid_w !== "number" ||
    typeof raw.grid_h !== "number" ||
    !Array.isArray(raw.entities) ||
    !Array.isArray(raw.snake) ||
    typeof raw.episode_return !== "number" ||
    typeof raw.episode_step !== "number" ||
    typeof raw.last_action !== "string" ||
    typeof raw.status_note !== "string"
  ) {
    return null;
  }
  if (raw.cartpole !== null && !isCartPoleSnapshot(raw.cartpole)) return null;
  for (const e of raw.entities) {
    if (!isEntityPos(e)) return null;
  }
  for (const seg of raw.snake) {
    if (
      !Array.isArray(seg) ||
      seg.length !== 2 ||
      typeof seg[0] !== "number" ||
      typeof seg[1] !== "number"
    ) {
      return null;
    }
  }
  return raw as unknown as RlFrame;
}

function getThemeColors() {
  const styles = getComputedStyle(document.documentElement);
  const get = (prop: string, fallback: string) =>
    styles.getPropertyValue(prop).trim() || fallback;
  return {
    bg: get("--bg", "#0e0e14"),
    panel: get("--panel", "#15151f"),
    card: get("--card", "#1b1a25"),
    border: get("--border", "#2c2b3b"),
    mint: get("--mint", "#6ee7b7"),
    violet: get("--violet", "#c4b5fd"),
    text: get("--text", "#f3f1f8"),
    muted: get("--muted", "#9c99ae"),
  };
}

export function drawEnvCanvas(
  canvas: HTMLCanvasElement,
  frame: RlFrame | null,
): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const c = getThemeColors();
  const w = canvas.width;
  const h = canvas.height;

  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = c.bg;
  ctx.fillRect(0, 0, w, h);

  if (!frame) {
    ctx.fillStyle = c.muted;
    ctx.font = "500 13px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText("Select an environment and press Train", w / 2, h / 2);
    return;
  }

  if (frame.env_id === "cartpole" && frame.cartpole) {
    drawCartpole(ctx, w, h, frame.cartpole, c);
    return;
  }

  const gw = Math.max(4, frame.grid_w);
  const gh = Math.max(4, frame.grid_h);
  const pad = 16;
  const cell = Math.floor(Math.min((w - pad * 2) / gw, (h - pad * 2) / gh));
  const ox = Math.floor((w - cell * gw) / 2);
  const oy = Math.floor((h - cell * gh) / 2);

  // Subtle grid background
  ctx.strokeStyle = c.border;
  ctx.lineWidth = 1;
  for (let gx = 0; gx <= gw; gx++) {
    ctx.beginPath();
    ctx.moveTo(ox + gx * cell, oy);
    ctx.lineTo(ox + gx * cell, oy + gh * cell);
    ctx.stroke();
  }
  for (let gy = 0; gy <= gh; gy++) {
    ctx.beginPath();
    ctx.moveTo(ox, oy + gy * cell);
    ctx.lineTo(ox + gw * cell, oy + gy * cell);
    ctx.stroke();
  }

  // Entities
  for (const e of frame.entities) {
    const cx = ox + e.x * cell + cell / 2;
    const cy = oy + e.y * cell + cell / 2;
    const r = cell * 0.36;
    if (e.kind === "obstacle" || e.kind === "hazard") {
      ctx.fillStyle =
        e.kind === "hazard"
          ? "rgba(248, 113, 113, 0.85)"
          : "rgba(148, 163, 184, 0.35)";
      ctx.fillRect(ox + e.x * cell + 3, oy + e.y * cell + 3, cell - 6, cell - 6);
    } else if (e.kind === "charger") {
      ctx.fillStyle = "rgba(56, 189, 248, 0.25)";
      ctx.fillRect(ox + e.x * cell + 2, oy + e.y * cell + 2, cell - 4, cell - 4);
      ctx.fillStyle = "#38bdf8";
      ctx.beginPath();
      ctx.arc(cx, cy, r * 0.62, 0, Math.PI * 2);
      ctx.fill();
    } else if (e.kind === "dropoff" || e.kind === "chest") {
      ctx.strokeStyle = c.violet;
      ctx.lineWidth = 2;
      ctx.strokeRect(
        ox + e.x * cell + 4,
        oy + e.y * cell + 4,
        cell - 8,
        cell - 8,
      );
      if (e.value >= 0.8) {
        ctx.fillStyle = "rgba(196, 181, 253, 0.32)";
        ctx.fillRect(
          ox + e.x * cell + 5,
          oy + e.y * cell + 5,
          cell - 10,
          cell - 10,
        );
      }
    } else if (e.kind === "parcel" || e.kind === "food" || e.kind === "key") {
      ctx.fillStyle = "#fbbf24";
      ctx.beginPath();
      ctx.arc(cx, cy, r * 0.72, 0, Math.PI * 2);
      ctx.fill();
    } else if (e.kind === "peer_drone") {
      ctx.fillStyle = c.violet;
      ctx.beginPath();
      ctx.arc(cx, cy, r * 0.75, 0, Math.PI * 2);
      ctx.fill();
    } else {
      // Primary drone / agent
      ctx.fillStyle = e.kind.includes("carrying") || e.kind.includes("key") ? "#fbbf24" : c.mint;
      ctx.beginPath();
      ctx.arc(cx, cy, r * 0.92, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = c.bg;
      ctx.beginPath();
      ctx.arc(cx, cy, r * 0.32, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  // Snake segments
  if (frame.snake.length > 0) {
    frame.snake.forEach(([sx, sy], idx) => {
      const padSeg = idx === 0 ? 2 : 4;
      ctx.fillStyle = idx === 0 ? c.mint : c.violet;
      ctx.fillRect(
        ox + sx * cell + padSeg,
        oy + sy * cell + padSeg,
        cell - padSeg * 2,
        cell - padSeg * 2,
      );
    });
  }
}

function drawCartpole(
  ctx: CanvasRenderingContext2D,
  w: number,
  h: number,
  cp: CartPoleSnapshot,
  c: ReturnType<typeof getThemeColors>,
): void {
  const trackY = Math.floor(h * 0.72);
  ctx.strokeStyle = c.border;
  ctx.lineWidth = 2;
  ctx.beginPath();
  ctx.moveTo(28, trackY);
  ctx.lineTo(w - 28, trackY);
  ctx.stroke();

  const scaleX = (w - 110) / 4.8;
  const cartX = w / 2 + cp.x * scaleX;
  const cartW = 54;
  const cartH = 26;

  ctx.fillStyle = c.violet;
  ctx.fillRect(cartX - cartW / 2, trackY - cartH / 2, cartW, cartH);

  const poleLen = Math.min(130, h * 0.44);
  const tipX = cartX + Math.sin(cp.theta) * poleLen;
  const tipY = trackY - Math.cos(cp.theta) * poleLen;

  ctx.strokeStyle = c.mint;
  ctx.lineWidth = 6;
  ctx.lineCap = "round";
  ctx.beginPath();
  ctx.moveTo(cartX, trackY);
  ctx.lineTo(tipX, tipY);
  ctx.stroke();

  ctx.fillStyle = c.text;
  ctx.beginPath();
  ctx.arc(cartX, trackY, 5, 0, Math.PI * 2);
  ctx.fill();
}

export function drawMetricsChart(
  canvas: HTMLCanvasElement,
  history: readonly RlMetricPoint[],
): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const c = getThemeColors();
  const w = canvas.width;
  const h = canvas.height;
  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = c.bg;
  ctx.fillRect(0, 0, w, h);

  if (history.length < 2) {
    ctx.fillStyle = c.muted;
    ctx.font = "500 12px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText("Waiting for training telemetry…", w / 2, h / 2);
    return;
  }

  const padL = 42;
  const padR = 14;
  const padT = 18;
  const padB = 24;
  const plotW = w - padL - padR;
  const plotH = h - padT - padB;

  const vals = history.map((pt) => pt.mean_return);
  const minY = Math.min(...vals, -0.5);
  const maxY = Math.max(...vals, minY + 1.0);
  const spanY = Math.max(0.1, maxY - minY);

  ctx.strokeStyle = c.border;
  ctx.lineWidth = 1;
  ctx.strokeRect(padL, padT, plotW, plotH);

  ctx.fillStyle = c.muted;
  ctx.font = "500 10px monospace";
  ctx.textAlign = "right";
  ctx.fillText(maxY.toFixed(1), padL - 6, padT + 10);
  ctx.fillText(minY.toFixed(1), padL - 6, padT + plotH);

  ctx.strokeStyle = c.mint;
  ctx.lineWidth = 2;
  ctx.beginPath();
  history.forEach((pt, idx) => {
    const px = padL + (idx / Math.max(1, history.length - 1)) * plotW;
    const py = padT + plotH - ((pt.mean_return - minY) / spanY) * plotH;
    if (idx === 0) ctx.moveTo(px, py);
    else ctx.lineTo(px, py);
  });
  ctx.stroke();
}

function paretoCoords(
  canvas: HTMLCanvasElement,
  trials: readonly ProteinTrialView[],
) {
  const padL = 48;
  const padR = 18;
  const padT = 18;
  const padB = 28;
  const plotW = canvas.width - padL - padR;
  const plotH = canvas.height - padT - padB;

  const minC = Math.min(...trials.map((t) => t.cost_ms)) * 0.9;
  const maxC = Math.max(...trials.map((t) => t.cost_ms)) * 1.08;
  const spanC = Math.max(100, maxC - minC);
  const minS = Math.min(...trials.map((t) => t.pass_rate_pct), 60) - 4;
  const maxS = Math.max(...trials.map((t) => t.pass_rate_pct), 95) + 3;
  const spanS = Math.max(5, maxS - minS);

  const mapPoint = (t: ProteinTrialView) => ({
    x: padL + ((t.cost_ms - minC) / spanC) * plotW,
    y: padT + plotH - ((t.pass_rate_pct - minS) / spanS) * plotH,
  });

  return { padL, padT, plotW, plotH, minC, maxC, minS, maxS, mapPoint };
}

export function drawParetoCanvas(
  canvas: HTMLCanvasElement,
  state: ProteinStateView | null,
  selectedId: number | null,
): void {
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  const c = getThemeColors();
  const w = canvas.width;
  const h = canvas.height;
  ctx.clearRect(0, 0, w, h);
  ctx.fillStyle = c.bg;
  ctx.fillRect(0, 0, w, h);

  const trials = state?.trials ?? [];
  if (trials.length === 0) {
    ctx.fillStyle = c.muted;
    ctx.font = "500 12px sans-serif";
    ctx.textAlign = "center";
    ctx.fillText(
      "Click Run Protein Sweep (+8) to map the Cost vs. Pass-Rate Pareto Frontier",
      w / 2,
      h / 2,
    );
    return;
  }

  const geo = paretoCoords(canvas, trials);
  ctx.strokeStyle = c.border;
  ctx.lineWidth = 1;
  ctx.strokeRect(geo.padL, geo.padT, geo.plotW, geo.plotH);

  ctx.fillStyle = c.muted;
  ctx.font = "500 10px monospace";
  ctx.textAlign = "right";
  ctx.fillText(`${Math.round(geo.maxS)}%`, geo.padL - 6, geo.padT + 10);
  ctx.fillText(`${Math.round(geo.minS)}%`, geo.padL - 6, geo.padT + geo.plotH);
  ctx.textAlign = "left";
  ctx.fillText(
    `${Math.round(geo.minC)}ms`,
    geo.padL,
    geo.padT + geo.plotH + 16,
  );
  ctx.textAlign = "right";
  ctx.fillText(
    `${Math.round(geo.maxC)}ms latency`,
    geo.padL + geo.plotW,
    geo.padT + geo.plotH + 16,
  );

  // Pareto frontier curve (sorted by ascending cost)
  const paretoPts = trials
    .filter((t) => t.is_pareto)
    .slice()
    .sort((a, b) => a.cost_ms - b.cost_ms);

  if (paretoPts.length >= 2) {
    ctx.strokeStyle = c.mint;
    ctx.lineWidth = 2;
    ctx.beginPath();
    paretoPts.forEach((t, idx) => {
      const pt = geo.mapPoint(t);
      if (idx === 0) ctx.moveTo(pt.x, pt.y);
      else ctx.lineTo(pt.x, pt.y);
    });
    ctx.stroke();
  }

  for (const t of trials) {
    const pt = geo.mapPoint(t);
    const isSel = selectedId === t.id;
    ctx.fillStyle = t.is_pareto ? c.mint : c.muted;
    ctx.beginPath();
    ctx.arc(pt.x, pt.y, isSel ? 6.5 : t.is_pareto ? 5 : 3.5, 0, Math.PI * 2);
    ctx.fill();

    if (isSel) {
      ctx.strokeStyle = c.text;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(pt.x, pt.y, 9, 0, Math.PI * 2);
      ctx.stroke();
    }
  }
}

export function hitTestPareto(
  canvas: HTMLCanvasElement,
  state: ProteinStateView | null,
  offsetX: number,
  offsetY: number,
): number | null {
  const trials = state?.trials ?? [];
  if (trials.length === 0) return null;
  const rect = canvas.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return null;
  const sx = (offsetX / rect.width) * canvas.width;
  const sy = (offsetY / rect.height) * canvas.height;

  const geo = paretoCoords(canvas, trials);
  let bestId: number | null = null;
  let bestDist = 18 * 18;
  for (const t of trials) {
    const pt = geo.mapPoint(t);
    const dx = pt.x - sx;
    const dy = pt.y - sy;
    const d2 = dx * dx + dy * dy;
    if (d2 <= bestDist) {
      bestDist = d2;
      bestId = t.id;
    }
  }
  return bestId;
}

export function buildRewardDebugPrompt(
  status: Record<string, unknown> | null,
): string {
  if (!status) {
    return "Inspect the active PufferLib RL Studio environment in `.recode/rl/` and improve its reward shaping.";
  }
  const envId = String(status["env_id"] ?? "warehouse_drones");
  const steps = String(status["total_steps"] ?? 0);
  const sps = String(status["sps"] ?? 0);
  const meanRet = String(status["mean_return"] ?? 0);
  const bestRet = String(status["best_return"] ?? 0);
  const diag = String(status["diagnostic"] ?? "");
  const cExport = status["c_export"] as { c_path?: string } | null | undefined;
  const cNote = cExport?.c_path ? `\n- Exported PufferEnv C source: ${cExport.c_path}` : "";
  return [
    `[RL Studio Auto-Reward Debugger — ${envId}]`,
    `- Steps: ${steps} | Speed: ${sps} SPS | Mean Return: ${meanRet} | Best Return: ${bestRet}`,
    `- Diagnostic: ${diag}${cNote}`,
    "",
    "Analyze this PPO training curve and check for reward hacking, sparse reward stalling, or hyperparameter imbalance. Suggest concrete reward-shaping or hyperparameter improvements.",
  ].join("\n");
}

globalThis.RecodeRL = {
  parseFrame,
  drawEnvCanvas,
  drawMetricsChart,
  drawParetoCanvas,
  hitTestPareto,
  buildRewardDebugPrompt,
};
