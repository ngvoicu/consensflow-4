// The made-up host's usage readings: one account near its limit, one with room, and the
// harnesses it can read no usage of.

import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { QuotaCapabilityView } from "../bindings/QuotaCapabilityView";
import type { QuotaSourceView } from "../bindings/QuotaSourceView";
import type { QuotaStatusView } from "../bindings/QuotaStatusView";
import type { QuotaThresholdRule } from "../bindings/QuotaThresholdRule";
import { HARNESSES } from "./fixtureCapabilities";

type QuotaRequest = Extract<HostRequest, { op: "quotaStatusGet" | "quotaRefresh" | "quotaThresholdSet" }>;

const HOUR = 3_600_000;

/** How the host reads each harness's usage, where it can. */
const READERS: Record<string, Omit<QuotaCapabilityView, "harness" | "displayName">> = {
  claude: {
    support: "passiveLive",
    source: "Claude Code status line",
    accountModes: "Subscription windows only",
    windows: "5 hours and 7 days",
    freshnessRule: "Live, after each answer",
  },
  codex: {
    support: "activePoll",
    source: "Codex app server",
    accountModes: "ChatGPT accounts only",
    windows: "5 hours and 7 days",
    freshnessRule: "Read again after a reset",
  },
};
const NO_READER: Omit<QuotaCapabilityView, "harness" | "displayName"> = {
  support: "unsupported",
  source: "No verified quota reader",
  accountModes: "Unknown for all modes",
  windows: "None",
  freshnessRule: "Always unknown",
};
const CAPABILITIES: QuotaCapabilityView[] = HARNESSES.map(({ id, name }) => ({ harness: id, displayName: name, ...(READERS[id] ?? NO_READER) }));

const ACCOUNTS = [
  { scopeKey: "claude:subscription:demo", harness: "claude", label: "Claude Code", support: "passiveLive", fiveHour: 84, week: 51 },
  { scopeKey: "codex:chatgpt:demo", harness: "codex", label: "Codex", support: "activePoll", fiveHour: 32, week: 18 },
] as const;

/** Each account's usage, and the thresholds the person sets on them. */
export class FixtureQuota {
  private readonly rules = new Map<string, QuotaThresholdRule>();

  constructor(private readonly tell: (event: HostEvent) => void) {}

  answer(request: QuotaRequest): HostResponse {
    if (request.op === "quotaThresholdSet") {
      const { scope_key: scopeKey, enabled, threshold_pct: thresholdPct } = request;
      this.rules.set(scopeKey, { scopeKey, enabled, thresholdPct });
      this.tell({ event: "quotaChanged", view: this.view() });
    }
    return { kind: "quotaStatus", view: this.view() };
  }

  private view(): QuotaStatusView {
    const now = Date.now();
    const sources = ACCOUNTS.map(({ scopeKey, harness, label, support, fiveHour, week }): QuotaSourceView => {
      const threshold = this.rules.get(scopeKey) ?? { scopeKey, enabled: false, thresholdPct: harness === "claude" ? 90 : 80 };
      return {
        scopeKey,
        harness,
        provider: harness,
        label,
        billingMode: "subscription",
        support,
        status: "measured",
        freshness: "fresh",
        usedPct: fiveHour,
        windows: [
          { id: "5h", label: "5-hour", usedPct: fiveHour, resetsAtMs: now + 2 * HOUR, windowMinutes: 300 },
          { id: "7d", label: "Weekly", usedPct: week, resetsAtMs: now + 48 * HOUR, windowMinutes: 10_080 },
        ],
        nextResetMs: now + 2 * HOUR,
        observedAtMs: now,
        threshold,
        atThreshold: threshold.enabled && fiveHour >= threshold.thresholdPct,
        canRefresh: support === "activePoll",
      };
    });
    return { sources, capabilities: CAPABILITIES, updatedAtMs: now };
  }
}
