import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { Dialog } from "../parts";
import { GlobalRulesSection, useGlobalRules } from "./GlobalRulesSection";
import { type SaveState, SpecsDefaultsSection } from "./SpecsDefaultsSection";

/** A section of the app's settings. */
export type SettingsSection = "rules" | "specs";

const SECTIONS: ReadonlyArray<{ id: SettingsSection; title: string }> = [
  { id: "rules", title: "Global rules" },
  { id: "specs", title: "Specs defaults" },
];

/** What a host says it can do when it keeps global rules. */
const GLOBAL_RULES = "global-rules";

/**
 * Settings (the gear): what the person sets once for a whole host, whatever project is open
 * or none. Two sections, both kept on the host named in the head: Global rules and Specs
 * defaults. The window keys it by machine and connection, so another host starts it afresh.
 *
 * A section stays mounted once it has been shown, and the rules' drafts are held here, so
 * nothing typed is lost by looking at the other. Specs defaults are not drawn, and so not
 * read, before they are first shown: what a save sends was read when the person looked.
 *
 * Closing asks first, in the dialog itself. A save already sent is waited for, never offered
 * for discarding: it closes when the host has saved, and stays, on that section with the
 * host's words, when the host refused. Rules edited and not sent are asked about once.
 */
export function AppSettingsDialog({
  bridge,
  hostLabel,
  isRemote = false,
  connected = true,
  host,
  initialSection = "rules",
  onOpenMachineSettings,
  onSaid,
  onClose,
}: {
  bridge: Bridge;
  /** "Local", or the remote machine's name. */
  hostLabel: string;
  isRemote?: boolean | undefined;
  /** Whether the host is reached right now. */
  connected?: boolean | undefined;
  /** The connected host, for what it can do. */
  host?: HostIdentityInfo | undefined;
  initialSection?: SettingsSection | undefined;
  onOpenMachineSettings?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  onClose: () => void;
}) {
  const [section, setSection] = useState<SettingsSection>(initialSection);
  // What the host could do when it was last reached: a brief drop does not make it "too old".
  const hostHasRules = Boolean(host?.capabilities.includes(GLOBAL_RULES));
  const [supported, setSupported] = useState(hostHasRules);
  useEffect(() => {
    if (connected) {
      setSupported(hostHasRules);
    }
  }, [connected, hostHasRules]);

  // Read when first shown, not while Global rules is looked at: an old read would be saved back.
  const [specsShown, setSpecsShown] = useState(initialSection === "specs");
  if (section === "specs" && !specsShown) {
    setSpecsShown(true);
  }

  const rules = useGlobalRules(bridge, supported);
  const unsaved = rules.unsaved;
  // A resolve of an Architect / Advisor rules conflict is waited for, and holds the dialog open when refused, as a save is.
  const rulesSave: SaveState = rules.busy ? "saving" : rules.refusal !== null || rules.resolveRefusal !== null ? "refused" : "idle";
  const [specsSave, setSpecsSave] = useState<SaveState>("idle");
  const saveOf = (id: SettingsSection) => (id === "rules" ? rulesSave : specsSave);
  const saving = SECTIONS.filter((one) => saveOf(one.id) === "saving");
  const pending = saving.length > 0;

  // "ask": rules are edited and not sent, discard them? "wait": a save is sent, close after it.
  const [leaving, setLeaving] = useState<"ask" | "wait" | null>(null);
  /** The sections whose saves the close is waiting for. */
  const waited = useRef(new Set<SettingsSection>());
  const now = useRef({ unsaved, pending, onClose });
  now.current = { unsaved, pending, onClose };
  const mayClose = () => {
    if (now.current.pending) {
      // Sent already: not to be discarded, and not left before the host has answered.
      setLeaving("wait");
      return false;
    }
    if (now.current.unsaved > 0) {
      setLeaving("ask");
      return false;
    }
    return true;
  };
  useEffect(() => {
    if (leaving === "ask" && (pending || unsaved === 0)) {
      // Being saved, or saved: nothing is left to ask about until Close is pressed again.
      setLeaving(null);
      return;
    }
    if (leaving !== "wait") {
      return;
    }
    for (const one of saving) {
      waited.current.add(one.id);
    }
    if (pending) {
      return;
    }
    // Answered. Refused: back to editing it, with what was typed and the host's words. Saved:
    // the close goes on as any close does, so rules still only typed are asked about first.
    const refused = SECTIONS.find((one) => waited.current.has(one.id) && saveOf(one.id) === "refused");
    waited.current.clear();
    setLeaving(!refused && unsaved > 0 ? "ask" : null);
    if (refused) {
      setSection(refused.id);
    } else if (unsaved === 0) {
      now.current.onClose();
    }
  });

  const tabs = useRef<HTMLDivElement>(null);
  // Opened on its section's tab, not on Close: the keyboard goes on from there into the section.
  useEffect(() => {
    tabs.current?.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
  }, []);
  const tabKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") {
      return;
    }
    event.preventDefault();
    const at = SECTIONS.findIndex((one) => one.id === section);
    const to = SECTIONS[(at + (event.key === "ArrowRight" ? 1 : SECTIONS.length - 1)) % SECTIONS.length];
    if (to) {
      setSection(to.id);
      tabs.current?.querySelector<HTMLButtonElement>(`#settings-tab-${to.id}`)?.focus();
    }
  };

  return (
    <Dialog kind="app-settings" labelledBy="app-settings-title" onClose={onClose} mayClose={mayClose}>
      <header className="settings-head">
        <div className="settings-head-title">
          <h2 id="app-settings-title">Settings</h2>
          <span className="settings-host" data-remote={isRemote ? "true" : undefined} title="These settings are kept on this host">
            Host: {hostLabel}
          </span>
        </div>
        <button
          type="button"
          className="quiet-button"
          onClick={() => {
            if (mayClose()) {
              onClose();
            }
          }}
        >
          Close
        </button>
        <p className="dialog-help">
          Kept on this host, for every project on it. <strong className="settings-no-secrets">Do not store secrets or tokens here</strong>: what you
          write is kept as plain text and handed to agents.
        </p>
      </header>

      {leaving === "wait" && pending ? (
        <div className="settings-leave" data-saving="true" role="status">
          <span>
            Saving the {saving.map((one) => one.title.toLowerCase()).join(" and ")}… Settings closes as soon as the host has answered.
          </span>
        </div>
      ) : leaving === "ask" && unsaved > 0 && !pending ? (
        <div className="settings-leave" role="alert">
          <span>
            {unsaved} global rules {unsaved === 1 ? "block is" : "blocks are"} edited and not saved.
          </span>
          <button
            type="button"
            className="quiet-button"
            autoFocus
            onClick={() => {
              setLeaving(null);
              setSection("rules");
            }}
          >
            Keep editing
          </button>
          <button
            type="button"
            className="danger-button"
            onClick={() => {
              // Only what was not sent can be discarded: a save on its way is waited for.
              if (now.current.pending) {
                setLeaving("wait");
              } else {
                onClose();
              }
            }}
          >
            Discard and close
          </button>
        </div>
      ) : null}

      <div className="settings-tabs" role="tablist" aria-label="Settings sections" ref={tabs} onKeyDown={tabKey}>
        {SECTIONS.map((one) => (
          <button
            key={one.id}
            type="button"
            role="tab"
            id={`settings-tab-${one.id}`}
            className="settings-tab"
            aria-selected={section === one.id}
            aria-controls={`settings-panel-${one.id}`}
            tabIndex={section === one.id ? 0 : -1}
            onClick={() => setSection(one.id)}
          >
            {one.title}
            {one.id === "rules" && unsaved > 0 ? <span className="settings-tab-flag">{unsaved} unsaved</span> : null}
          </button>
        ))}
      </div>

      <div className="settings-tabpanel" role="tabpanel" id="settings-panel-rules" aria-labelledby="settings-tab-rules" hidden={section !== "rules"}>
        <GlobalRulesSection
          model={rules}
          supported={supported}
          connected={connected}
          hostLabel={hostLabel}
          onOpenMachineSettings={
            onOpenMachineSettings
              ? () => {
                  // Leaves Settings too: not while a save is sent and not answered.
                  if (!now.current.pending) {
                    onOpenMachineSettings();
                  }
                }
              : undefined
          }
        />
      </div>
      <div className="settings-tabpanel" role="tabpanel" id="settings-panel-specs" aria-labelledby="settings-tab-specs" hidden={section !== "specs"}>
        {specsShown ? <SpecsDefaultsSection bridge={bridge} onSaid={onSaid} onSaveState={setSpecsSave} /> : null}
      </div>
    </Dialog>
  );
}
