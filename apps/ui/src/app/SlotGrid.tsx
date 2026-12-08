import { type CSSProperties, Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { roleName, SLOT_INSTANCES_MOST, TAKING_ROLES, type TakingRole, TIERS } from "./projectForms";

/** One member in one slot, as its card shows it. */
export interface SlotCard {
  name: string;
  /** The slot's role: one of the member's roles. */
  role: TakingRole;
  /** The slot's tier; none for the image designer's one slot. */
  tier: Tier | null;
  /** Its own part (Edit, its backup's) is shown here: where it holds its first role. */
  own: boolean;
  runsOn: string;
  state: string;
  backup: string | null;
  /** Active cooldown reason bypassing this member for its backup (`TEAM-34`). */
  cooldown?: string | null;
  /** Exact board refusal reason disabling Fire while the member (or its backup) holds an active task. */
  fireDisabledReason?: string | null;
}

/** An inline form opened inside a role's row, optionally aligned to a tier column. */
export interface SlotOpenForm {
  content: ReactNode;
  tier?: Tier | null;
}

/** "standard reviewer", or "image designer" for its one slot. */
export const slotWords = (role: TakingRole, tier: Tier | null) => (role === "designer" || tier === null ? roleName(role) : `${tier} ${roleName(role)}`);

function caretPosition(role: TakingRole, tier?: Tier | null): string {
  if (role === "designer" || tier == null) {
    return "calc(var(--slots-role-col, 156px) + (100% - var(--slots-role-col, 156px)) * 0.5)";
  }
  const idx = TIERS.indexOf(tier);
  if (idx < 0) {
    return "50%";
  }
  const share = (2 * idx + 1) / (2 * TIERS.length);
  return `calc(var(--slots-role-col, 156px) + (100% - var(--slots-role-col, 156px)) * ${share})`;
}

/**
 * The team's slots: a row for each role that takes tasks, in the team's order, and a column
 * for each tier; the image designer's one slot spans them. A held slot is a raised card with a
 * top-right Fire action; an empty slot is a dashed well with a Hire action. A form opened from
 * a slot expands inline in `<tr class="slot-open-row">` beneath its role's row.
 */
export function SlotGrid({
  cards,
  forms,
  onHire,
  onFire,
  confirmFire = false,
  onEdit,
  onBackup,
  onTryAgain,
}: {
  cards: SlotCard[];
  /** What is open in a role's row: a hire/edit form, or a backup's form. */
  forms: Partial<Record<TakingRole, SlotOpenForm>>;
  onHire: (role: TakingRole, tier: Tier | null) => void;
  /** Fires the member holding this slot. */
  onFire: (card: SlotCard) => void;
  /** Ask for inline confirmation inside the card before firing (live project settings). */
  confirmFire?: boolean;
  /** Opens the member's inline edit form (and offers Change backup when a backup is set). */
  onEdit?: (name: string) => void;
  onBackup: (name: string, act: "add" | "change" | "remove") => void;
  /** Clears an active quota/credit/unavailable-model cooldown early (`TEAM-34`). */
  onTryAgain?: (name: string) => void;
}) {
  const [confirming, setConfirming] = useState<string | null>(null);

  const cell = (role: TakingRole, tier: Tier | null) => {
    const here = cards.filter((card) => card.role === role && (role === "designer" || card.tier === tier));
    const slot = slotWords(role, tier);
    const limit = role === "designer" ? 1 : SLOT_INSTANCES_MOST;
    return (
      <td key={tier ?? "one"} aria-label={`the ${slot} slot`} colSpan={role === "designer" ? TIERS.length : undefined}>
        {here.length > 1 && limit > 1 ? (
          <div className="slot-count" title={`${here.length} of ${limit} parallel instances in this slot`}>
            <span>{here.length}×</span>{" "}
            <span className="slot-count-cap">
              {here.length}/{limit}
            </span>
          </div>
        ) : null}
        {here.map((card) => {
          const cardKey = `${role}:${tier ?? "one"}:${card.name}`;
          const isConfirming = confirmFire && confirming === cardKey;
          return (
            <div key={card.name} className="slot-card slot-holder" data-member={card.name}>
              <div className="slot-card-head">
                <span className="member-name">@{card.name}</span>
                <button
                  type="button"
                  className="slot-fire"
                  aria-label={`Fire ${card.name}`}
                  disabled={Boolean(card.fireDisabledReason)}
                  title={card.fireDisabledReason ?? `Fire @${card.name}`}
                  onClick={() => {
                    if (confirmFire) {
                      setConfirming((was) => (was === cardKey ? null : cardKey));
                    } else {
                      onFire(card);
                    }
                  }}
                >
                  Fire
                </button>
              </div>
              <span className="member-meta">{card.runsOn}</span>
              <span className="member-meta">{card.state}</span>
              {card.cooldown ? <span className="member-meta member-cooldown">on cooldown: {card.cooldown}</span> : null}
              {card.backup ? <span className="member-meta">backup @{card.backup}</span> : null}
              {isConfirming ? (
                <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing ${card.name}`}>
                  <span>Fire @{card.name}?</span>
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
              ) : (
                <span className="slot-tools">
                  {card.own && card.cooldown && onTryAgain ? (
                    <button type="button" className="quiet-button" aria-label={`Try ${card.name} again now`} onClick={() => onTryAgain(card.name)}>
                      Try again now
                    </button>
                  ) : null}
                  {card.own && onEdit ? (
                    <button type="button" className="quiet-button" aria-label={`Edit ${card.name}`} onClick={() => onEdit(card.name)}>
                      Edit
                    </button>
                  ) : null}
                  {card.own && role !== "designer" && card.backup === null ? (
                    <button type="button" className="quiet-button" aria-label={`Add a backup for ${card.name}`} onClick={() => onBackup(card.name, "add")}>
                      Add backup
                    </button>
                  ) : null}
                  {card.own && card.backup !== null ? (
                    <>
                      {onEdit ? (
                        <button type="button" className="quiet-button" aria-label={`Change the backup of ${card.name}`} onClick={() => onBackup(card.name, "change")}>
                          Change backup
                        </button>
                      ) : null}
                      <button type="button" className="quiet-button" aria-label={`Fire the backup of ${card.name}`} onClick={() => onBackup(card.name, "remove")}>
                        Fire backup
                      </button>
                    </>
                  ) : null}
                </span>
              )}
            </div>
          );
        })}
        {here.length > limit ? (
          <p className="dialog-note">
            This slot holds more than {limit} team {limit === 1 ? "member" : "members"}: fire the extras.
          </p>
        ) : null}
        {here.length === 0 ? (
          <div className="slot-empty">
            <button type="button" className="quiet-button" aria-label={`Hire ${slot}`} onClick={() => onHire(role, role === "designer" ? null : tier)}>
              Hire
            </button>
          </div>
        ) : here.length < limit ? (
          <button
            type="button"
            className="quiet-button slot-add-more"
            aria-label={`Hire another ${slot}`}
            onClick={() => onHire(role, tier)}
          >
            + Hire ({here.length}/{limit})
          </button>
        ) : null}
      </td>
    );
  };

  return (
    <div className="slots-scroll">
      <table className="slots">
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
          {TAKING_ROLES.map(({ role }) => {
            const openForm = forms[role];
            return (
              <Fragment key={role}>
                <tr data-role={role}>
                  <th scope="row">{roleName(role)}</th>
                  {role === "designer" ? cell(role, null) : TIERS.map((tier) => cell(role, tier))}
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
  );
}
