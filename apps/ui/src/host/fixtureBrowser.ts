// The made-up host's one CF4 browser, and who waits for a sign-in in it.

import type { BrowserAuthSessionView } from "../bindings/BrowserAuthSessionView";
import type { BrowserLoginRequestView } from "../bindings/BrowserLoginRequestView";
import type { HostEvent } from "../bindings/HostEvent";
import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";

/** The browser signed-in sessions run in on the made-up host: a vendor's own, as where Chrome is installed, in the host's words for it. */
export const PERSISTENT_BROWSER = {
  persistentBrowserKind: "vendorSigned",
  persistentBrowserLabel: "Google Chrome",
  persistentBrowserNotice: "Using Google Chrome with ConsensFlow's isolated host profile directory (never touches personal browser profiles).",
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

/** Canonical origin of an http(s) URL, or `undefined` when absent or invalid. */
function originOf(raw: string | undefined): string | undefined {
  if (!raw) return undefined;
  try {
    const parsed = new URL(raw);
    return parsed.origin === "null" ? undefined : parsed.origin;
  } catch {
    return undefined;
  }
}

export interface BrowserSeed {
  /** Agents waiting for the owner to sign in. */
  loginRequests?: BrowserLoginRequestView[];
}

type BrowserRequest = Extract<
  HostRequest,
  { op: "browserAuthStatus" | "browserAuthOpen" | "browserAuthResume" | "browserAuthStop" | "browserAuthClear" | "browserLoginDismiss" }
>;

export class FixtureBrowser {
  private session: BrowserAuthSessionView;

  constructor(
    seed: BrowserSeed,
    private readonly tell: (event: HostEvent) => void,
  ) {
    const firstActiveLogin = seed.loginRequests?.find((one) => !one.openError);
    this.session = {
      state: firstActiveLogin ? "awaitingLogin" : "idle",
      ...PERSISTENT_BROWSER,
      interactiveViewerAvailable: false,
      viewerTokenActive: false,
      updatedAtMs: Date.now(),
      ...(seed.loginRequests?.length ? { pendingLoginRequests: seed.loginRequests } : {}),
      ...(firstActiveLogin ? { activeLoginOrigin: firstActiveLogin.origin } : {}),
    };
  }

  answer(request: BrowserRequest): HostResponse {
    switch (request.op) {
      case "browserAuthStatus":
        return { kind: "browserAuth", session: this.session };
      case "browserAuthOpen": {
        const requestedOrigin = originOf(request.url);
        if (
          request.focus_if_open &&
          this.session.state === "awaitingLogin" &&
          this.session.activeLoginOrigin &&
          requestedOrigin &&
          this.session.activeLoginOrigin !== requestedOrigin
        ) {
          return {
            kind: "error",
            code: "browser-auth-busy",
            message: `Another manual sign-in is already open for ${this.session.activeLoginOrigin}. Finish or dismiss it first.`,
          };
        }
        const clearedPending = (this.session.pendingLoginRequests ?? []).map((one) => {
          if (!requestedOrigin || one.origin !== requestedOrigin || one.openError === undefined) {
            return one;
          }
          const { openError: _, ...rest } = one;
          return rest;
        });
        const nextOrigin =
          request.focus_if_open && this.session.state === "awaitingLogin"
            ? (this.session.activeLoginOrigin ?? requestedOrigin)
            : requestedOrigin;
        return this.become({
          state: "awaitingLogin",
          activeLoginOrigin: nextOrigin,
          pendingLoginRequests: clearedPending,
        });
      }
      // Resume hands the browser back and tells whoever waited for the active sign-in: no one waits for it after.
      case "browserAuthResume": {
        const active = this.session.activeLoginOrigin;
        const remaining = active ? (this.session.pendingLoginRequests ?? []).filter((one) => one.origin !== active) : [];
        return this.become({ state: "authenticated", activeLoginOrigin: undefined, pendingLoginRequests: remaining });
      }
      case "browserAuthStop":
        return this.become({ state: "stopped", activeLoginOrigin: undefined });
      case "browserAuthClear":
        return this.become({ state: "idle", activeLoginOrigin: undefined, pendingLoginRequests: [] });
      case "browserLoginDismiss": {
        const pending = this.session.pendingLoginRequests ?? [];
        const dismissed = pending.find((one) => one.id === request.request_id);
        const remaining = pending.filter((one) => one.id !== request.request_id);
        const openedForThis =
          dismissed !== undefined && this.session.state === "awaitingLogin" && this.session.activeLoginOrigin === dismissed.origin;
        return this.become({
          pendingLoginRequests: remaining,
          ...(openedForThis ? { state: "stopped", activeLoginOrigin: undefined } : {}),
        });
      }
    }
  }

  /** The CF4 browser as it becomes, said to every listener as the host says it. */
  private become(change: Partial<Omit<BrowserAuthSessionView, "activeLoginOrigin">> & { activeLoginOrigin?: string | undefined }): HostResponse {
    const { pendingLoginRequests: prevWaiting, activeLoginOrigin: prevOrigin, ...prev } = this.session;
    const nextState = change.state ?? prev.state;
    const waiting = "pendingLoginRequests" in change ? change.pendingLoginRequests : prevWaiting;
    const nextOrigin = "activeLoginOrigin" in change ? change.activeLoginOrigin : prevOrigin;
    const { pendingLoginRequests: _, activeLoginOrigin: __, ...restChange } = change;
    // As the host tells it: no list at all where no one waits, and no activeLoginOrigin outside awaitingLogin.
    this.session = {
      ...prev,
      ...restChange,
      updatedAtMs: Math.max(Date.now(), this.session.updatedAtMs + 1),
      ...(waiting?.length ? { pendingLoginRequests: waiting } : {}),
      ...(nextState === "awaitingLogin" && nextOrigin ? { activeLoginOrigin: nextOrigin } : {}),
    };
    this.tell({ event: "browserAuthChanged", session: this.session });
    return { kind: "browserAuth", session: this.session };
  }
}
