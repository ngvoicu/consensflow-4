import type { ReactNode } from "react";
import type { HarnessView } from "../../bindings/HarnessView";
import { CONSENSUS_PRIVACY } from "../consensus";
import { type CounselDraft, type CounselDrafts, nextCoordinatorName } from "../defaultCounsel";
import { COUNSEL_CAP, emptyDraft, type MemberDraft, nextCounselName } from "../projectForms";
import { MemberFields, type Models } from "./MemberFields";

/** What a Coordinator does, wherever one is added. */
export const COORDINATOR_HELP =
  "Puts your question to the Counsels you include, compares their independent answers and has no vote. Project stays read-only. Drafts to Chief wait for your approval.";

/** What an opted-in Counsel's private session may bring to the group, said wherever Consensus is set up. */
export function ConsensusPrivacyNote() {
  return (
    <p className="dialog-note consensus-privacy" role="note">
      <strong>Shared session.</strong> {CONSENSUS_PRIVACY}
    </p>
  );
}

/** Whether one Counsel takes part in the Consensus Group. */
export function InConsensus({
  about,
  checked,
  disabled = false,
  onChange,
}: {
  about: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (checked: boolean) => void;
}) {
  return (
    <label className="choice-row in-consensus">
      <input
        type="checkbox"
        aria-label={`Include ${about} in Consensus`}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.currentTarget.checked)}
      />
      Include in Consensus
    </label>
  );
}

/** What a form calls each of its Counsels. */
const counselLabel = (at: number, count: number): string => (count > 1 ? `Counsel ${at + 1}` : "Counsel");

/** Each draft of `drafts` with what the form calls it: what a wait or a refusal is said of. */
export function labelledDrafts({ coordinator, counsels }: CounselDrafts): Array<{ about: string; draft: MemberDraft }> {
  return [
    ...counsels.map(({ draft }, at) => ({ about: counselLabel(at, counsels.length), draft })),
    ...(coordinator ? [{ about: "the Consensus Coordinator", draft: coordinator }] : []),
  ];
}

/** One advisor's card: what it is, Remove, its name where it has one here, and what it runs on. */
function DraftCard({
  title,
  badge,
  coordinator = false,
  named = true,
  draft,
  onDraft,
  onRemove,
  children,
  fields,
}: {
  title: string;
  badge: string;
  coordinator?: boolean;
  named?: boolean;
  draft: MemberDraft;
  onDraft: (draft: MemberDraft) => void;
  onRemove: () => void;
  children: ReactNode;
  fields: { harnesses: HarnessView[] | null; models: Models; about: string; allowSessionId?: boolean; sessionSubmitCount?: number };
}) {
  return (
    <div className="leader-card" data-role="counsel" data-coordinator={coordinator ? "true" : undefined}>
      <div className="leader-card-head">
        <div className="leader-card-title">
          <span className="member-name">{title}</span>
          <span className="leader-badge">{badge}</span>
        </div>
        <button type="button" className="slot-fire" aria-label={`Remove ${title}`} onClick={onRemove}>
          Remove
        </button>
      </div>
      <div className="leader-fields">
        {named ? (
          <label>
            Name
            <input
              aria-label={`Name of ${title}`}
              value={draft.name}
              onChange={(event) => onDraft({ ...draft, name: event.target.value })}
              required
              autoComplete="off"
              spellCheck={false}
            />
          </label>
        ) : null}
        <MemberFields draft={draft} onChange={onDraft} {...fields} />
        {children}
      </div>
    </div>
  );
}

/**
 * The private advisors of a project not made yet: up to `COUNSEL_CAP` Counsels, and the optional
 * Consensus Coordinator beside them. Drawn into the caller's `.leadership-grid`, for New project
 * and for the Default Counsel alike. Whether a Counsel takes part is asked only while there is a
 * Coordinator, and is kept while there is none, for one added back.
 */
export function CounselDraftsEditor({
  drafts,
  onChange,
  harnesses,
  models,
  takenNames = [],
  coordinatorNamed = true,
  allowSessionId = false,
  sessionSubmitCount = 0,
}: {
  drafts: CounselDrafts;
  onChange: (update: (was: CounselDrafts) => CounselDrafts) => void;
  harnesses: HarnessView[] | null;
  models: Models;
  /** Names of others in the form, not to be offered again. */
  takenNames?: readonly string[];
  /** The Default Counsel keeps no name for its Coordinator. */
  coordinatorNamed?: boolean;
  /** Only a Counsel continues a session of the person's: a Coordinator starts on its own. */
  allowSessionId?: boolean;
  sessionSubmitCount?: number;
}) {
  const { coordinator, counsels } = drafts;
  const names = [...takenNames, ...counsels.map((one) => one.draft.name), ...(coordinator ? [coordinator.name] : [])];
  const setCounsel = (id: number, patch: Partial<CounselDraft>) =>
    onChange((was) => ({ ...was, counsels: was.counsels.map((one) => (one.id === id ? { ...one, ...patch } : one)) }));
  const setCoordinator = (draft: MemberDraft | null) => onChange((was) => ({ ...was, coordinator: draft }));
  const addCoordinator = () =>
    onChange((was) => ({
      coordinator: emptyDraft(nextCoordinatorName(names)),
      counsels: was.counsels.map((one) => ({ ...one, inConsensus: true })),
    }));
  return (
    <>
      {counsels.map(({ id, draft, inConsensus }, at) => {
        const label = counselLabel(at, counsels.length);
        return (
          <DraftCard
            key={id}
            title={label}
            badge="project read-only"
            draft={draft}
            onDraft={(now) => setCounsel(id, { draft: now })}
            onRemove={() => onChange((was) => ({ ...was, counsels: was.counsels.filter((one) => one.id !== id) }))}
            fields={{ harnesses, models, about: label, allowSessionId, sessionSubmitCount }}
          >
            {coordinator ? <InConsensus about={label} checked={inConsensus} onChange={(checked) => setCounsel(id, { inConsensus: checked })} /> : null}
            <p className="dialog-help">Private advisor; project stays read-only. Drafts to Chief wait for your approval.</p>
          </DraftCard>
        );
      })}
      {counsels.length < COUNSEL_CAP ? (
        <div className="leader-empty" data-role="counsel">
          <span className="leader-empty-label">
            Counsel ({counsels.length}/{COUNSEL_CAP})
          </span>
          <button
            type="button"
            className="quiet-button"
            onClick={() =>
              onChange((was) => ({
                ...was,
                counsels: [
                  ...was.counsels,
                  {
                    id: Math.max(0, ...was.counsels.map((one) => one.id)) + 1,
                    draft: emptyDraft(nextCounselName(names)),
                    inConsensus: was.coordinator !== null,
                  },
                ],
              }))
            }
          >
            Hire Counsel
          </button>
        </div>
      ) : null}
      {coordinator ? (
        <DraftCard
          title="Consensus Coordinator"
          badge="no vote"
          coordinator
          named={coordinatorNamed}
          draft={coordinator}
          onDraft={setCoordinator}
          onRemove={() => setCoordinator(null)}
          fields={{ harnesses, models, about: "the Consensus Coordinator" }}
        >
          <p className="dialog-help">{COORDINATOR_HELP}</p>
        </DraftCard>
      ) : (
        <div className="leader-empty" data-role="counsel" data-coordinator="true">
          <span className="leader-empty-label">Consensus (optional)</span>
          <button type="button" className="quiet-button" onClick={addCoordinator}>
            Add Consensus Coordinator
          </button>
        </div>
      )}
    </>
  );
}
