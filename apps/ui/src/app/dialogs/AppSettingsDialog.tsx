import { type KeyboardEvent, useEffect, useRef, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { Bridge } from "../../host/bridge";
import type { HostIdentityInfo } from "../../host/link";
import { Dialog } from "../parts";
import { listed } from "../projectForms";
import { QUOTA_THRESHOLDS_CAPABILITY, type QuotaStatusState } from "../useQuotaStatus";
import { CapabilitiesSection, type SaveState } from "./CapabilitiesSection";
import { DefaultCounselSection } from "./DefaultCounselSection";
import { DefaultTeamSection } from "./DefaultTeamSection";
import { GlobalRulesSection, useGlobalRules } from "./GlobalRulesSection";
import { QuotaSection } from "./QuotaSection";

/** A section of the app's settings. */
export type SettingsSection = "rules" | "defaultTeam" | "defaultCounsel" | "capabilities" | "quota";

const SECTIONS: ReadonlyArray<{ id: SettingsSection; title: string }> = [
  { id: "rules", title: "Global rules" },
  { id: "defaultTeam", title: "Default team" },
  { id: "defaultCounsel", title: "Default Counsel & Consensus" },
  { id: "capabilities", title: "Capabilities" },
  { id: "quota", title: "Quota" },
];

/** What a host says it can do when it keeps global rules, capability settings, a CF4 browser, and quota thresholds. */
const GLOBAL_RULES = "global-rules";
const HOST_CAPABILITIES = "host-capabilities";
const BROWSER_USE = "browser-use";

/** Whether the host could do this when it was last reached: a brief drop does not make it "too old". */
function useHostCan(host: HostIdentityInfo | undefined, connected: boolean, capability: string): boolean {
  const can = Boolean(host?.capabilities.includes(capability));
  const [could, setCould] = useState(can);
  useEffect(() => {
    if (connected) {
      setCould(can);
    }
  }, [connected, can]);
  return could;
}

/**
 * Settings (the gear): what the person sets once for a whole host, whatever project is open
 * or none. Each section is kept on the host named in the head.
 * The window keys it by machine and connection, so another host starts it afresh.
 *
 * A section stays mounted once it has been shown, and the rules' drafts are held here, so
 * nothing typed is lost by looking at another. Capabilities is not drawn, and so not read,
 * before it is first shown.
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
  browserReach,
  browserAuth,
  onBrowserAuth,
  quota,
  initialQuotaScope,
  initialSection = "rules",
  onOpenMachineSettings,
  onSaid,
  onCapabilitiesView,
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
  browserReach?: number | null | undefined;
  browserAuth?: BrowserAuthSessionView | null | undefined;
  onBrowserAuth?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  quota?: QuotaStatusState | undefined;
  initialQuotaScope?: string | undefined;
  initialSection?: SettingsSection | undefined;
  onOpenMachineSettings?: (() => void) | undefined;
  onSaid?: ((words: string) => void) | undefined;
  /** Told of the host's capabilities each time it answers with them in Capabilities: read, saved, checked or installed. */
  onCapabilitiesView?: ((view: HostCapabilitiesView) => void) | undefined;
  onClose: () => void;
}) {
  const [section, setSection] = useState<SettingsSection>(initialSection);
  const supported = useHostCan(host, connected, GLOBAL_RULES);
  const capabilitiesSupported = useHostCan(host, connected, HOST_CAPABILITIES);
  const canBrowserUse = useHostCan(host, connected, BROWSER_USE);
  const quotaSupported = useHostCan(host, connected, QUOTA_THRESHOLDS_CAPABILITY);

  // Read when first shown, not while another section is looked at: an old read would be saved back.
  const [shown, setShown] = useState<ReadonlySet<SettingsSection>>(() => new Set([initialSection]));
  if (!shown.has(section)) {
    setShown(new Set(shown).add(section));
  }

  const rules = useGlobalRules(bridge, supported);
  const rulesUnsaved = rules.dirty.length;
  const [defaultTeamUnsaved, setDefaultTeamUnsaved] = useState(0);
  const [defaultCounselUnsaved, setDefaultCounselUnsaved] = useState(0);
  const unsaved = rulesUnsaved + defaultTeamUnsaved + defaultCounselUnsaved;
  /** How much each section holds typed and not sent. */
  const unsent: Partial<Record<SettingsSection, number>> = { rules: rulesUnsaved, defaultTeam: defaultTeamUnsaved, defaultCounsel: defaultCounselUnsaved };
  const edited = SECTIONS.filter((one) => unsent[one.id]);
  const [defaultTeamSave, setDefaultTeamSave] = useState<SaveState>("idle");
  const [defaultCounselSave, setDefaultCounselSave] = useState<SaveState>("idle");
  const [capabilitiesSave, setCapabilitiesSave] = useState<SaveState>("idle");
  const [quotaSave, setQuotaSave] = useState<SaveState>("idle");
  const saves: Record<SettingsSection, SaveState> = {
    rules: rules.busy ? "saving" : rules.refusal !== null ? "refused" : "idle",
    defaultTeam: defaultTeamSave,
    defaultCounsel: defaultCounselSave,
    capabilities: capabilitiesSave,
    quota: quotaSave,
  };
  const saveOf = (id: SettingsSection) => saves[id];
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

  // Leaves Settings too: not while a save is sent and not answered.
  const openMachineSettings = onOpenMachineSettings
    ? () => {
        if (!now.current.pending) {
          onOpenMachineSettings();
        }
      }
    : undefined;

  const tabs = useRef<HTMLDivElement>(null);
  // Opened on its section's tab, not on Close: the keyboard goes on from there into the section.
  useEffect(() => {
    tabs.current?.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus();
  }, []);
  const tabKey = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight" && event.key !== "Home" && event.key !== "End") {
      return;
    }
    event.preventDefault();
    const at = SECTIONS.findIndex((one) => one.id === section);
    const to =
      event.key === "Home"
        ? SECTIONS[0]
        : event.key === "End"
          ? SECTIONS[SECTIONS.length - 1]
          : SECTIONS[(at + (event.key === "ArrowRight" ? 1 : SECTIONS.length - 1)) % SECTIONS.length];
    if (to) {
      setSection(to.id);
      tabs.current?.querySelector<HTMLButtonElement>(`#settings-tab-${to.id}`)?.focus();
    }
  };

  return (
    <Dialog kind="app-settings" labelledBy="app-settings-title" onClose={onClose} mayClose={mayClose}>
      <header className="settings-head">
        <div className="settings-head-title">
          <h2 id="app-settings-title">App settings</h2>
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
            Saving the {listed(saving.map((one) => one.title.toLowerCase()))}… App settings closes as soon as the host has answered.
          </span>
        </div>
      ) : leaving === "ask" && unsaved > 0 && !pending ? (
        <div className="settings-leave" role="alert">
          <span>
            {edited.length > 1
              ? `${listed(edited.map(({ id, title }) => `${title} (${unsent[id]})`))} have unsaved changes.`
              : rulesUnsaved > 0
                ? `${rulesUnsaved} global rules ${rulesUnsaved === 1 ? "block is" : "blocks are"} edited and not saved.`
                : defaultTeamUnsaved > 0
                  ? `Default team has ${defaultTeamUnsaved} unsaved ${defaultTeamUnsaved === 1 ? "slot change" : "slot changes"}.`
                  : `Default Counsel & Consensus has ${defaultCounselUnsaved} unsaved ${defaultCounselUnsaved === 1 ? "change" : "changes"}.`}
          </span>
          <button
            type="button"
            className="quiet-button"
            autoFocus
            onClick={() => {
              setLeaving(null);
              if (edited[0] && !edited.some((one) => one.id === section)) {
                setSection(edited[0].id);
              }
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

      <div className="settings-tabs" role="tablist" aria-label="App settings sections" ref={tabs} onKeyDown={tabKey}>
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
            {unsent[one.id] ? <span className="settings-tab-flag">{unsent[one.id]} unsaved</span> : null}
          </button>
        ))}
      </div>

      <div className="settings-tabpanel" role="tabpanel" id="settings-panel-rules" aria-labelledby="settings-tab-rules" hidden={section !== "rules"}>
        <GlobalRulesSection model={rules} supported={supported} connected={connected} hostLabel={hostLabel} onOpenMachineSettings={openMachineSettings} />
      </div>
      <div
        className="settings-tabpanel"
        role="tabpanel"
        id="settings-panel-defaultTeam"
        aria-labelledby="settings-tab-defaultTeam"
        hidden={section !== "defaultTeam"}
      >
        {shown.has("defaultTeam") ? (
          <DefaultTeamSection
            bridge={bridge}
            connected={connected}
            hostLabel={hostLabel}
            onDirtyCount={setDefaultTeamUnsaved}
            onSaveState={setDefaultTeamSave}
            onSaid={onSaid}
          />
        ) : null}
      </div>
      <div
        className="settings-tabpanel"
        role="tabpanel"
        id="settings-panel-defaultCounsel"
        aria-labelledby="settings-tab-defaultCounsel"
        hidden={section !== "defaultCounsel"}
      >
        {shown.has("defaultCounsel") ? (
          <DefaultCounselSection
            bridge={bridge}
            connected={connected}
            hostLabel={hostLabel}
            onDirtyCount={setDefaultCounselUnsaved}
            onSaveState={setDefaultCounselSave}
            onSaid={onSaid}
          />
        ) : null}
      </div>
      <div
        className="settings-tabpanel"
        role="tabpanel"
        id="settings-panel-capabilities"
        aria-labelledby="settings-tab-capabilities"
        hidden={section !== "capabilities"}
      >
        {shown.has("capabilities") ? (
          <CapabilitiesSection
            bridge={bridge}
            supported={capabilitiesSupported}
            connected={connected}
            canBrowserUse={canBrowserUse}
            browserReach={browserReach}
            browserAuth={browserAuth}
            onBrowserAuth={onBrowserAuth}
            hostLabel={hostLabel}
            isRemote={isRemote}
            onOpenMachineSettings={openMachineSettings}
            onSaid={onSaid}
            onSaveState={setCapabilitiesSave}
            onCapabilitiesView={onCapabilitiesView}
          />
        ) : null}
      </div>
      <div
        className="settings-tabpanel"
        role="tabpanel"
        id="settings-panel-quota"
        aria-labelledby="settings-tab-quota"
        hidden={section !== "quota"}
      >
        {shown.has("quota") ? (
          <QuotaSection
            bridge={bridge}
            supported={quotaSupported}
            connected={connected}
            hostLabel={hostLabel}
            quota={quota}
            focusScope={initialQuotaScope}
            onOpenMachineSettings={openMachineSettings}
            onSaid={onSaid}
            onSaveState={setQuotaSave}
          />
        ) : null}
      </div>
    </Dialog>
  );
}
