// ConsensFlow 4 host-private Playwright library adapter (`BCU-08`, `m-4556`, `T-1807`, `m-5798`).
//
// Strictly line-delimited JSON-RPC over private stdin/stdout pipes:
// - Zero TCP debug ports or exposed CDP endpoints for automation sessions.
// - Zero dependency on personal Chrome profiles or Playwright browser extensions.
// - Chromium sandbox enforced ON by default (`chromiumSandbox: true`) unless explicit opt-in.
// - Uses public, documented `playwright-core` 1.66.0 APIs for element discovery, targeting, and
//   actions (`page.ariaSnapshotJSON({ mode: "ai" })`, `page.getByRef(ref)`, native `.click()`,
//   `.focus()`, `.fill()`, and `page.keyboard.*`) — zero hand-rolled DOM selector engine and
//   zero direct `.value` setters or synthetic `input`/`change` events.
// - Minimal, explicitly scoped read-only supplements cover ONLY the four facts omitted by
//   `ariaSnapshotJSON`:
//     1. HTML sensitive-field / readOnly / input-type / non-editable target attributes for
//        authenticated redaction, target identity binding, and pre-focus constrained input syntax
//        validation (never reading editable `.value` and never falling back to ancestor
//        `innerText`/`textContent`).
//     2. Owning `<form>` live object identity (`WeakMap`), resolved `action`/`formaction`
//        (including empty default actions following `pushState`), and implicit default submitter
//        identity (including `<input type="image">`).
//     3. Prototype-free closed shadow-root detection via Playwright's public Chromium CDP session
//        (`context.newCDPSession(page)` + `DOM.describeNode`), catching both JS `attachShadow` and
//        declarative `<template shadowrootmode="closed">` with zero page prototype mutation.
//     4. Read-only `elementFromPoint` occlusion wait before hover/click and temporary non-mutating
//        event-capture guard during native `locator.fill()` to cancel focus-stealing `beforeinput`
//        and `selectionchange` handlers before text can reach a foreign input.
// - Authenticated (`controlledPersistent`) mode emits ONLY strict structured metadata
//   (`origin+pathname`, redacted safe title, structural element catalog with short strictly
//   sanitized non-sensitive control labels — NEVER body text, container text, form input values,
//   password/OTP fields, tokens/secrets, query strings, fragments, console errors, or raw vendor
//   errors).
// - Layer 3 diagnostics invoke real local `lighthouse` when installed (returning `unavailable`
//   instead of synthetic scores when absent) and real `largest-contentful-paint` entries only.
// - Exits cleanly on stdin EOF (parent-death containment) or SIGTERM/SIGINT/SIGHUP.

import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import readline from "node:readline";
import { pathToFileURL } from "node:url";

const MAX_ITEMS = 16;
const MAX_ITEM_CHARS = 240;
const MAX_OBSERVATION_CHARS = 14000;
const MAX_OBSERVATION_CONTROLS = 60;
const MAX_AUTH_LABEL_CHARS = 64;
const MAX_AUTH_RAW_LABEL_CHARS = 2048;
const MAX_PRESS_KEY_BYTES = 64;
const MAX_ELEMENT_REF_BYTES = 128;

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

const INTERACTIVE_ARIA_ROLES = new Set([
  "button",
  "link",
  "textbox",
  "searchbox",
  "combobox",
  "spinbutton",
  "checkbox",
  "radio",
  "switch",
  "tab",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "slider",
  "option",
  "treeitem",
]);
const EDITABLE_ARIA_ROLES = new Set(["textbox", "searchbox", "combobox", "spinbutton"]);
const ACTION_ARIA_ROLES = new Set([
  "button",
  "menuitem",
  "menuitemcheckbox",
  "menuitemradio",
  "tab",
  "checkbox",
  "radio",
  "switch",
  "slider",
  "option",
  "treeitem",
]);
const LIVE_ARIA_ROLES = new Set(["status", "alert", "log", "timer", "marquee", "progressbar"]);
const SEMANTIC_CONTAINER_ROLES = new Set([
  "row",
  "listitem",
  "form",
  "group",
  "radiogroup",
  "dialog",
  "alertdialog",
  "region",
  "tabpanel",
  "article",
]);
const NESTED_BOUNDARY_ROLES = new Set(["row", "listitem", "dialog", "alertdialog", "form", "table", "grid", "treegrid"]);

const CANONICAL_MODIFIERS = new Map([
  ["shift", "Shift"],
  ["control", "Control"],
  ["alt", "Alt"],
  ["meta", "Meta"],
  ["controlormeta", "ControlOrMeta"],
]);
const ACTIVATING_BASE_KEYS = new Set(["enter", "numpadenter", "return", "space", "spacebar"]);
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
  element_hidden: "Target element is no longer visible; run inspect to refresh.",
  element_inert: "Target element is inert and cannot be interacted with; run inspect to refresh.",
  element_disabled: "Target element is disabled; run inspect to refresh.",
  element_not_editable: "Target element is not editable; run inspect to refresh.",
  element_readonly: "Target element is read-only; run inspect to refresh.",
  file_input_not_allowed: "Target element is a file input; fillFields only supports ordinary fillable controls.",
  iframe_not_allowed: "Target element is inside an iframe; fillFields only supports main-frame controls.",
  maxlength_exceeded: "Provided value exceeds the target input's maxlength constraint.",
  not_unique_target: "Target element reference did not match a unique live control; run inspect to refresh.",
  overlay_occluded: "Target element is obscured or covered by an overlay; run inspect to refresh.",
  invalid_fill_value: "Target input does not accept the provided value; existing value was not changed.",
  fill_not_applied: "Target control did not retain the provided value after fill; run inspect to verify its current state.",
  ambiguous_focus: "Target control uses a closed shadow root whose internal focus cannot be verified; run inspect to refresh.",
  focus_drifted: "Focused control drifted since last observation; run inspect or pass element_ref.",
  no_focused_control: "No verified focused control for activating key; run inspect or pass element_ref.",
  pre_dispatch_failed: "Target element could not be interacted with before dispatch; run inspect to refresh.",
  verify_failed: "Target element could not be verified on the current page; run inspect to refresh.",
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
  element_hidden: "Focused control is no longer visible; run inspect or pass element_ref.",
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
let tabCounter = 0;
let activeTabRef = null;
let generation = 0;
const liveObjIdSymbolKey = `cf4_obj_id_${crypto.randomBytes(16).toString("hex")}`;
const fillGuardSymbolKey = `cf4_fill_guard_${crypto.randomBytes(16).toString("hex")}`;
const tabs = new Map(); // tabRef -> Page
const tabState = new Map(); // tabRef -> { consoleErrors, failedRequests, domChanges, structuralChangeCount, lastMainStatus, lastNavUrl, docLoadSeq, lastClearedByReload, cdpSession }
let activeObservation = null;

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
 * Strictly sanitizes a candidate interactive control label for `controlledPersistent` mode BEFORE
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
    if (rawKey.trim().length === 0) {
      return { ok: false, error: "press key must not be blank" };
    }
    if (/\s/.test(rawKey)) {
      return { ok: false, error: "press key must not contain spaces" };
    }
    const activating = ACTIVATING_BASE_KEYS.has(rawKey.toLowerCase());
    return { ok: true, modifiers: [], baseKey: rawKey, canonical: rawKey, activating };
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
  const canonical = [...modifiers, baseKey].join("+");
  return { ok: true, modifiers, baseKey, canonical, activating };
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
  const jan1Day = new Date(Date.UTC(year, 0, 1)).getUTCDay(); // 0=Sun, 4=Thu
  return jan1Day === 4 || (jan1Day === 3 && isLeapYear(year)) ? 53 : 52;
}

/**
 * Validates HTML5 constrained `<input>` syntax BEFORE calling `focus()` or `loc.fill()` so invalid
 * values leave existing data untouched with zero events (`m-5792`, `m-5820`, `m-5903`).
 */
function isValidHtmlConstrainedInputValue(inputType, raw) {
  const s = String(raw ?? "");
  if (inputType === "number") {
    if (s === "") return true;
    return HTML_NUMBER_RE.test(s) && Number.isFinite(Number(s));
  }
  if (inputType === "range") {
    return s !== "" && HTML_NUMBER_RE.test(s) && Number.isFinite(Number(s));
  }
  if (inputType === "date") {
    return s === "" || isValidHtmlDate(s);
  }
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
  if (inputType === "time") {
    return s === "" || HTML_TIME_RE.test(s);
  }
  if (inputType === "datetime-local") {
    if (s === "") return true;
    const sepIdx = s.indexOf("T") >= 0 ? s.indexOf("T") : s.indexOf(" ");
    if (sepIdx < 0) return false;
    return isValidHtmlDate(s.slice(0, sepIdx)) && HTML_TIME_RE.test(s.slice(sepIdx + 1));
  }
  if (inputType === "color") {
    return HTML_COLOR_RE.test(s);
  }
  return true;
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
      if (changed) {
        out = nextOut + out.slice(cursor);
      }
    }
  }
  return out;
}

function launchChromiumOptions(extra = {}, launchMode = mode) {
  const isDisposable = launchMode === "disposable";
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

function clearActiveObservation() {
  activeObservation = null;
}

function attachPageListeners(tabRef, page) {
  const st = {
    consoleErrors: [],
    failedRequests: [],
    domChanges: [],
    structuralChangeCount: 0,
    lastMainStatus: null,
    lastNavUrl: "",
    docLoadSeq: 0,
    lastClearedByReload: false,
    cdpSession: null,
  };
  tabState.set(tabRef, st);

  page.on("domcontentloaded", () => {
    st.docLoadSeq += 1;
    if (activeObservation && activeObservation.tabRef === tabRef) {
      st.lastClearedByReload = true;
      activeObservation = null;
    }
  });
  page.on("console", (msg) => {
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
    if (activeObservation && activeObservation.tabRef === tabRef) {
      activeObservation = null;
    }
    if (st.cdpSession) {
      const cdp = st.cdpSession;
      st.cdpSession = null;
      cdp.detach?.().catch(() => {});
    }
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

// =============================================================================
// Public Playwright `ariaSnapshotJSON({ mode: "ai" })` indexing & context logic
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
  if (!node || node.role !== "generic" || !parent || !Array.isArray(parent.children)) {
    return false;
  }
  for (const sib of parent.children) {
    if (sib && sib !== node && typeof sib === "object" && sib.role === "generic" && ariaNodeHasContent(sib)) {
      return true;
    }
  }
  return false;
}

/**
 * Collects child accessible names/roles inside an interactive control (e.g. `<button><img alt="Save">`)
 * purely from the public `ariaSnapshotJSON` node, skipping editable controls and live regions.
 */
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
    if (typeof n !== "object") return;
    if (EDITABLE_ARIA_ROLES.has(n.role) || LIVE_ARIA_ROLES.has(n.role)) return;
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
 * values. Captures row/item labels, headings, `<a href>` link text & URLs (linked table rows!),
 * and `<img alt>` names so enclosing record changes (`"One"` -> `"Two"`, `"Jane"` -> `"Joe"`)
 * always change `contextDigest`.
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
    if (typeof node !== "object") return;
    if (excludeRef && node.ref === excludeRef) return;
    const r = node.role || "";
    if (EDITABLE_ARIA_ROLES.has(r) || LIVE_ARIA_ROLES.has(r) || ACTION_ARIA_ROLES.has(r)) {
      return;
    }
    if (depth > 0 && NESTED_BOUNDARY_ROLES.has(r)) {
      return;
    }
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
    if (typeof node.text === "string" && node.text.trim()) {
      pushTextToken(node.text);
    }
    if (Array.isArray(node.children)) {
      for (const ch of node.children) walk(ch, depth + 1);
    }
  };
  if (Array.isArray(containerNode.children)) {
    for (const ch of containerNode.children) walk(ch, 0);
  }
  const hasContext = sigTokens.length > 0;
  return {
    hasContext,
    contextDigest: sha256(sigTokens.join("\u001f")),
    displayLabel: displayParts.join(" ").replace(/\s+/g, " ").trim().slice(0, 64),
  };
}

function buildAncestorRecords(ancestors, targetRef) {
  const records = [];
  let hasNamedOrRepeatedItem = false;

  // Walk nearest ancestor first (up to 4 enclosing records).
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

  // Fallback for a single enclosing `generic` record wrapper (e.g. `<div class="record">One <button>Save</button></div>`)
  // when no semantic container or repeated peer `generic` item matched yet.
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

/**
 * Indexes a `page.ariaSnapshotJSON({ mode: "ai" })` tree in pure JS.
 * Returns `{ byRef: Map<pwRef, IndexedNode>, ordered: IndexedNode[], activeNodes: IndexedNode[] }`.
 */
const MAX_FILL_FIELDS = 16;
const MAX_FILL_FIELDS_TOTAL_BYTES = 16 * 1024;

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

function indexAriaTree(rawTree) {
  const roots = Array.isArray(rawTree) ? rawTree : rawTree && typeof rawTree === "object" ? [rawTree] : [];
  const byRef = new Map();
  const duplicateRefs = new Set();
  const ordered = [];
  const activeNodes = [];

  const visit = (node, parent, ancestors) => {
    if (!node || typeof node !== "object") return;
    const role = String(node.role || "");
    const ref = typeof node.ref === "string" && node.ref ? node.ref : null;
    const isInteractive = Boolean(ref && INTERACTIVE_ARIA_ROLES.has(role));

    if (isInteractive) {
      if (byRef.has(ref)) {
        duplicateRefs.add(ref);
      }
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
        editableRole: EDITABLE_ARIA_ROLES.has(role),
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
        if (ch && typeof ch === "object") {
          visit(ch, node, nextAncestors);
        }
      }
    }
  };

  for (const r of roots) {
    visit(r, null, []);
  }
  return { byRef, duplicateRefs, ordered, activeNodes };
}

// =============================================================================
// Minimal, read-only HTML supplement (ONLY facts absent from ariaSnapshotJSON)
// =============================================================================

/**
 * Runs via `page.getByRef(pwRef).evaluate(readMinimalControlMeta, arg)` on a single Playwright-resolved
 * element. Reads ONLY HTML facts omitted by `ariaSnapshotJSON({ mode: "ai" })`:
 *   1. `tag`, `rawType`, `inputType`, `readOnly`, `editable`, `disabled`, `inert`
 *   2. Sensitive-field attributes & unclipped safe label candidate (never reading editable `.value`)
 *   3. Owning `<form>` full resolved `action` (incl. query/fragment) + implicit default submitter
 *   4. Optional read-only `elementFromPoint` occlusion check (including ancestor frames when `arg.checkOcclusion` is true).
 */
function readMinimalControlMeta(el, arg) {
  if (!el || el.nodeType !== 1 || !el.isConnected) {
    return { connected: false };
  }
  const SENSITIVE_RE =
    /(password|passwd|passphrase|passcode|pwd|(?<![a-z0-9])(?:pass|sid|sig)(?![a-z0-9])|signature|otp|totp|token|access[-_\s]?token|refresh[-_\s]?token|id[-_\s]?token|secret|client[-_\s]?secret|code|pin|cvv|cvc|ssn|one-time-code|cc-number|cc-csc|mfa|2fa|verify|auth|api[-_\s]?key|apikey|bearer|credential|private[-_\s]?key|access[-_\s]?key|session[-_\s]?id|sessionid|recovery[-_\s]?key|seed[-_\s]?phrase|mnemonic)/i;
  const EDITABLE_TAGS = new Set(["input", "textarea", "select"]);
  const EDITABLE_ROLES = new Set(["textbox", "searchbox", "combobox", "spinbutton"]);
  const NON_FILLABLE_INPUT_TYPES = new Set(["button", "submit", "reset", "checkbox", "radio", "file", "image", "hidden"]);
  const KNOWN_INPUT_TYPES = new Set([
    "button", "checkbox", "color", "date", "datetime-local", "email", "file", "hidden", "image",
    "month", "number", "password", "radio", "range", "reset", "search", "submit", "tel", "text",
    "time", "url", "week",
  ]);
  const norm = (s) => String(s ?? "").replace(/\s+/g, " ").trim();
  const attr = (n, k) => (n && typeof n.getAttribute === "function" ? n.getAttribute(k) : null);
  const hasA = (n, k) => (n && typeof n.hasAttribute === "function" ? n.hasAttribute(k) : attr(n, k) !== null);
  const isCe = (n) => {
    if (!n || n.nodeType !== 1) return false;
    if (n.isContentEditable === true) return true;
    const ce = attr(n, "contenteditable");
    return ce !== null && String(ce).trim().toLowerCase() !== "false";
  };
  const isEditableNode = (n) => {
    if (!n || n.nodeType !== 1) return false;
    const t = (n.tagName || "").toLowerCase();
    if (EDITABLE_TAGS.has(t) || isCe(n)) return true;
    const r = norm(attr(n, "role") || "").toLowerCase();
    return Boolean(r && r.split(" ").some((tok) => EDITABLE_ROLES.has(tok)));
  };
  const insideEditable = (n) => {
    let cur = n && n.nodeType === 1 ? n : n?.parentElement || null;
    for (let d = 0; cur && d < 48; d += 1) {
      if (isEditableNode(cur)) return true;
      cur = cur.parentElement || (cur.parentNode?.host?.nodeType === 1 ? cur.parentNode.host : null);
    }
    return false;
  };
  const doc = el.ownerDocument || document;
  const win = doc.defaultView || (typeof window !== "undefined" ? window : null);
  const BLOCK_TAGS = new Set([
    "div", "p", "li", "tr", "td", "th", "section", "article", "header", "footer", "nav", "aside", "main",
    "h1", "h2", "h3", "h4", "h5", "h6", "dt", "dd", "blockquote", "pre", "figcaption",
  ]);
  const safeText = (n) => {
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
    if (t === "img" || t === "area") {
      return visHidden ? "" : norm(attr(n, "alt") || attr(n, "aria-label") || attr(n, "title") || "");
    }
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
        if (BLOCK_TAGS.has(chTag) && out && !out.endsWith(" ") && !piece.startsWith(" ")) {
          out += " ";
        }
        out += piece;
        if (BLOCK_TAGS.has(chTag) && !out.endsWith(" ")) {
          out += " ";
        }
      }
      // Always return the filtered child text even when empty; NEVER fall back to ancestor
      // `innerText`/`textContent` (prevents leaking `<label><textarea>`, hidden/CSS-hidden spans,
      // or contenteditable-only children in `controlledPersistent` mode).
      return out;
    }
    if (visHidden) return "";
    if (n.children && n.children.length > 0) {
      return norm(attr(n, "aria-label") || "");
    }
    return norm(attr(n, "aria-label") || n.innerText || n.textContent || "");
  };
  const resolveHref = (raw, fallbackToBase = false) => {
    const s = norm(raw || "");
    if (!s && !fallbackToBase) return "";
    try {
      const base = doc?.baseURI || win?.location?.href || "http://cf4.local/";
      return new URL(s, base).href;
    } catch {
      return s;
    }
  };
  // HTML Living Standard §4.10.21.3: omitted or empty `action`/`formaction` submits to the current
  // document URL (ignoring `<base href>`), while non-empty values resolve against `doc.baseURI`.
  const resolveFormAction = (rawAttr) => {
    const s = norm(rawAttr || "");
    if (!s) {
      return String(win?.location?.href || doc?.URL || doc?.baseURI || "");
    }
    return resolveHref(s, true);
  };
  // Native `.form` on form-associated elements is authoritative (`null` when `form="missing"`).
  // Only fall back to `closest("form")` when no native `.form` property exists.
  const formOwnerOf = (node) => {
    if (!node) return null;
    if ("form" in node && node.form !== undefined) return node.form;
    return typeof node.closest === "function" ? node.closest("form") : null;
  };
  const liveObjId = (node) => {
    if (!node || !arg?.objIdKey) return "0";
    const sym = Symbol.for(arg.objIdKey);
    let store = globalThis[sym];
    if (!store) {
      store = { map: new WeakMap(), next: 1 };
      try {
        Object.defineProperty(globalThis, sym, {
          value: store,
          enumerable: false,
          configurable: true,
          writable: false,
        });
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
  };

  const tag = (el.tagName || "").toLowerCase();
  const rawType = norm(attr(el, "type") || "").toLowerCase();
  const inputType = tag === "input" ? (KNOWN_INPUT_TYPES.has(rawType) ? rawType : "text") : "";
  const explicitRole = norm(attr(el, "role") || "").toLowerCase();
  const name = norm(attr(el, "name") || "");
  const id = norm(el.id || attr(el, "id") || "");
  const ariaLabel = norm(attr(el, "aria-label") || "");
  const title = norm(attr(el, "title") || "");
  const placeholder = norm(attr(el, "placeholder") || "");
  const autocomplete = norm(attr(el, "autocomplete") || "");

  // Structural `<label>` / `aria-labelledby` (in element's own tree root, excluding editable subtrees).
  const elTreeRoot = typeof el.getRootNode === "function" ? el.getRootNode() : doc;
  const labelParts = [];
  const labelledBy = norm(attr(el, "aria-labelledby") || "");
  if (labelledBy && elTreeRoot && typeof elTreeRoot.getElementById === "function") {
    for (const refId of labelledBy.split(" ")) {
      const refEl = refId ? elTreeRoot.getElementById(refId) : null;
      if (refEl && !insideEditable(refEl)) {
        const t = norm(safeText(refEl));
        if (t) labelParts.push(t);
      }
    }
  }
  if (labelParts.length === 0 && el.labels && el.labels.length > 0) {
    for (const lbl of el.labels) {
      if (lbl && !insideEditable(lbl)) {
        const t = norm(safeText(lbl));
        if (t) labelParts.push(t);
      }
    }
  }
  if (labelParts.length === 0 && id && elTreeRoot && typeof elTreeRoot.querySelector === "function") {
    try {
      const esc = typeof CSS !== "undefined" && typeof CSS.escape === "function" ? CSS.escape(id) : id;
      const lbl = elTreeRoot.querySelector(`label[for="${esc}"]`);
      if (lbl && !insideEditable(lbl)) {
        const t = norm(safeText(lbl));
        if (t) labelParts.push(t);
      }
    } catch {}
  }
  if (labelParts.length === 0 && typeof el.closest === "function") {
    const wrap = el.closest("label");
    if (wrap && !insideEditable(wrap)) {
      const t = norm(safeText(wrap));
      if (t) labelParts.push(t);
    }
  }
  const structuralLabel = norm(labelParts.join(" "));

  const isButtonInput = tag === "input" && (inputType === "submit" || inputType === "button" || inputType === "reset" || inputType === "image");
  const isActionControl = tag === "button" || tag === "a" || tag === "summary" || (!EDITABLE_TAGS.has(tag) && !isCe(el) && !EDITABLE_ROLES.has(explicitRole));
  const buttonText = isActionControl ? norm(safeText(el)) : "";
  const inputCaption = isButtonInput ? norm((inputType === "image" ? attr(el, "alt") : attr(el, "value")) || "") : "";

  let authLabelCandidate = "";
  if (isActionControl) {
    authLabelCandidate = ariaLabel || structuralLabel || buttonText || title || "";
  } else if (isButtonInput) {
    authLabelCandidate = ariaLabel || structuralLabel || inputCaption || title || name || "";
  } else {
    // Editable fields: NEVER read `el.value`, `el.innerText`, or `el.textContent`.
    authLabelCandidate = ariaLabel || structuralLabel || placeholder || name || "";
  }

  const sensitive =
    inputType === "password" ||
    inputType === "hidden" ||
    SENSITIVE_RE.test(name) ||
    SENSITIVE_RE.test(id) ||
    SENSITIVE_RE.test(ariaLabel) ||
    SENSITIVE_RE.test(title) ||
    SENSITIVE_RE.test(placeholder) ||
    SENSITIVE_RE.test(autocomplete) ||
    SENSITIVE_RE.test(structuralLabel) ||
    SENSITIVE_RE.test(authLabelCandidate);

  const readOnly = Boolean(el.readOnly === true || hasA(el, "readonly") || String(attr(el, "aria-readonly") || "").trim().toLowerCase() === "true");
  const disabled = Boolean(el.disabled === true || hasA(el, "disabled") || String(attr(el, "aria-disabled") || "").trim().toLowerCase() === "true");
  const editable = tag === "textarea" || (tag === "input" && !NON_FILLABLE_INPUT_TYPES.has(inputType)) || isCe(el);
  const MAXLEN_INPUT_TYPES = new Set(["text", "search", "url", "tel", "email", "password"]);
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
  let inMainFrame = true;
  try {
    if (win && ((win.parent && win.parent !== win) || (win.top && win.top !== win))) {
      inMainFrame = false;
    }
  } catch {
    inMainFrame = false;
  }
  let inert = false;
  for (let c = el, d = 0; c && d < 48; d += 1) {
    if (c.inert === true || hasA(c, "inert")) {
      inert = true;
      break;
    }
    c = c.parentElement || (c.parentNode?.host?.nodeType === 1 ? c.parentNode.host : null);
  }

  // Non-editable target submission/field metadata (NEVER reads editable `.value`).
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

  // Owning `<form>` live object identity, actual resolved destination (defaulting omitted/empty
  // action to current document URL even with `<base href>`), and implicit default submitter
  // (including `<input type="image">` and honoring authoritative `.form === null`).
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
    const resolvedFormMethod = norm(
      attr(el, "formmethod") || (owningForm ? attr(owningForm, "method") : "") || "get",
    ).toLowerCase();
    const resolvedFormTarget = norm(attr(el, "formtarget") || (owningForm ? attr(owningForm, "target") : "") || "");
    const resolvedFormEnctype = norm(
      attr(el, "formenctype") || (owningForm ? attr(owningForm, "enctype") : "") || "",
    ).toLowerCase();
    const resolvedFormNoValidate = hasA(el, "formnovalidate") || (owningForm && hasA(owningForm, "novalidate")) ? "1" : "0";
    const baseFormParts = [
      `f:${owningForm ? "1" : "0"}`,
      `fobj:${owningForm ? liveObjId(owningForm) : "0"}`,
      `fid:${owningForm ? norm(owningForm.id || attr(owningForm, "id") || "") : ""}`,
      `fname:${owningForm ? norm(attr(owningForm, "name") || "") : ""}`,
      `fa:${resolvedFormAction}`,
      `fm:${resolvedFormMethod}`,
      `ft:${resolvedFormTarget}`,
      `fe:${resolvedFormEnctype}`,
      `fnv:${resolvedFormNoValidate}`,
    ];
    formParts.push(...baseFormParts);
    formDestParts.push(...baseFormParts);
    if (owningForm) {
      const formTreeRoot = typeof owningForm.getRootNode === "function" ? owningForm.getRootNode() : doc;
      let candidates = [];
      if (owningForm.id && formTreeRoot && typeof formTreeRoot.querySelectorAll === "function") {
        candidates = Array.from(formTreeRoot.querySelectorAll("button, input"));
      } else if (typeof owningForm.querySelectorAll === "function") {
        candidates = Array.from(owningForm.querySelectorAll("button, input"));
      } else if (owningForm.elements) {
        candidates = Array.from(owningForm.elements);
      }
      let submitter = null;
      for (const candidate of candidates) {
        if (!candidate || candidate.nodeType !== 1) continue;
        if (formOwnerOf(candidate) !== owningForm) continue;
        const ct = (candidate.tagName || "").toLowerCase();
        const ctype = norm(attr(candidate, "type") || "").toLowerCase();
        if (
          (ct === "button" && ctype !== "button" && ctype !== "reset") ||
          (ct === "input" && (ctype === "submit" || ctype === "image"))
        ) {
          submitter = candidate;
          break;
        }
      }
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
        const sVal = attr(submitter, "value") ?? "";
        const sAlt = attr(submitter, "alt") ?? "";
        const sPrefix = `sub:${liveObjId(submitter)}|${st}|${stype}|${norm(attr(submitter, "role") || "").toLowerCase()}|${norm(submitter.id || "")}|${norm(attr(submitter, "name") || "")}|${sVal}|${sAlt}`;
        const sSuffix = `${sLabel}|${sAction}|${sMethod}|${sTarget}|${sEnctype}|${sNoVal}`;
        formParts.push(`${sPrefix}|${submitter.disabled ? "1" : "0"}|${sSuffix}`);
        formDestParts.push(`${sPrefix}|*|${sSuffix}`);
      } else {
        formParts.push("sub:none");
        formDestParts.push("sub:none");
      }
    }
  }

  const formSigRaw = formParts.join("\u001f");
  const formDestSigRaw = formDestParts.join("\u001f");
  let hasDomActive = false;
  let isFocused = false;
  if (doc && "activeElement" in doc && doc.activeElement !== undefined) {
    hasDomActive = true;
    let deepAe = doc.activeElement;
    for (let d = 0; deepAe && deepAe.shadowRoot && deepAe.shadowRoot.activeElement && d < 8; d += 1) {
      deepAe = deepAe.shadowRoot.activeElement;
    }
    isFocused = Boolean(deepAe === el);
  }
  // Optional read-only hit-test check when waiting for an overlay to clear or verifying the exact
  // pointer coordinate (`hitPoint` in target doc + `topPoint` in top-level viewport) before
  // `page.mouse.move` / `page.mouse.down` / `page.mouse.up`.
  let occluded = false;
  let hitPoint = null;
  let topPoint = null;
  if (arg?.checkOcclusion) {
    const rect = typeof el.getBoundingClientRect === "function" ? el.getBoundingClientRect() : null;
    if (!rect || rect.width <= 0 || rect.height <= 0) {
      occluded = true;
    } else if (typeof doc.elementFromPoint === "function") {
      const vw = win && win.innerWidth ? win.innerWidth : rect.right;
      const vh = win && win.innerHeight ? win.innerHeight : rect.bottom;
      const bLeft = Math.max(rect.left, 0);
      const bRight = Math.min(rect.right, vw);
      const bTop = Math.max(rect.top, 0);
      const bBottom = Math.min(rect.bottom, vh);
      if (bRight <= bLeft || bBottom <= bTop) {
        occluded = true;
      } else {
        const MATRIX2D_RE =
          /^matrix\(\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,\s*([-+eE0-9.]+)\s*,/;
        const hitInDoc = (targetDoc, x, y) => {
          let h = targetDoc.elementFromPoint(x, y);
          for (let sd = 0; h && h.shadowRoot && typeof h.shadowRoot.elementFromPoint === "function" && sd < 8; sd += 1) {
            const inner = h.shadowRoot.elementFromPoint(x, y);
            if (!inner || inner === h) break;
            h = inner;
          }
          return h;
        };
        const hitsTargetEl = (targetDoc, x, y) => {
          const hit = hitInDoc(targetDoc, x, y);
          for (let cur = hit, d = 0; cur && d < 48; d += 1) {
            if (cur === el) return true;
            cur = cur.parentElement || (cur.parentNode?.host?.nodeType === 1 ? cur.parentNode.host : null);
          }
          return false;
        };
        const verifyPoint = (cx, cy, expectedTop) => {
          if (cx < bLeft || cx > bRight || cy < bTop || cy > bBottom) return null;
          if (!hitsTargetEl(doc, cx, cy)) return null;
          // Top-level document: local viewport coordinates ARE top-level viewport coordinates.
          if (!win || !win.parent || win.parent === win) {
            if (expectedTop) {
              const topX = expectedTop.x;
              const topY = expectedTop.y;
              if (
                typeof topX !== "number" ||
                typeof topY !== "number" ||
                Math.abs(cx - topX) > 1 ||
                Math.abs(cy - topY) > 1 ||
                topX < 0 ||
                topX > vw ||
                topY < 0 ||
                topY > vh ||
                !hitsTargetEl(doc, topX, topY)
              ) {
                return null;
              }
            }
            return { hitPoint: { cx, cy }, topPoint: { x: cx, y: cy } };
          }
          // Walk ancestor frames up to the top-level page, computing the exact top-level viewport
          // coordinate for `(cx, cy)` and checking every enclosing `<iframe>`. Fails closed for
          // cross-origin ancestors, CSS `zoom !== 1`, non-axis-aligned transforms, or depth > 8.
          let curWin = win;
          let px = cx;
          let py = cy;
          for (let fd = 0; curWin && curWin.parent && curWin.parent !== curWin && fd < 8; fd += 1) {
            let frameEl = null;
            let parentDoc = null;
            try {
              frameEl = curWin.frameElement;
              parentDoc = frameEl?.ownerDocument || null;
            } catch {
              return null;
            }
            if (!frameEl || !parentDoc || typeof parentDoc.elementFromPoint !== "function") {
              return null;
            }
            const pWin = parentDoc.defaultView || null;
            if (pWin && typeof pWin.getComputedStyle === "function") {
              for (let anc = frameEl, ad = 0; anc && anc.nodeType === 1 && ad < 48; ad += 1) {
                const acs = pWin.getComputedStyle(anc);
                if (acs) {
                  if (acs.zoom && acs.zoom !== "normal" && acs.zoom !== "1") {
                    const z = parseFloat(acs.zoom);
                    if (!Number.isFinite(z) || Math.abs(z - 1) > 1e-4) return null;
                  }
                  if (
                    acs.rotate &&
                    acs.rotate !== "none" &&
                    !/^[+-]?0(?:\.0+)?(?:deg|rad|grad|turn)?$/i.test(acs.rotate.trim())
                  ) {
                    return null;
                  }
                  if (acs.scale && acs.scale !== "none") {
                    const parts = acs.scale.trim().split(/\s+/).map(Number);
                    if (parts.length === 0 || parts.some((n) => !Number.isFinite(n) || !(n > 0))) return null;
                  }
                  if (acs.transform && acs.transform !== "none") {
                    const m = MATRIX2D_RE.exec(acs.transform);
                    if (!m) return null;
                    const a = Number(m[1]);
                    const b = Number(m[2]);
                    const c = Number(m[3]);
                    const d = Number(m[4]);
                    if (!(a > 0) || !(d > 0) || Math.abs(b) > 1e-4 || Math.abs(c) > 1e-4) return null;
                  }
                }
                anc = anc.parentElement || (anc.parentNode?.host?.nodeType === 1 ? anc.parentNode.host : null);
              }
            }
            const fRect = frameEl.getBoundingClientRect();
            const fCs = pWin && typeof pWin.getComputedStyle === "function" ? pWin.getComputedStyle(frameEl) : null;
            const bl = fCs ? parseFloat(fCs.borderLeftWidth) || 0 : 0;
            const br = fCs ? parseFloat(fCs.borderRightWidth) || 0 : 0;
            const bt = fCs ? parseFloat(fCs.borderTopWidth) || 0 : 0;
            const bb = fCs ? parseFloat(fCs.borderBottomWidth) || 0 : 0;
            const pl = fCs ? parseFloat(fCs.paddingLeft) || 0 : 0;
            const pr = fCs ? parseFloat(fCs.paddingRight) || 0 : 0;
            const pt = fCs ? parseFloat(fCs.paddingTop) || 0 : 0;
            const pb = fCs ? parseFloat(fCs.paddingBottom) || 0 : 0;
            const layoutW = frameEl.offsetWidth || bl + br + pl + pr + (curWin.innerWidth || 0);
            const layoutH = frameEl.offsetHeight || bt + bb + pt + pb + (curWin.innerHeight || 0);
            if (!(layoutW > 0) || !(layoutH > 0) || !(fRect.width > 0) || !(fRect.height > 0)) {
              return null;
            }
            const sx = fRect.width / layoutW;
            const sy = fRect.height / layoutH;
            px = fRect.left + (bl + pl + px) * sx;
            py = fRect.top + (bt + pt + py) * sy;
            const pvw = pWin && pWin.innerWidth ? pWin.innerWidth : fRect.right;
            const pvh = pWin && pWin.innerHeight ? pWin.innerHeight : fRect.bottom;
            if (px < 0 || px > pvw || py < 0 || py > pvh) return null;
            if (hitInDoc(parentDoc, px, py) !== frameEl) return null;
            if (pWin && pWin.parent === pWin && expectedTop) {
              const topX = expectedTop.x;
              const topY = expectedTop.y;
              if (
                typeof topX !== "number" ||
                typeof topY !== "number" ||
                Math.abs(px - topX) > 1 ||
                Math.abs(py - topY) > 1 ||
                topX < 0 ||
                topX > pvw ||
                topY < 0 ||
                topY > pvh ||
                hitInDoc(parentDoc, topX, topY) !== frameEl
              ) {
                return null;
              }
            }
            curWin = pWin;
          }
          if (curWin && curWin.parent && curWin.parent !== curWin) return null;
          return { hitPoint: { cx, cy }, topPoint: { x: px, y: py } };
        };

        const expectedPt = arg?.expectedHitPoint;
        if (expectedPt && typeof expectedPt.cx === "number" && typeof expectedPt.cy === "number") {
          const verified = verifyPoint(expectedPt.cx, expectedPt.cy, arg?.expectedTopPoint || null);
          if (verified) {
            occluded = false;
            hitPoint = verified.hitPoint;
            topPoint = verified.topPoint;
          } else {
            occluded = true;
            hitPoint = { cx: expectedPt.cx, cy: expectedPt.cy };
            topPoint = null;
          }
        } else {
          // Discovery: evaluate individual `getClientRects()` first (so multi-line inline links
          // pick an actual line-box center, matching quad geometry), then bounding rect fallback.
          const candidates = [];
          const pushRectCenter = (r) => {
            if (!r || !(r.width > 0) || !(r.height > 0)) return;
            const cl = Math.max(r.left, 0);
            const cr = Math.min(r.right, vw);
            const ct = Math.max(r.top, 0);
            const cb = Math.min(r.bottom, vh);
            if (cr <= cl || cb <= ct) return;
            const cx = (cl + cr) / 2;
            const cy = (ct + cb) / 2;
            if (!candidates.some((p) => Math.abs(p.cx - cx) < 0.25 && Math.abs(p.cy - cy) < 0.25)) {
              candidates.push({ cx, cy });
            }
          };
          if (typeof el.getClientRects === "function") {
            const rects = el.getClientRects();
            for (let i = 0; rects && i < rects.length && candidates.length < 16; i += 1) {
              pushRectCenter(rects[i]);
            }
          }
          pushRectCenter(rect);
          let verified = null;
          for (const cand of candidates) {
            verified = verifyPoint(cand.cx, cand.cy, null);
            if (verified) break;
          }
          if (verified) {
            occluded = false;
            hitPoint = verified.hitPoint;
            topPoint = verified.topPoint;
          } else {
            occluded = true;
            hitPoint = candidates[0] || { cx: (bLeft + bRight) / 2, cy: (bTop + bBottom) / 2 };
            topPoint = null;
          }
        }
      }
    }
  }

  // Optional off-DOM representability probe for constrained HTML5 `<input>` controls (`m-5903` P1):
  // creates a detached `<input>` (never appended, zero events, zero live DOM mutations, zero value
  // echo) so range min/max/step clamping (`"7"`/`"12"` on `min=0 max=10 step=2`) and Blink max-date
  // truncation (`"999999-01-01"`) are caught in preflight BEFORE any field is mutated.
  let probeFillAccepted = true;
  if (typeof arg?.probeFillValue === "string" && tag === "input") {
    const PROBE_TYPES = new Set(["number", "range", "date", "month", "week", "time", "datetime-local", "color"]);
    if (PROBE_TYPES.has(inputType)) {
      const rawVal = arg.probeFillValue;
      const normTime = (t) => {
        const m = /^(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?$/.exec(String(t || ""));
        if (!m) return String(t || "");
        const hh = m[1];
        const mm = m[2];
        const ss = m[3] || "00";
        const frac = (m[4] || "").replace(/0+$/, "");
        if (frac) return `${hh}:${mm}:${ss}.${frac}`;
        return ss === "00" ? `${hh}:${mm}` : `${hh}:${mm}:${ss}`;
      };
      const matchesExpected = (type, actual, expected) => {
        if (type === "number") {
          if (expected === "") return actual === "";
          return actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
        }
        if (type === "range") {
          return actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
        }
        if (type === "color") {
          return actual.toLowerCase() === expected.toLowerCase();
        }
        if (type === "date" || type === "month" || type === "week") {
          return actual === expected;
        }
        if (type === "time") {
          if (expected === "") return actual === "";
          return actual !== "" && normTime(actual) === normTime(expected);
        }
        if (type === "datetime-local") {
          if (expected === "") return actual === "";
          const eIdx = expected.indexOf("T") >= 0 ? expected.indexOf("T") : expected.indexOf(" ");
          const aIdx = actual.indexOf("T") >= 0 ? actual.indexOf("T") : actual.indexOf(" ");
          if (eIdx < 0 || aIdx < 0) return false;
          return actual.slice(0, aIdx) === expected.slice(0, eIdx) && normTime(actual.slice(aIdx + 1)) === normTime(expected.slice(eIdx + 1));
        }
        return actual === expected;
      };
      if (doc && typeof doc.createElement === "function") {
        try {
          const probe = doc.createElement("input");
          probe.type = inputType;
          const minA = attr(el, "min");
          const maxA = attr(el, "max");
          const stepA = attr(el, "step");
          if (minA !== null) probe.setAttribute("min", minA);
          if (maxA !== null) probe.setAttribute("max", maxA);
          if (stepA !== null) probe.setAttribute("step", stepA);
          // HTML5 §4.10.5.1.13: when `min` is omitted on `<input type="range">`, the `value`
          // content attribute (defaultValue, never live `.value`) defines the step base (`m-5920`).
          if (inputType === "range") {
            const valA = attr(el, "value");
            if (valA !== null) probe.setAttribute("value", valA);
          }
          probe.value = rawVal;
          probeFillAccepted = matchesExpected(inputType, String(probe.value ?? ""), rawVal);
        } catch {
          probeFillAccepted = false;
        }
      } else if (inputType === "range") {
        // Pure-JS HTML5 range clamping fallback for unit-test mock DOMs without `doc.createElement`.
        const minRaw = attr(el, "min");
        const maxRaw = attr(el, "max");
        const stepRaw = attr(el, "step");
        const valRaw = attr(el, "value");
        const parsedMin = minRaw !== null ? parseFloat(minRaw) : Number.NaN;
        const parsedValAttr = valRaw !== null ? parseFloat(valRaw) : Number.NaN;
        const minN = Number.isFinite(parsedMin) ? parsedMin : 0;
        const stepBase = Number.isFinite(parsedMin) ? parsedMin : Number.isFinite(parsedValAttr) ? parsedValAttr : 0;
        let maxN = maxRaw !== null && Number.isFinite(parseFloat(maxRaw)) ? parseFloat(maxRaw) : 100;
        if (maxN < minN) maxN = minN;
        const valN = Number(rawVal);
        if (!Number.isFinite(valN) || valN < minN || valN > maxN) {
          probeFillAccepted = false;
        } else if (String(stepRaw || "").trim().toLowerCase() !== "any") {
          const parsedStep = stepRaw !== null ? parseFloat(stepRaw) : 1;
          const stepN = Number.isFinite(parsedStep) && parsedStep > 0 ? parsedStep : 1;
          const steps = (valN - stepBase) / stepN;
          if (Math.abs(steps - Math.round(steps)) > 1e-9) {
            probeFillAccepted = false;
          }
        }
      }
    }
  }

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
    inMainFrame,
    inert,
    hasClosedShadow: false,
    hasDomActive,
    isFocused,
    occluded,
    hitPoint,
    topPoint,
    // Only send raw strings back to Node for immediate SHA-256 hashing; never emitted to callers.
    targetMetaRaw,
    formSigRaw,
    formDestSigRaw,
    // Unclipped candidate for `sanitizeAuthenticatedControlLabel` in Node (never emitted unredacted).
    authLabelCandidate: arg?.authMode && !sensitive ? authLabelCandidate : "",
    formLabel: owningForm ? norm(attr(owningForm, "aria-label") || attr(owningForm, "name") || "") : "",
  };
}

async function fetchControlMeta(page, pwRef, options = {}) {
  try {
    const loc = page.getByRef(pwRef);
    const meta = await loc.evaluate(
      readMinimalControlMeta,
      {
        authMode: Boolean(options.authMode),
        objIdKey: liveObjIdSymbolKey,
        checkOcclusion: Boolean(options.checkOcclusion),
        expectedHitPoint: options.expectedHitPoint || null,
        expectedTopPoint: options.expectedTopPoint || null,
        probeFillValue: typeof options.probeFillValue === "string" ? options.probeFillValue : undefined,
      },
      { timeout: options.timeout ?? 1500 },
    );
    if (!meta || !meta.connected) return null;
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
      inMainFrame: meta.inMainFrame !== false,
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
      if (sr && sr.shadowRootType === "closed") return true;
      if (cdpNodeHasClosedShadow(sr)) return true;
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
 * Prototype-free check for whether the currently focused element (or a descendant inside it) hosts a
 * closed shadow root — catches BOTH JS `attachShadow({ mode: "closed" })` AND parser-created
 * declarative `<template shadowrootmode="closed">` via Playwright's public `context.newCDPSession`.
 * Fails closed (`true`) if CDP inspection errors on a real Chromium session.
 */
async function activeElementHasClosedShadow(tabRef, page) {
  if (!context || typeof context.newCDPSession !== "function") return false;
  const cdp = await ensureCdpSession(tabRef, page);
  if (!cdp) return true;
  const group = "cf4_closed_shadow_chk";
  try {
    const evalRes = await cdp.send("Runtime.evaluate", {
      expression:
        "(() => { let d = document; let a = d.activeElement; for (let i = 0; i < 8 && a; i++) { if (a.shadowRoot && a.shadowRoot.activeElement) { a = a.shadowRoot.activeElement; continue; } if (a.tagName === 'IFRAME') { try { if (a.contentDocument && a.contentDocument.activeElement) { d = a.contentDocument; a = d.activeElement; continue; } } catch { break; } } break; } return a; })()",
      objectGroup: group,
    });
    if (evalRes?.exceptionDetails) return true;
    const objectId = evalRes?.result?.objectId;
    if (!objectId) return false;
    const desc = await cdp.send("DOM.describeNode", { objectId, depth: 8, pierce: true });
    return cdpNodeHasClosedShadow(desc?.node);
  } catch {
    return true;
  } finally {
    await cdp.send("Runtime.releaseObjectGroup", { objectGroup: group }).catch(() => {});
  }
}

function compareEntries(expected, actualNode, actualMeta, opts = {}) {
  if (!actualNode) return { ok: false, reason: "element_detached" };
  if (!actualMeta) return { ok: false, reason: "element_detached" };
  const isFocusedNow = actualMeta.hasDomActive ? Boolean(actualMeta.isFocused) : Boolean(actualNode.active);
  if (opts.rejectAmbiguousFocus && actualMeta.hasClosedShadow) {
    return { ok: false, reason: "ambiguous_focus" };
  }
  if (opts.requireFocused && !isFocusedNow) {
    return { ok: false, reason: "focus_drifted" };
  }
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
  if (opts.requireMainFrame && !actualMeta.inMainFrame) return { ok: false, reason: "iframe_not_allowed" };
  if (opts.rejectFileInput && actualMeta.tag === "input" && actualMeta.inputType === "file") {
    return { ok: false, reason: "file_input_not_allowed" };
  }

  if (actualMeta.inert) return { ok: false, reason: "element_inert" };
  const isDisabledNow = Boolean(actualNode.disabled || actualMeta.disabled);
  const wasDisabled = Boolean(expected.aria.disabled || expected.meta.disabled);
  if (opts.requireActionable !== false && isDisabledNow) {
    return { ok: false, reason: "element_disabled" };
  }
  if (isDisabledNow !== wasDisabled) {
    return { ok: false, reason: "identity_changed" };
  }
  if (opts.requireEditable) {
    if (!actualMeta.editable) return { ok: false, reason: "element_not_editable" };
    if (actualMeta.readOnly) return { ok: false, reason: "element_readonly" };
    if (actualMeta.readOnly !== expected.meta.readOnly) {
      return { ok: false, reason: "identity_changed" };
    }
  }

  // Enclosing record / row / form / card chain verification.
  const expAnc = expected.aria.ancestors || [];
  const actAnc = actualNode.ancestors || [];
  if (expAnc.length !== actAnc.length) return { ok: false, reason: "container_changed" };
  for (let i = 0; i < expAnc.length; i += 1) {
    if (expAnc[i].ref !== actAnc[i].ref || expAnc[i].role !== actAnc[i].role) {
      return { ok: false, reason: "container_changed" };
    }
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
  if (!obs || !expected || !expected.pwRef) {
    return { ok: false, reason: "stale_ref" };
  }
  const tabSt = tabState.get(obs.tabRef);
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) {
    return { ok: false, reason: "document_changed" };
  }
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
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) {
    return { ok: false, reason: "document_changed" };
  }
  const indexed = indexAriaTree(freshTree);
  if (indexed.duplicateRefs.has(expected.pwRef)) {
    return { ok: false, reason: "not_unique_target" };
  }
  const actualNode = indexed.byRef.get(expected.pwRef) || null;
  if (!actualNode) {
    return { ok: false, reason: "element_detached" };
  }
  if (opts.requireUniqueLocator) {
    const loc = page.getByRef(expected.pwRef);
    if (loc && typeof loc.count === "function") {
      const cnt = await loc.count().catch(() => -1);
      if (cnt === 0) return { ok: false, reason: "element_detached" };
      if (cnt !== 1) return { ok: false, reason: "not_unique_target" };
    }
  }
  const actualMeta = await fetchControlMeta(page, expected.pwRef, {
    authMode: mode === "controlledPersistent",
    checkOcclusion: Boolean(opts.checkOcclusion),
    expectedHitPoint: opts.expectedHitPoint || null,
    expectedTopPoint: opts.expectedTopPoint || null,
    probeFillValue: typeof opts.probeFillValue === "string" ? opts.probeFillValue : undefined,
  });
  if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) {
    return { ok: false, reason: "document_changed" };
  }
  const focusedNow = actualMeta ? (actualMeta.hasDomActive ? Boolean(actualMeta.isFocused) : Boolean(actualNode.active)) : false;
  if (actualMeta && opts.rejectAmbiguousFocus && focusedNow && !actualMeta.hasClosedShadow) {
    if (await activeElementHasClosedShadow(obs.tabRef, page)) {
      actualMeta.hasClosedShadow = true;
    }
  }
  return compareEntries(expected, actualNode, actualMeta, opts);
}

function resolveEntry(tabRef, elRef, st) {
  if (!elRef || typeof elRef !== "string") {
    return { ok: false, reason: "stale_ref" };
  }
  const obs = activeObservation;
  if (!obs || obs.tabRef !== tabRef) {
    return { ok: false, reason: st?.lastClearedByReload ? "document_changed" : "stale_ref" };
  }
  if (st && obs.docLoadSeq !== st.docLoadSeq) {
    return { ok: false, reason: "document_changed" };
  }
  const entry = obs.entries.get(elRef);
  if (!entry || entry.generation !== generation || entry.tabRef !== tabRef) {
    return { ok: false, reason: "stale_ref" };
  }
  return { ok: true, obs, entry };
}

function makeStaleTargetResult(kind, reason, tabRef, page, st) {
  const isAuth = mode === "controlledPersistent";
  const safeReason = Object.prototype.hasOwnProperty.call(STALE_REASON_MESSAGES, reason) ? reason : "verify_failed";
  const safeStep = ["click", "fill", "press"].includes(kind) ? kind : "action";
  return {
    ok: false,
    tabRef,
    openTabs: [...tabs.keys()],
    url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
    title: null,
    observation: STALE_REASON_MESSAGES[safeReason],
    failure: makeFailure(`${safeStep}: ${safeReason}`, st),
    authExpired: false,
  };
}

function makePressFocusRefusal(reason, tabRef, page, st) {
  const isAuth = mode === "controlledPersistent";
  const safeReason = Object.prototype.hasOwnProperty.call(PRESS_FOCUS_REASON_MESSAGES, reason)
    ? reason
    : "focus_drifted";
  return {
    ok: false,
    tabRef,
    openTabs: [...tabs.keys()],
    url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
    title: null,
    observation: PRESS_FOCUS_REASON_MESSAGES[safeReason],
    failure: makeFailure(`press: ${safeReason}`, st),
    authExpired: false,
  };
}

function pickDisposableContext(entry) {
  for (const anc of entry.aria.ancestors || []) {
    if (anc.displayable && anc.displayLabel) {
      return { kind: anc.kind, label: anc.displayLabel };
    }
  }
  if (entry.meta.formLabel) {
    return { kind: "form", label: entry.meta.formLabel };
  }
  return null;
}

async function buildObservation(tabRef, page, options = {}) {
  const st = tabState.get(tabRef);
  const startDocLoadSeq = st ? st.docLoadSeq : 0;
  generation += 1;
  const currentGen = generation;

  const isAuth = mode === "controlledPersistent";
  const redactInputValues = Array.isArray(options.redactInputValues) ? options.redactInputValues : [];
  const suppressValueRefs = options.suppressValueSnippetsForRefs instanceof Set ? options.suppressValueSnippetsForRefs : null;
  const rawSafeUrl = isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false);
  const safeUrl =
    !isAuth && redactInputValues.length > 0 ? scrubInputValuesForNoEcho(rawSafeUrl, redactInputValues) : rawSafeUrl;
  const sanitizeNoEcho = (raw, limit) => {
    const pre = redactInputValues.length > 0 ? scrubInputValuesForNoEcho(raw, redactInputValues) : raw;
    const cleaned = sanitizeText(pre, limit);
    return redactInputValues.length > 0 ? scrubInputValuesForNoEcho(cleaned, redactInputValues) : cleaned;
  };
  let title = "";
  try {
    const rawTitle = await page.title();
    title = isAuth ? sanitizeAuthenticatedTitle(rawTitle) : sanitizeNoEcho(rawTitle, 256);
  } catch {
    title = "";
  }

  let ariaTree = [];
  try {
    ariaTree = await page.ariaSnapshotJSON({ mode: "ai", timeout: 3000 });
  } catch {
    ariaTree = [];
  }

  const indexed = indexAriaTree(ariaTree);
  const selected = indexed.ordered.slice(0, MAX_OBSERVATION_CONTROLS);
  const metas = await Promise.all(
    selected.map((node) => fetchControlMeta(page, node.pwRef, { authMode: isAuth, timeout: 1500 })),
  );

  // If the active interactive control lies past MAX_OBSERVATION_CONTROLS, fetch its meta too.
  let extraActiveNode = null;
  let extraActiveMeta = null;
  const primaryActive = indexed.activeNodes.length === 1 ? indexed.activeNodes[0] : null;
  const activeInSelectedIdx = primaryActive ? selected.findIndex((n) => n.pwRef === primaryActive.pwRef) : -1;
  if (primaryActive && activeInSelectedIdx < 0) {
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
      if (redactInputValues.length > 0) {
        textPreview = scrubInputValuesForNoEcho(textPreview, redactInputValues);
      }
    } catch {
      textPreview = "";
    }
  }

  const navRaced = Boolean(st && st.docLoadSeq !== startDocLoadSeq);
  const entries = new Map();
  const renderedRows = [];
  let verifiedFocusedRef = null;
  let focusedTarget = null;
  let focusDrifted = false;

  // Build entry records for the catalog.
  const catalogEntries = [];
  for (let idx = 0; idx < selected.length; idx += 1) {
    const aria = selected[idx];
    const meta = metas[idx];
    if (!meta) continue;
    const ref = `el-${currentGen}-${catalogEntries.length + 1}`;
    const entry = {
      ref,
      pwRef: aria.pwRef,
      generation: currentGen,
      tabRef,
      docLoadSeq: startDocLoadSeq,
      aria,
      meta,
    };
    catalogEntries.push(entry);
    entries.set(ref, entry);
  }

  // Determine verified focused control respecting post-action / post-wait focus-drift guards.
  // Prefer deep DOM `activeElement` match (handles open shadow DOM inputs where `ariaSnapshotJSON`
  // only marks the outer host `active`), falling back to `ariaSnapshotJSON`'s `active` node.
  let activeCandidate = catalogEntries.find((e) => e.meta.hasDomActive && e.meta.isFocused) || null;
  if (!activeCandidate && primaryActive) {
    const matched = catalogEntries.find((e) => e.pwRef === primaryActive.pwRef);
    if (matched) {
      if (!matched.meta.hasDomActive || matched.meta.isFocused) {
        activeCandidate = matched;
      }
    } else if (extraActiveNode && extraActiveMeta) {
      if (!extraActiveMeta.hasDomActive || extraActiveMeta.isFocused) {
        activeCandidate = {
          ref: null,
          pwRef: extraActiveNode.pwRef,
          generation: currentGen,
          tabRef,
          docLoadSeq: startDocLoadSeq,
          aria: extraActiveNode,
          meta: extraActiveMeta,
        };
      }
    }
  }

  if (activeCandidate && !activeCandidate.meta.hasClosedShadow) {
    if (await activeElementHasClosedShadow(tabRef, page)) {
      activeCandidate.meta.hasClosedShadow = true;
    }
  }

  const forceFocusDrifted = Boolean(options.forceFocusDrifted);
  const expectedTarget = options.expectedTarget || null;
  const hasPreserve = Object.prototype.hasOwnProperty.call(options, "preserveFocusFrom");
  const preserveTarget = hasPreserve ? options.preserveFocusFrom : null;

  if (forceFocusDrifted) {
    // Failure snapshots (e.g. `fillFields` stopping on `focus_drifted` or mid-batch failure)
    // must NEVER silently authorize whatever control currently holds DOM focus for bare
    // activating `press Enter`/`Space` — require explicit `inspect` or `elementRef` (`m-5903`).
    focusedTarget = null;
    verifiedFocusedRef = null;
    focusDrifted = true;
  } else if (expectedTarget) {
    // After `click`, `fill`, or activating `press`: authorize focus ONLY if focus remained on the
    // EXACT same live control AND its original pre-action identity/context/form did not change!
    if (activeCandidate && activeCandidate.pwRef === expectedTarget.pwRef) {
      const same = compareEntries(expectedTarget, activeCandidate.aria, activeCandidate.meta, {
        requireFocused: true,
        requireActionable: true,
        rejectAmbiguousFocus: true,
      });
      if (same.ok) {
        focusedTarget = activeCandidate;
        verifiedFocusedRef = activeCandidate.ref;
      } else {
        focusDrifted = true;
      }
    } else if (activeCandidate) {
      focusDrifted = true;
    }
  } else if (hasPreserve) {
    // After `wait`: preserve focus ONLY if the exact prior focused control kept focus unchanged.
    if (preserveTarget && activeCandidate && activeCandidate.pwRef === preserveTarget.pwRef) {
      const same = compareEntries(preserveTarget, activeCandidate.aria, activeCandidate.meta, {
        requireFocused: true,
        requireActionable: true,
        rejectAmbiguousFocus: true,
      });
      if (same.ok) {
        focusedTarget = activeCandidate;
        verifiedFocusedRef = activeCandidate.ref;
      } else {
        focusDrifted = true;
      }
    } else if (preserveTarget || activeCandidate) {
      focusDrifted = true;
    } else if (options.prevFocusDrifted) {
      focusDrifted = true;
    }
  } else if (activeCandidate) {
    const actionable =
      !activeCandidate.aria.disabled &&
      !activeCandidate.meta.disabled &&
      !activeCandidate.meta.inert &&
      !activeCandidate.meta.hasClosedShadow;
    if (actionable) {
      focusedTarget = activeCandidate;
      verifiedFocusedRef = activeCandidate.ref;
    }
  }

  if (!navRaced) {
    activeObservation = {
      generation: currentGen,
      tabRef,
      docLoadSeq: startDocLoadSeq,
      entries,
      focusedTarget,
      focusDrifted,
    };
    if (st) st.lastClearedByReload = false;
  } else {
    activeObservation = null;
  }

  const lines = [`Page: ${title || "(untitled)"} (${safeUrl || "about:blank"}) [gen ${currentGen}]`];
  for (const entry of catalogEntries) {
    const { ref, aria, meta } = entry;
    const kind = meta.rawType ? `${meta.tag}[${meta.rawType}]` : meta.tag;
    const stateFlags = [];
    if (ref === verifiedFocusedRef) stateFlags.push("[focused]");
    if (aria.disabled || meta.disabled) stateFlags.push("[disabled]");
    if (meta.editable && meta.readOnly) stateFlags.push("[readonly]");
    const statePart = stateFlags.length > 0 ? ` ${stateFlags.join(" ")}` : "";

    if (isAuth) {
      // Authenticated mode: NEVER emit container text (`@r1` Blocker #6), input values, or unredacted copy.
      const checked = meta.sensitive
        ? { label: "", sensitive: true }
        : sanitizeAuthenticatedControlLabel(meta.authLabelCandidate || "");
      const effectiveSensitive = Boolean(meta.sensitive || checked.sensitive);
      const rolePart = meta.explicitRole ? ` role=${sanitizeText(meta.explicitRole, 32)}` : "";
      if (effectiveSensitive) {
        renderedRows.push(`[${ref}] ${kind}${rolePart} [sensitive-redacted]${statePart}`);
      } else if (checked.label) {
        renderedRows.push(`[${ref}] ${kind}${rolePart} "${checked.label}"${statePart}`);
      } else {
        renderedRows.push(`[${ref}] ${kind}${rolePart}${statePart}`);
      }
    } else {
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
      renderedRows.push(`[${ref}] ${kind} "${label}"${valueSnippet}${contextPart}${statePart}`);
    }
  }

  lines.push(...renderedRows);
  if (!isAuth && textPreview) {
    lines.push("---");
    lines.push(sanitizeNoEcho(textPreview, 1200));
  }

  return {
    tabRef,
    openTabs: [...tabs.keys()],
    url: safeUrl || null,
    title: title || null,
    observation: clipMultiline(lines.join("\n"), MAX_OBSERVATION_CHARS),
  };
}

function makeFailure(step, st, extraDom = [], redactValues = []) {
  if (mode === "controlledPersistent") {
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

/**
 * Registers inert capture-phase event listeners BEFORE any page script runs (ZERO prototype
 * mutation!) so during native `loc.fill()` our `beforeinput`/`blur`/`focus`/`input` guard ALWAYS
 * executes before page `window`-capture `beforeinput` handlers (`m-5824` Finding #3) and uses
 * `composedPath()[0]` for open shadow DOM inputs (`m-5824` Finding #4).
 */
async function installFillGuardDispatcher(ctx) {
  if (!ctx || typeof ctx.addInitScript !== "function") return;
  await ctx.addInitScript((symKey) => {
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
      const rt = realTargetOf(e);
      if (st.stolen || rt !== st.el || deepActive() !== st.el) {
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
      const rt = realTargetOf(e);
      if (deepActive() !== st.el || rt !== st.el) {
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
      ctrl.active = {
        token,
        el,
        stolen: false,
        canceled: false,
        inputOnTarget: false,
        foreignInput: false,
        activeBi: null,
        cleanupShadow,
      };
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
  }, fillGuardSymbolKey);
}

async function disarmFillGuardAcrossFrames(page, token) {
  const frames = typeof page.frames === "function" ? page.frames() : [page];
  let result = null;
  for (const fr of frames) {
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
    await installFillGuardDispatcher(context);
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
    await installFillGuardDispatcher(context);
  }
  return { ready: true, mode };
}

/**
 * Waits read-only (ZERO `pointerover` / mouse events!) if an overlay currently covers `entry`,
 * aborting immediately if the target mutates, detaches, or changes enclosing context while waiting.
 * Once `!occluded` is observed at `t1`, performs a fresh `verifyTargetFresh` at `t2 > t1` so any
 * mutation coupled with overlay removal (`t_mutate <= t_uncover <= t1`) is guaranteed to be seen
 * before native `locator.click()` runs.
 */
async function waitUnoccludedAndVerified(page, obs, entry, timeoutMs = 2000) {
  const deadline = Date.now() + timeoutMs;
  while (true) {
    const v = await verifyTargetFresh(page, obs, entry, {
      requireEditable: false,
      requireFocused: false,
      requireActionable: true,
      checkOcclusion: true,
    });
    if (!v.ok) return v;
    if (!v.occluded) {
      const confirm = await verifyTargetFresh(page, obs, entry, {
        requireEditable: false,
        requireFocused: false,
        requireActionable: true,
        checkOcclusion: true,
        expectedHitPoint: v.hitPoint || null,
        expectedTopPoint: v.topPoint || null,
      });
      if (!confirm.ok) return confirm;
      if (!confirm.occluded) {
        return {
          ok: true,
          hitPoint: confirm.hitPoint || v.hitPoint || null,
          topPoint: confirm.topPoint || v.topPoint || null,
        };
      }
    }
    if (Date.now() >= deadline) {
      return { ok: false, reason: "pre_dispatch_failed" };
    }
    await new Promise((r) => setTimeout(r, 25));
  }
}

async function executeNativeVerifiedFill(page, obs, entry, val, opts, setDispatched) {
  const verifyOptsBase = {
    requireEditable: true,
    requireActionable: true,
    requireMainFrame: Boolean(opts.requireMainFrame),
    rejectFileInput: Boolean(opts.rejectFileInput),
    requireUniqueLocator: Boolean(opts.requireUniqueLocator),
    allowSubmitterDisabledChange: Boolean(opts.allowSubmitterDisabledChange),
  };
  const loc = page.getByRef(entry.pwRef);
  if (opts.scrollBeforeVerify && typeof loc.scrollIntoViewIfNeeded === "function") {
    try {
      await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
    } catch {
      const vErr = await verifyTargetFresh(page, obs, entry, { ...verifyOptsBase, requireFocused: false });
      return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
    }
  }
  const v1 = await verifyTargetFresh(page, obs, entry, {
    ...verifyOptsBase,
    requireFocused: false,
    checkOcclusion: Boolean(opts.checkOcclusion),
    probeFillValue: opts.probeFillValue,
  });
  if (!v1.ok) {
    return { ok: false, reason: v1.reason };
  }
  if (opts.checkOcclusion && v1.occluded) {
    return { ok: false, reason: "overlay_occluded" };
  }
  // Pre-validate HTML5 constrained `<input>` syntax & detached representability BEFORE focusing
  // or mutating so invalid values leave existing data untouched with zero events (`m-5792`, `m-5903`).
  if (entry.meta.tag === "input" && !isValidHtmlConstrainedInputValue(entry.meta.inputType, val)) {
    return { ok: false, reason: "invalid_fill_value" };
  }
  if (opts.probeFillValue !== undefined && v1.probeFillAccepted === false) {
    return { ok: false, reason: "invalid_fill_value" };
  }
  if (opts.enforceMaxLength && v1.maxLength >= 0 && val.length > v1.maxLength) {
    return { ok: false, reason: "maxlength_exceeded" };
  }
  try {
    if (!opts.scrollBeforeVerify && typeof loc.scrollIntoViewIfNeeded === "function") {
      await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
    }
    await loc.focus({ timeout: 2000 });
  } catch {
    const vErr = await verifyTargetFresh(page, obs, entry, { ...verifyOptsBase, requireFocused: false });
    return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
  }
  // Re-verify AFTER `focus()` so `onfocus` focus-stealing, overlay-injection, or constraint-change
  // handlers are caught BEFORE native `locator.fill()` ever runs (`T-1824` Blocker #1, `m-5903` P1).
  const vAfterFocus = await verifyTargetFresh(page, obs, entry, {
    ...verifyOptsBase,
    requireFocused: true,
    checkOcclusion: Boolean(opts.checkOcclusion),
    probeFillValue: opts.probeFillValue,
  });
  if (!vAfterFocus.ok) {
    return { ok: false, reason: vAfterFocus.reason };
  }
  if (opts.checkOcclusion && vAfterFocus.occluded) {
    return { ok: false, reason: "overlay_occluded" };
  }
  if (opts.probeFillValue !== undefined && vAfterFocus.probeFillAccepted === false) {
    return { ok: false, reason: "invalid_fill_value" };
  }
  if (opts.enforceMaxLength && vAfterFocus.maxLength >= 0 && val.length > vAfterFocus.maxLength) {
    return { ok: false, reason: "maxlength_exceeded" };
  }
  // Arm the pre-registered capture-phase fill guard (`m-5820` Finding #2, `m-5824` Findings #3/#4):
  // runs BEFORE any page `window`-capture `beforeinput` listener, uses `composedPath()[0]` for
  // open shadow inputs, disarms via `page.frames()` even if `entry` detaches on `input`, fails
  // closed if arming fails on real Chromium, and reports `dispatch_uncertain` if guard state is
  // missing after dispatch.
  const fillGuardToken = crypto.randomBytes(12).toString("hex");
  let armStatus = { armed: false, mockNoDom: false };
  try {
    armStatus = await loc.evaluate(
      (el, arg) => {
        const doc = el?.ownerDocument || (typeof document !== "undefined" ? document : null);
        const win = doc?.defaultView || (typeof window !== "undefined" ? window : null);
        if (!win || typeof win.addEventListener !== "function") {
          return { armed: false, mockNoDom: true };
        }
        const ctrl = win[Symbol.for(arg.symKey)];
        if (!ctrl || typeof ctrl.arm !== "function") {
          return { armed: false, mockNoDom: false };
        }
        return { armed: Boolean(ctrl.arm(el, arg.tok)), mockNoDom: false };
      },
      { symKey: fillGuardSymbolKey, tok: fillGuardToken },
      { timeout: 1000 },
    );
  } catch {
    armStatus = { armed: false, mockNoDom: false };
  }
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
    if (armStatus?.armed) {
      guardResult = await disarmFillGuardAcrossFrames(page, fillGuardToken);
    }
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
  // Post-fill in-page outcome verification (`m-5903` P1): catches `beforeinput` `preventDefault()`,
  // dynamic `maxLength` truncation, or silent clamping WITHOUT echoing `el.value` over RPC.
  if (opts.verifyEditOutcome) {
    const tabSt = tabState.get(obs.tabRef);
    if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) {
      return { ok: false, reason: "document_changed" };
    }
    let editCheck = null;
    try {
      editCheck = await loc.evaluate(
        (el, arg) => {
          if (!el || el.nodeType !== 1 || !el.isConnected) {
            return { ok: false, reason: "element_detached" };
          }
          const tag = (el.tagName || "").toLowerCase();
          const expected = String(arg.expected ?? "");
          const normTime = (t) => {
            const m = /^(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d{1,3}))?)?$/.exec(String(t || ""));
            if (!m) return String(t || "");
            const hh = m[1];
            const mm = m[2];
            const ss = m[3] || "00";
            const frac = (m[4] || "").replace(/0+$/, "");
            if (frac) return `${hh}:${mm}:${ss}.${frac}`;
            return ss === "00" ? `${hh}:${mm}` : `${hh}:${mm}:${ss}`;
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
            return {
              ok: matched,
              reason: "fill_not_applied",
              observedSlice: matched ? null : computeObservedSlice(expNorm, actual),
            };
          }
          if (tag === "input") {
            const actual = typeof el.value === "string" ? el.value : "";
            const type = String(arg.inputType || "text");
            let matched = false;
            if (type === "number") {
              matched =
                expected === ""
                  ? actual === ""
                  : actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
            } else if (type === "range") {
              matched = actual !== "" && Number.isFinite(Number(actual)) && Number(actual) === Number(expected);
            } else if (type === "color") {
              matched = actual.toLowerCase() === expected.toLowerCase();
            } else if (type === "date" || type === "month" || type === "week") {
              matched = actual === expected;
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
            return {
              ok: matched,
              reason: "fill_not_applied",
              observedSlice: matched ? null : computeObservedSlice(expected, actual),
            };
          }
          const normCe = (s) => String(s ?? "").replace(/\r\n?/g, "\n").replace(/\u00a0/g, " ");
          const expCe = normCe(expected);
          const tc = normCe(el.textContent ?? "");
          const it = typeof el.innerText === "string" ? normCe(el.innerText) : tc;
          const matched =
            expCe === ""
              ? tc === "" || it.replace(/\n/g, "") === ""
              : tc === expCe || it === expCe;
          return {
            ok: matched,
            reason: "fill_not_applied",
            observedSlice: matched ? null : computeObservedSlice(expCe, tc) || computeObservedSlice(expCe, it),
          };
        },
        { expected: val, inputType: entry.meta.inputType },
        { timeout: 1000 },
      );
    } catch {
      if (tabSt && obs.docLoadSeq !== tabSt.docLoadSeq) {
        return { ok: false, reason: "document_changed" };
      }
      return { ok: false, reason: "fill_not_applied" };
    }
    if (!editCheck?.ok) {
      return {
        ok: false,
        reason: editCheck?.reason || "fill_not_applied",
        observedSlice: editCheck?.observedSlice || null,
      };
    }
  }
  return { ok: true };
}

/**
 * Dispatches a verified key chord against `target`: holds modifiers, re-verifies focus/identity via
 * fresh `ariaSnapshotJSON` (catching `Shift`/`Control` keydown focus-steal), dispatches the base
 * key, and always releases held modifiers in `finally`.
 */
async function executeVerifiedChordPress(page, obs, target, parsedKey, rejectAmbiguousFocus, setDispatched) {
  if (parsedKey.modifiers.length === 0) {
    setDispatched(true);
    await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
    setDispatched(false);
    return { ok: true };
  }
  const pressedMods = [];
  try {
    for (const mod of parsedKey.modifiers) {
      await page.keyboard.down(mod);
      pressedMods.push(mod);
    }
    const postMod = await verifyTargetFresh(page, obs, target, {
      requireEditable: false,
      requireFocused: true,
      requireActionable: true,
      rejectAmbiguousFocus,
    });
    if (!postMod.ok) {
      return { ok: false, reason: postMod.reason };
    }
    setDispatched(true);
    await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
    setDispatched(false);
    return { ok: true };
  } finally {
    for (const mod of [...pressedMods].reverse()) {
      await page.keyboard.up(mod).catch(() => {});
    }
  }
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
      clearActiveObservation();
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
      if (activeObservation && activeObservation.tabRef === ref) {
        clearActiveObservation();
      }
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
  let dispatched = false;
  let observeOptions = {};

  try {
    if (kind === "open") {
      requestedUrl = action.url;
      clearActiveObservation();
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
      const resolved = resolveEntry(tabRef, elRef, st);
      if (!resolved.ok) {
        return makeStaleTargetResult("click", resolved.reason, tabRef, page, st);
      }
      const { obs, entry } = resolved;
      const v1 = await verifyTargetFresh(page, obs, entry, {
        requireEditable: false,
        requireFocused: false,
        requireActionable: true,
      });
      if (!v1.ok) {
        if (v1.reason === "document_changed") clearActiveObservation();
        return makeStaleTargetResult("click", v1.reason, tabRef, page, st);
      }
      const loc = page.getByRef(entry.pwRef);
      try {
        if (typeof loc.scrollIntoViewIfNeeded === "function") {
          await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
        }
      } catch {
        const vErr = await verifyTargetFresh(page, obs, entry, { requireActionable: true });
        if (!vErr.ok) {
          if (vErr.reason === "document_changed") clearActiveObservation();
          return makeStaleTargetResult("click", vErr.reason, tabRef, page, st);
        }
        return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
      }
      const ready = await waitUnoccludedAndVerified(page, obs, entry, 2000);
      if (!ready.ok) {
        if (ready.reason === "document_changed") clearActiveObservation();
        return makeStaleTargetResult("click", ready.reason, tabRef, page, st);
      }
      // Single-verified-point click (`m-5824`, `m-5833`, `m-5843`):
      // Move the pointer explicitly to the exact pre-verified top-level coordinate (`preHoverTopPoint`,
      // derived from `getClientRects()` so multi-line inline elements match their real line box),
      // wait 2 animation frames, re-verify that EXACT `(preHoverHitPoint, preHoverTopPoint)` across
      // the target document and every ancestor frame plus `boundingBox()` stability, and only then
      // dispatch `mouse.down()` + `mouse.up()` at that exact already-verified pointer position.
      let boxBeforeHover = null;
      const preHoverHitPoint = ready.hitPoint || null;
      const preHoverTopPoint = ready.topPoint || null;
      const hasExplicitMouse = Boolean(
        page.mouse &&
          typeof page.mouse.move === "function" &&
          typeof page.mouse.down === "function" &&
          typeof page.mouse.up === "function",
      );
      if (hasExplicitMouse) {
        if (!preHoverHitPoint || !preHoverTopPoint) {
          return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
        }
        try {
          if (typeof loc.boundingBox === "function") {
            boxBeforeHover = await loc.boundingBox({ timeout: 1000 });
            if (
              !boxBeforeHover ||
              !(boxBeforeHover.width > 0) ||
              !(boxBeforeHover.height > 0) ||
              preHoverTopPoint.x < boxBeforeHover.x - 1 ||
              preHoverTopPoint.x > boxBeforeHover.x + boxBeforeHover.width + 1 ||
              preHoverTopPoint.y < boxBeforeHover.y - 1 ||
              preHoverTopPoint.y > boxBeforeHover.y + boxBeforeHover.height + 1
            ) {
              return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
            }
          }
          await page.mouse.move(preHoverTopPoint.x, preHoverTopPoint.y);
        } catch {
          const vErr = await verifyTargetFresh(page, obs, entry, { requireActionable: true });
          if (!vErr.ok) {
            if (vErr.reason === "document_changed") clearActiveObservation();
            return makeStaleTargetResult("click", vErr.reason, tabRef, page, st);
          }
          return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
        }
        await page
          .evaluate(() =>
            typeof requestAnimationFrame === "function"
              ? new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
              : undefined,
          )
          .catch(() => {});
        const postHover = await verifyTargetFresh(page, obs, entry, {
          requireEditable: false,
          requireFocused: false,
          requireActionable: true,
          checkOcclusion: true,
          expectedHitPoint: preHoverHitPoint,
          expectedTopPoint: preHoverTopPoint,
        });
        if (!postHover.ok) {
          if (postHover.reason === "document_changed") clearActiveObservation();
          return makeStaleTargetResult("click", postHover.reason, tabRef, page, st);
        }
        if (postHover.occluded) {
          return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
        }
        if (boxBeforeHover && typeof loc.boundingBox === "function") {
          const afterBox = await loc.boundingBox({ timeout: 1000 }).catch(() => null);
          if (
            !afterBox ||
            Math.abs(afterBox.x - boxBeforeHover.x) > 1 ||
            Math.abs(afterBox.y - boxBeforeHover.y) > 1 ||
            Math.abs(afterBox.width - boxBeforeHover.width) > 1 ||
            Math.abs(afterBox.height - boxBeforeHover.height) > 1
          ) {
            return makeStaleTargetResult("click", "pre_dispatch_failed", tabRef, page, st);
          }
        }
        dispatched = true;
        await page.mouse.down();
        await page.mouse.up();
      } else {
        dispatched = true;
        await loc.click({ timeout: 2000 });
      }
      dispatched = false;
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, `clicked ${elRef}`);
      observeOptions = { expectedTarget: entry };
    } else if (kind === "fill") {
      const elRef = action.element_ref ?? action.elementRef;
      const resolved = resolveEntry(tabRef, elRef, st);
      if (!resolved.ok) {
        return makeStaleTargetResult("fill", resolved.reason, tabRef, page, st);
      }
      const { obs, entry } = resolved;
      const val = String(action.value ?? "");
      const fillRes = await executeNativeVerifiedFill(
        page,
        obs,
        entry,
        val,
        {
          requireMainFrame: false,
          rejectFileInput: false,
          requireUniqueLocator: false,
          allowSubmitterDisabledChange: false,
          checkOcclusion: false,
          enforceMaxLength: false,
          scrollBeforeVerify: false,
        },
        (v) => {
          dispatched = v;
        },
      );
      if (!fillRes.ok) {
        if (fillRes.uncertain) {
          clearActiveObservation();
          return {
            ok: false,
            tabRef,
            openTabs: [...tabs.keys()],
            url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
            title: null,
            observation: isAuth
              ? "Authenticated browser action dispatch was attempted and its outcome is uncertain; run inspect before retrying."
              : "Action dispatch was attempted and its outcome is uncertain; run inspect before retrying.",
            failure: makeFailure("fill: dispatch_uncertain", st),
            authExpired: false,
          };
        }
        if (fillRes.reason === "document_changed") clearActiveObservation();
        return makeStaleTargetResult("fill", fillRes.reason, tabRef, page, st);
      }
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, `filled ${elRef}`);
      observeOptions = { expectedTarget: entry };
    } else if (kind === "fillFields") {
      if (isAuth) {
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url: strictAuthOriginPath(page.url()) || null,
          title: null,
          observation:
            "fillFields is only supported on isolated browser sessions; use single-field fill on authenticated sessions.",
          failure: makeFailure("fillFields: authenticated_not_supported", st),
          authExpired: false,
        };
      }
      const parsedBatch = validateFillFieldsBatchParam(action.fields);
      if (!parsedBatch.ok) {
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url: sanitizeUrl(page.url(), false) || null,
          title: null,
          observation: parsedBatch.error,
          failure: makeFailure("fillFields: invalid_args", st),
          completedCount: 0,
          failedIndex: parsedBatch.failedIndex,
          failedRef: parsedBatch.failedRef,
          fieldResults: [],
          authExpired: false,
        };
      }
      const batchFields = parsedBatch.fields;
      const batchValues = batchFields.map((item) => item.value);
      const batchPwRefs = new Set();
      const fieldResults = batchFields.map((item, idx) => ({
        index: idx,
        elementRef: item.elementRef,
        status: "skipped",
      }));
      const failBatch = async ({ completedCount, failedIndex, failedRef, reason, preValidation, captureSnapshot }) => {
        const safeReason =
          reason === "dispatch_uncertain" || Object.prototype.hasOwnProperty.call(STALE_REASON_MESSAGES, reason)
            ? reason
            : "verify_failed";
        fieldResults[failedIndex] = {
          index: failedIndex,
          elementRef: failedRef,
          status: "failed",
          reason: safeReason,
        };
        if (safeReason === "document_changed" || safeReason === "dispatch_uncertain") {
          clearActiveObservation();
        }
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
            // Do not leave stale focus authorization active if failure snapshot could not be captured.
            clearActiveObservation();
          }
        }
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url,
          title,
          observation,
          failure: makeFailure(`fillFields[${failedIndex}]: ${safeReason}`, st, [], batchValues),
          completedCount,
          failedIndex,
          failedRef,
          fieldResults,
          authExpired: false,
        };
      };

      // Phase 1A: Fast static / cached observation pre-validation across EVERY field (zero DOM side-effects).
      const resolvedItems = [];
      for (let i = 0; i < batchFields.length; i += 1) {
        const { elementRef: elRef, value: val } = batchFields[i];
        const resolved = resolveEntry(tabRef, elRef, st);
        if (!resolved.ok) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: resolved.reason,
            preValidation: true,
            captureSnapshot: false,
          });
        }
        const { obs, entry } = resolved;
        if (!entry.meta.inMainFrame) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "iframe_not_allowed",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.tag === "input" && entry.meta.inputType === "file") {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "file_input_not_allowed",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.inert) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "element_inert",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.disabled || entry.aria.disabled) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "element_disabled",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (!entry.meta.editable) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "element_not_editable",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.readOnly) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "element_readonly",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.tag === "input" && !isValidHtmlConstrainedInputValue(entry.meta.inputType, val)) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "invalid_fill_value",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        if (entry.meta.maxLength >= 0 && val.length > entry.meta.maxLength) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: elRef,
            reason: "maxlength_exceeded",
            preValidation: true,
            captureSnapshot: false,
          });
        }
        batchPwRefs.add(entry.pwRef);
        resolvedItems.push({ elRef, val, obs, entry });
      }

      // Phase 1B: Live DOM, uniqueness, main-frame, enclosing-record, constrained-value, occlusion
      // & hover-overlay pre-validation across EVERY entry BEFORE mutating field 0 (`T-1869`, `m-5903`).
      const hasExplicitMouse = Boolean(
        page.mouse &&
          typeof page.mouse.move === "function" &&
          typeof page.mouse.down === "function" &&
          typeof page.mouse.up === "function",
      );
      const batchVerifyOpts = {
        requireEditable: true,
        requireFocused: false,
        requireActionable: true,
        requireMainFrame: true,
        rejectFileInput: true,
        requireUniqueLocator: true,
        allowSubmitterDisabledChange: true,
      };
      // Phase 1B-1: Read-only live DOM, uniqueness, main-frame, enclosing-record, constrained-value,
      // and static occlusion sweep across EVERY entry BEFORE moving the pointer (`T-1869`, `m-5903`).
      const preflightReadOnly = async (i) => {
        const { elRef, val, obs, entry } = resolvedItems[i];
        const loc = page.getByRef(entry.pwRef);
        try {
          if (typeof loc.scrollIntoViewIfNeeded === "function") {
            await loc.scrollIntoViewIfNeeded({ timeout: 2000 });
          }
        } catch {
          const vErr = await verifyTargetFresh(page, obs, entry, batchVerifyOpts);
          return { ok: false, reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed" };
        }
        const vLive = await verifyTargetFresh(page, obs, entry, {
          ...batchVerifyOpts,
          checkOcclusion: true,
          probeFillValue: val,
        });
        if (!vLive.ok) return { ok: false, reason: vLive.reason };
        if (vLive.probeFillAccepted === false) return { ok: false, reason: "invalid_fill_value" };
        if (vLive.maxLength >= 0 && val.length > vLive.maxLength) return { ok: false, reason: "maxlength_exceeded" };
        if (vLive.occluded) return { ok: false, reason: "overlay_occluded" };
        return { ok: true, loc, vLive };
      };
      for (let i = 0; i < resolvedItems.length; i += 1) {
        const chk = await preflightReadOnly(i);
        if (!chk.ok) {
          return failBatch({
            completedCount: 0,
            failedIndex: i,
            failedRef: resolvedItems[i].elRef,
            reason: chk.reason,
            preValidation: true,
            captureSnapshot: false,
          });
        }
      }

      // Phase 1B-2: Hover-overlay preflight probe across `0..n-1` (only runs after all read-only
      // checks pass for the whole batch).
      if (hasExplicitMouse) {
        for (let i = 0; i < resolvedItems.length; i += 1) {
          const { elRef, val, obs, entry } = resolvedItems[i];
          const chk = await preflightReadOnly(i);
          if (!chk.ok) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: chk.reason,
              preValidation: true,
              captureSnapshot: false,
            });
          }
          const { loc, vLive } = chk;
          if (!vLive.hitPoint || !vLive.topPoint) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: "overlay_occluded",
              preValidation: true,
              captureSnapshot: false,
            });
          }
          let boxBeforeHover = null;
          try {
            if (typeof loc.boundingBox === "function") {
              boxBeforeHover = await loc.boundingBox({ timeout: 1000 });
              if (
                !boxBeforeHover ||
                !(boxBeforeHover.width > 0) ||
                !(boxBeforeHover.height > 0) ||
                vLive.topPoint.x < boxBeforeHover.x - 1 ||
                vLive.topPoint.x > boxBeforeHover.x + boxBeforeHover.width + 1 ||
                vLive.topPoint.y < boxBeforeHover.y - 1 ||
                vLive.topPoint.y > boxBeforeHover.y + boxBeforeHover.height + 1
              ) {
                return failBatch({
                  completedCount: 0,
                  failedIndex: i,
                  failedRef: elRef,
                  reason: "overlay_occluded",
                  preValidation: true,
                  captureSnapshot: false,
                });
              }
            }
            await page.mouse.move(vLive.topPoint.x, vLive.topPoint.y);
          } catch {
            const vErr = await verifyTargetFresh(page, obs, entry, batchVerifyOpts);
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: !vErr.ok ? vErr.reason : "pre_dispatch_failed",
              preValidation: true,
              captureSnapshot: false,
            });
          }
          await page
            .evaluate(() =>
              typeof requestAnimationFrame === "function"
                ? new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)))
                : undefined,
            )
            .catch(() => {});
          const postHover = await verifyTargetFresh(page, obs, entry, {
            ...batchVerifyOpts,
            checkOcclusion: true,
            expectedHitPoint: vLive.hitPoint,
            expectedTopPoint: vLive.topPoint,
            probeFillValue: val,
          });
          if (!postHover.ok) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: postHover.reason,
              preValidation: true,
              captureSnapshot: false,
            });
          }
          if (postHover.probeFillAccepted === false) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: "invalid_fill_value",
              preValidation: true,
              captureSnapshot: false,
            });
          }
          if (postHover.occluded) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: "overlay_occluded",
              preValidation: true,
              captureSnapshot: false,
            });
          }
          if (postHover.maxLength >= 0 && val.length > postHover.maxLength) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: elRef,
              reason: "maxlength_exceeded",
              preValidation: true,
              captureSnapshot: false,
            });
          }
          if (boxBeforeHover && typeof loc.boundingBox === "function") {
            const afterBox = await loc.boundingBox({ timeout: 1000 }).catch(() => null);
            if (
              !afterBox ||
              Math.abs(afterBox.x - boxBeforeHover.x) > 1 ||
              Math.abs(afterBox.y - boxBeforeHover.y) > 1 ||
              Math.abs(afterBox.width - boxBeforeHover.width) > 1 ||
              Math.abs(afterBox.height - boxBeforeHover.height) > 1
            ) {
              return failBatch({
                completedCount: 0,
                failedIndex: i,
                failedRef: elRef,
                reason: "overlay_occluded",
                preValidation: true,
                captureSnapshot: false,
              });
            }
          }
        }
      }

      // Phase 1C: Final read-only preflight confirmation sweep across `0..n-1` AFTER all hover
      // probes finish and BEFORE Phase 2 writes field 0 (no pointer movement). Catches later
      // hover/scroll handlers mutating earlier fields (e.g. `C.onmouseenter` disabling `B`, `m-5903`).
      if (resolvedItems.length > 1) {
        for (let i = 0; i < resolvedItems.length; i += 1) {
          const chk = await preflightReadOnly(i);
          if (!chk.ok) {
            return failBatch({
              completedCount: 0,
              failedIndex: i,
              failedRef: resolvedItems[i].elRef,
              reason: chk.reason,
              preValidation: true,
              captureSnapshot: false,
            });
          }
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
            requireMainFrame: true,
            rejectFileInput: true,
            requireUniqueLocator: true,
            allowSubmitterDisabledChange: true,
            checkOcclusion: true,
            enforceMaxLength: true,
            scrollBeforeVerify: true,
            probeFillValue: val,
            verifyEditOutcome: true,
          },
          (v) => {
            dispatched = v;
          },
        );
        if (!stepRes.ok) {
          if (
            stepRes.observedSlice &&
            typeof stepRes.observedSlice.start === "number" &&
            typeof stepRes.observedSlice.len === "number" &&
            stepRes.observedSlice.start >= 0 &&
            stepRes.observedSlice.len >= 3
          ) {
            const normVal = entry.meta.tag === "textarea" ? val.replace(/\r\n?/g, "\n") : val;
            const derived = normVal.slice(
              stepRes.observedSlice.start,
              stepRes.observedSlice.start + stepRes.observedSlice.len,
            );
            if (derived.trim().length >= 3) {
              batchValues.push(derived);
            }
          }
          if (completedCount > 0) {
            st.structuralChangeCount += 1;
          }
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
        ok: true,
        ...freshObs,
        failure: null,
        completedCount,
        fieldResults,
        authExpired: false,
      };
    } else if (kind === "press") {
      const elRef = action.element_ref ?? action.elementRef ?? null;
      const parsedKey = parseKeyChord(action.key);
      const elRefErr = validateElementRefParam(elRef);
      if (!parsedKey.ok || elRefErr) {
        return {
          ok: false,
          tabRef,
          openTabs: [...tabs.keys()],
          url: (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null,
          title: null,
          observation: !parsedKey.ok ? parsedKey.error : elRefErr,
          failure: makeFailure("press: invalid_args", st),
          authExpired: false,
        };
      }

      if (elRef !== null) {
        const resolved = resolveEntry(tabRef, elRef, st);
        if (!resolved.ok) {
          return makeStaleTargetResult("press", resolved.reason, tabRef, page, st);
        }
        const { obs, entry } = resolved;
        const v1 = await verifyTargetFresh(page, obs, entry, {
          requireEditable: false,
          requireFocused: false,
          requireActionable: true,
          rejectAmbiguousFocus: parsedKey.activating,
        });
        if (!v1.ok) {
          if (v1.reason === "document_changed") clearActiveObservation();
          return makeStaleTargetResult("press", v1.reason, tabRef, page, st);
        }
        const loc = page.getByRef(entry.pwRef);
        if (!v1.isFocused) {
          try {
            await loc.focus({ timeout: 2000 });
          } catch {
            const vErr = await verifyTargetFresh(page, obs, entry, {
              requireFocused: true,
              requireActionable: true,
              rejectAmbiguousFocus: parsedKey.activating,
            });
            if (!vErr.ok) {
              if (vErr.reason === "document_changed") clearActiveObservation();
              return makeStaleTargetResult("press", vErr.reason, tabRef, page, st);
            }
            return makeStaleTargetResult("press", "pre_dispatch_failed", tabRef, page, st);
          }
          const v2 = await verifyTargetFresh(page, obs, entry, {
            requireFocused: true,
            requireActionable: true,
            rejectAmbiguousFocus: parsedKey.activating,
          });
          if (!v2.ok) {
            if (v2.reason === "document_changed") clearActiveObservation();
            return makeStaleTargetResult("press", v2.reason, tabRef, page, st);
          }
        }
        const chordRes = await executeVerifiedChordPress(
          page,
          obs,
          entry,
          parsedKey,
          parsedKey.activating,
          (v) => {
            dispatched = v;
          },
        );
        if (!chordRes.ok) {
          if (chordRes.reason === "document_changed") clearActiveObservation();
          return makeStaleTargetResult("press", chordRes.reason, tabRef, page, st);
        }
        if (parsedKey.activating) {
          observeOptions = { expectedTarget: entry };
        }
      } else if (parsedKey.activating) {
        const obs = activeObservation;
        if (!obs || obs.tabRef !== tabRef || obs.docLoadSeq !== st.docLoadSeq) {
          return makePressFocusRefusal(
            st.lastClearedByReload ? "document_changed" : "no_focused_control",
            tabRef,
            page,
            st,
          );
        }
        if (obs.focusDrifted) {
          return makePressFocusRefusal("focus_drifted", tabRef, page, st);
        }
        if (!obs.focusedTarget) {
          return makePressFocusRefusal("no_focused_control", tabRef, page, st);
        }
        const target = obs.focusedTarget;
        const vFocus = await verifyTargetFresh(page, obs, target, {
          requireEditable: false,
          requireFocused: true,
          requireActionable: true,
          rejectAmbiguousFocus: true,
        });
        if (!vFocus.ok) {
          if (vFocus.reason === "document_changed") clearActiveObservation();
          return makePressFocusRefusal(vFocus.reason, tabRef, page, st);
        }
        const chordRes = await executeVerifiedChordPress(
          page,
          obs,
          target,
          parsedKey,
          true,
          (v) => {
            dispatched = v;
          },
        );
        if (!chordRes.ok) {
          if (chordRes.reason === "document_changed") clearActiveObservation();
          return makePressFocusRefusal(chordRes.reason, tabRef, page, st);
        }
        observeOptions = { expectedTarget: target };
      } else {
        // Untargeted non-activating chord: always release modifiers in `finally` even if the base
        // key is unknown/invalid (`m-5820` Finding #8: prevents stuck Shift on `Shift+Invalid`).
        if (parsedKey.modifiers.length > 0) {
          const pressedMods = [];
          try {
            for (const mod of parsedKey.modifiers) {
              await page.keyboard.down(mod);
              pressedMods.push(mod);
            }
            dispatched = true;
            await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
            dispatched = false;
          } finally {
            for (const mod of [...pressedMods].reverse()) {
              await page.keyboard.up(mod).catch(() => {});
            }
          }
        } else {
          dispatched = true;
          await page.keyboard.press(parsedKey.baseKey, { delay: 10 });
          dispatched = false;
        }
      }
      st.structuralChangeCount += 1;
      if (!isAuth) pushBounded(st.domChanges, "pressed key");
    } else if (kind === "wait") {
      const prevObs = activeObservation && activeObservation.tabRef === tabRef ? activeObservation : null;
      const prevFocused = prevObs?.focusedTarget ?? null;
      const rawTimeout = action.timeout_ms ?? action.timeoutMs ?? 5000;
      const parsedTimeout = Number(rawTimeout);
      const timeout = Math.min(30000, Math.max(100, Number.isFinite(parsedTimeout) ? parsedTimeout : 5000));
      if (action.selector && action.text) {
        const deadline = Date.now() + timeout;
        const h = await page.waitForSelector(action.selector, { timeout });
        if (h && typeof h.dispose === "function") await h.dispose().catch(() => {});
        const remaining = deadline - Date.now();
        if (remaining <= 0) {
          throw new Error("wait timed out before text matched");
        }
        await page.getByText(action.text).first().waitFor({ timeout: remaining });
      } else if (action.selector) {
        const h = await page.waitForSelector(action.selector, { timeout });
        if (h && typeof h.dispose === "function") await h.dispose().catch(() => {});
      } else if (action.text) {
        await page.getByText(action.text).first().waitFor({ timeout });
      } else {
        await page.waitForTimeout(Math.min(timeout, 5000));
      }
      observeOptions = { preserveFocusFrom: prevFocused, prevFocusDrifted: Boolean(prevObs?.focusDrifted) };
    } else {
      throw new Error(`unsupported browser action ${kind}`);
    }

    const expired = await detectAuthExpiry(page, st, requestedUrl);
    if (expired) {
      clearActiveObservation();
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

    const obs = await buildObservation(tabRef, page, observeOptions);
    return { ok: true, ...obs, failure: null, authExpired: false };
  } catch (err) {
    const safeUrl = (isAuth ? strictAuthOriginPath(page.url()) : sanitizeUrl(page.url(), false)) || null;
    if (dispatched) {
      clearActiveObservation();
      const safeStep = ["open", "inspect", "click", "fill", "fillFields", "press", "wait", "selectTab", "closeTab"].includes(kind)
        ? kind
        : "action";
      return {
        ok: false,
        tabRef,
        openTabs: [...tabs.keys()],
        url: safeUrl,
        title: null,
        observation: isAuth
          ? "Authenticated browser action dispatch was attempted and its outcome is uncertain; run inspect before retrying."
          : "Action dispatch was attempted and its outcome is uncertain; run inspect before retrying.",
        failure: makeFailure(`${safeStep}: dispatch_uncertain`, st),
        authExpired: false,
      };
    }
    if (isAuth) {
      const safeStep = ["open", "inspect", "click", "fill", "fillFields", "press", "wait", "selectTab", "closeTab"].includes(kind)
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
  clearActiveObservation();
  for (const st of tabState.values()) {
    if (st?.cdpSession) {
      await st.cdpSession.detach?.().catch(() => {});
      st.cdpSession = null;
    }
  }
  tabs.clear();
  tabState.clear();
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
