/**
 * First-party Recode Aside typed browser controller & routine validator powered by Effect 4.
 * Compiled to ../aside.js via scripts/build-ui.sh (`bun build`).
 */

import { Effect, Option, Schema } from "effect";

export const AsideControlModeSchema = Schema.Literals([
  "idle",
  "agent",
  "paused",
  "takeover",
]);

export type AsideControlMode = typeof AsideControlModeSchema.Type;

export const OriginPolicySchema = Schema.Literals([
  "ask",
  "allow",
  "deny",
]);

export type OriginPolicy = typeof OriginPolicySchema.Type;

export const RoutineStepSchema = Schema.Struct({
  action: Schema.Literals(["navigate", "snapshot", "webmcp_call"]),
  target: Schema.String,
  args: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
});

export const AsideRoutineSchema = Schema.Struct({
  id: Schema.optional(Schema.String),
  name: Schema.String,
  description: Schema.optional(Schema.String),
  steps: Schema.Array(RoutineStepSchema),
});

export type AsideRoutine = typeof AsideRoutineSchema.Type;

export interface RecodeAsideApi {
  normalizeUrl(raw: string): string | null;
  extractOrigin(raw: string): string;
  formatControlBadge(mode: string): { label: string; tone: string };
  validateRoutine(raw: unknown): AsideRoutine | null;
}

declare global {
  interface Window {
    RecodeAside?: RecodeAsideApi;
  }
  var RecodeAside: RecodeAsideApi | undefined;
}

export function normalizeUrl(raw: string): string | null {
  return Effect.runSync(
    Effect.sync(() => {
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
    }),
  );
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
  const decoded = Schema.decodeUnknownOption(AsideControlModeSchema)(mode);
  const resolved = Option.isSome(decoded) ? decoded.value : "idle";
  switch (resolved) {
    case "takeover":
      return { label: "Manual Takeover", tone: "takeover" };
    case "paused":
      return { label: "Paused", tone: "paused" };
    case "agent":
      return { label: "Agent Active", tone: "agent" };
    default:
      return { label: "Standby", tone: "idle" };
  }
}

export function validateRoutine(raw: unknown): AsideRoutine | null {
  return Effect.runSync(
    Effect.sync(() => {
      const decoded = Schema.decodeUnknownOption(AsideRoutineSchema)(raw);
      return Option.isSome(decoded) ? decoded.value : null;
    }),
  );
}

const recodeAside: RecodeAsideApi = {
  normalizeUrl,
  extractOrigin,
  formatControlBadge,
  validateRoutine,
};

globalThis.RecodeAside = recodeAside;
