/**
 * Field, the dashboard's agent browser: typed URL, control-badge and routine checks.
 * Compiled to ../field.js via scripts/build-ui.sh (`bun build`).
 */

export type FieldControlMode = "idle" | "agent" | "paused" | "takeover" | "needs_human";
export type OriginPolicy = "ask" | "allow" | "deny";

export interface RoutineStep {
  readonly action:
    | "navigate"
    | "snapshot"
    | "webmcp_call"
    | "wait_for"
    | "click_ref"
    | "click"
    | "double_click"
    | "hover"
    | "fill"
    | "select"
    | "press"
    | "scroll"
    | "extract";
  readonly target: string;
  readonly args?: Record<string, unknown>;
}

export interface FieldRoutine {
  readonly id?: string;
  readonly name: string;
  readonly description?: string;
  readonly steps: readonly RoutineStep[];
}

function isPlainRecord(val: unknown): val is Record<string, unknown> {
  return typeof val === "object" && val !== null && !Array.isArray(val);
}

const VALID_ROUTINE_ACTIONS = new Set([
  "navigate",
  "snapshot",
  "webmcp_call",
  "wait_for",
  "click_ref",
  "click",
  "double_click",
  "hover",
  "fill",
  "select",
  "press",
  "scroll",
  "extract",
]);

export interface RecodeFieldApi {
  normalizeUrl(raw: string): string | null;
  extractOrigin(raw: string): string;
  formatControlBadge(mode: string): { label: string; tone: string };
  validateRoutine(raw: unknown): FieldRoutine | null;
}

declare global {
  interface Window {
    RecodeField?: RecodeFieldApi;
  }
  var RecodeField: RecodeFieldApi | undefined;
}

export function normalizeUrl(raw: string): string | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (
    lower.startsWith("javascript:") ||
    lower.startsWith("file:") ||
    lower.startsWith("chrome:") ||
    lower.startsWith("data:") ||
    lower.startsWith("about:")
  ) {
    return null;
  }
  const withScheme =
    lower.startsWith("http://") || lower.startsWith("https://")
      ? trimmed
      : /^(localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(\/|$)/i.test(trimmed)
        ? `http://${trimmed}`
        : `https://${trimmed}`;
  try {
    const parsed = new URL(withScheme);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return null;
    }
    return parsed.toString();
  } catch {
    return null;
  }
}

export function extractOrigin(raw: string): string {
  try {
    const parsed = new URL(raw);
    return parsed.origin === "null" ? "" : parsed.origin;
  } catch {
    return "";
  }
}

export function formatControlBadge(mode: string): { label: string; tone: string } {
  switch (mode) {
    case "needs_human":
      return { label: "It needs you", tone: "needs_human" };
    case "takeover":
      return { label: "You are in control", tone: "takeover" };
    case "paused":
      return { label: "Paused", tone: "paused" };
    case "agent":
      return { label: "The agent is in control", tone: "agent" };
    default:
      return { label: "Not started", tone: "idle" };
  }
}

export function validateRoutine(raw: unknown): FieldRoutine | null {
  if (!isPlainRecord(raw)) return null;
  if (typeof raw.name !== "string") return null;
  if (raw.id !== undefined && typeof raw.id !== "string") return null;
  if (raw.description !== undefined && typeof raw.description !== "string") return null;
  if (!Array.isArray(raw.steps)) return null;
  for (const step of raw.steps) {
    if (!isPlainRecord(step)) return null;
    if (typeof step.action !== "string" || !VALID_ROUTINE_ACTIONS.has(step.action)) return null;
    if (typeof step.target !== "string") return null;
    if (step.args !== undefined && !isPlainRecord(step.args)) return null;
  }
  return raw as unknown as FieldRoutine;
}

const recodeField: RecodeFieldApi = {
  normalizeUrl,
  extractOrigin,
  formatControlBadge,
  validateRoutine,
};

globalThis.RecodeField = recodeField;
