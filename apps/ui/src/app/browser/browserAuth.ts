// What the window takes and shows of the host's CF4 browser, apart from how it is drawn: which
// of two snapshots of it is the newer, and how much of a page's address may be shown.

import type { BrowserAuthSessionView } from "../../bindings/BrowserAuthSessionView";

/**
 * The newer of two snapshots of one host's CF4 browser. The host stamps every change of it later
 * than the last (`updatedAtMs`), so an answer or an event that lands late never undoes a newer
 * one: a sign-in dismissed or resumed is not shown as waited for again. The same one told again
 * is taken.
 */
export function newerBrowserAuth(was: BrowserAuthSessionView | null, next: BrowserAuthSessionView): BrowserAuthSessionView {
  return was !== null && next.updatedAtMs < was.updatedAtMs ? was : next;
}

/** `raw` read as a web page's address, or `null` where it is none. */
function webPage(raw: string): URL | null {
  try {
    const page = new URL(raw);
    // An address with no site of its own (`data:`, `javascript:`) has nothing that may be shown.
    return page.origin === "null" ? null : page;
  } catch {
    return null;
  }
}

/** A page's path as it may be shown, where it says more than its site. Never its query or fragment. */
export function displaySafePath(raw: string): string {
  const path = webPage(raw)?.pathname ?? "";
  return path === "/" ? "" : path;
}

/**
 * A page's address as it may be shown: its site and its path, and never its query or fragment,
 * which may carry what is not to be shown (a token, where to go next). Nothing at all where it
 * is no web address.
 */
export function displaySafeUrl(raw: string): string {
  return (webPage(raw)?.origin ?? "") + displaySafePath(raw);
}
