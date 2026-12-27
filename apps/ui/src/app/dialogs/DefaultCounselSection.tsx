import { useEffect, useMemo, useRef, useState } from "react";
import type { DefaultCounsel } from "../../bindings/DefaultCounsel";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { type CounselDrafts, countDirtyCounsels, defaultFromDrafts, draftsFromDefault, NO_COUNSELS } from "../defaultCounsel";
import { useReadOnReconnect } from "../hooks";
import { type Own, pickWaits, useModels } from "../models";
import { capitalize, COUNSEL_CAP } from "../projectForms";
import type { SaveState } from "./CapabilitiesSection";
import { ConsensusPrivacyNote, CounselDraftsEditor, labelledDrafts } from "./CounselDraftsEditor";
import { useHarnesses } from "./MemberFields";

/**
 * Settings → Default Counsel & Consensus: the Counsels and the Consensus Coordinator the New
 * project form starts with on this host. Saving it changes no project already there: Project
 * settings adds the seats one lacks, when the person asks.
 */
export function DefaultCounselSection({
  bridge,
  connected,
  hostLabel,
  onDirtyCount,
  onSaveState,
  onSaid,
}: {
  bridge: Bridge;
  connected: boolean;
  hostLabel: string;
  onDirtyCount: (count: number) => void;
  onSaveState: (state: SaveState) => void;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge, connected);
  const models = useModels(bridge, harnesses);
  const [phase, setPhase] = useState<"loading" | "ready" | "failed">("loading");
  const [problem, setProblem] = useState<string | null>(null);
  const [saved, setSaved] = useState<DefaultCounsel | null>(null);
  const [drafts, setDrafts] = useState<CounselDrafts>(NO_COUNSELS);
  /** Counts up as the form is filled from what is saved: its fields start afresh. */
  const [filled, setFilled] = useState(0);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [justSaved, setJustSaved] = useState(false);
  const [asked, setAsked] = useState(0);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  const fill = (config: DefaultCounsel | null) => {
    setSaved(config);
    setDrafts(draftsFromDefault(config));
    setFilled((n) => n + 1);
  };

  useEffect(() => {
    let alive = true;
    setPhase("loading");
    setProblem(null);
    void ask(bridge, null, { call: "defaultCounselGet" }).then((answer) => {
      if (!alive) return;
      if (answer.ok && answer.reply.reply === "defaultCounsel") {
        fill(answer.reply.config);
        setPhase("ready");
      } else {
        setProblem(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
        setPhase("failed");
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge, asked]);
  const readAgain = () => setAsked((n) => n + 1);
  useReadOnReconnect(connected, phase === "ready", readAgain);

  const ready = phase === "ready";
  const dirty = useMemo(() => (ready ? countDirtyCounsels(saved, drafts) : 0), [ready, saved, drafts]);
  useEffect(() => onDirtyCount(dirty), [dirty, onDirtyCount]);
  useEffect(() => onSaveState(busy ? "saving" : refusal !== null ? "refused" : "idle"), [busy, refusal, onSaveState]);

  const waits = useMemo(() => {
    if (!ready) return null;
    // What is saved already is saved again as it is, whatever its harness lists now.
    const kept = labelledDrafts(draftsFromDefault(saved)).map(({ draft }) => draft);
    for (const { about, draft } of labelledDrafts(drafts)) {
      if (draft.name.trim() === "") return `Name ${about}.`;
      if (draft.harness === "") return `Choose a harness for ${about}.`;
      const own: Own = kept.find((one) => one.harness === draft.harness && one.model === draft.model && one.effort === draft.effort) ?? null;
      const why = pickWaits(draft, models.reads[draft.harness], own);
      if (why) return `${capitalize(about)}: ${why}`;
    }
    return null;
  }, [ready, saved, drafts, models.reads]);

  const canSave = ready && connected && !busy && dirty > 0 && waits === null;

  const save = async () => {
    if (!canSave) return;
    setBusy(true);
    setRefusal(null);
    const answer = await ask(bridge, null, { call: "defaultCounselSet", config: defaultFromDrafts(drafts) });
    if (!mounted.current) return;
    setBusy(false);
    if (!answer.ok || answer.reply.reply !== "defaultCounsel") {
      setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
      return;
    }
    fill(answer.reply.config);
    setJustSaved(true);
    onSaid?.("Saved default Counsel & Consensus.");
  };

  return (
    <div
      className="settings-panel"
      onKeyDown={(event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
          event.preventDefault();
          void save();
        }
      }}
    >
      {phase === "loading" ? (
        <div className="settings-state" role="status">
          <p className="dialog-help">Reading the default Counsel of {hostLabel}…</p>
        </div>
      ) : phase === "failed" ? (
        <div className="settings-state">
          <h3>The default Counsel could not be read</h3>
          <p className="dialog-refusal" role="alert">
            {problem}
          </p>
          <button type="button" className="quiet-button" onClick={readAgain}>
            Try again
          </button>
        </div>
      ) : (
        <div className="settings-panel-body dialog-form default-team-body">
          <header className="default-team-head">
            <h3 className="settings-panel-title">Default Counsel & Consensus</h3>
            <p className="dialog-help">
              Up to {COUNSEL_CAP} Counsels and an optional Consensus Coordinator for new projects on {hostLabel}.{" "}
              Pre-fills New project, and can be applied to missing seats in Thread settings.{" "}
              <strong>Saving never changes existing projects.</strong>
            </p>
          </header>
          <fieldset className="default-team-fieldset" disabled={busy}>
            <legend className="visually-hidden">Default Counsels and Consensus Coordinator</legend>
            <div className="leadership-grid leadership-grid-edit">
              <CounselDraftsEditor
                key={filled}
                drafts={drafts}
                onChange={(update) => {
                  setDrafts(update);
                  setRefusal(null);
                }}
                harnesses={harnesses}
                models={models}
                coordinatorNamed={false}
              />
            </div>
          </fieldset>
          {drafts.coordinator ? <ConsensusPrivacyNote /> : null}
          {harnessProblem ? (
            <p className="dialog-refusal" role="alert">
              {harnessProblem}
            </p>
          ) : null}
        </div>
      )}

      <footer className="settings-foot">
        <div className="settings-foot-status">
          {refusal ? (
            <p className="dialog-refusal" role="alert">
              Not saved: {refusal}
            </p>
          ) : null}
          {!connected ? (
            <p className="dialog-note">
              Not connected to the host.{dirty > 0 ? " Your changes are kept here until it is back." : " Nothing can be saved until it is back."}
            </p>
          ) : null}
          {waits ? (
            <p className="dialog-note model-wait" role="status">
              {waits}
            </p>
          ) : ready && connected && !refusal ? (
            <p className="dialog-note" role="status" data-unsaved={dirty > 0 ? "true" : undefined}>
              {dirty > 0
                ? `${dirty} ${dirty === 1 ? "change" : "changes"} not saved yet.`
                : justSaved
                  ? "Saved for new projects. No existing project was changed."
                  : saved === null
                    ? "No default Counsel saved on this host yet."
                    : "No unsaved changes."}
            </p>
          ) : null}
        </div>
        <div className="settings-foot-actions">
          <button
            type="button"
            className="quiet-button"
            disabled={!ready || busy || dirty === 0}
            onClick={() => {
              fill(saved);
              setRefusal(null);
            }}
          >
            Discard
          </button>
          <button type="button" className="primary-button" title="Save default Counsel & Consensus (Ctrl/⌘ S)" disabled={!canSave} onClick={() => void save()}>
            {busy ? "Saving…" : "Save"}
          </button>
        </div>
      </footer>
    </div>
  );
}
