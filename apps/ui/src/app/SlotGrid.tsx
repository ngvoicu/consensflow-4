import { type CSSProperties, Fragment, type ReactNode, useState } from "react";
import type { Tier } from "../bindings/Tier";
import { roleName, SLOT_ROLES, type SlotRole, TIERS } from "./projectForms";
import { allowsBackup, hasTier, slotCap } from "./roles";

/** One primary member card inside `SlotGrid` (Lead or taking role). */
export interface SlotCard {
  name: string;
  role: SlotRole;
  /** `null` for tier-less roles (`lead`, `designer`). */
  tier: Tier | null;
  runsOn: string;
  state: string;
  backup: string | null;
  /** Whether a running terminal may be mid-turn (offers After turn / Now on Switch to backup). */
  running?: boolean;
  /** Active cooldown reason bypassing this member for its backup (`TEAM-34`). */
  cooldown?: string | null;
  /** The backup has its own report, independent of the primary's controls. */
  backupCooldown?: string | null;
  /** Exact board refusal reason disabling Fire while the member (or its backup) holds an active task. */
  fireDisabledReason?: string | null;
  /** Whether clicking Fire uses the caller's custom handover panel (Leads) instead of inline confirm. */
  customFire?: boolean;
}

/** An inline form opened inside a role's row, optionally aligned to a tier column. */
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

/**
 * Team slot grid: tier-less Leads (`1×–5×`) first spanning all tier columns, then tiered
 * task-taking roles (`1×–5×` per tier), then tier-less Image designer (`1×`).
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
  /** Switches a backed-up Lead or worker to its backup (`memberToBackup`). */
  onUseBackup?: (name: string, now: boolean) => void;
  /** Clears an active cooldown early (`memberStart`). */
  onTryAgain?: (name: string) => void;
  /** Cards of a project not started yet: their members are removed from the form, not fired. */
  drafts?: boolean;
}) {
  const fireWord = drafts ? "Remove" : "Fire";
  const [confirming, setConfirming] = useState<string | null>(null);
  const [switchingBackup, setSwitchingBackup] = useState<string | null>(null);

  const renderCard = (card: SlotCard, role: SlotRole, tier: Tier | null) => {
    const cardKey = `${role}:${tier ?? "one"}:${card.name}`;
    const isConfirming = confirmFire && !card.customFire && confirming === cardKey;
    const isConfirmingBackup = confirmFire && confirming === `${cardKey}:backup`;
    const isSwitchingBackup = switchingBackup === cardKey;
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
              if (confirmFire && !card.customFire) {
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
        {card.state ? <span className="member-meta">{card.state}</span> : null}
        {card.cooldown ? <span className="member-cooldown">{card.cooldown}</span> : null}
        {card.backup ? <span className="member-meta">backup @{card.backup}</span> : null}
        {card.backupCooldown ? <span className="member-cooldown">{card.backupCooldown}</span> : null}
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
          <div className="slot-fire-confirm" role="group" aria-label={`Switch ${card.name} to backup`}>
            <span>Switch to @{card.backup}?</span>
            <button
              type="button"
              className="primary-button"
              onClick={() => {
                setSwitchingBackup(null);
                onUseBackup(card.name, false);
              }}
            >
              After turn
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
            {card.cooldown && onTryAgain ? (
              <button type="button" className="quiet-button" aria-label={`Try ${card.name} again now`} onClick={() => onTryAgain(card.name)}>
                Try again now
              </button>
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
                {onUseBackup ? (
                  <button
                    type="button"
                    className="quiet-button"
                    aria-label={`Switch ${card.name} to backup`}
                    onClick={() => {
                      if (card.running) {
                        setConfirming(null);
                        setSwitchingBackup(cardKey);
                      } else {
                        onUseBackup(card.name, true);
                      }
                    }}
                  >
                    Switch to backup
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

  const cell = (role: SlotRole, tier: Tier | null) => {
    const tierless = !hasTier(role);
    const here = cards.filter((card) => card.role === role && (tierless || card.tier === tier));
    const slot = slotWords(role, tier);
    const limit = slotCap(role);
    const multiGrid = tierless && limit > 1;
    return (
      <td key={tier ?? "one"} aria-label={`the ${slot} slot`} colSpan={tierless ? TIERS.length : undefined}>
        {here.length > 1 && limit > 1 ? (
          <div className="slot-count" title={`${here.length} of ${limit} instances in this slot`}>
            <span>{here.length}×</span>{" "}
            <span className="slot-count-cap">
              {here.length}/{limit}
            </span>
          </div>
        ) : null}
        {multiGrid && here.length > 0 ? (
          <div className="slot-cards-grid">{here.map((card) => renderCard(card, role, tier))}</div>
        ) : (
          here.map((card) => renderCard(card, role, tier))
        )}
        {here.length > limit ? (
          <p className="dialog-note">
            This slot exceeds {limit} {limit === 1 ? "member" : "members"}: fire the extras.
          </p>
        ) : null}
        {here.length === 0 ? (
          <div className="slot-empty">
            <button type="button" className="quiet-button" aria-label={`Hire ${slot}`} onClick={() => onHire(role, tierless ? null : tier)}>
              Hire
            </button>
          </div>
        ) : here.length < limit ? (
          <button
            type="button"
            className="quiet-button slot-add-more"
            aria-label={`Hire another ${slot}`}
            onClick={() => onHire(role, tierless ? null : tier)}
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
          {SLOT_ROLES.map(({ role }) => {
            const openForm = forms[role];
            const tierless = !hasTier(role);
            return (
              <Fragment key={role}>
                <tr data-role={role}>
                  <th scope="row">
                    {role === "lead" ? "Leads" : roleName(role)}
                    {role === "lead" ? <span className="slot-role-hint">no tier · long-lived</span> : null}
                  </th>
                  {tierless ? cell(role, null) : TIERS.map((tier) => cell(role, tier))}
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
