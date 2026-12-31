// Stands in for playwright-core. What a page does is named by its address.
import { EventEmitter } from "node:events";
import fs from "node:fs";
import path from "node:path";

const PIXELS = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAD0lEQVR4nGP4jwMwDC0JALoev0Ewkwr8AAAAAElFTkSuQmCC";
const MIDDLE = { x: 5, y: 5 };
const LINK = { connected: true, tag: "a", hasDomActive: true, isFocused: true, hitPoint: MIDDLE, topPoint: MIDDLE };
const TITLES = {
  "title-cut-in-an-emoji": `Party ${"🎉".repeat(200)}`,
  "title-with-half-an-emoji": "Party \ud83c",
};

const LOG = new URL("./stub.log", import.meta.url);
const log = (line) => fs.appendFileSync(LOG, `${line}\n`);
const hasConnectedBefore = () => fs.existsSync(LOG) && fs.readFileSync(LOG, "utf8").includes("connect ");
const soon = (work) => void setTimeout(work, 50);

/** Everybody who listens to the running Chrome. */
const debuggers = new Set();
const tellDebuggers = (event, params) => debuggers.forEach((listener) => listener.emit(event, params));

/** A frame with one field that is not sensitive. A silent one does not say so. */
function makeFrame(name, parent = null) {
  const field = { evaluate: async () => ({ sensitive: false }) };
  const frame = {
    children: [],
    url: () => `https://${name}.test/`,
    parentFrame: () => parent,
    isDetached: () => false,
    frameElement: async () => name,
    evaluate: async () => {},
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

/** What sites embed to tell people from programs: a frame of the vendor, with the check in a frame of its own. */
function embedBotCheck(page) {
  // The link is in the middle of the page. A check that is not in the link is below it.
  const box = { x: 0, y: page.does("link-around") ? 0 : 100, width: 10, height: 10 };
  const isAt = (x, y) => x < box.x + box.width && y >= box.y && y < box.y + box.height;
  const iframe = {
    getBoundingClientRect: () => ({ left: box.x, top: box.y }),
    getRootNode: () => ({
      activeElement: page.does("with-the-focus") ? iframe : null,
      elementFromPoint: (x, y) => (isAt(x, y) && !page.does("under-a-cover") ? iframe : null),
    }),
  };
  const vendor = Object.assign(makeFrame("vendor", page.main), {
    url: () => "https://challenges.cloudflare.com/turnstile/if/ov2/normal",
    frameElement: async () => ({
      boundingBox: async () => box,
      evaluate: async (work, arg) => work(iframe, arg),
      dispose: async () => {},
    }),
  });
  return [vendor, Object.assign(makeFrame("check", vendor), { url: () => "about:srcdoc" })];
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

class Debugger extends EventEmitter {
  constructor(answers) {
    super();
    this.answers = answers;
    debuggers.add(this);
  }

  send = async (method, params) => this.answers[method]?.(params);
  detach = async () => void debuggers.delete(this);
}

/** Runs an expression in the page as the browser's debugger does, and describes the elements it lists. */
function makeCdpSession(page) {
  let listed;
  const unlessItHangs = (answer) => () => {
    if (!page.hangs) return answer();
    log(`no answer from ${page.url()}`);
    return new Promise(() => {});
  };
  const session = new Debugger({
    "Runtime.evaluate": ({ expression }) => {
      globalThis.document = page.document;
      listed = (0, eval)(expression);
      return { result: listed ? { objectId: "listed" } : {} };
    },
    "Runtime.getProperties": () => ({
      result: listed.map((_, at) => ({ value: { subtype: "node", objectId: String(at) } })),
    }),
    "DOM.describeNode": ({ objectId }) => ({ node: { shadowRoots: listed[objectId].closedRoots } }),
    "Page.enable": unlessItHangs(() => ({})),
    "Page.getFrameTree": unlessItHangs(() => ({ frameTree: { frame: { id: page.id } } })),
  });
  session.detach = unlessItHangs(session.detach);
  return session;
}

/** The folder Chrome saves in. There is one for the whole browser. */
let downloadFolder;
/** The start of this name that is short enough to be kept, and so the name an agent's file gets. */
const SHORTENED = `${"a".repeat(156)}.csv`;

/** Chrome saves a file that says where it came from. */
function chromeDownloads(frameId, name, content, { state = "completed", takes = 50 } = {}) {
  const guid = `${name}-${frameId}`;
  const filePath = path.join(downloadFolder, name);
  tellDebuggers("Browser.downloadWillBegin", { frameId, guid, suggestedFilename: name });
  setTimeout(() => {
    if (state === "completed") fs.writeFileSync(filePath, content);
    tellDebuggers("Browser.downloadProgress", { guid, state, filePath });
  }, takes);
}

let pagesMade = 0;

class Page extends EventEmitter {
  constructor(url = "about:blank") {
    super();
    Object.assign(this, { at: url, id: `page-${++pagesMade}`, closed: false, asked: [] });
    this.main = Object.assign(makeFrame("main"), { url: this.url });
    this.document = makeComponentDocument({ isClosed: false });
    this.keyboard = { down: async () => {}, up: async () => {}, press: async () => this.pressed() };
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
  mainFrame = () => this.main;
  frames = () => [this.main, ...(this.embedded ?? [])];
  viewportSize = () => ({ width: 800, height: 600 });
  title = async () => TITLES[this.at.split("/").at(-1)] ?? "Stub";
  waitForTimeout = async () => {};
  bringToFront = async () => log(`front ${this.at}`);
  setViewportSize = async () => {};
  emulateMedia = async () => {};
  addInitScript = async () => log(`script in ${this.at.split("#")[0]}`);
  ariaSnapshotJSON = async () => [{ role: "link", name: "Next", ref: "e1", active: true }];
  getByRef = () => ({
    evaluate: async () => LINK,
    click: async () => this.clicked(),
    elementHandle: async () => ({ ownerFrame: async () => this.frameOfLink(), dispose: async () => {} }),
  });
  frameOfLink = () => (this.does("link-in-the-captcha") ? this.embedded.at(-1) : this.main);
  waitForEvent = (event) => new Promise((resolve) => this.once(event, resolve));
  requests = () => new Promise((resolve) => setTimeout(() => resolve(this.asked), 300));

  async goto(url) {
    this.at = url.replace("redirects-to-login", "login");
    this.document = makeComponentDocument({ isClosed: this.does("closed-section") });
    this.emit("framenavigated", this.main);
    if (this.does("silent-frame")) this.embedded = [makeFrame("silent", this.main), makeFrame("answering", this.main)];
    if (this.does("embedded-frame")) this.embedded = [Object.assign(makeFrame("embedded", this.main), { id: "embedded" })];
    if (this.does("beside-a-frame-that-hangs")) this.embedded = [Object.assign(makeFrame("stuck", this.main), { hangs: true })];
    if (this.does("captcha")) this.embedded = embedBotCheck(this);
    this.hangs = this.does("waits-for-a-slow-site");
    this.answers(url);
    if (this.does("dies-soon")) soon(() => context.emit("close"));
    if (this.does("closes-soon")) soon(() => this.close());
    if (this.does("asks")) soon(() => context.emit("dialog", this.makeDialog()));
    if (this.does("while-the-owner-works")) {
      soon(() => {
        running.emit("dialog", running.show(new Page("https://owner.test/new-tab")).makeDialog());
        log("the owner works");
      });
    }
    if (this.does("goes-on")) {
      soon(() => {
        this.at = `${url.split("?")[0]}/next`;
        this.emit("framenavigated", this.main);
        this.answers(this.at);
      });
    }
  }

  /** The site answers with the document at `url`. */
  answers(url) {
    const isCheck = url.includes("bot-check") && !url.endsWith("/next");
    const status = this.does("status/401") ? 401 : isCheck ? 403 : 200;
    const headers = isCheck ? { "cf-mitigated": "challenge" } : {};
    const response = { status: () => status, url: () => url, headers: () => headers, request: () => request };
    const request = {
      method: () => "GET",
      isNavigationRequest: () => true,
      frame: () => this.main,
      existingResponse: () => response,
    };
    this.asked.push(request);
    this.emit("response", response);
  }

  async clicked() {
    if (this.does("click-fails")) throw new Error("the page is busy");
    if (this.does("opens-a-page")) return this.opensPage();
    if (context !== running) return void this.emit("download", this.makeDownload());
    if (this.does("downloads-nothing")) return;
    this.hangs = this.does("leaves-for-a-slow-site");
    let from = this.id;
    if (this.does("embedded-frame")) from = "embedded";
    if (this.does("in-a-new-frame")) {
      from = "added";
      tellDebuggers("Page.frameAttached", { frameId: from, parentFrameId: this.id });
    }
    if (this.does("in-a-new-page")) {
      from = "opened";
      tellDebuggers("Target.targetCreated", { targetInfo: { targetId: from, openerId: this.id } });
    }
    const name = this.does("a-long-name") ? SHORTENED.replace("a.", `${"a".repeat(40)}.`) : "report.csv";
    if (this.does("a-name-too-long-for-the-disk")) {
      chromeDownloads("owner", `${"a".repeat(300)}.csv`, "", { state: "canceled" });
    } else if (this.does("owner-downloads")) {
      const ofOwner = this.does("the-same-name") ? name : this.does("a-long-name") ? SHORTENED : "private.csv";
      chromeDownloads("owner", ofOwner, "the owner's");
    }
    const state = this.does("breaks-off") ? "canceled" : "completed";
    if (!this.does("only-owner")) chromeDownloads(from, name, this.at, { state, takes: this.does("takes-long") ? 11_000 : 50 });
  }

  /** As `window.open` does. Playwright announces a page only after its first answer, and to its opener only if that is still there. */
  opensPage() {
    const opened = new Page(this.does("opens-a-page-that-checks") ? "https://guarded.test/bot-check" : `${this.at}/opened`);
    running.targets.set(opened.id, opened);
    tellDebuggers("Target.targetCreated", { targetInfo: { targetId: opened.id, openerId: this.id } });
    if (this.does("and-closes-itself")) void this.close();
    soon(() => {
      opened.answers(opened.at);
      context.show(opened);
      if (!this.closed) this.emit("popup", opened);
      log(`opened ${opened.at}`);
    });
  }

  /** A key like Ctrl+Enter on a link opens a page without an opener. */
  pressed() {
    if (this.does("opens-by-key")) context.show(new Page(`${this.at}/new`));
  }

  makeDialog() {
    const answer = (how) => async () => log(`${how} the question of ${this.at}`);
    return { page: () => this, type: () => "confirm", accept: answer("accepted"), dismiss: answer("dismissed") };
  }

  async evaluate(work, arg) {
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
    running.targets.delete(this.id);
    tellDebuggers("Target.targetDestroyed", { targetId: this.id });
  }
}

class Context extends EventEmitter {
  open = [];
  /** What Chrome has open, also before Playwright announces it. */
  targets = new Map();
  pages = () => this.open.filter((page) => !page.closed);
  addInitScript = async () => log("script in every page");
  newCDPSession = async (page) => {
    if (page.does?.("closes-in-that-moment")) throw new Error("Target page, context or browser has been closed");
    return makeCdpSession(page);
  };
  close = async () => {};

  show(page) {
    if (!page.closed) this.targets.set(page.id, page);
    this.open.push(page);
    this.emit("page", page);
    return page;
  }

  async newPage(options) {
    if (options?.background) log("spare tab");
    return this.show(new Page());
  }

  waitForEvent(event, { predicate }) {
    return new Promise((resolve) => {
      this.on(event, (value) => predicate(value) && resolve(value));
    });
  }
}

const running = new Context();
/** The one browser of this process: a running Chrome, or one that was launched. */
let context = running;

/** The address says how Chrome answers. A number is the one of its process. What it does "at first" it does once. */
async function connectOverCDP(endpoint, options) {
  let how = endpoint.split("/").at(-1);
  if (how.includes("at-first") && hasConnectedBefore()) how = how.split("-")[0];
  log(`connect ${endpoint} ${JSON.stringify(options)}`);
  const fails = (why) => {
    throw new Error(`browserType.connectOverCDP: WebSocket error: ${why}\nCall log:\n  - <ws connecting> ${endpoint}`);
  };
  if (how.startsWith("asks")) await new Promise(() => {});
  if (how.startsWith("refuses")) fails(`${endpoint} 403 Forbidden`);
  if (how.startsWith("is-gone")) fails(`${endpoint} 404 Not Found`);
  if (how.startsWith("listens-nowhere")) fails("connect ECONNREFUSED 127.0.0.1:9");
  if (how.includes("hangs-up")) fails("socket hang up");
  if (!how.includes("without-tabs")) running.show(new Page("https://owner.test/mail"));
  const session = () =>
    new Debugger({
      "SystemInfo.getProcessInfo": () => ({
        processInfo: [{ type: "GPU", id: 1 }, { type: "browser", id: Number.parseInt(how, 10) }],
      }),
      "Target.createTarget": ({ url, background }) => {
        const page = new Page(url);
        log(`opened ${background ? "behind" : "in front"}`);
        soon(() => running.show(page));
        return { targetId: page.id };
      },
      "Target.getTargets": () => ({ targetInfos: [...running.targets.keys()].map((targetId) => ({ targetId, type: "page" })) }),
      "Target.closeTarget": ({ targetId }) => {
        if (!running.targets.has(targetId)) throw new Error("No target with given id found");
        return void running.targets.get(targetId).close();
      },
      "Target.activateTarget": ({ targetId }) => log(`front again ${running.open.find(({ id }) => id === targetId).at}`),
      "Browser.setDownloadBehavior": ({ behavior, downloadPath }) => {
        log(`downloads ${behavior}`);
        downloadFolder = downloadPath;
      },
    });
  const newBrowserCDPSession = async () => {
    if (how.includes("breaks-off")) throw new Error("Target page, context or browser has been closed");
    return session();
  };
  return { contexts: () => [running], newBrowserCDPSession, close: async () => log("let go") };
}

export const chromium = {
  connectOverCDP,
  launch: async () => ({ newContext: async () => (context = new Context()), close: async () => {} }),
};
