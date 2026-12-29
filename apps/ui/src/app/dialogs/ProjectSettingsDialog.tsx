import { useEffect, useMemo, useRef, useState } from "react";
import type { BoardCall } from "../../bindings/BoardCall";
import type { BoardView } from "../../bindings/BoardView";
import type { DefaultCounsel } from "../../bindings/DefaultCounsel";
import type { MemberSpec } from "../../bindings/MemberSpec";
import type { MemberView } from "../../bindings/MemberView";
import type { ProjectView } from "../../bindings/ProjectView";
import type { TeamSlot } from "../../bindings/TeamSlot";
import type { Tier } from "../../bindings/Tier";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { splitCounsels } from "../consensus";
import { type MissingCounsel, missingFromDefaultCounsel, nextCoordinatorName } from "../defaultCounsel";
import { defaultSlotPreview, differingSlotSet, slotKey } from "../defaultTeam";
import { type Own, pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import {
  capitalize,
  COUNSEL_CAP,
  draftOf,
  emptyDraft,
  formatRunsOn,
  listed,
  type MemberDraft,
  nextCounselName,
  parentPeersInFolder,
  projectsNamed,
  projectTitle,
  sessionIdProblem,
  SLOT_INSTANCES_MOST,
  SLOT_ROLES,
  type SlotRole,
  slotRoleOf,
  specOf,
  TIERS,
  trimmedSessionId,
} from "../projectForms";
import { slotWords } from "../SlotGrid";
import { changeStarts, type MoveWords, restartPending, stoppedOrStartedBut, switchOutcomeWords, tryAgainWords } from "../words";
import { ConsensusPrivacyNote, COORDINATOR_HELP, InConsensus } from "./CounselDraftsEditor";
import type { SaveState } from "./CapabilitiesSection";
import { useHarnesses, useResetOnHostChange } from "./MemberFields";
import { RulesSection } from "./RulesSection";
import { LeaveStrip, SettingsTabs, useLeaving } from "./settingsParts";
import { SlotMemberForm } from "./SlotMemberForm";
import { canSwitchMember, SwitchDialog } from "./SwitchDialog";
import {
  type LiveSlotEditorState,
  liveSlotEditorFor,
  type LiveSlotSubmit,
  memberStatusText,
  TeamSlotsEditor,
} from "./TeamSlotsEditor";

interface OpenLeaderEditor {
  member: string | null;
  role: "chief" | "counsel";
  /** The Consensus Coordinator: a Counsel with that mark. */
  coordinator?: boolean;
  /** Whether a newly hired Counsel starts included in Consensus (defaults on when a Coordinator exists). */
  inConsensus?: boolean;
  draft: MemberDraft;
}

type ApplyDefaultConfirm =
  | { kind: "team" }
  | { kind: "slot"; role: SlotRole; tier: Tier; occupiedCount: number; clearsSlot: boolean };

/** What the Leadership section says of the host's Default Counsel. */
function defaultCounselWords(saved: DefaultCounsel | null, missing: MissingCounsel): string {
  if (!saved || (saved.coordinator === null && saved.counsels.length === 0)) {
    return "No default Counsel & Consensus saved in App settings yet.";
  }
  const at = (names: readonly string[]) => listed(names.map((name) => `@${name}`));
  const noRoom = missing.noRoom.length > 0 ? `No Counsel place is free for ${at(missing.noRoom)} from this host's default Counsel & Consensus.` : "";
  if (missing.total === 0) {
    return noRoom || "All seats from this host's default Counsel & Consensus are present.";
  }
  const count = missing.counsels.length;
  const seats = [
    ...(count > 0 ? [`${count} ${count === 1 ? "Counsel" : "Counsels"}`] : []),
    ...(missing.coordinator ? ["the Consensus Coordinator"] : []),
  ];
  // Whose private session the first Coordinator would ask is said before it is added.
  const joining = missing.joining.length > 0 ? ` Applying it also includes ${at(missing.joining)} in Consensus.` : "";
  return `This thread lacks ${listed(seats)} of this host's default Counsel & Consensus.${joining}${noRoom && ` ${noRoom}`}`;
}

/**
 * Thread settings dialog, in two sections. Team: Leadership (mandatory Chief, up to `COUNSEL_CAP`
 * Counsels and an optional Consensus Coordinator) and Team slots (`1×–5×` per role and tier across
 * all seven task-taking roles). Which Counsels take part in Consensus is asked only while there is a
 * Coordinator: without one they are independent, as ever. Rules: the thread's own, read once first
 * shown; edits not saved are asked about before the dialog closes.
 */
export function ProjectSettingsDialog({
  bridge,
  board,
  initialMember,
  projects = [],
  host,
  hostLabel,
  connected = true,
  onChanged,
  onRemove,
  onRenamed,
  onClose,
}: {
  bridge: Bridge;
  board: BoardView;
  initialMember?: string | undefined;
  /** Every project listed: those in this one's folder are named. */
  projects?: readonly ProjectView[] | undefined;
  host?: HostIdentityInfo | undefined;
  hostLabel?: string | undefined;
  /** Whether the host is reached right now. */
  connected?: boolean | undefined;
  onChanged: () => void;
  onRemove?: (() => void) | undefined;
  onRenamed?: ((from: string, to: string) => void) | undefined;
  onClose: () => void;
}) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const project = board.project;
  const sameFolderPeers = parentPeersInFolder(projects, project);
  const projectHeading = projectTitle(project, projects);
  const order = (member: MemberView) =>
    member.role === "chief"
      ? 0
      : member.role === "counsel"
        ? 1
        : 2 + SLOT_ROLES.findIndex((one) => one.role === slotRoleOf(member.role)) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const chief = members.find((member) => member.role === "chief") ?? null;
  const { coordinator, regular: counsels } = splitCounsels(members.filter((member) => member.role === "counsel"));
  const [confirmFireCounsel, setConfirmFireCounsel] = useState<string | null>(null);

  const [openSlot, setOpenSlot] = useState<LiveSlotEditorState | null>(() =>
    initialMember ? liveSlotEditorFor(members, initialMember) : null,
  );
  const [openLeader, setOpenLeader] = useState<OpenLeaderEditor | null>(null);
  const slotFormRef = useRef<HTMLFormElement>(null);
  const leaderFormRef = useRef<HTMLFormElement>(null);
  useEffect(() => {
    if (openSlot?.member) slotFormRef.current?.scrollIntoView?.({ block: "nearest" });
  }, [openSlot?.member]);

  const [busy, setBusy] = useState(false);
  const [applyingDefault, setApplyingDefault] = useState<string | null>(null);
  const [confirmApply, setConfirmApply] = useState<ApplyDefaultConfirm | null>(null);
  const applyTeamButtonRef = useRef<HTMLButtonElement>(null);
  const slotApplyButtonRefs = useRef(new Map<string, HTMLButtonElement | null>());
  const [defaultTeamState, setDefaultTeamState] = useState<"unknown" | "none" | "saved">("unknown");
  const [savedDefaultMembers, setSavedDefaultMembers] = useState<MemberSpec[] | null>(null);

  useEffect(() => {
    let alive = true;
    void ask(bridge, null, { call: "defaultTeamGet" }).then((answer) => {
      if (!alive) return;
      if (answer.ok && answer.reply.reply === "defaultTeam") {
        setSavedDefaultMembers(answer.reply.members);
        setDefaultTeamState(answer.reply.members === null ? "none" : "saved");
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge]);

  /** Undefined until the host says what it is: one that never does is offered no default. */
  const [defaultCounsel, setDefaultCounsel] = useState<DefaultCounsel | null | undefined>(undefined);
  useEffect(() => {
    let alive = true;
    setDefaultCounsel(undefined);
    void ask(bridge, null, { call: "defaultCounselGet" }).then((answer) => {
      if (!alive) return;
      if (answer.ok && answer.reply.reply === "defaultCounsel") {
        setDefaultCounsel(answer.reply.config);
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge]);
  const missing = useMemo(() => missingFromDefaultCounsel(defaultCounsel ?? null, board.members), [defaultCounsel, board.members]);

  const missingSeats = [...(missing.coordinator ? [missing.coordinator] : []), ...missing.counsels.map((one) => one.draft)]
    .map((one) => `@${one.name} (${formatRunsOn(one, { harnesses: harnesses ?? undefined, showDefaultModel: true })})`)
    .join(", ");

  // The host a run of several calls is for: null once the dialog is gone.
  const bridgeRef = useRef<Bridge | null>(bridge);
  useEffect(() => {
    bridgeRef.current = bridge;
    return () => {
      bridgeRef.current = null;
    };
  }, [bridge]);

  const differingSlots = board.defaultTeamDiffering ?? [];
  const differingKeys = useMemo(() => differingSlotSet(differingSlots), [differingSlots]);
  const differingOccupiedCount = useMemo(
    () =>
      differingSlots.filter(({ role, tier }) => {
        const sr = slotRoleOf(role);
        return sr !== null && members.some((m) => slotRoleOf(m.role) === sr && (m.tier ?? "standard") === tier);
      }).length,
    [differingSlots, members],
  );
  const showDefaultTeamControls = defaultTeamState !== "unknown" || differingSlots.length > 0;

  useEffect(() => {
    if (differingSlots.length === 0 || busy || applyingDefault !== null) {
      setConfirmApply(null);
    } else if (confirmApply?.kind === "slot" && !differingKeys.has(slotKey(confirmApply.role, confirmApply.tier))) {
      setConfirmApply(null);
    }
  }, [differingSlots.length, differingKeys, confirmApply, busy, applyingDefault]);

  const [recoveryProblem, setRecoveryProblem] = useState("");
  const changeRecovery = async (enabled: boolean) => {
    setBusy(true);
    setRecoveryProblem("");
    try {
      const result = await ask(bridge, project.slug, { call: "projectAutoQuotaRecovery", enabled });
      if (result.ok) onChanged();
      else setRecoveryProblem(result.why);
    } finally {
      setBusy(false);
    }
  };
  const [refusal, setRefusal] = useState<string | null>(null);
  const [sessionSubmitCount, setSessionSubmitCount] = useState(0);

  // Reset any in-progress Hire Counsel Session ID if the host changes.
  useResetOnHostChange(bridge, host?.hostId, hostLabel, () => {
    setOpenLeader((was) => (was?.draft.sessionId ? { ...was, draft: { ...was.draft, sessionId: "" } } : was));
    setSessionSubmitCount(0);
    setRefusal(null);
  });

  // A refusal in Team slots lands below the whole grid, far from the card that was pressed, and
  // nothing else changes: it is brought into view. (A plain test page has nothing to scroll.)
  const slotsRefusal = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    slotsRefusal.current?.scrollIntoView?.({ block: "center" });
  }, [refusal]);
  const [said, setSaid] = useState<{ where: "leadership" | "slots"; text: string; tone?: MoveWords["tone"] } | null>(null);
  // What went wrong is said below the cards, which a run of additions pushes further down.
  const saidBad = useRef<HTMLParagraphElement>(null);
  useEffect(() => {
    saidBad.current?.scrollIntoView?.({ block: "center" });
  }, [said]);

  const [pendingRetry, setPendingRetry] = useState<string | null>(null);
  const retryFor = (member: MemberView, where: "leadership" | "slots") => {
    if (project.paused || member.stopped || member.off === "starting" || restartPending(member)) return null;
    const { availability, name } = member;
    let call: Extract<BoardCall, { call: "memberRetry" | "memberStart" }>;
    if (availability.state === "blocked" && !availability.retrying && availability.actions?.includes("tryAgain")) {
      call = { call: "memberRetry", name, key: availability.key };
    } else if (availability.state === "resting" || (availability.state === "available" && member.limit?.kind === "rate" && member.limit.task)) {
      call = { call: "memberStart", name };
    } else {
      return null;
    }
    const retry = async () => {
      setPendingRetry(name);
      setRefusal(null);
      setSaid(null);
      try {
        const answer = await ask(bridge, project.slug, call);
        if (!answer.ok) {
          setSaid({ where, text: answer.why, tone: "bad" });
        } else {
          const failure = stoppedOrStartedBut(answer.reply);
          setSaid(
            failure
              ? { where, text: `@${name} ${failure}`, tone: "bad" }
              : { where, text: `Retry requested for @${name}.` },
          );
        }
        onChanged();
      } finally {
        setPendingRetry(null);
      }
    };
    return (
      <button
        type="button"
        className="quiet-button"
        aria-label={tryAgainWords(name)}
        disabled={pendingRetry !== null}
        onClick={() => void retry()}
      >
        {pendingRetry === name ? "Requesting…" : "Try again"}
      </button>
    );
  };

  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);

  const openSlotForm = (next: LiveSlotEditorState | null) => {
    setRefusal(null);
    setSaid(null);
    setSessionSubmitCount(0);
    if (next) setOpenLeader(null);
    setOpenSlot(next);
  };

  const openLeaderForm = (next: OpenLeaderEditor | null) => {
    setRefusal(null);
    setSaid(null);
    setSessionSubmitCount(0);
    if (next) setOpenSlot(null);
    setOpenLeader(next);
  };

  const reportMemberChange = (where: "leadership" | "slots", now: MemberView, renamedFrom: string | null) => {
    if (now.pendingSwitch || now.switchingTo) {
      // Its new model waits for the turn to end: until then the member is on the old one.
      const { text, tone } = switchOutcomeWords(now, undefined, { skipHistory: now.pendingSwitch?.skipHistory ?? false });
      setSaid({ where, tone, text: renamedFrom ? `Renamed @${renamedFrom} to @${now.name}. ${text}` : text });
      return;
    }
    const on = formatRunsOn(now);
    const renameNote = renamedFrom ? ` (renamed from @${renamedFrom})` : "";
    setSaid({
      where,
      text: now.restartsAtRest
        ? `Updated @${now.name}${renameNote} to ${on}; terminal will restart once its turn ends.`
        : `Updated @${now.name}${renameNote} to ${on} ${changeStarts(now)}.`,
    });
  };

  const saveSlot = async ({ member, nameCustomized, draft, names }: LiveSlotSubmit) => {
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(draft, "taking");
    if (member === null && names.length > 1) {
      const membersToAdd: MemberSpec[] = nameCustomized
        ? names.map((targetName) => ({ ...spec, name: targetName }))
        : Array.from({ length: names.length }, () => ({ ...spec, name: "" }));
      const answer = await ask(bridge, project.slug, { call: "membersAdd", members: membersToAdd });
      setBusy(false);
      if (!answer.ok) {
        setRefusal(answer.why);
        return;
      }
      if (answer.reply.reply === "members") {
        const hired = answer.reply.members;
        setSaid({ where: "slots", text: `Hired ${hired.length} instances: ${hired.map((m) => `@${m.name}`).join(", ")}.` });
      }
      setOpenSlot(null);
      onChanged();
      return;
    }
    const answer =
      member === null
        ? await ask(bridge, project.slug, { call: "memberAdd", ...spec })
        : await ask(bridge, project.slug, {
            call: "memberChange",
            name: member,
            ...(spec.name !== "" && spec.name !== member ? { new_name: spec.name } : {}),
            harness: spec.harness,
            model: spec.model,
            effort: spec.effort,
            read: spec.read,
            args: spec.args,
          });
    if (!answer.ok) {
      setBusy(false);
      setRefusal(answer.why);
      return;
    }
    const was = member !== null ? board.members.find((one) => one.name === member) : undefined;
    const effectiveName =
      member !== null && answer.reply.reply === "memberChanged" ? answer.reply.member.name : member;
    const renamedFrom = member !== null && effectiveName !== null && effectiveName !== member ? member : null;
    if (renamedFrom !== null && effectiveName !== null) {
      onRenamed?.(renamedFrom, effectiveName);
    }
    if (effectiveName !== null && was !== undefined && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: effectiveName, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        onChanged();
        return;
      }
    }
    setBusy(false);
    if (answer.reply.reply === "memberChanged") {
      reportMemberChange("slots", answer.reply.member, renamedFrom);
    } else if (answer.reply.reply === "member") {
      setSaid({ where: "slots", text: `Hired @${answer.reply.member.name}.` });
    }
    setOpenSlot(null);
    onChanged();
  };

  const editedLeader = openLeader?.member !== null ? board.members.find((m) => m.name === openLeader?.member) : undefined;
  const leaderOwn: Own = editedLeader ? draftOf(editedLeader) : null;
  const rawLeaderWaits = openLeader ? pickWaits(openLeader.draft, models.reads[openLeader.draft.harness], leaderOwn) : null;
  const leaderWaits = rawLeaderWaits ? capitalize(rawLeaderWaits) : null;

  /** Why a member just added has no terminal, where it was to have one. */
  const notStarted = (now: MemberView): string | null => (!project.paused && !now.running ? now.held : null);

  /** Brings Counsels already there into Consensus, one after another; answers what was refused. */
  const includeCounsels = async (names: readonly string[]): Promise<string[]> => {
    const refused: string[] = [];
    for (const name of names) {
      const answer = await ask(bridge, project.slug, { call: "memberConsensusSet", name, in_consensus: true });
      if (!answer.ok) refused.push(`could not include @${name}: ${answer.why}`);
    }
    return refused;
  };

  const saveLeader = async () => {
    if (!openLeader || leaderWaits) {
      return;
    }
    const hiringCounsel = openLeader.member === null && openLeader.role === "counsel" && !openLeader.coordinator;
    if (hiringCounsel && sessionIdProblem(openLeader.draft.harness, openLeader.draft.sessionId) !== null) {
      setSessionSubmitCount((count) => count + 1);
      setRefusal(null);
      leaderFormRef.current?.querySelector<HTMLInputElement>("input[data-session-id-for]")?.focus();
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(openLeader.draft, openLeader.role);
    const sessionId = hiringCounsel ? trimmedSessionId(openLeader.draft.sessionId) : undefined;
    const answer =
      openLeader.member === null
        ? await ask(bridge, project.slug, {
            call: "memberAdd",
            ...spec,
            ...(sessionId !== undefined ? { session_id: sessionId } : {}),
            ...(openLeader.coordinator ? { is_consensus_coordinator: true } : {}),
            ...(hiringCounsel && coordinator && (openLeader.inConsensus ?? true) ? { in_consensus: true } : {}),
          })
        : await ask(bridge, project.slug, {
            call: "memberChange",
            name: openLeader.member,
            ...(spec.name !== "" && spec.name !== openLeader.member ? { new_name: spec.name } : {}),
            harness: spec.harness,
            model: spec.model,
            effort: spec.effort,
            read: spec.read,
            args: spec.args,
          });
    if (!answer.ok) {
      setBusy(false);
      setRefusal(answer.why);
      return;
    }
    const notIncluded =
      openLeader.member === null && openLeader.coordinator && answer.reply.reply === "member"
        ? await includeCounsels(counsels.filter((one) => !one.inConsensus).map((one) => one.name))
        : [];
    setBusy(false);
    if (answer.reply.reply === "memberChanged") {
      reportMemberChange("leadership", answer.reply.member, null);
    } else if (answer.reply.reply === "member") {
      const now = answer.reply.member;
      const done = openLeader.coordinator ? `Added @${now.name} as Consensus Coordinator` : `Hired @${now.name}`;
      const why = now.role === "counsel" ? notStarted(now) : null;
      if (why) {
        setSaid({ where: "leadership", text: `${done}, but failed to start: ${why}`, tone: "bad" });
      } else if (notIncluded[0]) {
        setSaid({ where: "leadership", text: `${done}, but ${notIncluded[0]}`, tone: "bad" });
      } else {
        setSaid({ where: "leadership", text: `${done}.` });
      }
    }
    setOpenLeader(null);
    onChanged();
  };

  const setInConsensus = async (name: string, inConsensus: boolean) => {
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, { call: "memberConsensusSet", name, in_consensus: inConsensus });
    setBusy(false);
    if (!answer.ok) {
      setSaid({ where: "leadership", text: answer.why, tone: "bad" });
      return;
    }
    setSaid({ where: "leadership", text: inConsensus ? `@${name} takes part in Consensus.` : `@${name} is private again.` });
    onChanged();
  };

  /**
   * Adds the seats of the Default Counsel this project lacks, one after another, up to the first
   * refused. The Coordinator goes first: a Counsel can take part only in a group that is there.
   */
  const applyDefaultLeadership = async () => {
    const seats = [
      ...(missing.coordinator ? [{ draft: missing.coordinator, marks: { is_consensus_coordinator: true } }] : []),
      ...missing.counsels.map(({ draft, inConsensus }) => ({ draft, marks: inConsensus ? { in_consensus: true } : {} })),
    ];
    setApplyingDefault("leadership");
    openSlotForm(null);
    setOpenLeader(null);
    const added: string[] = [];
    const problems: string[] = [];
    let refused: string | null = null;
    for (const { draft, marks } of seats) {
      const listing = models.reads[draft.harness];
      const read = draft.model !== "" && listing?.state === "read" ? listing.read : null;
      const answer = await ask(bridge, project.slug, { call: "memberAdd", ...specOf({ ...draft, read }, "counsel"), ...marks });
      if (!answer.ok || answer.reply.reply !== "member") {
        refused = `Could not add @${draft.name}: ${answer.ok ? `the host answered ${answer.reply.reply}` : answer.why}`;
        break;
      }
      const now = answer.reply.member;
      added.push(`@${now.name}`);
      const why = notStarted(now);
      if (why) problems.push(`@${now.name} failed to start: ${why}`);
      if (draft === missing.coordinator) problems.push(...(await includeCounsels(missing.optIn)));
      if (bridgeRef.current !== bridge) break;
    }
    if (added.length > 0) onChanged();
    // Closed, or on another host now: there is no one here to tell.
    if (bridgeRef.current === null) return;
    setApplyingDefault(null);
    if (bridgeRef.current !== bridge) return;
    const done = added.length > 0 ? `Added ${listed(added)}${problems.length > 0 ? `, but ${problems.join("; ")}` : ""}` : null;
    setSaid({
      where: "leadership",
      text: refused === null ? `${done}.` : [done, refused].filter(Boolean).join(". "),
      ...(refused !== null || problems.length > 0 ? { tone: "bad" as const } : {}),
    });
  };

  const applyDefaultSlots = async (slots: TeamSlot[] | null) => {
    const key = slots === null ? "all" : slots[0] ? slotKey(slotRoleOf(slots[0].role) ?? "worker", slots[0].tier) : "all";
    setApplyingDefault(key);
    setConfirmApply(null);
    setRefusal(null);
    setSaid(null);
    setOpenSlot(null);
    setOpenLeader(null);
    try {
      const answer = await ask(bridge, project.slug, { call: "teamApplyDefault", slots });
      if (!answer.ok) {
        setRefusal(answer.why);
        return;
      }
      if (slots === null) {
        setSaid({ where: "slots", text: "Applied default team to all differing slots." });
      } else if (slots.length === 1 && slots[0]) {
        const role = slotRoleOf(slots[0].role);
        setSaid({
          where: "slots",
          text: role ? `Applied default to ${slotWords(role, slots[0].tier)}.` : "Applied default to slot.",
        });
      } else {
        setSaid({ where: "slots", text: `Applied default to ${slots.length} slots.` });
      }
      onChanged();
    } finally {
      setApplyingDefault(null);
    }
  };

  const defaultButtonFor = (role: SlotRole, tier: Tier, occupiedCount: number) => {
    const key = slotKey(role, tier);
    const slotLabel = slotWords(role, tier);
    const preview = defaultSlotPreview(savedDefaultMembers, role, tier, harnesses ?? undefined);
    const clearsSlot = preview === "clear slot";
    return (
      <button
        ref={(el) => {
          if (el) slotApplyButtonRefs.current.set(key, el);
          else slotApplyButtonRefs.current.delete(key);
        }}
        type="button"
        className="quiet-button slot-apply-default"
        aria-label={`Apply default to ${slotLabel}`}
        title={preview ? `Apply default: ${preview}` : `Apply default to ${slotLabel}`}
        disabled={busy || applyingDefault !== null}
        onClick={() => {
          if (occupiedCount > 0) {
            setConfirmApply({ kind: "slot", role, tier, occupiedCount, clearsSlot });
          } else {
            void applyDefaultSlots([{ role, tier }]);
          }
        }}
      >
        {applyingDefault === key ? "Applying…" : "Apply default"}
      </button>
    );
  };

  const removeMember = async (name: string, where: "leadership" | "slots", what = where === "leadership" ? " (Counsel)" : "") => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, { call: "memberRemove", name });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    setSaid({ where, text: `Removed @${name}${what}.` });
    onChanged();
  };

  const coordStatus = (member: MemberView) => <span className="member-meta">{memberStatusText(member, board.tasks)}</span>;
  const saidAt = (where: "leadership" | "slots") =>
    said?.where !== where ? null : said.tone === "bad" ? (
      <p ref={saidBad} className="dialog-refusal" role="alert">{said.text}</p>
    ) : (
      <p className="dialog-note" role="status" data-tone={said.tone}>{said.text}</p>
    );

  /** One Counsel, or the Coordinator: the same card, with its own words. */
  const counselCard = (counsel: MemberView) => {
    const isCoordinator = counsel.isConsensusCoordinator;
    const fire = isCoordinator ? "Remove" : "Fire";
    const confirmingThis = confirmFireCounsel === counsel.name;
    return (
      <div
        key={counsel.name}
        className="leader-card"
        data-role="counsel"
        data-coordinator={isCoordinator ? "true" : undefined}
        data-member={counsel.name}
      >
        <div className="leader-card-head">
          <div className="leader-card-title">
            <span className="member-name">@{counsel.name}</span>
            <span className="leader-badge">{isCoordinator ? "Consensus Coordinator" : "Counsel"}</span>
          </div>
          <button
            type="button"
            className="slot-fire"
            aria-label={`${fire} ${counsel.name}`}
            onClick={() => setConfirmFireCounsel((was) => (was === counsel.name ? null : counsel.name))}
          >
            {isCoordinator ? "Remove" : "Fire Counsel"}
          </button>
        </div>
        <span className="member-meta">project read-only · approval-gated drafts to Chief</span>
        <span className="member-meta">{formatRunsOn(counsel, { showDefaultModel: true })}</span>
        {coordStatus(counsel)}
        {coordinator && !isCoordinator ? (
          <InConsensus
            about={`@${counsel.name}`}
            checked={counsel.inConsensus}
            disabled={busy}
            onChange={(checked) => void setInConsensus(counsel.name, checked)}
          />
        ) : null}
        {confirmingThis ? (
          <div className="slot-fire-confirm" role="group" aria-label={isCoordinator ? `Confirm removing ${counsel.name}` : `Confirm firing ${counsel.name}`}>
            <span>
              {isCoordinator
                ? `Remove @${counsel.name}? Consensus ends, and every Counsel is independent again. Pending drafts will be declined.`
                : `Fire @${counsel.name}? Pending drafts will be declined.`}
            </span>
            <button
              type="button"
              className="danger-button"
              aria-label={`Confirm ${fire.toLowerCase()} ${counsel.name}`}
              onClick={() => {
                setConfirmFireCounsel(null);
                void removeMember(counsel.name, "leadership", isCoordinator ? " (Consensus Coordinator)" : undefined);
              }}
            >
              {`Yes, ${fire.toLowerCase()}`}
            </button>
            <button type="button" className="quiet-button" onClick={() => setConfirmFireCounsel(null)}>
              Cancel
            </button>
          </div>
        ) : (
          <span className="slot-tools">
            {retryFor(counsel, "leadership")}
            <button
              type="button"
              className="quiet-button"
              aria-label={`Edit ${counsel.name}`}
              onClick={() => openLeaderForm({ member: counsel.name, role: "counsel", coordinator: isCoordinator, draft: draftOf(counsel) })}
            >
              Edit
            </button>
            {canSwitchMember(counsel) ? (
              <button type="button" className="primary-button" aria-label={`Switch ${counsel.name}`} onClick={() => setSwitching(counsel.name)}>
                Switch harness
              </button>
            ) : null}
          </span>
        )}
      </div>
    );
  };

  const [section, setSection] = useState<"team" | "rules">("team");
  const [rulesShown, setRulesShown] = useState(false);
  const [rulesUnsaved, setRulesUnsaved] = useState(0);
  const [rulesSave, setRulesSave] = useState<SaveState>("idle");
  const showSection = (next: "team" | "rules") => {
    setSection(next);
    if (next === "rules") setRulesShown(true);
  };
  const leave = useLeaving<"rules">({ unsaved: rulesUnsaved, saves: { rules: rulesSave }, onRefused: showSection, onClose });

  const isStandingEdit = openLeader !== null && openLeader.member !== null;

  return (
    <Dialog kind="wide" labelledBy="project-settings-title" onClose={onClose} mayClose={leave.mayClose}>
      <div className="dialog-form">
        <div className="dialog-header">
          <h2 id="project-settings-title">Thread settings</h2>
          <p className="dialog-help">
            {projectHeading} · {project.dir} (right-click the thread in the sidebar to rename it or edit its description).
          </p>
          {sameFolderPeers.length > 0 ? (
            <p className="dialog-help shared-folder-note" role="note">
              <strong>Shared folder.</strong> {projectsNamed(sameFolderPeers)} {sameFolderPeers.length === 1 ? "works" : "work"}{" "}
              in this folder too: files and Git are shared by design, and each project keeps its own board, team and
              history.
            </p>
          ) : null}
        </div>
        <LeaveStrip
          leave={leave}
          waits="Saving this thread's rules… Thread settings closes as soon as the host has answered."
          asks={`${rulesUnsaved} rules ${rulesUnsaved === 1 ? "block is" : "blocks are"} edited and not saved.`}
          onStay={() => setSection("rules")}
        />
        <SettingsTabs
          prefix="thread-settings"
          label="Thread settings sections"
          tabs={[
            { id: "team", title: "Team" },
            { id: "rules", title: "Rules", unsaved: rulesUnsaved },
          ]}
          current={section}
          onPick={showSection}
        />
        <div className="thread-settings-team" role="tabpanel" id="thread-settings-panel-team" aria-labelledby="thread-settings-tab-team" hidden={section !== "team"}>
          <label className="choice-row">
            <input
              type="checkbox"
              checked={project.autoQuotaRecovery ?? true}
              disabled={busy}
              onChange={(event) => void changeRecovery(event.currentTarget.checked)}
            />
            <strong>Automatic quota recovery</strong>
            <span className="dialog-help">
              Retry once at a confirmed reset. Unstarted work may move to a lower tier if quota blocks the entire tier.
            </span>
          </label>
          {recoveryProblem && <p className="dialog-refusal" role="alert">{recoveryProblem}</p>}
          <fieldset className="project-section" disabled={applyingDefault !== null}>
            <legend>Leadership</legend>
            <div className="team-section-head">
              <div className="team-section-copy">
                <p className="dialog-help">
                  One mandatory Chief of Staff and up to {COUNSEL_CAP} optional Counsels (private advisors; project stays read-only; drafts to Chief wait for your approval).
                </p>
                {defaultCounsel !== undefined ? <p className="dialog-note">{defaultCounselWords(defaultCounsel, missing)}</p> : null}
              </div>
              {defaultCounsel !== undefined ? (
                <button
                  type="button"
                  className="quiet-button team-apply-default-btn"
                  aria-label="Apply default Counsel & Consensus"
                  title={missingSeats ? `Adds ${missingSeats}` : undefined}
                  disabled={busy || applyingDefault !== null || missing.total === 0}
                  onClick={() => void applyDefaultLeadership()}
                >
                  {applyingDefault === "leadership" ? "Applying…" : "Apply default"}
                </button>
              ) : null}
            </div>
            <div className="leadership-grid">
              {chief ? (
                <div className="leader-card" data-role="chief" data-member={chief.name}>
                  <div className="leader-card-head">
                    <div className="leader-card-title">
                      <span className="member-name">Chief of Staff</span>
                      <span className="leader-badge">required</span>
                    </div>
                  </div>
                  <span className="member-meta">@{chief.name}</span>
                  <span className="member-meta">{formatRunsOn(chief, { showDefaultModel: true })}</span>
                  {coordStatus(chief)}
                  <span className="slot-tools">
                    {retryFor(chief, "leadership")}
                    <button
                      type="button"
                      className="quiet-button"
                      aria-label={`Edit ${chief.name}`}
                      onClick={() => openLeaderForm({ member: chief.name, role: "chief", draft: draftOf(chief) })}
                    >
                      Edit
                    </button>
                    {canSwitchMember(chief) ? (
                      <button type="button" className="primary-button" aria-label={`Switch ${chief.name}`} onClick={() => setSwitching(chief.name)}>
                        Switch harness
                      </button>
                    ) : null}
                  </span>
                </div>
              ) : null}
              {counsels.map(counselCard)}
              {counsels.length < COUNSEL_CAP ? (
                <div className="leader-empty" data-role="counsel">
                  <span className="leader-empty-label">Counsel ({counsels.length}/{COUNSEL_CAP})</span>
                  <button
                    type="button"
                    className="quiet-button"
                    onClick={() =>
                      openLeaderForm({
                        member: null,
                        role: "counsel",
                        inConsensus: coordinator !== undefined,
                        draft: emptyDraft(nextCounselName(members.map((m) => m.name))),
                      })
                    }
                  >
                    Hire Counsel
                  </button>
                </div>
              ) : null}
              {coordinator ? (
                counselCard(coordinator)
              ) : (
                <div className="leader-empty" data-role="counsel" data-coordinator="true">
                  <span className="leader-empty-label">Consensus (optional)</span>
                  <button
                    type="button"
                    className="quiet-button"
                    onClick={() =>
                      openLeaderForm({
                        member: null,
                        role: "counsel",
                        coordinator: true,
                        draft: emptyDraft(nextCoordinatorName(members.map((m) => m.name))),
                      })
                    }
                  >
                    Add Consensus Coordinator
                  </button>
                </div>
              )}
            </div>
            {coordinator || openLeader?.coordinator || missing.joining.length > 0 ? <ConsensusPrivacyNote /> : null}
            {openLeader ? (
              <SlotMemberForm
                as="form"
                formRef={leaderFormRef}
                onSubmit={() => void saveLeader()}
                title={openLeader.member === null ? (openLeader.coordinator ? "Add Consensus Coordinator" : "Hire Counsel") : `Edit @${openLeader.member}`}
                closeLabel="Close panel"
                onClose={() => openLeaderForm(null)}
                draft={openLeader.draft}
                onDraftChange={(draft) => setOpenLeader((was) => (was ? { ...was, draft } : null))}
                harnesses={harnesses}
                models={models}
                about={openLeader.member ?? "the new team member"}
                fieldsKey={openLeader.member ?? `${openLeader.coordinator ? "coordinator" : openLeader.role}:`}
                fresh={openLeader.member === null}
                harnessLocked={isStandingEdit}
                allowSessionId={openLeader.member === null && openLeader.role === "counsel" && !openLeader.coordinator}
                sessionSubmitCount={sessionSubmitCount}
                onSwitch={isStandingEdit && editedLeader && canSwitchMember(editedLeader) ? () => setSwitching(editedLeader.name) : undefined}
                nameField={
                  openLeader.member === null
                    ? {
                        label: "Name of the team member",
                        autoFocus: true,
                        onChange: (name) => setOpenLeader((was) => (was ? { ...was, draft: { ...was.draft, name } } : null)),
                      }
                    : null
                }
                notes={
                  <>
                    {isStandingEdit ? (
                      <p className="dialog-note">Changing the model restarts the session after the current turn.</p>
                    ) : null}
                    {openLeader.member === null && openLeader.role === "counsel" && !openLeader.coordinator && coordinator ? (
                      <InConsensus
                        about={openLeader.draft.name.trim() ? `@${openLeader.draft.name.trim()}` : "Counsel"}
                        checked={openLeader.inConsensus ?? true}
                        disabled={busy}
                        onChange={(checked) => setOpenLeader((was) => (was ? { ...was, inConsensus: checked } : null))}
                      />
                    ) : null}
                    {openLeader.role === "counsel" ? (
                      <p className="dialog-help">
                        {openLeader.coordinator
                          ? COORDINATOR_HELP
                          : "Private advisor: inspects board, history, and live terminals; project stays read-only. Drafts to Chief wait for your approval."}
                      </p>
                    ) : null}
                  </>
                }
                waits={leaderWaits}
                refusal={refusal}
                actions={
                  <>
                    <button type="submit" className="primary-button" disabled={busy || leaderWaits !== null}>
                      {openLeader.member !== null ? (busy ? "Saving…" : "Save") : openLeader.coordinator ? (busy ? "Adding…" : "Add") : busy ? "Hiring…" : "Hire"}
                    </button>
                    <button type="button" className="quiet-button" onClick={() => openLeaderForm(null)}>
                      Cancel
                    </button>
                  </>
                }
              />
            ) : null}
            {saidAt("leadership")}
          </fieldset>
          <fieldset className="project-section">
            <legend>Team slots</legend>
            <div className="team-section-head">
              <div className="team-section-copy">
                <p className="dialog-help">
                  Each slot holds up to {SLOT_INSTANCES_MOST} instances per tier. Each assigned task opens its own terminal.
                </p>
                {showDefaultTeamControls ? (
                  <p className="dialog-note">
                    {differingSlots.length > 0
                      ? `${differingSlots.length} ${differingSlots.length === 1 ? "slot differs" : "slots differ"} from this host's default team.`
                      : defaultTeamState === "saved"
                        ? "Matches this host's default team."
                        : "No default team saved in App settings yet."}
                  </p>
                ) : null}
              </div>
              {showDefaultTeamControls ? (
                <button
                  ref={applyTeamButtonRef}
                  type="button"
                  className="quiet-button team-apply-default-btn"
                  disabled={busy || applyingDefault !== null || differingSlots.length === 0}
                  onClick={() => {
                    if (differingOccupiedCount > 0) {
                      setConfirmApply({ kind: "team" });
                    } else {
                      void applyDefaultSlots(null);
                    }
                  }}
                >
                  {applyingDefault === "all" ? "Applying…" : "Apply default to team"}
                </button>
              ) : null}
              {confirmApply?.kind === "team" ? (
                <div
                  className="team-apply-confirm"
                  role="alert"
                  onKeyDown={(event) => {
                    if (event.key === "Escape") {
                      event.preventDefault();
                      event.stopPropagation();
                      setConfirmApply(null);
                      applyTeamButtonRef.current?.focus();
                    }
                  }}
                >
                  <span>
                    Update {differingSlots.length} {differingSlots.length === 1 ? "slot" : "slots"} to match this host's default team? Existing members
                    in {differingOccupiedCount === 1 ? "1 occupied slot" : `${differingOccupiedCount} occupied slots`} will be updated or removed to
                    match.
                  </span>
                  <button
                    type="button"
                    className="quiet-button"
                    autoFocus
                    onClick={() => {
                      setConfirmApply(null);
                      applyTeamButtonRef.current?.focus();
                    }}
                  >
                    Cancel
                  </button>
                  <button
                    type="button"
                    className="danger-button"
                    onClick={() => {
                      setConfirmApply(null);
                      void applyDefaultSlots(null);
                    }}
                  >
                    Apply default
                  </button>
                </div>
              ) : null}
            </div>
            <TeamSlotsEditor
              mode="live"
              board={board}
              members={members}
              harnesses={harnesses}
              models={models}
              openSlot={openSlot}
              onOpenSlot={openSlotForm}
              onUpdateSlot={setOpenSlot}
              busy={busy || applyingDefault !== null}
              refusal={refusal}
              editorFormRef={slotFormRef}
              onSubmitSlot={(submit) => void saveSlot(submit)}
              onFire={(card) => void removeMember(card.name, "slots")}
              retryFor={(member) => retryFor(member, "slots")}
              emptyAction={(role, tier) => (differingKeys.has(slotKey(role, tier)) ? defaultButtonFor(role, tier, 0) : null)}
              slotFooter={(role, tier) => {
                const key = slotKey(role, tier);
                if (!differingKeys.has(key)) return null;
                const occupiedCount = members.filter((m) => slotRoleOf(m.role) === role && (m.tier ?? "standard") === tier).length;
                if (occupiedCount === 0) return null;
                const confirmingThis = confirmApply?.kind === "slot" && confirmApply.role === role && confirmApply.tier === tier;
                const slotLabel = slotWords(role, tier);
                const preview = defaultSlotPreview(savedDefaultMembers, role, tier, harnesses ?? undefined);
                return (
                  <div className="slot-default-footer">
                    {defaultButtonFor(role, tier, occupiedCount)}
                    {confirmingThis ? (
                      <div
                        className="slot-apply-confirm"
                        role="alert"
                        onKeyDown={(event) => {
                          if (event.key === "Escape") {
                            event.preventDefault();
                            event.stopPropagation();
                            setConfirmApply(null);
                            slotApplyButtonRefs.current.get(key)?.focus();
                          }
                        }}
                      >
                        <span>
                          {confirmApply.clearsSlot
                            ? `Clear ${slotLabel} (${occupiedCount === 1 ? "removes 1 member" : `removes ${occupiedCount} members`}) to match default?`
                            : `Replace ${slotLabel} (${occupiedCount === 1 ? "1 member" : `${occupiedCount} members`}) with default${preview ? ` (${preview})` : ""}?`}
                        </span>
                        <button
                          type="button"
                          className="quiet-button"
                          autoFocus
                          onClick={() => {
                            setConfirmApply(null);
                            slotApplyButtonRefs.current.get(key)?.focus();
                          }}
                        >
                          Cancel
                        </button>
                        <button
                          type="button"
                          className="danger-button"
                          onClick={() => {
                            setConfirmApply(null);
                            void applyDefaultSlots([{ role, tier }]);
                          }}
                        >
                          Apply default
                        </button>
                      </div>
                    ) : null}
                  </div>
                );
              }}
            />
            {saidAt("slots")}
            {refusal && !openSlot && !openLeader ? (
              <p ref={slotsRefusal} className="dialog-refusal default-team-refusal" role="alert">
                {refusal}
              </p>
            ) : null}
            {harnessProblem ? (
              <p className="dialog-refusal" role="alert">
                {harnessProblem}
              </p>
            ) : null}
          </fieldset>
        </div>
        <div className="thread-settings-rules" role="tabpanel" id="thread-settings-panel-rules" aria-labelledby="thread-settings-tab-rules" hidden={section !== "rules"}>
          {rulesShown ? (
            <RulesSection key={project.slug} bridge={bridge} thread={project.slug} connected={connected} onDirtyCount={setRulesUnsaved} onSaveState={setRulesSave} />
          ) : null}
        </div>
        <div className="dialog-actions">
          {onRemove ? (
            <button
              type="button"
              className="danger-button"
              onClick={() => {
                // Another dialog takes this one's place: what is typed here would go with it.
                if (leave.mayClose()) {
                  onRemove();
                }
              }}
            >
              Remove thread…
            </button>
          ) : null}
          <button type="button" className="quiet-button" onClick={leave.close}>
            Close
          </button>
        </div>
      </div>
      {switchingMember ? (
        <SwitchDialog
          bridge={bridge}
          project={project.slug}
          member={switchingMember}
          onSaid={(words, tone) => {
            setSaid({
              where: "leadership",
              text: words,
              tone: tone ?? "ok",
            });
            setOpenLeader(null);
            setOpenSlot(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}
