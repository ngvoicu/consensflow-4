// Deterministic zero-dependency portable export helper for host-stored Native Specs (`[NS-04]`).
// Builds uncompressed STORE ZIP archives with standard IEEE 802.3 CRC-32 for multi-file bundles
// and UTF-8 Markdown files for single-spec single-file exports.

import type { SpecExportBundle } from "../../bindings/SpecExportBundle";

export interface ZipEntryInput {
  path: string;
  content: string | Uint8Array;
}

export interface ExportPayload {
  filename: string;
  mimeType: string;
  bytes: Uint8Array;
  kind: "markdown" | "zip";
}

export type ExportSaveResult =
  | { ok: true; filename: string; confirmed: boolean }
  | { ok: false; cancelled?: boolean; unconfirmed?: boolean; error?: string };

export interface SaveExportOptions {
  /** When true (destructive delete flows), refuse unconfirmed fallback downloads. */
  requireConfirmed?: boolean | undefined;
}

export type SaveExportFn = (
  payload: ExportPayload,
  options?: SaveExportOptions,
) => Promise<ExportSaveResult>;

export const UNCONFIRMED_EXPORT_ERROR =
  "This window cannot confirm that exported specs were saved to disk. Export from Specs or run `cf4 spec export --out <dir>`, verify the files, then remove the project.";

/** Precomputed IEEE 802.3 CRC-32 lookup table (reversed polynomial 0xEDB88320). */
const CRC32_TABLE: Uint32Array = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let crc = i;
    for (let bit = 0; bit < 8; bit += 1) {
      crc = (crc & 1) !== 0 ? (crc >>> 1) ^ 0xedb88320 : crc >>> 1;
    }
    table[i] = crc >>> 0;
  }
  return table;
})();

/** Computes standard IEEE 802.3 CRC-32 over raw bytes as an unsigned 32-bit integer. */
export function crc32(bytes: Uint8Array): number {
  let crc = 0xffffffff;
  for (let i = 0; i < bytes.length; i += 1) {
    const byte = bytes[i] ?? 0;
    const entry = CRC32_TABLE[(crc ^ byte) & 0xff] ?? 0;
    crc = (crc >>> 8) ^ entry;
  }
  return (crc ^ 0xffffffff) >>> 0;
}

/** Encodes a UTC timestamp in ms to MS-DOS (time, date) fields for deterministic ZIP headers. */
function dosDateTimeUtc(timestampMs: number): { time: number; date: number } {
  const valid = Number.isFinite(timestampMs) && timestampMs > 0;
  const d = valid ? new Date(timestampMs) : new Date(Date.UTC(1980, 0, 1, 0, 0, 0));
  const rawYear = d.getUTCFullYear();
  if (rawYear < 1980) {
    return { time: 0, date: (0 << 9) | (1 << 5) | 1 };
  }
  const year = Math.min(2107, rawYear);
  const month = d.getUTCMonth() + 1;
  const day = d.getUTCDate();
  const hours = d.getUTCHours();
  const minutes = d.getUTCMinutes();
  const seconds = d.getUTCSeconds();
  const time = ((hours & 0x1f) << 11) | ((minutes & 0x3f) << 5) | ((seconds >> 1) & 0x1f);
  const date = (((year - 1980) & 0x7f) << 9) | ((month & 0x0f) << 5) | (day & 0x1f);
  return { time, date };
}

/** Normalizes a relative archive path to forward slashes without leading slashes. */
function normalizeArchivePath(raw: string): string {
  return raw.replace(/\\/g, "/").replace(/^\/+/, "").replace(/^\.\//, "");
}

/** Sanitizes a filename stem to portable ASCII characters across macOS, Linux, and Windows. */
export function safeFileStem(raw: string, fallback = "specs"): string {
  const cleaned = raw
    .trim()
    .replace(/[^a-zA-Z0-9._-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned.length > 0 ? cleaned : fallback;
}

/**
 * Builds a deterministic uncompressed (STORE, method 0) ZIP archive with UTF-8 filenames
 * (general purpose flag bit 11) and standard IEEE 802.3 CRC-32 checksums.
 */
export function buildZip(entries: readonly ZipEntryInput[], timestampMs = 0): Uint8Array {
  const encoder = new TextEncoder();
  const { time: dosTime, date: dosDate } = dosDateTimeUtc(timestampMs);

  interface PreparedEntry {
    nameBytes: Uint8Array;
    dataBytes: Uint8Array;
    crc: number;
    offset: number;
  }

  const prepared: PreparedEntry[] = [];
  let localSectionBytes = 0;
  let centralSectionBytes = 0;

  for (const entry of entries) {
    const normalizedPath = normalizeArchivePath(entry.path);
    const nameBytes = encoder.encode(normalizedPath);
    const dataBytes = typeof entry.content === "string" ? encoder.encode(entry.content) : entry.content;
    const crc = crc32(dataBytes);
    prepared.push({
      nameBytes,
      dataBytes,
      crc,
      offset: localSectionBytes,
    });
    localSectionBytes += 30 + nameBytes.length + dataBytes.length;
    centralSectionBytes += 46 + nameBytes.length;
  }

  const totalSize = localSectionBytes + centralSectionBytes + 22;
  const output = new Uint8Array(totalSize);
  const view = new DataView(output.buffer);

  // 1. Local file headers + raw file bytes
  let cursor = 0;
  for (const item of prepared) {
    view.setUint32(cursor, 0x04034b50, true); // Local file header signature
    view.setUint16(cursor + 4, 20, true); // Version needed to extract (2.0)
    view.setUint16(cursor + 6, 0x0800, true); // General purpose bit flag (UTF-8)
    view.setUint16(cursor + 8, 0, true); // Compression method: 0 (STORE)
    view.setUint16(cursor + 10, dosTime, true);
    view.setUint16(cursor + 12, dosDate, true);
    view.setUint32(cursor + 14, item.crc, true);
    view.setUint32(cursor + 18, item.dataBytes.length, true); // Compressed size
    view.setUint32(cursor + 22, item.dataBytes.length, true); // Uncompressed size
    view.setUint16(cursor + 26, item.nameBytes.length, true);
    view.setUint16(cursor + 28, 0, true); // Extra field length
    cursor += 30;
    output.set(item.nameBytes, cursor);
    cursor += item.nameBytes.length;
    output.set(item.dataBytes, cursor);
    cursor += item.dataBytes.length;
  }

  // 2. Central directory headers
  const centralDirOffset = cursor;
  for (const item of prepared) {
    view.setUint32(cursor, 0x02014b50, true); // Central directory file header signature
    view.setUint16(cursor + 4, 20, true); // Version made by
    view.setUint16(cursor + 6, 20, true); // Version needed to extract
    view.setUint16(cursor + 8, 0x0800, true); // General purpose bit flag (UTF-8)
    view.setUint16(cursor + 10, 0, true); // Compression method: 0 (STORE)
    view.setUint16(cursor + 12, dosTime, true);
    view.setUint16(cursor + 14, dosDate, true);
    view.setUint32(cursor + 16, item.crc, true);
    view.setUint32(cursor + 20, item.dataBytes.length, true);
    view.setUint32(cursor + 24, item.dataBytes.length, true);
    view.setUint16(cursor + 28, item.nameBytes.length, true);
    view.setUint16(cursor + 30, 0, true); // Extra field length
    view.setUint16(cursor + 32, 0, true); // File comment length
    view.setUint16(cursor + 34, 0, true); // Disk number start
    view.setUint16(cursor + 36, 0, true); // Internal file attributes
    view.setUint32(cursor + 38, 0, true); // External file attributes
    view.setUint32(cursor + 42, item.offset, true); // Relative offset of local header
    cursor += 46;
    output.set(item.nameBytes, cursor);
    cursor += item.nameBytes.length;
  }

  // 3. End of central directory record
  view.setUint32(cursor, 0x06054b50, true); // End of central directory signature
  view.setUint16(cursor + 4, 0, true); // Disk number
  view.setUint16(cursor + 6, 0, true); // Start disk
  view.setUint16(cursor + 8, prepared.length, true); // Entries on this disk
  view.setUint16(cursor + 10, prepared.length, true); // Total entries
  view.setUint32(cursor + 12, centralSectionBytes, true); // Size of central directory
  view.setUint32(cursor + 16, centralDirOffset, true); // Offset of central directory
  view.setUint16(cursor + 20, 0, true); // Comment length

  return output;
}

/**
 * Derives a filename stem for a single-file Markdown export from either an explicit spec slug
 * or the bundle's single file path (e.g. `auth-flow/SPEC.md` -> `auth-flow`).
 */
function singleMarkdownStem(bundle: SpecExportBundle, singleSlug?: string): string {
  if (singleSlug && singleSlug.trim().length > 0) {
    return safeFileStem(singleSlug, "spec");
  }
  const onlyPath = normalizeArchivePath(bundle.files[0]?.path ?? "");
  const segments = onlyPath.split("/").filter(Boolean);
  if (segments.length >= 2) {
    const parent = segments[segments.length - 2];
    if (parent) {
      return safeFileStem(parent, "spec");
    }
  }
  const leaf = segments[segments.length - 1] ?? "";
  const withoutExt = leaf.replace(/\.md$/i, "");
  if (withoutExt.length > 0 && withoutExt.toLowerCase() !== "spec") {
    return safeFileStem(withoutExt, "spec");
  }
  return safeFileStem(`${bundle.projectSlug}-spec`, "spec");
}

/**
 * Builds the downloadable payload for a `SpecExportBundle`:
 * - Single-spec single-file export -> direct UTF-8 `<slug>.md`
 * - Multi-file bundle -> deterministic STORE ZIP `<projectSlug>-specs.zip` (or `<slug>.zip` for single-spec multi-file bundles)
 */
export function buildExportPayload(bundle: SpecExportBundle, singleSlug?: string): ExportPayload {
  if (bundle.files.length === 1) {
    const only = bundle.files[0]!;
    const encoder = new TextEncoder();
    return {
      filename: `${singleMarkdownStem(bundle, singleSlug)}.md`,
      mimeType: "text/markdown;charset=utf-8",
      bytes: encoder.encode(only.content),
      kind: "markdown",
    };
  }
  const zipStem =
    singleSlug && singleSlug.trim().length > 0
      ? safeFileStem(singleSlug, "spec")
      : `${safeFileStem(bundle.projectSlug, "project")}-specs`;
  return {
    filename: `${zipStem}.zip`,
    mimeType: "application/zip",
    bytes: buildZip(bundle.files, bundle.exportedAtMs),
    kind: "zip",
  };
}

/**
 * Combines one or more non-empty thread `SpecExportBundle`s into a single deterministic STORE ZIP
 * where each thread's files live under its own top-level `<slug>/` folder.
 */
export function buildCombinedExportPayload(
  bundles: readonly SpecExportBundle[],
  archiveStem: string,
): ExportPayload {
  const usedPrefixes = new Set<string>();
  const entries: ZipEntryInput[] = [];
  let exportedAtMs = 0;

  for (const bundle of bundles) {
    if (bundle.files.length === 0) continue;
    if (bundle.exportedAtMs > exportedAtMs) {
      exportedAtMs = bundle.exportedAtMs;
    }
    const base = safeFileStem(bundle.projectSlug, "thread");
    let prefix = base;
    let suffix = 2;
    while (usedPrefixes.has(prefix)) {
      prefix = `${base}-${suffix}`;
      suffix += 1;
    }
    usedPrefixes.add(prefix);
    for (const file of bundle.files) {
      entries.push({
        path: `${prefix}/${normalizeArchivePath(file.path)}`,
        content: file.content,
      });
    }
  }

  return {
    filename: `${safeFileStem(archiveStem, "project")}-specs.zip`,
    mimeType: "application/zip",
    bytes: buildZip(entries, exportedAtMs),
    kind: "zip",
  };
}

interface FileSystemWritableLike {
  write(data: Blob | BufferSource | string): Promise<void>;
  close(): Promise<void>;
  abort?(): Promise<void>;
}

interface FileSystemFileHandleLike {
  name?: string;
  createWritable(): Promise<FileSystemWritableLike>;
}

interface SaveFilePickerOptionsLike {
  suggestedName?: string;
  types?: Array<{
    description?: string;
    accept: Record<string, string[]>;
  }>;
}

type WindowWithSavePicker = Window & {
  showSaveFilePicker?: (options?: SaveFilePickerOptionsLike) => Promise<FileSystemFileHandleLike>;
};

function toOwnedBuffer(bytes: Uint8Array): ArrayBuffer {
  const copy = new ArrayBuffer(bytes.byteLength);
  new Uint8Array(copy).set(bytes);
  return copy;
}

function isAbortError(error: unknown): boolean {
  if (!error || typeof error !== "object") {
    return false;
  }
  const name = (error as { name?: unknown }).name;
  return name === "AbortError";
}

/**
 * Default browser/webview saver:
 * - Uses `showSaveFilePicker` when available and awaits full `write` + `close` (`confirmed: true`).
 * - When `showSaveFilePicker` is unavailable:
 *   - If `requireConfirmed` is true (destructive delete flows), refuses without deleting (`unconfirmed: true`).
 *   - Otherwise triggers Blob + `<a download>` and returns `{ ok: true, filename, confirmed: false }`.
 */
export async function defaultSaveExport(
  payload: ExportPayload,
  options?: SaveExportOptions,
): Promise<ExportSaveResult> {
  if (typeof window !== "undefined") {
    const picker = (window as WindowWithSavePicker).showSaveFilePicker;
    if (typeof picker === "function") {
      try {
        const handle = await picker({
          suggestedName: payload.filename,
          types:
            payload.kind === "zip"
              ? [{ description: "ZIP archive", accept: { "application/zip": [".zip"] } }]
              : [{ description: "Markdown document", accept: { "text/markdown": [".md"] } }],
        });
        const writable = await handle.createWritable();
        try {
          await writable.write(toOwnedBuffer(payload.bytes));
          await writable.close();
        } catch (writeErr) {
          await writable.abort?.().catch(() => undefined);
          throw writeErr;
        }
        return { ok: true, filename: handle.name || payload.filename, confirmed: true };
      } catch (err) {
        if (isAbortError(err)) {
          return { ok: false, cancelled: true };
        }
        return { ok: false, error: err instanceof Error ? err.message : String(err) };
      }
    }
  }

  if (options?.requireConfirmed) {
    return {
      ok: false,
      unconfirmed: true,
      error: UNCONFIRMED_EXPORT_ERROR,
    };
  }

  try {
    if (
      typeof document === "undefined" ||
      typeof URL === "undefined" ||
      typeof URL.createObjectURL !== "function"
    ) {
      return { ok: false, error: "File downloads are not supported in this environment." };
    }
    const blob = new Blob([toOwnedBuffer(payload.bytes)], { type: payload.mimeType });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    link.href = url;
    link.download = payload.filename;
    link.rel = "noopener";
    link.style.display = "none";
    document.body.append(link);
    try {
      link.click();
    } finally {
      link.remove();
      if (typeof URL.revokeObjectURL === "function") {
        setTimeout(() => URL.revokeObjectURL(url), 1000);
      }
    }
    return { ok: true, filename: payload.filename, confirmed: false };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

let activeSaver: SaveExportFn = defaultSaveExport;

/** Replaces the default export saver in unit tests for deterministic cancel/error/success coverage. */
export function setExportSaverForTests(saver: SaveExportFn | null): void {
  activeSaver = saver ?? defaultSaveExport;
}

async function writeExportPayload(
  payload: ExportPayload,
  options?: {
    requireConfirmed?: boolean | undefined;
    saveExport?: SaveExportFn | undefined;
  },
): Promise<ExportSaveResult> {
  const saver = options?.saveExport ?? activeSaver;
  const saveOpts: SaveExportOptions | undefined =
    options?.requireConfirmed !== undefined ? { requireConfirmed: options.requireConfirmed } : undefined;
  try {
    const result = await saver(payload, saveOpts);
    if (options?.requireConfirmed && result.ok && result.confirmed !== true) {
      return {
        ok: false,
        unconfirmed: true,
        error: UNCONFIRMED_EXPORT_ERROR,
      };
    }
    return result;
  } catch (err) {
    if (isAbortError(err)) {
      return { ok: false, cancelled: true };
    }
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

/**
 * Serializes a `SpecExportBundle` into a portable `.md` or deterministic `.zip` payload
 * and writes it via the active (or injected) saver. Never throws.
 */
export async function saveExportBundle(
  bundle: SpecExportBundle,
  options?: {
    singleSlug?: string | undefined;
    requireConfirmed?: boolean | undefined;
    saveExport?: SaveExportFn | undefined;
  },
): Promise<ExportSaveResult> {
  if (bundle.files.length === 0) {
    return { ok: false, error: "Export bundle contained no files." };
  }
  const payload = buildExportPayload(bundle, options?.singleSlug);
  return writeExportPayload(payload, options);
}

/**
 * Serializes one or more non-empty thread `SpecExportBundle`s into a single combined STORE ZIP
 * (`<archiveStem>-specs.zip`, with each thread nested under `<slug>/...`) and writes it once via
 * the active (or injected) saver. Never throws.
 */
export async function saveCombinedExportBundles(
  bundles: readonly SpecExportBundle[],
  archiveStem: string,
  options?: {
    requireConfirmed?: boolean | undefined;
    saveExport?: SaveExportFn | undefined;
  },
): Promise<ExportSaveResult> {
  const nonEmpty = bundles.filter((bundle) => bundle.files.length > 0);
  if (nonEmpty.length === 0) {
    return { ok: false, error: "Export bundle contained no files." };
  }
  const payload = buildCombinedExportPayload(nonEmpty, archiveStem);
  return writeExportPayload(payload, options);
}
