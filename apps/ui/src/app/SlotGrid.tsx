import { type CSSProperties, Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { HIRED_AS_ADVISOR_TIP, roleName, SLOT_ROLES, type SlotRole, TIERS } from "./projectForms";
import { slotCap } from "./roles";

/** One member card inside `SlotGrid` (all seven task-taking roles). */
export interface SlotCard {
  /** Stable unique key for React rendering and draft-group disambiguation (defaults to `name`). */
  cardKey?: string | undefined;
  /** Optional owning draft-group ID for draft slots (`TeamSlotsEditor` draft mode). */
  groupId?: number | undefined;
  name: string;
  /** Optional display heading in `.member-name` (defaults to `@${name}`). */
  label?: string | undefined;
  role: SlotRole;
  tier: Tier;
  runsOn: string;
  state: string;
  /** What it was hired as, where that is not its role's own word (`hiredAs`): read, never picked. */
  hiredAs?: string | null;
  retry?: ReactNode;
  fireDisabledReason?: string | null;
}

/** An inline form opened under a role row in the tier table, optionally aligned to a tier column. */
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

/** `"standard reviewer"`, `"complex image designer"`, or role name when tier is not yet chosen. */
export const slotWords = (role: SlotRole, tier: Tier | null) =>
  tier === null ? roleName(role) : `${tier} ${roleName(role)}`;

function caretPosition(tier?: Tier | null): string {
  if (tier == null) {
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
 * Team slots: a single 7-row × 4-column tier table for all seven task-taking roles (`1×–5×` per
 * role and tier).
 */
export function SlotGrid({
  cards,
  forms,
  onHire,
  onFire,
  confirmFire = false,
  onEdit,
  drafts = false,
  hireLabel = "Hire",
  emptyAction,
  slotFooter,
}: {
  cards: SlotCard[];
  forms: Partial<Record<SlotRole, SlotOpenForm>>;
  onHire: (role: SlotRole, tier: Tier) => void;
  onFire: (card: SlotCard) => void;
  confirmFire?: boolean;
  onEdit?: ((name: string, card: SlotCard) => void) | undefined;
  /** Cards of a project not started yet: their members are removed from the form, not fired. */
  drafts?: boolean;
  /** Action label for adding into a slot (defaults to `"Hire"`). */
  hireLabel?: string | undefined;
  /** Optional companion action inside an empty `(role, tier)` well. */
  emptyAction?: ((role: SlotRole, tier: Tier) => ReactNode) | undefined;
  /** Optional footer rendered at the bottom of a `(role, tier)` cell. */
  slotFooter?: ((role: SlotRole, tier: Tier) => ReactNode) | undefined;
}) {
  const fireWord = drafts ? "Remove" : "Fire";
  const [confirming, setConfirming] = useState<string | null>(null);

  const renderCard = (card: SlotCard, role: SlotRole, tier: Tier) => {
    const key = card.cardKey ?? card.name;
    const cardKey = `${role}:${tier}:${key}`;
    const isConfirming = confirmFire && confirming === cardKey;
    return (
      <div key={key} className="slot-card slot-holder" data-member={card.name} data-role={role}>
        <div className="slot-card-head">
          <span className="member-name">{card.label ?? `@${card.name}`}</span>
          <button
            type="button"
            className="slot-fire"
            aria-label={`${fireWord} ${card.name}`}
            disabled={Boolean(card.fireDisabledReason)}
            title={card.fireDisabledReason ?? `${fireWord} ${card.label ?? `@${card.name}`}`}
            onClick={() => {
              if (confirmFire) {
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
        {isConfirming ? (
          <div className="slot-fire-confirm" role="group" aria-label={`Confirm firing ${card.name}`}>
            <span>Fire @{card.name}?</span>
            <button
              type="button"
              className="danger-button"
              aria-label={`Confirm fire ${card.name}`}
              disabled={Boolean(card.fireDisabledReason)}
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
            {card.retry}
            {onEdit ? (
              <button type="button" className="quiet-button" aria-label={`Edit ${card.name}`} onClick={() => onEdit(card.name, card)}>
                Edit
              </button>
            ) : null}
          </span>
        )}
      </div>
    );
  };

  /**
   * Converted teams can exceed the hiring limit. Keep every member editable.
   */
  const overLimit = (count: number, limit: number) =>
    count > limit ? (
      <p className="dialog-note slot-over" role="note">
        {count} here, over the limit of {limit}. All members keep their places. Hiring resumes below the limit.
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
            <button type="button" className="quiet-button" aria-label={`${hireLabel} ${slot}`} onClick={() => onHire(role, tier)}>
              {hireLabel}
            </button>
            {emptyAction?.(role, tier)}
          </div>
        ) : here.length < limit ? (
          <button type="button" className="quiet-button slot-add-more" aria-label={`${hireLabel} another ${slot}`} onClick={() => onHire(role, tier)}>
            + {hireLabel} ({here.length}/{limit})
          </button>
        ) : null}
        {slotFooter?.(role, tier)}
      </td>
    );
  };

  return (
    <div className="slot-grid">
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
            {SLOT_ROLES.map(({ role }) => {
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
                        <div className="slot-open-panel" style={{ "--caret-x": caretPosition(openForm.tier) } as CSSProperties}>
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
    </div>
  );
}
