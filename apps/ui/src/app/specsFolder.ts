// Helpers for organizing a project's Specmint folder, ported cleanly from ConsensFlow 3's
// `specs-folder.js`: registry table parsing, human-titled folder ordering, YAML frontmatter
// extraction, safe in-folder relative link resolution, file kind detection, and byte labels.

import type { SpecEntry } from "../bindings/SpecEntry";

export const REGISTRY = "registry.md";
export const ASSETS = "assets";
const SPEC_FILES = ["SPEC.md", "SPEC.html"] as const;
const COLUMNS = ["id", "title", "status", "priority", "progress", "updated"] as const;
const NUMBERED = [/^research-(\d+)\b/i, /^interview-(\d+)\b/i] as const;

export type SpecFileKind = "registry" | "markdown" | "html" | "image" | "text";

const KINDS: Record<string, SpecFileKind> = {
  md: "markdown",
  markdown: "markdown",
  html: "html",
  htm: "html",
  png: "image",
  jpg: "image",
  jpeg: "image",
  gif: "image",
  webp: "image",
  svg: "image",
};

const IMAGE_TYPES: Record<string, string> = {
  png: "image/png",
  jpg: "image/jpeg",
  jpeg: "image/jpeg",
  gif: "image/gif",
  webp: "image/webp",
  svg: "image/svg+xml",
};

export interface RegistryRow {
  id: string;
  title: string;
  status: string;
  priority: string;
  progress: string;
  updated: string;
  href: string | null;
  done: number | null;
  total: number | null;
}

export interface ParsedRegistry {
  heading: string | null;
  rows: RegistryRow[];
}

export interface ArrangedFile {
  kind: "file";
  name: string;
  path: string;
  label: string;
  size: number | null;
}

export interface ArrangedFolder {
  kind: "dir";
  name: string;
  path: string;
  label: string;
  open: boolean;
  entries: ArrangedEntry[];
}

export type ArrangedEntry = ArrangedFile | ArrangedFolder;

export interface ParsedFrontmatter {
  fields: Array<[string, string]>;
  body: string;
}

const byName = (a: SpecEntry, b: SpecEntry) => a.name.localeCompare(b.name, "en", { numeric: true });
const isFolder = (entry: SpecEntry) => entry.kind === "dir";

function extensionOf(path: string): string {
  const name = path.slice(path.lastIndexOf("/") + 1);
  return name.includes(".") ? name.slice(name.lastIndexOf(".") + 1).toLowerCase() : "";
}

/** What `path` is shown as: `registry`, `markdown`, `html`, `image`, or `text`. */
export function kindOf(path: string): SpecFileKind {
  if (path.toLowerCase() === REGISTRY) {
    return "registry";
  }
  return KINDS[extensionOf(path)] ?? "text";
}

export function imageType(path: string): string {
  return IMAGE_TYPES[extensionOf(path)] ?? "application/octet-stream";
}

const undotted = (entries: readonly SpecEntry[]) => entries.filter((entry) => !entry.name.startsWith("."));

const listedFile = (entry: SpecEntry, label = entry.name): ArrangedFile => ({
  kind: "file",
  name: entry.name,
  path: entry.path,
  label,
  size: entry.size,
});

function folded(entry: SpecEntry): ArrangedEntry {
  if (isFolder(entry)) {
    return {
      kind: "dir",
      name: entry.name,
      path: entry.path,
      label: entry.name,
      open: false,
      entries: byNames(entry.entries),
    };
  }
  return listedFile(entry);
}

function byNames(entries: readonly SpecEntry[]): ArrangedEntry[] {
  return undotted(entries).sort(byName).map(folded);
}

function insideSpec(entries: readonly SpecEntry[]): ArrangedEntry[] {
  const order = (entry: SpecEntry): [number, number] => {
    if (!isFolder(entry)) {
      const specIdx = SPEC_FILES.indexOf(entry.name as (typeof SPEC_FILES)[number]);
      if (specIdx !== -1) {
        return [0, specIdx];
      }
      for (const [at, form] of NUMBERED.entries()) {
        const found = form.exec(entry.name);
        if (found !== null) {
          return [1 + at, Number(found[1])];
        }
      }
    }
    return [NUMBERED.length + 1, 0];
  };
  return undotted(entries)
    .sort((a, b) => {
      const [x, y] = [order(a), order(b)];
      return x[0] - y[0] || x[1] - y[1] || byName(a, b);
    })
    .map(folded);
}

/**
 * Arranges the specs tree in Specmint order:
 * `registry.md` first; each spec folder labelled by its registry title (in registry order,
 * then by name), with `SPEC.md`/`SPEC.html`, `research-N`, `interview-N` first inside;
 * other top-level files by name; `assets/` folded at the end.
 */
export function arrange(all: readonly SpecEntry[], rows: readonly RegistryRow[] = []): ArrangedEntry[] {
  const entries = undotted(all);
  const place = new Map(rows.map((row, at) => [row.id, at]));
  const title = new Map(rows.map((row) => [row.id, row.title]));
  const rank = (entry: SpecEntry) => place.get(entry.name) ?? rows.length;
  const specs = entries
    .filter((entry) => isFolder(entry) && entry.name !== ASSETS)
    .sort((a, b) => rank(a) - rank(b) || byName(a, b));
  const files = entries.filter((entry) => !isFolder(entry));
  return [
    ...files.filter((entry) => entry.name.toLowerCase() === REGISTRY).map((entry) => listedFile(entry)),
    ...specs.map(
      (spec): ArrangedFolder => ({
        kind: "dir",
        name: spec.name,
        path: spec.path,
        label: title.get(spec.name) || spec.name,
        open: true,
        entries: insideSpec(spec.entries),
      }),
    ),
    ...files
      .filter((entry) => entry.name.toLowerCase() !== REGISTRY)
      .sort(byName)
      .map((entry) => listedFile(entry)),
    ...entries
      .filter((entry) => isFolder(entry) && entry.name === ASSETS)
      .map(
        (assets): ArrangedFolder => ({
          kind: "dir",
          name: assets.name,
          path: assets.path,
          label: assets.name,
          open: false,
          entries: byNames(assets.entries),
        }),
      ),
  ];
}

export function filesOf(arranged: readonly ArrangedEntry[]): string[] {
  return arranged.flatMap((entry) => (entry.kind === "dir" ? filesOf(entry.entries) : [entry.path]));
}

export function specFile(arranged: readonly ArrangedEntry[], id: string): string | null {
  const folder = arranged.find((entry): entry is ArrangedFolder => entry.kind === "dir" && entry.name === id);
  return folder ? (filesOf([folder])[0] ?? null) : null;
}

export function rowFile(row: RegistryRow, arranged: readonly ArrangedEntry[], folder: string, files: ReadonlySet<string>): string | null {
  const linked = row.href === null ? null : linkTarget(REGISTRY, row.href, folder, files);
  return linked ?? specFile(arranged, row.id);
}

export function firstFile(arranged: readonly ArrangedEntry[]): string | null {
  const reg = arranged.find((entry) => entry.kind === "file" && entry.path.toLowerCase() === REGISTRY);
  if (reg) {
    return reg.path;
  }
  const spec = arranged.find((entry) => entry.kind === "dir" && entry.name !== ASSETS);
  return (spec ? specFile(arranged, spec.name) : null) ?? filesOf(arranged)[0] ?? null;
}

/** Splits one Markdown table row into trimmed cells, preserving `\|` escapes. */
export function splitTableCells(row: string): string[] {
  const inner = row.trim().replace(/^\|/, "").replace(/\|$/, "");
  const found: string[] = [];
  let pieces: string[] = [];
  let from = 0;
  for (let at = inner.indexOf("|"); at !== -1; at = inner.indexOf("|", at + 1)) {
    if (inner[at - 1] === "\\") {
      pieces.push(inner.slice(from, at - 1), "|");
    } else {
      pieces.push(inner.slice(from, at));
      found.push(pieces.join(""));
      pieces = [];
    }
    from = at + 1;
  }
  pieces.push(inner.slice(from));
  found.push(pieces.join(""));
  return found.map((cell) => cell.trim());
}

const RULE_CELL = /^:?-+:?$/;

function isRule(line: string, count: number): boolean {
  if (!line.includes("-")) {
    return false;
  }
  const rule = splitTableCells(line);
  return rule.length === count && rule.every((cell) => RULE_CELL.test(cell));
}

function columnsOf(line: string): number[] | null {
  if (!line.includes("|")) {
    return null;
  }
  const named = splitTableCells(line).map((cell) => cell.toLowerCase());
  if (named.length !== COLUMNS.length) {
    return null;
  }
  const places = COLUMNS.map((column) => named.indexOf(column));
  return places.includes(-1) ? null : places;
}

function linkCell(cell: string): { text: string; href: string } | null {
  const found = /^\[([^[\]]*)\]\((?:<([^<>()\s]*)>|([^<>()\s]*))\)$/.exec(cell);
  return found === null ? null : { text: (found[1] ?? "").trim(), href: found[2] ?? found[3] ?? "" };
}

/**
 * Parses Specmint's `registry.md` table (`ID | Title | Status | Priority | Progress | Updated`
 * in any column order). Returns `null` when the file doesn't contain a Specmint registry table
 * so the viewer falls back to rich Markdown rendering.
 */
export function readRegistry(text: string): ParsedRegistry | null {
  const lines = text.split(/\r?\n/);
  const head = lines.findIndex((line, at) => columnsOf(line) !== null && isRule(lines[at + 1] ?? "", COLUMNS.length));
  if (head === -1) {
    return null;
  }
  const places = columnsOf(lines[head] ?? "");
  if (!places) {
    return null;
  }
  const heading = lines.slice(0, head).find((line) => /^\s*#{1,6}\s+/.test(line));
  const rows: RegistryRow[] = [];
  for (let at = head + 2; at < lines.length && (lines[at] ?? "").includes("|"); at += 1) {
    const said = splitTableCells(lines[at] ?? "");
    const pick = (idx: number) => said[places[idx] ?? -1] ?? "";
    const rawId = pick(0);
    const link = linkCell(rawId);
    const progressText = pick(4);
    const progressMatch = /^(\d+)\s*\/\s*(\d+)$/.exec(progressText);
    rows.push({
      id: link ? link.text : rawId,
      title: pick(1),
      status: pick(2),
      priority: pick(3),
      progress: progressText,
      updated: pick(5),
      href: link ? link.href : null,
      done: progressMatch ? Number(progressMatch[1]) : null,
      total: progressMatch ? Number(progressMatch[2]) : null,
    });
  }
  return {
    heading: heading ? heading.replace(/^\s*#{1,6}\s+/, "").trim() : null,
    rows,
  };
}

function walk(start: readonly string[], path: string): string | null {
  const names = [...start];
  for (const part of path.split("/")) {
    if (part === "" || part === ".") {
      continue;
    }
    if (part === "..") {
      if (names.length === 0) {
        return null;
      }
      names.pop();
    } else {
      names.push(part);
    }
  }
  return names.join("/");
}

/**
 * Resolves a relative link inside the specs folder (`from` -> `href`), rejecting schemes,
 * absolute paths, traversal outside the folder, and missing targets.
 */
export function linkTarget(from: string, href: string, folder: string, files: ReadonlySet<string>): string | null {
  const address = href.trim();
  if (/^[a-z][a-z0-9+.-]*:/i.test(address) || /^[/\\]/.test(address)) {
    return null;
  }
  let path = address.replace(/[?#].*$/, "");
  if (path === "") {
    return null;
  }
  try {
    path = decodeURIComponent(path);
  } catch {
    return null;
  }
  const here = from.includes("/") ? from.slice(0, from.lastIndexOf("/")).split("/") : [];
  const top = `${folder.replace(/^\.\//, "").replace(/\/+$/, "")}/`;
  const tries = [walk(here, path)];
  if (path.startsWith(top)) {
    tries.push(walk([], path.slice(top.length)));
  }
  return tries.find((target): target is string => target !== null && files.has(target)) ?? null;
}

/** Extracts leading YAML frontmatter (`--- ... ---`) into `[key, value]` pairs + body text. */
export function frontmatter(text: string): ParsedFrontmatter | null {
  const lines = text.split(/\r?\n/);
  if (lines[0]?.trim() !== "---") {
    return null;
  }
  const end = lines.findIndex((line, at) => at > 0 && /^(---|\.\.\.)\s*$/.test(line));
  if (end === -1) {
    return null;
  }
  const fields = lines
    .slice(1, end)
    .filter((line) => line.trim() !== "")
    .map((line): [string, string] => {
      const colon = line.indexOf(":");
      return colon === -1 ? [line.trim(), ""] : [line.slice(0, colon).trim(), line.slice(colon + 1).trim()];
    });
  return { fields, body: lines.slice(end + 1).join("\n") };
}

/** Human-readable file size matching CF3 (`812 bytes`, `12.5 KB`, `3.2 MB`). */
export function measure(size: number | null): string {
  if (size === null) {
    return "";
  }
  if (size < 1024) {
    return `${size} ${size === 1 ? "byte" : "bytes"}`;
  }
  if (size < 1024 * 1024) {
    return `${(size / 1024).toFixed(1)} KB`;
  }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}
