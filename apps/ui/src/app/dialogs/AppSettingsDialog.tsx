import { useEffect, useState } from "react";
import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";
import type { HostCapabilitiesView } from "../../bindings/HostCapabilitiesView";
import type { Bridge } from "../../host/bridge";
import { blocksWords } from "../globalRules";
import { Dialog } from "../parts";
import { listed } from "../projectForms";
import type { QuotaStatusState } from "../useQuotaStatus";
import { CapabilitiesSection, type SaveState } from "./CapabilitiesSection";
import { DefaultCounselSection } from "./DefaultCounselSection";
import { DefaultTeamSection } from "./DefaultTeamSection";
import { QuotaSection } from "./QuotaSection";
import { RuleSetsSection } from "./RuleSetsSection";
import { LeaveStrip, SettingsTabs, useLeaving } from "./settingsParts";

/** A section of the app's settings. */
export type SettingsSection = "rules" | "defaultTeam" | "defaultCounsel" | "capabilities" | "quota";

const SECTIONS: ReadonlyArray<{ id: SettingsSection; title: string }> = [
  { id: "rules", title: "Rules" },
  { id: "defaultTeam", title: "Default team" },
  { id: "defaultCounsel", title: "Default Counsel & Consensus" },
  { id: "capabilities", title: "Capabilities" },
  { id: "quota", title: "Quota" },
];

/**
 * Settings (the gear): what the person sets once for a whole host, whatever project is open
 * or none. Each section is kept on the host named in the head.
 * The window keys it by machine and connection, so another host starts it afresh.
 *
 * A section is drawn, and so read, when it is first shown, and stays mounted from then on:
 * nothing typed is lost by looking at another. Closing asks about it first (`useLeaving`).
 */
export function AppSettingsDialog({
  bridge,
  hostLabel,
  isRemote = false,
  connected = true,
  since,
  browserReach,
  browserAuth,
  onBrowserAuth,
  quota,
  initialQuotaScope,
  initialSection = "rules",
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
  /** Advances on reconnect and when host events were missed. */
  since?: number | null | undefined;
  browserReach?: number | null | undefined;
  browserAuth?: BrowserAuthSessionView | null | undefined;
  onBrowserAuth?: ((reach: number, session: BrowserAuthSessionView) => void) | undefined;
  quota?: QuotaStatusState | undefined;
  initialQuotaScope?: string | undefined;
  initialSection?: SettingsSection | undefined;
  onSaid?: ((words: string) => void) | undefined;
  /** Told of the host's capabilities each time it answers with them in Capabilities: read, saved, checked or installed. */
  onCapabilitiesView?: ((view: HostCapabilitiesView) => void) | undefined;
  onClose: () => void;
}) {
  const [section, setSection] = useState<SettingsSection>(initialSection);

  // Read when first shown, not while another section is looked at: an old read would be saved back.
  const [shown, setShown] = useState<ReadonlySet<SettingsSection>>(() => new Set([initialSection]));
  if (!shown.has(section)) {
    setShown(new Set(shown).add(section));
  }

  const [rulesUnsaved, setRulesUnsaved] = useState(0);
  const [defaultTeamUnsaved, setDefaultTeamUnsaved] = useState(0);
  const [defaultCounselUnsaved, setDefaultCounselUnsaved] = useState(0);
  const unsaved = rulesUnsaved + defaultTeamUnsaved + defaultCounselUnsaved;
  /** How much each section holds typed and not sent. */
  const unsent: Partial<Record<SettingsSection, number>> = { rules: rulesUnsaved, defaultTeam: defaultTeamUnsaved, defaultCounsel: defaultCounselUnsaved };
  const edited = SECTIONS.filter((one) => unsent[one.id]);
  const [rulesSave, setRulesSave] = useState<SaveState>("idle");
  const [defaultTeamSave, setDefaultTeamSave] = useState<SaveState>("idle");
  const [defaultCounselSave, setDefaultCounselSave] = useState<SaveState>("idle");
  const [capabilitiesSave, setCapabilitiesSave] = useState<SaveState>("idle");
  const [quotaSave, setQuotaSave] = useState<SaveState>("idle");
  const leave = useLeaving<SettingsSection>({
    unsaved,
    saves: { rules: rulesSave, defaultTeam: defaultTeamSave, defaultCounsel: defaultCounselSave, capabilities: capabilitiesSave, quota: quotaSave },
    onRefused: setSection,
    onClose,
  });

  // Opened on its section's tab, not on Close: the keyboard goes on from there into the section.
  // Done here and not by the tabs: the dialog moves the focus as it is shown, after they are drawn.
  useEffect(() => {
    document.getElementById(`settings-tab-${initialSection}`)?.focus();
  }, []);

  return (
    <Dialog kind="app-settings" labelledBy="app-settings-title" onClose={onClose} mayClose={leave.mayClose}>
      <header className="settings-head">
        <div className="settings-head-title">
          <h2 id="app-settings-title">App settings</h2>
          <span className="settings-host" data-remote={isRemote ? "true" : undefined} title="These settings are kept on this host">
            Host: {hostLabel}
          </span>
        </div>
        <button type="button" className="quiet-button" onClick={leave.close}>
          Close
        </button>
        <p className="dialog-help">
          Kept on this host. <strong className="settings-no-secrets">Do not store secrets or tokens here</strong>: what you
          write is kept as plain text and handed to agents.
        </p>
      </header>

      <LeaveStrip
        leave={leave}
        waits={`Saving the ${listed(SECTIONS.filter(({ id }) => leave.saving.includes(id)).map(({ title }) => title.toLowerCase()))}… App settings closes as soon as the host has answered.`}
        asks={
          edited.length > 1
            ? `${listed(edited.map(({ id, title }) => `${title} (${unsent[id]})`))} have unsaved changes.`
            : rulesUnsaved > 0
              ? `${blocksWords(rulesUnsaved)} of a rule set ${rulesUnsaved === 1 ? "is" : "are"} edited and not saved.`
              : defaultTeamUnsaved > 0
                ? `Default team has ${defaultTeamUnsaved} unsaved ${defaultTeamUnsaved === 1 ? "slot change" : "slot changes"}.`
                : `Default Counsel & Consensus has ${defaultCounselUnsaved} unsaved ${defaultCounselUnsaved === 1 ? "change" : "changes"}.`
        }
        onStay={() => {
          if (edited[0] && !edited.some((one) => one.id === section)) {
            setSection(edited[0].id);
          }
        }}
      />

      <SettingsTabs
        prefix="settings"
        label="App settings sections"
        tabs={SECTIONS.map((one) => ({ ...one, unsaved: unsent[one.id] }))}
        current={section}
        onPick={setSection}
      />

      <div className="settings-tabpanel" role="tabpanel" id="settings-panel-rules" aria-labelledby="settings-tab-rules" hidden={section !== "rules"}>
        {shown.has("rules") ? (
          <RuleSetsSection bridge={bridge} connected={connected} onDirtyCount={setRulesUnsaved} onSaveState={setRulesSave} />
        ) : null}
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
            connected={connected}
            since={since}
            browserReach={browserReach}
            browserAuth={browserAuth}
            onBrowserAuth={onBrowserAuth}
            hostLabel={hostLabel}
            isRemote={isRemote}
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
            connected={connected}
            hostLabel={hostLabel}
            quota={quota}
            focusScope={initialQuotaScope}
            onSaid={onSaid}
            onSaveState={setQuotaSave}
          />
        ) : null}
      </div>
    </Dialog>
  );
}
