// A stand-in for the host, for looking at the screens in a plain browser with no host and
// no harness. Nothing here is real: the board is made up, and the terminals show what a
// harness wrote in one recorded task. The window says so in its top bar.
//
// Each part of the made-up host is in a file of its own beside this one (`fixtureBoard`,
// `fixtureTeam`, ...): what it starts with, and how it answers. Here they are put together.

import type { BoardCall } from "../bindings/BoardCall";
import type { BoardView } from "../bindings/BoardView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ProjectView } from "../bindings/ProjectView";
import claudeUrl from "../terminal/replays/claude.bin?url";
import codexUrl from "../terminal/replays/codex.bin?url";
import piUrl from "../terminal/replays/pi.bin?url";
import { toBase64 } from "./bridge";
import { atRest, FIXTURE_BOARD, findFixtureRounds, fixtureConsensus, refused } from "./fixtureBoard";
import { type BrowserSeed, FixtureBrowser, LOGIN_REQUEST } from "./fixtureBrowser";
import { type CapabilitiesSeed, FIXTURE_PROVISION_MS, FixtureCapabilities, HARNESSES } from "./fixtureCapabilities";
import { BOOT_ID, DESKTOP_HOLDER, type DesktopSeed, FixtureDesktop, HOST_ID } from "./fixtureDesktop";
import { FixtureMemory } from "./fixtureMemory";
import { FixtureMessages } from "./fixtureMessages";
import { FIXTURE_SLUGS, FixtureProjects, NO_PROJECT } from "./fixtureProjects";
import { FixtureQuota } from "./fixtureQuota";
import { FixtureRoutines } from "./fixtureRoutines";
import { FixtureRules } from "./fixtureRules";
import { FixtureTeam } from "./fixtureTeam";
import type { Link, LinkState } from "./link";

export { FIXTURE_BOARD } from "./fixtureBoard";
export { FIXTURE_PROVISION_MS } from "./fixtureCapabilities";
export { fixtureMemorySearch } from "./fixtureMemory";
export { fixtureLogPage } from "./fixtureMessages";

const RECORDINGS: Record<string, string> = {
  "pane-chief": claudeUrl,
  "pane-w1": codexUrl,
  "pane-w2": piUrl,
  "pane-counsel": claudeUrl,
  "pane-counsel2": codexUrl,
  "pane-counsel3": piUrl,
};

/** How the made-up host starts where a test or a preview wants it otherwise than at rest. */
export interface FixtureSeed extends BrowserSeed, CapabilitiesSeed, DesktopSeed {}

/** Browser Use set to ConsensFlow, its runtime installed: the way to the CF4 browser is in Settings. */
const BROWSER_USE = { capabilities: { browserUse: "consensflow" }, ready: true } as const;

/** Computer Use set to ConsensFlow: its control is in the command bar. */
const COMPUTER_USE = { capabilities: { computerUse: "consensflow" } } as const;

/**
 * The made-up hosts a preview can be opened on, by `?preview=<name>`: the states worth looking
 * at that the plain one is some presses away from, or cannot come to.
 */
const PREVIEWS: Record<string, FixtureSeed> = {
  "capabilities-ready": { capabilities: { browserUse: "consensflow", computerUse: "consensflow" }, ready: true },
  "capabilities-codex-missing": { capabilities: { browserUse: "consensflow", computerUse: "consensflow" }, ready: true, noDesktopEngine: true },
  "capabilities-codex-mixed": BROWSER_USE,
  // What the CF4 browser waits for its owner to do, with and without an agent that waits for a sign-in.
  "login-request": { browserState: "ready", loginRequests: [LOGIN_REQUEST] },
  "browser-setup": { ...BROWSER_USE, browserState: "awaitingSetup" },
  "browser-allow": { ...BROWSER_USE, browserState: "awaitingAllow", loginRequests: [LOGIN_REQUEST] },
  "browser-disconnected": { ...BROWSER_USE, browserState: "disconnected", loginRequests: [LOGIN_REQUEST] },
  "browser-other-profile": {
    ...BROWSER_USE,
    signedInBrowser: {
      persistentBrowserKind: "unavailable",
      persistentBrowserLabel: "Microsoft Edge",
      persistentBrowserNotice: "The saved profile belongs to Microsoft Edge. Clear it to use Google Chrome.",
    },
  },
  // The one Computer Use control in each thing it does, and the two states only a warning under the bar tells.
  "computer-use": COMPUTER_USE,
  "computer-use-on": { ...COMPUTER_USE, desktopLease: { enabled: true, armed: true } },
  "computer-use-recovering": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: false, detail: "supervision renewal deadline expired" },
    autoRestoreRefusal: "waiting for host connection",
  },
  "computer-use-locked": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: false, detail: "macOS desktop screen is locked; unlock the desktop before using Computer Use." },
    autoRestoreRefusal: "macOS desktop screen is locked; unlock the desktop before using Computer Use.",
  },
  "computer-use-active": {
    ...COMPUTER_USE,
    desktopLease: { enabled: true, armed: true, state: "running", holder: DESKTOP_HOLDER, queue: [{ projectId: 2, projectSlug: "ledger", member: "w2", taskId: "T-9", queuedAtMs: Date.now() }] },
  },
  "computer-use-external": {
    ...COMPUTER_USE,
    desktopLease: {
      state: "externalBusy",
      holder: { ...DESKTOP_HOLDER, hostId: "another", hostLabel: "Build Mac", projectSlug: "ledger", member: "w3", actionMode: "external", expiresAtMs: 0 },
      detail: "held by another host (Build Mac, pid 4411)",
    },
  },
  "computer-use-cleanup-failed": { ...COMPUTER_USE, desktopLease: { state: "cleanupFailed", cleanupPending: true, stopLatched: true, detail: "input was not released" } },
};

/** The preview the page was opened on. None where there is no page, as in a test. */
function previewSeed(): FixtureSeed {
  const name = typeof location === "undefined" ? null : new URLSearchParams(location.search).get("preview");
  return (name !== null && PREVIEWS[name]) || {};
}

class FixtureLink implements Link {
  private listeners = new Set<(event: HostEvent) => void>();
  private readonly connected: LinkState = {
    kind: "connected",
    hostVersion: "made up",
    since: 1,
    host: {
      hostId: HOST_ID,
      bootId: BOOT_ID,
      os: "macos",
      arch: "aarch64",
      hostname: "demo",
      homeDir: "/Users/demo",
      pathSep: "/",
      capabilities: ["update-readiness", "member-mcp"],
    },
  };
  private change = FIXTURE_BOARD.change;
  private readonly rules = new FixtureRules(FIXTURE_SLUGS);
  private readonly projects = new FixtureProjects((slug) => this.changedOn(slug), this.rules);
  private readonly team = new FixtureTeam(() => {
    this.change += 1;
  });
  private readonly routines = new FixtureRoutines(FIXTURE_BOARD.project.slug, () => this.changedOn(FIXTURE_BOARD.project.slug));
  private readonly messages = new FixtureMessages();
  private readonly memory = new FixtureMemory();
  private readonly capabilities: FixtureCapabilities;
  private readonly browser: FixtureBrowser;
  private readonly desktop: FixtureDesktop;
  private readonly quota: FixtureQuota;

  constructor(seed: FixtureSeed) {
    const tell = (event: HostEvent) => this.tell(event);
    this.capabilities = new FixtureCapabilities(seed, tell);
    this.browser = new FixtureBrowser(seed, tell);
    this.desktop = new FixtureDesktop(seed, tell);
    this.quota = new FixtureQuota(tell);
  }

  /** Says something to every listener, as the host says it: after what brought it about is answered. */
  private tell(event: HostEvent): void {
    queueMicrotask(() => {
      for (const listener of this.listeners) listener(event);
    });
  }

  /** Says that a project's board changed. */
  private changedOn(project: string): void {
    this.change += 1;
    this.tell({ event: "boardChanged", project, change: this.change, listed: true });
  }

  /** The board of a made-up project: the recorded one while it is at work, and its team at rest otherwise. */
  private boardOf(project: ProjectView): BoardView {
    const own = project.slug === FIXTURE_BOARD.project.slug;
    const shared = {
      ...FIXTURE_BOARD,
      project,
      change: this.change,
      defaultTeamDiffering: this.team.differing(),
      routinesAttention: this.routines.attention(project.slug),
    };
    if (own && !project.paused) {
      const { members } = this.team;
      const consensus = fixtureConsensus(members);
      return { ...shared, members, ...(consensus ? { consensus } : {}) };
    }
    return { ...shared, unreadForYou: 0, tasks: own ? FIXTURE_BOARD.tasks : [], members: this.team.members.map((member) => atRest(member, project)) };
  }

  state(): LinkState {
    return this.connected;
  }

  onState(): () => void {
    return () => undefined;
  }

  onEvent(listener: (event: HostEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  async request(request: HostRequest): Promise<HostResponse> {
    switch (request.op) {
      case "paneAttach": {
        const url = RECORDINGS[request.pane_id];
        const bytes = url ? new Uint8Array(await (await fetch(url)).arrayBuffer()) : new Uint8Array();
        return {
          kind: "paneAttached",
          pane: { paneId: request.pane_id, alive: true, exitCode: null, cols: 120, rows: 40, seq: 1, rootStatus: null, subStatuses: [] },
          replay_base64: toBase64(bytes),
          replay_end_seq: 1,
          truncated: false,
          attach: 1,
          replay_chunked: false,
        };
      }
      case "board":
        return this.answer(request.call, request.project);
      case "hostCapabilitiesGet":
      case "hostCapabilitiesSet":
      case "hostCapabilitiesVerify":
        return this.capabilities.answer(request);
      case "hostBrowserProvision":
        await new Promise((done) => setTimeout(done, FIXTURE_PROVISION_MS));
        return this.capabilities.provisioned();
      case "browserAuthStatus":
      case "browserAuthOpen":
      case "browserAuthStop":
      case "browserAuthClear":
      case "browserLoginDone":
      case "browserLoginDismiss":
        return this.browser.answer(request);
      case "browserViewerStart":
        return { kind: "error", code: "browser-unavailable", message: "preview mode has no live browser viewer" };
      case "browserViewerInput":
        return { kind: "browserViewerAck" };
      case "browserViewerStop":
        return { kind: "browserViewerStopped" };
      case "desktopLeaseStatus":
      case "desktopSuperviseArm":
      case "desktopSuperviseRenew":
      case "desktopLeaseForceStop":
        return this.desktop.answer(request);
      case "quotaStatusGet":
      case "quotaRefresh":
      case "quotaThresholdSet":
        return this.quota.answer(request);
      default:
        return { kind: "ok" };
    }
  }

  /** What the made-up host answers a call to the board of the project `slug`. */
  private answer(call: BoardCall, slug: string | null): HostResponse {
    const project = this.projects.find(slug);
    switch (call.call) {
      case "projectList":
        return { kind: "board", reply: { reply: "projects", projects: this.projects.list() } };
      case "show":
        return project ? { kind: "board", reply: { reply: "board", board: this.boardOf(project) } } : refused(`no project ${slug ?? ""}`);
      case "projectStart":
        return this.projects.start(call);
      case "projectClose":
      case "projectResume":
      case "projectArchive":
      case "projectRestore":
      case "projectThreadStart":
      case "projectRename":
        return this.projects.answer(call, slug);
      case "harnesses":
        return {
          kind: "board",
          reply: {
            reply: "harnesses",
            harnesses: HARNESSES.map((h) => ({
              id: h.id,
              displayName: h.name,
              installed: h.installed,
              supportsMcp: !["agy", "devin", "grok"].includes(h.id),
              canGenerateImages: ["codex", "agy", "muse", "grok"].includes(h.id),
              canGenerateVideos: h.id === "muse" || h.id === "grok",
            })),
          },
        };
      case "models":
        return {
          kind: "board",
          reply: {
            reply: "models",
            harness: call.harness,
            listing: {
              models: [
                {
                  id: call.harness === "pi" ? "gpt-5.6-luna" : "default",
                  ...(call.harness === "pi" ? { provider: "openai" } : {}),
                  label: "Default model",
                  efforts: ["low", "high"],
                  defaultEffort: "low",
                  markedDefault: true,
                },
              ],
              readAt: Date.now(),
              freshness: { state: "fresh" },
              how: "preview",
            },
            read: `preview.${call.harness}`,
          },
        };
      case "ruleSetsList":
      case "ruleSetSave":
      case "ruleSetDelete":
      case "threadRulesGet":
      case "threadRulesSet":
        return this.rules.answer(call, slug);
      case "defaultTeamGet":
      case "defaultTeamSet":
      case "defaultCounselGet":
      case "defaultCounselSet":
      case "memberAdd":
      case "memberRemove":
      case "memberConsensusSet":
      case "membersAdd":
      case "teamApplyDefault":
        return this.team.answer(call);
      case "inbox":
      case "logPage":
      case "counselCopy":
        return this.messages.answer(call);
      case "memorySearch":
      case "memorySave":
      case "memoryWithdraw":
        return this.memory.answer(call, slug, project);
      case "routineList":
      case "routinePreview":
      case "routineRuns":
      case "routineSave":
      case "routineSetEnabled":
      case "routineRemove":
      case "routineRunNow":
        return project ? this.routines.answer(call, project, this.team.members) : NO_PROJECT;
      case "consensusShow": {
        const round = this.routines.roundOf(slug, call.round);
        return round ? { kind: "board", reply: { reply: "consensusRound", round } } : refused("no such round");
      }
      case "consensusSearch": {
        const rounds = project?.slug === FIXTURE_BOARD.project.slug ? findFixtureRounds(this.team.members, call.query) : [];
        return { kind: "board", reply: { reply: "consensusSearch", rounds, total_matches: rounds.length, has_more: false } };
      }
      case "nativeSpecList":
        return { kind: "board", reply: { reply: "nativeSpecs", specs: [] } };
      case "nativeSpecExport":
        return {
          kind: "board",
          reply: { reply: "nativeSpecExport", bundle: { projectSlug: slug ?? "pantry", exportedAtMs: Date.now(), specCount: 0, files: [] } },
        };
      default:
        return { kind: "error", code: "made-up", message: "this is a preview with made-up data: nothing is changed" };
    }
  }
}

/** The made-up host: as `seed` says or, where none is given, as the preview the page was opened on. */
export function fixtureLink(seed: FixtureSeed = previewSeed()): Link {
  return new FixtureLink(seed);
}
