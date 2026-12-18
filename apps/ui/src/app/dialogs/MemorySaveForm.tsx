import { type FormEvent, useEffect, useId, useRef, useState } from "react";
import type { MemoryAttempt } from "../../bindings/MemoryAttempt";
import type { MemoryBasis } from "../../bindings/MemoryBasis";
import type { MemoryKind } from "../../bindings/MemoryKind";
import type { MemoryLimitation } from "../../bindings/MemoryLimitation";
import type { MemoryTopic } from "../../bindings/MemoryTopic";
import type { MemoryVerdict } from "../../bindings/MemoryVerdict";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import {
  MEMORY_ATTEMPT_LABELS,
  MEMORY_ATTEMPTS,
  MEMORY_BASES,
  MEMORY_BASIS_LABELS,
  MEMORY_KIND_LABELS,
  MEMORY_KINDS,
  MEMORY_LIMITATION_LABELS,
  MEMORY_LIMITATIONS,
  MEMORY_SUMMARY_MAX_BYTES,
  MEMORY_TOPIC_LABELS,
  MEMORY_TOPICS,
  MEMORY_VERDICT_LABELS,
  MEMORY_VERDICTS,
  memoryHandleOf,
  normalizeSummary,
  summaryBytes,
} from "../projectMemory";

/** What is wrong with the form as filled in, said beside the field it is about. */
interface Problems {
  summary?: string;
  outcome?: string;
  supersedes?: string;
}

/** A list to choose one of `words` from, each named by `labels`; `unset` is offered first where nothing is chosen yet. */
function Choice<Word extends string>({
  label,
  words,
  labels,
  value,
  unset,
  problem,
  onChange,
}: {
  label: string;
  words: readonly Word[];
  labels: Record<Word, string>;
  value: Word | "";
  unset?: string | undefined;
  problem?: string | undefined;
  onChange: (value: Word) => void;
}) {
  const problemId = useId();
  return (
    <label>
      {label}
      <select value={value} aria-invalid={problem ? true : undefined} aria-describedby={problem ? problemId : undefined} onChange={(event) => onChange(event.target.value as Word)}>
        {unset !== undefined ? (
          <option value="" disabled>
            {unset}
          </option>
        ) : null}
        {words.map((word) => (
          <option key={word} value={word}>
            {labels[word]}
          </option>
        ))}
      </select>
      {problem ? (
        <span className="dialog-refusal" role="alert" id={problemId}>
          {problem}
        </span>
      ) : null}
    </label>
  );
}

/**
 * Saves one memory entry of the person's own: what to remember, filed under a kind and a topic.
 * A verification says how it came out and an attempt how it went, as the board requires of
 * each. What the board refuses is said here, and nothing is lost by it.
 */
export function MemorySaveForm({
  id,
  bridge,
  project,
  onSaved,
  onCancel,
}: {
  id: string;
  bridge: Bridge;
  project: string;
  onSaved: (handle: string) => void;
  onCancel: () => void;
}) {
  const [summary, setSummary] = useState("");
  const [kind, setKind] = useState<MemoryKind>("decision");
  const [topic, setTopic] = useState<MemoryTopic>("choice");
  const [verdict, setVerdict] = useState<MemoryVerdict | "">("");
  const [attempt, setAttempt] = useState<MemoryAttempt | "">("");
  const [basis, setBasis] = useState<MemoryBasis>("reported");
  const [limitation, setLimitation] = useState<MemoryLimitation>("unknown");
  const [supersedes, setSupersedes] = useState("");
  const [problems, setProblems] = useState<Problems>({});
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const countId = useId();
  const summaryProblemId = useId();
  const supersedesProblemId = useId();

  const words = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    words.current?.focus();
  }, []);

  const bytes = summaryBytes(summary);
  const over = bytes > MEMORY_SUMMARY_MAX_BYTES;

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const handle = supersedes.trim() === "" ? undefined : memoryHandleOf(supersedes);
    const found: Problems = {
      ...(bytes === 0 ? { summary: "Write what to remember." } : over ? { summary: `Too long by ${(bytes - MEMORY_SUMMARY_MAX_BYTES).toLocaleString("en-US")} bytes.` } : {}),
      ...(kind === "verification" && verdict === "" ? { outcome: "A verification says how it came out." } : {}),
      ...(kind === "attempt" && attempt === "" ? { outcome: "An attempt says how it went." } : {}),
      ...(handle === null ? { supersedes: "Name an entry by its handle, as in M-12." } : {}),
    };
    setProblems(found);
    setRefusal(null);
    if (Object.keys(found).length > 0) return;

    setBusy(true);
    const answer = await ask(bridge, project, {
      call: "memorySave",
      kind,
      topic,
      summary: normalizeSummary(summary),
      basis,
      limitation,
      ...(kind === "verification" && verdict !== "" ? { verdict } : {}),
      ...(kind === "attempt" && attempt !== "" ? { attempt } : {}),
      ...(handle ? { supersedes: handle } : {}),
    });
    if (answer.ok && answer.reply.reply === "memorySaved") {
      onSaved(answer.reply.saved.handle);
      return;
    }
    setRefusal(answer.ok ? `the host answered ${answer.reply.reply}` : answer.why);
    setBusy(false);
  };

  return (
    <form className="dialog-form memory-save" id={id} aria-label="Save a memory entry" noValidate onSubmit={(event) => void submit(event)}>
      <label>
        What to remember
        <textarea
          rows={4}
          value={summary}
          placeholder="One decision, finding, attempt or verification, in plain words. It cannot be edited later, only superseded or withdrawn."
          aria-invalid={problems.summary ? true : undefined}
          aria-describedby={problems.summary ? `${countId} ${summaryProblemId}` : countId}
          onChange={(event) => setSummary(event.target.value)}
          ref={words}
        />
        <span className="memory-save-under">
          {problems.summary ? (
            <span className="dialog-refusal" role="alert" id={summaryProblemId}>
              {problems.summary}
            </span>
          ) : null}
          <span className="memory-save-count" id={countId} data-over={over ? "true" : undefined}>
            {bytes.toLocaleString("en-US")} / {MEMORY_SUMMARY_MAX_BYTES.toLocaleString("en-US")} bytes
          </span>
        </span>
      </label>

      <div className="memory-save-fields">
        <Choice label="Kind" words={MEMORY_KINDS} labels={MEMORY_KIND_LABELS} value={kind} onChange={setKind} />
        <Choice label="Topic" words={MEMORY_TOPICS} labels={MEMORY_TOPIC_LABELS} value={topic} onChange={setTopic} />
        {kind === "verification" ? (
          <Choice label="Verdict" words={MEMORY_VERDICTS} labels={MEMORY_VERDICT_LABELS} value={verdict} unset="Choose a verdict…" problem={problems.outcome} onChange={setVerdict} />
        ) : null}
        {kind === "attempt" ? (
          <Choice label="How it went" words={MEMORY_ATTEMPTS} labels={MEMORY_ATTEMPT_LABELS} value={attempt} unset="Choose how it went…" problem={problems.outcome} onChange={setAttempt} />
        ) : null}
        <Choice label="Basis" words={MEMORY_BASES} labels={MEMORY_BASIS_LABELS} value={basis} onChange={setBasis} />
        <Choice label="Limitation" words={MEMORY_LIMITATIONS} labels={MEMORY_LIMITATION_LABELS} value={limitation} onChange={setLimitation} />
        <label>
          Supersedes (optional)
          <input
            type="text"
            value={supersedes}
            placeholder="M-12"
            autoComplete="off"
            spellCheck={false}
            aria-invalid={problems.supersedes ? true : undefined}
            aria-describedby={problems.supersedes ? supersedesProblemId : undefined}
            onChange={(event) => setSupersedes(event.target.value)}
          />
          {problems.supersedes ? (
            <span className="dialog-refusal" role="alert" id={supersedesProblemId}>
              {problems.supersedes}
            </span>
          ) : null}
        </label>
      </div>

      {refusal ? (
        <p className="dialog-refusal" role="alert">
          Could not save the entry: {refusal}
        </p>
      ) : null}
      <div className="dialog-actions">
        <button type="button" className="quiet-button" disabled={busy} onClick={onCancel}>
          Cancel
        </button>
        <button type="submit" className="primary-button" disabled={busy} aria-busy={busy}>
          {busy ? "Saving…" : "Save entry"}
        </button>
      </div>
    </form>
  );
}
