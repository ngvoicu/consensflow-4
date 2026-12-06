import { useEffect, useState } from "react";
import type { SpecVariant } from "../../bindings/SpecVariant";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { Dialog } from "../parts";
import { FALLBACK_VARIANTS, useAppSpecs } from "./SpecsSection";

/**
 * Host-wide Specmint defaults dialog: applies to every project set to "Follow app default",
 * and displays the four vendored Specmint variants with version, commit, and guidance.
 */
export function SpecsSettingsDialog({
  bridge,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
}) {
  const { settings, setSettings, loading, problem } = useAppSpecs(bridge);
  const variants = settings?.specmint.variants ?? FALLBACK_VARIANTS;

  const [on, setOn] = useState(false);
  const [folder, setFolder] = useState("");
  const [variant, setVariant] = useState<SpecVariant>("core");
  const [seeded, setSeeded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [refusal, setRefusal] = useState<string | null>(null);
  const [savedNote, setSavedNote] = useState<string | null>(null);

  useEffect(() => {
    if (settings && !seeded) {
      setOn(settings.app.on);
      setFolder(settings.app.folder ?? "");
      setVariant(settings.applied.variant);
      setSeeded(true);
    }
  }, [settings, seeded]);

  const save = async () => {
    setBusy(true);
    setRefusal(null);
    setSavedNote(null);
    const trimmed = folder.trim();
    const answer = await ask(bridge, null, {
      call: "specsSet",
      on,
      folder: trimmed === "" ? null : trimmed,
      variant,
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    if (answer.reply.reply === "specsSettings") {
      setSettings(answer.reply.settings);
      const eff = answer.reply.settings.applied;
      const summary = `App default specs saved: ${eff.on ? "on" : "off"} (${eff.variant} in ${eff.folder}).`;
      setSavedNote(summary);
      onSaid?.(summary);
    } else {
      setSavedNote("App default specs saved.");
      onSaid?.("App default specs saved.");
    }
  };

  const dirty =
    settings !== null &&
    (on !== settings.app.on || folder.trim() !== (settings.app.folder ?? "") || variant !== settings.applied.variant);

  return (
    <Dialog kind="settings" labelledBy="specs-settings-title" onClose={onClose}>
      <form
        className="dialog-form"
        onSubmit={(event) => {
          event.preventDefault();
          void save();
        }}
      >
        <h2 id="specs-settings-title">
          Specs settings
          {settings?.specmint.version ? <span className="specs-head-ver">Specmint v{settings.specmint.version}</span> : null}
        </h2>
        <p className="dialog-help">
          Default Specmint settings for projects that do not set their own override. Running coordinators on projects whose effective setting changes are notified automatically.
        </p>

        <label className="specs-toggle">
          <input
            type="checkbox"
            checked={on}
            disabled={busy || loading}
            onChange={(event) => {
              setOn(event.target.checked);
              setSavedNote(null);
              setRefusal(null);
            }}
          />
          <span>Enable Specmint specs by default</span>
        </label>

        <label>
          Default specs folder (relative to each project)
          <input
            name="appSpecsFolder"
            value={folder}
            disabled={busy || loading}
            placeholder=".specs"
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => {
              setFolder(event.target.value);
              setSavedNote(null);
              setRefusal(null);
            }}
          />
        </label>

        <fieldset className="project-section">
          <legend>Default variant (bundled Specmint)</legend>
          <p className="dialog-help">
            Every variant organizes work into phased specs and a <code>registry.md</code> table. Pick <strong>Markdown vs HTML</strong> output and <strong>Standard vs Test-first TDD</strong> workflow. Only one variant is given to a coordinator.
          </p>
          <div className="specs-variant-grid" role="radiogroup" aria-label="Default Specmint variant">
            {variants.map((item) => {
              const selected = variant === item.name;
              return (
                <label key={item.name} className="specs-variant-card" data-selected={selected ? "true" : undefined}>
                  <input
                    type="radio"
                    name="appSpecsVariant"
                    value={item.name}
                    checked={selected}
                    disabled={busy || loading}
                    onChange={() => {
                      setVariant(item.name);
                      setSavedNote(null);
                      setRefusal(null);
                    }}
                  />
                  <div className="specs-variant-head">
                    <span className="specs-variant-name">{item.name}</span>
                    <span className="specs-pill">{item.isHtml ? "HTML" : "Markdown"}</span>
                    <span className="specs-pill" data-tdd={item.isTdd ? "true" : undefined}>
                      {item.isTdd ? "TDD" : "Standard"}
                    </span>
                    {item.version ? (
                      <span className="specs-version">
                        v{item.version}
                        {item.commit ? ` · ${item.commit}` : ""}
                      </span>
                    ) : null}
                  </div>
                  <span className="specs-variant-desc">{item.details}</span>
                </label>
              );
            })}
          </div>
        </fieldset>

        {problem ? (
          <p className="dialog-refusal" role="alert">
            {problem}
          </p>
        ) : null}
        {refusal ? (
          <p className="dialog-refusal" role="alert">
            {refusal}
          </p>
        ) : null}
        {savedNote ? (
          <p className="dialog-note" role="status">
            {savedNote}
          </p>
        ) : null}

        <div className="dialog-actions">
          <button type="button" className="quiet-button" disabled={busy} onClick={onClose}>
            Close
          </button>
          <button type="submit" className="primary-button" disabled={busy || loading || !dirty}>
            {busy ? "Saving…" : "Save defaults"}
          </button>
        </div>
      </form>
    </Dialog>
  );
}
