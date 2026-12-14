import { useEffect, useState } from "react";
import type { BundledSpecVariant } from "../../bindings/BundledSpecVariant";
import type { ProjectView } from "../../bindings/ProjectView";
import type { SpecVariant } from "../../bindings/SpecVariant";
import type { SpecsOverride } from "../../bindings/SpecsOverride";
import type { SpecsSettingsView } from "../../bindings/SpecsSettingsView";
import { ask } from "../../host/board";
import type { Bridge } from "../../host/bridge";
import { DEFAULT_SPECS_FOLDER, distinctSpecsFolder, normalizeSpecsFolder, peersSharingSpecsFolder, projectsNamed } from "../projectForms";

/** Static fallback descriptions shown before `specsGet` resolves (or in minimal test harnesses). */
export const FALLBACK_VARIANTS: readonly BundledSpecVariant[] = [
  {
    name: "core",
    skill: "specmint-core",
    version: null,
    commit: null,
    about: "Markdown specs",
    details:
      "Writes phased SPEC.md files and a registry.md table. Lightest in git diffs and token cost; best default for general coding.",
    isHtml: false,
    isTdd: false,
  },
  {
    name: "core-html",
    skill: "specmint-core-html",
    version: null,
    commit: null,
    about: "Interactive HTML spec pages",
    details:
      "Writes rich SPEC.html pages with shared CSS/JS assets, wireframes, mockups, and interactive phase navigation.",
    isHtml: true,
    isTdd: false,
  },
  {
    name: "tdd",
    skill: "specmint-tdd",
    version: null,
    commit: null,
    about: "Test-first Markdown specs",
    details:
      "Like core (Markdown), plus red-green-refactor rules, test-first phase contracts, and verification requirements.",
    isHtml: false,
    isTdd: true,
  },
  {
    name: "tdd-html",
    skill: "specmint-tdd-html",
    version: null,
    commit: null,
    about: "Test-first HTML spec pages",
    details:
      "Combines test-first TDD contracts with interactive SPEC.html pages, wireframes, and shared CSS/JS assets.",
    isHtml: true,
    isTdd: true,
  },
];

type Mode = "follow" | "on" | "off";

function modeOf(on: boolean | null | undefined): Mode {
  if (on === true) return "on";
  if (on === false) return "off";
  return "follow";
}

function onOf(mode: Mode): boolean | null {
  if (mode === "on") return true;
  if (mode === "off") return false;
  return null;
}

/** Loads the host's app-wide Specmint settings and embedded bundle metadata. */
export function useAppSpecs(bridge: Bridge): {
  settings: SpecsSettingsView | null;
  setSettings: (next: SpecsSettingsView) => void;
  loading: boolean;
  problem: string | null;
} {
  const [settings, setSettings] = useState<SpecsSettingsView | null>(null);
  const [loading, setLoading] = useState(true);
  const [problem, setProblem] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    void ask(bridge, null, { call: "specsGet" }).then((answer) => {
      if (!alive) return;
      setLoading(false);
      if (answer.ok && answer.reply.reply === "specsSettings") {
        setSettings(answer.reply.settings);
        setProblem(null);
      } else if (!answer.ok) {
        setProblem(answer.why);
      }
    });
    return () => {
      alive = false;
    };
  }, [bridge]);

  return { settings, setSettings, loading, problem };
}

/** Formats a variant override object, omitting unset keys or returning `undefined` when all follow app defaults. */
export function normalizeOverride(mode: Mode, folderRaw: string, variantRaw: string): SpecsOverride | undefined {
  const on = onOf(mode);
  const folder = folderRaw.trim();
  const variant = variantRaw === "" ? null : (variantRaw as SpecVariant);
  if (on === null && folder === "" && variant === null) {
    return undefined;
  }
  const out: SpecsOverride = {};
  if (on !== null) out.on = on;
  if (folder !== "") out.folder = folder;
  if (variant !== null) out.variant = variant;
  return out;
}

/**
 * Per-project Specmint section shared by `ProjectSettingsDialog` (saves directly via `projectSpecsSet`)
 * and `NewProjectDialog` (draft values submitted with `projectStart`).
 *
 * Projects in one folder may keep their specs in one specs folder: it is said, with who shares
 * it, and never refused. The person shares it on purpose or takes another folder.
 */
export function SpecsSection({
  bridge,
  initial,
  projectSlug,
  sameFolderPeers = [],
  suggestedFolderHint = "",
  hasRunningCoordinator = false,
  onDraftChange,
  onSharedChange,
  onSaved,
  onOpenAppDefaults,
}: {
  bridge: Bridge;
  initial?: SpecsOverride | null | undefined;
  /** When set, renders a `Save specs` button that calls `projectSpecsSet` for this project. */
  projectSlug?: string | undefined;
  /** The other projects in this project's folder: those whose specs folder this one's is are named. */
  sameFolderPeers?: readonly ProjectView[] | undefined;
  /** What a specs folder of this project's own is named after (`.specs-<hint>`): its slug, or its name. */
  suggestedFolderHint?: string | undefined;
  hasRunningCoordinator?: boolean | undefined;
  onDraftChange?: ((next: SpecsOverride | undefined) => void) | undefined;
  /** Told whether a peer shares this project's specs folder as the form stands: the dialog says so where it names the folder. */
  onSharedChange?: ((shared: boolean) => void) | undefined;
  onSaved?: (() => void) | undefined;
  onOpenAppDefaults?: (() => void) | undefined;
}) {
  const { settings } = useAppSpecs(bridge);
  const variants = settings?.specmint.variants ?? FALLBACK_VARIANTS;
  const appOn = settings?.app.on ?? false;
  const appFolder = settings?.applied.folder ?? DEFAULT_SPECS_FOLDER;
  const appVariant: SpecVariant = settings?.applied.variant ?? "core";

  const [mode, setMode] = useState<Mode>(() => modeOf(initial?.on));
  const [folder, setFolder] = useState<string>(() => initial?.folder ?? "");
  const [variant, setVariant] = useState<string>(() => initial?.variant ?? "");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const [refusal, setRefusal] = useState<string | null>(null);

  const initialKey = JSON.stringify([projectSlug ?? null, initial?.on ?? null, initial?.folder ?? null, initial?.variant ?? null]);
  useEffect(() => {
    setMode(modeOf(initial?.on));
    setFolder(initial?.folder ?? "");
    setVariant(initial?.variant ?? "");
    // Keep any confirmation status visible until the user edits or switches projects.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [initialKey]);

  const emitDraft = (nextMode: Mode, nextFolder: string, nextVariant: string) => {
    setNote(null);
    setRefusal(null);
    onDraftChange?.(normalizeOverride(nextMode, nextFolder, nextVariant));
  };

  const disabledFields = mode === "off";
  const effectiveFolder = normalizeSpecsFolder(folder, appFolder);
  const sharedSpecsPeers = peersSharingSpecsFolder(sameFolderPeers, onOf(mode) ?? appOn, effectiveFolder, appOn, appFolder);
  const ownFolder = distinctSpecsFolder(suggestedFolderHint, sameFolderPeers, appFolder);
  const shared = sharedSpecsPeers.length > 0;
  useEffect(() => {
    onSharedChange?.(shared);
  }, [onSharedChange, shared]);
  const effectiveVariantName: SpecVariant = variant === "" ? appVariant : (variant as SpecVariant);
  const effectiveVariant = variants.find((v) => v.name === effectiveVariantName) ?? variants[0];
  const bundleTag = effectiveVariant?.version
    ? `v${effectiveVariant.version}${effectiveVariant.commit ? ` (${effectiveVariant.commit})` : ""}`
    : null;

  const isDirty =
    mode !== modeOf(initial?.on) ||
    folder.trim() !== (initial?.folder ?? "") ||
    variant !== (initial?.variant ?? "");

  const save = async () => {
    if (!projectSlug) return;
    setBusy(true);
    setNote(null);
    setRefusal(null);
    const trimmed = folder.trim();
    const answer = await ask(bridge, projectSlug, {
      call: "projectSpecsSet",
      on: onOf(mode),
      folder: trimmed === "" ? null : trimmed,
      variant: variant === "" ? null : (variant as SpecVariant),
    });
    setBusy(false);
    if (!answer.ok) {
      setRefusal(answer.why);
      return;
    }
    const suffix = hasRunningCoordinator
      ? "Running coordinator notified."
      : "Applies when the coordinator starts.";
    if (answer.reply.reply === "projectSpecs") {
      const eff = answer.reply.effective;
      setNote(
        eff.on
          ? `Saved — specs on (${eff.variant} in ${eff.folder}). ${suffix}`
          : `Saved — specs off for this project. ${suffix}`,
      );
    } else {
      setNote(`Saved. ${suffix}`);
    }
    onSaved?.();
  };

  return (
    <fieldset className="project-section specs-section">
      <legend>Specs (Specmint{settings?.specmint.version ? ` v${settings.specmint.version}` : ""})</legend>
      <p className="dialog-help">
        Give the Chief and leads a bundled Specmint skill to plan phased specs inside this project.{" "}
        {onOpenAppDefaults ? (
          <button type="button" className="link-button" onClick={onOpenAppDefaults}>
            Edit specs defaults in Settings…
          </button>
        ) : null}
      </p>
      <div className="specs-controls">
        <label>
          Specs in this project
          <select
            name="specsMode"
            value={mode}
            disabled={busy}
            onChange={(event) => {
              const next = event.target.value as Mode;
              setMode(next);
              emitDraft(next, folder, variant);
            }}
          >
            <option value="follow">
              {settings ? `Follow app default (${appOn ? "on" : "off"})` : "Follow app default"}
            </option>
            <option value="on">On</option>
            <option value="off">Off</option>
          </select>
        </label>
        <label>
          Specs folder
          <input
            name="specsFolder"
            value={folder}
            disabled={busy || disabledFields}
            placeholder={appFolder}
            autoComplete="off"
            spellCheck={false}
            onChange={(event) => {
              const next = event.target.value;
              setFolder(next);
              emitDraft(mode, next, variant);
            }}
            onKeyDown={(event) => {
              if (event.key === "Enter" && projectSlug) {
                event.preventDefault();
                void save();
              }
            }}
          />
        </label>
        <label>
          Specmint variant
          <select
            name="specsVariant"
            value={variant}
            disabled={busy || disabledFields}
            onChange={(event) => {
              const next = event.target.value;
              setVariant(next);
              emitDraft(mode, folder, next);
            }}
          >
            <option value="">{settings ? `As app default (${appVariant})` : "As app default"}</option>
            {variants.map((item) => (
              <option key={item.name} value={item.name}>
                {item.name} — {item.about}
              </option>
            ))}
          </select>
        </label>
      </div>
      {effectiveVariant && !disabledFields ? (
        <div className="specs-variant-summary">
          <span className="specs-pill">{effectiveVariant.isHtml ? "HTML" : "Markdown"}</span>
          <span className="specs-pill" data-tdd={effectiveVariant.isTdd ? "true" : undefined}>
            {effectiveVariant.isTdd ? "Test-first TDD" : "Standard"}
          </span>
          <span className="specs-variant-desc">{effectiveVariant.details}</span>
          {bundleTag ? <span className="specs-version">{bundleTag}</span> : null}
        </div>
      ) : null}
      {shared ? (
        <div className="dialog-note specs-shared-warning">
          <p className="dialog-note" role="status" data-tone="pending">
            <strong>Shared specs folder.</strong> {projectsNamed(sharedSpecsPeers)} also{" "}
            {sharedSpecsPeers.length === 1 ? "keeps its" : "keep their"} specs in <code>{effectiveFolder}</code> in
            this project folder, so these boards read and write the same specs, <code>registry.md</code> included.
            Keep sharing it on purpose, choose another Specs folder, or turn Specs off for this project: no file
            already on disk is moved, changed or deleted.
          </p>
          {/* Beside what is announced, not in it: its folder follows the project's name as it is typed. */}
          <button
            type="button"
            className="link-button"
            disabled={busy}
            onClick={() => {
              setFolder(ownFolder);
              emitDraft(mode, ownFolder, variant);
            }}
          >
            Use {ownFolder} instead
          </button>
        </div>
      ) : null}
      {projectSlug ? (
        <div className="specs-save-row">
          <button type="button" className="quiet-button" disabled={busy || !isDirty} onClick={() => void save()}>
            {busy ? "Saving…" : "Save specs"}
          </button>
          {note ? (
            <span className="dialog-note" role="status">
              {note}
            </span>
          ) : null}
        </div>
      ) : null}
      {refusal ? (
        <p className="dialog-refusal" role="alert">
          {refusal}
        </p>
      ) : null}
    </fieldset>
  );
}
