// The projects on the host, kept as the host has them.
//
// The host announces each change of a board with the project it is a change of, and says
// when the list of projects changed with it: a project added, renamed or described. So the
// window asks for the list once, and again whenever the host says so, or a board is
// announced that it does not list; never twice at once.

import type { HostEvent } from "../bindings/HostEvent";
import type { ProjectView } from "../bindings/ProjectView";
import type { Bridge } from "../host/bridge";

export interface ProjectsWatchOptions {
  bridge: Bridge;
  onProjects: (projects: ProjectView[]) => void;
  /** The list could not be read, and why. */
  onProblem?: (why: string) => void;
}

export class ProjectsWatch {
  private readonly options: ProjectsWatchOptions;
  private stopListening: (() => void) | null = null;
  /** The projects listed, by their short names; none until the list is there. */
  private known: Set<string> | null = null;
  private asking = false;
  /** Asked for while an asking was under way: asked again when that one is back. */
  private askAgain = false;
  private stopped = false;

  constructor(options: ProjectsWatchOptions) {
    this.options = options;
  }

  start(): void {
    this.stopListening = this.options.bridge.onEvent((event) => this.heard(event));
    void this.ask();
  }

  stop(): void {
    this.stopped = true;
    this.stopListening?.();
    this.stopListening = null;
  }

  /** Asks for the list again whatever was announced. */
  refresh(): void {
    if (this.asking) {
      this.askAgain = true;
    } else {
      void this.ask();
    }
  }

  private heard(event: HostEvent): void {
    if (event.event !== "boardChanged") {
      return;
    }
    if (this.asking) {
      // What comes back may be older than this.
      this.askAgain = true;
    } else if (event.listed || (this.known !== null && !this.known.has(event.project))) {
      // The host says the list changed (a project added, renamed or described); or the
      // board is one the window does not list, which a host that says nothing shows too.
      void this.ask();
    }
  }

  private async ask(): Promise<void> {
    this.asking = true;
    this.askAgain = false;
    try {
      const reply = await this.options.bridge.request({ op: "board", member: null, project: null, call: { call: "projectList" }, session: null });
      if (this.stopped) {
        return;
      }
      if (reply.kind === "board" && reply.reply.reply === "projects") {
        this.known = new Set(reply.reply.projects.map((project) => project.slug));
        this.options.onProjects(reply.reply.projects);
      } else if (reply.kind === "error") {
        this.options.onProblem?.(reply.message);
      } else {
        this.options.onProblem?.(`the host answered ${reply.kind}`);
      }
    } catch (error) {
      if (!this.stopped) {
        this.options.onProblem?.(error instanceof Error ? error.message : String(error));
      }
    } finally {
      this.asking = false;
    }
    if (!this.stopped && this.askAgain) {
      void this.ask();
    }
  }
}
