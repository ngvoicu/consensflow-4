import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import type { MemberSpec } from "../../bindings/MemberSpec";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import {
  countDirtyDefaultSlots,
  draftSlotsFromSpecs,
  revalidateDraftSlots,
  specsFromDraftSlots,
} from "../defaultTeam";
import { useReadOnReconnect } from "../hooks";
import { type Own, pickWaits, useModels } from "../models";
import { capitalize, slotRoleOf } from "../projectForms";
import { slotWords } from "../SlotGrid";
import type { SaveState } from "./CapabilitiesSection";
import { useHarnesses } from "./MemberFields";
import { type DraftSlot, TeamSlotsEditor } from "./TeamSlotsEditor";

interface SavedNotice {
  firstSave: boolean;
  updatedProjects: string[];
}

/**
 * Settings → Default team: host-wide 7-role × 4-tier team blueprint using the same `1..=5` per-slot
 * `TeamSlotsEditor` as New Project and Project Settings.
 *
 * First save sets this host's baseline without modifying existing projects. Later saves atomically
 * update matching slots across projects on this host; customized slots stay untouched, and any
 * blocker (such as removing a busy member) refuses the entire save and lists every blocker.
 */
export function DefaultTeamSection({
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
  onDirtyCount?: ((count: number) => void) | undefined;
  onSaveState?: ((state: SaveState) => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge, connected);
  const models = useModels(bridge, harnesses);
  const [phase, setPhase] = useState<"loading" | "ready" | "failed">("loading");
  const [problem, setProblem] = useState<string | null>(null);
  const [savedMembers, setSavedMembers] = useState<MemberSpec[] | null>(null);
  const [revision, setRevision] = useState<string | null>(null);
  const [slots, setSlots] = useState<DraftSlot[]>([]);
  const slotsRef = useRef(slots);
  slotsRef.current = slots;
  const [revalidationNotes, setRevalidationNotes] = useState<string[]>([]);
  const [editorResetKey, setEditorResetKey] = useState(0);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [savedNotice, setSavedNotice] = useState<SavedNotice | null>(null);
  const [asked, setAsked] = useState(0);

  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  const onDirtyCountRef = useRef(onDirtyCount);
  onDirtyCountRef.current = onDirtyCount;
  const onSaveStateRef = useRef(onSaveState);
  onSaveStateRef.current = onSaveState;
  const onSaidRef = useRef(onSaid);
  onSaidRef.current = onSaid;

  useEffect(() => {
    let alive = true;
    setPhase("loading");
    setProblem(null);
    setRefusal(null);
    setSavedNotice(null);
    setRevalidationNotes([]);
    void ask(bridge, null, { call: "defaultTeamGet" }).then((answer) => {
      if (!alive) return;
      if (answer.ok && answer.reply.reply === "defaultTeam") {
        const loaded = answer.reply.members;
        setSavedMembers(loaded);
        setRevision(answer.reply.revision);
        const drafted = draftSlotsFromSpecs(loaded ?? []);
        slotsRef.current = drafted;
        setSlots(drafted);
        setEditorResetKey((n) => n + 1);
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

  // Stamp fresh model-list `read` tokens onto loaded/unchanged slots when model listings arrive.
  useEffect(() => {
    if (phase !== "ready") return;
    const checked = revalidateDraftSlots(slotsRef.current, models.reads);
    if (!checked) return;
    slotsRef.current = checked.slots;
    setSlots(checked.slots);
    if (checked.notes.length > 0) {
      setRevalidationNotes((was) => [...new Set([...was, ...checked.notes])]);
    }
  }, [phase, editorResetKey, models.reads]);

  const dirtyCount = useMemo(
    () => (phase === "ready" ? countDirtyDefaultSlots(savedMembers, slots) : 0),
    [phase, savedMembers, slots],
  );

  useEffect(() => {
    onDirtyCountRef.current?.(dirtyCount);
  }, [dirtyCount]);

  useEffect(() => {
    onSaveStateRef.current?.(busy ? "saving" : refusal !== null ? "refused" : "idle");
  }, [busy, refusal]);

  const updateSlots = useCallback<typeof setSlots>((next) => {
    setSlots(next);
    setRefusal(null);
    setSavedNotice(null);
  }, []);

  const waits = useMemo(() => {
    if (phase !== "ready") return null;
    for (const entry of slots) {
      const slot = slotWords(entry.draft.role, entry.draft.tier === "" ? null : entry.draft.tier);
      if (entry.draft.harness === "") {
        return `Choose a harness for ${slot}.`;
      }
      const matchesSaved = (savedMembers ?? []).some(
        (spec) =>
          slotRoleOf(spec.role) === entry.draft.role &&
          (spec.tier ?? "standard") === (entry.draft.tier || "standard") &&
          spec.harness === entry.draft.harness &&
          (spec.model ?? "") === entry.draft.model &&
          (spec.effort ?? "") === entry.draft.effort,
      );
      const own: Own = matchesSaved
        ? { harness: entry.draft.harness, model: entry.draft.model, effort: entry.draft.effort, read: null }
        : null;
      const why = pickWaits(entry.draft, models.reads[entry.draft.harness], own);
      if (why) {
        return `${capitalize(slot)}: ${why}`;
      }
    }
    return null;
  }, [phase, slots, savedMembers, models.reads]);

  const ready = phase === "ready";
  const canSave = ready && connected && !busy && dirtyCount > 0 && waits === null;

  const discard = () => {
    if (!ready || busy || dirtyCount === 0) return;
    const drafted = draftSlotsFromSpecs(savedMembers ?? []);
    slotsRef.current = drafted;
    setSlots(drafted);
    setEditorResetKey((n) => n + 1);
    setRefusal(null);
    setSavedNotice(null);
    setRevalidationNotes([]);
  };

  const save = async () => {
    if (!canSave) return;
    const wasFirstSave = savedMembers === null;
    const members = specsFromDraftSlots(slots);
    setBusy(true);
    setRefusal(null);
    setSavedNotice(null);
    onSaveStateRef.current?.("saving");
    const answer = await ask(bridge, null, {
      call: "defaultTeamSet",
      expected_revision: revision,
      members,
    });
    if (!mountedRef.current) return;
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      onSaveStateRef.current?.("refused");
      return;
    }
    if (answer.reply.reply !== "defaultTeamSaved") {
      setRefusal(`the host answered ${answer.reply.reply}`);
      onSaveStateRef.current?.("refused");
      return;
    }
    setSavedMembers(answer.reply.members);
    setRevision(answer.reply.revision);
    const drafted = draftSlotsFromSpecs(answer.reply.members);
    slotsRef.current = drafted;
    setSlots(drafted);
    setEditorResetKey((n) => n + 1);
    setRevalidationNotes([]);
    const notice: SavedNotice = {
      firstSave: wasFirstSave,
      updatedProjects: answer.reply.updated_projects,
    };
    setSavedNotice(notice);
    onSaveStateRef.current?.("idle");
    onDirtyCountRef.current?.(0);
    if (wasFirstSave) {
      onSaidRef.current?.(`Saved default team baseline for ${hostLabel}.`);
    } else if (answer.reply.updated_projects.length > 0) {
      const n = answer.reply.updated_projects.length;
      onSaidRef.current?.(`Saved default team and updated ${n} ${n === 1 ? "project" : "projects"}.`);
    } else {
      onSaidRef.current?.("Saved default team.");
    }
  };

  return (
    <div
      className="settings-panel"
      onKeyDown={(event) => {
        if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
          event.preventDefault();
          if (canSave) {
            void save();
          }
        }
      }}
    >
      {phase === "loading" ? (
        <div className="settings-state" role="status">
          <p className="dialog-help">Reading the default team of {hostLabel}…</p>
        </div>
      ) : phase === "failed" ? (
        <div className="settings-state">
          <h3>The default team could not be read</h3>
          <p className="dialog-refusal" role="alert">
            {problem}
          </p>
          <button type="button" className="quiet-button" onClick={readAgain}>
            Try again
          </button>
        </div>
      ) : (
        <div className="settings-panel-body default-team-body">
          <header className="default-team-head">
            <h3 className="settings-panel-title">Default team</h3>
            <p className="dialog-help">
              {savedMembers === null
                ? `Prefills team slots for new projects on ${hostLabel} (Chief and Counsel stay per project). Your first save sets this host's baseline and touches no existing projects; later saves atomically update matching slots across projects on this host while leaving customized slots untouched.`
                : `Prefills team slots for new projects on ${hostLabel} (Chief and Counsel stay per project). Saving atomically updates matching slots across projects on this host; customized slots stay untouched, and if any project has a blocker (such as removing a busy member), the whole save is refused and every blocker is listed.`}
            </p>
          </header>
          <fieldset className="default-team-fieldset" disabled={busy}>
            <legend className="visually-hidden">Default team slots</legend>
            <TeamSlotsEditor
              key={editorResetKey}
              mode="draft"
              slots={slots}
              onSlotsChange={updateSlots}
              harnesses={harnesses}
              models={models}
              showNames={false}
              cardState=""
              hireLabel="Add"
            />
          </fieldset>
          {revalidationNotes.length > 0 ? (
            <p className="dialog-note" role="status" data-tone="pending">
              {revalidationNotes.join(" ")}
            </p>
          ) : null}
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
            <div className="default-team-refusal-row">
              <p className="dialog-refusal default-team-refusal" role="alert">
                {refusal}
              </p>
              <button
                type="button"
                className="link-button"
                disabled={busy}
                onClick={readAgain}
              >
                Reload saved team
              </button>
            </div>
          ) : null}
          {!connected ? (
            <p className="dialog-note">
              Not connected to the host.
              {dirtyCount > 0 ? " Your changes are kept here until it is back." : " Nothing can be saved until it is back."}
            </p>
          ) : null}
          {waits ? (
            <p className="dialog-note model-wait" role="status">
              {waits}
            </p>
          ) : null}
          {savedNotice && dirtyCount === 0 && !refusal ? (
            <div className="rules-saved" role="status">
              <strong>Saved default team.</strong>{" "}
              {savedNotice.firstSave ? (
                `Baseline set for ${hostLabel}; no existing projects were changed.`
              ) : savedNotice.updatedProjects.length > 0 ? (
                <>
                  Updated matching slots in {savedNotice.updatedProjects.length}{" "}
                  {savedNotice.updatedProjects.length === 1 ? "project" : "projects"}:{" "}
                  <span className="rules-seats">
                    {savedNotice.updatedProjects.map((slug) => (
                      <code key={slug} className="rules-seat">
                        {slug}
                      </code>
                    ))}
                  </span>
                </>
              ) : (
                "No existing projects needed matching-slot updates."
              )}
            </div>
          ) : ready && !refusal && !waits && connected ? (
            <p className="dialog-note" data-unsaved={dirtyCount > 0 ? "true" : undefined}>
              {dirtyCount > 0
                ? `${dirtyCount} ${dirtyCount === 1 ? "slot" : "slots"} changed, not saved yet.`
                : savedMembers === null
                  ? "No default team saved on this host yet."
                  : "No unsaved changes."}
            </p>
          ) : null}
        </div>
        <div className="settings-foot-actions">
          <button type="button" className="quiet-button" disabled={!ready || busy || dirtyCount === 0} onClick={discard}>
            Discard
          </button>
          <button
            type="button"
            className="primary-button"
            title="Save default team (Ctrl/⌘ S)"
            disabled={!canSave}
            onClick={() => void save()}
          >
            {busy ? "Saving…" : "Save"}
          </button>
        </div>
      </footer>
    </div>
  );
}
