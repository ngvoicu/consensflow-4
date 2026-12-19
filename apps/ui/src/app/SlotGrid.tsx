import { type CSSProperties, Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { HIRED_AS_ADVISOR_TIP, roleGroupName, roleName, SLOT_ROLES, type SlotRole, TIERS } from "./projectForms";
import { hasTier, isCoordinator, outlivesTasks, slotCap } from "./roles";

/** One member card inside `SlotGrid` (Lead or taking role). */
export interface SlotCard {
  name: string;
  role: SlotRole;
  /** `null` for tier-less roles (`lead`, `designer`). */
  tier: Tier | null;
  runsOn: string;
  state: string;
  /** What it was hired as, where that is not its role's own word (`hiredAs`): read, never picked. */
  hiredAs?: string | null;
  canSwitch?: boolean;
  retry?: ReactNode;
  fireDisabledReason?: string | null;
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
  /** Cards of a project not started yet: their members are removed from the form, not fired. */
  drafts?: boolean;
}) {
  const fireWord = drafts ? "Remove" : "Fire";
  const [confirming, setConfirming] = useState<string | null>(null);

  const renderCard = (card: SlotCard, role: SlotRole, tier: Tier | null) => {
    const cardKey = `${role}:${tier ?? "one"}:${card.name}`;
    const isConfirming = confirmFire && confirming === cardKey;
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
              <button type="button" className="quiet-button" aria-label={`Edit ${card.name}`} onClick={() => onEdit(card.name)}>
                Edit
              </button>
            ) : null}
            {card.canSwitch && onSwitch ? (
              <button type="button" className="primary-button" aria-label={`Switch ${card.name}`} onClick={() => onSwitch(card.name)}>
                Switch harness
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
