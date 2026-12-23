// Stands in for playwright-core. What a page does is named by its address.
import { EventEmitter } from "node:events";
import fs from "node:fs";

const PIXELS = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAD0lEQVR4nGP4jwMwDC0JALoev0Ewkwr8AAAAAElFTkSuQmCC";
const MIDDLE = { x: 5, y: 5 };
const LINK = { connected: true, tag: "a", hasDomActive: true, isFocused: true, hitPoint: MIDDLE, topPoint: MIDDLE };
const TITLES = {
  "title-cut-in-an-emoji": `Party ${"🎉".repeat(200)}`,
  "title-with-half-an-emoji": "Party \ud83c",
};

const log = (line) => fs.appendFileSync(new URL("./stub.log", import.meta.url), `${line}\n`);

/** A frame with one field that is not sensitive. A silent one does not say so. */
function makeFrame(name, parent = null) {
  const field = { evaluate: async () => ({ sensitive: false }) };
  const frame = {
    children: [],
    url: () => `https://${name}.test/`,
    parentFrame: () => parent,
    isDetached: () => false,
    frameElement: async () => name,
    locator: (selector) => ({
      what: `passwords in ${name}`,
      all: async () => {
        if (name === "silent") return new Promise(() => {});
        if (!selector.startsWith("iframe")) return [field];
        return frame.children.map((child) => ({
          what: `element of ${child}`,
          evaluate: async (isSame, target) => isSame(child, target),
        }));
      },
    }),
  };
  parent?.children.push(name);
  return frame;
}

/** A document whose whole view is a component with a scrolling box inside it, seen only if it is open. */
function makeComponentDocument({ isClosed }) {
  const host = { scrollLeft: 0, scrollTop: 0, parentElement: null, localName: "x-list", getRootNode: () => document };
  const box = { scrollLeft: 0, scrollTop: 0, parentElement: null, localName: "div", getRootNode: () => ({ host }) };
  const document = { box, defaultView: { scrollX: 0, scrollY: 0 }, elementFromPoint: () => host };
  if (isClosed) Object.assign(host, { localName: "section", closedRoots: [{ shadowRootType: "closed" }] });
  else host.shadowRoot = { elementFromPoint: () => box };
  return document;
}

/** Runs an expression in the page as the browser's debugger does, and describes the elements it lists. */
function makeCdpSession(page) {
  let listed;
  const answers = {
    "Runtime.evaluate": ({ expression }) => {
      globalThis.document = page.document;
      listed = (0, eval)(expression);
      return { result: listed ? { objectId: "listed" } : {} };
    },
    "Runtime.getProperties": () => ({
      result: listed.map((_, at) => ({ value: { subtype: "node", objectId: String(at) } })),
    }),
    "DOM.describeNode": ({ objectId }) => ({ node: { shadowRoots: listed[objectId].closedRoots } }),
  };
  return { send: async (method, params) => answers[method]?.(params), detach: async () => {} };
}

class Page extends EventEmitter {
  constructor({ url = "about:blank", status = 0, referrer = "" } = {}) {
    super();
    Object.assign(this, { at: url, status, referrer, closed: false, held: 0 });
    this.main = Object.assign(makeFrame("main"), { url: this.url });
    this.document = makeComponentDocument({ isClosed: false });
    this.keyboard = {
      down: async () => void (this.held += 1),
      up: async () => void (this.held -= 1),
      press: async () => this.pressed(),
    };
    this.mouse = {
      move: async () => {},
      wheel: async (_, distance) => {
        if (!this.does("at-its-end")) this.document.box.scrollTop += distance;
      },
    };
  }

  does = (what) => this.at.includes(what);
  url = () => this.at;
  isClosed = () => this.closed;
  opener = async () => null;
  mainFrame = () => this.main;
  frames = () => (this.does("silent-frame") ? [this.main, this.silent, this.answering] : [this.main]);
  viewportSize = () => ({ width: 800, height: 600 });
  title = async () => TITLES[this.at.split("/").at(-1)] ?? "Stub";
  waitForTimeout = async () => {};
  bringToFront = async () => {};
  ariaSnapshotJSON = async () => [{ role: "link", name: "Next", ref: "e1", active: true }];
  getByRef = () => ({ evaluate: async () => LINK, click: async () => this.clicked() });
  waitForEvent = (event) => new Promise((resolve) => this.once(event, resolve));

  async goto(url) {
    this.at = url.replace("redirects-to-login", "login");
    this.document = makeComponentDocument({ isClosed: this.does("closed-section") });
    this.emit("framenavigated", this.main);
    if (this.does("silent-frame")) {
      this.silent = makeFrame("silent", this.main);
      this.answering = makeFrame("answering", this.main);
    }
    const request = { method: () => "GET", isNavigationRequest: () => true, frame: () => this.main };
    const status = this.does("status/401") ? 401 : 200;
    this.emit("response", { status: () => status, url: () => url, headers: () => ({}), request: () => request });
    if (this.does("browser-dies-soon")) setTimeout(() => context.emit("close"), 50);
  }

  /** Enter with a modifier opens a tab. */
  pressed() {
    if (this.held > 0 && !this.does("no-new-tab")) this.openTab();
  }

  clicked() {
    if (this.does("late-tab")) this.once("close", () => this.openTab());
    else this.emit("download", this.makeDownload());
  }

  /** The tab arrives later, and names no opener. */
  openTab() {
    const from = this.at.split("#")[0];
    const referrer = this.does("to-another-site") ? `${new URL(from).origin}/` : from;
    setTimeout(() => context.emit("page", new Page({ url: `${from}/new`, status: 403, referrer })), 50);
  }

  async evaluate(work, arg) {
    const asked = String(work);
    if (asked.includes("document.referrer")) return this.referrer;
    if (asked.includes("responseStatus")) return this.status;
    if (work.name !== "readScrollOffsetsAt") return "";
    globalThis.document = this.document;
    return work(arg);
  }

  async screenshot({ path, mask }) {
    if (this.does("silent-frame-for-good")) throw new Error("page.screenshot: Timeout 15000ms exceeded.");
    log(`picture without ${mask.map((locator) => locator.what).join(", ")}`);
    fs.writeFileSync(path, Buffer.from(PIXELS, "base64"));
  }

  makeDownload() {
    return {
      suggestedFilename: () => `${"四半期報告".repeat(30)}.csv`,
      saveAs: async (target) => fs.writeFileSync(target, "a,b"),
      delete: async () => {},
      cancel: async () => {},
    };
  }

  async close() {
    if (this.closed) return;
    this.closed = true;
    log(`closed ${this.at}`);
    this.emit("close");
  }
}

const context = Object.assign(new EventEmitter(), {
  pages: () => [],
  newPage: async () => new Page(),
  newCDPSession: async (page) => makeCdpSession(page),
  close: async () => {},
});

export const chromium = {
  launch: async () => ({ newContext: async () => context, close: async () => {} }),
  launchPersistentContext: async () => context,
};
