import { type ReactNode, type RefObject, useId } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import type { Tier } from "../../bindings/Tier";
import type { MemberDraft } from "../projectForms";
import { InstanceCount } from "../SlotGrid";
import { MemberFields, type Models, RoleAndTier } from "./MemberFields";

export interface SlotMemberFormProps {
  /** Use `"fieldset"` inside an outer `<form>` (New Project, Settings); `"form"` for standalone submit (Project Settings). */
  as: "fieldset" | "form";
  formRef?: RefObject<HTMLFormElement | null> | undefined;
  onSubmit?: (() => void) | undefined;
  /** `<legend>` text when `as="fieldset"`, or `.staff-add-title` heading when `as="form"`. */
  title: string;
  /** Optional pill badge shown in `.staff-add-head`, e.g. `"Slot: standard worker"` or `"Role: worker"`. */
  badge?: string | null | undefined;
  /** Accessible label for the top-right `×` close button. */
  closeLabel: string;
  onClose: () => void;
  draft: MemberDraft;
  onDraftChange: (draft: MemberDraft) => void;
  harnesses: HarnessView[] | null;
  models: Models;
  /** Accessible subject phrase for nested controls (e.g. `"worker 1"`, `"the new team member"`, `"w1"`). */
  about: string;
  /** Key passed to `MemberFields` so harness/model validation state resets when switching target. */
  fieldsKey?: string | undefined;
  fresh?: boolean | undefined;
  harnessLocked?: boolean | undefined;
  allowSessionId?: boolean | undefined;
  sessionSubmitCount?: number | undefined;
  onSwitch?: (() => void) | undefined;
  /** Optional neutral handle field (omitted for standing-member edits or handle-less default slots). */
  nameField?: {
    label: string;
    autoFocus?: boolean | undefined;
    onChange: (name: string) => void;
  } | null | undefined;
  /** Optional `1×–5×` instance-count picker (shown when `most > 1`). */
  instanceCount?: {
    count: number;
    most: number;
    label: string;
    onCount: (n: number) => void;
  } | null | undefined;
  /** Optional expanded handle preview (`Creates: @w1, @w2`) when hiring multiple instances. */
  previewNames?: readonly string[] | undefined;
  /** Optional tier selector when editing an existing taking member. */
  tierPicker?: {
    fullTiers: readonly Tier[];
  } | null | undefined;
  /** Optional contextual notes / help rendered below `MemberFields`. */
  notes?: ReactNode;
  waits?: string | null | undefined;
  refusal?: string | null | undefined;
  actions: ReactNode;
}

/**
 * Unified inline hire/edit panel (`.staff-add`) shared by `TeamSlotsEditor` (New Project,
 * Project Settings, and Default Team) and Leadership edits in Project Settings.
 */
export function SlotMemberForm({
  as,
  formRef,
  onSubmit,
  title,
  badge,
  closeLabel,
  onClose,
  draft,
  onDraftChange,
  harnesses,
  models,
  about,
  fieldsKey,
  fresh = true,
  harnessLocked = false,
  allowSessionId = false,
  sessionSubmitCount = 0,
  onSwitch,
  nameField,
  instanceCount,
  previewNames,
  tierPicker,
  notes,
  waits,
  refusal,
  actions,
}: SlotMemberFormProps) {
  const nameId = useId();

  const body = (
    <>
      <div className="staff-add-head">
        {as === "form" ? <span className="staff-add-title">{title}</span> : null}
        {badge ? <span className="slot-badge">{badge}</span> : null}
        <button
          type="button"
          className="slot-panel-close"
          aria-label={closeLabel}
          title="Close"
          onClick={onClose}
        >
          ×
        </button>
      </div>
      {nameField ? (
        <label htmlFor={nameId}>
          Name
          <input
            id={nameId}
            aria-label={nameField.label}
            value={draft.name}
            onChange={(event) => nameField.onChange(event.target.value)}
            required
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="none"
            spellCheck={false}
            autoFocus={nameField.autoFocus}
          />
        </label>
      ) : null}
      {instanceCount ? (
        <InstanceCount
          count={instanceCount.count}
          most={instanceCount.most}
          label={instanceCount.label}
          onCount={instanceCount.onCount}
        />
      ) : null}
      {tierPicker ? (
        <RoleAndTier draft={draft} onChange={onDraftChange} about={about} tierOnly fullTiers={tierPicker.fullTiers} />
      ) : null}
      <MemberFields
        key={fieldsKey}
        draft={draft}
        harnesses={harnesses}
        models={models}
        onChange={onDraftChange}
        about={about}
        fresh={fresh}
        harnessLocked={harnessLocked}
        mediaOnly={draft.role === "designer" ? "image" : draft.role === "video" ? "video" : undefined}
        allowSessionId={allowSessionId}
        sessionSubmitCount={sessionSubmitCount}
        onSwitch={onSwitch}
      />
      {previewNames && previewNames.length > 1 ? (
        <p className="dialog-note slot-names-preview">Creates: {previewNames.map((n) => `@${n}`).join(", ")}</p>
      ) : null}
      {notes}
      {waits ? (
        <p className="dialog-note model-wait" role="status">
          {waits}
        </p>
      ) : null}
      {refusal ? (
        <p className="dialog-refusal" role="alert">
          {refusal}
        </p>
      ) : null}
      <div className="staff-add-actions">{actions}</div>
    </>
  );

  if (as === "fieldset") {
    return (
      <fieldset className="staff-add">
        <legend>{title}</legend>
        {body}
      </fieldset>
    );
  }

  return (
    <form
      ref={formRef}
      className="staff-add"
      onSubmit={(event) => {
        event.preventDefault();
        onSubmit?.();
      }}
    >
      {body}
    </form>
  );
}
