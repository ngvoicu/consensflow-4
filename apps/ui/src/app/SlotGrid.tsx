import { Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { roleName, TAKING_ROLES, type TakingRole, TIERS } from "./projectForms";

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
  /** From the suggested team, not saved yet: its Remove takes it out of the suggestion. */
  suggested?: boolean;
}

/** "standard reviewer", or "image designer" for its one slot. */
export const slotWords = (role: TakingRole, tier: Tier | null) => (role === "designer" || tier === null ? roleName(role) : `${tier} ${roleName(role)}`);

/**
 * The team's slots: a row for each role that takes tasks, in the team's order, and a column
 * for each tier; the image designer's one slot spans them. A held slot is a card of who holds
 * it; one held by more than one (a board of before the slot rule) shows each, and says so. An
 * empty slot is added to where it is. A form opened from a slot is drawn in its role's row.
 */
export function SlotGrid({
  cards,
  forms,
  onAdd,
  onRemove,
  onEdit,
  onBackup,
  onGive,
  onTryAgain,
}: {
  cards: SlotCard[];
  /** What is open in a role's row: a member's form, or a backup's. */
  forms: Partial<Record<TakingRole, ReactNode>>;
  onAdd: (role: TakingRole, tier: Tier | null) => void;
  /** The role's Remove: that role taken away, or the member taken off where it is its only one. */
  onRemove: (card: SlotCard) => void;
  /** None where every form is drawn open (New project): no Edit, nor Change backup. */
  onEdit?: (name: string) => void;
  onBackup: (name: string, act: "add" | "change" | "remove") => void;
  /** An empty slot given to a member of its tier, as another role of its: Project settings'. */
  onGive?: (role: TakingRole, tier: Tier, name: string) => void;
  /** Clears an active quota/credit/unavailable-model cooldown early (`TEAM-34`). */
  onTryAgain?: (name: string) => void;
}) {
  // The member chosen in each empty slot's "give it to", by the slot's words.
  const [giving, setGiving] = useState<Record<string, string>>({});
  const cell = (role: TakingRole, tier: Tier | null) => {
    const here = cards.filter((card) => card.role === role && (role === "designer" || card.tier === tier));
    const slot = slotWords(role, tier);
    // Who an empty slot may be given to: a member of its tier (the image designer's is its own).
    const takers = role === "designer" || tier === null ? [] : [...new Set(cards.filter((card) => !card.suggested && card.tier === tier && card.role !== "designer").map((card) => card.name))];
    const chosen = giving[slot] ?? "";
    return (
      <td key={tier ?? "one"} aria-label={`the ${slot} slot`} colSpan={role === "designer" ? TIERS.length : undefined}>
        {here.map((card) => (
          <div key={card.name} className={card.suggested ? "slot-card suggested" : "slot-card"} data-member={card.name}>
            <span className="member-name">@{card.name}</span>
            <span className="member-meta">{card.runsOn}</span>
            <span className="member-meta">{card.state}</span>
            {card.cooldown ? <span className="member-meta member-cooldown">on cooldown: {card.cooldown}</span> : null}
            {card.backup ? <span className="member-meta">backup @{card.backup}</span> : null}
            <span className="slot-tools">
              {card.own && card.cooldown && onTryAgain ? (
                <button type="button" className="quiet-button" aria-label={`Try ${card.name} again now`} onClick={() => onTryAgain(card.name)}>
                  Try again now
                </button>
              ) : null}
              <button type="button" className="quiet-button" aria-label={`Remove ${roleName(role)} from ${card.name}`} onClick={() => onRemove(card)}>
                Remove
              </button>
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
                  <button type="button" className="quiet-button" aria-label={`Remove the backup of ${card.name}`} onClick={() => onBackup(card.name, "remove")}>
                    Remove backup
                  </button>
                </>
              ) : null}
            </span>
          </div>
        ))}
        {here.length > 1 ? <p className="dialog-note">This slot is held by more than one team member: remove the others.</p> : null}
        {here.length === 0 ? (
          <button type="button" className="quiet-button" aria-label={`Add a ${slot}`} onClick={() => onAdd(role, role === "designer" ? null : tier)}>
            Add one
          </button>
        ) : null}
        {here.length === 0 && onGive && tier !== null && takers.length > 0 ? (
          <span className="slot-give">
            <select aria-label={`Give the ${slot} slot to`} value={chosen} onChange={(event) => setGiving((was) => ({ ...was, [slot]: event.target.value }))}>
              <option value="">or give it to…</option>
              {takers.map((name) => (
                <option key={name} value={name}>
                  @{name}
                </option>
              ))}
            </select>
            <button
              type="button"
              className="quiet-button"
              aria-label={`Give the ${slot} slot`}
              disabled={chosen === ""}
              onClick={() => {
                onGive(role, tier, chosen);
                setGiving((was) => ({ ...was, [slot]: "" }));
              }}
            >
              Give
            </button>
          </span>
        ) : null}
      </td>
    );
  };
  return (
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
        {TAKING_ROLES.map(({ role }) => (
          <Fragment key={role}>
            <tr data-role={role}>
              <th scope="row">{roleName(role)}</th>
              {role === "designer" ? cell(role, null) : TIERS.map((tier) => cell(role, tier))}
            </tr>
            {forms[role] ? (
              <tr className="slot-form">
                <td colSpan={TIERS.length + 1}>{forms[role]}</td>
              </tr>
            ) : null}
          </Fragment>
        ))}
      </tbody>
    </table>
  );
}
