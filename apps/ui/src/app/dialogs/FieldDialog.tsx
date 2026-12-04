import { useEffect, useRef, useState } from "react";
import { Dialog } from "../parts";

/**
 * A dialog of one line of text for a project, its name or its description: Enter saves it,
 * Escape or Cancel leaves it as it was. What the board refuses is said under the field,
 * which keeps what was typed.
 */
export function FieldDialog({
  title,
  help,
  label,
  start,
  most,
  required,
  save,
  onSave,
  onClose,
}: {
  title: string;
  help: string;
  label: string;
  start: string;
  most: number;
  required: boolean;
  save: string;
  /** Saves the text; answers with what was refused, or nothing when it went through. */
  onSave: (text: string) => Promise<string | null>;
  onClose: () => void;
}) {
  const [text, setText] = useState(start);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const field = useRef<HTMLInputElement>(null);
  // Opened on what the project has now, the text selected to be typed over.
  useEffect(() => {
    field.current?.select();
  }, []);
  const submit = async () => {
    setBusy(true);
    const refused = await onSave(text);
    setBusy(false);
    if (refused === null) {
      onClose();
    } else {
      setRefusal(refused);
    }
  };
  return (
    <Dialog kind="settings" labelledBy="field-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void submit();
        }}
      >
        <h2 id="field-title">{title}</h2>
        <p className="dialog-help">{help}</p>
        <label>
          {label}
          <input ref={field} value={text} onChange={(event) => setText(event.target.value)} required={required} maxLength={most} autoComplete="off" spellCheck={false} autoFocus />
        </label>
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        <div className="dialog-actions">
          <button type="button" className="quiet-button" onClick={onClose}>
            Cancel
          </button>
          <button type="submit" className="primary-button" disabled={busy}>
            {save}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
