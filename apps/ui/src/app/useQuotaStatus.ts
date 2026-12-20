import { useCallback, useEffect, useRef, useState } from "react";
import type { QuotaSourceView } from "../bindings/QuotaSourceView";
import type { QuotaStatusView } from "../bindings/QuotaStatusView";
import type { QuotaSupportKind } from "../bindings/QuotaSupportKind";
import type { Bridge } from "../host/bridge";

/** Capability advertised by a host that supports per-host quota readings and thresholds. */
export const QUOTA_THRESHOLDS_CAPABILITY = "quota-thresholds";

export interface QuotaMutationResult {
  ok: boolean;
  view?: QuotaStatusView;
  error?: string;
}

export interface QuotaStatusState {
  supported: boolean;
  status: QuotaStatusView | null;
  loading: boolean;
  refreshingScope: string | null;
  savingScope: string | null;
  error: string | null;
  refresh: (scopeKey?: string) => Promise<QuotaMutationResult>;
  setThreshold: (scopeKey: string, enabled: boolean, thresholdPct: number) => Promise<QuotaMutationResult>;
  reload: () => void;
}

interface ScopedSnapshot {
  scope: string;
  status: QuotaStatusView | null;
  loading: boolean;
  error: string | null;
}

/** Keeps the newer view when a poll response races with a live `quotaChanged` push. */
function newerQuotaStatus(current: QuotaStatusView | null, next: QuotaStatusView): QuotaStatusView {
  if (current === null) return next;
  return next.updatedAtMs >= current.updatedAtMs ? next : current;
}

/** Formats a measured percentage used without rounding across integer threshold boundaries. */
export function formatUsedPct(usedPct: number): string {
  const clamped = Math.max(0, Math.min(100, usedPct));
  const rounded = Math.round(clamped);
  if (Math.abs(clamped - rounded) < 0.05) {
    return `${rounded}%`;
  }
  return `${Number(clamped.toFixed(1))}%`;
}

/** Human-readable billing mode badge label; unknown modes stay explicitly unknown. */
export function billingModeLabel(billingMode: string): string {
  const normalized = billingMode.trim().toLowerCase();
  if (normalized === "subscription") return "Subscription";
  if (normalized === "api-key" || normalized === "apikey" || normalized === "api_key") return "API key";
  return "Unknown";
}

/** Whether a source uses API key billing without a verifiable shared usage budget. */
export function isApiKeyBilling(billingMode: string): boolean {
  const normalized = billingMode.trim().toLowerCase();
  return normalized === "api-key" || normalized === "apikey" || normalized === "api_key";
}

/** Human-readable support mode label for capability tables and source cards. */
export function supportKindLabel(support: QuotaSupportKind): string {
  switch (support) {
    case "activePoll":
      return "Active poll";
    case "passiveLive":
      return "Passive live";
    case "unsupported":
      return "Unsupported";
  }
}

/** Whether a scope key is a temporary placeholder before a verified subscription account is detected. */
export function isPlaceholderQuotaScope(scopeKey: string): boolean {
  return scopeKey.endsWith(":unknown");
}

/** Whether a source supports owner threshold controls. */
export function canConfigureThreshold(
  source: Pick<QuotaSourceView, "scopeKey" | "status" | "support" | "billingMode">,
): boolean {
  return (
    !isPlaceholderQuotaScope(source.scopeKey) &&
    source.status !== "unsupported" &&
    source.support !== "unsupported" &&
    !isApiKeyBilling(source.billingMode)
  );
}

/** Sensible initial threshold when the owner toggles a source on for the first time. */
export function defaultThresholdPct(source: Pick<QuotaSourceView, "harness" | "provider">): number {
  return source.harness === "claude" || source.provider === "claude" ? 90 : 80;
}

/**
 * Live host synchronization for per-host quota readings and owner thresholds.
 *
 * Fetches `quotaStatusGet` on connect/reconnect when the host advertises `"quota-thresholds"`,
 * subscribes to `quotaChanged` events, and clears stale state immediately when switching hosts.
 */
export function useQuotaStatus({
  bridge,
  supported,
  since,
  scope,
}: {
  bridge: Bridge;
  supported: boolean;
  /** Monotonic connection counter (`null` while disconnected). */
  since: number | null;
  /** Unique scope for the current machine and connection generation. */
  scope: string;
}): QuotaStatusState {
  const [snapshot, setSnapshot] = useState<ScopedSnapshot>({
    scope,
    status: null,
    loading: false,
    error: null,
  });
  const [refreshingScope, setRefreshingScope] = useState<string | null>(null);
  const [savingScope, setSavingScope] = useState<string | null>(null);
  const [reloadSeq, setReloadSeq] = useState(0);

  const scopeRef = useRef(scope);
  scopeRef.current = scope;
  const supportedRef = useRef(supported);
  supportedRef.current = supported;
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Reset transient mutation and cached snapshot state whenever host scope or support changes.
  useEffect(() => {
    setRefreshingScope(null);
    setSavingScope(null);
    setSnapshot({
      scope,
      status: null,
      loading: supported && since !== null,
      error: null,
    });
    // Only reset on host scope or capability loss — reconnects on the same scope keep last reading until refreshed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, supported]);

  const applyView = useCallback((targetScope: string, view: QuotaStatusView) => {
    if (!mountedRef.current || scopeRef.current !== targetScope || !supportedRef.current) {
      return;
    }
    setSnapshot((prev) => {
      const current = prev.scope === targetScope ? prev.status : null;
      return {
        scope: targetScope,
        status: newerQuotaStatus(current, view),
        loading: false,
        error: null,
      };
    });
  }, []);

  // Subscribe to host pushes and fetch initial / reconnected status.
  useEffect(() => {
    if (!supported) {
      return;
    }
    const targetScope = scope;
    const off = bridge.onEvent((event) => {
      if (event.event === "quotaChanged") {
        applyView(targetScope, event.view);
      }
    });

    if (since === null) {
      return off;
    }

    let alive = true;
    setSnapshot((prev) =>
      prev.scope === targetScope
        ? { ...prev, loading: prev.status === null, error: null }
        : { scope: targetScope, status: null, loading: true, error: null },
    );

    void bridge
      .request({ op: "quotaStatusGet" })
      .then((answer) => {
        if (!alive || !mountedRef.current || scopeRef.current !== targetScope) {
          return;
        }
        if (answer.kind === "quotaStatus") {
          applyView(targetScope, answer.view);
        } else {
          const message = answer.kind === "error" ? answer.message : `Host answered ${answer.kind}`;
          setSnapshot((prev) => ({
            scope: targetScope,
            status: prev.scope === targetScope ? prev.status : null,
            loading: false,
            error: message,
          }));
        }
      })
      .catch((err: unknown) => {
        if (!alive || !mountedRef.current || scopeRef.current !== targetScope) {
          return;
        }
        const message = err instanceof Error ? err.message : String(err);
        setSnapshot((prev) => ({
          scope: targetScope,
          status: prev.scope === targetScope ? prev.status : null,
          loading: false,
          error: message,
        }));
      });

    return () => {
      alive = false;
      off();
    };
  }, [bridge, supported, since, scope, reloadSeq, applyView]);

  const refresh = useCallback(
    async (scopeKey?: string): Promise<QuotaMutationResult> => {
      if (!supportedRef.current) {
        return { ok: false, error: "Quota thresholds are not supported on this host." };
      }
      const targetScope = scopeRef.current;
      const key = scopeKey ?? "*";
      setRefreshingScope(key);
      try {
        const answer = await bridge.request(
          scopeKey !== undefined ? { op: "quotaRefresh", scope_key: scopeKey } : { op: "quotaRefresh" },
        );
        if (!mountedRef.current || scopeRef.current !== targetScope) {
          return { ok: false, error: "Host changed while refreshing." };
        }
        if (answer.kind === "quotaStatus") {
          applyView(targetScope, answer.view);
          return { ok: true, view: answer.view };
        }
        const message = answer.kind === "error" ? answer.message : `Host answered ${answer.kind}`;
        return { ok: false, error: message };
      } catch (err: unknown) {
        if (!mountedRef.current || scopeRef.current !== targetScope) {
          return { ok: false, error: "Host changed while refreshing." };
        }
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      } finally {
        if (mountedRef.current && scopeRef.current === targetScope) {
          setRefreshingScope((prev) => (prev === key ? null : prev));
        }
      }
    },
    [bridge, applyView],
  );

  const setThreshold = useCallback(
    async (scopeKey: string, enabled: boolean, thresholdPct: number): Promise<QuotaMutationResult> => {
      if (!supportedRef.current) {
        return { ok: false, error: "Quota thresholds are not supported on this host." };
      }
      if (!Number.isInteger(thresholdPct) || thresholdPct < 1 || thresholdPct > 99) {
        return { ok: false, error: "Enter a whole number between 1 and 99." };
      }
      const targetScope = scopeRef.current;
      setSavingScope(scopeKey);
      try {
        const answer = await bridge.request({
          op: "quotaThresholdSet",
          scope_key: scopeKey,
          enabled,
          threshold_pct: thresholdPct,
        });
        if (!mountedRef.current || scopeRef.current !== targetScope) {
          return { ok: false, error: "Host changed while saving." };
        }
        if (answer.kind === "quotaStatus") {
          applyView(targetScope, answer.view);
          return { ok: true, view: answer.view };
        }
        const message = answer.kind === "error" ? answer.message : `Host answered ${answer.kind}`;
        return { ok: false, error: message };
      } catch (err: unknown) {
        if (!mountedRef.current || scopeRef.current !== targetScope) {
          return { ok: false, error: "Host changed while saving." };
        }
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      } finally {
        if (mountedRef.current && scopeRef.current === targetScope) {
          setSavingScope((prev) => (prev === scopeKey ? null : prev));
        }
      }
    },
    [bridge, applyView],
  );

  const reload = useCallback(() => {
    setReloadSeq((n) => n + 1);
  }, []);

  const current = supported && snapshot.scope === scope ? snapshot : null;

  return {
    supported,
    status: current?.status ?? null,
    loading: current?.loading ?? false,
    refreshingScope: supported ? refreshingScope : null,
    savingScope: supported ? savingScope : null,
    error: current?.error ?? null,
    refresh,
    setThreshold,
    reload,
  };
}
