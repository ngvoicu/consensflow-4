// ConsensFlow 4 host-private Playwright library adapter (`BCU-08`, `T-1807`, `T-1869`, `T-1886`).
//
// Strictly line-delimited JSON-RPC over private stdin/stdout pipes:
// - Two modes. `disposable` starts its own Chromium over a pipe, with no debugging port. `standing`
//   connects to the CF4 browser's Google Chrome, which its owner uses too, once they allow it there.
// - In the standing browser agents have only the tabs they opened. Every other tab is the owner's:
//   it is never listed, read, pictured, clicked, adopted or closed.
// - Zero dependency on personal Chrome profiles or Playwright browser extensions.
// - The sandbox of a Chromium started here is ON (`chromiumSandbox: true`) unless explicit opt-in.
// - Uses public, documented `playwright-core` 1.66.0 APIs for element discovery, targeting, and
//   actions (`page.ariaSnapshotJSON({ mode: "ai" })`, `page.getByRef(ref)`, native `.click()`,
//   `.focus()`, `.fill()`, and `page.keyboard.*`) — zero hand-rolled DOM selector engine,
//   zero direct `.value` setters or synthetic `input`/`change` events, and zero prototype patching.
// - Minimal, explicitly scoped read-only supplements cover ONLY demonstrated gaps absent from
//   `ariaSnapshotJSON`:
//     1. HTML sensitive-field / readOnly / input-type / maxlength / non-editable
//        target attributes and off-DOM constrained `<input>` representability probes (never
//        reading editable `.value` and never falling back to ancestor `innerText`/`textContent`).
//     2. Owning `<form>` live object identity (`WeakMap`), resolved `action`/`formaction`
//        (including empty default actions following `pushState`), and implicit default submitter
//        identity (including `<input type="image">`).
//     3. Prototype-free closed shadow-root detection via Playwright's public Chromium CDP session
//        (`context.newCDPSession(page)` + `DOM.describeNode`), catching both JS `attachShadow` and
//        declarative `<template shadowrootmode="closed">`.
//     4. Read-only `elementFromPoint` occlusion checks (including scaled/transformed ancestor
//        iframes, checked parent by parent across origins), post-hover stability verification, temporary non-mutating capture-phase fill
//        focus guard, and in-page edit-outcome verification (`fill_not_applied`).
// - Authenticated (`standing`) mode emits ONLY strict structured metadata
//   (`origin+pathname`, redacted safe title, structural element catalog with short strictly
//   sanitized non-sensitive control labels — NEVER body text, container text, form input values,
//   password/OTP fields, tokens/secrets, query strings, fragments, console errors, or raw vendor
//   errors).
// - Screenshots cover sensitive fields before the capture. Pixels are otherwise unredacted.
// - A site that refuses or challenges this browser is reported, never worked around. No action
//   reaches a bot check, be it the whole page or a known vendor's frame in it.
// - Layer 3 diagnostics invoke real local `lighthouse` when installed (returning `unavailable`
//   instead of synthetic scores when absent) and real `largest-contentful-paint` entries only.
// - Exits cleanly on stdin EOF (parent-death containment) or SIGTERM/SIGINT/SIGHUP.
//
// File layout (single self-contained `.mjs`, zero relative runtime imports):
//   1. Constants, Reason Tables & Session State
//   2. Wire, Redaction & No-Echo Helpers
//   3. Input Parameter Parsing & Validation
//   4. Browser Lifecycle, Page Tracking & Sign-In Detection
//   5. Public ARIA Snapshot Indexing, Control Metadata & Observation Builder
//   6. Shared Live-Target Binding, Geometry, Hover, Fill & Chord Primitives
//   7. Per-Action Handlers & Thin `handlePerform` Dispatcher
//   8. Layer 3 Diagnostics & JSON-RPC Main Loop

import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import readline from "node:readline";
import { pathToFileURL } from "node:url";

// =============================================================================
// 1. Constants, Reason Tables & Session State
// =============================================================================

const MAX_ITEMS = 16;
const MAX_ITEM_CHARS = 240;
const MAX_OBSERVATION_CHARS = 14000;
const MAX_OBSERVATION_CONTROLS = 60;
const MAX_AUTH_LABEL_CHARS = 64;
const MAX_AUTH_RAW_LABEL_CHARS = 2048;
const MAX_PRESS_KEY_BYTES = 64;
const MAX_ELEMENT_REF_BYTES = 128;
const MAX_FILL_FIELDS = 16;
const MAX_FILL_FIELDS_TOTAL_BYTES = 16 * 1024;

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
  "token", "access_token", "refresh_token", "id_token", "auth", "authorization",
  "password", "passwd", "pass", "pwd", "secret", "client_secret", "key", "api_key",
  "apikey", "session", "session_id", "sessionid", "sid", "cookie", "jwt", "bearer",
  "otp", "totp", "code", "pin", "sig", "signature",
]);
const SENSITIVE_PATH_MARKERS = new Set([
  "otp", "code", "token", "auth", "verify", "callback", "session", "magic", "reset",
]);

const INTERACTIVE_ARIA_ROLES = new Set([
  "button", "link", "textbox", "searchbox", "combobox", "spinbutton", "checkbox",
  "radio", "switch", "tab", "menuitem", "menuitemcheckbox", "menuitemradio",
  "slider", "option", "treeitem",
]);
const EDITABLE_ARIA_ROLES = new Set(["textbox", "searchbox", "combobox", "spinbutton"]);
const ACTION_ARIA_ROLES = new Set([
  "button", "menuitem", "menuitemcheckbox", "menuitemradio", "tab", "checkbox",
  "radio", "switch", "slider", "option", "treeitem",
]);
const LIVE_ARIA_ROLES = new Set(["status", "alert", "log", "timer", "marquee", "progressbar"]);
const SEMANTIC_CONTAINER_ROLES = new Set([
  "row", "listitem", "form", "group", "radiogroup", "dialog", "alertdialog",
  "region", "tabpanel", "article",
]);
const NESTED_BOUNDARY_ROLES = new Set([
  "row", "listitem", "dialog", "alertdialog", "form", "table", "grid", "treegrid",
]);

const CANONICAL_MODIFIERS = new Map([
  ["shift", "Shift"],
  ["control", "Control"],
  ["alt", "Alt"],
  ["meta", "Meta"],
  ["controlormeta", "ControlOrMeta"],
]);
const ACTIVATING_BASE_KEYS = new Set(["enter", "numpadenter", "return", "space", "spacebar"]);
const KNOWN_ACTION_KINDS = new Set([
  "open", "inspect", "screenshot", "click", "hover", "scroll", "fill", "fillFields", "upload",
  "download", "press", "wait", "selectTab", "closeTab",
]);
/** Actions that a site could take for a person's answer to its bot check. */
const ACTS_ON_PAGE = new Set(["click", "fill", "fillFields", "press", "upload", "download"]);
const BOT_CHECK_ADVICE =
  "ConsensFlow does not answer it. Use request-login (MCP requestLogin) with this address so that the owner can, or use another source.";
const BOT_CHECK_TEXT = `This page is a bot check. ${BOT_CHECK_ADVICE}`;
const EMBEDDED_BOT_CHECK_TEXT = `That would go to a bot check in this page. ${BOT_CHECK_ADVICE}`;
/** Where the frames come from that sites embed for reCAPTCHA, hCaptcha and Cloudflare Turnstile. */
const BOT_CHECK_FRAME_RE =
  /^https:\/\/(?:(?:www|recaptcha)\.(?:google\.com|recaptcha\.net)\/recaptcha\/|(?:[\w-]+\.)*hcaptcha\.com\/|challenges\.cloudflare\.com\/)/;
const DEFAULT_VIEWPORT = Object.freeze({ width: 1280, height: 800 });
const DEFAULT_COLOR_SCHEME = "light";
const FILE_CHOOSER_WAIT_MS = 5000;
const DOWNLOAD_START_WAIT_MS = 6000;
const DOWNLOAD_FINISH_WAIT_MS = 15000;
/** How long a page may take to name its frames before a download from it is refused. */
const DOWNLOAD_PAGE_WAIT_MS = 2000;
/** Windows refuses to move a file that a virus scanner still reads. */
const DOWNLOAD_MOVE_WAIT_MS = 2000;
/** With the four waits above this stays below the host's limit for one action (`PERFORM_TIMEOUT`). */
const DOWNLOAD_TURN_WAIT_MS = 8000;
/** Linux allows 255 bytes, and Windows 260 characters for the whole path. */
const MAX_DOWNLOAD_NAME_BYTES = 160;
const MAX_DOWNLOAD_EXTENSION_BYTES = 16;
/** How long a frame may take to say what it holds before a picture covers it whole. */
const FRAME_ANSWER_WAIT_MS = 5000;
const CONTROL_ANSWER_WAIT_MS = 1500;
/** How long Chrome may take to open a tab it was asked for. */
const NEW_TAB_WAIT_MS = 10000;
const STRAY_CLOSE_WAIT_MS = 1000;
/** A full-page picture stops at this many widths; anything taller shrinks past reading. */
const FULL_PAGE_MAX_ASPECT = 4;

const HTML_NUMBER_RE = /^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/;
const HTML_DATE_RE = /^(\d{4,})-(\d{2})-(\d{2})$/;
const HTML_MONTH_RE = /^(\d{4,})-(0[1-9]|1[0-2])$/;
const HTML_WEEK_RE = /^(\d{4,})-W(0[1-9]|[1-4]\d|5[0-3])$/;
const HTML_TIME_RE = /^([01]\d|2[0-3]):([0-5]\d)(?::([0-5]\d)(?:\.(\d{1,3}))?)?$/;
const HTML_COLOR_RE = /^#[0-9a-fA-F]{6}$/;

const STALE_REASON_MESSAGES = Object.freeze({
  stale_ref: "Stale or unknown element reference; run inspect to refresh.",
  element_detached: "Target element is no longer attached to the document; run inspect to refresh.",
  document_changed: "Page document changed or reloaded since last observation; run inspect to refresh.",
  tag_changed: "Target element changed since last observation; run inspect to refresh.",
  type_changed: "Target input type changed since last observation; run inspect to refresh.",
  role_changed: "Target element role changed since last observation; run inspect to refresh.",
  sensitivity_changed: "Target element sensitivity changed since last observation; run inspect to refresh.",
  label_changed: "Target element label changed since last observation; run inspect to refresh.",
  identity_changed: "Target element identity changed since last observation; run inspect to refresh.",
  href_changed: "Target link destination changed since last observation; run inspect to refresh.",
  form_changed: "Target form destination or default submitter changed since last observation; run inspect to refresh.",
  container_changed: "Target element moved to a different enclosing record, row, or form; run inspect to refresh.",
  container_context_changed: "Target element enclosing record or context changed since last observation; run inspect to refresh.",
  element_inert: "Target element is inert and cannot be interacted with; run inspect to refresh.",
  element_disabled: "Target element is disabled; run inspect to refresh.",
  element_not_editable: "Target element is not editable; run inspect to refresh.",
  element_readonly: "Target element is read-only; run inspect to refresh.",
  file_input_not_allowed: "Target element is a file input; fillFields only supports ordinary fillable controls.",
  maxlength_exceeded: "Provided value exceeds the target input's maxlength constraint.",
  not_unique_target: "Target element reference did not match a unique live control; run inspect to refresh.",
  overlay_occluded: "Target element is obscured or covered by an overlay; run inspect to refresh.",
  invalid_fill_value: "Target input does not accept the provided value; existing value was not changed.",
  fill_not_applied: "Target control did not retain the provided value after fill; run inspect to verify its current state.",
  ambiguous_focus: "Target control uses a closed shadow root whose internal focus cannot be verified; run inspect to refresh.",
  focus_drifted: "Focused control drifted since last observation; run inspect or pass element_ref.",
  no_focused_control: "No verified focused control for activating key; run inspect or pass element_ref.",
  pre_dispatch_failed: "Target element could not be interacted with before dispatch; run inspect to refresh.",
  another_download: "Another download is running, so nothing was clicked. Try again in a moment.",
  verify_failed: "Target element could not be verified on the current page; run inspect to refresh.",
});

const POST_CLICK_REASON_MESSAGES = Object.freeze({
  no_file_chooser: "The control was clicked but did not ask for a file.",
  single_file_only: "This control takes one file at a time; nothing was uploaded.",
  no_download: "The control was clicked but no download started.",
  download_failed: "The download started but did not finish in time; nothing was saved.",
  download_mixed_up: "Another file with the same name was saved at that moment, so this one was not kept. Try again.",
});

const PRESS_FOCUS_REASON_MESSAGES = Object.freeze({
  document_changed: "Page document changed or reloaded since last observation; run inspect or pass element_ref.",
  focus_drifted: "Focused control drifted since last observation; run inspect or pass element_ref.",
  no_focused_control: "No verified focused control for activating key; run inspect or pass element_ref.",
  ambiguous_focus: "Focused control uses a closed shadow root whose internal focus cannot be verified; run inspect.",
  element_detached: "Focused control is no longer attached to the document; run inspect or pass element_ref.",
  tag_changed: "Focused control changed since last observation; run inspect or pass element_ref.",
  type_changed: "Focused control input type changed since last observation; run inspect or pass element_ref.",
  role_changed: "Focused control role changed since last observation; run inspect or pass element_ref.",
  sensitivity_changed: "Focused control changed since last observation; run inspect or pass element_ref.",
  label_changed: "Focused control label changed since last observation; run inspect or pass element_ref.",
  identity_changed: "Focused control identity changed since last observation; run inspect or pass element_ref.",
  href_changed: "Focused control link destination changed since last observation; run inspect or pass element_ref.",
  form_changed: "Focused control form destination or default submitter changed since last observation; run inspect or pass element_ref.",
  container_changed: "Focused control moved to a different enclosing record, row, or form; run inspect or pass element_ref.",
  container_context_changed: "Focused control enclosing record or context changed since last observation; run inspect or pass element_ref.",
  element_inert: "Focused control is inert; run inspect or pass element_ref.",
  element_disabled: "Focused control is disabled; run inspect or pass element_ref.",
  verify_failed: "Focused control could not be verified on the current page; run inspect or pass element_ref.",
});

let shuttingDown = false;
let mode = "disposable";
let playwrightMod = null;
let playwrightModulePath = null;
let executablePath = null;
let allowNoSandbox = false;
let browser = null;
let context = null;
let root = null; // debugger session of the whole standing browser
let tabCounter = 0;
let generation = 0;
const liveObjIdSymbolKey = `cf4_obj_id_${crypto.randomBytes(16).toString("hex")}`;
const fillGuardSymbolKey = `cf4_fill_guard_${crypto.randomBytes(16).toString("hex")}`;
const tabs = new Map(); // tabRef -> Page
const tabState = new Map(); // tabRef -> per-tab owner scope, observation, telemetry & CDP state
// A scope is the set of tabs one holder of a shared session may see. The host picks the ID and
// never reuses it.
const activeTabByScope = new Map(); // scope -> tabRef
const closedScopes = new Set();
// In the standing browser only:
const agentTargets = new Map(); // Chrome's ID of a page that an agent opened, or that such a page opened -> scope
const ownerTabs = new Map(); // key -> { page, targetId } of a tab the host opened for the owner
let frontTarget = null; // Chrome's ID of the owner's tab that stays in front

const isStanding = () => mode === "standing";

// Prevent EPIPE on stdout from leaving orphaned browser children on sudden host kill.
process.stdout.on("error", () => {
  void shutdownAndExit(0);
});
process.stderr.on("error", () => {});

// =============================================================================
// 2. Wire, Redaction & No-Echo Helpers
// =============================================================================

/** Writes one line to the host: an answer with the `id` of its request, or an event without one. */
function tellHost(payload) {
  if (shuttingDown) return;
  try {
    // Half of a surrogate pair, from a cut or from the page itself, is JSON the host cannot read.
    const wellFormed = (_, value) => (typeof value === "string" ? value.toWellFormed() : value);
    process.stdout.write(JSON.stringify(payload, wellFormed) + "\n");
  } catch {
    void shutdownAndExit(0);
  }
}

function makeTypedError(code, message) {
  const err = new Error(message);
  err.cf4Code = code;
  return err;
}

/** Resolves to what `work` gives, or to null when it fails or takes longer than `ms`. */
async function orNullWithin(ms, work) {
  let timer;
  const late = new Promise((resolve) => {
    timer = setTimeout(resolve, ms, null);
  });
  try {
    return await Promise.race([work.catch(() => null), late]);
  } finally {
    clearTimeout(timer);
  }
}

/** Looks until `look` finds something, for at most `ms`. */
async function until(look, ms) {
  for (const end = Date.now() + ms; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const found = look();
    if (found) return found;
  }
  return look();
}

/** Makes a function that runs what it is given one after the other. */
function oneAtATime() {
  let last = Promise.resolve();
  return (work) => (last = last.catch(() => {}).then(work));
}

function sha256(text) {
  return crypto.createHash("sha256").update(String(text ?? "")).digest("hex");
}

function clip(str, max = MAX_ITEM_CHARS) {
  const s = String(str ?? "").replace(/[\r\n]+/g, " ").trim();
  return s.length <= max ? s : s.slice(0, Math.max(0, max - 3)) + "...";
}

function clipMultiline(str, max = MAX_OBSERVATION_CHARS) {
  const s = String(str ?? "").replace(/\r\n?/g, "\n").trim();
  return s.length <= max ? s : s.slice(0, Math.max(0, max - 3)) + "...";
}

function pushBounded(arr, item) {
  if (!item) return;
  arr.push(clip(item, MAX_ITEM_CHARS));
  if (arr.length > MAX_ITEMS) {
    arr.splice(0, arr.length - MAX_ITEMS);
  }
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

function decodePathSegment(seg) {
  try {
    return decodeURIComponent(seg);
  } catch {
    return null;
  }
}

function isSensitivePathToken(decoded) {
  if (!decoded) return false;
  if (/[^\x20-\x7e]/.test(decoded) || /\d{4,}/.test(decoded)) return true;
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
      redactNext = true;
      continue;
    }
    if (redactNext) {
      out.push("[redacted]");
      redactNext = false;
      continue;
    }
    out.push(isSensitivePathToken(decoded) ? "[redacted]" : seg);
  }
  return out.join("/") || "/";
}

function strictOriginPath(raw, scrubAuthSegments = false) {
  if (!raw || typeof raw !== "string") return "";
  if (raw === "about:blank") return "about:blank";
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return "";
    const pathname = scrubAuthSegments ? scrubAuthenticatedPathname(parsed.pathname) : parsed.pathname;
    return clip(`${parsed.origin}${pathname}`, 512);
  } catch {
    return "";
  }
}

function strictAuthOriginPath(raw) {
  return strictOriginPath(raw, true);
}

function sanitizeUrl(raw, stripAllQuery) {
  if (!raw || typeof raw !== "string") return "";
  if (raw === "about:blank") return "about:blank";
  if (stripAllQuery) return strictOriginPath(raw);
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

function currentPageSafeUrl(page, isAuth) {
  const raw = page ? page.url() : "";
  return (isAuth ? strictAuthOriginPath(raw) : sanitizeUrl(raw, false)) || null;
}

function safeAuthenticatedErrorMessage(method, code) {
  if (method === "init") return "the CF4 browser could not be connected";
  if (code === "tab-not-found") return "authenticated browser tab not found";
  if (code === "refused") return "authenticated browser action refused";
  if (code === "timeout") return "authenticated browser action timed out";
  if (code === "unavailable") return "authenticated browser engine unavailable";
  if (code === "unsupported") return "authenticated browser action unsupported";
  if (method === "perform") return "authenticated browser action failed";
  return "authenticated browser session failed";
}

function sanitizeAuthenticatedTitle(raw) {
  let s = sanitizeText(raw, 120);
  s = s.replace(/https?:\/\/\S+/gi, (m) => strictAuthOriginPath(m) || "[redacted-url]");
  s = s.replace(/[?#]\S+/g, "");
  s = s.replace(new RegExp(AUTH_KV_SECRET_RE.source, "gi"), "[redacted]");
  s = s.replace(new RegExp(AUTH_STANDALONE_OTP_RE.source, "g"), "[redacted]");
  s = s.replace(/[A-Za-z0-9_-]{24,}/g, "[redacted]");
  return clip(s, 120);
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
 * Strictly sanitizes a candidate interactive control label for `standing` mode BEFORE
 * clipping to `MAX_AUTH_LABEL_CHARS` (64), so emails/OTPs/tokens straddling char 64 can never be
 * truncated into bypassing redaction.
 */
function sanitizeAuthenticatedControlLabel(raw) {
  if (typeof raw !== "string") return { label: "", sensitive: false };
  if (raw.length > MAX_AUTH_RAW_LABEL_CHARS) return { label: "", sensitive: true };
  const collapsed = raw
    .replace(/[\x00-\x1f\x7f]+/g, " ")
    .replace(/["`]+/g, "'")
    .replace(/\s+/g, " ")
    .trim();
  if (!collapsed) return { label: "", sensitive: false };
  if (collapsed.length > MAX_AUTH_RAW_LABEL_CHARS) return { label: "", sensitive: true };

  const tightened = collapsed.replace(/\s*([-_./+:=@?#])\s*/g, "$1");
  const suffixVariants = [];
  for (const base of [collapsed, tightened]) {
    const words = base.split(" ");
    for (let i = 0; i < words.length; i += 1) {
      const joinedWindow = words.slice(i, i + 24).join("");
      if (joinedWindow) suffixVariants.push(joinedWindow);
    }
    if (words.length > 24) {
      const joinedAll = words.join("");
      if (joinedAll) suffixVariants.push(joinedAll);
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
    suffixVariants.some((v) => AUTH_TOKEN_PREFIX_RE.test(v) || AUTH_JWT_RE.test(v) || AUTH_STANDALONE_OTP_RE.test(v))
  ) {
    return { label: "", sensitive: true };
  }

  for (const variant of [collapsed, tightened]) {
    for (const word of variant.split(" ")) {
      if (looksLikeOpaqueSecretWord(word)) return { label: "", sensitive: true };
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
  if (!cleaned) return { label: "", sensitive: false };
  if (cleaned.includes("[redacted")) return { label: "", sensitive: true };
  return { label: clip(cleaned, MAX_AUTH_LABEL_CHARS), sensitive: false };
}

/**
 * Returns protected structural spans (`el-N-N`, `tab-N`, `[gen N]`, URL `scheme://host:port`,
 * `input[type]`/`button[type]`) that 3-char token scrubbing must never corrupt while still
 * scrubbing arbitrary hyphenated/underscored page text such as `"Code-762"` (`m-5920`).
 */
function findProtectedStructuralSpans(text) {
  const spans = [];
  const re =
    /(?<![A-Za-z0-9])el-\d+-\d+(?![A-Za-z0-9])|(?<![A-Za-z0-9])tab-\d+(?![A-Za-z0-9])|\[gen \d+\]|https?:\/\/[^/\s)"']+:\d+|(?<![A-Za-z0-9])(?:input|button)\[[a-z-]+\]/g;
  let m;
  while ((m = re.exec(text)) !== null) {
    spans.push([m.index, m.index + m[0].length]);
  }
  return spans;
}

/**
 * Scrubs submitted batch field values BEFORE/AFTER any adapter text clipping (`m-5903`, `m-5920`):
 * - Sorted longest-first so overlapping values (`"first"` vs `"firstCANARYsuffix"`) never leak suffixes.
 * - Replaces exact matches (`len >= 4`), `>= 12`-char prefixes (with or without ellipsis for non-URL
 *   secrets, and ellipsis-clipped prefixes for all `len >= 16` secrets), and 3-char tokens bounded by
 *   non-alphanumerics outside protected CF4 refs/ports (`"Code-762"` scrubbed; `el-1-762`/ports kept).
 */
function scrubInputValuesForNoEcho(rawText, values) {
  if (typeof rawText !== "string" || !rawText || !Array.isArray(values) || values.length === 0) {
    return typeof rawText === "string" ? rawText : "";
  }
  const uniq = new Set();
  for (const raw of values) {
    if (typeof raw !== "string") continue;
    const trimmed = raw.trim();
    if (!trimmed) continue;
    uniq.add(trimmed);
    if (raw !== trimmed && raw.length >= 4) uniq.add(raw);
    const collapsed = trimmed.replace(/\s+/g, " ");
    if (collapsed !== trimmed && collapsed.length >= 3) uniq.add(collapsed);
  }
  if (uniq.size === 0) return rawText;
  const sorted = [...uniq].sort((a, b) => b.length - a.length);
  const isAlnum = (ch) => Boolean(ch && /[A-Za-z0-9]/.test(ch));
  let out = rawText;
  for (const secret of sorted) {
    if (secret.length >= 4) {
      if (out.includes(secret)) {
        out = out.split(secret).join("[redacted]");
      }
      const allowBarePrefix = !secret.startsWith("http://") && !secret.startsWith("https://");
      if (secret.length >= 16 && (allowBarePrefix || out.includes("...") || out.includes("\u2026"))) {
        const anchor = secret.slice(0, 12);
        let searchFrom = 0;
        while (searchFrom < out.length) {
          const idx = out.indexOf(anchor, searchFrom);
          if (idx < 0) break;
          let matched = anchor.length;
          while (matched < secret.length && idx + matched < out.length && out[idx + matched] === secret[matched]) {
            matched += 1;
          }
          const ellLen = out.startsWith("...", idx + matched) ? 3 : out[idx + matched] === "\u2026" ? 1 : 0;
          if (ellLen > 0 || allowBarePrefix) {
            out = out.slice(0, idx) + "[redacted]" + out.slice(idx + matched + ellLen);
            searchFrom = idx + "[redacted]".length;
          } else {
            searchFrom = idx + 1;
          }
        }
      }
    } else if (secret.length === 3 && out.includes(secret)) {
      const spans = findProtectedStructuralSpans(out);
      const insideProtected = (s, e) => spans.some(([ps, pe]) => s >= ps && e <= pe);
      let nextOut = "";
      let cursor = 0;
      let changed = false;
      while (cursor < out.length) {
        const idx = out.indexOf(secret, cursor);
        if (idx < 0) break;
        const end = idx + 3;
        const prevCh = idx > 0 ? out[idx - 1] : "";
        const nextCh = end < out.length ? out[end] : "";
        if (!isAlnum(prevCh) && !isAlnum(nextCh) && !insideProtected(idx, end)) {
          nextOut += out.slice(cursor, idx) + "[redacted]";
          cursor = end;
          changed = true;
        } else {
          nextOut += out.slice(cursor, idx + 1);
          cursor = idx + 1;
        }
      }
      if (changed) out = nextOut + out.slice(cursor);
    }
  }
  return out;
}

function makeFailure(step, st, extraDom = [], redactValues = []) {
  if (isStanding()) {
    const count = (st?.structuralChangeCount ?? 0) + extraDom.length;
    return {
      failingStep: sanitizeText(step, 120),
      consoleErrors: [],
      failedRequests: [...(st?.failedRequests ?? [])].slice(-MAX_ITEMS),
      domChanges: count > 0 ? [`${count} structural change(s)`] : [],
    };
  }
  const scrub = (s) => (redactValues.length > 0 ? scrubInputValuesForNoEcho(s, redactValues) : s);
  const domChanges = [...(st?.domChanges ?? []), ...extraDom].slice(-MAX_ITEMS);
  return {
    failingStep: sanitizeText(scrub(step), MAX_ITEM_CHARS),
    consoleErrors: [...(st?.consoleErrors ?? [])].slice(-MAX_ITEMS).map((e) => sanitizeText(scrub(e), MAX_ITEM_CHARS)),
    failedRequests: [...(st?.failedRequests ?? [])].slice(-MAX_ITEMS).map((r) => sanitizeText(scrub(r), MAX_ITEM_CHARS)),
    domChanges: domChanges.map((d) => sanitizeText(scrub(d), MAX_ITEM_CHARS)),
  };
}

function makeActionFailure(tabRef, url, observation, failure, extra = {}) {
  return {
    ok: false,
    tabRef,
    openTabs: tabRef ? openTabsInScope(tabState.get(tabRef)?.scope) : [],
    url,
    title: null,
    observation,
    failure,
    ...extra,
  };
}

function makeDispatchUncertainResult(kind, tabRef, page, st, isAuth) {
  st.observation = null;
  const safeStep = KNOWN_ACTION_KINDS.has(kind) ? kind : "action";
  return makeActionFailure(
    tabRef,
    currentPageSafeUrl(page, isAuth),
    isAuth
      ? "Authenticated browser action dispatch was attempted and its outcome is uncertain; run inspect before retrying."
      : "Action dispatch was attempted and its outcome is uncertain; run inspect before retrying.",
    makeFailure(`${safeStep}: dispatch_uncertain`, st),
  );
}

function makeStaleTargetResult(kind, reason, tabRef, page, st) {
  const isAuth = isStanding();
  if (reason === "document_changed") st.observation = null;
  const safeReason = Object.prototype.hasOwnProperty.call(STALE_REASON_MESSAGES, reason) ? reason : "verify_failed";
  const safeStep = KNOWN_ACTION_KINDS.has(kind) ? kind : "action";
  return makeActionFailure(
    tabRef,
    currentPageSafeUrl(page, isAuth),
    STALE_REASON_MESSAGES[safeReason],
    makeFailure(`${safeStep}: ${safeReason}`, st),
  );
}

function refuseBotCheck(why, tabRef, page, st) {
  return makeActionFailure(tabRef, currentPageSafeUrl(page, isStanding()), why, makeFailure("bot_check", st));
}

function makePressFocusRefusal(reason, tabRef, page, st) {
  const isAuth = isStanding();
  if (reason === "document_changed") st.observation = null;
  const safeReason = Object.prototype.hasOwnProperty.call(PRESS_FOCUS_REASON_MESSAGES, reason)
    ? reason
    : "focus_drifted";
  return makeActionFailure(
    tabRef,
    currentPageSafeUrl(page, isAuth),
    PRESS_FOCUS_REASON_MESSAGES[safeReason],
    makeFailure(`press: ${safeReason}`, st),
  );
}

// =============================================================================
// 3. Input Parameter Parsing & Validation
// =============================================================================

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
  return trimmed === "light" || trimmed === "dark" ? trimmed : null;
}

/**
 * Parses and strictly validates a Playwright keyboard `press` key or chord.
 * Mirrors `cf4::browser_cmd::key_of` and `cf-host::browser::validate_press_key_chord`:
 * only `Shift`, `Control`, `Alt`, `Meta`, and `ControlOrMeta` may precede `+` (each once).
 */
function parseKeyChord(rawKey) {
  if (typeof rawKey !== "string" || rawKey.length === 0) {
    return { ok: false, error: "press key must not be empty" };
  }
  if (Buffer.byteLength(rawKey, "utf8") > MAX_PRESS_KEY_BYTES) {
    return { ok: false, error: `press key exceeds maximum length of ${MAX_PRESS_KEY_BYTES} bytes` };
  }
  if (/[\u0000-\u001f\u007f-\u009f]/.test(rawKey)) {
    return { ok: false, error: "press key must not contain control characters" };
  }
  if (rawKey === " " || rawKey === "+") {
    return { ok: true, modifiers: [], baseKey: rawKey, canonical: rawKey, activating: rawKey === " " };
  }
  if (!rawKey.includes("+")) {
    if (rawKey.trim().length === 0) return { ok: false, error: "press key must not be blank" };
    if (/\s/.test(rawKey)) return { ok: false, error: "press key must not contain spaces" };
    return {
      ok: true,
      modifiers: [],
      baseKey: rawKey,
      canonical: rawKey,
      activating: ACTIVATING_BASE_KEYS.has(rawKey.toLowerCase()),
    };
  }

  let prefix;
  let baseKey;
  if (rawKey.endsWith("++")) {
    prefix = rawKey.slice(0, -2);
    baseKey = "+";
  } else if (rawKey.endsWith("+")) {
    return { ok: false, error: "press key chord must include a base key after modifier prefixes" };
  } else {
    const idx = rawKey.lastIndexOf("+");
    prefix = rawKey.slice(0, idx);
    baseKey = rawKey.slice(idx + 1);
  }

  if (!prefix || (baseKey !== " " && baseKey !== "+" && (!baseKey || /\s/.test(baseKey) || baseKey.includes("+")))) {
    return {
      ok: false,
      error: "press key chord must use modifier prefixes (Shift, Control, Alt, Meta, ControlOrMeta) and one valid base key",
    };
  }

  const modifiers = [];
  for (const seg of prefix.split("+")) {
    if (!seg || /\s/.test(seg)) {
      return {
        ok: false,
        error: "press key chord must use modifier prefixes (Shift, Control, Alt, Meta, ControlOrMeta) and one valid base key",
      };
    }
    const canonicalMod = CANONICAL_MODIFIERS.get(seg.toLowerCase());
    if (!canonicalMod) {
      return {
        ok: false,
        error: "press key chord prefixes must be modifiers (Shift, Control, Alt, Meta, ControlOrMeta)",
      };
    }
    if (modifiers.includes(canonicalMod)) {
      return { ok: false, error: "press key chord must not contain duplicate modifiers" };
    }
    modifiers.push(canonicalMod);
  }

  const baseAsMod = CANONICAL_MODIFIERS.get(baseKey.toLowerCase());
  if (baseAsMod && modifiers.includes(baseAsMod)) {
    return { ok: false, error: "press key chord must not contain duplicate modifiers" };
  }

  const activating = baseKey === " " || ACTIVATING_BASE_KEYS.has(baseKey.toLowerCase());
  return { ok: true, modifiers, baseKey, canonical: [...modifiers, baseKey].join("+"), activating };
}

function validateElementRefParam(rawElRef) {
  if (rawElRef === null || rawElRef === undefined) return null;
  if (typeof rawElRef !== "string" || rawElRef.length === 0) {
    return "press element_ref must not be empty";
  }
  if (Buffer.byteLength(rawElRef, "utf8") > MAX_ELEMENT_REF_BYTES) {
    return `press element_ref exceeds maximum length of ${MAX_ELEMENT_REF_BYTES} bytes`;
  }
  if (/[\s\u0000-\u001f\u007f-\u009f]/.test(rawElRef)) {
    return "press element_ref must not contain spaces or control characters";
  }
  return null;
}

function validateFillFieldsBatchParam(rawFields) {
  if (!Array.isArray(rawFields) || rawFields.length === 0) {
    return { ok: false, failedIndex: null, failedRef: null, error: "fillFields requires at least 1 field" };
  }
  if (rawFields.length > MAX_FILL_FIELDS) {
    return {
      ok: false,
      failedIndex: null,
      failedRef: null,
      error: `fillFields accepts at most ${MAX_FILL_FIELDS} fields per call`,
    };
  }
  const fields = [];
  const seen = new Set();
  let totalBytes = 0;
  for (let i = 0; i < rawFields.length; i += 1) {
    const item = rawFields[i];
    if (!item || typeof item !== "object") {
      return { ok: false, failedIndex: i, failedRef: null, error: `field[${i}]: must be an object` };
    }
    const rawRef = item.elementRef ?? item.element_ref;
    if (typeof rawRef !== "string") {
      return {
        ok: false,
        failedIndex: i,
        failedRef: null,
        error: `field[${i}]: an element reference must be non-empty without spaces or control characters`,
      };
    }
    const refErr = validateElementRefParam(rawRef);
    if (refErr) {
      return { ok: false, failedIndex: i, failedRef: null, error: `field[${i}]: ${refErr}` };
    }
    if (seen.has(rawRef)) {
      return {
        ok: false,
        failedIndex: i,
        failedRef: rawRef,
        error: `field[${i}]: duplicate element reference in fillFields batch`,
      };
    }
    if (typeof item.value !== "string") {
      return { ok: false, failedIndex: i, failedRef: rawRef, error: `field[${i}]: value must be a string` };
    }
    totalBytes += Buffer.byteLength(item.value, "utf8");
    if (totalBytes > MAX_FILL_FIELDS_TOTAL_BYTES) {
      return {
        ok: false,
        failedIndex: i,
        failedRef: rawRef,
        error: `fillFields total value size exceeds maximum of ${MAX_FILL_FIELDS_TOTAL_BYTES} bytes`,
      };
    }
    seen.add(rawRef);
    fields.push({ elementRef: rawRef, value: item.value });
  }
  return { ok: true, fields };
}

function isLeapYear(year) {
  return (year % 4 === 0 && year % 100 !== 0) || year % 400 === 0;
}

function isValidHtmlDate(s) {
  const m = HTML_DATE_RE.exec(s);
  if (!m) return false;
  const year = Number(m[1]);
  const month = Number(m[2]);
  const day = Number(m[3]);
  if (!Number.isFinite(year) || year < 1 || month < 1 || month > 12 || day < 1) return false;
  // Blink/HTML date inputs cannot represent dates past ECMAScript max date 275760-09-13.
  if (year > 275760 || (year === 275760 && (month > 9 || (month === 9 && day > 13)))) return false;
  const maxDays = [31, isLeapYear(year) ? 29 : 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month - 1];
  return day <= maxDays;
}

function isoWeeksInYear(year) {
  const jan1Day = new Date(Date.UTC(year, 0, 1)).getUTCDay();
  return jan1Day === 4 || (jan1Day === 3 && isLeapYear(year)) ? 53 : 52;
}

/**
 * Validates HTML5 constrained `<input>` syntax BEFORE calling `focus()` or `loc.fill()` so invalid
 * values leave existing data untouched with zero events (`m-5792`, `m-5820`, `m-5903`).
 */
function isValidHtmlConstrainedInputValue(inputType, raw) {
  const s = String(raw ?? "");
  if (inputType === "number") return s === "" || (HTML_NUMBER_RE.test(s) && Number.isFinite(Number(s)));
  if (inputType === "range") return s !== "" && HTML_NUMBER_RE.test(s) && Number.isFinite(Number(s));
  if (inputType === "date") return s === "" || isValidHtmlDate(s);
  if (inputType === "month") {
    if (s === "") return true;
    const m = HTML_MONTH_RE.exec(s);
    if (!m) return false;
    const year = Number(m[1]);
    const month = Number(m[2]);
    return Number.isFinite(year) && year >= 1 && (year < 275760 || (year === 275760 && month <= 9));
  }
  if (inputType === "week") {
    if (s === "") return true;
    const m = HTML_WEEK_RE.exec(s);
    if (!m) return false;
    const year = Number(m[1]);
    const week = Number(m[2]);
    if (!Number.isFinite(year) || year < 1 || year > 275760) return false;
    if (year === 275760 && week > 37) return false;
    return week >= 1 && week <= isoWeeksInYear(year);
  }
  if (inputType === "time") return s === "" || HTML_TIME_RE.test(s);
  if (inputType === "datetime-local") {
    if (s === "") return true;
    const sepIdx = s.indexOf("T") >= 0 ? s.indexOf("T") : s.indexOf(" ");
    return sepIdx >= 0 && isValidHtmlDate(s.slice(0, sepIdx)) && HTML_TIME_RE.test(s.slice(sepIdx + 1));
  }
  if (inputType === "color") return HTML_COLOR_RE.test(s);
  return true;
}

// =============================================================================
// 4. Browser Lifecycle, Page Tracking & Sign-In Detection
// =============================================================================

function launchChromiumOptions(extraArgs = []) {
  const opts = {
    headless: true,
    chromiumSandbox: !allowNoSandbox,
    handleSIGINT: false,
    handleSIGTERM: false,
    handleSIGHUP: false,
    ignoreDefaultArgs: ["--password-store=basic", ...(allowNoSandbox ? [] : ["--no-sandbox"])],
    args: [
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-sync",
      "--disable-background-networking",
      "--use-mock-keychain",
      ...extraArgs,
    ],
  };
  if (executablePath) opts.executablePath = executablePath;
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

/**
 * The Lighthouse that CF4 installed and checked. Only beside a Playwright that CF4 does not manage
 * (`isExternal`) may it be any other one found there.
 */
async function resolveLocalLighthouse(explicitPath, isExternal) {
  const candidates = [];
  if (explicitPath && fs.existsSync(explicitPath)) {
    candidates.push(path.resolve(explicitPath));
  }
  if (isExternal && playwrightModulePath) {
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
  if (!isExternal) return null;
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

function openTabsInScope(scope) {
  return [...tabs.keys()].filter((ref) => tabState.get(ref)?.scope === scope);
}

function tabRefOf(page) {
  return [...tabs].find(([, filed]) => filed === page)?.[0];
}

/** Files `page` under `scope`, unless it is filed already, and returns its tab reference. */
function registerTab(page, scope) {
  const known = tabRefOf(page);
  if (known) return known;
  tabCounter += 1;
  const tabRef = `tab-${tabCounter}`;
  tabs.set(tabRef, page);
  attachPageListeners(tabRef, page, scope);
  return tabRef;
}

function attachPageListeners(tabRef, page, scope) {
  const st = {
    scope,
    observation: null,
    consoleErrors: [],
    failedRequests: [],
    domChanges: [],
    structuralChangeCount: 0,
    lastMainStatus: null,
    siteBlock: null,
    lastNavUrl: "",
    docLoadSeq: 0,
    lastClearedByReload: false,
    cdpSession: null,
    prepared: null,
  };
  tabState.set(tabRef, st);

  page.on("domcontentloaded", () => {
    st.docLoadSeq += 1;
    if (st.observation) {
      st.lastClearedByReload = true;
      st.observation = null;
    }
  });
  // A tab the page opens belongs to whoever holds the page. An isolated browser has one holder, who gets every tab.
  if (isStanding()) page.on("popup", (popup) => adoptTab(popup, scope));
  page.on("console", (msg) => {
    if (isStanding()) return;
    if (msg.type() === "error") pushBounded(st.consoleErrors, sanitizeText(msg.text()));
  });
  page.on("pageerror", (err) => {
    if (isStanding()) return;
    pushBounded(st.consoleErrors, sanitizeText(err?.message || String(err)));
  });
  page.on("requestfailed", (req) => {
    const method = String(req.method() || "GET").toUpperCase();
    const isAuth = isStanding();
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
    if (isForDocumentOf(page, req)) noteSiteAnswer(st, res);
    if (status >= 400) {
      const method = String(req.method() || "GET").toUpperCase();
      const url = strictOriginPath(res.url(), isStanding());
      pushBounded(st.failedRequests, `${status} ${method} ${url || "[redacted]"}`);
    }
  });
  page.on("close", () => {
    if (st.cdpSession) {
      const cdp = st.cdpSession;
      st.cdpSession = null;
      cdp.detach?.().catch(() => {});
    }
    tabs.delete(tabRef);
    tabState.delete(tabRef);
    if (activeTabByScope.get(scope) === tabRef) {
      const next = openTabsInScope(scope).at(-1);
      if (next) activeTabByScope.set(scope, next);
      else activeTabByScope.delete(scope);
    }
  });
}

function isForDocumentOf(page, request) {
  return request.isNavigationRequest() && request.frame() === page.mainFrame();
}

function noteSiteAnswer(st, response) {
  st.lastMainStatus = response.status();
  st.siteBlock = classifySiteBlock(st.lastMainStatus, typeof response.headers === "function" ? response.headers() : {});
}

/** Files a tab that opened by itself. */
function adoptTab(page, scope) {
  if (page.isClosed() || closedScopes.has(scope) || tabRefOf(page)) return;
  const tabRef = registerTab(page, scope);
  if (!activeTabByScope.has(scope)) activeTabByScope.set(scope, tabRef);
  const st = tabState.get(tabRef);
  st.prepared = Promise.allSettled([noteFirstAnswer(page, st), isStanding() && prepareAgentPage(page)]);
}

/** Playwright announces a tab only after the site's first answer, which the listeners of the tab have then missed. */
async function noteFirstAnswer(page, st) {
  const requests = await page.requests();
  const answer = requests.filter((request) => isForDocumentOf(page, request)).findLast((request) => request.existingResponse());
  if (answer && st.lastMainStatus === null) noteSiteAnswer(st, answer.existingResponse());
}

/** Gives an agent's page in the owner's browser what a page of an isolated one has from its start. */
async function prepareAgentPage(page) {
  await page.setViewportSize(DEFAULT_VIEWPORT);
  await page.emulateMedia({ colorScheme: DEFAULT_COLOR_SCHEME });
  await page.addInitScript(installPageFillGuard, fillGuardSymbolKey);
  // The first document of a page that another one opened has loaded without that script.
  const guard = (frame) => orNullWithin(FRAME_ANSWER_WAIT_MS, frame.evaluate(installPageFillGuard, fillGuardSymbolKey));
  await Promise.all(page.frames().map(guard));
}

/** Opens a tab in the standing browser. Its address tells it from one the owner opens meanwhile. */
async function openStandingTab({ inFront }) {
  const url = `about:blank#cf4-${crypto.randomUUID()}`;
  const [page, { targetId }] = await Promise.all([
    context.waitForEvent("page", { predicate: (opened) => opened.url() === url, timeout: NEW_TAB_WAIT_MS }),
    root.send("Target.createTarget", { url, background: !inFront }),
  ]);
  return { page, targetId };
}

/** Opens a tab for an agent, behind the owner's. */
async function openAgentTab(scope) {
  if (!isStanding()) return context.newPage();
  const { page, targetId } = await openStandingTab({ inFront: false });
  agentTargets.set(targetId, scope);
  await prepareAgentPage(page);
  return page;
}

/**
 * Shows the owner the page at `url` in a tab that stays theirs, or brings that tab back to the front.
 * An open one keeps its address: the owner may be typing in it.
 */
async function showOwnerTab({ key, url }) {
  let shown = ownerTabs.get(key);
  if (!shown) {
    shown = await openStandingTab({ inFront: true });
    ownerTabs.set(key, shown);
    const { page, targetId } = shown;
    page.on("close", () => {
      ownerTabs.delete(key);
      if (frontTarget === targetId) frontTarget = null;
      tellHost({ event: "ownerTab", key, what: "closed" });
    });
    const address = () => page.url().split(/[?#]/)[0];
    let last = address();
    page.on("framenavigated", (frame) => {
      if (frame !== page.mainFrame() || address() === last) return;
      last = address();
      tellHost({ event: "ownerTab", key, what: "moved" });
    });
    if (url) void page.goto(url).catch(() => {});
  }
  frontTarget = shown.targetId;
  await shown.page.bringToFront();
}

/** Leaves the owner's tab open and stops keeping it in front. */
function releaseOwnerTab({ key }) {
  const released = ownerTabs.get(key);
  if (released && released.targetId === frontTarget) frontTarget = null;
}

/** Chrome shows every page that an agent's page opens. The owner may be typing a password: their tab goes back in front at once. */
async function keepOwnerInFront() {
  root.on("Target.targetCreated", ({ targetInfo: { targetId, openerId } }) => {
    if (!agentTargets.has(openerId)) return;
    agentTargets.set(targetId, agentTargets.get(openerId));
    if (frontTarget) root.send("Target.activateTarget", { targetId: frontTarget }).catch(() => {});
  });
  root.on("Target.targetDestroyed", ({ targetId }) => agentTargets.delete(targetId));
  await root.send("Target.setDiscoverTargets", { discover: true });
}

/** Answers what an agent's page asks, as Playwright does by itself. Any other page asks its owner. */
function answerDialog(dialog) {
  if (![...tabs.values()].includes(dialog.page())) return;
  void (dialog.type() === "beforeunload" ? dialog.accept() : dialog.dismiss()).catch(() => {});
}

/** Returns the scope's active tab, opening its first one when it has none. */
async function ensureActivePage(scope) {
  const active = activeTabByScope.get(scope);
  if (active) return { tabRef: active, page: tabs.get(active) };
  const page = await openAgentTab(scope);
  if (closedScopes.has(scope)) {
    await closeTabs([page]);
    throw makeTypedError("refused", "browser tabs were closed");
  }
  const tabRef = registerTab(page, scope);
  activeTabByScope.set(scope, tabRef);
  return { tabRef, page };
}

const inClosingOrder = oneAtATime();

/**
 * Closes agents' tabs. Chrome on Windows and Linux ends with its last tab, so one blank tab stays.
 * Two agents that leave together would each count on the other's tabs, hence one after the other.
 */
function closeTabs(pages, { keepSpare = true } = {}) {
  return inClosingOrder(async () => {
    if (isStanding() && keepSpare) {
      const open = context?.pages() ?? [];
      const isLast = pages.length > 0 && open.length > 0 && open.every((page) => pages.includes(page));
      if (isLast) await openSpareTab();
    }
    await Promise.all(pages.map((page) => page.close().catch(() => {})));
  });
}

/**
 * Closes what is still open of agents that have left the standing browser. Playwright says nothing of a
 * page whose opener has closed itself, so such a page is no tab of anybody, but Chrome shows it.
 */
function closeStrays({ keepSpare = true } = {}) {
  return inClosingOrder(async () => {
    const strays = [...agentTargets].filter(([, scope]) => closedScopes.has(scope)).map(([targetId]) => targetId);
    if (strays.length === 0) return;
    if (keepSpare) {
      const { targetInfos } = await root.send("Target.getTargets");
      const open = targetInfos.filter(({ type }) => type === "page");
      if (open.length > 0 && open.every(({ targetId }) => strays.includes(targetId))) await openSpareTab();
    }
    const close = (targetId) => root.send("Target.closeTarget", { targetId }).then(() => targetId, () => null);
    const closing = await Promise.all(strays.map(close));
    await until(() => !closing.some((targetId) => agentTargets.has(targetId)), STRAY_CLOSE_WAIT_MS);
  });
}

function openSpareTab() {
  return context?.newPage({ background: true }).catch(() => {});
}

/** Closes every tab of one scope for good, leaving the rest of the session running. */
async function closeScope(scope) {
  closedScopes.add(scope);
  await closeTabs(openTabsInScope(scope).map((ref) => tabs.get(ref)));
  await closeStrays();
}

/**
 * Classifies the main document's answer from its status and the headers that Cloudflare and AWS WAF send when the
 * whole page is their check. A check that is only a part of the page shows here in no way: see `aimsAtBotCheck`
 * and `isBotCheckWhere`.
 */
function classifySiteBlock(status, headers) {
  const mitigation = String(headers["cf-mitigated"] || headers["x-amzn-waf-action"] || "").toLowerCase();
  if (mitigation === "challenge" || mitigation === "captcha") return { challenge: true };
  return status === 403 || status === 429 ? { challenge: false, status } : null;
}

/** Whether `frame`, or one around it, is a bot check that its page embeds. */
function isInBotCheck(frame) {
  for (let at = frame; at?.parentFrame(); at = at.parentFrame()) {
    if (BOT_CHECK_FRAME_RE.test(at.url())) return true;
  }
  return false;
}

/**
 * Whether `action` names a control of a bot check embedded in the page, or sends keys while one has the focus.
 * A control around a check shows only where the click would go: see `clickPrepared`.
 */
async function aimsAtBotCheck(action, page, st) {
  if (!page.frames().some(isInBotCheck)) return false;
  const targets = action.fields ?? [action];
  const refs = targets.map((target) => target.element_ref ?? target.elementRef).filter(Boolean);
  if (refs.length === 0) return isBotCheckWhere(page, hasFocus);
  return (await Promise.all(refs.map((ref) => frameOfControl(ref, page, st)))).some(isInBotCheck);
}

/** Whether `isThere` holds for a bot check embedded in the page. One that does not say so counts, unless it is gone. */
async function isBotCheckWhere(page, isThere) {
  const checks = page.frames().filter((frame) => isInBotCheck(frame) && !isInBotCheck(frame.parentFrame()));
  const answers = checks.map(
    async (frame) => (await orNullWithin(CONTROL_ANSWER_WAIT_MS, isShownWhere(frame, isThere))) ?? !frame.isDetached(),
  );
  return (await Promise.all(answers)).some(Boolean);
}

/** Whether `isThere` holds for the element that shows `frame`, and for those that show the frames around it. */
async function isShownWhere(frame, isThere) {
  for (let at = frame; at.parentFrame(); at = at.parentFrame()) {
    const shownBy = await at.frameElement();
    const isIt = await isThere(shownBy);
    await shownBy.dispose();
    if (!isIt) return false;
  }
  return true;
}

/** Whether an element has the focus of the document it is in. */
function hasFocus(element) {
  return element.evaluate((el) => el.getRootNode().activeElement === el);
}

/** Whether a click at `point` of the page's view would go to an element, and not to one that covers it. */
async function isClickedAt(element, point) {
  const box = await element.boundingBox();
  if (!box) return false;
  const isOnTop = (el, { x, y }) => {
    const { left, top } = el.getBoundingClientRect();
    return el.getRootNode().elementFromPoint(left + x, top + y) === el;
  };
  return element.evaluate(isOnTop, { x: point.x - box.x, y: point.y - box.y });
}

/** The frame of an observed control. Null when the control is gone, which the action itself reports. */
async function frameOfControl(elRef, page, st) {
  const { entry } = resolveEntry(elRef, st);
  if (!entry) return null;
  const lookUp = async () => {
    const control = await page.getByRef(entry.pwRef).elementHandle({ timeout: CONTROL_ANSWER_WAIT_MS });
    const frame = await control.ownerFrame();
    await control.dispose();
    return frame;
  };
  return lookUp().catch(() => null);
}

function siteBlockNotice(block) {
  const what = block.challenge
    ? "the site put a bot check in front of this automated browser."
    : `the site refused this page (HTTP ${block.status}). It may reject automated browsers or need access this one lacks.`;
  return `Blocked: ${what} ConsensFlow does not get past such checks. Use another source or ask the owner.`;
}

function isLoginLikeUrl(rawUrl) {
  try {
    const p = new URL(rawUrl).pathname.toLowerCase();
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

/** Whether the page in this tab wants the owner to sign in. Says nothing about any other site. */
async function needsSignIn(page, st, requestedUrl) {
  if (!isStanding()) return false;
  if (st.lastMainStatus === 401) return true;
  if (requestedUrl && !isLoginLikeUrl(requestedUrl) && isLoginLikeUrl(page.url())) {
    return true;
  }
  try {
    const hasLoginChallenge = await page.evaluate(() => {
      const pwd = document.querySelector('input[type="password"]');
      const marker = document.querySelector("[data-cf4-auth-expired], [data-auth-challenge]");
      return Boolean(marker) || (Boolean(pwd) && /sign\s*in|log\s*in|session\s*expired/i.test(document.title || ""));
    });
    if (hasLoginChallenge && (!requestedUrl || !isLoginLikeUrl(requestedUrl))) return true;
  } catch {
    // Ignore evaluation errors during navigation races.
  }
  return false;
}

/**
 * Connects to the owner's running Chrome, which asks them first. Its tabs stay as they are.
 * `timeout: 0` waits for their click: the host ends this process when it gives up.
 * `maxPageAttachTime` is not in Playwright's types. Without it one frozen tab blocks the connection.
 */
async function connectStanding(pw, { endpoint, browserPid }) {
  try {
    browser = await pw.chromium.connectOverCDP(endpoint, {
      noDefaults: true,
      isLocal: true,
      timeout: 0,
      maxPageAttachTime: 10_000,
    });
    root = await browser.newBrowserCDPSession();
    const { processInfo } = await root.send("SystemInfo.getProcessInfo");
    if (processInfo.find(({ type }) => type === "browser")?.id !== browserPid) {
      throw makeTypedError("connect-stranger", "another program answered");
    }
    context = browser.contexts()[0];
    context.on("dialog", answerDialog);
    await keepOwnerInFront();
  } catch (err) {
    context = null;
    await browser?.close().catch(() => {});
    if (err?.cf4Code) throw err;
    // Only these two say that Chrome is not there. After its owner's no (403), a window they closed instead of
    // answering, or a connection that broke, Chrome still listens at this port, and does not tell it again.
    const isGone = !browser && /ECONNREFUSED|\b404\b/.test(err?.message);
    throw makeTypedError(isGone ? "connect-stale" : "connect-refused", "Chrome did not let this program in");
  }
}

async function handleInit(params) {
  mode = params.mode || "disposable";
  executablePath = params.executablePath || null;
  playwrightModulePath = params.playwrightModule || null;
  allowNoSandbox = Boolean(params.allowNoSandbox);
  const pw = await loadPlaywright(playwrightModulePath);
  // Both diagnostics launch and close their own disposable browser.
  if (params.sessionKey?.startsWith("diag-")) return { ready: true, mode };

  if (isStanding()) {
    await connectStanding(pw, params);
  } else {
    browser = await pw.chromium.launch(launchChromiumOptions());
    context = await browser.newContext({ viewport: DEFAULT_VIEWPORT, colorScheme: DEFAULT_COLOR_SCHEME });
    await context.addInitScript(installPageFillGuard, fillGuardSymbolKey);
  }
  const watched = context;
  // A browser that ended takes this process along, so that the host learns of it.
  watched.on("close", () => {
    if (context === watched) void shutdownAndExit(0);
  });
  if (!isStanding()) watched.on("page", (page) => adoptTab(page, 0));
  return { ready: true, mode };
}

/** Ends an isolated browser. In the standing one it closes agents' tabs and lets go of the rest. */
async function closeBrowserResources() {
  for (const st of tabState.values()) {
    if (st?.cdpSession) {
      await st.cdpSession.detach?.().catch(() => {});
      st.cdpSession = null;
    }
  }
  const agentPages = [...tabs.values()];
  tabs.clear();
  tabState.clear();
  activeTabByScope.clear();
  const [c, b] = [context, browser];
  context = null;
  browser = null;
  if (isStanding()) {
    for (const scope of agentTargets.values()) closedScopes.add(scope);
    await closeTabs(agentPages, { keepSpare: false });
    await closeStrays({ keepSpare: false });
  } else {
    await c?.close().catch(() => {});
  }
  await b?.close().catch(() => {});
}

async function shutdownAndExit(code) {
  if (shuttingDown) return;
  shuttingDown = true;
  await closeBrowserResources();
  process.exit(code);
}

// =============================================================================
// 5. Public ARIA Snapshot Indexing, Control Metadata & Observation Builder
// =============================================================================

function ariaNodeHasContent(node) {
  if (!node || typeof node !== "object") return false;
  if (INTERACTIVE_ARIA_ROLES.has(node.role)) return true;
  if (node.name && String(node.name).trim()) return true;
  if (!EDITABLE_ARIA_ROLES.has(node.role) && !LIVE_ARIA_ROLES.has(node.role) && typeof node.text === "string" && node.text.trim()) {
    return true;
  }
  if (Array.isArray(node.children)) {
    for (const ch of node.children) {
      if (typeof ch === "string" && ch.trim()) return true;
      if (typeof ch === "object" && ariaNodeHasContent(ch)) return true;
    }
  }
  return false;
}

function isRepeatedGenericItem(node, parent) {
  if (!node || node.role !== "generic" || !parent || !Array.isArray(parent.children)) return false;
  return parent.children.some((sib) => sib && sib !== node && typeof sib === "object" && sib.role === "generic" && ariaNodeHasContent(sib));
}

function collectControlDescendantSig(node) {
  if (!node || typeof node !== "object" || EDITABLE_ARIA_ROLES.has(node.role)) {
    return { digest: sha256(""), fallbackLabel: "" };
  }
  const parts = [];
  const labelPieces = [];
  const walk = (n) => {
    if (!n) return;
    if (typeof n === "string") {
      const t = n.replace(/\s+/g, " ").trim();
      if (t) {
        parts.push(`t:${t}`);
        if (labelPieces.length < 4) labelPieces.push(t);
      }
      return;
    }
    if (typeof n !== "object" || EDITABLE_ARIA_ROLES.has(n.role) || LIVE_ARIA_ROLES.has(n.role)) return;
    parts.push(`r:${n.role || ""}|n:${n.name || ""}|u:${n.url || ""}`);
    if (typeof n.text === "string") {
      const nt = n.text.replace(/\s+/g, " ").trim();
      if (nt) {
        parts.push(`t:${nt}`);
        if (labelPieces.length < 4) labelPieces.push(nt);
      }
    }
    if (n.name && labelPieces.length < 4) {
      const nm = String(n.name).replace(/\s+/g, " ").trim();
      if (nm) labelPieces.push(nm);
    }
    if (Array.isArray(n.children)) {
      for (const ch of n.children) walk(ch);
    }
  };
  if (Array.isArray(node.children)) {
    for (const ch of node.children) walk(ch);
  }
  return {
    digest: sha256(parts.join("\u001f")),
    fallbackLabel: labelPieces.join(" ").replace(/\s+/g, " ").trim(),
  };
}

/**
 * Extracts static and link context tokens for an enclosing `ariaSnapshotJSON` container, excluding
 * the target control (`excludeRef`), sibling action controls, live regions, and editable input
 * values so enclosing record changes (`"One"` -> `"Two"`, `"Jane"` -> `"Joe"`) change `contextDigest`.
 */
function extractAriaContainerContext(containerNode, excludeRef) {
  const sigTokens = [];
  const displayParts = [];
  const pushTextToken = (text) => {
    const t = String(text || "").replace(/\s+/g, " ").trim();
    if (!t) return;
    if (sigTokens.length > 0 && sigTokens[sigTokens.length - 1].startsWith("s:")) {
      sigTokens[sigTokens.length - 1] += " " + t;
    } else {
      sigTokens.push(`s:${t}`);
    }
    if (displayParts.length < 4) displayParts.push(t);
  };
  if (containerNode.name) {
    const clean = String(containerNode.name).replace(/\s+/g, " ").trim();
    if (clean) {
      sigTokens.push(`name:${clean}`);
      displayParts.push(clean);
    }
  }
  const walk = (node, depth) => {
    if (!node || depth > 10 || sigTokens.length >= 64) return;
    if (typeof node === "string") {
      pushTextToken(node);
      return;
    }
    if (typeof node !== "object" || (excludeRef && node.ref === excludeRef)) return;
    const r = node.role || "";
    if (EDITABLE_ARIA_ROLES.has(r) || LIVE_ARIA_ROLES.has(r) || ACTION_ARIA_ROLES.has(r)) return;
    if (depth > 0 && NESTED_BOUNDARY_ROLES.has(r)) return;
    if (r === "link") {
      const ln = String(node.name || "").replace(/\s+/g, " ").trim();
      const lu = String(node.url || "").trim();
      if (ln || lu) {
        sigTokens.push(`link:${ln}|${lu}`);
        if (ln && displayParts.length < 4) displayParts.push(ln);
      }
      return;
    }
    if (r === "img") {
      const alt = String(node.name || "").replace(/\s+/g, " ").trim();
      if (alt) sigTokens.push(`img:${alt}`);
      return;
    }
    if (r === "heading" && node.name) {
      const hn = String(node.name).replace(/\s+/g, " ").trim();
      if (hn) {
        sigTokens.push(`h:${hn}`);
        if (displayParts.length < 4) displayParts.push(hn);
      }
      return;
    }
    if (node.name && r !== "cell" && r !== "gridcell" && r !== "rowheader" && r !== "columnheader") {
      const nn = String(node.name).replace(/\s+/g, " ").trim();
      if (nn) {
        sigTokens.push(`n:${r}:${nn}`);
        if (displayParts.length < 4) displayParts.push(nn);
      }
    }
    if (typeof node.text === "string" && node.text.trim()) pushTextToken(node.text);
    if (Array.isArray(node.children)) {
      for (const ch of node.children) walk(ch, depth + 1);
    }
  };
  if (Array.isArray(containerNode.children)) {
    for (const ch of containerNode.children) walk(ch, 0);
  }
  return {
    hasContext: sigTokens.length > 0,
    contextDigest: sha256(sigTokens.join("\u001f")),
    displayLabel: displayParts.join(" ").replace(/\s+/g, " ").trim().slice(0, 64),
  };
}

function buildAncestorRecords(ancestors, targetRef) {
  const records = [];
  let hasNamedOrRepeatedItem = false;

  for (let i = ancestors.length - 1; i >= 0 && records.length < 4; i -= 1) {
    const { node, parent } = ancestors[i];
    if (!node || typeof node !== "object") continue;
    const r = node.role || "";
    if (SEMANTIC_CONTAINER_ROLES.has(r)) {
      const ctx = extractAriaContainerContext(node, targetRef);
      records.push({
        ref: node.ref || null,
        role: r,
        kind: r === "listitem" ? "item" : r === "radiogroup" ? "group" : r === "alertdialog" ? "dialog" : r,
        nameDigest: sha256(node.name || ""),
        contextDigest: ctx.contextDigest,
        displayLabel: ctx.displayLabel,
        displayable: true,
      });
      hasNamedOrRepeatedItem = true;
    } else if (isRepeatedGenericItem(node, parent)) {
      const ctx = extractAriaContainerContext(node, targetRef);
      records.push({
        ref: node.ref || null,
        role: "generic",
        kind: "item",
        nameDigest: sha256(node.name || ""),
        contextDigest: ctx.contextDigest,
        displayLabel: ctx.displayLabel,
        displayable: Boolean(ctx.displayLabel),
      });
      hasNamedOrRepeatedItem = true;
    }
  }

  if (!hasNamedOrRepeatedItem) {
    for (let i = ancestors.length - 1; i >= 0; i -= 1) {
      const { node } = ancestors[i];
      if (!node || node.role !== "generic") continue;
      const ctx = extractAriaContainerContext(node, targetRef);
      if (ctx.hasContext) {
        records.push({
          ref: node.ref || null,
          role: "generic",
          kind: "record",
          nameDigest: sha256(node.name || ""),
          contextDigest: ctx.contextDigest,
          displayLabel: ctx.displayLabel,
          displayable: false,
        });
        break;
      }
    }
  }
  return records;
}

function indexAriaTree(rawTree, viewport = null) {
  const roots = Array.isArray(rawTree) ? rawTree : rawTree && typeof rawTree === "object" ? [rawTree] : [];
  const byRef = new Map();
  const duplicateRefs = new Set();
  const ordered = [];
  const activeNodes = [];

  // `boxes` are relative to their own frame, so everything inside an iframe counts as in view
  // exactly when the outermost iframe is.
  const visit = (node, parent, ancestors, frameInView) => {
    if (!node || typeof node !== "object") return;
    const role = String(node.role || "");
    const inView = frameInView ?? isBoxInView(node.box, viewport);
    const ref = typeof node.ref === "string" && node.ref ? node.ref : null;
    if (ref && INTERACTIVE_ARIA_ROLES.has(role)) {
      if (byRef.has(ref)) duplicateRefs.add(ref);
      const descSig = collectControlDescendantSig(node);
      const record = {
        pwRef: ref,
        role,
        name: String(node.name || ""),
        fallbackLabel: descSig.fallbackLabel,
        nameDigest: sha256(node.name || ""),
        childNameDigest: descSig.digest,
        url: String(node.url || ""),
        urlDigest: sha256(node.url || ""),
        disabled: Boolean(node.disabled),
        active: Boolean(node.active),
        inView,
        // `node.text` carries input values in Playwright ARIA snapshots: NEVER used in authenticated mode!
        text: typeof node.text === "string" ? node.text : "",
        ancestors: buildAncestorRecords(ancestors, ref),
      };
      byRef.set(ref, record);
      ordered.push(record);
      if (record.active) activeNodes.push(record);
    }
    if (Array.isArray(node.children)) {
      const nextAncestors = [...ancestors, { node, parent }];
      for (const ch of node.children) {
        if (ch && typeof ch === "object") visit(ch, node, nextAncestors, role === "iframe" ? inView : frameInView);
      }
    }
  };

  for (const r of roots) visit(r, null, [], null);
  return { byRef, duplicateRefs, ordered, activeNodes };
}

function isBoxInView(box, viewport) {
  return Boolean(
    box && viewport && box.x < viewport.width && box.y < viewport.height && box.x + box.width > 0 && box.y + box.height > 0,
  );
}

/** Picks the controls to list, in document order. Those in view win when there are too many. */
function selectObservedControls(ordered) {
  if (ordered.length <= MAX_OBSERVATION_CONTROLS) return ordered;
  const byPriority = [...ordered.filter((n) => n.inView), ...ordered.filter((n) => !n.inView)];
  const chosen = new Set(byPriority.slice(0, MAX_OBSERVATION_CONTROLS));
  return ordered.filter((n) => chosen.has(n));
}

/**
 * Self-contained Playwright page callback (`loc.evaluate(readMinimalControlMeta, arg)`).
 * Reads ONLY HTML facts omitted by `ariaSnapshotJSON({ mode: "ai" })` in a single atomic DOM turn
 * (zero outer-scope references so Playwright function serialization stays completely self-contained).
 */
function readMinimalControlMeta(el, arg) {
  if (!el || el.nodeType !== 1 || !el.isConnected) return { connected: false };
  if (arg?.frameContentPoint) {
    // `el` is an iframe whose cross-origin child asks where one of its points lands.
    return { connected: true, projected: projectThroughFrames(el, arg.frameContentPoint, arg.expectedTopPoint || null) };
  }

  const EDITABLE_TAGS = new Set(["input", "textarea", "select"]);
  const EDITABLE_ROLES = new Set(["textbox", "searchbox", "combobox", "spinbutton"]);
  const NON_FILLABLE_INPUT_TYPES = new Set(["button", "submit", "reset", "checkbox", "radio", "file", "image", "hidden"]);
  const KNOWN_INPUT_TYPES = new Set([
    "button", "checkbox", "color", "date", "datetime-local", "email", "file", "hidden", "image",
    "month", "number", "password", "radio", "range", "reset", "search", "submit", "tel", "text",
    "time", "url", "week",
  ]);
  const MAXLEN_INPUT_TYPES = new Set(["text", "search", "url", "tel", "email", "password"]);
  const PROBE_INPUT_TYPES = new Set(["number", "range", "date", "month", "week", "time", "datetime-local", "color"]);
  const BLOCK_TAGS = new Set([
    "div", "p", "li", "tr", "td", "th", "section", "article", "header", "footer", "nav", "aside", "main",
    "h1", "h2", "h3", "h4", "h5", "h6", "dt", "dd", "blockquote", "pre", "figcaption",
  ]);

  const doc = el.ownerDocument || document;
  const win = doc.defaultView || (typeof window !== "undefined" ? window : null);
  const tag = (el.tagName || "").toLowerCase();
  const rawType = norm(attr(el, "type") || "").toLowerCase();
  const inputType = tag === "input" ? (KNOWN_INPUT_TYPES.has(rawType) ? rawType : "text") : "";
  const explicitRole = norm(attr(el, "role") || "").toLowerCase();

  const { sensitive, authLabelCandidate, name } = readLabelAndSensitivity();
  const { readOnly, disabled, editable, maxLength, inert, targetMetaRaw } = readControlState();
  const { formSigRaw, formDestSigRaw, formLabel } = readFormSignatures();
  const { hasDomActive, isFocused } = readDeepFocus();
  const { occluded, hitPoint, topPoint, originBoundary } = arg?.checkOcclusion
    ? readOcclusionState()
    : { occluded: false, hitPoint: null, topPoint: null, originBoundary: null };
  const probeFillAccepted =
    typeof arg?.probeFillValue === "string" && tag === "input" && PROBE_INPUT_TYPES.has(inputType)
      ? probeConstrainedFillValue(arg.probeFillValue)
      : true;

  return {
    connected: true,
    tag,
    rawType,
    inputType,
    explicitRole,
    sensitive,
    disabled,
    readOnly,
    editable,
    maxLength,
    probeFillAccepted,
    inert,
    hasClosedShadow: false,
    hasDomActive,
    isFocused,
    occluded,
    hitPoint,
    topPoint,
    originBoundary,
    // Sent back to Node for immediate SHA-256 hashing; never emitted to callers.
    targetMetaRaw,
    formSigRaw,
    formDestSigRaw,
    // Unclipped candidate for `sanitizeAuthenticatedControlLabel` in Node (never emitted unredacted).
    authLabelCandidate: arg?.authMode && !sensitive ? authLabelCandidate : "",
    formLabel,
  };

  // --- Local self-contained helpers inside `readMinimalControlMeta` ---

  function norm(s) {
    return String(s ?? "").replace(/\s+/g, " ").trim();
  }
  function attr(n, k) {
    return n && typeof n.getAttribute === "function" ? n.getAttribute(k) : null;
  }
  function hasA(n, k) {
    return n && typeof n.hasAttribute === "function" ? n.hasAttribute(k) : attr(n, k) !== null;
  }
  function nextAncestor(n) {
    return n.parentElement || (n.parentNode?.host?.nodeType === 1 ? n.parentNode.host : null);
  }
  function isCe(n) {
    if (!n || n.nodeType !== 1) return false;
    if (n.isContentEditable === true) return true;
    const ce = attr(n, "contenteditable");
    return ce !== null && String(ce).trim().toLowerCase() !== "false";
  }
  function isEditableNode(n) {
    if (!n || n.nodeType !== 1) return false;
    const t = (n.tagName || "").toLowerCase();
    if (EDITABLE_TAGS.has(t) || isCe(n)) return true;
    const r = norm(attr(n, "role") || "").toLowerCase();
    return Boolean(r && r.split(" ").some((tok) => EDITABLE_ROLES.has(tok)));
  }
  function insideEditable(n) {
    let cur = n && n.nodeType === 1 ? n : n?.parentElement || null;
    for (let d = 0; cur && d < 48; d += 1) {
      if (isEditableNode(cur)) return true;
      cur = nextAncestor(cur);
    }
    return false;
  }
  function safeText(n) {
    if (!n) return "";
    if (n.nodeType === 3) return n.nodeValue || "";
    if (n.nodeType !== 1 || isEditableNode(n)) return "";
    if (n.hidden === true || hasA(n, "hidden") || String(attr(n, "aria-hidden") || "").trim().toLowerCase() === "true") {
      return "";
    }
    const cs = win && typeof win.getComputedStyle === "function" ? win.getComputedStyle(n) : null;
    if (cs && cs.display === "none") return "";
    const visHidden = Boolean(cs && (cs.visibility === "hidden" || cs.visibility === "collapse"));
    const t = (n.tagName || "").toLowerCase();
    if (t === "option" || t === "script" || t === "style" || t === "template" || t === "noscript") return "";
    if (t === "img" || t === "area") return visHidden ? "" : norm(attr(n, "alt") || attr(n, "aria-label") || attr(n, "title") || "");
    if (t === "svg") {
      if (visHidden) return "";
      const al = norm(attr(n, "aria-label") || "");
      if (al) return al;
      const titleEl = typeof n.querySelector === "function" ? n.querySelector("title") : null;
      return titleEl ? norm(titleEl.textContent || "") : "";
    }
    if (t === "br" || t === "hr") return visHidden ? "" : " ";
    if (n.childNodes && n.childNodes.length > 0) {
      let out = "";
      for (const ch of n.childNodes) {
        if (ch.nodeType === 3 && visHidden) continue;
        const chTag = ch.nodeType === 1 ? (ch.tagName || "").toLowerCase() : "";
        const piece = safeText(ch);
        if (!piece) continue;
        if (BLOCK_TAGS.has(chTag) && out && !out.endsWith(" ") && !piece.startsWith(" ")) out += " ";
        out += piece;
        if (BLOCK_TAGS.has(chTag) && !out.endsWith(" ")) out += " ";
      }
      // Never fall back to ancestor `innerText`/`textContent` (prevents leaking hidden/editable children).
      return out;
    }
    if (visHidden) return "";
    if (n.children && n.children.length > 0) return norm(attr(n, "aria-label") || "");
    return norm(attr(n, "aria-label") || n.innerText || n.textContent || "");
  }
  function resolveHref(raw, fallbackToBase = false) {
    const s = norm(raw || "");
    if (!s && !fallbackToBase) return "";
    try {
      const base = doc?.baseURI || win?.location?.href || "http://cf4.local/";
      return new URL(s, base).href;
    } catch {
      return s;
    }
  }
  // HTML Living Standard §4.10.21.3: omitted/empty `action`/`formaction` resolves to the current
  // document URL (ignoring `<base href>`), while non-empty values resolve against `doc.baseURI`.
  function resolveFormAction(rawAttr) {
    const s = norm(rawAttr || "");
    return s ? resolveHref(s, true) : String(win?.location?.href || doc?.URL || doc?.baseURI || "");
  }
  function formOwnerOf(node) {
    if (!node) return null;
    if ("form" in node && node.form !== undefined) return node.form;
    return typeof node.closest === "function" ? node.closest("form") : null;
  }
  function liveObjId(node) {
    if (!node || !arg?.objIdKey) return "0";
    const sym = Symbol.for(arg.objIdKey);
    let store = globalThis[sym];
    if (!store) {
      store = { map: new WeakMap(), next: 1 };
      try {
        Object.defineProperty(globalThis, sym, { value: store, enumerable: false, configurable: true, writable: false });
      } catch {
        return "0";
      }
    }
    let oid = store.map.get(node);
    if (!oid) {
      oid = store.next;
      store.next += 1;
      store.map.set(node, oid);
    }
    return String(oid);
  }

  function readLabelAndSensitivity() {
    const sensitiveRe = new RegExp(arg.sensitiveReSource, "i");
    const name = norm(attr(el, "name") || "");
    const id = norm(el.id || attr(el, "id") || "");
    const ariaLabel = norm(attr(el, "aria-label") || "");
    const title = norm(attr(el, "title") || "");
    const placeholder = norm(attr(el, "placeholder") || "");
    const autocomplete = norm(attr(el, "autocomplete") || "");

    const elTreeRoot = typeof el.getRootNode === "function" ? el.getRootNode() : doc;
    const labelParts = [];
    const pushLabelNode = (node) => {
      if (node && !insideEditable(node)) {
        const t = norm(safeText(node));
        if (t) labelParts.push(t);
      }
    };
    const labelledBy = norm(attr(el, "aria-labelledby") || "");
    if (labelledBy && elTreeRoot && typeof elTreeRoot.getElementById === "function") {
      for (const refId of labelledBy.split(" ")) {
        if (refId) pushLabelNode(elTreeRoot.getElementById(refId));
      }
    }
    if (labelParts.length === 0 && el.labels && el.labels.length > 0) {
      for (const lbl of el.labels) pushLabelNode(lbl);
    }
    if (labelParts.length === 0 && id && elTreeRoot && typeof elTreeRoot.querySelector === "function") {
      try {
        const esc = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(id) : id;
        pushLabelNode(elTreeRoot.querySelector(`label[for="${esc}"]`));
      } catch {}
    }
    if (labelParts.length === 0 && typeof el.closest === "function") {
      pushLabelNode(el.closest("label"));
    }
    const structuralLabel = norm(labelParts.join(" "));

    const isButtonInput =
      tag === "input" && (inputType === "submit" || inputType === "button" || inputType === "reset" || inputType === "image");
    const isActionControl =
      tag === "button" || tag === "a" || tag === "summary" || (!EDITABLE_TAGS.has(tag) && !isCe(el) && !EDITABLE_ROLES.has(explicitRole));
    let authLabelCandidate = "";
    if (isActionControl) {
      authLabelCandidate = ariaLabel || structuralLabel || norm(safeText(el)) || title || "";
    } else if (isButtonInput) {
      const inputCaption = norm((inputType === "image" ? attr(el, "alt") : attr(el, "value")) || "");
      authLabelCandidate = ariaLabel || structuralLabel || inputCaption || title || name || "";
    } else {
      // Editable fields: NEVER read `el.value`, `el.innerText`, or `el.textContent`.
      authLabelCandidate = ariaLabel || structuralLabel || placeholder || name || "";
    }

    const sensitive =
      inputType === "password" ||
      inputType === "hidden" ||
      [name, id, ariaLabel, title, placeholder, autocomplete, structuralLabel, authLabelCandidate].some((s) =>
        sensitiveRe.test(s),
      );
    return { sensitive, authLabelCandidate, name };
  }

  function readControlState() {
    const readOnly = Boolean(
      el.readOnly === true || hasA(el, "readonly") || String(attr(el, "aria-readonly") || "").trim().toLowerCase() === "true",
    );
    const disabled = Boolean(
      el.disabled === true || hasA(el, "disabled") || String(attr(el, "aria-disabled") || "").trim().toLowerCase() === "true",
    );
    const editable = tag === "textarea" || (tag === "input" && !NON_FILLABLE_INPUT_TYPES.has(inputType)) || isCe(el);
    let maxLength = -1;
    if (tag === "textarea" || (tag === "input" && MAXLEN_INPUT_TYPES.has(inputType))) {
      if (typeof el.maxLength === "number" && el.maxLength >= 0) {
        maxLength = el.maxLength;
      } else {
        const rawMl = attr(el, "maxlength");
        if (rawMl !== null && /^\d+$/.test(String(rawMl).trim())) {
          maxLength = Number.parseInt(String(rawMl).trim(), 10);
        }
      }
    }
    let inert = false;
    for (let c = el, d = 0; c && d < 48; d += 1) {
      if (c.inert === true || hasA(c, "inert")) {
        inert = true;
        break;
      }
      c = nextAncestor(c);
    }
    // Non-editable target metadata (NEVER reads editable `.value`).
    const nonEditableValue = !editable ? (attr(el, "value") ?? "") : "";
    const resolvedLinkHref = tag === "a" && hasA(el, "href") ? resolveHref(attr(el, "href") || "", true) : "";
    const targetMetaRaw = [
      `name:${name}`,
      `val:${nonEditableValue}`,
      `href:${resolvedLinkHref}`,
      `tgt:${norm(attr(el, "target") || "")}`,
      `ftgt:${norm(attr(el, "formtarget") || "")}`,
      `fenc:${norm(attr(el, "formenctype") || "").toLowerCase()}`,
      `fnv:${hasA(el, "formnovalidate") ? "1" : "0"}`,
    ].join("\u001f");
    return { readOnly, disabled, editable, maxLength, inert, targetMetaRaw };
  }

  function readFormSignatures() {
    const owningForm = formOwnerOf(el);
    const formParts = [];
    const formDestParts = [];
    if (
      owningForm ||
      hasA(el, "formaction") ||
      hasA(el, "formmethod") ||
      hasA(el, "formtarget") ||
      hasA(el, "formenctype") ||
      hasA(el, "formnovalidate")
    ) {
      const resolvedFormAction = hasA(el, "formaction")
        ? resolveFormAction(attr(el, "formaction"))
        : owningForm
          ? resolveFormAction(attr(owningForm, "action"))
          : "";
      const baseFormParts = [
        `f:${owningForm ? "1" : "0"}`,
        `fobj:${owningForm ? liveObjId(owningForm) : "0"}`,
        `fid:${owningForm ? norm(owningForm.id || attr(owningForm, "id") || "") : ""}`,
        `fname:${owningForm ? norm(attr(owningForm, "name") || "") : ""}`,
        `fa:${resolvedFormAction}`,
        `fm:${norm(attr(el, "formmethod") || (owningForm ? attr(owningForm, "method") : "") || "get").toLowerCase()}`,
        `ft:${norm(attr(el, "formtarget") || (owningForm ? attr(owningForm, "target") : "") || "")}`,
        `fe:${norm(attr(el, "formenctype") || (owningForm ? attr(owningForm, "enctype") : "") || "").toLowerCase()}`,
        `fnv:${hasA(el, "formnovalidate") || (owningForm && hasA(owningForm, "novalidate")) ? "1" : "0"}`,
      ];
      formParts.push(...baseFormParts);
      formDestParts.push(...baseFormParts);
      if (owningForm) {
        const submitter = findImplicitFormSubmitter(owningForm);
        if (submitter) {
          const st = (submitter.tagName || "").toLowerCase();
          const stype = norm(attr(submitter, "type") || "").toLowerCase();
          const sLabel =
            st === "input"
              ? norm(attr(submitter, "aria-label") || (stype === "image" ? attr(submitter, "alt") : attr(submitter, "value")) || attr(submitter, "title") || "")
              : norm(attr(submitter, "aria-label") || safeText(submitter) || attr(submitter, "title") || "");
          const sAction = hasA(submitter, "formaction")
            ? resolveFormAction(attr(submitter, "formaction"))
            : resolveFormAction(attr(owningForm, "action"));
          const sMethod = norm(attr(submitter, "formmethod") || attr(owningForm, "method") || "get").toLowerCase();
          const sTarget = norm(attr(submitter, "formtarget") || attr(owningForm, "target") || "");
          const sEnctype = norm(attr(submitter, "formenctype") || attr(owningForm, "enctype") || "").toLowerCase();
          const sNoVal = hasA(submitter, "formnovalidate") || hasA(owningForm, "novalidate") ? "1" : "0";
          const sPrefix = `sub:${liveObjId(submitter)}|${st}|${stype}|${norm(attr(submitter, "role") || "").toLowerCase()}|${norm(submitter.id || "")}|${norm(attr(submitter, "name") || "")}|${attr(submitter, "value") ?? ""}|${attr(submitter, "alt") ?? ""}`;
          const sSuffix = `${sLabel}|${sAction}|${sMethod}|${sTarget}|${sEnctype}|${sNoVal}`;
          formParts.push(`${sPrefix}|${submitter.disabled ? "1" : "0"}|${sSuffix}`);
          formDestParts.push(`${sPrefix}|*|${sSuffix}`);
        } else {
          formParts.push("sub:none");
          formDestParts.push("sub:none");
        }
      }
    }
    return {
      formSigRaw: formParts.join("\u001f"),
      formDestSigRaw: formDestParts.join("\u001f"),
      formLabel: owningForm ? norm(attr(owningForm, "aria-label") || attr(owningForm, "name") || "") : "",
    };
  }

  function findImplicitFormSubmitter(owningForm) {
    const formTreeRoot = typeof owningForm.getRootNode === "function" ? owningForm.getRootNode() : doc;
    let candidates = [];
    if (owningForm.id && formTreeRoot && typeof formTreeRoot.querySelectorAll === "function") {
      candidates = Array.from(formTreeRoot.querySelectorAll("button, input"));
    } else if (typeof owningForm.querySelectorAll === "function") {
      candidates = Array.from(owningForm.querySelectorAll("button, input"));
    } else if (owningForm.elements) {
      candidates = Array.from(owningForm.elements);
    }
    for (const candidate of candidates) {
      if (!candidate || candidate.nodeType !== 1 || formOwnerOf(candidate) !== owningForm) continue;
      const ct = (candidate.tagName || "").toLowerCase();
      const ctype = norm(attr(candidate, "type") || "").toLowerCase();
      if ((ct === "button" && ctype !== "button" && ctype !== "reset") || (ct === "input" && (ctype === "submit" || ctype === "image"))) {
        return candidate;
      }
    }
    return null;
  }

  function readDeepFocus() {
    if (!doc || !("activeElement" in doc) || doc.activeElement === undefined) {
      return { hasDomActive: false, isFocused: false };
    }
    let deepAe = doc.activeElement;
    for (let d = 0; deepAe && deepAe.shadowRoot && deepAe.shadowRoot.activeElement && d < 8; d += 1) {
      deepAe = deepAe.shadowRoot.activeElement;
    }
    return { hasDomActive: true, isFocused: Boolean(deepAe === el) };
  }

  function hitInDoc(targetDoc, x, y) {
    let h = targetDoc.elementFromPoint(x, y);
    for (let sd = 0; h && h.shadowRoot && typeof h.shadowRoot.elementFromPoint === "function" && sd < 8; sd += 1) {
      const inner = h.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === h) break;
      h = inner;
    }
    return h;
  }
  function matchesExpectedTop(px, py, maxW, maxH, expectedTop, hitCheck) {
    if (!expectedTop) return true;
    const topX = expectedTop.x;
    const topY = expectedTop.y;
    return (
      typeof topX === "number" &&
      typeof topY === "number" &&
      Math.abs(px - topX) <= 1 &&
      Math.abs(py - topY) <= 1 &&
      topX >= 0 &&
      topX <= maxW &&
      topY >= 0 &&
      topY <= maxH &&
      hitCheck(topX, topY)
    );
  }
  function hasUnsupportedTransform(pWin, frameEl) {
    if (!pWin || typeof pWin.getComputedStyle !== "function") return false;
    const matrix2d = /^matrix\(\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,/;
    for (let anc = frameEl, ad = 0; anc && anc.nodeType === 1 && ad < 48; ad += 1) {
      const acs = pWin.getComputedStyle(anc);
      if (acs) {
        if (acs.zoom && acs.zoom !== "normal" && acs.zoom !== "1") {
          const z = parseFloat(acs.zoom);
          if (!Number.isFinite(z) || Math.abs(z - 1) > 1e-4) return true;
        }
        if (acs.rotate && acs.rotate !== "none" && !/^[+-]?0(?:\.0+)?(?:deg|rad|grad|turn)?$/i.test(acs.rotate.trim())) {
          return true;
        }
        if (acs.scale && acs.scale !== "none") {
          const parts = acs.scale.trim().split(/\s+/).map(Number);
          if (parts.length === 0 || parts.some((n) => !Number.isFinite(n) || !(n > 0))) return true;
        }
        if (acs.transform && acs.transform !== "none") {
          const m = matrix2d.exec(acs.transform);
          if (!m) return true;
          const [a, b, c, d] = [Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4])];
          if (!(a > 0) || !(d > 0) || Math.abs(b) > 1e-4 || Math.abs(c) > 1e-4) return true;
        }
      }
      anc = nextAncestor(anc);
    }
    return false;
  }
  /** The `<iframe>` holding `childWin`, or null when its parent is another origin. */
  function readableFrameElement(childWin) {
    try {
      return childWin.frameElement || null;
    } catch {
      return null;
    }
  }
  /**
   * Carries a point inside `startFrameEl`'s content up through every ancestor frame this document
   * may read, checking at each one that the frame itself is what the point hits. `atTop` is false
   * when a cross-origin parent stops it, and Node resumes there (`projectAcrossOrigins`). Null means
   * covered, off screen, zoomed, or a transform that is not axis-aligned.
   */
  function projectThroughFrames(startFrameEl, point, expectedTop) {
    let frameEl = startFrameEl;
    let { x, y } = point;
    for (let levels = 1; levels <= 8; levels += 1) {
      const parentDoc = frameEl.ownerDocument;
      if (!parentDoc || typeof parentDoc.elementFromPoint !== "function") return null;
      const pWin = parentDoc.defaultView || null;
      if (hasUnsupportedTransform(pWin, frameEl)) return null;
      const fRect = frameEl.getBoundingClientRect();
      const fCs = pWin && typeof pWin.getComputedStyle === "function" ? pWin.getComputedStyle(frameEl) : null;
      const numCss = (prop) => (fCs ? parseFloat(fCs[prop]) || 0 : 0);
      const { offsetWidth, offsetHeight } = frameEl;
      if (!(offsetWidth > 0) || !(offsetHeight > 0) || !(fRect.width > 0) || !(fRect.height > 0)) return null;
      x = fRect.left + (numCss("borderLeftWidth") + numCss("paddingLeft") + x) * (fRect.width / offsetWidth);
      y = fRect.top + (numCss("borderTopWidth") + numCss("paddingTop") + y) * (fRect.height / offsetHeight);
      const pvw = pWin && pWin.innerWidth ? pWin.innerWidth : fRect.right;
      const pvh = pWin && pWin.innerHeight ? pWin.innerHeight : fRect.bottom;
      if (x < 0 || x > pvw || y < 0 || y > pvh || hitInDoc(parentDoc, x, y) !== frameEl) return null;
      if (!pWin || !pWin.parent || pWin.parent === pWin) {
        const reached = matchesExpectedTop(x, y, pvw, pvh, expectedTop, (tx, ty) => hitInDoc(parentDoc, tx, ty) === frameEl);
        return reached ? { x, y, levels, atTop: true } : null;
      }
      const next = readableFrameElement(pWin);
      if (!next) return { x, y, levels, atTop: false };
      frameEl = next;
    }
    return null;
  }

  function readOcclusionState() {
    const rect = typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect() : null;
    if (!rect || rect.width <= 0 || rect.height <= 0) {
      return { occluded: true, hitPoint: null, topPoint: null };
    }
    if (typeof doc.elementFromPoint !== "function") {
      return { occluded: false, hitPoint: null, topPoint: null };
    }
    const vw = win && win.innerWidth ? win.innerWidth : rect.right;
    const vh = win && win.innerHeight ? win.innerHeight : rect.bottom;
    const bLeft = Math.max(rect.left, 0);
    const bRight = Math.min(rect.right, vw);
    const bTop = Math.max(rect.top, 0);
    const bBottom = Math.min(rect.bottom, vh);
    if (bRight <= bLeft || bBottom <= bTop) {
      return { occluded: true, hitPoint: null, topPoint: null };
    }

    const hitsTargetEl = (targetDoc, x, y) => {
      for (let cur = hitInDoc(targetDoc, x, y), d = 0; cur && d < 48; d += 1) {
        if (cur === el) return true;
        cur = nextAncestor(cur);
      }
      return false;
    };
    const verifyPoint = (cx, cy, expectedTop) => {
      if (cx < bLeft || cx > bRight || cy < bTop || cy > bBottom || !hitsTargetEl(doc, cx, cy)) return null;
      const hitPoint = { cx, cy };
      if (!win || !win.parent || win.parent === win) {
        if (!matchesExpectedTop(cx, cy, vw, vh, expectedTop, (tx, ty) => hitsTargetEl(doc, tx, ty))) return null;
        return { hitPoint, topPoint: { x: cx, y: cy }, originBoundary: null };
      }
      const frameEl = readableFrameElement(win);
      if (!frameEl) return { hitPoint, topPoint: null, originBoundary: { x: cx, y: cy, levels: 0 } };
      const projected = projectThroughFrames(frameEl, { x: cx, y: cy }, expectedTop);
      if (!projected) return null;
      return projected.atTop
        ? { hitPoint, topPoint: { x: projected.x, y: projected.y }, originBoundary: null }
        : { hitPoint, topPoint: null, originBoundary: projected };
    };

    const expectedPt = arg?.expectedHitPoint;
    if (expectedPt && typeof expectedPt.cx === "number" && typeof expectedPt.cy === "number") {
      const verified = verifyPoint(expectedPt.cx, expectedPt.cy, arg?.expectedTopPoint || null);
      return verified
        ? { occluded: false, ...verified }
        : { occluded: true, hitPoint: { cx: expectedPt.cx, cy: expectedPt.cy }, topPoint: null };
    }

    // Discovery: evaluate individual `getClientRects()` first (multi-line inline links), then bounding rect.
    const candidates = [];
    const pushRectCenter = (r) => {
      if (!r || !(r.width > 0) || !(r.height > 0)) return;
      const [cl, cr, ct, cb] = [Math.max(r.left, 0), Math.min(r.right, vw), Math.max(r.top, 0), Math.min(r.bottom, vh)];
      if (cr <= cl || cb <= ct) return;
      const cx = (cl + cr) / 2;
      const cy = (ct + cb) / 2;
      if (!candidates.some((p) => Math.abs(p.cx - cx) < 0.25 && Math.abs(p.cy - cy) < 0.25)) {
        candidates.push({ cx, cy });
      }
    };
    if (typeof el.getClientRects === "function") {
      const rects = el.getClientRects();
      for (let i = 0; rects && i < rects.length && candidates.length < 16; i += 1) pushRectCenter(rects[i]);
    }
    pushRectCenter(rect);
    for (const cand of candidates) {
      const verified = verifyPoint(cand.cx, cand.cy, null);
      if (verified) return { occluded: false, ...verified };
    }
    return {
      occluded: true,
      hitPoint: candidates[0] || { cx: (bLeft + bRight) / 2, cy: (bTop + bBottom) / 2 },
      topPoint: null,
    };
  }

  // Off-DOM detached `<input>` representability probe (`m-5903`, `m-5920`): zero events, zero live
  // DOM mutations, zero value echo. Copies `min`/`max`/`step` plus HTML5 §4.10.5.1.13 `value`
  // content attribute for `<input type="range">` step base when `min` is omitted.
  function probeConstrainedFillValue(rawVal) {
    const normTime = (t) => {
      const m = /^(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?$/.exec(String(t || ""));
      if (!m) return String(t || "");
      const frac = (m[4] || "").replace(/0+$/, "");
      if (frac) return `${m[1]}:${m[2]}:${m[3] || "00"}.${frac}`;
      return (m[3] || "00") === "00" ? `${m[1]}:${m[2]}` : `${m[1]}:${m[2]}:${m[3]}`;
    };
    const matches = (actual, expected) => {
      if (inputType === "number") {
        return expected === "" ? actual === "" : actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
      }
      if (inputType === "range") return actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
      if (inputType === "color") return actual.toLowerCase() === expected.toLowerCase();
      if (inputType === "time") return expected === "" ? actual === "" : actual !== "" && normTime(actual) === normTime(expected);
      if (inputType === "datetime-local") {
        if (expected === "") return actual === "";
        const eIdx = expected.indexOf("T") >= 0 ? expected.indexOf("T") : expected.indexOf(" ");
        const aIdx = actual.indexOf("T") >= 0 ? actual.indexOf("T") : actual.indexOf(" ");
        return eIdx >= 0 && aIdx >= 0 && actual.slice(0, aIdx) === expected.slice(0, eIdx) && normTime(actual.slice(aIdx + 1)) === normTime(expected.slice(eIdx + 1));
      }
      return actual === expected;
    };

    if (doc && typeof doc.createElement === "function") {
      try {
        const probe = doc.createElement("input");
        probe.type = inputType;
        for (const k of ["min", "max", "step"]) {
          const v = attr(el, k);
          if (v !== null) probe.setAttribute(k, v);
        }
        if (inputType === "range") {
          const valA = attr(el, "value");
          if (valA !== null) probe.setAttribute("value", valA);
        }
        probe.value = rawVal;
        return matches(String(probe.value ?? ""), rawVal);
      } catch {
        return false;
      }
    }
    if (inputType === "range") {
      // Pure-JS HTML5 range fallback for headless mock DOMs without `doc.createElement`.
      const parsedMin = attr(el, "min") !== null ? parseFloat(attr(el, "min")) : Number.NaN;
      const parsedValAttr = attr(el, "value") !== null ? parseFloat(attr(el, "value")) : Number.NaN;
      const minN = Number.isFinite(parsedMin) ? parsedMin : 0;
      const stepBase = Number.isFinite(parsedMin) ? parsedMin : Number.isFinite(parsedValAttr) ? parsedValAttr : 0;
      const maxRaw = attr(el, "max");
      const maxN = Math.max(minN, maxRaw !== null && Number.isFinite(parseFloat(maxRaw)) ? parseFloat(maxRaw) : 100);
      const valN = Number(rawVal);
      if (!Number.isFinite(valN) || valN < minN || valN > maxN) return false;
      const stepRaw = attr(el, "step");
      if (String(stepRaw || "").trim().toLowerCase() !== "any") {
        const parsedStep = stepRaw !== null ? parseFloat(stepRaw) : 1;
        const stepN = Number.isFinite(parsedStep) && parsedStep > 0 ? parsedStep : 1;
        const steps = (valN - stepBase) / stepN;
        if (Math.abs(steps - Math.round(steps)) > 1e-9) return false;
      }
    }
    return true;
  }
}

/**
 * Finishes an occlusion check a page could not: a cross-origin parent hides its layout from the
 * child, so each such parent checks its own `<iframe>` through Playwright's frame handles.
 * Returns the point in top-level viewport coordinates, or null when a parent covers it.
 */
async function projectAcrossOrigins(loc, boundary, expectedTopPoint) {
  const target = await loc.elementHandle({ timeout: 1000 });
  let frame = await target.ownerFrame();
  await target.dispose();
  let point = boundary;
  for (let hop = 0; hop < 8; hop += 1) {
    for (let i = 0; frame && i < point.levels; i += 1) frame = frame.parentFrame();
    if (!frame) return null;
    const frameEl = await frame.frameElement();
    const answer = await frameEl.evaluate(readMinimalControlMeta, {
      frameContentPoint: { x: point.x, y: point.y },
      expectedTopPoint,
    });
    await frameEl.dispose();
    point = answer.projected;
    if (!point) return null;
    if (point.atTop) return { x: point.x, y: point.y };
  }
  return null;
}

async function fetchControlMeta(page, pwRef, options = {}) {
  try {
    const loc = page.getByRef(pwRef);
    const meta = await loc.evaluate(
      readMinimalControlMeta,
      {
        authMode: Boolean(options.authMode),
        objIdKey: liveObjIdSymbolKey,
        sensitiveReSource: AUTH_SENSITIVE_FIELD_RE.source,
        checkOcclusion: Boolean(options.checkOcclusion),
        expectedHitPoint: options.expectedHitPoint || null,
        expectedTopPoint: options.expectedTopPoint || null,
        probeFillValue: typeof options.probeFillValue === "string" ? options.probeFillValue : undefined,
      },
      { timeout: options.timeout ?? 1500 },
    );
    if (!meta || !meta.connected) return null;
    if (meta.originBoundary) {
      meta.topPoint = await projectAcrossOrigins(loc, meta.originBoundary, options.expectedTopPoint || null);
      meta.occluded = !meta.topPoint;
    }
    return {
      tag: meta.tag,
      rawType: meta.rawType,
      inputType: meta.inputType,
      explicitRole: meta.explicitRole,
      sensitive: Boolean(meta.sensitive),
      disabled: Boolean(meta.disabled),
      readOnly: Boolean(meta.readOnly),
      editable: Boolean(meta.editable),
      maxLength: typeof meta.maxLength === "number" ? meta.maxLength : -1,
      probeFillAccepted: meta.probeFillAccepted !== false,
      inert: Boolean(meta.inert),
      hasClosedShadow: Boolean(meta.hasClosedShadow),
      hasDomActive: Boolean(meta.hasDomActive),
      isFocused: Boolean(meta.isFocused),
      occluded: Boolean(meta.occluded),
      hitPoint: meta.hitPoint || null,
      topPoint: meta.topPoint || null,
      targetMetaDigest: sha256(meta.targetMetaRaw || ""),
      formDigest: sha256(meta.formSigRaw || ""),
      formDestDigest: sha256(meta.formDestSigRaw ?? meta.formSigRaw ?? ""),
      authLabelCandidate: meta.authLabelCandidate || "",
      formLabel: meta.formLabel || "",
    };
  } catch {
    return null;
  }
}

function cdpNodeHasClosedShadow(node) {
  if (!node || typeof node !== "object") return false;
  if (Array.isArray(node.shadowRoots)) {
    for (const sr of node.shadowRoots) {
      if ((sr && sr.shadowRootType === "closed") || cdpNodeHasClosedShadow(sr)) return true;
    }
  }
  if (Array.isArray(node.children)) {
    for (const ch of node.children) {
      if (cdpNodeHasClosedShadow(ch)) return true;
    }
  }
  return false;
}

async function ensureCdpSession(tabRef, page) {
  if (!context || typeof context.newCDPSession !== "function") return null;
  const st = tabState.get(tabRef);
  if (st?.cdpSession) return st.cdpSession;
  try {
    const cdp = await context.newCDPSession(page);
    if (st) st.cdpSession = cdp;
    return cdp;
  } catch {
    return null;
  }
}

/**
 * Prototype-free check for whether the focused element hosts a closed shadow root (catching both
 * JS `attachShadow({ mode: "closed" })` and declarative `<template shadowrootmode="closed">`) via
 * Playwright's public `context.newCDPSession`. Fails closed (`true`) if CDP inspection errors.
 */
function activeElementHasClosedShadow(tabRef, page) {
  const expression =
    "(() => { let d = document; let a = d.activeElement; for (let i = 0; i < 8 && a; i++) { if (a.shadowRoot && a.shadowRoot.activeElement) { a = a.shadowRoot.activeElement; continue; } if (a.tagName === 'IFRAME') { try { if (a.contentDocument && a.contentDocument.activeElement) { d = a.contentDocument; a = d.activeElement; continue; } } catch { break; } } break; } return a; })()";
  return checkOverCdp(tabRef, page, expression, async (cdp, objectId) => {
    const desc = await cdp.send("DOM.describeNode", { objectId, depth: 8, pierce: true });
    return cdpNodeHasClosedShadow(desc?.node);
  });
}

/** Whether a closed shadow root keeps from view what is under `point`, and may scroll there. */
function isClosedShadowAt(tabRef, page, point) {
  const expression = `(${readScrollOffsetsAt})(${JSON.stringify({ ...point, asElements: true })})`;
  return checkOverCdp(tabRef, page, expression, async (cdp, objectId) => {
    const listed = await cdp.send("Runtime.getProperties", { objectId, ownProperties: true });
    const elements = listed.result.filter(({ value }) => value?.subtype === "node");
    const described = await Promise.all(
      elements.map(({ value }) => cdp.send("DOM.describeNode", { objectId: value.objectId })),
    );
    return described.some(({ node }) => node.shadowRoots?.some((root) => root.shadowRootType === "closed"));
  });
}

/** Answers `check` on the object that `expression` gives in the page. True when it cannot be checked. */
async function checkOverCdp(tabRef, page, expression, check) {
  if (!context || typeof context.newCDPSession !== "function") return false;
  const cdp = await ensureCdpSession(tabRef, page);
  if (!cdp) return true;
  const objectGroup = "cf4_closed_shadow_chk";
  try {
    const evaluated = await cdp.send("Runtime.evaluate", { expression, objectGroup });
    if (evaluated?.exceptionDetails) return true;
    const objectId = evaluated?.result?.objectId;
    return objectId ? await check(cdp, objectId) : false;
  } catch {
    return true;
  } finally {
    await cdp.send("Runtime.releaseObjectGroup", { objectGroup }).catch(() => {});
  }
}

function pickDisposableContext(entry) {
  for (const anc of entry.aria.ancestors || []) {
    if (anc.displayable && anc.displayLabel) return { kind: anc.kind, label: anc.displayLabel };
  }
  return entry.meta.formLabel ? { kind: "form", label: entry.meta.formLabel } : null;
}

function resolveObservationFocus(activeCandidate, options) {
  const expectedTarget = options.expectedTarget || null;
  const hasPreserve = Object.prototype.hasOwnProperty.call(options, "preserveFocusFrom");
  const preserveTarget = hasPreserve ? options.preserveFocusFrom : null;

  if (options.forceFocusDrifted) {
    // Failure snapshots (e.g. `fillFields` stopping mid-batch) must never silently authorize focus.
    return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: true };
  }
  if (expectedTarget) {
    if (activeCandidate && activeCandidate.pwRef === expectedTarget.pwRef) {
      const same = compareEntries(expectedTarget, activeCandidate.aria, activeCandidate.meta, {
        requireFocused: true,
        requireActionable: true,
        rejectAmbiguousFocus: true,
      });
      if (same.ok) return { focusedTarget: activeCandidate, verifiedFocusedRef: activeCandidate.ref, focusDrifted: false };
      return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: true };
    }
    return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: Boolean(activeCandidate) };
  }
  if (hasPreserve) {
    if (preserveTarget && activeCandidate && activeCandidate.pwRef === preserveTarget.pwRef) {
      const same = compareEntries(preserveTarget, activeCandidate.aria, activeCandidate.meta, {
        requireFocused: true,
        requireActionable: true,
        rejectAmbiguousFocus: true,
      });
      if (same.ok) return { focusedTarget: activeCandidate, verifiedFocusedRef: activeCandidate.ref, focusDrifted: false };
      return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: true };
    }
    const drifted = Boolean(preserveTarget || activeCandidate || options.prevFocusDrifted);
    return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: drifted };
  }
  if (activeCandidate) {
    const actionable =
      !activeCandidate.aria.disabled &&
      !activeCandidate.meta.disabled &&
      !activeCandidate.meta.inert &&
      !activeCandidate.meta.hasClosedShadow;
    if (actionable) {
      return { focusedTarget: activeCandidate, verifiedFocusedRef: activeCandidate.ref, focusDrifted: false };
    }
  }
  return { focusedTarget: null, verifiedFocusedRef: null, focusDrifted: false };
}

function formatObservationRow(entry, { isAuth, verifiedFocusedRef, suppressValueRefs, sanitizeNoEcho }) {
  const { ref, aria, meta } = entry;
  const kind = meta.rawType ? `${meta.tag}[${meta.rawType}]` : meta.tag;
  const stateFlags = [];
  if (ref === verifiedFocusedRef) stateFlags.push("[focused]");
  if (aria.disabled || meta.disabled) stateFlags.push("[disabled]");
  if (meta.editable && meta.readOnly) stateFlags.push("[readonly]");
  const statePart = stateFlags.length > 0 ? ` ${stateFlags.join(" ")}` : "";

  if (isAuth) {
    // Authenticated mode: NEVER emit container text, input values, or unredacted copy.
    const checked = meta.sensitive ? { label: "", sensitive: true } : sanitizeAuthenticatedControlLabel(meta.authLabelCandidate || "");
    const rolePart = meta.explicitRole ? ` role=${sanitizeText(meta.explicitRole, 32)}` : "";
    if (meta.sensitive || checked.sensitive) return `[${ref}] ${kind}${rolePart} [sensitive-redacted]${statePart}`;
    return checked.label ? `[${ref}] ${kind}${rolePart} "${checked.label}"${statePart}` : `[${ref}] ${kind}${rolePart}${statePart}`;
  }

  const label = sanitizeNoEcho(aria.name || aria.fallbackLabel || meta.tag, 80);
  let valueSnippet = "";
  if (!meta.sensitive && (meta.tag === "input" || meta.tag === "textarea" || meta.tag === "select")) {
    if (!suppressValueRefs || !suppressValueRefs.has(entry.pwRef)) {
      const val = sanitizeNoEcho(aria.text.trim(), 40);
      if (val) valueSnippet = ` value="${val}"`;
    }
  } else if (meta.sensitive) {
    valueSnippet = " [sensitive-redacted]";
  }
  const ctx = pickDisposableContext(entry);
  let contextPart = "";
  if (ctx) {
    const cleanCtx = sanitizeNoEcho(ctx.label, 48).replace(/["`]+/g, "'");
    if (cleanCtx) contextPart = ` (in ${sanitizeText(ctx.kind, 16)} "${cleanCtx}")`;
  }
  return `[${ref}] ${kind} "${label}"${valueSnippet}${contextPart}${statePart}`;
}

async function buildObservation(tabRef, page, options = {}) {
  const st = tabState.get(tabRef);
  if (!st) throw new Error("browser tab was closed");
  const startDocLoadSeq = st.docLoadSeq;
  st.observation = null;
  generation += 1;
  const currentGen = generation;

  const isAuth = isStanding();
  const redactInputValues = Array.isArray(options.redactInputValues) ? options.redactInputValues : [];
  const suppressValueRefs = options.suppressValueSnippetsForRefs instanceof Set ? options.suppressValueSnippetsForRefs : null;
  const sanitizeNoEcho = (raw, limit) => {
    const pre = redactInputValues.length > 0 ? scrubInputValuesForNoEcho(raw, redactInputValues) : raw;
    const cleaned = sanitizeText(pre, limit);
    return redactInputValues.length > 0 ? scrubInputValuesForNoEcho(cleaned, redactInputValues) : cleaned;
  };

  const rawSafeUrl = isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false);
  const safeUrl = !isAuth && redactInputValues.length > 0 ? scrubInputValuesForNoEcho(rawSafeUrl, redactInputValues) : rawSafeUrl;

  let title = "";
  try {
    const rawTitle = await page.title();
    title = isAuth ? sanitizeAuthenticatedTitle(rawTitle) : sanitizeNoEcho(rawTitle, 256);
  } catch {
    title = "";
  }

  let ariaTree = [];
  try {
    ariaTree = await page.ariaSnapshotJSON({ mode: "ai", boxes: true, timeout: 3000 });
  } catch {
    ariaTree = [];
  }

  const indexed = indexAriaTree(ariaTree, page.viewportSize?.());
  const selected = selectObservedControls(indexed.ordered);
  const metas = await Promise.all(selected.map((node) => fetchControlMeta(page, node.pwRef, { authMode: isAuth, timeout: 1500 })));

  // If the active interactive control lies past MAX_OBSERVATION_CONTROLS, fetch its meta too.
  let extraActiveNode = null;
  let extraActiveMeta = null;
  const primaryActive = indexed.activeNodes.length === 1 ? indexed.activeNodes[0] : null;
  if (primaryActive && !selected.some((n) => n.pwRef === primaryActive.pwRef)) {
    extraActiveNode = primaryActive;
    extraActiveMeta = await fetchControlMeta(page, primaryActive.pwRef, { authMode: isAuth, timeout: 1500 });
  }

  let textPreview = "";
  if (!isAuth) {
    try {
      const previewCaptureLimit = redactInputValues.length > 0 ? 8192 : 1200;
      textPreview = await page.evaluate(
        (lim) => (document.body?.innerText || "").replace(/\s+/g, " ").trim().slice(0, lim),
        previewCaptureLimit,
      );
      if (redactInputValues.length > 0) textPreview = scrubInputValuesForNoEcho(textPreview, redactInputValues);
    } catch {
      textPreview = "";
    }
  }

  const entries = new Map();
  const catalogEntries = [];
  for (let idx = 0; idx < selected.length; idx += 1) {
    const meta = metas[idx];
    if (!meta) continue;
    const aria = selected[idx];
    const ref = `el-${currentGen}-${catalogEntries.length + 1}`;
    const entry = { ref, pwRef: aria.pwRef, aria, meta };
    catalogEntries.push(entry);
    entries.set(ref, entry);
  }

  // Prefer deep DOM `activeElement` match (handles open shadow DOM inputs), falling back to ARIA `active`.
  let activeCandidate = catalogEntries.find((e) => e.meta.hasDomActive && e.meta.isFocused) || null;
  if (!activeCandidate && primaryActive) {
    const matched = catalogEntries.find((e) => e.pwRef === primaryActive.pwRef);
    if (matched) {
      if (!matched.meta.hasDomActive || matched.meta.isFocused) activeCandidate = matched;
    } else if (extraActiveNode && extraActiveMeta && (!extraActiveMeta.hasDomActive || extraActiveMeta.isFocused)) {
      activeCandidate = { ref: null, pwRef: extraActiveNode.pwRef, aria: extraActiveNode, meta: extraActiveMeta };
    }
  }
  if (activeCandidate && !activeCandidate.meta.hasClosedShadow && (await activeElementHasClosedShadow(tabRef, page))) {
    activeCandidate.meta.hasClosedShadow = true;
  }

  const { focusedTarget, verifiedFocusedRef, focusDrifted } = resolveObservationFocus(activeCandidate, options);
  if (st.docLoadSeq === startDocLoadSeq) {
    st.observation = { tabRef, docLoadSeq: startDocLoadSeq, entries, focusedTarget, focusDrifted };
    st.lastClearedByReload = false;
  }

  const lines = [
    ...(options.notice ? [options.notice] : []),
    ...(st.siteBlock ? [siteBlockNotice(st.siteBlock)] : []),
    `Page: ${title || "(untitled)"} (${safeUrl || "about:blank"}) [gen ${currentGen}]`,
  ];
  for (const entry of catalogEntries) {
    lines.push(formatObservationRow(entry, { isAuth, verifiedFocusedRef, suppressValueRefs, sanitizeNoEcho }));
  }
  if (!isAuth && textPreview) {
    lines.push("---");
    lines.push(sanitizeNoEcho(textPreview, 1200));
  }
  return {
    tabRef,
    openTabs: openTabsInScope(st.scope),
    url: safeUrl || null,
    title: title || null,
    observation: clipMultiline(lines.join("\n"), MAX_OBSERVATION_CHARS),
  };
}

// =============================================================================
// 6. Shared Live-Target Binding, Geometry, Hover, Fill & Chord Primitives
// =============================================================================

function resolveEntry(elRef, st) {
  if (!elRef || typeof elRef !== "string") return { ok: false, reason: "stale_ref" };
  const obs = st.observation;
  if (!obs) return { ok: false, reason: st.lastClearedByReload ? "document_changed" : "stale_ref" };
  if (obs.docLoadSeq !== st.docLoadSeq) return { ok: false, reason: "document_changed" };
  const entry = obs.entries.get(elRef);
  return entry ? { ok: true, obs, entry } : { ok: false, reason: "stale_ref" };
}

function compareEntries(expected, actualNode, actualMeta, opts = {}) {
  if (!actualNode || !actualMeta) return { ok: false, reason: "element_detached" };
  const isFocusedNow = actualMeta.hasDomActive ? Boolean(actualMeta.isFocused) : Boolean(actualNode.active);
  if (opts.rejectAmbiguousFocus && actualMeta.hasClosedShadow) return { ok: false, reason: "ambiguous_focus" };
  if (opts.requireFocused && !isFocusedNow) return { ok: false, reason: "focus_drifted" };
  if (actualMeta.tag !== expected.meta.tag) return { ok: false, reason: "tag_changed" };
  if (actualMeta.inputType !== expected.meta.inputType || actualMeta.rawType !== expected.meta.rawType) {
    return { ok: false, reason: "type_changed" };
  }
  if (actualNode.role !== expected.aria.role || actualMeta.explicitRole !== expected.meta.explicitRole) {
    return { ok: false, reason: "role_changed" };
  }
  if (actualMeta.sensitive !== expected.meta.sensitive) return { ok: false, reason: "sensitivity_changed" };
  if (actualNode.nameDigest !== expected.aria.nameDigest || actualNode.childNameDigest !== expected.aria.childNameDigest) {
    return { ok: false, reason: "label_changed" };
  }
  if (actualNode.urlDigest !== expected.aria.urlDigest) return { ok: false, reason: "href_changed" };
  if (actualMeta.targetMetaDigest !== expected.meta.targetMetaDigest) return { ok: false, reason: "identity_changed" };
  const formChanged = opts.allowSubmitterDisabledChange
    ? actualMeta.formDestDigest !== expected.meta.formDestDigest
    : actualMeta.formDigest !== expected.meta.formDigest;
  if (formChanged) return { ok: false, reason: "form_changed" };
  if (opts.rejectFileInput && actualMeta.tag === "input" && actualMeta.inputType === "file") {
    return { ok: false, reason: "file_input_not_allowed" };
  }
  if (actualMeta.inert) return { ok: false, reason: "element_inert" };

  const isDisabledNow = Boolean(actualNode.disabled || actualMeta.disabled);
  const wasDisabled = Boolean(expected.aria.disabled || expected.meta.disabled);
  if (opts.requireActionable !== false && isDisabledNow) return { ok: false, reason: "element_disabled" };
  if (isDisabledNow !== wasDisabled) return { ok: false, reason: "identity_changed" };
  if (opts.requireEditable) {
    if (!actualMeta.editable) return { ok: false, reason: "element_not_editable" };
    if (actualMeta.readOnly) return { ok: false, reason: "element_readonly" };
    if (actualMeta.readOnly !== expected.meta.readOnly) return { ok: false, reason: "identity_changed" };
  }

  const expAnc = expected.aria.ancestors || [];
  const actAnc = actualNode.ancestors || [];
  if (expAnc.length !== actAnc.length) return { ok: false, reason: "container_changed" };
  for (let i = 0; i < expAnc.length; i += 1) {
    if (expAnc[i].ref !== actAnc[i].ref || expAnc[i].role !== actAnc[i].role) return { ok: false, reason: "container_changed" };
    if (expAnc[i].nameDigest !== actAnc[i].nameDigest || expAnc[i].contextDigest !== actAnc[i].contextDigest) {
      return { ok: false, reason: "container_context_changed" };
    }
  }
  return {
    ok: true,
    isFocused: isFocusedNow,
    occluded: Boolean(actualMeta.occluded),
    hitPoint: actualMeta.hitPoint || null,
    topPoint: actualMeta.topPoint || null,
    maxLength: typeof actualMeta.maxLength === "number" ? actualMeta.maxLength : -1,
    probeFillAccepted: actualMeta.probeFillAccepted !== false,
  };
}

async function verifyTargetFresh(page, obs, expected, opts = {}) {
  if (!obs || !expected || !expected.pwRef) return { ok: false, reason: "stale_ref" };
  const tabSt = tabState.get(obs.tabRef);
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) return { ok: false, reason: "document_changed" };
  let freshTree;
  try {
    freshTree = await page.ariaSnapshotJSON({ mode: "ai", timeout: 2000 });
  } catch (err) {
    if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) return { ok: false, reason: "document_changed" };
    const msg = String(err?.message || "").toLowerCase();
    if (msg.includes("navigation") || msg.includes("execution context") || msg.includes("target closed") || msg.includes("detached")) {
      return { ok: false, reason: "document_changed" };
    }
    return { ok: false, reason: "verify_failed" };
  }
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) return { ok: false, reason: "document_changed" };
  const indexed = indexAriaTree(freshTree);
  if (indexed.duplicateRefs.has(expected.pwRef)) return { ok: false, reason: "not_unique_target" };
  const actualNode = indexed.byRef.get(expected.pwRef) || null;
  if (!actualNode) return { ok: false, reason: "element_detached" };
  if (opts.requireUniqueLocator) {
    const loc = page.getByRef(expected.pwRef);
    if (loc && typeof loc.count === "function") {
      const cnt = await loc.count().catch(() => -1);
      if (cnt === 0) return { ok: false, reason: "element_detached" };
      if (cnt !== 1) return { ok: false, reason: "not_unique_target" };
    }
  }
  const actualMeta = await fetchControlMeta(page, expected.pwRef, {
    authMode: isStanding(),
    checkOcclusion: Boolean(opts.checkOcclusion),
    expectedHitPoint: opts.expectedHitPoint || null,
    expectedTopPoint: opts.expectedTopPoint || null,
    probeFillValue: typeof opts.probeFillValue === "string" ? opts.probeFillValue : undefined,
  });
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) return { ok: false, reason: "document_changed" };
  const focusedNow = actualMeta ? (actualMeta.hasDomActive ? Boolean(actualMeta.isFocused) : Boolean(actualNode.active)) : false;
  if (actualMeta && opts.rejectAmbiguousFocus && focusedNow && !actualMeta.hasClosedShadow) {
    if (await activeElementHasClosedShadow(obs.tabRef, page)) actualMeta.hasClosedShadow = true;
  }
  return compareEntries(expected, actualNode, actualMeta, opts);
}

function hasExplicitMouse(page) {
  return Boolean(
    page.mouse &&
      typeof page.mouse.move === "function" &&
      typeof page.mouse.down === "function" &&
      typeof page.mouse.up === "function",
  );
}

function isPointInsideBox(pt, box) {
  return Boolean(
    box &&
      box.width > 0 &&
      box.height > 0 &&
      pt.x >= box.x - 1 &&
      pt.x <= box.x + box.width + 1 &&
      pt.y >= box.y - 1 &&
      pt.y <= box.y + box.height + 1,
  );
}

function isBoxStable(before, after) {
  return Boolean(
    after &&
      Math.abs(after.x - before.x) <= 1 &&
      Math.abs(after.y - before.y) <= 1 &&
      Math.abs(after.width - before.width) <= 1 &&
      Math.abs(after.height - before.height) <= 1,
  );
}

async function waitTwoAnimationFrames(page) {
  await page
    .evaluate(() =>
      typeof requestAnimationFrame === "function"
        ? new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
        : undefined,
    )
    .catch(() => {});
}

async function scrollIntoViewVerified(page, obs, entry, verifyOpts) {
  const loc = page.getByRef(entry.pwRef);
  if (typeof loc.scrollIntoViewIfNeeded !== "function") return { ok: true };
  try {
    await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
    return { ok: true };
  } catch {
    const vErr = await verifyTargetFresh(page, obs, entry, verifyOpts);
    return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
  }
}

/**
 * Waits read-only (ZERO pointer events) until an overlay covering `entry` clears, then runs a
 * second confirming `verifyTargetFresh` so any mutation coupled with overlay removal is caught.
 */
async function waitUnoccludedAndVerified(page, obs, entry, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  const baseOpts = { requireEditable: false, requireFocused: false, requireActionable: true, checkOcclusion: true };
  while (true) {
    const v = await verifyTargetFresh(page, obs, entry, baseOpts);
    if (!v.ok) return v;
    if (!v.occluded) {
      const confirm = await verifyTargetFresh(page, obs, entry, {
        ...baseOpts,
        expectedHitPoint: v.hitPoint || null,
        expectedTopPoint: v.topPoint || null,
      });
      if (!confirm.ok) return confirm;
      if (!confirm.occluded) {
        return { ok: true, hitPoint: confirm.hitPoint || v.hitPoint || null, topPoint: confirm.topPoint || v.topPoint || null };
      }
    }
    if (Date.now() >= deadline) return { ok: false, reason: "pre_dispatch_failed" };
    await new Promise((r) => setTimeout(r, 25));
  }
}

const READ_ONLY_FILL_CONSTRAINT_ORDER = Object.freeze(["probe", "maxLength", "occlusion"]);
const POST_HOVER_FILL_CONSTRAINT_ORDER = Object.freeze(["probe", "occlusion", "maxLength"]);
const EXECUTION_FILL_CONSTRAINT_ORDER = Object.freeze(["occlusion", "syntax", "probe", "maxLength"]);

function checkFillVerificationConstraints(
  v,
  val,
  { checkOcclusion, occludedReason, probeFillValue, enforceMaxLength, invalidSyntax, order },
) {
  if (!v.ok) return { ok: false, reason: v.reason };
  for (const check of order) {
    if (check === "occlusion" && checkOcclusion && v.occluded) {
      return { ok: false, reason: occludedReason || "overlay_occluded" };
    }
    if (check === "syntax" && invalidSyntax) {
      return { ok: false, reason: "invalid_fill_value" };
    }
    if (check === "probe" && probeFillValue !== undefined && v.probeFillAccepted === false) {
      return { ok: false, reason: "invalid_fill_value" };
    }
    if (check === "maxLength" && enforceMaxLength && v.maxLength >= 0 && val.length > v.maxLength) {
      return { ok: false, reason: "maxlength_exceeded" };
    }
  }
  return { ok: true };
}

/**
 * Shared single-verified-point hover-overlay & geometry-stability probe used by BOTH `click` and
 * `fillFields` Phase 1B-2 (`m-5824`, `m-5833`, `m-5843`, `T-1869`).
 * Moves the pointer to `prePoint.topPoint`, waits 2 animation frames, re-verifies that exact
 * `(hitPoint, topPoint)` across the target document & ancestor frames, and confirms bounding-box
 * stability within 1px.
 */
async function verifyPointHoverStability(page, obs, entry, prePoint, opts) {
  const occludedReason = opts.occludedReason || "overlay_occluded";
  if (!prePoint?.hitPoint || !prePoint?.topPoint) {
    return { ok: false, reason: occludedReason };
  }
  const loc = page.getByRef(entry.pwRef);
  let boxBeforeHover = null;
  try {
    if (typeof loc.boundingBox === "function") {
      boxBeforeHover = await loc.boundingBox({ timeout: 1000 });
      if (!isPointInsideBox(prePoint.topPoint, boxBeforeHover)) {
        return { ok: false, reason: occludedReason };
      }
    }
    await page.mouse.move(prePoint.topPoint.x, prePoint.topPoint.y);
  } catch {
    const vErr = await verifyTargetFresh(page, obs, entry, opts.verifyOpts);
    return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
  }
  await waitTwoAnimationFrames(page);
  const postHover = await verifyTargetFresh(page, obs, entry, {
    ...opts.verifyOpts,
    checkOcclusion: true,
    expectedHitPoint: prePoint.hitPoint,
    expectedTopPoint: prePoint.topPoint,
    probeFillValue: opts.probeFillValue,
  });
  const constraintCheck = checkFillVerificationConstraints(postHover, opts.val ?? "", {
    checkOcclusion: true,
    occludedReason,
    probeFillValue: opts.probeFillValue,
    enforceMaxLength: Boolean(opts.enforceMaxLength),
    order: POST_HOVER_FILL_CONSTRAINT_ORDER,
  });
  if (!constraintCheck.ok) return constraintCheck;
  if (boxBeforeHover && typeof loc.boundingBox === "function") {
    const afterBox = await loc.boundingBox({ timeout: 1000 }).catch(() => null);
    if (!isBoxStable(boxBeforeHover, afterBox)) {
      return { ok: false, reason: occludedReason };
    }
  }
  return { ok: true };
}

/**
 * Self-contained Playwright init-script callback (`addInitScript(installPageFillGuard, key)`).
 * Registers inert capture-phase listeners BEFORE any page script runs (ZERO prototype patching!)
 * so during native `loc.fill()` focus-stealing `beforeinput`/`blur`/`focus` handlers are canceled
 * before text can reach a foreign input (`m-5820`, `m-5824`).
 */
function installPageFillGuard(symKey) {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function") return;
  const sym = Symbol.for(symKey);
  if (window[sym]) return;
  const ctrl = { active: null };
  const realTargetOf = (e) => (typeof e.composedPath === "function" && e.composedPath().length > 0 ? e.composedPath()[0] : e.target);
  const deepActive = () => {
    let a = typeof document !== "undefined" ? document.activeElement : null;
    for (let i = 0; i < 8 && a?.shadowRoot?.activeElement; i += 1) a = a.shadowRoot.activeElement;
    return a;
  };
  const cancelActive = (st) => {
    if (st.activeBi && st.activeBi.cancelable) {
      st.activeBi.preventDefault();
      st.canceled = true;
    }
  };
  const onBiCap = (e) => {
    const st = ctrl.active;
    if (!st) return;
    st.activeBi = e;
    if (st.stolen || realTargetOf(e) !== st.el || deepActive() !== st.el) {
      st.stolen = true;
      if (e.cancelable) {
        e.preventDefault();
        st.canceled = true;
      }
    }
  };
  const onBiBub = (e) => {
    const st = ctrl.active;
    if (!st) return;
    if (deepActive() !== st.el || realTargetOf(e) !== st.el) {
      st.stolen = true;
      if (e.cancelable) {
        e.preventDefault();
        st.canceled = true;
      }
    }
    if (st.activeBi === e) st.activeBi = null;
  };
  const onBlurCap = (e) => {
    const st = ctrl.active;
    if (!st || st.inputOnTarget) return;
    if (realTargetOf(e) === st.el) {
      st.stolen = true;
      cancelActive(st);
    }
  };
  const onFocusCap = (e) => {
    const st = ctrl.active;
    if (!st || st.inputOnTarget) return;
    if (realTargetOf(e) !== st.el) {
      st.stolen = true;
      cancelActive(st);
    }
  };
  const onInputCap = (e) => {
    const st = ctrl.active;
    if (!st) return;
    if (realTargetOf(e) === st.el) st.inputOnTarget = true;
    else st.foreignInput = true;
  };
  window.addEventListener("beforeinput", onBiCap, true);
  window.addEventListener("beforeinput", onBiBub, false);
  window.addEventListener("blur", onBlurCap, true);
  window.addEventListener("focus", onFocusCap, true);
  window.addEventListener("focusout", onBlurCap, true);
  window.addEventListener("focusin", onFocusCap, true);
  window.addEventListener("input", onInputCap, true);

  ctrl.arm = (el, token) => {
    if (ctrl.active?.cleanupShadow) ctrl.active.cleanupShadow();
    const root = typeof el.getRootNode === "function" ? el.getRootNode() : null;
    const shadowRoot =
      root && typeof document !== "undefined" && root !== document && root !== window && typeof root.addEventListener === "function"
        ? root
        : null;
    let cleanupShadow = null;
    if (shadowRoot) {
      shadowRoot.addEventListener("blur", onBlurCap, true);
      shadowRoot.addEventListener("focus", onFocusCap, true);
      cleanupShadow = () => {
        shadowRoot.removeEventListener("blur", onBlurCap, true);
        shadowRoot.removeEventListener("focus", onFocusCap, true);
      };
    }
    ctrl.active = { token, el, stolen: false, canceled: false, inputOnTarget: false, foreignInput: false, activeBi: null, cleanupShadow };
    return true;
  };
  ctrl.disarm = (token) => {
    const st = ctrl.active;
    if (!st || st.token !== token) return null;
    if (st.cleanupShadow) st.cleanupShadow();
    ctrl.active = null;
    return {
      stolen: Boolean(st.stolen),
      canceled: Boolean(st.canceled),
      inputOnTarget: Boolean(st.inputOnTarget),
      foreignInput: Boolean(st.foreignInput),
    };
  };
  try {
    Object.defineProperty(window, sym, { value: ctrl, enumerable: false, configurable: false, writable: false });
  } catch {
    window[sym] = ctrl;
  }
}

async function armFillGuardOnElement(loc, token) {
  try {
    return await loc.evaluate(
      (el, arg) => {
        const doc = el?.ownerDocument || (typeof document !== "undefined" ? document : null);
        const win = doc?.defaultView || (typeof window !== "undefined" ? window : null);
        if (!win || typeof win.addEventListener !== "function") return { armed: false, mockNoDom: true };
        const ctrl = win[Symbol.for(arg.symKey)];
        if (!ctrl || typeof ctrl.arm !== "function") return { armed: false, mockNoDom: false };
        return { armed: Boolean(ctrl.arm(el, arg.tok)), mockNoDom: false };
      },
      { symKey: fillGuardSymbolKey, tok: token },
      { timeout: 1000 },
    );
  } catch {
    return { armed: false, mockNoDom: false };
  }
}

async function disarmFillGuardAcrossFrames(page, token) {
  let result = null;
  for (const fr of page.frames()) {
    try {
      const snap = await fr.evaluate(
        ({ symKey, tok }) => {
          const ctrl = typeof window !== "undefined" ? window[Symbol.for(symKey)] : null;
          return ctrl && typeof ctrl.disarm === "function" ? ctrl.disarm(tok) : null;
        },
        { symKey: fillGuardSymbolKey, tok: token },
      );
      if (snap) result = snap;
    } catch {
      // Frame may be navigating or detached; continue checking remaining frames.
    }
  }
  return result;
}

/**
 * Self-contained Playwright page callback verifying that `loc.fill()` actually applied the expected
 * value in-page (catching `beforeinput` `preventDefault()`, dynamic `maxLength` truncation, or
 * silent clamping). Returns ONLY `{ ok, reason, observedSlice }` — NEVER echoes `el.value` over RPC.
 */
function verifyElementFillOutcome(el, arg) {
  if (!el || el.nodeType !== 1 || !el.isConnected) return { ok: false, reason: "element_detached" };
  const tag = (el.tagName || "").toLowerCase();
  const expected = String(arg.expected ?? "");
  const normTime = (t) => {
    const m = /^(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?$/.exec(String(t || ""));
    if (!m) return String(t || "");
    const frac = (m[4] || "").replace(/0+$/, "");
    if (frac) return `${m[1]}:${m[2]}:${m[3] || "00"}.${frac}`;
    return (m[3] || "00") === "00" ? `${m[1]}:${m[2]}` : `${m[1]}:${m[2]}:${m[3]}`;
  };
  const computeObservedSlice = (expStr, actStr) => {
    if (typeof actStr !== "string" || actStr.length < 3 || typeof expStr !== "string") return null;
    if (expStr.startsWith(actStr)) return { start: 0, len: actStr.length };
    if (actStr.length >= 4) {
      const idx = expStr.indexOf(actStr);
      if (idx >= 0) return { start: idx, len: actStr.length };
    }
    return null;
  };
  if (tag === "textarea") {
    const actual = typeof el.value === "string" ? el.value : "";
    const expNorm = expected.replace(/\r\n?/g, "\n");
    const matched = actual === expNorm;
    return { ok: matched, reason: "fill_not_applied", observedSlice: matched ? null : computeObservedSlice(expNorm, actual) };
  }
  if (tag === "input") {
    const actual = typeof el.value === "string" ? el.value : "";
    const type = String(arg.inputType || "text");
    let matched = false;
    if (type === "number") {
      matched = expected === "" ? actual === "" : actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
    } else if (type === "range") {
      matched = actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
    } else if (type === "color") {
      matched = actual.toLowerCase() === expected.toLowerCase();
    } else if (type === "time") {
      matched = expected === "" ? actual === "" : actual !== "" && normTime(actual) === normTime(expected);
    } else if (type === "datetime-local") {
      if (expected === "") {
        matched = actual === "";
      } else {
        const eIdx = expected.indexOf("T") >= 0 ? expected.indexOf("T") : expected.indexOf(" ");
        const aIdx = actual.indexOf("T") >= 0 ? actual.indexOf("T") : actual.indexOf(" ");
        matched =
          eIdx >= 0 &&
          aIdx >= 0 &&
          actual.slice(0, aIdx) === expected.slice(0, eIdx) &&
          normTime(actual.slice(aIdx + 1)) === normTime(expected.slice(eIdx + 1));
      }
    } else if (type === "email" || type === "url") {
      matched = actual === expected || actual === expected.trim();
    } else {
      matched = actual === expected;
    }
    return { ok: matched, reason: "fill_not_applied", observedSlice: matched ? null : computeObservedSlice(expected, actual) };
  }
  const normCe = (s) => String(s ?? "").replace(/\r\n?/g, "\n").replace(/\u00a0/g, " ");
  const expCe = normCe(expected);
  const tc = normCe(el.textContent ?? "");
  const it = typeof el.innerText === "string" ? normCe(el.innerText) : tc;
  const matched = expCe === "" ? tc === "" || it.replace(/\n/g, "") === "" : tc === expCe || it === expCe;
  return {
    ok: matched,
    reason: "fill_not_applied",
    observedSlice: matched ? null : computeObservedSlice(expCe, tc) || computeObservedSlice(expCe, it),
  };
}

/**
 * Shared native fill path used by BOTH single-field `fill` and batch `fillFields`.
 * Pre-verifies target freshness, HTML5 constrained-input syntax/representability, focus retention,
 * post-focus occlusion, capture-phase fill guard, native `loc.fill()`, and optional in-page edit
 * outcome verification.
 */
async function executeNativeVerifiedFill(page, obs, entry, val, opts, setDispatched) {
  const verifyOptsBase = {
    requireEditable: true,
    requireActionable: true,
    rejectFileInput: Boolean(opts.rejectFileInput),
    requireUniqueLocator: Boolean(opts.requireUniqueLocator),
    allowSubmitterDisabledChange: Boolean(opts.allowSubmitterDisabledChange),
  };
  const constraintOpts = {
    checkOcclusion: Boolean(opts.checkOcclusion),
    occludedReason: "overlay_occluded",
    probeFillValue: opts.probeFillValue,
    enforceMaxLength: Boolean(opts.enforceMaxLength),
    order: EXECUTION_FILL_CONSTRAINT_ORDER,
  };
  const loc = page.getByRef(entry.pwRef);

  if (opts.scrollBeforeVerify) {
    const scrolled = await scrollIntoViewVerified(page, obs, entry, { ...verifyOptsBase, requireFocused: false });
    if (!scrolled.ok) return scrolled;
  }

  const v1 = await verifyTargetFresh(page, obs, entry, {
    ...verifyOptsBase,
    requireFocused: false,
    checkOcclusion: Boolean(opts.checkOcclusion),
    probeFillValue: opts.probeFillValue,
  });
  const chk1 = checkFillVerificationConstraints(v1, val, {
    ...constraintOpts,
    invalidSyntax: entry.meta.tag === "input" && !isValidHtmlConstrainedInputValue(entry.meta.inputType, val),
  });
  if (!chk1.ok) return chk1;

  try {
    if (!opts.scrollBeforeVerify && typeof loc.scrollIntoViewIfNeeded === "function") {
      await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
    }
    await loc.focus({ timeout: 2000 });
  } catch {
    const vErr = await verifyTargetFresh(page, obs, entry, { ...verifyOptsBase, requireFocused: false });
    return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
  }

  // Re-verify AFTER `focus()` to catch `onfocus` focus steals, overlays, or constraint mutations.
  const vAfterFocus = await verifyTargetFresh(page, obs, entry, {
    ...verifyOptsBase,
    requireFocused: true,
    checkOcclusion: Boolean(opts.checkOcclusion),
    probeFillValue: opts.probeFillValue,
  });
  const chkAfterFocus = checkFillVerificationConstraints(vAfterFocus, val, constraintOpts);
  if (!chkAfterFocus.ok) return chkAfterFocus;

  const fillGuardToken = crypto.randomBytes(12).toString("hex");
  const armStatus = await armFillGuardOnElement(loc, fillGuardToken);
  if (!armStatus?.mockNoDom && !armStatus?.armed) {
    return { ok: false, reason: "pre_dispatch_failed" };
  }

  let guardResult = null;
  let fillErrCaught = null;
  setDispatched(true);
  try {
    await loc.fill(val, { timeout: 2000 });
  } catch (fillErr) {
    fillErrCaught = fillErr;
  } finally {
    if (armStatus?.armed) guardResult = await disarmFillGuardAcrossFrames(page, fillGuardToken);
    setDispatched(false);
  }

  if (fillErrCaught) {
    const msg = String(fillErrCaught?.message || "").toLowerCase();
    if (
      msg.includes("cannot type text into input") ||
      msg.includes("malformed value") ||
      msg.includes("cannot be filled") ||
      msg.includes("not an <input>")
    ) {
      return { ok: false, reason: "invalid_fill_value" };
    }
    return { ok: false, reason: "dispatch_uncertain", uncertain: true };
  }
  if (armStatus?.armed && (!guardResult || guardResult.foreignInput)) {
    return { ok: false, reason: "dispatch_uncertain", uncertain: true };
  }
  if (guardResult?.stolen && !guardResult?.inputOnTarget) {
    return { ok: false, reason: "focus_drifted" };
  }

  if (opts.verifyEditOutcome) {
    const tabSt = tabState.get(obs.tabRef);
    if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) return { ok: false, reason: "document_changed" };
    let editCheck = null;
    try {
      editCheck = await loc.evaluate(verifyElementFillOutcome, { expected: val, inputType: entry.meta.inputType }, { timeout: 1000 });
    } catch {
      return { ok: false, reason: tabSt && obs.docLoadSeq !== tabSt.docLoadSeq ? "document_changed" : "fill_not_applied" };
    }
    if (!editCheck?.ok) {
      return { ok: false, reason: editCheck?.reason || "fill_not_applied", observedSlice: editCheck?.observedSlice || null };
    }
  }
  return { ok: true };
}

/**
 * Holds `modifiers` via `page.keyboard.down`, runs `fn()`, and always releases every held modifier
 * in reverse order in `finally` (prevents stuck Shift/Control even on invalid base keys, `m-5820`).
 */
async function withHeldModifiers(page, modifiers, fn) {
  if (!modifiers || modifiers.length === 0) return fn();
  const pressedMods = [];
  try {
    for (const mod of modifiers) {
      await page.keyboard.down(mod);
      pressedMods.push(mod);
    }
    return await fn();
  } finally {
    for (const mod of [...pressedMods].reverse()) {
      await page.keyboard.up(mod).catch(() => {});
    }
  }
}

async function executeVerifiedChordPress(page, obs, target, parsedKey, rejectAmbiguousFocus, setDispatched) {
  return withHeldModifiers(page, parsedKey.modifiers, async () => {
    if (parsedKey.modifiers.length > 0) {
      const postMod = await verifyTargetFresh(page, obs, target, {
        requireEditable: false,
        requireFocused: true,
        requireActionable: true,
        rejectAmbiguousFocus,
      });
      if (!postMod.ok) return { ok: false, reason: postMod.reason };
    }
    setDispatched(true);
    await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
    setDispatched(false);
    return { ok: true };
  });
}

// =============================================================================
// 7. Per-Action Handlers & Thin `handlePerform` Dispatcher
// =============================================================================

async function handleCloseSession() {
  await closeBrowserResources();
  return {
    ok: true,
    tabRef: null,
    openTabs: [],
    url: null,
    title: null,
    observation: "Browser session closed.",
    failure: null,
  };
}

/** Looks a tab up in the caller's own scope; another holder's tab reads exactly like a missing one. */
function findTabInScope(ref, scope) {
  return tabState.get(ref)?.scope === scope ? { page: tabs.get(ref), st: tabState.get(ref) } : null;
}

function makeTabNotFound(kind, ref, scope, isAuth) {
  const active = activeTabByScope.get(scope) ?? null;
  return makeActionFailure(
    active,
    null,
    isAuth ? "authenticated browser tab not found" : `Unknown tab reference ${ref}.`,
    makeFailure(isAuth ? kind : `${kind}(${ref})`, tabState.get(active)),
  );
}

async function handleSelectTab(action, scope, isAuth) {
  const ref = action.tab_ref ?? action.tabRef;
  const found = findTabInScope(ref, scope);
  if (!found) return makeTabNotFound("selectTab", ref, scope, isAuth);
  const { page, st } = found;
  activeTabByScope.set(scope, ref);
  try {
    st.observation = null;
    await st.prepared;
    // In the standing browser the front is the owner's.
    if (!isStanding()) await page.bringToFront();
    const obs = await buildObservation(ref, page);
    return { ok: true, ...obs, failure: null };
  } catch (err) {
    if (isAuth) {
      return makeActionFailure(ref, strictAuthOriginPath(page.url()) || null, "authenticated browser action failed", makeFailure("selectTab", st));
    }
    throw err;
  }
}

async function handleCloseTab(action, scope, isAuth) {
  const ref = action.tab_ref ?? action.tabRef;
  const found = findTabInScope(ref, scope);
  if (!found) return makeTabNotFound("closeTab", ref, scope, isAuth);
  const { page, st } = found;
  try {
    st.observation = null;
    await closeTabs([page]);
    return {
      ok: true,
      tabRef: activeTabByScope.get(scope) ?? null,
      openTabs: openTabsInScope(scope),
      url: null,
      title: null,
      observation: `Closed ${ref}.`,
      failure: null,
    };
  } catch (err) {
    if (isAuth) {
      return makeActionFailure(ref, null, "authenticated browser action failed", makeFailure("closeTab", st));
    }
    throw err;
  }
}

async function handleOpen(action, page, st, isAuth) {
  const requestedUrl = action.url;
  st.observation = null;
  st.docLoadSeq += 1;
  st.lastClearedByReload = false;
  const vp = parseViewport(action.viewport);
  if (vp) await page.setViewportSize(vp);
  const cs = parseColorScheme(action.color_scheme ?? action.colorScheme);
  if (cs) await page.emulateMedia({ colorScheme: cs });
  st.consoleErrors = [];
  st.failedRequests = [];
  st.domChanges = [];
  st.structuralChangeCount = 0;
  st.lastMainStatus = null;
  st.siteBlock = null;
  st.lastNavUrl = requestedUrl;
  const beforeUrl = currentPageSafeUrl(page, isAuth) || "about:blank";
  await page.goto(requestedUrl, { waitUntil: "domcontentloaded", timeout: 25000 });
  const afterUrl = currentPageSafeUrl(page, isAuth) || "";
  st.structuralChangeCount += 1;
  if (!isAuth) pushBounded(st.domChanges, `navigated ${beforeUrl} -> ${afterUrl}`);
  return { done: false, requestedUrl, observeOptions: {} };
}

const POINTER_VERIFY_OPTS = Object.freeze({ requireEditable: false, requireFocused: false, requireActionable: true });

/** Verifies `elRef`, brings it into view and waits until nothing covers it. */
async function preparePointerTarget(kind, elRef, tabRef, page, st) {
  const refuse = (reason) => ({ ok: false, result: makeStaleTargetResult(kind, reason, tabRef, page, st) });
  const resolved = resolveEntry(elRef, st);
  if (!resolved.ok) return refuse(resolved.reason);
  const { obs, entry } = resolved;
  const fresh = await verifyTargetFresh(page, obs, entry, POINTER_VERIFY_OPTS);
  if (!fresh.ok) return refuse(fresh.reason);
  const scrolled = await scrollIntoViewVerified(page, obs, entry, { requireActionable: true });
  if (!scrolled.ok) return refuse(scrolled.reason);
  const ready = await waitUnoccludedAndVerified(page, obs, entry, 2000);
  return ready.ok ? { ok: true, obs, entry, ready } : refuse(ready.reason);
}

/** Clicks a prepared target at its verified point, or refuses if hovering it changed what is there, or if a bot check inside it is. */
async function clickPrepared(kind, target, tabRef, page, st, setDispatched) {
  const canUseMouse = hasExplicitMouse(page);
  if (canUseMouse) {
    const hover = await verifyPointHoverStability(page, target.obs, target.entry, target.ready, {
      verifyOpts: POINTER_VERIFY_OPTS,
      occludedReason: "pre_dispatch_failed",
    });
    if (!hover.ok) return { ok: false, result: makeStaleTargetResult(kind, hover.reason, tabRef, page, st) };
  }
  if (await isBotCheckWhere(page, (shownBy) => isClickedAt(shownBy, target.ready.topPoint))) {
    return { ok: false, result: refuseBotCheck(EMBEDDED_BOT_CHECK_TEXT, tabRef, page, st) };
  }
  setDispatched(true);
  if (canUseMouse) {
    await page.mouse.down();
    await page.mouse.up();
  } else {
    await page.getByRef(target.entry.pwRef).click({ timeout: 2000 });
  }
  setDispatched(false);
  return { ok: true };
}

function recordChange(st, isAuth, what) {
  st.structuralChangeCount += 1;
  if (!isAuth) pushBounded(st.domChanges, what);
}

/** Reports that the click went through but what it was for did not happen, with the page as it is now. */
async function failAfterClick(kind, reason, tabRef, page, st) {
  const obs = await buildObservation(tabRef, page, { notice: POST_CLICK_REASON_MESSAGES[reason] });
  return { done: true, result: { ...obs, ok: false, failure: makeFailure(`${kind}: ${reason}`, st) } };
}

async function handleClick(action, tabRef, page, st, isAuth, setDispatched) {
  const elRef = action.element_ref ?? action.elementRef;
  const target = await preparePointerTarget("click", elRef, tabRef, page, st);
  if (!target.ok) return { done: true, result: target.result };
  const clicked = await clickPrepared("click", target, tabRef, page, st, setDispatched);
  if (!clicked.ok) return { done: true, result: clicked.result };
  recordChange(st, isAuth, `clicked ${elRef}`);
  return { done: false, observeOptions: { expectedTarget: target.entry } };
}

async function handleHover(action, tabRef, page, st, isAuth) {
  const elRef = action.element_ref ?? action.elementRef;
  const target = await preparePointerTarget("hover", elRef, tabRef, page, st);
  if (!target.ok) return { done: true, result: target.result };
  await page.mouse.move(target.ready.topPoint.x, target.ready.topPoint.y);
  await waitTwoAnimationFrames(page);
  recordChange(st, isAuth, `hovered ${elRef}`);
  return { done: false, observeOptions: {} };
}

/**
 * Self-contained page callback. Reads the scroll offsets of everything under a viewport point, or
 * lists the elements themselves, through shadow roots and frames. Null when a frame is from another
 * site. What is inside a closed shadow root is left out, see `isClosedShadowAt`.
 */
function readScrollOffsetsAt({ x, y, asElements }) {
  const elements = [];
  const offsets = [];
  const topmostAt = (doc, px, py) => {
    let hit = doc.elementFromPoint(px, py);
    for (let depth = 0; depth < 16; depth += 1) {
      const inner = hit?.shadowRoot?.elementFromPoint(px, py);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return hit;
  };
  const canReadAll = (doc, px, py) => {
    offsets.push(doc.defaultView.scrollX, doc.defaultView.scrollY);
    const hit = topmostAt(doc, px, py);
    // Slotted content scrolls with the box around its slot, not with the element it is written in.
    for (let el = hit; el; el = el.assignedSlot || el.parentElement || el.getRootNode().host) {
      elements.push(el);
      offsets.push(el.scrollLeft, el.scrollTop);
    }
    if (hit?.tagName !== "IFRAME") return true;
    const box = hit.getBoundingClientRect();
    const [innerX, innerY] = [px - box.left - hit.clientLeft, py - box.top - hit.clientTop];
    return Boolean(hit.contentDocument) && canReadAll(hit.contentDocument, innerX, innerY);
  };
  if (!canReadAll(document, x, y)) return null;
  return asElements ? elements : offsets.join(",");
}

/** Waits for a wheel scroll to come to rest. Returns whether anything moved, or null when unknown. */
async function waitForScrollRest(page, point, before) {
  if (before === null) {
    await page.waitForTimeout(300);
    return null;
  }
  let last = before;
  for (let i = 0; i < 12; i += 1) {
    await page.waitForTimeout(50);
    const now = await page.evaluate(readScrollOffsetsAt, point);
    if (now !== before && now === last) return true;
    last = now;
  }
  return last !== before;
}

async function handleScroll(action, tabRef, page, st, isAuth, setDispatched) {
  const { direction } = action;
  const viewport = page.viewportSize() || { width: 1280, height: 800 };
  const horizontal = direction === "left" || direction === "right";
  const distance = action.amount ?? Math.round((horizontal ? viewport.width : viewport.height) * 0.8);
  const delta = direction === "up" || direction === "left" ? -distance : distance;
  const elRef = action.element_ref ?? action.elementRef ?? null;
  let point = { x: viewport.width / 2, y: viewport.height / 2 };
  if (elRef !== null) {
    const target = await preparePointerTarget("scroll", elRef, tabRef, page, st);
    if (!target.ok) return { done: true, result: target.result };
    point = target.ready.topPoint;
  }
  await page.mouse.move(point.x, point.y);
  const before = await page.evaluate(readScrollOffsetsAt, point);
  setDispatched(true);
  await page.mouse.wheel(horizontal ? delta : 0, horizontal ? 0 : delta);
  setDispatched(false);
  const moved = await waitForScrollRest(page, point, before);
  recordChange(st, isAuth, `scrolled ${direction}`);
  const isStill = moved === false && !(await isClosedShadowAt(tabRef, page, point));
  const notice = isStill ? "Nothing scrolled: this may be the end, or the area does not scroll." : null;
  return { done: false, observeOptions: { notice } };
}

async function handleUpload(action, tabRef, page, st, isAuth, setDispatched) {
  const elRef = action.element_ref ?? action.elementRef;
  const { paths } = action;
  const resolved = resolveEntry(elRef, st);
  if (!resolved.ok) return { done: true, result: makeStaleTargetResult("upload", resolved.reason, tabRef, page, st) };
  const { obs, entry } = resolved;
  if (entry.meta.tag === "input" && entry.meta.inputType === "file") {
    const fresh = await verifyTargetFresh(page, obs, entry, POINTER_VERIFY_OPTS);
    if (!fresh.ok) return { done: true, result: makeStaleTargetResult("upload", fresh.reason, tabRef, page, st) };
    const input = page.getByRef(entry.pwRef);
    if (paths.length > 1 && !(await input.evaluate((el) => el.multiple))) {
      return failAfterClick("upload", "single_file_only", tabRef, page, st);
    }
    setDispatched(true);
    await input.setInputFiles(paths, { timeout: FILE_CHOOSER_WAIT_MS });
  } else {
    // Most sites hide the real file input behind a button, so answer the chooser the button opens.
    const target = await preparePointerTarget("upload", elRef, tabRef, page, st);
    if (!target.ok) return { done: true, result: target.result };
    const chooserOpened = page.waitForEvent("filechooser", { timeout: FILE_CHOOSER_WAIT_MS }).catch(() => null);
    const clicked = await clickPrepared("upload", target, tabRef, page, st, setDispatched);
    if (!clicked.ok) return { done: true, result: clicked.result };
    const chooser = await chooserOpened;
    if (!chooser) return failAfterClick("upload", "no_file_chooser", tabRef, page, st);
    if (paths.length > 1 && !chooser.isMultiple()) return failAfterClick("upload", "single_file_only", tabRef, page, st);
    setDispatched(true);
    await chooser.setFiles(paths, { timeout: FILE_CHOOSER_WAIT_MS });
  }
  setDispatched(false);
  recordChange(st, isAuth, `uploaded ${paths.length} file(s) to ${elRef}`);
  return { done: false, observeOptions: {} };
}

/** The longest start of `text` that fits in `maxBytes` of UTF-8, never cut inside a character. */
function clipUtf8(text, maxBytes) {
  let kept = "";
  let left = maxBytes;
  for (const char of text) {
    left -= Buffer.byteLength(char);
    if (left < 0) break;
    kept += char;
  }
  return kept;
}

/** Reduces a site-chosen file name to one plain, visible path component. */
function safeDownloadName(suggested) {
  const base = String(suggested || "").toWellFormed().split(/[\\/]/).pop();
  const clean = base.replace(/[\x00-\x1f\x7f<>:"|?*]/g, "_").replace(/^[.\s]+|[.\s]+$/g, "");
  const { name, ext } = path.parse(clean);
  const shortExt = clipUtf8(ext, MAX_DOWNLOAD_EXTENSION_BYTES);
  const shortName = clipUtf8(name, MAX_DOWNLOAD_NAME_BYTES - Buffer.byteLength(shortExt));
  return (shortName + shortExt).replace(/[.\s]+$/, "") || "download";
}

/** Waits for the file that `click` starts in an isolated browser, and saves it in `downloadDir`. */
async function downloadFromPage({ downloadDir }, page, click) {
  let download = null;
  const keep = (started) => (download ??= started);
  page.on("download", keep);
  try {
    const clicked = await click();
    if (!clicked.ok) return { refusal: clicked.result };
    if (!(await until(() => download, DOWNLOAD_START_WAIT_MS))) return { failure: "no_download" };
  } finally {
    page.off("download", keep);
  }
  const fileName = safeDownloadName(download.suggestedFilename());
  const saving = download.saveAs(path.join(downloadDir, fileName)).then(() => true);
  const saved = await orNullWithin(DOWNLOAD_FINISH_WAIT_MS, saving);
  await (saved ? download.delete() : download.cancel()).catch(() => {});
  return saved ? { fileName } : { failure: "download_failed" };
}

/** Ends a debugger session. While the page waits for a slow site Chrome does not answer that, so nobody waits for it. */
function letGoOf(session) {
  session.detach().catch(() => {});
}

/**
 * Chrome's IDs of all frames of `page`, or null if the page does not answer: its script hangs, or it waits
 * for a slow site. Frames of other sites run on their own and are asked one by one.
 */
async function frameIdsOf(page) {
  const idsIn = ({ frame, childFrames = [] }) => [frame.id, ...childFrames.flatMap(idsIn)];
  const idsFrom = async (target) => {
    const session = await context.newCDPSession(target);
    const answer = await orNullWithin(DOWNLOAD_PAGE_WAIT_MS, session.send("Page.getFrameTree"));
    letGoOf(session);
    return answer && idsIn(answer.frameTree);
  };
  const embedded = page.frames().filter((frame) => frame !== page.mainFrame());
  // A frame that shares its parent's process has no session of its own, and is in the parent's tree.
  const [own, ...others] = await Promise.all([idsFrom(page), ...embedded.map((frame) => idsFrom(frame).catch(() => null))]);
  return own && [own, ...others].flatMap((ids) => ids ?? []);
}

const downloadMutex = oneAtATime();

/**
 * Waits for the file that `click` starts from `page` in the standing browser. Chrome has one download
 * folder for everybody, so agents borrow it one at a time, and only for as long as it takes. Whoever
 * would wait too long for their turn clicks nothing: the host would have given up on them by then.
 */
async function downloadInto(folders, page, click) {
  let isTheirTurn = false;
  let hasLeft = false;
  const turn = downloadMutex(async () => {
    if (hasLeft) return null;
    isTheirTurn = true;
    return borrowDownloadFolder(folders, page, click);
  });
  await orNullWithin(DOWNLOAD_TURN_WAIT_MS, turn);
  if (isTheirTurn) return turn;
  hasLeft = true;
  return { notClicked: "another_download" };
}

/** Whether both paths lead to one file. The disk decides: most take `A.csv` and `a.csv` for the same name. */
function isSameFile(one, other) {
  const [a, b] = [one, other].map(fileAt);
  return Boolean(a && b) && a.dev === b.dev && a.ino === b.ino;
}

/** Null when there is none, as for a name too long for the disk: Chrome cancels such a download, and shortens nothing. */
function fileAt(at) {
  try {
    return fs.statSync(at, { bigint: true });
  } catch {
    return null;
  }
}

function tryToMove(from, to) {
  try {
    fs.renameSync(from, to);
    return true;
  } catch {
    return false;
  }
}

/**
 * Lets Chrome save in `incomingDir`, and moves the file to `downloadDir`, which is new and empty. It counts only with
 * proof that this page, or one it opened, started it and that Chrome finished it. Whatever else Chrome saves in that
 * moment stays where it is: it is somebody else's, most likely the owner's, and Chrome's own list leads them to it.
 */
async function borrowDownloadFolder({ incomingDir, downloadDir }, page, click) {
  const session = await browser.newBrowserCDPSession();
  let frames = null;
  let file = null;
  let isLent = true;
  const namesOfOthers = [];
  try {
    frames = await context.newCDPSession(page);
    const watching = frames.send("Page.enable").then(() => true);
    const [ids, isWatched] = await Promise.all([frameIdsOf(page), orNullWithin(DOWNLOAD_PAGE_WAIT_MS, watching)]);
    // Everybody else waits for the folder, so nobody holds it for a page that does not answer.
    if (!ids || !isWatched) return { notClicked: "pre_dispatch_failed" };
    const ours = new Set(ids);
    // The page may start the download in a frame it adds for that, or in a page it opens.
    frames.on("Page.frameAttached", ({ frameId, parentFrameId }) => {
      if (ours.has(parentFrameId)) ours.add(frameId);
    });
    session.on("Target.targetCreated", ({ targetInfo }) => {
      if (ours.has(targetInfo.openerId)) ours.add(targetInfo.targetId);
    });
    session.on("Browser.downloadWillBegin", ({ frameId, guid, suggestedFilename }) => {
      if (!file && ours.has(frameId)) file = { guid, state: "inProgress" };
      else if (isLent && !ours.has(frameId)) namesOfOthers.push(suggestedFilename);
    });
    session.on("Browser.downloadProgress", ({ guid, state, filePath }) => {
      if (guid === file?.guid) Object.assign(file, { state, path: filePath });
    });
    await session.send("Target.setDiscoverTargets", { discover: true });
    await session.send("Browser.setDownloadBehavior", { behavior: "allow", downloadPath: incomingDir, eventsEnabled: true });
    const clicked = await click();
    if (!clicked.ok) return { refusal: clicked.result };
    if (!(await until(() => file, DOWNLOAD_START_WAIT_MS))) return { failure: "no_download" };
    // This file keeps its folder. The owner's next one goes to theirs again.
    await session.send("Browser.setDownloadBehavior", { behavior: "default", eventsEnabled: true });
    isLent = false;
    if (!(await until(() => file.state !== "inProgress", DOWNLOAD_FINISH_WAIT_MS))) {
      await session.send("Browser.cancelDownload", { guid: file.guid }).catch(() => {});
    }
    if (file.state !== "completed" || !file.path) return { failure: "download_failed" };
    const saved = path.join(incomingDir, path.basename(file.path));
    // Chrome writes two files of one name over each other, and says that both are complete.
    if (namesOfOthers.some((name) => isSameFile(path.join(incomingDir, name), saved))) return { failure: "download_mixed_up" };
    const fileName = safeDownloadName(saved);
    const isMoved = await until(() => tryToMove(saved, path.join(downloadDir, fileName)), DOWNLOAD_MOVE_WAIT_MS);
    return isMoved ? { fileName } : { failure: "download_failed" };
  } finally {
    await session.send("Browser.setDownloadBehavior", { behavior: "default" }).catch(() => {});
    letGoOf(session);
    if (frames) letGoOf(frames);
  }
}

async function handleDownload(action, tabRef, page, st, isAuth, setDispatched, folders) {
  const elRef = action.element_ref ?? action.elementRef;
  const click = async () => {
    const target = await preparePointerTarget("download", elRef, tabRef, page, st);
    return target.ok ? clickPrepared("download", target, tabRef, page, st, setDispatched) : target;
  };
  const save = isStanding() ? downloadInto : downloadFromPage;
  const { notClicked, refusal, failure, fileName } = await save(folders, page, click);
  if (notClicked) return { done: true, result: makeStaleTargetResult("download", notClicked, tabRef, page, st) };
  if (refusal) return { done: true, result: refusal };
  recordChange(st, isAuth, `downloaded from ${elRef}`);
  if (failure) return failAfterClick("download", failure, tabRef, page, st);
  return { done: false, observeOptions: {}, extra: { downloadName: fileName } };
}

/** Locators for the fields of `frame` whose values must not appear in a picture. One that cannot be read counts. */
async function sensitiveFieldsIn(frame) {
  const fields = await frame.locator("input, textarea, select, [contenteditable]").all();
  const flags = await Promise.all(
    fields.map((field) =>
      field
        .evaluate(readMinimalControlMeta, { sensitiveReSource: AUTH_SENSITIVE_FIELD_RE.source }, { timeout: 1500 })
        .then((meta) => meta.sensitive !== false, () => true),
    ),
  );
  return [frame.locator('input[type="password"]'), ...fields.filter((_, i) => flags[i])];
}

/** Locates the element that shows `frame` in its parent page. */
async function locateFrameElement(frame) {
  const own = await frame.frameElement();
  for (const candidate of await frame.parentFrame().locator("iframe, frame, object, embed").all()) {
    if (await candidate.evaluate((el, target) => el === target, own)) return candidate;
  }
  return null;
}

/** Says that `frame` stands in the way of a picture: the page itself, or something shown in it. */
function noPictureError(frame, isAuth) {
  const from = currentPageSafeUrl(frame, isAuth);
  const embedded = from ? `the frame from ${from}` : "a frame that has not loaded";
  const what = frame.parentFrame() ? embedded : "this page";
  return makeTypedError("no-picture", `No picture: ${what} does not respond. Try again, or open the page anew.`);
}

/**
 * Finds what a picture must not show: `masks` for sensitive fields and for the whole of every frame
 * that is too slow to say what it holds. Those are the `silent` ones, and the picture succeeds only
 * if they respond before its own time is up.
 */
async function pictureMasks(page, isAuth) {
  const fieldsByFrame = new Map();
  const ask = async (frame) => {
    fieldsByFrame.set(frame, await orNullWithin(FRAME_ANSWER_WAIT_MS, sensitiveFieldsIn(frame)));
  };
  await Promise.all(page.frames().map(ask));
  const isCovered = (frame) => frame !== null && (fieldsByFrame.get(frame) === null || isCovered(frame.parentFrame()));
  if (isCovered(page.mainFrame())) throw noPictureError(page.mainFrame(), isAuth);

  const masks = [];
  const silent = [];
  for (const [frame, fields] of fieldsByFrame) {
    if (frame.isDetached() || isCovered(frame.parentFrame())) continue;
    if (fields) {
      masks.push(...fields);
      continue;
    }
    const cover = await orNullWithin(FRAME_ANSWER_WAIT_MS, locateFrameElement(frame));
    if (cover) {
      masks.push(cover);
      silent.push(frame);
    } else if (!frame.isDetached()) {
      throw noPictureError(frame, isAuth);
    }
  }
  return { masks, silent };
}

/** Writes the picture to the host's private `imagePath`; the host bounds it and deletes the file. */
async function captureScreenshot(action, tabRef, page, st, isAuth, imagePath) {
  const { masks, silent } = await pictureMasks(page, isAuth);
  const fullPage = Boolean(action.full_page ?? action.fullPage);
  const { width } = page.viewportSize() || { width: 1280 };
  const maxHeight = width * FULL_PAGE_MAX_ASPECT;
  const cut = fullPage && (await page.evaluate(() => document.documentElement.scrollHeight)) > maxHeight;
  const taken = page.screenshot({
    path: imagePath,
    type: "png",
    fullPage,
    ...(fullPage ? { clip: { x: 0, y: 0, width, height: maxHeight } } : {}),
    scale: "css",
    animations: "disabled",
    mask: masks,
    maskColor: "#000000",
    timeout: 15000,
  });
  await taken.catch((err) => {
    throw silent.length > 0 ? noPictureError(silent[0], isAuth) : err;
  });
  const rawTitle = await page.title().catch(() => "");
  const title = isAuth ? sanitizeAuthenticatedTitle(rawTitle) : sanitizeText(rawTitle, 256);
  const url = currentPageSafeUrl(page, isAuth);
  const lines = [
    ...(st.siteBlock ? [siteBlockNotice(st.siteBlock)] : []),
    `Screenshot: ${title || "(untitled)"} (${url || "about:blank"})`,
    ...(cut ? ["The page is longer than the picture. Scroll and capture again for the rest."] : []),
  ];
  return { tabRef, openTabs: openTabsInScope(st.scope), url, title: title || null, observation: lines.join("\n") };
}

async function handleFill(action, tabRef, page, st, isAuth, setDispatched) {
  const elRef = action.element_ref ?? action.elementRef;
  const resolved = resolveEntry(elRef, st);
  if (!resolved.ok) return { done: true, result: makeStaleTargetResult("fill", resolved.reason, tabRef, page, st) };
  const { obs, entry } = resolved;
  const fillRes = await executeNativeVerifiedFill(
    page,
    obs,
    entry,
    String(action.value ?? ""),
    {
      rejectFileInput: false,
      requireUniqueLocator: false,
      allowSubmitterDisabledChange: false,
      checkOcclusion: false,
      enforceMaxLength: false,
      scrollBeforeVerify: false,
    },
    setDispatched,
  );
  if (!fillRes.ok) {
    if (fillRes.uncertain) return { done: true, result: makeDispatchUncertainResult("fill", tabRef, page, st, isAuth) };
    return { done: true, result: makeStaleTargetResult("fill", fillRes.reason, tabRef, page, st) };
  }
  recordChange(st, isAuth, `filled ${elRef}`);
  return { done: false, observeOptions: { expectedTarget: entry } };
}

function findStaticFillFieldViolation(entry, val) {
  if (entry.meta.tag === "input" && entry.meta.inputType === "file") return "file_input_not_allowed";
  if (entry.meta.inert) return "element_inert";
  if (entry.meta.disabled || entry.aria.disabled) return "element_disabled";
  if (!entry.meta.editable) return "element_not_editable";
  if (entry.meta.readOnly) return "element_readonly";
  if (entry.meta.tag === "input" && !isValidHtmlConstrainedInputValue(entry.meta.inputType, val)) {
    return "invalid_fill_value";
  }
  if (entry.meta.maxLength >= 0 && val.length > entry.meta.maxLength) return "maxlength_exceeded";
  return null;
}

async function preflightBatchFieldReadOnly(page, item, verifyOpts) {
  const scrolled = await scrollIntoViewVerified(page, item.obs, item.entry, verifyOpts);
  if (!scrolled.ok) return scrolled;
  const vLive = await verifyTargetFresh(page, item.obs, item.entry, {
    ...verifyOpts,
    checkOcclusion: true,
    probeFillValue: item.val,
  });
  const chk = checkFillVerificationConstraints(vLive, item.val, {
    checkOcclusion: true,
    occludedReason: "overlay_occluded",
    probeFillValue: item.val,
    enforceMaxLength: true,
    order: READ_ONLY_FILL_CONSTRAINT_ORDER,
  });
  return chk.ok ? { ok: true, vLive } : chk;
}

function deriveObservedFillSlice(entry, val, observedSlice) {
  if (
    !observedSlice ||
    typeof observedSlice.start !== "number" ||
    typeof observedSlice.len !== "number" ||
    observedSlice.start < 0 ||
    observedSlice.len < 3
  ) {
    return null;
  }
  const normVal = entry.meta.tag === "textarea" ? val.replace(/\r\n?/g, "\n") : val;
  const derived = normVal.slice(observedSlice.start, observedSlice.start + observedSlice.len);
  return derived.trim().length >= 3 ? derived : null;
}

async function handleFillFields(action, tabRef, page, st, isAuth, setDispatched) {
  if (isAuth) {
    return {
      done: true,
      result: makeActionFailure(
        tabRef,
        strictAuthOriginPath(page.url()) || null,
        "fillFields is only supported on isolated browser sessions; use single-field fill on authenticated sessions.",
        makeFailure("fillFields: authenticated_not_supported", st),
      ),
    };
  }
  const parsedBatch = validateFillFieldsBatchParam(action.fields);
  if (!parsedBatch.ok) {
    return {
      done: true,
      result: makeActionFailure(
        tabRef,
        sanitizeUrl(page.url(), false) || null,
        parsedBatch.error,
        makeFailure("fillFields: invalid_args", st),
        { completedCount: 0, failedIndex: parsedBatch.failedIndex, failedRef: parsedBatch.failedRef, fieldResults: [] },
      ),
    };
  }

  const batchFields = parsedBatch.fields;
  const batchValues = batchFields.map((item) => item.value);
  const batchPwRefs = new Set();
  const fieldResults = batchFields.map((item, idx) => ({ index: idx, elementRef: item.elementRef, status: "skipped" }));

  const failBatch = async ({ completedCount, failedIndex, failedRef, reason, preValidation, captureSnapshot }) => {
    const safeReason =
      reason === "dispatch_uncertain" || Object.prototype.hasOwnProperty.call(STALE_REASON_MESSAGES, reason)
        ? reason
        : "verify_failed";
    fieldResults[failedIndex] = { index: failedIndex, elementRef: failedRef, status: "failed", reason: safeReason };
    if (safeReason === "document_changed" || safeReason === "dispatch_uncertain") st.observation = null;
    const detail =
      safeReason === "dispatch_uncertain"
        ? "Action dispatch was attempted and its outcome is uncertain; run inspect before retrying."
        : STALE_REASON_MESSAGES[safeReason];
    const prefix = preValidation
      ? `fillFields pre-validation failed at field[${failedIndex}] (${failedRef}): ${detail} No fields were modified.`
      : `fillFields stopped at field[${failedIndex}] (${failedRef}) after ${completedCount} of ${batchFields.length} field(s): ${detail}`;
    let url = scrubInputValuesForNoEcho(sanitizeUrl(page.url(), false), batchValues) || null;
    let title = null;
    let observation = prefix;
    if (captureSnapshot && !page.isClosed?.()) {
      try {
        const snap = await buildObservation(tabRef, page, {
          forceFocusDrifted: true,
          suppressValueSnippetsForRefs: batchPwRefs,
          redactInputValues: batchValues,
        });
        url = snap.url ?? url;
        title = snap.title ?? null;
        observation = snap.observation ? `${prefix}\n${snap.observation}` : prefix;
      } catch {
        st.observation = null;
      }
    }
    return {
      done: true,
      result: makeActionFailure(tabRef, url, observation, makeFailure(`fillFields[${failedIndex}]: ${safeReason}`, st, [], batchValues), {
        title,
        completedCount,
        failedIndex,
        failedRef,
        fieldResults,
      }),
    };
  };
  const failPreflight = (idx, elRef, reason) =>
    failBatch({ completedCount: 0, failedIndex: idx, failedRef: elRef, reason, preValidation: true, captureSnapshot: false });

  // Phase 1A: Fast static / cached observation pre-validation across EVERY field (zero DOM side-effects).
  const resolvedItems = [];
  for (let i = 0; i < batchFields.length; i += 1) {
    const { elementRef: elRef, value: val } = batchFields[i];
    const resolved = resolveEntry(elRef, st);
    if (!resolved.ok) return failPreflight(i, elRef, resolved.reason);
    const staticReason = findStaticFillFieldViolation(resolved.entry, val);
    if (staticReason) return failPreflight(i, elRef, staticReason);
    batchPwRefs.add(resolved.entry.pwRef);
    resolvedItems.push({ elRef, val, obs: resolved.obs, entry: resolved.entry });
  }

  const batchVerifyOpts = {
    requireEditable: true,
    requireFocused: false,
    requireActionable: true,
    rejectFileInput: true,
    requireUniqueLocator: true,
    allowSubmitterDisabledChange: true,
  };

  // Phase 1B-1: Read-only live DOM, uniqueness, constrained-value & static occlusion sweep (zero pointer moves).
  for (let i = 0; i < resolvedItems.length; i += 1) {
    const chk = await preflightBatchFieldReadOnly(page, resolvedItems[i], batchVerifyOpts);
    if (!chk.ok) return failPreflight(i, resolvedItems[i].elRef, chk.reason);
  }

  // Phase 1B-2: Hover-overlay stability sweep across `0..n-1` using the shared hover helper.
  if (hasExplicitMouse(page)) {
    for (let i = 0; i < resolvedItems.length; i += 1) {
      const item = resolvedItems[i];
      const chk = await preflightBatchFieldReadOnly(page, item, batchVerifyOpts);
      if (!chk.ok) return failPreflight(i, item.elRef, chk.reason);
      const hover = await verifyPointHoverStability(page, item.obs, item.entry, chk.vLive, {
        verifyOpts: batchVerifyOpts,
        occludedReason: "overlay_occluded",
        probeFillValue: item.val,
        enforceMaxLength: true,
        val: item.val,
      });
      if (!hover.ok) return failPreflight(i, item.elRef, hover.reason);
    }
  }

  // Phase 1C: Final read-only preflight confirmation sweep after all hover probes finish (catches
  // later hover handlers disabling/occluding earlier fields with 0 writes, `m-5903`).
  if (resolvedItems.length > 1) {
    for (let i = 0; i < resolvedItems.length; i += 1) {
      const chk = await preflightBatchFieldReadOnly(page, resolvedItems[i], batchVerifyOpts);
      if (!chk.ok) return failPreflight(i, resolvedItems[i].elRef, chk.reason);
    }
  }

  // Phase 2: Ordered native Playwright execution (`0..n-1`), stopping immediately on first failure.
  let completedCount = 0;
  for (let k = 0; k < resolvedItems.length; k += 1) {
    const { elRef, val, obs, entry } = resolvedItems[k];
    const stepRes = await executeNativeVerifiedFill(
      page,
      obs,
      entry,
      val,
      {
        rejectFileInput: true,
        requireUniqueLocator: true,
        allowSubmitterDisabledChange: true,
        checkOcclusion: true,
        enforceMaxLength: true,
        scrollBeforeVerify: true,
        probeFillValue: val,
        verifyEditOutcome: true,
      },
      setDispatched,
    );
    if (!stepRes.ok) {
      const derivedSlice = deriveObservedFillSlice(entry, val, stepRes.observedSlice);
      if (derivedSlice) batchValues.push(derivedSlice);
      if (completedCount > 0) st.structuralChangeCount += 1;
      return failBatch({
        completedCount,
        failedIndex: k,
        failedRef: elRef,
        reason: stepRes.reason,
        preValidation: false,
        captureSnapshot: !stepRes.uncertain,
      });
    }
    fieldResults[k] = { index: k, elementRef: elRef, status: "filled" };
    completedCount += 1;
    pushBounded(st.domChanges, `filled ${elRef}`);
  }

  st.structuralChangeCount += 1;
  const lastEntry = resolvedItems[resolvedItems.length - 1].entry;
  const freshObs = await buildObservation(tabRef, page, {
    expectedTarget: lastEntry,
    suppressValueSnippetsForRefs: batchPwRefs,
    redactInputValues: batchValues,
  });
  return {
    done: true,
    result: { ok: true, ...freshObs, failure: null, completedCount, fieldResults },
  };
}

async function handlePress(action, tabRef, page, st, isAuth, setDispatched) {
  const elRef = action.element_ref ?? action.elementRef ?? null;
  const parsedKey = parseKeyChord(action.key);
  const elRefErr = validateElementRefParam(elRef);
  if (!parsedKey.ok || elRefErr) {
    return {
      done: true,
      result: makeActionFailure(
        tabRef,
        currentPageSafeUrl(page, isAuth),
        !parsedKey.ok ? parsedKey.error : elRefErr,
        makeFailure("press: invalid_args", st),
      ),
    };
  }

  let observeOptions = {};
  if (elRef !== null) {
    const resolved = resolveEntry(elRef, st);
    if (!resolved.ok) return { done: true, result: makeStaleTargetResult("press", resolved.reason, tabRef, page, st) };
    const { obs, entry } = resolved;
    const pressOpts = { requireEditable: false, requireActionable: true, rejectAmbiguousFocus: parsedKey.activating };
    const v1 = await verifyTargetFresh(page, obs, entry, { ...pressOpts, requireFocused: false });
    if (!v1.ok) return { done: true, result: makeStaleTargetResult("press", v1.reason, tabRef, page, st) };
    if (!v1.isFocused) {
      try {
        await page.getByRef(entry.pwRef).focus({ timeout: 2000 });
      } catch {
        const vErr = await verifyTargetFresh(page, obs, entry, { ...pressOpts, requireFocused: true });
        return { done: true, result: makeStaleTargetResult("press", !vErr.ok ? vErr.reason : "pre_dispatch_failed", tabRef, page, st) };
      }
      const v2 = await verifyTargetFresh(page, obs, entry, { ...pressOpts, requireFocused: true });
      if (!v2.ok) return { done: true, result: makeStaleTargetResult("press", v2.reason, tabRef, page, st) };
    }
    const chordRes = await executeVerifiedChordPress(page, obs, entry, parsedKey, parsedKey.activating, setDispatched);
    if (!chordRes.ok) return { done: true, result: makeStaleTargetResult("press", chordRes.reason, tabRef, page, st) };
    if (parsedKey.activating) observeOptions = { expectedTarget: entry };
  } else if (parsedKey.activating) {
    const obs = st.observation;
    if (!obs || obs.docLoadSeq !== st.docLoadSeq) {
      return {
        done: true,
        result: makePressFocusRefusal(st.lastClearedByReload ? "document_changed" : "no_focused_control", tabRef, page, st),
      };
    }
    if (obs.focusDrifted) return { done: true, result: makePressFocusRefusal("focus_drifted", tabRef, page, st) };
    if (!obs.focusedTarget) return { done: true, result: makePressFocusRefusal("no_focused_control", tabRef, page, st) };
    const target = obs.focusedTarget;
    const vFocus = await verifyTargetFresh(page, obs, target, {
      requireEditable: false,
      requireFocused: true,
      requireActionable: true,
      rejectAmbiguousFocus: true,
    });
    if (!vFocus.ok) return { done: true, result: makePressFocusRefusal(vFocus.reason, tabRef, page, st) };
    const chordRes = await executeVerifiedChordPress(page, obs, target, parsedKey, true, setDispatched);
    if (!chordRes.ok) return { done: true, result: makePressFocusRefusal(chordRes.reason, tabRef, page, st) };
    observeOptions = { expectedTarget: target };
  } else {
    // Untargeted non-activating chord: always release held modifiers in `finally` (`m-5820`).
    await withHeldModifiers(page, parsedKey.modifiers, async () => {
      setDispatched(true);
      await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
      setDispatched(false);
    });
  }

  recordChange(st, isAuth, "pressed key");
  return { done: false, observeOptions };
}

async function handleWait(action, page, st) {
  const prevObs = st.observation;
  const prevFocused = prevObs?.focusedTarget ?? null;
  const parsedTimeout = Number(action.timeout_ms ?? action.timeoutMs ?? 5000);
  const timeout = Math.min(30000, Math.max(100, Number.isFinite(parsedTimeout) ? parsedTimeout : 5000));
  if (action.selector && action.text) {
    const deadline = Date.now() + timeout;
    const h = await page.waitForSelector(action.selector, { timeout });
    if (h && typeof h.dispose === "function") await h.dispose().catch(() => {});
    const remaining = deadline - Date.now();
    if (remaining <= 0) throw new Error("wait timed out before text matched");
    await page.getByText(action.text).first().waitFor({ timeout: remaining });
  } else if (action.selector) {
    const h = await page.waitForSelector(action.selector, { timeout });
    if (h && typeof h.dispose === "function") await h.dispose().catch(() => {});
  } else if (action.text) {
    await page.getByText(action.text).first().waitFor({ timeout });
  } else {
    await page.waitForTimeout(Math.min(timeout, 5000));
  }
  return {
    done: false,
    observeOptions: { preserveFocusFrom: prevFocused, prevFocusDrifted: Boolean(prevObs?.focusDrifted) },
  };
}

async function handlePerformError(kind, tabRef, page, st, isAuth, dispatched, err) {
  if (dispatched) return makeDispatchUncertainResult(kind, tabRef, page, st, isAuth);
  const safeUrl = currentPageSafeUrl(page, isAuth);
  if (err?.cf4Code === "no-picture") return makeActionFailure(tabRef, safeUrl, err.message, makeFailure(kind, st));
  if (isAuth) {
    const safeStep = KNOWN_ACTION_KINDS.has(kind) ? kind : "action";
    return makeActionFailure(tabRef, safeUrl, "authenticated browser action failed", makeFailure(safeStep, st));
  }
  const stepLabel = `${kind}: ${sanitizeText(err?.message || String(err), 160)}`;
  let title = null;
  try {
    title = sanitizeText(await page.title(), 256) || null;
  } catch {
    title = null;
  }
  return makeActionFailure(tabRef, safeUrl, `Action ${kind} failed.`, makeFailure(stepLabel, st), { title });
}

async function handlePerform(params) {
  const action = params?.action;
  if (!action || typeof action !== "object") throw new Error("missing action payload");
  const kind = action.action;
  const scope = scopeOf(params);
  const isAuth = isStanding();

  if (kind === "closeSession") return handleCloseSession();
  if (kind === "selectTab") return handleSelectTab(action, scope, isAuth);
  if (kind === "closeTab") return handleCloseTab(action, scope, isAuth);

  const { tabRef, page } = await ensureActivePage(scope);
  const st = tabState.get(tabRef);
  await st.prepared;
  if (ACTS_ON_PAGE.has(kind)) {
    const isWholePage = Boolean(st.siteBlock?.challenge);
    if (isWholePage || (await aimsAtBotCheck(action, page, st))) {
      return refuseBotCheck(isWholePage ? BOT_CHECK_TEXT : EMBEDDED_BOT_CHECK_TEXT, tabRef, page, st);
    }
  }
  let dispatched = false;
  const setDispatched = (v) => {
    dispatched = v;
  };

  try {
    let outcome;
    switch (kind) {
      case "open":
        outcome = await handleOpen(action, page, st, isAuth);
        break;
      case "inspect":
        outcome = { done: false, observeOptions: {} };
        break;
      case "screenshot":
        outcome = { done: false };
        break;
      case "click":
        outcome = await handleClick(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "hover":
        outcome = await handleHover(action, tabRef, page, st, isAuth);
        break;
      case "scroll":
        outcome = await handleScroll(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "upload":
        outcome = await handleUpload(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "download":
        outcome = await handleDownload(action, tabRef, page, st, isAuth, setDispatched, params);
        break;
      case "fill":
        outcome = await handleFill(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "fillFields":
        outcome = await handleFillFields(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "press":
        outcome = await handlePress(action, tabRef, page, st, isAuth, setDispatched);
        break;
      case "wait":
        outcome = await handleWait(action, page, st);
        break;
      default:
        throw new Error(`unsupported browser action ${kind}`);
    }
    if (outcome.done) return outcome.result;

    if (await needsSignIn(page, st, outcome.requestedUrl || null)) {
      st.observation = null;
      return makeActionFailure(
        tabRef,
        strictAuthOriginPath(page.url()) || null,
        "The owner is not signed in here. Use request-login (MCP requestLogin) with this site's URL and a reason. Other sites and tabs keep working.",
        makeFailure("sign_in_required", st),
      );
    }
    const obs =
      kind === "screenshot"
        ? await captureScreenshot(action, tabRef, page, st, isAuth, params.imagePath)
        : await buildObservation(tabRef, page, outcome.observeOptions || {});
    return { ok: true, ...obs, ...outcome.extra, failure: null };
  } catch (err) {
    return handlePerformError(kind, tabRef, page, st, isAuth, dispatched, err);
  }
}

// =============================================================================
// 8. Layer 3 Diagnostics & JSON-RPC Main Loop
// =============================================================================

async function runLighthouseDiagnostic(pw, targetUrl, params) {
  const lighthouseFn = await resolveLocalLighthouse(params.lighthouseModule, Boolean(params.isPlaywrightExternal));
  if (!lighthouseFn) {
    throw makeTypedError("unavailable", "Lighthouse diagnostic runner is not installed on this host.");
  }
  const port = await allocateLoopbackPort();
  let diagBrowser = null;
  try {
    diagBrowser = await pw.chromium.launch(
      launchChromiumOptions(["--remote-debugging-address=127.0.0.1", `--remote-debugging-port=${port}`]),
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
      kind: "lighthousePerformanceSeo",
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
    if (diagBrowser) await diagBrowser.close().catch(() => {});
  }
}

async function runInternalTraceDiagnostic(pw, targetUrl) {
  let diagBrowser = null;
  let diagContext = null;
  try {
    diagBrowser = await pw.chromium.launch(launchChromiumOptions());
    diagContext = await diagBrowser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await diagContext.newPage();
    const failed = [];
    page.on("response", (res) => {
      if (res.status() >= 400) failed.push(`${res.status()} ${strictOriginPath(res.url())}`);
    });
    await page.addInitScript(() => {
      window.__cf4LcpMs = null;
      try {
        new PerformanceObserver((list) => {
          const entries = list.getEntries();
          if (entries.length > 0) {
            const val = entries[entries.length - 1].startTime;
            if (typeof val === "number" && Number.isFinite(val) && val >= 0) window.__cf4LcpMs = Math.round(val);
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
        if (typeof last === "number" && Number.isFinite(last) && last >= 0) realLcp = Math.round(last);
      }
      return {
        lcpMs: realLcp,
        fcpMs: fcp && typeof fcp.startTime === "number" ? Math.round(fcp.startTime) : null,
        ttfbMs: nav && typeof nav.responseStart === "number" ? Math.round(nav.responseStart) : null,
        domInteractiveMs: nav && typeof nav.domInteractive === "number" ? Math.round(nav.domInteractive) : null,
      };
    });

    const issues = [];
    if (status >= 400) issues.push(`Main document returned HTTP ${status}.`);
    for (const f of failed.slice(0, 8)) issues.push(`Failed resource: ${f}`);
    const lcpMs = typeof metrics.lcpMs === "number" && metrics.lcpMs >= 0 ? metrics.lcpMs : null;
    return {
      kind: "internalTraceMetrics",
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
    if (diagContext) await diagContext.close().catch(() => {});
    if (diagBrowser) await diagBrowser.close().catch(() => {});
  }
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
  return kind === "lighthousePerformanceSeo"
    ? runLighthouseDiagnostic(pw, targetUrl, params)
    : runInternalTraceDiagnostic(pw, targetUrl);
}

for (const sig of ["SIGTERM", "SIGINT", "SIGHUP"]) {
  process.on(sig, () => {
    void shutdownAndExit(0);
  });
}

function scopeOf(params) {
  return params?.scope ?? 0;
}

const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
// Calls run in order within a scope; one holder's slow action never holds up another's.
const chainByScope = new Map();

rl.on("line", (rawLine) => {
  const line = rawLine.trim();
  if (!line) return;
  let req;
  try {
    req = JSON.parse(line);
  } catch {
    return;
  }
  const scope = scopeOf(req.params);
  // Closing a scope must not wait for the action it is cutting short.
  const before = req.method === "closeScope" ? Promise.resolve() : (chainByScope.get(scope) ?? Promise.resolve());
  const run = before.then(async () => {
    const id = req.id;
    try {
      let result;
      if (req.method === "init") {
        result = await handleInit(req.params || {});
      } else if (req.method === "perform") {
        result = await handlePerform(req.params || {});
      } else if (req.method === "closeScope") {
        await closeScope(scope);
        chainByScope.delete(scope);
        result = { closed: true };
      } else if (req.method === "showOwnerTab") {
        await showOwnerTab(req.params);
        result = { shown: true };
      } else if (req.method === "releaseOwnerTab") {
        releaseOwnerTab(req.params);
        result = { released: true };
      } else if (req.method === "diagnose") {
        result = await handleDiagnose(req.params || {});
      } else if (req.method === "close") {
        await closeBrowserResources();
        tellHost({ id, ok: true, result: { closed: true } });
        void shutdownAndExit(0);
        return;
      } else {
        throw makeTypedError("unsupported", `unknown RPC method ${req.method}`);
      }
      tellHost({ id, ok: true, result });
    } catch (err) {
      const code = typeof err?.cf4Code === "string" ? err.cf4Code : "adapter-error";
      const isAuthMode = isStanding() || req?.params?.mode === "standing";
      tellHost({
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
  if (req.method !== "closeScope") chainByScope.set(scope, run);
});

rl.on("close", () => {
  void shutdownAndExit(0);
});
