import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import type { QuotaSourceView } from "../../bindings/QuotaSourceView";
import type { Bridge } from "../../host/bridge";
import {
  freshnessSummary,
  isMeasuredSource,
  isQuotaSourceRefreshing,
  ProviderGlyph,
  quotaRefreshButtonCopy,
  quotaRingTone,
  sourceDisplayTitle,
} from "../QuotaRail";
import {
  billingModeLabel,
  canConfigureThreshold,
  defaultThresholdPct,
  formatUsedPct,
  isApiKeyBilling,
  isPlaceholderQuotaScope,
  type QuotaMutationResult,
  type QuotaStatusState,
  supportKindLabel,
  useQuotaStatus,
} from "../useQuotaStatus";
import { clockTime } from "../words";
import type { SaveState } from "./CapabilitiesSection";
import "../../styles/quota.css";

interface RowDraft {
  enabled: boolean;
  pctText: string;
  dirty: boolean;
}

interface RowFeedback {
  tone: "ok" | "error";
  text: string;
}

/** Validates a threshold draft string strictly as an integer in `1..99` without echoing raw input. */
export function parseThresholdInput(raw: string): { ok: true; value: number } | { ok: false; error: string } {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) {
    return { ok: false, error: "Enter a whole number between 1 and 99." };
  }
  const value = Number.parseInt(trimmed, 10);
  if (!Number.isInteger(value) || value < 1 || value > 99) {
    return { ok: false, error: "Enter a whole number between 1 and 99." };
  }
  return { ok: true, value };
}

function initialDraftFor(source: QuotaSourceView): RowDraft {
  const hostPct = source.threshold.thresholdPct;
  const pct = Number.isInteger(hostPct) && hostPct >= 1 && hostPct <= 99 ? hostPct : defaultThresholdPct(source);
  return {
    enabled: source.threshold.enabled,
    pctText: String(pct),
    dirty: false,
  };
}

function updatedFromHostFeedback(enabled: boolean, thresholdPct: number): RowFeedback {
  return {
    tone: "ok",
    text: enabled ? `Updated from host: threshold is ${thresholdPct}% used.` : "Updated from host: threshold is disabled.",
  };
}

function SourceThresholdCard({
  source,
  statusUpdatedAtMs,
  connected,
  refreshing,
  saving,
  highlighted,
  nowMs,
  onRefresh,
  onSave,
}: {
  source: QuotaSourceView;
  statusUpdatedAtMs: number;
  connected: boolean;
  refreshing: boolean;
  saving: boolean;
  highlighted: boolean;
  nowMs: number;
  onRefresh: (scopeKey: string) => Promise<QuotaMutationResult>;
  onSave: (scopeKey: string, enabled: boolean, thresholdPct: number) => Promise<QuotaMutationResult>;
}) {
  const [draft, setDraft] = useState<RowDraft>(() => initialDraftFor(source));
  const [feedback, setFeedback] = useState<RowFeedback | null>(null);
  const inputId = useId();
  const feedbackId = useId();
  const toggleId = useId();

  const latestHostRef = useRef({ source, updatedAtMs: statusUpdatedAtMs });
  latestHostRef.current = { source, updatedAtMs: statusUpdatedAtMs };
  const draftRef = useRef(draft);
  draftRef.current = draft;
  const draftRevRef = useRef(0);
  const pendingSubmitRevRef = useRef<number | null>(null);
  const savedClaimRef = useRef<{ enabled: boolean; thresholdPct: number } | null>(null);
  const mountedRef = useRef(true);

  const commitDraft = (next: RowDraft) => {
    draftRef.current = next;
    setDraft(next);
  };

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  // Keep clean rows synchronized when the host pushes updated thresholds or readings.
  useEffect(() => {
    if (draftRef.current.dirty) return;
    commitDraft(initialDraftFor(source));
    if (
      savedClaimRef.current !== null &&
      (savedClaimRef.current.enabled !== source.threshold.enabled ||
        savedClaimRef.current.thresholdPct !== source.threshold.thresholdPct)
    ) {
      savedClaimRef.current = null;
      setFeedback(updatedFromHostFeedback(source.threshold.enabled, source.threshold.thresholdPct));
    }
  }, [source.threshold.enabled, source.threshold.thresholdPct, source.scopeKey, source.harness, source.provider]);

  const title = sourceDisplayTitle(source);
  const measured = isMeasuredSource(source);
  const tone = quotaRingTone(source);
  const configurable = canConfigureThreshold(source);
  const hasInvalidInput = feedback?.tone === "error";
  const refreshCopy = quotaRefreshButtonCopy(source.support);

  const handleToggle = (checked: boolean) => {
    draftRevRef.current += 1;
    savedClaimRef.current = null;
    setFeedback(null);
    const prev = draftRef.current;
    const hostThreshold = latestHostRef.current.source.threshold;
    const parsed = parseThresholdInput(prev.pctText);
    const nextPctText = checked && !parsed.ok ? String(defaultThresholdPct(source)) : prev.pctText;
    const editedWhileSaving = pendingSubmitRevRef.current !== null && draftRevRef.current !== pendingSubmitRevRef.current;
    commitDraft({
      enabled: checked,
      pctText: nextPctText,
      dirty: editedWhileSaving || checked !== hostThreshold.enabled || nextPctText.trim() !== String(hostThreshold.thresholdPct),
    });
  };

  const handlePctChange = (value: string) => {
    draftRevRef.current += 1;
    savedClaimRef.current = null;
    setFeedback(null);
    const prev = draftRef.current;
    const hostThreshold = latestHostRef.current.source.threshold;
    const editedWhileSaving = pendingSubmitRevRef.current !== null && draftRevRef.current !== pendingSubmitRevRef.current;
    commitDraft({
      ...prev,
      pctText: value,
      dirty: editedWhileSaving || prev.enabled !== hostThreshold.enabled || value.trim() !== String(hostThreshold.thresholdPct),
    });
  };

  const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!connected || saving) return;
    const parsed = parseThresholdInput(draftRef.current.pctText);
    if (!parsed.ok) {
      savedClaimRef.current = null;
      setFeedback({ tone: "error", text: parsed.error });
      return;
    }
    const submittedEnabled = draftRef.current.enabled;
    const submittedPct = parsed.value;
    const submittedRev = draftRevRef.current;
    pendingSubmitRevRef.current = submittedRev;
    savedClaimRef.current = null;
    setFeedback(null);

    const result = await onSave(source.scopeKey, submittedEnabled, submittedPct);
    if (pendingSubmitRevRef.current === submittedRev) {
      pendingSubmitRevRef.current = null;
    }
    if (!mountedRef.current) return;

    if (!result.ok) {
      setFeedback({ tone: "error", text: `Not saved: ${result.error ?? "request failed"}` });
      return;
    }

    const host = latestHostRef.current;
    const superseded = result.view !== undefined && host.updatedAtMs > result.view.updatedAtMs;
    const responseSource = result.view?.sources.find((one) => one.scopeKey === source.scopeKey);
    const canonical = superseded ? host.source : (responseSource ?? host.source);
    const canonicalThreshold = canonical.threshold;

    // Preserve any newer edits the user made while the save was in flight.
    if (draftRevRef.current !== submittedRev) {
      const current = draftRef.current;
      const stillDirty =
        current.enabled !== canonicalThreshold.enabled ||
        current.pctText.trim() !== String(canonicalThreshold.thresholdPct);
      commitDraft({ ...current, dirty: stillDirty });
      if (stillDirty) {
        setFeedback({ tone: "ok", text: "Earlier save finished; your newer edits are not saved yet." });
      } else {
        savedClaimRef.current = { enabled: canonicalThreshold.enabled, thresholdPct: canonicalThreshold.thresholdPct };
        setFeedback(
          superseded
            ? updatedFromHostFeedback(canonicalThreshold.enabled, canonicalThreshold.thresholdPct)
            : {
                tone: "ok",
                text: canonicalThreshold.enabled
                  ? `Saved: pauses new assignments at ${canonicalThreshold.thresholdPct}% used.`
                  : "Saved: threshold disabled.",
              },
        );
      }
      return;
    }

    commitDraft(initialDraftFor(canonical));
    const differsFromSubmitted =
      superseded || canonicalThreshold.enabled !== submittedEnabled || canonicalThreshold.thresholdPct !== submittedPct;
    if (differsFromSubmitted) {
      savedClaimRef.current = null;
      setFeedback(updatedFromHostFeedback(canonicalThreshold.enabled, canonicalThreshold.thresholdPct));
    } else {
      savedClaimRef.current = { enabled: canonicalThreshold.enabled, thresholdPct: canonicalThreshold.thresholdPct };
      setFeedback({
        tone: "ok",
        text: canonicalThreshold.enabled
          ? `Saved: pauses new assignments at ${canonicalThreshold.thresholdPct}% used.`
          : "Saved: threshold disabled.",
      });
    }
  };

  const handleRefresh = async () => {
    setFeedback(null);
    const result = await onRefresh(source.scopeKey);
    if (!mountedRef.current) return;
    if (!result.ok && result.error) {
      const prefix = source.support === "passiveLive" ? "Check failed" : "Refresh failed";
      setFeedback({ tone: "error", text: `${prefix}: ${result.error}` });
    }
  };

  return (
    <article
      className="quota-source-card"
      data-scope={source.scopeKey}
      data-provider={source.provider}
      data-at-threshold={source.atThreshold ? "true" : undefined}
      data-highlighted={highlighted ? "true" : undefined}
    >
      <div className="quota-source-top">
        <div className="quota-source-id">
          <ProviderGlyph provider={source.provider} />
          <h4 className="quota-source-name">{source.label}</h4>
          {source.profileLabel ? <span className="quota-source-profile">{source.profileLabel}</span> : null}
        </div>
        <div className="quota-source-meta">
          <span className="quota-billing-badge" data-billing={source.billingMode}>
            {billingModeLabel(source.billingMode)}
          </span>
          <span className="quota-support-badge" data-support={source.support}>
            {supportKindLabel(source.support)}
          </span>
          {source.canRefresh ? (
            <button
              type="button"
              className="quiet-button"
              title={refreshCopy.title}
              disabled={!connected || refreshing}
              onClick={() => void handleRefresh()}
            >
              {refreshing ? refreshCopy.busyLabel : refreshCopy.idleLabel}
            </button>
          ) : null}
        </div>
      </div>

      <div className="quota-source-reading">
        <span className="quota-source-pct" data-tone={tone}>
          {measured ? `${formatUsedPct(source.usedPct)} used` : source.status === "unsupported" ? "Unsupported" : "Unknown"}
        </span>
        {source.atThreshold ? (
          <span className="quota-state-pill" data-state="at-threshold">
            <span className="quota-state-mark quota-state-mark-pause" aria-hidden="true" />
            Paused at limit
          </span>
        ) : null}
        {source.freshness === "stale" ? (
          <span className="quota-state-pill" data-state="stale">
            <span className="quota-state-mark quota-state-mark-stale" aria-hidden="true" />
            Stale
          </span>
        ) : null}
        <span className="quota-source-freshness">{freshnessSummary(source, nowMs)}</span>
      </div>

      {source.windows.length > 0 ? (
        <div className="quota-source-windows">
          {source.windows.map((win) => {
            const reset = win.resetsAtMs !== undefined ? clockTime(win.resetsAtMs, nowMs).text : null;
            return (
              <span key={win.id}>
                {win.label}: {formatUsedPct(win.usedPct)} used{reset ? ` · resets ${reset}` : ""}
              </span>
            );
          })}
        </div>
      ) : null}

      {source.detail ? <p className="quota-source-detail">{source.detail}</p> : null}

      {configurable ? (
        <form className="quota-threshold-form" noValidate onSubmit={(event) => void handleSubmit(event)}>
          <label className="quota-toggle-label" htmlFor={toggleId}>
            <input
              id={toggleId}
              type="checkbox"
              checked={draft.enabled}
              disabled={!connected}
              onChange={(event) => handleToggle(event.target.checked)}
            />
            <span>{draft.enabled ? "Enabled" : "Off"}</span>
            <span className="visually-hidden"> quota threshold for {title}</span>
          </label>

          <label className="quota-pct-field" htmlFor={inputId}>
            <span>Threshold (% used)</span>
            <span className="visually-hidden"> for {title}</span>
            <input
              id={inputId}
              className="quota-pct-input"
              type="number"
              inputMode="numeric"
              min={1}
              max={99}
              step={1}
              value={draft.pctText}
              disabled={!connected}
              aria-invalid={hasInvalidInput ? "true" : undefined}
              aria-describedby={feedback ? feedbackId : undefined}
              onChange={(event) => handlePctChange(event.target.value)}
            />
          </label>

          <div className="quota-threshold-actions">
            <button type="submit" className="quiet-button" disabled={!connected || saving}>
              {saving ? "Saving…" : "Save"}
            </button>
          </div>

          {feedback ? (
            <p
              id={feedbackId}
              className="quota-threshold-feedback"
              data-tone={feedback.tone}
              role={feedback.tone === "error" ? "alert" : "status"}
            >
              {feedback.text}
            </p>
          ) : null}
        </form>
      ) : (
        <>
          <p className="quota-unsupported-note">
            {isPlaceholderQuotaScope(source.scopeKey)
              ? "Waiting for a verified subscription account before quota thresholds can be configured for this source."
              : isApiKeyBilling(source.billingMode)
                ? "API key billing does not expose a verified shared spending budget, so threshold controls are unavailable for this source."
                : "This source does not supply verified quota measurements, so threshold controls are unavailable."}
          </p>
          {feedback ? (
            <p
              id={feedbackId}
              className="quota-threshold-feedback"
              data-tone={feedback.tone}
              role={feedback.tone === "error" ? "alert" : "status"}
            >
              {feedback.text}
            </p>
          ) : null}
        </>
      )}
    </article>
  );
}

/**
 * Settings → Quota: per-source reserve threshold configuration (disabled by default) and the
 * read-only 6-harness capability matrix.
 */
export function QuotaSection({
  bridge,
  supported,
  connected = true,
  hostLabel,
  quota: sharedQuota,
  focusScope,
  onOpenMachineSettings,
  onSaid,
  onSaveState,
}: {
  bridge: Bridge;
  supported: boolean;
  connected?: boolean | undefined;
  hostLabel: string;
  /** Shared live host hook from App.tsx when mounted inside the main shell. */
  quota?: QuotaStatusState | undefined;
  focusScope?: string | undefined;
  onOpenMachineSettings?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onSaveState?: ((state: SaveState) => void) | undefined;
}) {
  const ownQuota = useQuotaStatus({
    bridge,
    supported: sharedQuota === undefined && supported,
    since: connected ? 1 : null,
    scope: `settings:${hostLabel}`,
  });
  const quota = sharedQuota ?? ownQuota;
  const activeSavesRef = useRef(0);
  const latestStatusRef = useRef(quota.status);
  latestStatusRef.current = quota.status;

  const handleSave = async (scopeKey: string, enabled: boolean, thresholdPct: number): Promise<QuotaMutationResult> => {
    activeSavesRef.current += 1;
    onSaveState?.("saving");
    const result = await quota.setThreshold(scopeKey, enabled, thresholdPct);
    activeSavesRef.current = Math.max(0, activeSavesRef.current - 1);
    if (activeSavesRef.current === 0) {
      onSaveState?.(result.ok ? "idle" : "refused");
    }
    if (result.ok) {
      const latest = latestStatusRef.current;
      const superseded = latest !== null && result.view !== undefined && latest.updatedAtMs > result.view.updatedAtMs;
      const canonicalView = superseded ? latest : (result.view ?? latest);
      const source = canonicalView?.sources.find((one) => one.scopeKey === scopeKey);
      const name = source ? sourceDisplayTitle(source) : scopeKey;
      const effEnabled = source?.threshold.enabled ?? enabled;
      const effPct = source?.threshold.thresholdPct ?? thresholdPct;
      if (superseded || effEnabled !== enabled || effPct !== thresholdPct) {
        onSaid?.(
          effEnabled
            ? `Updated quota threshold for ${name} from host: ${effPct}% used.`
            : `Updated quota threshold for ${name} from host: disabled.`,
        );
      } else {
        onSaid?.(enabled ? `Saved quota threshold for ${name}: ${thresholdPct}% used.` : `Disabled quota threshold for ${name}.`);
      }
    }
    return result;
  };

  if (!supported) {
    return (
      <div className="settings-panel">
        <div className="settings-state">
          <h3>This host is too old for quota thresholds</h3>
          <p className="dialog-help">
            The host on {hostLabel} does not support quota thresholds yet. Update it, then open App settings again.
          </p>
          {onOpenMachineSettings ? (
            <button type="button" className="quiet-button" onClick={onOpenMachineSettings}>
              Machine settings…
            </button>
          ) : null}
        </div>
      </div>
    );
  }

  if (quota.status === null) {
    return (
      <div className="settings-panel">
        {quota.error === null ? (
          <div className="settings-state" role="status">
            <p className="dialog-help">Reading quota status from {hostLabel}…</p>
          </div>
        ) : (
          <div className="settings-state">
            <h3>Quota status could not be read</h3>
            <p className="dialog-refusal" role="alert">
              {quota.error}
            </p>
            <button type="button" className="quiet-button" onClick={quota.reload}>
              Try again
            </button>
          </div>
        )}
      </div>
    );
  }

  const { sources, capabilities } = quota.status;
  const anyRefreshable = sources.some((source) => source.canRefresh && source.support === "activePoll");
  const refreshAllDisabled =
    !connected ||
    quota.refreshingScopes.has("*") ||
    sources.some((source) => source.support === "activePoll" && quota.refreshingScopes.has(source.scopeKey));
  const nowMs = Date.now();

  return (
    <div className="settings-panel">
      <div className="settings-panel-body">
        <div className="quota-section">
          <div className="quota-section-head">
            <div className="quota-section-intro">
              <h3 className="settings-panel-title">Quota</h3>
              <p>
                Pause new team assignments when a verified quota source reaches your % used threshold. Running tasks,
                sessions, and dependencies continue uninterrupted. Thresholds start disabled.
              </p>
            </div>
            {anyRefreshable ? (
              <button
                type="button"
                className="quiet-button"
                disabled={refreshAllDisabled}
                onClick={() => void quota.refresh()}
              >
                {quota.refreshingScopes.has("*") ? "Refreshing…" : "Refresh all"}
              </button>
            ) : null}
          </div>

          <div className="quota-sources-list">
            {sources.length === 0 ? (
              <p className="quota-empty">
                No verified quota sources detected on {hostLabel} yet. Supported harnesses appear here once a verified
                usage scope is reported.
              </p>
            ) : (
              sources.map((source) => (
                <SourceThresholdCard
                  key={source.scopeKey}
                  source={source}
                  statusUpdatedAtMs={quota.status!.updatedAtMs}
                  connected={connected}
                  refreshing={isQuotaSourceRefreshing(source, quota.refreshingScopes)}
                  saving={quota.savingScope === source.scopeKey}
                  highlighted={focusScope === source.scopeKey}
                  nowMs={nowMs}
                  onRefresh={quota.refresh}
                  onSave={handleSave}
                />
              ))
            )}
          </div>

          {capabilities.length > 0 ? (
            <section className="quota-matrix-wrap" aria-labelledby="quota-matrix-title">
              <h4 id="quota-matrix-title" className="quota-matrix-heading">
                Harness capabilities
              </h4>
              <div className="quota-matrix-scroll">
                <table className="quota-matrix">
                  <caption>Quota measurement capability matrix across supported harnesses</caption>
                  <thead>
                    <tr>
                      <th scope="col">Harness</th>
                      <th scope="col">Support</th>
                      <th scope="col">Source</th>
                      <th scope="col">Account modes</th>
                      <th scope="col">Windows</th>
                      <th scope="col">Freshness rule</th>
                    </tr>
                  </thead>
                  <tbody>
                    {capabilities.map((cap) => (
                      <tr key={cap.harness} data-harness={cap.harness}>
                        <th scope="row">{cap.displayName}</th>
                        <td>
                          <span className="quota-support-badge" data-support={cap.support}>
                            {supportKindLabel(cap.support)}
                          </span>
                        </td>
                        <td>{cap.source}</td>
                        <td>{cap.accountModes}</td>
                        <td>{cap.windows}</td>
                        <td>{cap.freshnessRule}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          ) : null}
        </div>
      </div>
    </div>
  );
}
