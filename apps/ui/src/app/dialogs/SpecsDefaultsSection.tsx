import { useEffect, useState } from "react";
import type { SpecsSettingsView } from "../../bindings/SpecsSettingsView";
import type { SpecVariant } from "../../bindings/SpecVariant";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { FALLBACK_VARIANTS, useAppSpecs } from "./SpecsSection";

/** A section's save, as closing the dialog needs to know it: being sent, refused, or neither. */
export type SaveState = "idle" | "saving" | "refused";

/** The three settings as the form holds them. */
interface Form {
  on: boolean;
  folder: string;
  variant: SpecVariant;
}

const formOf = (view: SpecsSettingsView): Form => ({ on: view.app.on, folder: view.app.folder ?? "", variant: view.applied.variant });

/**
 * The form over a newer read of the host: what the person changed since `was` stays theirs,
 * the rest follows `held`. The form so differs from what the host holds only where the person
 * changed it, and a save cannot send back, from an old read, a setting they did not touch.
 */
function formOver(form: Form, was: SpecsSettingsView, held: SpecsSettingsView): Form {
  const old = formOf(was);
  const now = formOf(held);
  return {
    on: form.on !== old.on ? form.on : now.on,
    folder: form.folder.trim() !== old.folder ? form.folder : now.folder,
    variant: form.variant !== old.variant ? form.variant : now.variant,
  };
}

/**
 * Settings → Specs defaults: the host-wide Specmint defaults, for every project set to
 * "Follow app default", with the four bundled Specmint variants (version, commit, guidance).
 * Read when it is first shown (the dialog draws it then, not before), and read once more by
 * each save: the save carries all three settings, so the ones not changed here go back as the
 * host holds them at that moment.
 */
export function SpecsDefaultsSection({
  bridge,
  onSaid,
  onSaveState,
}: {
  bridge: Bridge;
  onSaid?: ((words: string) => void) | undefined;
  /** Told of each save: sent, refused, or over. */
  onSaveState?: ((state: SaveState) => void) | undefined;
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

  /** Puts the host's settings under the form: both move together, so only the person's changes count as edits. */
  const rest = (form: Form, held: SpecsSettingsView) => {
    setOn(form.on);
    setFolder(form.folder);
    setVariant(form.variant);
    setSettings(held);
  };

  useEffect(() => {
    if (settings && !seeded) {
      rest(formOf(settings), settings);
      setSeeded(true);
    }
  }, [settings, seeded]);

  /** The person changed something: what the last save said is over. */
  const edited = () => {
    setSavedNote(null);
    setRefusal(null);
    onSaveState?.("idle");
  };

  const save = async () => {
    if (!settings) {
      return;
    }
    setBusy(true);
    setRefusal(null);
    setSavedNote(null);
    onSaveState?.("saving");
    const refused = (why: string) => {
      setBusy(false);
      setRefusal(why);
      onSaveState?.("refused");
    };
    // Read again first: another window or `cf4` may have changed these since they were shown.
    const read = await ask(bridge, null, { call: "specsGet" });
    if (!read.ok) {
      refused(read.why);
      return;
    }
    if (read.reply.reply !== "specsSettings") {
      refused(`the host answered ${read.reply.reply}`);
      return;
    }
    const held = read.reply.settings;
    const next = formOver({ on, folder, variant }, settings, held);
    rest(next, held);
    const trimmed = next.folder.trim();
    const answer = await ask(bridge, null, {
      call: "specsSet",
      on: next.on,
      folder: trimmed === "" ? null : trimmed,
      variant: next.variant,
    });
    if (!answer.ok) {
      refused(answer.why);
      return;
    }
    setBusy(false);
    onSaveState?.("idle");
    if (answer.reply.reply === "specsSettings") {
      rest(formOf(answer.reply.settings), answer.reply.settings);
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
    <form
      className="settings-panel"
      onSubmit={(event) => {
        event.preventDefault();
        void save();
      }}
    >
      <div className="settings-panel-body">
        <div className="dialog-form settings-specs">
          <div className="dialog-header">
            <h3 className="settings-panel-title">
              Specs defaults
              {settings?.specmint.version ? <span className="specs-head-ver">Specmint v{settings.specmint.version}</span> : null}
            </h3>
            <p className="dialog-help">
              Default Specmint settings for projects that do not set their own override. Running coordinators on projects whose effective setting
              changes are notified automatically.
            </p>
          </div>

          <label className="specs-toggle">
            <input
              type="checkbox"
              checked={on}
              disabled={busy || loading}
              onChange={(event) => {
                setOn(event.target.checked);
                edited();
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
                edited();
              }}
            />
          </label>

          <fieldset className="project-section">
            <legend>Default variant (bundled Specmint)</legend>
            <p className="dialog-help">
              Every variant organizes work into phased specs and a <code>registry.md</code> table. Pick <strong>Markdown vs HTML</strong> output and{" "}
              <strong>Standard vs Test-first TDD</strong> workflow. Only one variant is given to a coordinator.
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
                        edited();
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
        </div>
      </div>

      <footer className="settings-foot">
        <div className="settings-foot-status">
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
          ) : !problem && !refusal ? (
            <p className="dialog-note">{loading ? "Reading the specs defaults…" : dirty ? "Edited, not saved yet." : "No unsaved changes."}</p>
          ) : null}
        </div>
        <div className="settings-foot-actions">
          <button type="submit" className="primary-button" disabled={busy || loading || !dirty}>
            {busy ? "Saving…" : "Save defaults"}
          </button>
        </div>
      </footer>
    </form>
  );
}
