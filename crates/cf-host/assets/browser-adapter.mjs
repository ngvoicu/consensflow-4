// ConsensFlow 4 host-private Playwright library adapter (`BCU-08`, `m-4556`).
//
// Strictly line-delimited JSON-RPC over private stdin/stdout pipes:
// - Zero TCP debug ports or exposed CDP endpoints for automation sessions.
// - Zero dependency on personal Chrome profiles or Playwright browser extensions.
// - Chromium sandbox enforced ON by default (`chromiumSandbox: true`) unless explicit opt-in.
// - Authenticated (`controlledPersistent`) mode emits ONLY strict structured metadata
//   (`origin+pathname`, redacted safe title, structural element catalog with short strictly
//   sanitized non-sensitive control labels — NEVER body text, form input values, password/OTP
//   fields, tokens/secrets, query strings, fragments, console errors, or raw vendor errors).
// - Layer 3 diagnostics invoke real local `lighthouse` when installed (returning `unavailable`
//   instead of synthetic scores when absent) and real `largest-contentful-paint` entries only.
// - Exits cleanly on stdin EOF (parent-death containment) or SIGTERM/SIGINT/SIGHUP.

import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import readline from "node:readline";
import { pathToFileURL } from "node:url";

const MAX_ITEMS = 16;
const MAX_ITEM_CHARS = 240;
const MAX_OBSERVATION_CHARS = 14000;
const MAX_AUTH_LABEL_CHARS = 64;
const AUTH_SENSITIVE_FIELD_RE =
  /(password|passwd|passphrase|passcode|pwd|(?<![a-z0-9])(?:pass|sid|sig)(?![a-z0-9])|signature|otp|totp|token|access[-_\s]?token|refresh[-_\s]?token|id[-_\s]?token|secret|client[-_\s]?secret|code|pin|cvv|cvc|ssn|one-time-code|cc-number|cc-csc|mfa|2fa|verify|auth|api[-_\s]?key|apikey|bearer|credential|private[-_\s]?key|access[-_\s]?key|session[-_\s]?id|sessionid|recovery[-_\s]?key|seed[-_\s]?phrase|mnemonic)/i;
const AUTH_TOKEN_PREFIX_RE =
  /\b(?:(?:sk|pk|rk|ak)(?=[-_.\d])|(?:ghp|gho|ghu|ghs|ghr|glpat|xoxb|xoxp|xoxa|xoxs)(?=[-_])|aiza|akia|asia|ya29(?=\.)|eyj)[a-z0-9._~+/-]{6,}/i;
const AUTH_JWT_RE = /\b[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/;
const AUTH_EMAIL_RE = /\b[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}\b/;
const AUTH_QUERY_URL_RE = /(?:https?|wss?|devtools|chrome-devtools):\/\/\S+|[?#][^\s]+/i;
const AUTH_KV_SECRET_RE =
  /(?<![a-z0-9])(?:token|access[-_\s]?token|refresh[-_\s]?token|id[-_\s]?token|secret|client[-_\s]?secret|password|passwd|passphrase|passcode|pass|pwd|api[-_\s]?key|apikey|private[-_\s]?key|auth|authorization|cookie|session|session[-_\s]?id|sessionid|sid|sig|signature|jwt|otp|totp|code|pin|bearer)\s*[:=]\s*\S+/i;
const AUTH_BEARER_BASIC_RE = /\b(?:bearer|basic)\s+[A-Za-z0-9._~+/=-]{4,}/i;
const AUTH_STANDALONE_OTP_RE = /\b\d(?:[\s.-]*\d){3,}\b/;
const SENSITIVE_QUERY_KEYS = new Set([
  "token",
  "access_token",
  "refresh_token",
  "id_token",
  "auth",
  "authorization",
  "password",
  "passwd",
  "pass",
  "pwd",
  "secret",
  "client_secret",
  "key",
  "api_key",
  "apikey",
  "session",
  "session_id",
  "sessionid",
  "sid",
  "cookie",
  "jwt",
  "bearer",
  "otp",
  "totp",
  "code",
  "pin",
  "sig",
  "signature",
]);

let shuttingDown = false;
let mode = "disposable";
let playwrightMod = null;
let playwrightModulePath = null;
let executablePath = null;
let allowNoSandbox = false;
let browser = null;
let context = null;
let tabCounter = 0;
let activeTabRef = null;
let generation = 0;
const tabs = new Map(); // tabRef -> Page
const tabState = new Map(); // tabRef -> { consoleErrors, failedRequests, domChanges, structuralChangeCount, lastMainStatus, lastNavUrl }
let elementRefs = new Map(); // elementRef -> { generation, tabRef, selector, sensitive }

// Prevent EPIPE on stdout from leaving orphaned browser children on sudden host kill.
process.stdout.on("error", () => {
  void shutdownAndExit(0);
});
process.stderr.on("error", () => {});

function writeResponse(payload) {
  if (shuttingDown) return;
  try {
    process.stdout.write(JSON.stringify(payload) + "\n");
  } catch {
    void shutdownAndExit(0);
  }
}

function clip(str, max = MAX_ITEM_CHARS) {
  const s = String(str ?? "").replace(/[\r\n]+/g, " ").trim();
  return s.length <= max ? s : s.slice(0, Math.max(0, max - 3)) + "...";
}

function clipMultiline(str, max = MAX_OBSERVATION_CHARS) {
  const s = String(str ?? "").replace(/\r\n?/g, "\n").trim();
  return s.length <= max ? s : s.slice(0, Math.max(0, max - 3)) + "...";
}

function sanitizeText(str, max = MAX_ITEM_CHARS) {
  let s = String(str ?? "");
  s = s.replace(/(?:ws|wss|devtools|chrome-devtools):\/\/\S+/gi, "[redacted-debug-url]");
  s = s.replace(/\/devtools\/\S+/gi, "[redacted-devtools]");
  s = s.replace(/\b(authorization|cookie|set-cookie|x-api-key)\s*:\s*[^;\r\n,]+/gi, "$1: [redacted]");
  s = s.replace(/\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]+/gi, "[redacted-auth]");
  s = s.replace(/--(?:user-data-dir|remote-debugging-[a-z-]+|proxy-server|load-extension)(?:=\S+)?/gi, "[redacted-flag]");
  return clip(s, max);
}

const SENSITIVE_PATH_MARKERS = new Set([
  "otp",
  "code",
  "token",
  "auth",
  "verify",
  "callback",
  "session",
  "magic",
  "reset",
]);

function decodePathSegment(seg) {
  try {
    return decodeURIComponent(seg);
  } catch {
    return null;
  }
}

function isSensitivePathToken(decoded) {
  if (!decoded) return false;
  // Non-ASCII or ASCII control characters in an authenticated URL segment -> redact.
  if (/[^\x20-\x7e]/.test(decoded)) return true;
  if (/\d{4,}/.test(decoded)) return true;
  if (decoded.length >= 16 && /^[0-9a-fA-F]+$/.test(decoded)) return true;
  if (decoded.length >= 16 && /^[A-Za-z0-9._~+/=-]+$/.test(decoded)) {
    const hasDigit = /\d/.test(decoded);
    const hasUpper = /[A-Z]/.test(decoded);
    const hasLower = /[a-z]/.test(decoded);
    const hasOpaquePunct = /[+/=]/.test(decoded);
    if (hasDigit || hasOpaquePunct || (hasUpper && hasLower) || (decoded.length >= 24 && /^[A-Za-z0-9]+$/.test(decoded))) {
      return true;
    }
  }
  return false;
}

function scrubAuthenticatedPathname(pathname) {
  const parts = String(pathname || "/").split("/");
  let redactNext = false;
  const out = [];
  for (const seg of parts) {
    if (!seg) {
      out.push("");
      continue;
    }
    const decoded = decodePathSegment(seg);
    if (decoded === null) {
      out.push("[redacted]");
      redactNext = false;
      continue;
    }
    if (SENSITIVE_PATH_MARKERS.has(decoded.toLowerCase())) {
      out.push(decoded);
      // Preserve/set redactNext across chained markers (e.g. `/auth/callback/<secret>`).
      redactNext = true;
      continue;
    }
    if (redactNext) {
      out.push("[redacted]");
      redactNext = false;
      continue;
    }
    if (isSensitivePathToken(decoded)) {
      out.push("[redacted]");
    } else {
      out.push(seg);
    }
  }
  return out.join("/") || "/";
}

/**
 * Strips any URL strictly to `origin + pathname` (dropping username, password, query, fragment).
 * When `scrubAuthSegments` is true (authenticated mode), also redacts OTPs/4+ digit runs, long
 * opaque/hex/base64 tokens, and path segments following sensitive markers (`otp`, `code`, `token`,
 * `auth`, `verify`, `callback`, `session`, `magic`, `reset`).
 * Returns "" for non-http(s) URLs except "about:blank".
 */
function strictOriginPath(raw, scrubAuthSegments = false) {
  if (!raw || typeof raw !== "string") return "";
  if (raw === "about:blank") return "about:blank";
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return "";
    }
    const pathname = scrubAuthSegments ? scrubAuthenticatedPathname(parsed.pathname) : parsed.pathname;
    return clip(`${parsed.origin}${pathname}`, 512);
  } catch {
    return "";
  }
}

function strictAuthOriginPath(raw) {
  return strictOriginPath(raw, true);
}

function safeAuthenticatedErrorMessage(method, code) {
  if (method === "init") return "authenticated browser session failed to initialize";
  if (code === "tab-not-found") return "authenticated browser tab not found";
  if (code === "refused") return "authenticated browser action refused";
  if (code === "timeout") return "authenticated browser action timed out";
  if (code === "unavailable") return "authenticated browser engine unavailable";
  if (code === "unsupported") return "authenticated browser action unsupported";
  if (method === "perform") return "authenticated browser action failed";
  return "authenticated browser session failed";
}

/**
 * Strips URL query/fragment/tokens and 4+ digit sequences (OTPs/PINs) from short authenticated
 * metadata such as page titles.
 */
function sanitizeAuthenticatedTitle(raw) {
  let s = sanitizeText(raw, 120);
  s = s.replace(/https?:\/\/\S+/gi, (m) => strictAuthOriginPath(m) || "[redacted-url]");
  s = s.replace(/[?#]\S+/g, "");
  s = s.replace(new RegExp(AUTH_KV_SECRET_RE.source, "gi"), "[redacted]");
  s = s.replace(/\b\d(?:[\s.-]*\d){3,}\b/g, "[redacted]");
  s = s.replace(/[A-Za-z0-9_-]{24,}/g, "[redacted]");
  return clip(s, 120);
}

function sanitizeUrl(raw, stripAllQuery) {
  if (!raw || typeof raw !== "string") return "";
  if (raw === "about:blank") return "about:blank";
  if (stripAllQuery) {
    return strictOriginPath(raw);
  }
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return `${parsed.protocol}//[redacted]`;
    }
    parsed.username = "";
    parsed.password = "";
    parsed.hash = "";
    if (parsed.search) {
      const next = new URLSearchParams();
      for (const [k, v] of parsed.searchParams.entries()) {
        const kl = k.toLowerCase();
        const isSensitive =
          SENSITIVE_QUERY_KEYS.has(kl) ||
          kl.includes("token") ||
          kl.includes("secret") ||
          kl.includes("password") ||
          kl.includes("cookie") ||
          kl.includes("auth") ||
          kl.includes("key");
        next.append(k, isSensitive ? "[redacted]" : v);
      }
      parsed.search = next.toString() ? `?${next.toString()}` : "";
    }
    return clip(parsed.toString(), 512);
  } catch {
    return sanitizeText(raw.split("#")[0].split("?")[0], 512);
  }
}

function pushBounded(arr, item) {
  if (!item) return;
  arr.push(clip(item, MAX_ITEM_CHARS));
  if (arr.length > MAX_ITEMS) {
    arr.splice(0, arr.length - MAX_ITEMS);
  }
}

function parseViewport(spec) {
  if (!spec || typeof spec !== "string") return null;
  const trimmed = spec.trim().toLowerCase();
  if (trimmed === "desktop") return { width: 1280, height: 800 };
  if (trimmed === "tablet") return { width: 768, height: 1024 };
  if (trimmed === "mobile") return { width: 390, height: 844 };
  const match = /^(\d{3,4})x(\d{3,4})$/.exec(trimmed);
  if (!match) return null;
  const width = Math.min(3840, Math.max(240, Number(match[1])));
  const height = Math.min(2160, Math.max(240, Number(match[2])));
  return { width, height };
}

function parseColorScheme(spec) {
  if (!spec || typeof spec !== "string") return null;
  const trimmed = spec.trim().toLowerCase();
  if (trimmed === "light" || trimmed === "dark") return trimmed;
  return null;
}

function looksLikeOpaqueSecretWord(word) {
  const cleaned = String(word || "").replace(/^[^A-Za-z0-9+/=_-]+|[^A-Za-z0-9+/=_-]+$/g, "");
  if (!cleaned) return false;
  if (/^[0-9a-fA-F]{16,}$/.test(cleaned)) return true;
  if (cleaned.length >= 16 && /^[A-Za-z0-9._~+/=-]+$/.test(cleaned)) {
    const hasDigit = /\d/.test(cleaned);
    const hasUpper = /[A-Z]/.test(cleaned);
    const hasLower = /[a-z]/.test(cleaned);
    const hasOpaquePunct = /[+/=]/.test(cleaned);
    if (
      hasOpaquePunct ||
      (hasDigit && (hasUpper || hasLower)) ||
      (cleaned.length >= 20 && hasUpper && hasLower) ||
      cleaned.length >= 28
    ) {
      return true;
    }
  }
  return false;
}

/**
 * Strictly sanitizes a candidate interactive control label for `controlledPersistent` mode:
 * - Marks sensitive-looking labels as `sensitive: true` with an empty label (`""`).
 * - Rejects token-like (`Bearer ...`, `sk-...`, `ghp_...`, JWTs, long hex/base64 secrets),
 *   secret-like `key=value`, email addresses, URLs/query strings (`?key=val`), and standalone
 *   4+ digit OTP/PIN sequences.
 * - Collapses whitespace and caps length to `MAX_AUTH_LABEL_CHARS` (64).
 */
function sanitizeAuthenticatedControlLabel(raw) {
  if (typeof raw !== "string") return { label: "", sensitive: false };
  const collapsed = raw
    .replace(/[\x00-\x1f\x7f]+/g, " ")
    .replace(/["`]+/g, "'")
    .replace(/\s+/g, " ")
    .trim();
  if (!collapsed) return { label: "", sensitive: false };

  const tightened = collapsed.replace(/\s*([-_./+:=@?#])\s*/g, "$1");
  const suffixVariants = [];
  for (const base of [collapsed, tightened]) {
    const words = base.split(" ");
    for (let i = 0; i < words.length; i += 1) {
      const joinedSuffix = words.slice(i).join("");
      if (joinedSuffix) suffixVariants.push(joinedSuffix);
    }
  }

  if (
    AUTH_SENSITIVE_FIELD_RE.test(collapsed) ||
    AUTH_BEARER_BASIC_RE.test(collapsed) ||
    AUTH_KV_SECRET_RE.test(collapsed) ||
    AUTH_KV_SECRET_RE.test(tightened) ||
    AUTH_TOKEN_PREFIX_RE.test(collapsed) ||
    AUTH_TOKEN_PREFIX_RE.test(tightened) ||
    AUTH_JWT_RE.test(collapsed) ||
    AUTH_JWT_RE.test(tightened) ||
    AUTH_STANDALONE_OTP_RE.test(collapsed) ||
    AUTH_STANDALONE_OTP_RE.test(tightened) ||
    suffixVariants.some(
      (v) => AUTH_TOKEN_PREFIX_RE.test(v) || AUTH_JWT_RE.test(v) || AUTH_STANDALONE_OTP_RE.test(v),
    )
  ) {
    return { label: "", sensitive: true };
  }

  for (const variant of [collapsed, tightened]) {
    for (const word of variant.split(" ")) {
      if (looksLikeOpaqueSecretWord(word)) {
        return { label: "", sensitive: true };
      }
    }
  }

  if (
    AUTH_EMAIL_RE.test(collapsed) ||
    AUTH_EMAIL_RE.test(tightened) ||
    AUTH_QUERY_URL_RE.test(collapsed) ||
    AUTH_QUERY_URL_RE.test(tightened)
  ) {
    return { label: "", sensitive: false };
  }

  const cleaned = sanitizeText(collapsed, MAX_AUTH_LABEL_CHARS);
  if (!cleaned) {
    return { label: "", sensitive: false };
  }
  if (cleaned.includes("[redacted")) {
    return { label: "", sensitive: true };
  }
  return { label: clip(cleaned, MAX_AUTH_LABEL_CHARS), sensitive: false };
}

function launchChromiumOptions(extra = {}, launchMode = mode) {
  const isDisposable = launchMode === "disposable";
  // Disposable (`Verify` & temporary `Isolated`, zero persistent credentials) allows and passes
  // `--use-mock-keychain` so headless/ephemeral checks never trigger OS keychain dialogs while
  // keeping Chromium sandbox ON and `--password-store=basic` stripped.
  // `controlledPersistent` ALWAYS strips `--use-mock-keychain`, `--password-store=basic`, and
  // `--no-sandbox` (unless explicit opt-in) so real OS credential storage is honored honestly.
  const ignoreDefaultArgs = isDisposable
    ? ["--password-store=basic"]
    : ["--use-mock-keychain", "--password-store=basic"];
  if (!allowNoSandbox) {
    ignoreDefaultArgs.push("--no-sandbox");
  }
  const extraArgs = Array.isArray(extra.args) ? extra.args : [];
  const rest = { ...extra };
  delete rest.args;
  const baseArgs = [
    "--no-first-run",
    "--no-default-browser-check",
    "--disable-sync",
    "--disable-background-networking",
  ];
  if (isDisposable) {
    baseArgs.push("--use-mock-keychain");
  }
  const opts = {
    headless: true,
    chromiumSandbox: !allowNoSandbox,
    handleSIGINT: false,
    handleSIGTERM: false,
    handleSIGHUP: false,
    ignoreDefaultArgs,
    args: [...baseArgs, ...extraArgs],
    ...rest,
  };
  if (executablePath) {
    opts.executablePath = executablePath;
  }
  return opts;
}

async function loadPlaywright(modulePath) {
  if (playwrightMod) return playwrightMod;
  const effective = modulePath || playwrightModulePath;
  const target = effective && fs.existsSync(effective) ? pathToFileURL(path.resolve(effective)).href : "playwright-core";
  const loaded = await import(target);
  playwrightMod = loaded.default ?? loaded;
  if (!playwrightMod?.chromium) {
    throw new Error("loaded Playwright library does not export chromium");
  }
  return playwrightMod;
}

async function resolveLocalLighthouse(explicitPath) {
  const candidates = [];
  if (explicitPath && fs.existsSync(explicitPath)) {
    candidates.push(path.resolve(explicitPath));
  }
  if (playwrightModulePath) {
    // Walk up from `<runtime>/node_modules/playwright-core/index.mjs` to `<runtime>/node_modules`.
    const nmDir = path.resolve(path.dirname(playwrightModulePath), "..");
    for (const rel of ["lighthouse/core/index.js", "lighthouse/core/index.cjs", "lighthouse/index.js"]) {
      const p = path.join(nmDir, rel);
      if (fs.existsSync(p)) candidates.push(p);
    }
  }
  for (const candidate of candidates) {
    try {
      const mod = await import(pathToFileURL(candidate).href);
      const fn = mod.default ?? mod;
      if (typeof fn === "function") return fn;
    } catch {
      // Try next candidate.
    }
  }
  try {
    const mod = await import("lighthouse");
    const fn = mod.default ?? mod;
    if (typeof fn === "function") return fn;
  } catch {
    return null;
  }
  return null;
}

function allocateLoopbackPort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.unref();
    srv.on("error", reject);
    srv.listen(0, "127.0.0.1", () => {
      const addr = srv.address();
      const port = typeof addr === "object" && addr ? addr.port : 0;
      srv.close((err) => {
        if (err || !port) reject(err || new Error("failed to allocate loopback port"));
        else resolve(port);
      });
    });
  });
}

function attachPageListeners(tabRef, page) {
  const st = {
    consoleErrors: [],
    failedRequests: [],
    domChanges: [],
    structuralChangeCount: 0,
    lastMainStatus: null,
    lastNavUrl: "",
  };
  tabState.set(tabRef, st);

  page.on("console", (msg) => {
    // Never capture console text in authenticated mode (`eval-bcu-04b` §4).
    if (mode === "controlledPersistent") return;
    if (msg.type() === "error") {
      pushBounded(st.consoleErrors, sanitizeText(msg.text()));
    }
  });
  page.on("pageerror", (err) => {
    if (mode === "controlledPersistent") return;
    pushBounded(st.consoleErrors, sanitizeText(err?.message || String(err)));
  });
  page.on("requestfailed", (req) => {
    const method = String(req.method() || "GET").toUpperCase();
    const isAuth = mode === "controlledPersistent";
    const url = strictOriginPath(req.url(), isAuth);
    if (isAuth) {
      pushBounded(st.failedRequests, `FAILED ${method} ${url || "[redacted]"}`);
    } else {
      const reason = sanitizeText(req.failure()?.errorText || "failed", 80);
      pushBounded(st.failedRequests, `${method} ${url || sanitizeUrl(req.url(), true)} (${reason})`);
    }
  });
  page.on("response", (res) => {
    const status = res.status();
    const req = res.request();
    if (req.isNavigationRequest() && req.frame() === page.mainFrame()) {
      st.lastMainStatus = status;
    }
    if (status >= 400) {
      const method = String(req.method() || "GET").toUpperCase();
      const url = strictOriginPath(res.url(), mode === "controlledPersistent");
      pushBounded(st.failedRequests, `${status} ${method} ${url || "[redacted]"}`);
    }
  });
  page.on("close", () => {
    tabs.delete(tabRef);
    tabState.delete(tabRef);
    if (activeTabRef === tabRef) {
      const remaining = [...tabs.keys()];
      activeTabRef = remaining.length > 0 ? remaining[remaining.length - 1] : null;
    }
  });
}

async function ensureActivePage() {
  if (activeTabRef && tabs.has(activeTabRef)) {
    return { tabRef: activeTabRef, page: tabs.get(activeTabRef) };
  }
  const page = await context.newPage();
  tabCounter += 1;
  const tabRef = `tab-${tabCounter}`;
  tabs.set(tabRef, page);
  activeTabRef = tabRef;
  attachPageListeners(tabRef, page);
  return { tabRef, page };
}

function isLoginLikeUrl(rawUrl) {
  try {
    const parsed = new URL(rawUrl);
    const p = parsed.pathname.toLowerCase();
    return (
      p === "/login" ||
      p.startsWith("/login/") ||
      p === "/signin" ||
      p.startsWith("/signin/") ||
      p === "/sign-in" ||
      p.startsWith("/sign-in/") ||
      p.startsWith("/auth/login") ||
      p.startsWith("/oauth/authorize") ||
      p.startsWith("/sso/")
    );
  } catch {
    return false;
  }
}

async function detectAuthExpiry(page, st, requestedUrl) {
  if (mode !== "controlledPersistent") return false;
  if (st.lastMainStatus === 401) return true;
  const currentUrl = page.url();
  if (requestedUrl && !isLoginLikeUrl(requestedUrl) && isLoginLikeUrl(currentUrl)) {
    return true;
  }
  try {
    const hasLoginChallenge = await page.evaluate(() => {
      const pwd = document.querySelector('input[type="password"]');
      const marker = document.querySelector("[data-cf4-auth-expired], [data-auth-challenge]");
      return Boolean(marker) || (Boolean(pwd) && /sign\s*in|log\s*in|session\s*expired/i.test(document.title || ""));
    });
    if (hasLoginChallenge && (!requestedUrl || !isLoginLikeUrl(requestedUrl))) {
      return true;
    }
  } catch {
    // Ignore evaluation errors during navigation races.
  }
  return false;
}

async function buildObservation(tabRef, page) {
  generation += 1;
  const currentGen = generation;
  elementRefs = new Map();

  const isAuth = mode === "controlledPersistent";
  const safeUrl = isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false);
  let title = "";
  try {
    const rawTitle = await page.title();
    title = isAuth ? sanitizeAuthenticatedTitle(rawTitle) : sanitizeText(rawTitle, 256);
  } catch {
    title = "";
  }

  let snapshot = { items: [], textPreview: "" };
  try {
    snapshot = await page.evaluate((authMode) => {
      const SENSITIVE_RE =
        /(password|passwd|passphrase|passcode|pwd|(?<![a-z0-9])(?:pass|sid|sig)(?![a-z0-9])|signature|otp|totp|token|access[-_\s]?token|refresh[-_\s]?token|id[-_\s]?token|secret|client[-_\s]?secret|code|pin|cvv|cvc|ssn|one-time-code|cc-number|cc-csc|mfa|2fa|verify|auth|api[-_\s]?key|apikey|bearer|credential|private[-_\s]?key|access[-_\s]?key|session[-_\s]?id|sessionid|recovery[-_\s]?key|seed[-_\s]?phrase|mnemonic)/i;
      const EDITABLE_ROLES = new Set(["textbox", "searchbox", "combobox", "spinbutton"]);
      const EDITABLE_TAGS = new Set(["input", "textarea", "select"]);
      const BLOCK_TAGS = new Set([
        "address",
        "article",
        "aside",
        "blockquote",
        "br",
        "dd",
        "details",
        "dialog",
        "div",
        "dl",
        "dt",
        "fieldset",
        "figcaption",
        "figure",
        "footer",
        "form",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "header",
        "hr",
        "li",
        "main",
        "nav",
        "ol",
        "p",
        "pre",
        "section",
        "summary",
        "table",
        "tbody",
        "td",
        "tfoot",
        "th",
        "thead",
        "tr",
        "ul",
      ]);
      const isEditableElement = (el) => {
        if (!el || el.nodeType !== 1) return false;
        const t = (el.tagName || "").toLowerCase();
        if (EDITABLE_TAGS.has(t)) return true;
        if (el.isContentEditable) return true;
        const ceAttr = typeof el.getAttribute === "function" ? el.getAttribute("contenteditable") : null;
        if (ceAttr !== null && String(ceAttr).trim().toLowerCase() !== "false") return true;
        const nodeRole =
          typeof el.getAttribute === "function" ? String(el.getAttribute("role") || "").trim().toLowerCase() : "";
        return Boolean(nodeRole && nodeRole.split(/\s+/).some((token) => EDITABLE_ROLES.has(token)));
      };
      const isInsideEditableSubtree = (node) => {
        let cur = node && node.nodeType === 1 ? node : node?.parentElement || node?.parentNode || null;
        let depth = 0;
        while (cur && cur.nodeType === 1 && depth < 64) {
          if (isEditableElement(cur)) return true;
          cur = cur.parentElement || (cur.parentNode && cur.parentNode.nodeType === 1 ? cur.parentNode : null);
          depth += 1;
        }
        if (node && node.nodeType === 1 && typeof node.closest === "function") {
          try {
            if (
              node.closest(
                'input, textarea, select, [contenteditable]:not([contenteditable="false"]), [role~="textbox"], [role~="searchbox"], [role~="combobox"], [role~="spinbutton"]',
              )
            ) {
              return true;
            }
          } catch {}
        }
        return false;
      };
      const safeSubtreeText = (node) => {
        if (!node) return "";
        if (node.nodeType === 3) return node.nodeValue || "";
        if (node.nodeType !== 1) return "";
        if (isEditableElement(node)) return "";
        const t = (node.tagName || "").toLowerCase();
        if (t === "option" || t === "script" || t === "style") {
          return "";
        }
        if (t === "br") return " ";
        if (node.childNodes && node.childNodes.length > 0) {
          let out = "";
          for (const child of node.childNodes) {
            const piece = safeSubtreeText(child);
            if (!piece) continue;
            const childTag = child && child.nodeType === 1 ? (child.tagName || "").toLowerCase() : "";
            if (childTag && BLOCK_TAGS.has(childTag)) {
              out += " " + piece + " ";
            } else {
              out += piece;
            }
          }
          return out;
        }
        return node.innerText || node.textContent || "";
      };
      const safeNodeText = (node) => {
        if (!node || isInsideEditableSubtree(node)) return "";
        return safeSubtreeText(node);
      };
      const getStructuralLabelText = (el) => {
        const parts = [];
        const labelledBy = (el.getAttribute("aria-labelledby") || "").trim();
        if (labelledBy && typeof document.getElementById === "function") {
          for (const refId of labelledBy.split(/\s+/)) {
            const refEl = refId ? document.getElementById(refId) : null;
            if (refEl && !isInsideEditableSubtree(refEl)) {
              const t = safeNodeText(refEl).replace(/\s+/g, " ").trim();
              if (t) parts.push(t);
            }
          }
        }
        if (parts.length === 0 && el.labels && el.labels.length > 0) {
          for (const lbl of el.labels) {
            if (lbl && !isInsideEditableSubtree(lbl)) {
              const t = safeNodeText(lbl).replace(/\s+/g, " ").trim();
              if (t) parts.push(t);
            }
          }
        }
        if (parts.length === 0 && el.id && typeof document.querySelector === "function") {
          try {
            const escId = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(el.id) : el.id;
            const lbl = document.querySelector(`label[for="${escId}"]`);
            if (lbl && !isInsideEditableSubtree(lbl)) {
              const t = safeNodeText(lbl).replace(/\s+/g, " ").trim();
              if (t) parts.push(t);
            }
          } catch {}
        }
        if (parts.length === 0 && typeof el.closest === "function") {
          const wrapping = el.closest("label");
          if (wrapping && !isInsideEditableSubtree(wrapping)) {
            const t = safeNodeText(wrapping).replace(/\s+/g, " ").trim();
            if (t) parts.push(t);
          }
        }
        return parts.join(" ").replace(/\s+/g, " ").trim();
      };
      const selectorFor = (el) => {
        if (el.id) {
          const escId = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(el.id) : el.id;
          return `#${escId}`;
        }
        const parts = [];
        let cur = el;
        while (cur && cur.nodeType === 1 && parts.length < 6) {
          const tag = cur.tagName.toLowerCase();
          let idx = 1;
          let sib = cur.previousElementSibling;
          while (sib) {
            if (sib.tagName === cur.tagName) idx += 1;
            sib = sib.previousElementSibling;
          }
          parts.unshift(`${tag}:nth-of-type(${idx})`);
          cur = cur.parentElement;
        }
        return parts.join(" > ");
      };

      const nodes = document.querySelectorAll(
        'a[href], button, input, textarea, select, [role="button"], [role="link"], [role="textbox"]',
      );
      const items = [];
      for (const el of nodes) {
        if (items.length >= 60) break;
        const rect = el.getBoundingClientRect();
        if (rect.width === 0 && rect.height === 0) continue;
        const tag = el.tagName.toLowerCase();
        const type = (el.getAttribute("type") || "").toLowerCase();
        const role = (el.getAttribute("role") || "").toLowerCase();
        const name = el.getAttribute("name") || "";
        const id = el.id || "";
        const aria = el.getAttribute("aria-label") || "";
        const placeholder = el.getAttribute("placeholder") || "";
        const autocomplete = el.getAttribute("autocomplete") || "";
        const structuralLabel = getStructuralLabelText(el);
        const isActionControl = tag === "button" || tag === "a" || role === "button" || role === "link";
        const isButtonInput = tag === "input" && (type === "submit" || type === "button" || type === "reset");

        let authCandidate = "";
        if (isActionControl) {
          authCandidate = aria || structuralLabel || safeNodeText(el) || el.getAttribute("title") || "";
        } else if (isButtonInput) {
          authCandidate =
            aria || structuralLabel || el.getAttribute("value") || el.getAttribute("title") || name || "";
        } else {
          // Non-button form fields (`input`, `textarea`, `select`, `[role="textbox"]`):
          // NEVER read `el.value`, `el.innerText`, or `el.textContent`.
          authCandidate = aria || structuralLabel || placeholder || name || "";
        }

        const sensitive =
          type === "password" ||
          type === "hidden" ||
          SENSITIVE_RE.test(name) ||
          SENSITIVE_RE.test(id) ||
          SENSITIVE_RE.test(aria) ||
          SENSITIVE_RE.test(placeholder) ||
          SENSITIVE_RE.test(autocomplete) ||
          SENSITIVE_RE.test(structuralLabel) ||
          SENSITIVE_RE.test(authCandidate);

        if (authMode) {
          // Authenticated mode: strictly structural element catalog + short sanitized safe control
          // labels ONLY — never extract form input values, password/OTP text, or body text.
          items.push({
            selector: selectorFor(el),
            tag,
            type,
            role,
            label: sensitive ? "" : authCandidate.replace(/\s+/g, " ").trim().slice(0, 128),
            valueSnippet: "",
            sensitive,
          });
          continue;
        }

        const label = (el.innerText || aria || placeholder || name || id || tag)
          .replace(/\s+/g, " ")
          .trim()
          .slice(0, 80);
        let valueSnippet = "";
        if (!sensitive && (tag === "input" || tag === "textarea" || tag === "select")) {
          const val = typeof el.value === "string" ? el.value.trim() : "";
          if (val) valueSnippet = ` value="${val.slice(0, 40)}"`;
        } else if (sensitive) {
          valueSnippet = " [sensitive-redacted]";
        }
        items.push({
          selector: selectorFor(el),
          tag,
          type,
          role,
          label,
          valueSnippet,
          sensitive,
        });
      }
      const textPreview = authMode
        ? ""
        : (document.body?.innerText || "").replace(/\s+/g, " ").trim().slice(0, 1200);
      return { items, textPreview };
    }, isAuth);
  } catch {
    snapshot = { items: [], textPreview: "" };
  }

  const lines = [`Page: ${title || "(untitled)"} (${safeUrl || "about:blank"}) [gen ${currentGen}]`];
  snapshot.items.forEach((item, idx) => {
    const ref = `el-${currentGen}-${idx + 1}`;
    const kind = item.type ? `${item.tag}[${item.type}]` : item.tag;
    if (isAuth) {
      const checked = item.sensitive
        ? { label: "", sensitive: true }
        : sanitizeAuthenticatedControlLabel(item.label || "");
      const effectiveSensitive = Boolean(item.sensitive || checked.sensitive);
      elementRefs.set(ref, {
        generation: currentGen,
        tabRef,
        selector: item.selector,
        sensitive: effectiveSensitive,
      });
      const rolePart = item.role ? ` role=${sanitizeText(item.role, 32)}` : "";
      if (effectiveSensitive) {
        lines.push(`[${ref}] ${kind}${rolePart} [sensitive-redacted]`);
      } else if (checked.label) {
        lines.push(`[${ref}] ${kind}${rolePart} "${checked.label}"`);
      } else {
        lines.push(`[${ref}] ${kind}${rolePart}`);
      }
    } else {
      elementRefs.set(ref, {
        generation: currentGen,
        tabRef,
        selector: item.selector,
        sensitive: Boolean(item.sensitive),
      });
      lines.push(`[${ref}] ${kind} "${sanitizeText(item.label, 80)}"${item.valueSnippet}`);
    }
  });
  if (!isAuth && snapshot.textPreview) {
    lines.push("---");
    lines.push(sanitizeText(snapshot.textPreview, 1200));
  }

  return {
    tabRef,
    openTabs: [...tabs.keys()],
    url: safeUrl || null,
    title: title || null,
    observation: clipMultiline(lines.join("\n"), MAX_OBSERVATION_CHARS),
  };
}

function makeFailure(step, st, extraDom = []) {
  if (mode === "controlledPersistent") {
    const count = (st?.structuralChangeCount ?? 0) + extraDom.length;
    return {
      failingStep: sanitizeText(step, 120),
      consoleErrors: [],
      failedRequests: [...(st?.failedRequests ?? [])].slice(-MAX_ITEMS),
      domChanges: count > 0 ? [`${count} structural change(s)`] : [],
    };
  }
  const domChanges = [...(st?.domChanges ?? []), ...extraDom].slice(-MAX_ITEMS);
  return {
    failingStep: sanitizeText(step, MAX_ITEM_CHARS),
    consoleErrors: [...(st?.consoleErrors ?? [])].slice(-MAX_ITEMS),
    failedRequests: [...(st?.failedRequests ?? [])].slice(-MAX_ITEMS),
    domChanges: domChanges.map((d) => sanitizeText(d, MAX_ITEM_CHARS)),
  };
}

async function handleInit(params) {
  mode = params.mode || "disposable";
  executablePath = params.executablePath || null;
  playwrightModulePath = params.playwrightModule || null;
  allowNoSandbox = Boolean(params.allowNoSandbox);
  const pw = await loadPlaywright(playwrightModulePath);

  const viewport = parseViewport(params.viewport) || { width: 1280, height: 800 };
  const colorScheme = parseColorScheme(params.colorScheme) || "light";

  if (mode === "controlledPersistent") {
    if (!params.profileDir) {
      throw new Error("controlledPersistent mode requires profileDir");
    }
    context = await pw.chromium.launchPersistentContext(
      params.profileDir,
      launchChromiumOptions({ viewport, colorScheme }, "controlledPersistent"),
    );
    // Clean session boundary: open one fresh blank page and close ALL preexisting/restored pages
    // so previous projects' or manual sign-in tabs/URLs/DOM state are never inherited across
    // holders while preserving saved cookies/auth state in `<browser_root>/host-profile`.
    const preexisting = [...context.pages()];
    const freshPage = await context.newPage();
    for (const oldPage of preexisting) {
      try {
        if (!oldPage.isClosed?.()) {
          await oldPage.close();
        }
      } catch {
        // Ignore already-closed restored pages.
      }
    }
    tabCounter += 1;
    const tabRef = `tab-${tabCounter}`;
    tabs.set(tabRef, freshPage);
    activeTabRef = tabRef;
    attachPageListeners(tabRef, freshPage);
  } else {
    browser = await pw.chromium.launch(launchChromiumOptions({}, "disposable"));
    context = await browser.newContext({ viewport, colorScheme });
  }
  return { ready: true, mode };
}

async function handlePerform(params) {
  const action = params?.action;
  if (!action || typeof action !== "object") {
    throw new Error("missing action payload");
  }
  const kind = action.action;
  if (kind === "closeSession") {
    await closeBrowserResources();
    return {
      ok: true,
      tabRef: null,
      openTabs: [],
      url: null,
      title: null,
      observation: "Browser session closed.",
      failure: null,
      authExpired: false,
    };
  }

  const isAuth = mode === "controlledPersistent";

  if (kind === "selectTab") {
    const ref = action.tab_ref ?? action.tabRef;
    if (!tabs.has(ref)) {
      const st = activeTabRef ? tabState.get(activeTabRef) : null;
      return {
        ok: false,
        tabRef: activeTabRef,
        openTabs: [...tabs.keys()],
        url: null,
        title: null,
        observation: isAuth ? "authenticated browser tab not found" : `Unknown tab reference ${ref}.`,
        failure: makeFailure(isAuth ? "selectTab" : `selectTab(${ref})`, st),
        authExpired: false,
      };
    }
    activeTabRef = ref;
    const page = tabs.get(ref);
    const st = tabState.get(ref);
    try {
      await page.bringToFront();
      const obs = await buildObservation(ref, page);
      return { ok: true, ...obs, failure: null, authExpired: false };
    } catch (err) {
      if (isAuth) {
        return {
          ok: false,
          tabRef: ref,
          openTabs: [...tabs.keys()],
          url: strictAuthOriginPath(page.url()) || null,
          title: null,
          observation: "authenticated browser action failed",
          failure: makeFailure("selectTab", st),
          authExpired: false,
        };
      }
      throw err;
    }
  }

  if (kind === "closeTab") {
    const ref = action.tab_ref ?? action.tabRef;
    const page = tabs.get(ref);
    if (!page) {
      const st = activeTabRef ? tabState.get(activeTabRef) : null;
      return {
        ok: false,
        tabRef: activeTabRef,
        openTabs: [...tabs.keys()],
        url: null,
        title: null,
        observation: isAuth ? "authenticated browser tab not found" : `Unknown tab reference ${ref}.`,
        failure: makeFailure(isAuth ? "closeTab" : `closeTab(${ref})`, st),
        authExpired: false,
      };
    }
    const st = tabState.get(ref);
    try {
      await page.close();
      return {
        ok: true,
        tabRef: activeTabRef,
        openTabs: [...tabs.keys()],
        url: null,
        title: null,
        observation: `Closed ${ref}.`,
        failure: null,
        authExpired: false,
      };
    } catch (err) {
      if (isAuth) {
        return {
          ok: false,
          tabRef: activeTabRef,
          openTabs: [...tabs.keys()],
          url: null,
          title: null,
          observation: "authenticated browser action failed",
          failure: makeFailure("closeTab", st),
          authExpired: false,
        };
      }
      throw err;
    }
  }

  const { tabRef, page } = await ensureActivePage();
  const st = tabState.get(tabRef);
  let requestedUrl = null;

  try {
    if (kind === "open") {
      requestedUrl = action.url;
      const vp = parseViewport(action.viewport);
      if (vp) await page.setViewportSize(vp);
      const cs = parseColorScheme(action.color_scheme ?? action.colorScheme);
      if (cs) await page.emulateMedia({ colorScheme: cs });
      st.consoleErrors = [];
      st.failedRequests = [];
      st.domChanges = [];
      st.structuralChangeCount = 0;
      st.lastMainStatus = null;
      st.lastNavUrl = requestedUrl;
      const beforeUrl = isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false);
      await page.goto(requestedUrl, { waitUntil: "domcontentloaded", timeout: 25000 });
      const afterUrl = isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false);
      st.structuralChangeCount += 1;
      if (!isAuth) {
        pushBounded(st.domChanges, `navigated ${beforeUrl || "about:blank"} -> ${afterUrl}`);
      }
    } else if (kind === "inspect") {
      // Read-only observation below.
    } else if (kind === "click") {
      const elRef = action.element_ref ?? action.elementRef;
      const entry = elementRefs.get(elRef);
      if (!entry || entry.generation !== generation || entry.tabRef !== tabRef) {
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
          title: null,
          observation: isAuth
            ? "Stale or unknown element reference; run inspect to refresh."
            : `Stale or unknown element reference ${elRef}; run inspect to refresh.`,
          failure: makeFailure(isAuth ? "click: stale element reference" : `click(${elRef}): stale element reference`, st),
          authExpired: false,
        };
      }
      await page.locator(entry.selector).first().click({ timeout: 10000 });
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, `clicked ${elRef}`);
    } else if (kind === "fill") {
      const elRef = action.element_ref ?? action.elementRef;
      const entry = elementRefs.get(elRef);
      if (!entry || entry.generation !== generation || entry.tabRef !== tabRef) {
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
          title: null,
          observation: isAuth
            ? "Stale or unknown element reference; run inspect to refresh."
            : `Stale or unknown element reference ${elRef}; run inspect to refresh.`,
          failure: makeFailure(isAuth ? "fill: stale element reference" : `fill(${elRef}): stale element reference`, st),
          authExpired: false,
        };
      }
      await page.locator(entry.selector).first().fill(String(action.value ?? ""), { timeout: 10000 });
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, `filled ${elRef}`);
    } else if (kind === "press") {
      await page.keyboard.press(String(action.key ?? ""), { delay: 10 });
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, "pressed key");
    } else if (kind === "wait") {
      const rawTimeout = action.timeout_ms ?? action.timeoutMs ?? 5000;
      const parsedTimeout = Number(rawTimeout);
      const timeout = Math.min(30000, Math.max(100, Number.isFinite(parsedTimeout) ? parsedTimeout : 5000));
      if (action.selector && action.text) {
        const deadline = Date.now() + timeout;
        await page.waitForSelector(action.selector, { timeout });
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
          throw new Error("wait timed out before text matched");
        }
        await page.getByText(action.text).first().waitFor({ timeout: remaining });
      } else if (action.selector) {
        await page.waitForSelector(action.selector, { timeout });
      } else if (action.text) {
        await page.getByText(action.text).first().waitFor({ timeout });
      } else {
        await page.waitForTimeout(Math.min(timeout, 5000));
      }
    } else {
      throw new Error(`unsupported browser action ${kind}`);
    }

    const expired = await detectAuthExpiry(page, st, requestedUrl);
    if (expired) {
      return {
        ok: false,
        tabRef,
        openTabs: [...tabs.keys()],
        url: strictAuthOriginPath(page.url()) || null,
        title: null,
        observation: "Authenticated browser session expired; ask the owner to reopen the CF4 browser and sign in again.",
        failure: makeFailure("auth_expired", st),
        authExpired: true,
      };
    }

    const obs = await buildObservation(tabRef, page);
    return { ok: true, ...obs, failure: null, authExpired: false };
  } catch (err) {
    const safeUrl = (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null;
    if (isAuth) {
      // Never forward raw Playwright/vendor error messages, console text, or raw page content
      // in authenticated mode (`eval-bcu-04b` §4).
      const safeStep = ["open", "inspect", "click", "fill", "press", "wait", "selectTab", "closeTab"].includes(kind)
        ? kind
        : "action";
      return {
        ok: false,
        tabRef,
        openTabs: [...tabs.keys()],
        url: safeUrl,
        title: null,
        observation: "authenticated browser action failed",
        failure: makeFailure(safeStep, st),
        authExpired: false,
      };
    }
    const stepLabel = `${kind}: ${sanitizeText(err?.message || String(err), 160)}`;
    let title = null;
    try {
      title = sanitizeText(await page.title(), 256) || null;
    } catch {
      title = null;
    }
    return {
      ok: false,
      tabRef,
      openTabs: [...tabs.keys()],
      url: safeUrl,
      title,
      observation: `Action ${kind} failed.`,
      failure: makeFailure(stepLabel, st),
      authExpired: false,
    };
  }
}

function makeTypedError(code, message) {
  const err = new Error(message);
  err.cf4Code = code;
  return err;
}

async function handleDiagnose(params) {
  const kind = params?.kind;
  const targetUrl = params?.url;
  if (!targetUrl || (!targetUrl.startsWith("http://") && !targetUrl.startsWith("https://"))) {
    throw makeTypedError("refused", "diagnostic requires an http:// or https:// URL");
  }
  if (kind !== "lighthousePerformanceSeo" && kind !== "internalTraceMetrics") {
    throw makeTypedError("unsupported", `unsupported diagnostic kind: ${kind}`);
  }

  const pw = await loadPlaywright(params.playwrightModule);

  if (kind === "lighthousePerformanceSeo") {
    // Require real local Lighthouse — NEVER invent synthetic scores when absent.
    const lighthouseFn = await resolveLocalLighthouse(params.lighthouseModule);
    if (!lighthouseFn) {
      throw makeTypedError("unavailable", "Lighthouse diagnostic runner is not installed on this host.");
    }
    const port = await allocateLoopbackPort();
    let diagBrowser = null;
    try {
      diagBrowser = await pw.chromium.launch(
        launchChromiumOptions(
          {
            args: [`--remote-debugging-address=127.0.0.1`, `--remote-debugging-port=${port}`],
          },
          "disposable",
        ),
      );
      const runnerResult = await lighthouseFn(targetUrl, {
        port,
        output: "json",
        logLevel: "error",
        onlyCategories: ["performance", "seo", "accessibility", "best-practices"],
      });
      const lhr = runnerResult?.lhr ?? runnerResult;
      const toPct = (cat) => {
        const s = lhr?.categories?.[cat]?.score;
        return typeof s === "number" && Number.isFinite(s) ? Math.round(s * 100) : null;
      };
      const perfScore = toPct("performance");
      const seoScore = toPct("seo");
      const a11yScore = toPct("accessibility");
      const bpScore = toPct("best-practices");
      const rawLcp = lhr?.audits?.["largest-contentful-paint"]?.numericValue;
      const lcpMs = typeof rawLcp === "number" && Number.isFinite(rawLcp) && rawLcp >= 0 ? Math.round(rawLcp) : null;

      const issues = [];
      if (lhr?.audits && typeof lhr.audits === "object") {
        for (const audit of Object.values(lhr.audits)) {
          if (issues.length >= MAX_ITEMS) break;
          if (audit && typeof audit.score === "number" && audit.score < 0.9 && audit.title) {
            issues.push(sanitizeText(audit.title, MAX_ITEM_CHARS));
          }
        }
      }

      const finalUrl = strictOriginPath(lhr?.finalDisplayedUrl || lhr?.finalUrl || targetUrl) || strictOriginPath(targetUrl);
      return {
        kind,
        ok: true,
        url: finalUrl,
        performanceScore: perfScore,
        seoScore,
        accessibilityScore: a11yScore,
        bestPracticesScore: bpScore,
        lcpMs,
        summary: `Lighthouse: Performance=${perfScore ?? "n/a"}, SEO=${seoScore ?? "n/a"}, Accessibility=${a11yScore ?? "n/a"}, BestPractices=${bpScore ?? "n/a"}, LCP=${lcpMs !== null ? `${lcpMs}ms` : "n/a"}`,
        issues,
      };
    } finally {
      if (diagBrowser) {
        await diagBrowser.close().catch(() => {});
      }
    }
  }

  // `internalTraceMetrics`: read REAL PerformanceObserver / largest-contentful-paint entries only;
  // NEVER substitute FCP/DOMInteractive as `lcpMs` and NEVER fabricate synthetic scores.
  let diagBrowser = null;
  let diagContext = null;
  try {
    diagBrowser = await pw.chromium.launch(launchChromiumOptions({}, "disposable"));
    diagContext = await diagBrowser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await diagContext.newPage();
    const failed = [];
    page.on("response", (res) => {
      if (res.status() >= 400) {
        failed.push(`${res.status()} ${strictOriginPath(res.url())}`);
      }
    });
    await page.addInitScript(() => {
      window.__cf4LcpMs = null;
      try {
        new PerformanceObserver((list) => {
          const entries = list.getEntries();
          if (entries.length > 0) {
            const val = entries[entries.length - 1].startTime;
            if (typeof val === "number" && Number.isFinite(val) && val >= 0) {
              window.__cf4LcpMs = Math.round(val);
            }
          }
        }).observe({ type: "largest-contentful-paint", buffered: true });
      } catch {}
    });
    const response = await page.goto(targetUrl, { waitUntil: "load", timeout: 25000 });
    await page.waitForTimeout(200);
    const status = response ? response.status() : 0;

    const metrics = await page.evaluate(() => {
      const nav = performance.getEntriesByType("navigation")[0];
      const fcp = performance.getEntriesByName("first-contentful-paint")[0];
      const lcpEntries = performance.getEntriesByType("largest-contentful-paint");
      let realLcp = typeof window.__cf4LcpMs === "number" ? window.__cf4LcpMs : null;
      if (realLcp === null && lcpEntries && lcpEntries.length > 0) {
        const last = lcpEntries[lcpEntries.length - 1].startTime;
        if (typeof last === "number" && Number.isFinite(last) && last >= 0) {
          realLcp = Math.round(last);
        }
      }
      return {
        lcpMs: realLcp,
        fcpMs: fcp && typeof fcp.startTime === "number" ? Math.round(fcp.startTime) : null,
        ttfbMs: nav && typeof nav.responseStart === "number" ? Math.round(nav.responseStart) : null,
        domInteractiveMs: nav && typeof nav.domInteractive === "number" ? Math.round(nav.domInteractive) : null,
      };
    });

    const issues = [];
    if (status >= 400) {
      issues.push(`Main document returned HTTP ${status}.`);
    }
    for (const f of failed.slice(0, 8)) {
      issues.push(`Failed resource: ${f}`);
    }

    const lcpMs = typeof metrics.lcpMs === "number" && metrics.lcpMs >= 0 ? metrics.lcpMs : null;
    return {
      kind,
      ok: true,
      url: strictOriginPath(page.url()) || strictOriginPath(targetUrl),
      performanceScore: null,
      seoScore: null,
      accessibilityScore: null,
      bestPracticesScore: null,
      lcpMs,
      summary: `Trace metrics: LCP=${lcpMs !== null ? `${lcpMs}ms` : "n/a"}, FCP=${metrics.fcpMs !== null ? `${metrics.fcpMs}ms` : "n/a"}, TTFB=${metrics.ttfbMs !== null ? `${metrics.ttfbMs}ms` : "n/a"}, DOMInteractive=${metrics.domInteractiveMs !== null ? `${metrics.domInteractiveMs}ms` : "n/a"}`,
      issues,
    };
  } finally {
    if (diagContext) {
      await diagContext.close().catch(() => {});
    }
    if (diagBrowser) {
      await diagBrowser.close().catch(() => {});
    }
  }
}

async function closeBrowserResources() {
  tabs.clear();
  tabState.clear();
  elementRefs.clear();
  activeTabRef = null;
  if (context) {
    const c = context;
    context = null;
    await c.close().catch(() => {});
  }
  if (browser) {
    const b = browser;
    browser = null;
    await b.close().catch(() => {});
  }
}

async function shutdownAndExit(code) {
  if (shuttingDown) return;
  shuttingDown = true;
  await closeBrowserResources();
  process.exit(code);
}

process.on("SIGTERM", () => {
  void shutdownAndExit(0);
});
process.on("SIGINT", () => {
  void shutdownAndExit(0);
});
process.on("SIGHUP", () => {
  void shutdownAndExit(0);
});

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
let chain = Promise.resolve();

rl.on("line", (rawLine) => {
  const line = rawLine.trim();
  if (!line) return;
  chain = chain.then(async () => {
    let req;
    try {
      req = JSON.parse(line);
    } catch {
      return;
    }
    const id = req.id;
    try {
      let result;
      if (req.method === "init") {
        result = await handleInit(req.params || {});
      } else if (req.method === "perform") {
        result = await handlePerform(req.params || {});
      } else if (req.method === "diagnose") {
        result = await handleDiagnose(req.params || {});
      } else if (req.method === "close") {
        await closeBrowserResources();
        writeResponse({ id, ok: true, result: { closed: true } });
        void shutdownAndExit(0);
        return;
      } else {
        throw makeTypedError("unsupported", `unknown RPC method ${req.method}`);
      }
      writeResponse({ id, ok: true, result });
    } catch (err) {
      const code = typeof err?.cf4Code === "string" ? err.cf4Code : "adapter-error";
      const isAuthMode = mode === "controlledPersistent" || req?.params?.mode === "controlledPersistent";
      writeResponse({
        id,
        ok: false,
        error: {
          code,
          message: isAuthMode
            ? safeAuthenticatedErrorMessage(req?.method, code)
            : sanitizeText(err?.message || String(err), 400),
        },
      });
    }
  });
});

rl.on("close", () => {
  void shutdownAndExit(0);
});
