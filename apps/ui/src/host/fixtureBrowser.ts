// The made-up host's one CF4 browser, what it waits for its owner to do, and who waits for a sign-in in it.

import type { BrowserAuthSessionView } from "../bindings/BrowserAuthSessionView";
import type { BrowserAuthState } from "../bindings/BrowserAuthState";
import type { BrowserLoginRequestView } from "../bindings/BrowserLoginRequestView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";

/** The browser signed-in sessions run in on the made-up host: a vendor's own, as where Chrome is installed, in the host's words for it. */
export const PERSISTENT_BROWSER = {
  persistentBrowserKind: "vendorSigned",
  persistentBrowserLabel: "Google Chrome",
  persistentBrowserNotice: "Version 159. Runs in ConsensFlow's isolated host profile directory (never touches personal browser profiles).",
} as const;

/** Two agents of two projects waiting for the same sign-in, merged into one request as the host merges them. */
export const LOGIN_REQUEST: BrowserLoginRequestView = {
  id: "login-1",
  hostLabel: "demo",
  origin: "https://accounts.example.com",
  url: "https://accounts.example.com/signin?continue=billing",
  requesters: [
    { projectId: 1, projectSlug: "pantry", member: "w1", taskId: "T-4", reason: "Needs the supplier portal to read this week's price list." },
    { projectId: 2, projectSlug: "ledger", member: "w2", taskId: "T-9", reason: "Needs the billing dashboard to export invoices." },
  ],
  createdAtMs: Date.now(),
  expiresAtMs: Date.now() + 15 * 60_000,
};

export interface BrowserSeed {
  /** What the browser is doing. Not open where nothing is said. */
  browserState?: BrowserAuthState;
  /** Which browser signed-in sessions run in, or why there is none. */
  signedInBrowser?: Pick<BrowserAuthSessionView, "persistentBrowserKind" | "persistentBrowserLabel" | "persistentBrowserNotice">;
  /** Agents waiting for the owner to sign in. */
  loginRequests?: BrowserLoginRequestView[];
}

type BrowserRequest = Extract<
  HostRequest,
  { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthStop" | "browserAuthClear" | "browserLoginDone" | "browserLoginDismiss" }
>;

/**
 * Where a press of Open, Connect or Show browser leads. Nobody is there to follow the steps or to
 * click Allow in the made-up Chrome, so showing its window does that too.
 */
const OPENED: Record<BrowserAuthState, BrowserAuthState> = {
  idle: "awaitingAllow",
  stopped: "awaitingAllow",
  disconnected: "awaitingAllow",
  awaitingSetup: "awaitingAllow",
  starting: "awaitingAllow",
  awaitingAllow: "ready",
  ready: "ready",
};

const runs = (state: BrowserAuthState) => state !== "idle" && state !== "stopped";
const refused = (code: string, message: string): HostResponse => ({ kind: "error", code, message });

export class FixtureBrowser {
  private session: BrowserAuthSessionView;

  constructor(
    { browserState: state = "idle", signedInBrowser = PERSISTENT_BROWSER, loginRequests = [] }: BrowserSeed,
    private readonly tell: (event: HostEvent) => void,
  ) {
    this.session = {
      state,
      browserRunning: runs(state),
      ...signedInBrowser,
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: Date.now(),
      ...(loginRequests.length ? { pendingLoginRequests: loginRequests } : {}),
    };
  }

  answer(request: BrowserRequest): HostResponse {
    const pending = this.session.pendingLoginRequests ?? [];
    switch (request.op) {
      case "browserAuthStatus":
        return { kind: "browserAuth", session: this.session };
      case "browserAuthOpen": {
        if (request.request_id !== undefined && !pending.some((one) => one.id === request.request_id)) {
          return refused("login-request-cancelled", "that sign-in request is no longer pending");
        }
        if (this.session.persistentBrowserKind === "unavailable") {
          return refused("browser-unavailable", this.session.persistentBrowserNotice ?? "This host has no browser for signed-in pages.");
        }
        return this.become(OPENED[this.session.state], pending);
      }
      case "browserAuthStop":
        return this.become("stopped", pending);
      case "browserAuthClear":
        // A new profile belongs to no other browser.
        this.session = { ...this.session, ...PERSISTENT_BROWSER };
        return this.become("idle", []);
      case "browserLoginDone":
        if (this.session.state !== "ready") {
          return refused("browser-not-connected", "Agents cannot use the CF4 browser yet. Connect it first, then choose Done.");
        }
        return this.become(this.session.state, pending.filter((one) => one.id !== request.request_id));
      case "browserLoginDismiss":
        return this.become(this.session.state, pending.filter((one) => one.id !== request.request_id));
    }
  }

  /** The CF4 browser as it becomes, said to every listener as the host says it: with no list at all where no one waits. */
  private become(state: BrowserAuthState, waiting: BrowserLoginRequestView[]): HostResponse {
    const { pendingLoginRequests: _, ...rest } = this.session;
    this.session = {
      ...rest,
      state,
      browserRunning: runs(state),
      updatedAtMs: Math.max(Date.now(), this.session.updatedAtMs + 1),
      ...(waiting.length ? { pendingLoginRequests: waiting } : {}),
    };
    this.tell({ event: "browserAuthChanged", session: this.session });
    return { kind: "browserAuth", session: this.session };
  }
}
