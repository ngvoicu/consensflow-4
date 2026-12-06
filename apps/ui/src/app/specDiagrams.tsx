// Offline Mermaid renderer for Specs viewer ```mermaid fences, ported from ConsensFlow 3's
// `app/ui/core/diagrams.js` with strict security level and defense-in-depth SVG sanitization.
// Lazy-loads the vendored ESM bundle only when a Mermaid diagram is first rendered so startup
// bundle size stays small and zero network fetches ever occur.

import { useEffect, useRef, useState } from "react";
import type { MermaidDrawer } from "../vendor/mermaid.js";

/** Maximum diagrams drawn in a single spec document; extras display source with a note. */
export const MAX_SPEC_DIAGRAMS = 50;

/** Mermaid settings a diagram directive is forbidden from overriding. */
const SECURE: string[] = [
  "secure",
  "securityLevel",
  "startOnLoad",
  "maxTextSize",
  "maxEdges",
  "suppressErrorRendering",
  "dompurifyConfig",
  "htmlLabels",
  "theme",
  "themeVariables",
  "themeCSS",
  "fontFamily",
  "altFontFamily",
  "darkMode",
];

/** Extra tags/attributes Mermaid's internal DOMPurify must strip from labels. */
const LABELS = {
  FORBID_TAGS: [
    "img",
    "image",
    "picture",
    "source",
    "video",
    "audio",
    "track",
    "iframe",
    "frame",
    "object",
    "embed",
    "link",
    "style",
    "svg",
    "math",
    "form",
    "input",
    "button",
    "textarea",
    "select",
    "meta",
    "base",
  ],
  FORBID_ATTR: [
    "style",
    "src",
    "srcset",
    "href",
    "xlink:href",
    "action",
    "formaction",
    "background",
    "poster",
  ],
};

/** A node's image address (`A@{ img: "…" }`, key quoted or not). */
const NODE_IMAGE = /((?:\bimg|"img"|'img')\s*:\s*)("[^"]*"|'[^']*'|[^,}\s]*)/gi;

/** Elements dropped with their entire subtrees from rendered SVG output. */
const DROPPED = new Set([
  "script",
  "iframe",
  "frame",
  "object",
  "embed",
  "img",
  "image",
  "video",
  "audio",
  "source",
  "track",
  "link",
  "meta",
  "base",
  "form",
  "input",
  "button",
  "textarea",
  "select",
  "animate",
  "set",
  "animatemotion",
  "animatetransform",
]);

/** Attributes capable of referencing external addresses. */
const ADDRESSES = new Set(["href", "xlink:href", "src", "srcset", "action", "formaction", "poster"]);

type MermaidLoader = () => Promise<MermaidDrawer>;

let loaded: Promise<MermaidDrawer> | null = null;
const defaultLoader: MermaidLoader = () => {
  loaded ??= import("../vendor/mermaid.js").then((mod) => mod.default);
  return loaded;
};
let activeLoader: MermaidLoader = defaultLoader;

/** Replaces the dynamic Mermaid loader (used by unit tests without browser SVG layout). */
export function setMermaidLoaderForTests(loader: MermaidLoader | null): void {
  activeLoader = loader ?? defaultLoader;
  loaded = null;
}

/** Diagrams draw one at a time: Mermaid measures in the shared document DOM. */
let queue: Promise<void> = Promise.resolve();
let drawnSeq = 0;

const nextTurn = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

function cssVar(name: string): string {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return "";
  }
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

function isDarkHex(colour: string): boolean {
  const hex = /^#?([0-9a-f]{6})$/i.exec(colour)?.[1];
  if (hex === undefined) {
    return true;
  }
  const r = Number.parseInt(hex.slice(0, 2), 16) / 255;
  const g = Number.parseInt(hex.slice(2, 4), 16) / 255;
  const b = Number.parseInt(hex.slice(4, 6), 16) / 255;
  return 0.2126 * r + 0.7152 * g + 0.0722 * b < 0.5;
}

function themeColours(): Record<string, string | boolean> {
  const ink = cssVar("--ink") || "#09090b";
  const deep = cssVar("--deep") || "#0e0e11";
  const panel = cssVar("--panel") || "#18181b";
  const raised = cssVar("--panel-raised") || "#222226";
  const line = cssVar("--line") || "#3f3f46";
  const text = cssVar("--text") || "#fafafa";
  const muted = cssVar("--muted") || "#a1a1aa";
  const accent = cssVar("--accent") || "#a5b4fc";
  const dim = cssVar("--accent-dim") || "#3730a3";
  const amber = cssVar("--amber") || "#fcd34d";
  const ui = cssVar("--ui") || "sans-serif";
  return {
    darkMode: isDarkHex(ink),
    background: deep,
    fontFamily: ui,
    fontSize: "13px",
    primaryColor: raised,
    primaryTextColor: text,
    primaryBorderColor: accent,
    secondaryColor: panel,
    secondaryTextColor: text,
    tertiaryColor: deep,
    tertiaryTextColor: text,
    lineColor: muted,
    textColor: text,
    titleColor: text,
    mainBkg: raised,
    nodeBorder: accent,
    nodeTextColor: text,
    clusterBkg: panel,
    clusterBorder: line,
    edgeLabelBackground: panel,
    noteBkgColor: panel,
    noteTextColor: text,
    noteBorderColor: amber,
    actorBkg: raised,
    actorBorder: dim,
    actorTextColor: text,
    actorLineColor: muted,
    signalColor: text,
    signalTextColor: text,
    labelBoxBkgColor: panel,
    labelBoxBorderColor: line,
    labelTextColor: text,
    loopTextColor: muted,
    activationBkgColor: panel,
    activationBorderColor: accent,
    attributeBackgroundColorOdd: panel,
    attributeBackgroundColorEven: deep,
  };
}

/** Strips node image addresses (`A@{ img: "..." }`) so Mermaid never requests external media. */
export function quietDiagramCode(code: string): string {
  return code.replace(/@\{[^}]*\}/g, (data) => data.replace(NODE_IMAGE, '$1""'));
}

/**
 * Strips `@import`, `@font-face`, `image-set(...)`, and any non-fragment `url(...)` from CSS
 * after decoding CSS backslash hex escapes (e.g. `u\72l(...)` -> `url(...)`).
 */
export function quietCss(css: string): string {
  return css
    .replace(/\\([0-9a-f]{1,6})\s?|\\(.)/gis, (_, hex: string | undefined, character: string | undefined) => {
      if (hex === undefined) {
        return character ?? "";
      }
      const point = Number.parseInt(hex, 16);
      return point > 0 && point <= 0x10ffff ? String.fromCodePoint(point) : "";
    })
    .replace(/@(import|font-face)\b[^;{]*(\{[^}]*\})?;?/gi, "")
    .replace(/\b(?:-webkit-)?image-set\s*\([^)]*\)/gi, "none")
    .replace(/\burl\s*\(\s*(?!['"]?#)[^)]*\)/gi, "none");
}

/**
 * Parses and sanitizes Mermaid's SVG string into an imported DOM node with zero scripts, zero
 * inline event handlers, zero media/form/animation tags, unwrapped `<a>` tags, no external
 * resource URLs, and quieted `<style>` / `style` attributes.
 */
export function sanitizeMermaidSvg(svg: string): SVGSVGElement {
  const parsed = new DOMParser().parseFromString(svg, "text/html");
  const drawing = parsed.querySelector("svg");
  if (drawing === null) {
    throw new Error("Mermaid drew nothing.");
  }
  const nodes: Element[] = [drawing, ...drawing.querySelectorAll("*")];
  for (const node of nodes) {
    if (node !== drawing && !drawing.contains(node)) {
      continue;
    }
    const tag = node.localName.toLowerCase();
    if (DROPPED.has(tag)) {
      node.remove();
      continue;
    }
    if (tag === "a") {
      node.replaceWith(...node.childNodes);
      continue;
    }
    if (tag === "style") {
      node.textContent = quietCss(node.textContent ?? "");
    }
    for (const { name, value } of [...node.attributes]) {
      const lower = name.toLowerCase();
      if (lower.startsWith("on")) {
        node.removeAttribute(name);
      } else if (ADDRESSES.has(lower) && !value.trim().startsWith("#")) {
        node.removeAttribute(name);
      } else if (lower === "style") {
        node.setAttribute(name, quietCss(value));
      }
    }
  }
  return document.importNode(drawing, true) as SVGSVGElement;
}

/** Renders one Mermaid diagram inside the Specs viewer with serialized queueing and abort support. */
export function SpecDiagram({ code, index }: { code: string; index: number }) {
  const svgHostRef = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<"drawing" | "drawn" | "failed">("drawing");
  const [error, setError] = useState<string | null>(null);
  const overCap = index >= MAX_SPEC_DIAGRAMS;

  useEffect(() => {
    if (overCap) {
      return;
    }
    const controller = new AbortController();
    const { signal } = controller;
    setState("drawing");
    setError(null);
    svgHostRef.current?.replaceChildren();

    queue = queue.then(nextTurn).then(async () => {
      if (signal.aborted) {
        return;
      }
      drawnSeq += 1;
      const id = `spec-diagram-${drawnSeq}`;
      try {
        const drawer = await activeLoader();
        if (signal.aborted) {
          return;
        }
        drawer.initialize({
          startOnLoad: false,
          securityLevel: "strict",
          suppressErrorRendering: true,
          secure: SECURE,
          dompurifyConfig: LABELS,
          theme: "base",
          themeVariables: themeColours(),
          fontFamily: cssVar("--ui") || "sans-serif",
        });
        const { svg } = await drawer.render(id, quietDiagramCode(code));
        if (signal.aborted) {
          return;
        }
        const safeNode = sanitizeMermaidSvg(svg);
        if (signal.aborted) {
          return;
        }
        svgHostRef.current?.replaceChildren(safeNode);
        setState("drawn");
      } catch (cause) {
        document.getElementById(id)?.remove();
        document.getElementById(`d${id}`)?.remove();
        if (signal.aborted) {
          return;
        }
        const words = cause instanceof Error ? cause.message : String(cause);
        setError(`This diagram could not be drawn. ${words}`.trim());
        setState("failed");
      }
    });

    return () => {
      controller.abort();
      svgHostRef.current?.replaceChildren();
    };
  }, [code, overCap]);

  if (overCap) {
    return (
      <figure className="spec-diagram" data-state="undrawn">
        <p className="spec-diagram-note">Not drawn: a document draws its first {MAX_SPEC_DIAGRAMS} diagrams.</p>
        <pre className="spec-diagram-source">
          <code>{code}</code>
        </pre>
      </figure>
    );
  }

  return (
    <figure className="spec-diagram" data-state={state}>
      {state === "drawing" ? <p className="spec-diagram-note">Drawing the diagram…</p> : null}
      <div ref={svgHostRef} className="spec-diagram-canvas" hidden={state !== "drawn"} />
      {state === "failed" ? (
        <>
          <p className="spec-diagram-error">{error ?? "This diagram could not be drawn."}</p>
          <pre className="spec-diagram-source">
            <code>{code}</code>
          </pre>
        </>
      ) : null}
    </figure>
  );
}
