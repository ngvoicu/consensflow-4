import { useState } from "react";
import type { BoardView } from "../../bindings/BoardView";
import type { MemberRole } from "../../bindings/MemberRole";
import type { MemberView } from "../../bindings/MemberView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { type Own, pickWaits, useModels } from "../models";
import { Dialog } from "../parts";
import { draftOf, LEADS_MOST, type MemberDraft, NAME_PREFIX, roleName, roleWords, rolesOf, specOf, TAKING_ROLES, type TakingRole, takesTasks, TIERS } from "../projectForms";
import { type SlotCard, SlotGrid } from "../SlotGrid";
import { fillSuggested, type SuggestedFill } from "../suggested";
import { harnessName } from "../words";
import { emptyDraft, MemberFields, nextName, OwnHands, RoleAndTier, SuggestLine, useHarnesses } from "./MemberFields";
import { SwitchDialog } from "./SwitchDialog";

/** What a member runs on, as its line and its slot's card say it. */
const runsOnLine = (member: MemberView) => {
  const model = member.modelName ?? member.model;
  return [
    harnessName(member.harness),
    model ? ` · ${model}` : " · its own model",
    member.effort ? ` · ${member.effort}` : "",
    member.args.length > 0 ? ` · its own arguments: ${member.args.join(" ")}` : "",
    member.switchingTo ? ` · switched to ${member.switchingTo} once its turn ends` : "",
  ].join("");
};

function MemberLine({ member, onEdit, onRemove }: { member: MemberView; onEdit: () => void; onRemove?: (() => void) | undefined }) {
  return (
    <tr>
      <td>
        <span className="member-name">{member.role === "chief" ? "Chief of Staff" : `@${member.name}`}</span>
        <span className="member-meta">
          {member.role === "chief" ? ` ${member.name}` : ` ${roleWords(member)}`}
          {member.ownHands ? " · own hands" : ""}
        </span>
      </td>
      <td className="member-meta">{runsOnLine(member)}</td>
      <td>
        <button type="button" className="quiet-button" onClick={onEdit} aria-label={`Change ${member.name}`}>
          Change
        </button>
        {onRemove ? (
          <button type="button" className="quiet-button" onClick={onRemove} aria-label={`Remove ${member.name}`}>
            Remove
          </button>
        ) : null}
      </td>
    </tr>
  );
}

/** A project's settings: its staff. Its name and description are in its menu. */
export function ProjectSettingsDialog({ bridge, board, onChanged, onClose }: { bridge: Bridge; board: BoardView; onChanged: () => void; onClose: () => void }) {
  const { harnesses, problem: harnessProblem } = useHarnesses(bridge);
  const models = useModels(bridge, harnesses);
  const project = board.project;
  // The Chief, the leads, then by role and tier, the most critical first, as ConsensFlow 3 lists them.
  const order = (member: MemberView) =>
    member.role === "chief" ? 0 : member.role === "lead" ? 1 : 2 + TAKING_ROLES.findIndex((one) => one.role === member.role) * 4 + TIERS.indexOf(member.tier ?? "standard");
  const members = [...board.members].sort((a, b) => order(a) - order(b));
  const hasChief = members.some((member) => member.role === "chief");
  const leadCount = members.filter((member) => member.role === "lead").length;
  // The Chief and the leads are listed; the members that take tasks are in their slots.
  const coordinators = members.filter((member) => !takesTasks(member.role));
  const backupOf = (name: string) => board.members.find((member) => member.backupOf === name) ?? null;
  const held: SlotCard[] = members
    .filter((member) => takesTasks(member.role) && member.backupOf === null)
    .flatMap((member) => {
      const roles = rolesOf(member).filter(takesTasks) as TakingRole[];
      return roles.map((role) => ({
        name: member.name,
        role,
        tier: role === "designer" ? null : member.tier,
        own: role === roles[0],
        runsOn: runsOnLine(member),
        state: member.stopped ? "stopped" : (member.held ?? (member.running ? "running" : "not running")),
        backup: backupOf(member.name)?.name ?? null,
        cooldown: member.cooldownReason ?? null,
      }));
    });
  // The suggested team, filled into the empty slots: shown in them until the person saves it.
  const [suggestion, setSuggestion] = useState<{ about: string; said: string[]; fills: SuggestedFill[] } | null>(null);
  const cards: SlotCard[] = [
    ...held,
    ...(suggestion?.fills ?? []).flatMap((fill) =>
      fill.roles.map((role) => ({
        name: fill.name,
        role,
        tier: fill.tier,
        own: false,
        runsOn: [harnessName(fill.harness), fill.model, fill.effort].filter(Boolean).join(" · "),
        state: "suggested: not saved yet",
        backup: null,
        suggested: true,
      })),
    ),
  ];
  // The member whose form is open, or "new" for the one being added; a backup being added
  // names whose; one opened from a slot is drawn in its role's row.
  const [open, setOpen] = useState<{ member: string | null; draft: MemberDraft; role: MemberRole; backupOf?: string; slotRole?: TakingRole } | null>(null);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const suggest = async () => {
    setRefusal(null);
    const answer = await ask(bridge, null, { call: "suggestedTeam" });
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply !== "suggestedTeam") {
      return;
    }
    const installed = (harnesses ?? []).filter((one) => one.installed).map((one) => one.id);
    const { fills, said } = fillSuggested(answer.reply.team, held, board.members.map((one) => one.name), installed, models.reads);
    setSuggestion({ about: answer.reply.team.about, said: fills.length === 0 ? [...said, "No slot of the suggested team is empty and can be filled here."] : said, fills });
  };
  // Each suggested member added, its other roles after it; the first refusal stops it, and
  // what is left stays suggested.
  const saveSuggested = async () => {
    if (!suggestion) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    let left = [...suggestion.fills];
    for (const fill of suggestion.fills) {
      const [role, ...more] = fill.roles;
      if (role === undefined) {
        continue;
      }
      const calls: Parameters<typeof ask>[2][] = [
        { call: "memberAdd", name: fill.name, role, tier: fill.tier, harness: fill.harness, model: fill.model, effort: fill.effort, read: fill.read, args: [] },
        ...more.map((other) => ({ call: "memberRole" as const, name: fill.name, role: other, add: true })),
      ];
      for (const call of calls) {
        const answer = await ask(bridge, project.slug, call);
        if (!answer.ok) {
          setBusy(false);
          setRefusal(`${fill.name}: ${answer.why}`);
          setSuggestion({ ...suggestion, fills: left });
          onChanged();
          return;
        }
      }
      left = left.filter((one) => one !== fill);
    }
    setBusy(false);
    setSuggestion(null);
    setSaid(`${suggestion.fills.length} team members are added from the suggested team.`);
    onChanged();
  };
  const [said, setSaid] = useState<string | null>(null);
  // The member being added, or given another model, waits for one picked from a usable list.
  const ownOf = (name: string | null): Own => {
    const member = board.members.find((one) => one.name === name);
    return member ? { harness: member.harness, model: member.modelName ?? member.model ?? "", effort: member.effort ?? "", read: null } : null;
  };
  const waits = open && !(takesTasks(open.role) && open.draft.role === "designer") ? pickWaits(open.draft, models.reads[open.draft.harness], ownOf(open.member)) : null;
  // The Chief or a lead whose Switch is being asked for.
  const [switching, setSwitching] = useState<string | null>(null);
  const switchingMember = board.members.find((member) => member.name === switching);
  // Coordinator being removed with explicit handover target (`LEAD-15`).
  const [removingCoord, setRemovingCoord] = useState<{ name: string; handoverTo: string } | null>(null);

  const confirmRemoveCoordinator = async () => {
    if (!removingCoord) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const call: Parameters<typeof ask>[2] = removingCoord.handoverTo
      ? { call: "memberRemove", name: removingCoord.name, handover_to: removingCoord.handoverTo }
      : { call: "memberRemove", name: removingCoord.name };
    const answer = await ask(bridge, project.slug, call);
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "memberRemoved" && answer.reply.handed_over_to) {
      const tasks = answer.reply.handed_over_tasks;
      const msgs = answer.reply.handed_over_messages;
      setSaid(
        `${removingCoord.name} is taken off the team; open work handed over to @${answer.reply.handed_over_to} (${tasks} task${tasks === 1 ? "" : "s"}, ${msgs} message${msgs === 1 ? "" : "s"}).`,
      );
    } else {
      setSaid(`${removingCoord.name} is taken off the team.`);
    }
    setRemovingCoord(null);
    onChanged();
  };

  const save = async () => {
    if (!open || waits) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSaid(null);
    const spec = specOf(open.draft, takesTasks(open.role) ? "taking" : open.role === "chief" ? "chief" : "lead");
    const answer =
      open.backupOf !== undefined
        ? await ask(bridge, project.slug, { call: "memberBackup", of: open.backupOf, name: spec.name, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args })
        : open.member === null
          ? await ask(bridge, project.slug, { call: "memberAdd", name: spec.name, role: spec.role, tier: spec.tier, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args })
          : await ask(bridge, project.slug, { call: "memberChange", name: open.member, harness: spec.harness, model: spec.model, effort: spec.effort, read: spec.read, args: spec.args });
    if (!answer.ok) {
      setBusy(false);
      setRefusal(answer.why);
      return;
    }
    // A member's tier, where it is not what it was: what it is given from now. A backup's is
    // its member's.
    const was = board.members.find((member) => member.name === open.member);
    if (open.member !== null && was?.backupOf === null && spec.tier !== null && spec.tier !== (was.tier ?? null)) {
      const tier = await ask(bridge, project.slug, { call: "memberTier", name: open.member, tier: spec.tier });
      if (!tier.ok) {
        setBusy(false);
        setRefusal(tier.why);
        return;
      }
    }
    // A Chief's or a lead's own hands, where it is not what it was: told to it, once.
    const handsWere = board.members.find((member) => member.name === (open.member ?? spec.name))?.ownHands ?? false;
    if (!takesTasks(open.role) && spec.ownHands !== handsWere) {
      const hands = await ask(bridge, project.slug, { call: "memberHands", name: spec.name, own_hands: spec.ownHands });
      if (!hands.ok) {
        setBusy(false);
        setRefusal(hands.why);
        return;
      }
    }
    setBusy(false);
    if (answer.reply.reply === "memberChanged") {
      const now = answer.reply.member;
      const on = [harnessName(now.harness), now.modelName ?? now.model, now.effort].filter(Boolean).join(" · ");
      setSaid(
        now.restartsAtRest
          ? `${now.name} runs on ${on}: its terminal is started again on its own conversation as soon as it is at rest (between turns, nothing being told to it, nobody typing in it).`
          : `${now.name} runs on ${on} from its next start.${now.running ? " The terminal it has now goes on as it was started: Stop it and Start it to change it now." : ""}`,
      );
    } else if (answer.reply.reply === "member") {
      const now = answer.reply.member;
      setSaid(now.backupOf ? `${now.name} is ${now.backupOf}'s backup: it takes ${now.backupOf}'s tasks only when ${now.backupOf} cannot run them.` : `${now.name} is on the board.`);
    }
    setOpen(null);
    onChanged();
  };

  // One act on the board from a slot: what it did is said, or what was refused.
  const actOn = async (call: Parameters<typeof ask>[2], done: string) => {
    setRefusal(null);
    setSaid(null);
    const answer = await ask(bridge, project.slug, call);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    setSaid(done);
    onChanged();
  };
  // The role's Remove: that role taken away, or the member taken off the team where it is its only one.
  const removeFromSlot = (card: SlotCard) => {
    if (card.suggested) {
      setSuggestion(
        (was) =>
          was && {
            ...was,
            fills: was.fills.flatMap((fill) => (fill.name !== card.name ? [fill] : fill.roles.length > 1 ? [{ ...fill, roles: fill.roles.filter((role) => role !== card.role) }] : [])),
          },
      );
      return;
    }
    const member = board.members.find((one) => one.name === card.name);
    if (member && rolesOf(member).length > 1) {
      void actOn({ call: "memberRole", name: card.name, role: card.role, add: false }, `${card.name} is no ${roleName(card.role)} now.`);
    } else {
      void actOn({ call: "memberRemove", name: card.name }, `${card.name} is taken off the team.`);
    }
  };
  const editFromSlot = (name: string) => {
    const member = board.members.find((one) => one.name === name);
    if (member) {
      setOpen({ member: name, draft: draftOf(member), role: member.role, slotRole: rolesOf(member)[0] as TakingRole });
    }
  };
  const backupFromSlot = (name: string, what: "add" | "change" | "remove") => {
    const member = board.members.find((one) => one.name === name);
    const backup = backupOf(name);
    if (!member) {
      return;
    }
    const slotRole = rolesOf(member)[0] as TakingRole;
    if (what === "add") {
      setOpen({ member: null, draft: { ...emptyDraft(`${name}-backup`.slice(0, 32)), role: slotRole }, role: member.role, backupOf: name, slotRole });
    } else if (backup && what === "change") {
      setOpen({ member: backup.name, draft: draftOf(backup), role: backup.role, slotRole });
    } else if (backup) {
      void actOn({ call: "memberRemove", name: backup.name }, `${backup.name} is taken off the team.`);
    }
  };
  // A backup's role and tier are its member's: its form asks for what it runs on alone.
  const isBackup = open !== null && (open.backupOf !== undefined || board.members.some((member) => member.name === open.member && member.backupOf !== null));
  const about = open === null ? "" : open.backupOf !== undefined ? `the backup of ${open.backupOf}` : (open.member ?? "the new team member");
  const form = open ? (
    <form
      className="staff-add"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <span className="staff-add-title">
        {open.backupOf !== undefined
          ? `A backup for ${open.backupOf}`
          : open.member === null
            ? open.role === "chief"
              ? "Add the Chief"
              : open.role === "lead"
                ? "Add a lead"
                : "Add a worker"
            : `Change ${open.member}`}
      </span>
      {open.member === null ? (
        <label>
          Name
          <input aria-label={open.backupOf !== undefined ? `Name of the backup of ${open.backupOf}` : "Name of the team member"} value={open.draft.name} onChange={(event) => setOpen({ ...open, draft: { ...open.draft, name: event.target.value } })} required autoComplete="off" spellCheck={false} autoFocus />
        </label>
      ) : null}
      {takesTasks(open.role) && !isBackup ? <RoleAndTier draft={open.draft} onChange={(draft) => setOpen({ ...open, draft })} about={about} tierOnly={open.member !== null} /> : null}
      <MemberFields
        draft={open.draft}
        harnesses={harnesses}
        models={models}
        onChange={(draft) => setOpen({ ...open, draft })}
        about={about}
        fresh={open.member === null}
        harnessLocked={open.member !== null && !takesTasks(open.role)}
        designer={takesTasks(open.role) && open.draft.role === "designer" && !isBackup}
        key={open.member ?? open.backupOf ?? "new"}
      />
      {open.member !== null && !takesTasks(open.role) ? (
        <p className="dialog-note">
          Another model of its harness: picked here, and its terminal is started again on its conversation once it is at rest. Another harness is a{" "}
          <button type="button" className="quiet-button" onClick={() => setSwitching(open.member)}>
            Switch
          </button>
        </p>
      ) : null}
      {takesTasks(open.role) ? null : <OwnHands draft={open.draft} onChange={(draft) => setOpen({ ...open, draft })} about={about} />}
      {waits ? (
        <p className="dialog-note model-wait" role="status">
          {waits[0]?.toUpperCase()}
          {waits.slice(1)}
        </p>
      ) : null}
      <button type="submit" className="primary-button" disabled={busy || waits !== null}>
        {open.member === null ? "Add" : "Save"}
      </button>
      <button type="button" className="quiet-button" onClick={() => setOpen(null)}>
        Cancel
      </button>
    </form>
  ) : null;

  return (
    <Dialog labelledBy="project-settings-title" onClose={onClose}>
      <div className="dialog-form">
        <h2 id="project-settings-title">Project settings</h2>
        <p className="dialog-help">
          {project.name}, in {project.dir}. Its name and its description are changed from its menu in the list of projects: right-click it there.
        </p>
        <fieldset className="project-section">
          <legend>Team</legend>
          <p className="dialog-help">Everyone on the project&apos;s team: who it is and what it runs on. A change is what a team member runs on from its next start; a terminal that is running goes on as it was started.</p>
          {members.length === 0 ? <p className="dialog-note">No team members yet.</p> : null}
          {coordinators.length > 0 ? (
            <table className="staff">
              <thead>
                <tr>
                  <th scope="col">Team member</th>
                  <th scope="col">Runs on</th>
                  <th scope="col">
                    <span className="visually-hidden">Change</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {coordinators.map((member) => (
                  <MemberLine
                    key={member.name}
                    member={member}
                    onEdit={() => {
                      setRemovingCoord(null);
                      setOpen({ member: member.name, draft: draftOf(member), role: member.role });
                    }}
                    onRemove={
                      coordinators.length > 1
                        ? () => {
                            const fallback = coordinators.find((c) => c.name !== member.name)?.name ?? "";
                            setOpen(null);
                            setRefusal(null);
                            setRemovingCoord({ name: member.name, handoverTo: fallback });
                          }
                        : undefined
                    }
                  />
                ))}
              </tbody>
            </table>
          ) : null}
          {removingCoord ? (
            <form
              className="staff-add"
              onSubmit={(event) => {
                event.preventDefault();
                void confirmRemoveCoordinator();
              }}
            >
              <span className="staff-add-title">Remove {removingCoord.name}</span>
              <p className="dialog-help">
                Any open or reopened features, delegated tasks, unread messages, and unanswered questions move atomically to the coordinator you pick.
              </p>
              <label>
                Hand over open work to
                <select
                  aria-label={`Hand over work from ${removingCoord.name} to`}
                  value={removingCoord.handoverTo}
                  onChange={(event) => setRemovingCoord({ ...removingCoord, handoverTo: event.target.value })}
                >
                  {coordinators
                    .filter((c) => c.name !== removingCoord.name)
                    .map((c) => (
                      <option key={c.name} value={c.name}>
                        @{c.name} ({c.role})
                      </option>
                    ))}
                </select>
              </label>
              <button type="submit" className="primary-button" disabled={busy} aria-label={`Confirm removing ${removingCoord.name}`}>
                Confirm remove
              </button>
              <button type="button" className="quiet-button" onClick={() => setRemovingCoord(null)}>
                Cancel
              </button>
            </form>
          ) : null}
          <p className="dialog-help">
            The members that take tasks, by slot: a role and tier holds one team member, and a task given by role and tier goes to its slot&apos;s. A backup takes its member&apos;s task only when the member cannot run it.
          </p>
          <SlotGrid
            cards={cards}
            forms={open?.slotRole ? { [open.slotRole]: form } : {}}
            onAdd={(role, tier) =>
              setOpen({ member: null, draft: { ...emptyDraft(nextName(NAME_PREFIX[role], board.members.map((member) => member.name))), role, tier: tier ?? "" }, role: "worker", slotRole: role })
            }
            onRemove={removeFromSlot}
            onEdit={editFromSlot}
            onBackup={backupFromSlot}
            onGive={(role, tier, name) => void actOn({ call: "memberRole", name, role, add: true }, `${name} holds the ${tier} ${roleName(role)} slot too now.`)}
            onTryAgain={(name) => void actOn({ call: "memberStart", name }, `${name} is ready to take tasks again.`)}
          />
          <SuggestLine suggestion={suggestion} onSuggest={() => void suggest()}>
            {suggestion && suggestion.fills.length > 0 ? (
              <>
                <button type="button" className="primary-button" disabled={busy} onClick={() => void saveSuggested()}>
                  Save the suggested team
                </button>
                <button type="button" className="quiet-button" onClick={() => setSuggestion(null)}>
                  Drop the suggestion
                </button>
              </>
            ) : undefined}
          </SuggestLine>
          {open && !open.slotRole ? form : null}
          {open ? null : (
            <div className="staff-tools">
              <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft(nextName("w", members.map((member) => member.name))), role: "worker" })}>
                Add a worker
              </button>
              {leadCount < LEADS_MOST ? (
                <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft(nextName("lead", members.map((member) => member.name))), role: "lead" })}>
                  Add a lead
                </button>
              ) : null}
              {hasChief ? null : (
                <button type="button" className="quiet-button" onClick={() => setOpen({ member: null, draft: emptyDraft("chief"), role: "chief" })}>
                  Add the Chief
                </button>
              )}
            </div>
          )}
          {said ? (
            <p className="dialog-note" role="status">
              {said}
            </p>
          ) : null}
          {refusal ? (
            <p className="dialog-refusal" role="alert">
              {refusal}
            </p>
          ) : null}
          {harnessProblem ? (
            <p className="dialog-refusal" role="alert">
              {harnessProblem}
            </p>
          ) : null}
        </fieldset>
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Close
          </button>
        </div>
      </div>
      {switchingMember ? (
        <SwitchDialog
          bridge={bridge}
          project={project.slug}
          member={switchingMember}
          onSaid={(words) => {
            setSaid(words);
            setOpen(null);
            onChanged();
          }}
          onClose={() => setSwitching(null)}
        />
      ) : null}
    </Dialog>
  );
}
