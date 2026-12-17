import { type CSSProperties, Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { LimitLines, TryAgain } from "./Cooldowns";
import { HIRED_AS_ADVISOR_TIP, roleGroupName, roleName, SLOT_ROLES, type SlotRole, TIERS } from "./projectForms";
import { allowsBackup, hasTier, isCoordinator, outlivesTasks, slotCap } from "./roles";
import type { LimitWords } from "./words";

/** One primary member card inside `SlotGrid` (Lead or taking role). */
export interface SlotCard {
  name: string;
  role: SlotRole;
  /** `null` for tier-less roles (`lead`, `designer`). */
  tier: Tier | null;
  runsOn: string;
  state: string;
  /** What it was hired as, where that is not its role's own word (`hiredAs`): read, never picked. */
  hiredAs?: string | null;
  backup: string | null;
  /** Whether a running terminal may be mid-turn (offers a move after the turn, or now). */
  running?: boolean;
  /** Its own limit, in the one formatter's words (`QM-08`). */
  limit?: LimitWords | null;
  /** The backup's own limit, apart from the primary's: a backup is never marked for taking a task over. */
  backupLimit?: LimitWords | null;
  /** Try again's accessible name, where the host's facts offer it and the member can be started. */
  retry?: string | null;
  /** The same for its backup. */
  backupRetry?: string | null;
  /**
   * A task-taking member's tasks under way (`T-<n>`), which a move to its backup would take: its
   * control names them, and an idle member gets none. Left out for a Lead, which swaps its seat.
   */
  moves?: string[];
  /** Why Fire is disabled: the member, or its backup, which leaves with it, still holds work. */
  fireDisabledReason?: string | null;
  /** Why Fire backup is disabled: the backup itself still holds work. */
  backupFireDisabledReason?: string | null;
}

/**
 * An inline form opened under a role: below its row in the tier table, optionally aligned to a
 * tier column, or inside a tier-less role's own section.
 */
export interface SlotOpenForm {
  content: ReactNode;
  tier?: Tier | null;
}

/** The `1×–5×` picker for how many instances one hire into a slot makes; nothing when only one can. */
export function InstanceCount({ count, most, label, onCount }: { count: number; most: number; label: string; onCount: (n: number) => void }) {
  if (most <= 1) {
    return null;
  }
  return (
    <div className="slot-count-field">
      <span>Instances</span>
      <div className="slot-count-picker" role="group" aria-label={label}>
        {Array.from({ length: most }, (_, idx) => idx + 1).map((n) => (
          <button key={n} type="button" className="slot-count-btn" aria-pressed={count === n} onClick={() => onCount(n)}>
            {n}×
          </button>
        ))}
      </div>
    </div>
  );
}

/** `"standard reviewer"`, or `"lead"` / `"image designer"` for tier-less slots. */
export const slotWords = (role: SlotRole, tier: Tier | null) =>
  !hasTier(role) || tier === null ? roleName(role) : `${tier} ${roleName(role)}`;

function caretPosition(role: SlotRole, tier?: Tier | null): string {
  if (!hasTier(role) || tier == null) {
    return "calc(var(--slots-role-col, 156px) + (100% - var(--slots-role-col, 156px)) * 0.5)";
  }
  const idx = TIERS.indexOf(tier);
  if (idx < 0) {
    return "50%";
  }
  const share = (2 * idx + 1) / (2 * TIERS.length);
  return `calc(var(--slots-role-col, 156px) + (100% - var(--slots-role-col, 156px)) * ${share})`;
}

/** `"T-9"`, `"T-9 and T-12"`, `"T-9, T-12 and T-13"`. */
const listed = (ids: readonly string[]) => (ids.length < 2 ? ids.join("") : `${ids.slice(0, -1).join(", ")} and ${ids[ids.length - 1]}`);

/** A tier-less role's heading: its members' where it may hold several (`"Leads"`), else the role's name. */
const bandTitle = (role: SlotRole) => (slotCap(role) > 1 ? roleGroupName(role) : roleName(role));

/** What sets a tier-less role apart from the tier table, from the role's own capabilities. */
const bandHint = (role: SlotRole) =>
  ["no tier", outlivesTasks(role) ? "long-lived" : null, isCoordinator(role) ? "one shared queue" : null].filter(Boolean).join(" · ");

/**
 * Team slots in three parts, in the roles' own order: tier-less Leads (`1×–5×`) in a section
 * of their own above the tier table, then the table of tiered task-taking roles (`1×–5×` per
 * tier) with its tier headings directly above its first role, then tier-less Image designer
 * (`1×`) in a section of its own below. A role without tiers is never under a tier heading.
 */
export function SlotGrid({
  cards,
  forms,
  onHire,
  onFire,
  confirmFire = false,
  onEdit,
  onSwitch,
  onBackup,
  onUseBackup,
  onTryAgain,
  drafts = false,
}: {
  cards: SlotCard[];
  forms: Partial<Record<SlotRole, SlotOpenForm>>;
  onHire: (role: SlotRole, tier: Tier | null) => void;
  onFire: (card: SlotCard) => void;
  confirmFire?: boolean;
  onEdit?: (name: string) => void;
  /** Opens the harness Switch dialog for standing Leads. */
  onSwitch?: (name: string) => void;
  onBackup: (name: string, act: "add" | "change" | "remove") => void;
  /** Swaps a Lead's seat with its backup, or moves a worker's tasks under way to its backup (`memberToBackup`). */
  onUseBackup?: (name: string, now: boolean) => void;
  /** Tries a member again now (`memberStart`): the named member, a primary or its backup. */
  onTryAgain?: (name: string) => void;
  /** Cards of a project not started yet: their members are removed from the form, not fired. */
  drafts?: boolean;
}) {
  const fireWord = drafts ? "Remove" : "Fire";
  const [confirming, setConfirming] = useState<string | null>(null);
  const [switchingBackup, setSwitchingBackup] = useState<string | null>(null);

  const renderCard = (card: SlotCard, role: SlotRole, tier: Tier | null) => {
    const cardKey = `${role}:${tier ?? "one"}:${card.name}`;
    const isConfirming = confirmFire && confirming === cardKey;
    const isConfirmingBackup = confirmFire && confirming === `${cardKey}:backup`;
    const isSwitchingBackup = switchingBackup === cardKey;
    const backup = card.backup;
    // A worker's control names the tasks it would move. A Lead keeps its seat swap.
    const moveLabel = role !== "lead" && backup !== null && card.moves?.length ? `Move ${listed(card.moves)} to @${backup}` : null;
    // A card is narrow: past two tasks the button counts them, and its name and tip still list each.
    const moveShort = moveLabel && card.moves && card.moves.length > 2 ? `Move ${card.moves.length} tasks to @${backup}` : moveLabel;
    const askWhen = () => {
      if (card.running) {
        setConfirming(null);
        setSwitchingBackup(cardKey);
      } else {
        onUseBackup?.(card.name, true);
      }
    };
    return (
      <div key={card.name} className="slot-card slot-holder" data-member={card.name} data-role={role}>
        <div className="slot-card-head">
          <span className="member-name">@{card.name}</span>
          <button
            type="button"
            className="slot-fire"
            aria-label={`${fireWord} ${card.name}`}
            disabled={Boolean(card.fireDisabledReason)}
            title={card.fireDisabledReason ?? `${fireWord} @${card.name}`}
            onClick={() => {
              if (confirmFire) {
                setSwitchingBackup(null);
                setConfirming((was) => (was === cardKey ? null : cardKey));
              } else {
                onFire(card);
              }
            }}
          >
            {fireWord}
          </button>
        </div>
        <span className="member-meta">{card.runsOn}</span>
        {card.hiredAs ? (
          <span className="member-meta slot-hired-as" title={HIRED_AS_ADVISOR_TIP}>
            {card.hiredAs}
          </span>
        ) : null}
        {card.state ? <span className="member-meta">{card.state}</span> : null}
        {card.limit ? <LimitLines words={card.limit} className="member-cooldown" /> : null}
        {card.backup ? <span className="member-meta">backup @{card.backup}</span> : null}
        {card.backupLimit ? <LimitLines words={card.backupLimit} className="member-cooldown" /> : null}
        {isConfirming ? (
          <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing ${card.name}`}>
            <span>
              Fire @{card.name}?{card.backup ? ` Its backup @${card.backup} leaves with it.` : ""}
            </span>
            <button
              type="button"
              className="danger-button"
              aria-label={`Confirm fire ${card.name}`}
              onClick={() => {
                setConfirming(null);
                onFire(card);
              }}
            >
              Yes, fire
            </button>
            <button type="button" className="quiet-button" onClick={() => setConfirming(null)}>
              Cancel
            </button>
          </div>
        ) : isConfirmingBackup ? (
          <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing the backup of ${card.name}`}>
            <span>Fire @{card.backup}?</span>
            <button
              type="button"
              className="danger-button"
              aria-label={`Confirm fire the backup of ${card.name}`}
              onClick={() => {
                setConfirming(null);
                onBackup(card.name, "remove");
              }}
            >
              Yes, fire
            </button>
            <button type="button" className="quiet-button" onClick={() => setConfirming(null)}>
              Cancel
            </button>
          </div>
        ) : isSwitchingBackup && onUseBackup ? (
          <div className="slot-fire-confirm" role="group" aria-label={moveLabel ?? `Switch ${card.name} to backup`}>
            <span>{moveLabel ? `${moveLabel}?` : `Switch to @${card.backup}?`}</span>
            <button
              type="button"
              className="primary-button"
              onClick={() => {
                setSwitchingBackup(null);
                onUseBackup(card.name, false);
              }}
            >
              {moveLabel ? "After this turn" : "After turn"}
            </button>
            <button
              type="button"
              className="danger-button"
              onClick={() => {
                setSwitchingBackup(null);
                onUseBackup(card.name, true);
              }}
            >
              Now
            </button>
            <button type="button" className="quiet-button" onClick={() => setSwitchingBackup(null)}>
              Cancel
            </button>
          </div>
        ) : (
          <span className="slot-tools">
            {/* Each shows the member it starts: the card's own, then its backup by the backup's name. */}
            {card.retry && onTryAgain ? <TryAgain member={card.name} name={card.retry} onClick={() => onTryAgain(card.name)} /> : null}
            {backup !== null && card.backupRetry && onTryAgain ? (
              <TryAgain member={backup} name={card.backupRetry} onClick={() => onTryAgain(backup)} />
            ) : null}
            {onEdit ? (
              <button type="button" className="quiet-button" aria-label={`Edit ${card.name}`} onClick={() => onEdit(card.name)}>
                Edit
              </button>
            ) : null}
            {role === "lead" && onSwitch ? (
              <button type="button" className="quiet-button" aria-label={`Switch ${card.name}`} onClick={() => onSwitch(card.name)}>
                Switch
              </button>
            ) : null}
            {allowsBackup(role) && card.backup === null ? (
              <button type="button" className="quiet-button" aria-label={`Add a backup for ${card.name}`} onClick={() => onBackup(card.name, "add")}>
                Add backup
              </button>
            ) : null}
            {card.backup !== null ? (
              <>
                {onUseBackup && role === "lead" ? (
                  <button type="button" className="quiet-button" aria-label={`Switch ${card.name} to backup`} onClick={askWhen}>
                    Switch to backup
                  </button>
                ) : null}
                {onUseBackup && moveLabel ? (
                  <button type="button" className="quiet-button" data-move="true" aria-label={moveLabel} title={moveLabel} onClick={askWhen}>
                    {moveShort}
                  </button>
                ) : null}
                {onEdit ? (
                  <button type="button" className="quiet-button" aria-label={`Change the backup of ${card.name}`} onClick={() => onBackup(card.name, "change")}>
                    Change backup
                  </button>
                ) : null}
                <button
                  type="button"
                  className="quiet-button"
                  aria-label={`${fireWord} the backup of ${card.name}`}
                  disabled={Boolean(card.backupFireDisabledReason)}
                  title={card.backupFireDisabledReason ?? `${fireWord} @${card.backup}`}
                  onClick={() => {
                    if (confirmFire) {
                      setSwitchingBackup(null);
                      setConfirming(`${cardKey}:backup`);
                    } else {
                      onBackup(card.name, "remove");
                    }
                  }}
                >
                  {fireWord} backup
                </button>
              </>
            ) : null}
          </span>
        )}
      </div>
    );
  };

  /**
   * A slot over its limit, from before the limit covered it (Architect and Advisor seats counted
   * apart): every member stays and can be edited, moved to a tier with room or fired, and none
   * is hired until the slot is under its limit again.
   */
  const overLimit = (count: number, limit: number) =>
    count > limit ? (
      <p className="dialog-note slot-over" role="note">
        {count} here, over the limit of {limit}. All of them stay as they are; no more can be hired in this slot.
      </p>
    ) : null;

  /** One role × tier cell of the tier table. */
  const cell = (role: SlotRole, tier: Tier) => {
    const here = cards.filter((card) => card.role === role && card.tier === tier);
    const slot = slotWords(role, tier);
    const limit = slotCap(role);
    return (
      <td key={tier} aria-label={`the ${slot} slot`}>
        {here.length > 1 && limit > 1 ? (
          <div className="slot-count" title={`${here.length} of ${limit} instances in this slot`}>
            <span>{here.length}×</span>{" "}
            <span className="slot-count-cap">
              {here.length}/{limit}
            </span>
          </div>
        ) : null}
        {here.map((card) => renderCard(card, role, tier))}
        {overLimit(here.length, limit)}
        {here.length === 0 ? (
          <div className="slot-empty">
            <button type="button" className="quiet-button" aria-label={`Hire ${slot}`} onClick={() => onHire(role, tier)}>
              Hire
            </button>
          </div>
        ) : here.length < limit ? (
          <button type="button" className="quiet-button slot-add-more" aria-label={`Hire another ${slot}`} onClick={() => onHire(role, tier)}>
            + Hire ({here.length}/{limit})
          </button>
        ) : null}
      </td>
    );
  };

  /**
   * A role without tiers, in a section of its own outside the tier table: one heading with
   * its count and limit, its cards wrapping to the section's width (never to a tier column),
   * and its next free place while the role's limit allows one.
   */
  const band = (role: SlotRole) => {
    const here = cards.filter((card) => card.role === role);
    const slot = slotWords(role, null);
    const limit = slotCap(role);
    const openForm = forms[role];
    return (
      <div key={role} className="slot-band" role="group" aria-label={`the ${slot} slot`} data-role={role}>
        <div className="slot-band-head">
          <h3 className="slot-band-title">
            {bandTitle(role)}{" "}
            <span className="slot-band-count" title={`${here.length} of ${limit} in this slot`}>
              {here.length}/{limit}
            </span>
          </h3>
          <span className="slot-role-hint">{bandHint(role)}</span>
        </div>
        <div className="slot-band-cards">
          {here.map((card) => renderCard(card, role, null))}
          {here.length < limit ? (
            <div className="slot-empty slot-band-free">
              <button
                type="button"
                className="quiet-button"
                aria-label={here.length === 0 ? `Hire ${slot}` : `Hire another ${slot}`}
                onClick={() => onHire(role, null)}
              >
                {here.length === 0 ? "Hire" : "+ Hire"}
              </button>
            </div>
          ) : null}
        </div>
        {overLimit(here.length, limit)}
        {openForm ? (
          <div className="slot-open-row">
            <div className="slot-open-panel">{openForm.content}</div>
          </div>
        ) : null}
      </div>
    );
  };

  // The roles' own order decides the layout: roles without tiers that come before the first
  // tiered role stand above the tier table, those after it below.
  const firstTiered = SLOT_ROLES.findIndex(({ role }) => hasTier(role));
  const tiered = SLOT_ROLES.filter(({ role }) => hasTier(role));
  const above = SLOT_ROLES.filter(({ role }, at) => !hasTier(role) && (firstTiered < 0 || at < firstTiered));
  const below = SLOT_ROLES.filter(({ role }, at) => !hasTier(role) && firstTiered >= 0 && at > firstTiered);

  return (
    <div className="slot-grid">
      {above.map(({ role }) => band(role))}
      {tiered.length > 0 ? (
        <div className="slots-scroll">
          <table className="slots" aria-label="Team slots by tier">
            <thead>
              <tr>
                <th scope="col">Role</th>
                {TIERS.map((tier) => (
                  <th key={tier} scope="col">
                    {tier}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {tiered.map(({ role }) => {
                const openForm = forms[role];
                return (
                  <Fragment key={role}>
                    <tr data-role={role}>
                      <th scope="row">{roleName(role)}</th>
                      {TIERS.map((tier) => cell(role, tier))}
                    </tr>
                    {openForm ? (
                      <tr className="slot-open-row">
                        <td colSpan={TIERS.length + 1}>
                          <div className="slot-open-panel" style={{ "--caret-x": caretPosition(role, openForm.tier) } as CSSProperties}>
                            {openForm.content}
                          </div>
                        </td>
                      </tr>
                    ) : null}
                  </Fragment>
                );
              })}
            </tbody>
          </table>
        </div>
      ) : null}
      {below.map(({ role }) => band(role))}
    </div>
  );
}
