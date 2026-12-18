// Pure-TypeScript zero-dependency offline ZIP & Markdown bundle reader (`[NS-05]`).
// Parses STORE (method 0) and DEFLATE (method 8 via Web `DecompressionStream("deflate-raw")`)
// ZIP archives as well as direct multi-file Markdown / folder selections with strict safety
// caps, symlink & traversal rejection, IEEE 802.3 CRC-32 verification, and zero silent omissions.

import type { SpecExportFile } from "../../bindings/SpecExportFile";
import type { SpecImportUnsupportedFile } from "../../bindings/SpecImportUnsupportedFile";
import { crc32 } from "./exportBundle";

export const MAX_IMPORT_ENTRIES = 400;
export const MAX_IMPORT_FILE_BYTES = 512 * 1024; // 512 KiB
export const MAX_IMPORT_TOTAL_BYTES = 16 * 1024 * 1024; // 16 MiB

const EOCD_SIGNATURE = 0x06054b50;
const CENTRAL_DIR_SIGNATURE = 0x02014b50;
const LOCAL_HEADER_SIGNATURE = 0x04034b50;
const ZIP_METHOD_STORE = 0;
const ZIP_METHOD_DEFLATE = 8;
const ZIP_FLAG_ENCRYPTED = 0x0001;
const UNIX_FILE_TYPE_MASK = 0o170000;
const UNIX_FILE_TYPE_SYMLINK = 0o120000;
const MAX_EOCD_COMMENT_BYTES = 0xffff;

const STRICT_UTF8_DECODER = new TextDecoder("utf-8", { fatal: true });
const LOSSY_UTF8_DECODER = new TextDecoder("utf-8", { fatal: false });

export interface ReadImportResult {
  sourceLabel: string;
  files: SpecExportFile[];
  localUnsupported: SpecImportUnsupportedFile[];
  warnings: string[];
  error?: string;
}

export interface FileLike {
  readonly name: string;
  readonly size: number;
  readonly type?: string | undefined;
  readonly webkitRelativePath?: string | undefined;
  arrayBuffer(): Promise<ArrayBuffer>;
}

/** Returns true when `path` ends with a Markdown extension (`.md` or `.markdown`). */
export function isMarkdownPath(path: string): boolean {
  return /\.(?:md|markdown)$/i.test(path);
}

/** Returns true when `file` appears to be a `.zip` archive by filename extension. */
export function isZipFileName(name: string): boolean {
  return /\.zip$/i.test(name.trim());
}

const WINDOWS_RESERVED_STEM = /^(?:con|prn|aux|nul|com[1-9]|lpt[1-9])$/i;

function isWindowsReservedName(segment: string): boolean {
  const stem = segment.split(".")[0]?.trimEnd() ?? "";
  return WINDOWS_RESERVED_STEM.test(stem);
}

/**
 * Checks whether `rawPath` is a safe plain relative POSIX path:
 * - No empty string, leading `/`, backslash `\`, colon `:`, or ASCII control characters.
 * - No empty (`//`), `.`, or `..` segments.
 * - No Windows reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`-`COM9`, `LPT1`-`LPT9`).
 * Returns a human-readable refusal reason if unsafe, or `null` when valid.
 */
export function validateImportPath(rawPath: string, allowTrailingSlash = false): string | null {
  if (rawPath.length === 0) {
    return "Empty path is not allowed.";
  }
  for (let i = 0; i < rawPath.length; i += 1) {
    const code = rawPath.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) {
      return "Path contains control characters.";
    }
  }
  if (rawPath.startsWith("/")) {
    return "Absolute paths are not allowed.";
  }
  if (rawPath.includes("\\")) {
    return "Backslashes are not allowed in import paths.";
  }
  if (rawPath.includes(":")) {
    return "Drive letters or colons are not allowed in import paths.";
  }
  const trimmed = allowTrailingSlash && rawPath.endsWith("/") ? rawPath.slice(0, -1) : rawPath;
  if (trimmed.length === 0) {
    return "Empty path is not allowed.";
  }
  const segments = trimmed.split("/");
  for (const seg of segments) {
    if (seg.length === 0 || seg === "." || seg === "..") {
      return "Path traversal or empty path segments are not allowed.";
    }
    if (isWindowsReservedName(seg)) {
      return "Path uses a reserved Windows device name (CON, PRN, AUX, NUL, COM1-9, LPT1-9).";
    }
  }
  return null;
}

function hasNulByte(bytes: Uint8Array): boolean {
  for (let i = 0; i < bytes.length; i += 1) {
    if (bytes[i] === 0) {
      return true;
    }
  }
  return false;
}

function tryDecodeUtf8Text(bytes: Uint8Array): string | null {
  if (hasNulByte(bytes)) {
    return null;
  }
  try {
    return STRICT_UTF8_DECODER.decode(bytes);
  } catch {
    return null;
  }
}

/**
 * Classifies one validated, size-checked file payload with zero silent omissions:
 * - Valid UTF-8 text (`.md`, `.html`, `.js`, `.css`, etc.) -> `files` with UTF-8 content.
 * - Binary non-`.md` (`.png`, `.jpg`, `.pdf`, etc.) -> `files` with `{ path, content: "" }` so host reports it.
 * - Invalid UTF-8 `.md` -> `localUnsupported`.
 */
function classifyPayload(
  path: string,
  bytes: Uint8Array,
  files: SpecExportFile[],
  localUnsupported: SpecImportUnsupportedFile[],
): void {
  const text = tryDecodeUtf8Text(bytes);
  if (text !== null) {
    files.push({ path, content: text });
    return;
  }
  if (isMarkdownPath(path)) {
    localUnsupported.push({
      path,
      reason: "Invalid UTF-8 encoding in Markdown file.",
    });
    return;
  }
  // Binary non-Markdown file: preserve path with empty content so host flags it upfront in `unsupportedFiles`.
  files.push({ path, content: "" });
}

type InflateResult =
  | { ok: true; bytes: Uint8Array; bytesRead: number }
  | {
      ok: false;
      kind: "unsupported" | "file-limit" | "total-limit" | "corrupt";
      reason: string;
      bytesRead: number;
    };

/**
 * Decompresses raw DEFLATE bytes via Web `DecompressionStream("deflate-raw")` while enforcing
 * both per-file and remaining total uncompressed byte caps incrementally during streaming.
 */
async function inflateDeflateRaw(
  compressed: Uint8Array,
  maxEntryBytes: number,
  maxRemainingBytes: number,
): Promise<InflateResult> {
  const DecompressCtor = (globalThis as { DecompressionStream?: typeof DecompressionStream }).DecompressionStream;
  if (typeof DecompressCtor !== "function") {
    return {
      ok: false,
      kind: "unsupported",
      reason:
        "This browser environment cannot decompress deflated ZIP entries (DecompressionStream is unavailable). Export uncompressed or upload Markdown files directly.",
      bytesRead: 0,
    };
  }

  let stream: DecompressionStream;
  try {
    stream = new DecompressCtor("deflate-raw");
  } catch {
    return {
      ok: false,
      kind: "unsupported",
      reason:
        "This browser environment does not support raw DEFLATE decompression. Export uncompressed or upload Markdown files directly.",
      bytesRead: 0,
    };
  }

  const writer = stream.writable.getWriter();
  const reader = stream.readable.getReader();

  const writeDone = (async () => {
    try {
      if (compressed.byteLength > 0) {
        // Copy into a plain ArrayBuffer-backed Uint8Array for cross-realm Web Streams compatibility.
        const copy = new Uint8Array(compressed.byteLength);
        copy.set(compressed);
        await writer.write(copy);
      }
      await writer.close();
    } catch {
      // Errors surface on the readable side or are expected after early cancel/abort.
    }
  })();

  const chunks: Uint8Array[] = [];
  let total = 0;
  let limitError: { kind: "file-limit" | "total-limit"; reason: string } | null = null;

  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) {
        break;
      }
      if (!value || value.byteLength === 0) {
        continue;
      }
      total += value.byteLength;
      if (total > maxRemainingBytes) {
        limitError = {
          kind: "total-limit",
          reason: `Archive exceeds the ${Math.round(MAX_IMPORT_TOTAL_BYTES / (1024 * 1024))} MiB total uncompressed import limit.`,
        };
        await reader.cancel().catch(() => undefined);
        await writer.abort().catch(() => undefined);
        break;
      }
      if (total > maxEntryBytes) {
        limitError = {
          kind: "file-limit",
          reason: `File exceeds the ${Math.round(MAX_IMPORT_FILE_BYTES / 1024)} KiB per-file import limit.`,
        };
        await reader.cancel().catch(() => undefined);
        await writer.abort().catch(() => undefined);
        break;
      }
      chunks.push(value);
    }
  } catch {
    await writer.abort().catch(() => undefined);
    await writeDone;
    return {
      ok: false,
      kind: "corrupt",
      reason: "Failed to decompress deflated ZIP entry (corrupted or truncated stream).",
      bytesRead: total,
    };
  } finally {
    reader.releaseLock();
  }

  await writeDone;

  if (limitError) {
    return { ok: false, kind: limitError.kind, reason: limitError.reason, bytesRead: total };
  }

  const out = new Uint8Array(total);
  let offset = 0;
  for (const chunk of chunks) {
    out.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return { ok: true, bytes: out, bytesRead: total };
}

/** Finds the End of Central Directory (EOCD) offset, or `-1` if missing/corrupt. */
function findEocdOffset(bytes: Uint8Array, view: DataView): number {
  if (bytes.length < 22) {
    return -1;
  }
  const minOffset = Math.max(0, bytes.length - 22 - MAX_EOCD_COMMENT_BYTES);
  for (let pos = bytes.length - 22; pos >= minOffset; pos -= 1) {
    if (view.getUint32(pos, true) !== EOCD_SIGNATURE) {
      continue;
    }
    const commentLen = view.getUint16(pos + 20, true);
    if (pos + 22 + commentLen === bytes.length) {
      return pos;
    }
  }
  return -1;
}

/**
 * Pure-TS offline ZIP archive reader:
 * - Supports STORE (method 0) and DEFLATE (method 8 via Web `DecompressionStream("deflate-raw")`).
 * - Enforces max entries (400), max per-file size (512 KiB), max total uncompressed size (16 MiB).
 * - Rejects/flags path traversal, symlinks, encrypted entries, unsupported compression, duplicate paths,
 *   and CRC-32 mismatches into `localUnsupported` without silent omissions.
 */
export async function parseZipBytes(bytes: Uint8Array, sourceLabel = "archive.zip"): Promise<ReadImportResult> {
  const files: SpecExportFile[] = [];
  const localUnsupported: SpecImportUnsupportedFile[] = [];
  const warnings: string[] = [];
  const maxTotalMiB = Math.round(MAX_IMPORT_TOTAL_BYTES / (1024 * 1024));

  if (bytes.byteLength > MAX_IMPORT_TOTAL_BYTES) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: `ZIP archive exceeds the ${maxTotalMiB} MiB maximum import size.`,
    };
  }

  if (bytes.byteLength < 22) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "Not a valid ZIP archive (file is too small).",
    };
  }

  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const eocdOffset = findEocdOffset(bytes, view);
  if (eocdOffset < 0) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "Not a valid ZIP archive (missing End of Central Directory record).",
    };
  }

  const diskNumber = view.getUint16(eocdOffset + 4, true);
  const cdStartDisk = view.getUint16(eocdOffset + 6, true);
  const entriesOnDisk = view.getUint16(eocdOffset + 8, true);
  const totalEntries = view.getUint16(eocdOffset + 10, true);
  const cdSize = view.getUint32(eocdOffset + 12, true);
  const cdOffset = view.getUint32(eocdOffset + 16, true);

  if (totalEntries === 0xffff || cdSize === 0xffffffff || cdOffset === 0xffffffff) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "ZIP64 archives are not supported for browser spec imports.",
    };
  }

  if (diskNumber !== 0 || cdStartDisk !== 0 || entriesOnDisk !== totalEntries) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "Multi-disk ZIP archives are not supported.",
    };
  }

  if (cdOffset + cdSize !== eocdOffset) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "Corrupted ZIP archive (central directory does not end at end-of-central-directory record).",
    };
  }

  if (totalEntries === 0) {
    if (cdSize !== 0) {
      return {
        sourceLabel,
        files,
        localUnsupported,
        warnings,
        error: "Corrupted ZIP archive (zero entry count with non-empty central directory).",
      };
    }
    warnings.push("ZIP archive contains no files.");
    return { sourceLabel, files, localUnsupported, warnings };
  }

  if (totalEntries > MAX_IMPORT_ENTRIES * 4) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: `ZIP archive contains ${totalEntries} entries, exceeding the safety limit.`,
    };
  }

  interface CentralEntry {
    flags: number;
    method: number;
    expectedCrc: number;
    compressedSize: number;
    uncompressedSize: number;
    localHeaderOffset: number;
    rawName: string;
    displayPath: string;
    validUtf8Name: boolean;
    isSymlink: boolean;
    isDirectoryName: boolean;
  }

  // First pass: validate central directory headers and pre-count non-directory paths so
  // exact duplicate entries fail closed (neither copy is imported).
  const centralEntries: CentralEntry[] = [];
  const pathCounts = new Map<string, number>();
  let cursor = cdOffset;
  const cdEnd = cdOffset + cdSize;

  for (let i = 0; i < totalEntries; i += 1) {
    if (cursor + 46 > cdEnd || view.getUint32(cursor, true) !== CENTRAL_DIR_SIGNATURE) {
      return {
        sourceLabel,
        files,
        localUnsupported,
        warnings,
        error: "Corrupted ZIP archive (invalid central directory entry header).",
      };
    }

    const flags = view.getUint16(cursor + 8, true);
    const method = view.getUint16(cursor + 10, true);
    const expectedCrc = view.getUint32(cursor + 16, true);
    const compressedSize = view.getUint32(cursor + 20, true);
    const uncompressedSize = view.getUint32(cursor + 24, true);
    const nameLen = view.getUint16(cursor + 28, true);
    const extraLen = view.getUint16(cursor + 30, true);
    const commentLen = view.getUint16(cursor + 32, true);
    const externalAttrs = view.getUint32(cursor + 38, true);
    const localHeaderOffset = view.getUint32(cursor + 42, true);

    const nextCursor = cursor + 46 + nameLen + extraLen + commentLen;
    if (nextCursor > cdEnd) {
      return {
        sourceLabel,
        files,
        localUnsupported,
        warnings,
        error: "Corrupted ZIP archive (central directory entry extends past directory bounds).",
      };
    }

    const nameBytes = bytes.subarray(cursor + 46, cursor + 46 + nameLen);
    cursor = nextCursor;

    let rawName: string;
    let validUtf8Name = true;
    try {
      rawName = STRICT_UTF8_DECODER.decode(nameBytes);
    } catch {
      rawName = LOSSY_UTF8_DECODER.decode(nameBytes);
      validUtf8Name = false;
    }

    const displayPath = rawName.length > 0 ? rawName : `<entry #${i + 1}>`;
    const isSymlink = ((externalAttrs >>> 16) & UNIX_FILE_TYPE_MASK) === UNIX_FILE_TYPE_SYMLINK;
    const isDirectoryName = rawName.endsWith("/");

    if (!isDirectoryName && validUtf8Name) {
      pathCounts.set(rawName, (pathCounts.get(rawName) ?? 0) + 1);
    }

    centralEntries.push({
      flags,
      method,
      expectedCrc,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
      rawName,
      displayPath,
      validUtf8Name,
      isSymlink,
      isDirectoryName,
    });
  }

  if (cursor !== cdEnd) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: "Corrupted ZIP archive (central directory entry count does not match central directory size).",
    };
  }

  const reportedDuplicatePaths = new Set<string>();
  let processedFileEntries = 0;
  let totalUncompressedBytes = 0;
  let stoppedForEntryCap = false;
  let stoppedForTotalCap = false;
  let skippedOverflowCount = 0;

  for (const entry of centralEntries) {
    const {
      flags,
      method,
      expectedCrc,
      compressedSize,
      uncompressedSize,
      localHeaderOffset,
      rawName,
      displayPath,
      validUtf8Name,
      isSymlink,
      isDirectoryName,
    } = entry;

    // Inspect every trailing-slash directory entry explicitly; never silently skip unsafe,
    // symlinked, or payload-bearing directory markers.
    if (isDirectoryName) {
      if (!validUtf8Name) {
        localUnsupported.push({ path: displayPath, reason: "Directory entry name is not valid UTF-8." });
        continue;
      }
      if (isSymlink) {
        localUnsupported.push({
          path: displayPath,
          reason: "Symbolic link entries are not allowed in spec imports.",
        });
        continue;
      }
      const dirErr = validateImportPath(rawName, true);
      if (dirErr) {
        localUnsupported.push({ path: displayPath, reason: dirErr });
        continue;
      }
      if (compressedSize > 0 || uncompressedSize > 0) {
        localUnsupported.push({
          path: displayPath,
          reason: "Directory ZIP entries with file payload data are not allowed.",
        });
        continue;
      }
      continue;
    }

    if (stoppedForTotalCap || stoppedForEntryCap) {
      skippedOverflowCount += 1;
      continue;
    }

    if (processedFileEntries >= MAX_IMPORT_ENTRIES) {
      stoppedForEntryCap = true;
      localUnsupported.push({
        path: displayPath,
        reason: `Exceeded the maximum of ${MAX_IMPORT_ENTRIES} import entries.`,
      });
      warnings.push(`Archive exceeded the ${MAX_IMPORT_ENTRIES}-entry safety limit; remaining entries were skipped.`);
      continue;
    }
    processedFileEntries += 1;

    if (!validUtf8Name) {
      localUnsupported.push({ path: displayPath, reason: "Entry filename is not valid UTF-8." });
      continue;
    }

    if (isSymlink) {
      localUnsupported.push({
        path: displayPath,
        reason: "Symbolic link entries are not allowed in spec imports.",
      });
      continue;
    }

    const pathErr = validateImportPath(rawName, false);
    if (pathErr) {
      localUnsupported.push({ path: displayPath, reason: pathErr });
      continue;
    }

    if ((pathCounts.get(rawName) ?? 0) > 1) {
      if (!reportedDuplicatePaths.has(rawName)) {
        reportedDuplicatePaths.add(rawName);
        localUnsupported.push({
          path: rawName,
          reason: "Duplicate file path in ZIP archive (neither copy was imported).",
        });
      }
      continue;
    }

    if (compressedSize === 0xffffffff || uncompressedSize === 0xffffffff || localHeaderOffset === 0xffffffff) {
      localUnsupported.push({ path: rawName, reason: "ZIP64 entry fields are not supported." });
      continue;
    }

    if ((flags & ZIP_FLAG_ENCRYPTED) !== 0) {
      localUnsupported.push({ path: rawName, reason: "Encrypted ZIP entries are not supported." });
      continue;
    }

    if (method !== ZIP_METHOD_STORE && method !== ZIP_METHOD_DEFLATE) {
      localUnsupported.push({ path: rawName, reason: `Unsupported ZIP compression method (${method}).` });
      continue;
    }

    if (uncompressedSize > MAX_IMPORT_FILE_BYTES) {
      localUnsupported.push({
        path: rawName,
        reason: `File exceeds the ${Math.round(MAX_IMPORT_FILE_BYTES / 1024)} KiB per-file import limit.`,
      });
      continue;
    }

    if (method === ZIP_METHOD_STORE && compressedSize !== uncompressedSize) {
      localUnsupported.push({
        path: rawName,
        reason: "Corrupted STORE ZIP entry (compressed and uncompressed sizes differ).",
      });
      continue;
    }

    if (totalUncompressedBytes + uncompressedSize > MAX_IMPORT_TOTAL_BYTES) {
      stoppedForTotalCap = true;
      localUnsupported.push({
        path: rawName,
        reason: `Archive exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
      });
      warnings.push(
        `Archive exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining entries were skipped.`,
      );
      continue;
    }

    if (localHeaderOffset + 30 > bytes.byteLength || view.getUint32(localHeaderOffset, true) !== LOCAL_HEADER_SIGNATURE) {
      localUnsupported.push({ path: rawName, reason: "Corrupted ZIP entry (invalid local file header)." });
      continue;
    }

    const localNameLen = view.getUint16(localHeaderOffset + 26, true);
    const localExtraLen = view.getUint16(localHeaderOffset + 28, true);
    const dataStart = localHeaderOffset + 30 + localNameLen + localExtraLen;
    const dataEnd = dataStart + compressedSize;
    if (dataEnd > bytes.byteLength || dataEnd > cdOffset) {
      localUnsupported.push({ path: rawName, reason: "Corrupted ZIP entry (payload extends past archive bounds)." });
      continue;
    }

    const compressedBytes = bytes.subarray(dataStart, dataEnd);
    let uncompressedBytes: Uint8Array;

    if (method === ZIP_METHOD_STORE) {
      uncompressedBytes = compressedBytes;
      totalUncompressedBytes += uncompressedBytes.byteLength;
      if (totalUncompressedBytes > MAX_IMPORT_TOTAL_BYTES) {
        stoppedForTotalCap = true;
        localUnsupported.push({
          path: rawName,
          reason: `Archive exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
        });
        warnings.push(
          `Archive exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining entries were skipped.`,
        );
        continue;
      }
    } else {
      const remainingBudget = Math.max(0, MAX_IMPORT_TOTAL_BYTES - totalUncompressedBytes);
      const inflated = await inflateDeflateRaw(compressedBytes, MAX_IMPORT_FILE_BYTES, remainingBudget);
      // Always charge all streamed/decompressed bytes against the aggregate budget, even when rejected.
      totalUncompressedBytes += inflated.bytesRead;
      if (!inflated.ok) {
        if (inflated.kind === "total-limit" || totalUncompressedBytes > MAX_IMPORT_TOTAL_BYTES) {
          stoppedForTotalCap = true;
          localUnsupported.push({
            path: rawName,
            reason: `Archive exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
          });
          warnings.push(
            `Archive exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining entries were skipped.`,
          );
        } else {
          localUnsupported.push({ path: rawName, reason: inflated.reason });
        }
        continue;
      }
      if (totalUncompressedBytes > MAX_IMPORT_TOTAL_BYTES) {
        stoppedForTotalCap = true;
        localUnsupported.push({
          path: rawName,
          reason: `Archive exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
        });
        warnings.push(
          `Archive exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining entries were skipped.`,
        );
        continue;
      }
      if (inflated.bytes.byteLength !== uncompressedSize) {
        localUnsupported.push({
          path: rawName,
          reason: "Decompressed size does not match ZIP header (corrupted entry).",
        });
        continue;
      }
      uncompressedBytes = inflated.bytes;
    }

    const actualCrc = crc32(uncompressedBytes);
    if (actualCrc !== expectedCrc) {
      localUnsupported.push({
        path: rawName,
        reason: "CRC-32 checksum mismatch (corrupted ZIP entry).",
      });
      continue;
    }

    classifyPayload(rawName, uncompressedBytes, files, localUnsupported);
  }

  if (skippedOverflowCount > 0) {
    localUnsupported.push({
      path: `${sourceLabel} (+${skippedOverflowCount} more ${skippedOverflowCount === 1 ? "entry" : "entries"})`,
      reason: stoppedForTotalCap
        ? `Skipped after hitting the ${maxTotalMiB} MiB total uncompressed import limit.`
        : `Skipped after hitting the ${MAX_IMPORT_ENTRIES}-entry import limit.`,
    });
  }

  if (stoppedForTotalCap) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: `Archive exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
    };
  }

  return { sourceLabel, files, localUnsupported, warnings };
}

/**
 * Computes clean relative paths for a batch of browser-picked files.
 * Strips a shared wrapper folder from `webkitRelativePath` ONLY when every file shares the same
 * leading directory AND that wrapper is a container folder (e.g. `my-export/INDEX.md` +
 * `my-export/auth-flow/SPEC.md`), preserving single-spec folders like `auth-flow/SPEC.md`.
 */
function resolveBatchPaths(picked: readonly FileLike[]): string[] {
  const rawPaths = picked.map((f) => (f.webkitRelativePath && f.webkitRelativePath.length > 0 ? f.webkitRelativePath : f.name));
  const allRelative = picked.every((f) => Boolean(f.webkitRelativePath && f.webkitRelativePath.includes("/")));
  if (!allRelative || rawPaths.length === 0) {
    return rawPaths;
  }

  const firstSeg = rawPaths[0]?.split("/")[0] ?? "";
  if (firstSeg.length === 0) {
    return rawPaths;
  }
  const sharesRoot = rawPaths.every((p) => p.startsWith(`${firstSeg}/`));
  if (!sharesRoot) {
    return rawPaths;
  }

  const stripped = rawPaths.map((p) => p.slice(firstSeg.length + 1));
  const hasRootSpec = stripped.some((p) => p.toLowerCase() === "spec.md");
  const hasNestedOrIndex = stripped.some(
    (p) => p.includes("/") || p.toLowerCase() === "index.md" || p.toLowerCase() === "registry.md",
  );
  if (hasRootSpec || !hasNestedOrIndex) {
    return rawPaths;
  }
  return stripped;
}

async function readFileLikeBytes(file: FileLike): Promise<Uint8Array> {
  if (typeof file.arrayBuffer === "function") {
    return new Uint8Array(await file.arrayBuffer());
  }
  if (typeof FileReader !== "undefined" && file instanceof Blob) {
    return new Promise<Uint8Array>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        if (reader.result instanceof ArrayBuffer) {
          resolve(new Uint8Array(reader.result));
        } else {
          reject(new Error("Could not read file contents."));
        }
      };
      reader.onerror = () => reject(reader.error ?? new Error("Could not read file contents."));
      reader.readAsArrayBuffer(file);
    });
  }
  throw new Error("Could not read file contents in this environment.");
}

/**
 * Reads user-selected file(s) from `<input type="file" multiple />` (or a single `.zip` archive)
 * purely offline in-browser into `{ files, localUnsupported, warnings, error? }`.
 */
export async function readImportFiles(input: FileList | readonly FileLike[]): Promise<ReadImportResult> {
  const picked: FileLike[] = Array.from(input);
  if (picked.length === 0) {
    return {
      sourceLabel: "",
      files: [],
      localUnsupported: [],
      warnings: [],
      error: "No files selected.",
    };
  }

  const maxTotalMiB = Math.round(MAX_IMPORT_TOTAL_BYTES / (1024 * 1024));

  // Single `.zip` archive (not part of a relative folder upload): unpack offline.
  if (picked.length === 1) {
    const only = picked[0]!;
    const hasFolderPath = Boolean(only.webkitRelativePath && only.webkitRelativePath.includes("/"));
    if (!hasFolderPath && isZipFileName(only.name)) {
      if (only.size > MAX_IMPORT_TOTAL_BYTES) {
        return {
          sourceLabel: only.name,
          files: [],
          localUnsupported: [],
          warnings: [],
          error: `ZIP archive exceeds the ${maxTotalMiB} MiB maximum import size.`,
        };
      }
      try {
        const bytes = await readFileLikeBytes(only);
        if (bytes.byteLength > MAX_IMPORT_TOTAL_BYTES) {
          return {
            sourceLabel: only.name,
            files: [],
            localUnsupported: [],
            warnings: [],
            error: `ZIP archive exceeds the ${maxTotalMiB} MiB maximum import size.`,
          };
        }
        return await parseZipBytes(bytes, only.name);
      } catch (err) {
        return {
          sourceLabel: only.name,
          files: [],
          localUnsupported: [],
          warnings: [],
          error: `Could not read ${only.name}: ${err instanceof Error ? err.message : String(err)}`,
        };
      }
    }
  }

  const sourceLabel =
    picked.length === 1 ? picked[0]!.name : `${picked.length} selected files`;
  const resolvedPaths = resolveBatchPaths(picked);
  const pathCounts = new Map<string, number>();
  for (const relPath of resolvedPaths) {
    pathCounts.set(relPath, (pathCounts.get(relPath) ?? 0) + 1);
  }
  const reportedDuplicatePaths = new Set<string>();
  const files: SpecExportFile[] = [];
  const localUnsupported: SpecImportUnsupportedFile[] = [];
  const warnings: string[] = [];
  let totalBytes = 0;
  let stoppedForEntryCap = false;
  let stoppedForTotalCap = false;
  let skippedOverflowCount = 0;

  for (let i = 0; i < picked.length; i += 1) {
    const item = picked[i]!;
    const relPath = resolvedPaths[i] ?? item.name;

    if (stoppedForEntryCap || stoppedForTotalCap) {
      skippedOverflowCount += 1;
      continue;
    }

    if (i >= MAX_IMPORT_ENTRIES) {
      stoppedForEntryCap = true;
      localUnsupported.push({
        path: relPath,
        reason: `Exceeded the maximum of ${MAX_IMPORT_ENTRIES} import entries.`,
      });
      warnings.push(`Selection exceeded the ${MAX_IMPORT_ENTRIES}-entry safety limit; remaining files were skipped.`);
      continue;
    }

    const pathErr = validateImportPath(relPath, false);
    if (pathErr) {
      localUnsupported.push({ path: relPath || `<file #${i + 1}>`, reason: pathErr });
      continue;
    }

    if ((pathCounts.get(relPath) ?? 0) > 1) {
      if (!reportedDuplicatePaths.has(relPath)) {
        reportedDuplicatePaths.add(relPath);
        localUnsupported.push({
          path: relPath,
          reason: "Duplicate file path in selection (neither copy was imported).",
        });
      }
      continue;
    }

    if (item.size > MAX_IMPORT_FILE_BYTES) {
      localUnsupported.push({
        path: relPath,
        reason: `File exceeds the ${Math.round(MAX_IMPORT_FILE_BYTES / 1024)} KiB per-file import limit.`,
      });
      continue;
    }

    if (totalBytes + item.size > MAX_IMPORT_TOTAL_BYTES) {
      stoppedForTotalCap = true;
      localUnsupported.push({
        path: relPath,
        reason: `Selection exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
      });
      warnings.push(
        `Selection exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining files were skipped.`,
      );
      continue;
    }

    let bytes: Uint8Array;
    try {
      bytes = await readFileLikeBytes(item);
    } catch (err) {
      localUnsupported.push({
        path: relPath,
        reason: `Could not read file: ${err instanceof Error ? err.message : String(err)}`,
      });
      continue;
    }

    // Charge all read bytes against the aggregate budget even when the file is rejected.
    totalBytes += bytes.byteLength;
    if (totalBytes > MAX_IMPORT_TOTAL_BYTES) {
      stoppedForTotalCap = true;
      localUnsupported.push({
        path: relPath,
        reason: `Selection exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
      });
      warnings.push(
        `Selection exceeded the ${maxTotalMiB} MiB uncompressed safety cap; remaining files were skipped.`,
      );
      continue;
    }

    if (bytes.byteLength > MAX_IMPORT_FILE_BYTES) {
      localUnsupported.push({
        path: relPath,
        reason: `File exceeds the ${Math.round(MAX_IMPORT_FILE_BYTES / 1024)} KiB per-file import limit.`,
      });
      continue;
    }

    classifyPayload(relPath, bytes, files, localUnsupported);
  }

  if (skippedOverflowCount > 0) {
    localUnsupported.push({
      path: `${sourceLabel} (+${skippedOverflowCount} more ${skippedOverflowCount === 1 ? "file" : "files"})`,
      reason: stoppedForTotalCap
        ? `Skipped after hitting the ${maxTotalMiB} MiB total uncompressed import limit.`
        : `Skipped after hitting the ${MAX_IMPORT_ENTRIES}-entry import limit.`,
    });
  }

  if (stoppedForTotalCap) {
    return {
      sourceLabel,
      files,
      localUnsupported,
      warnings,
      error: `Selection exceeds the ${maxTotalMiB} MiB total uncompressed import limit.`,
    };
  }

  return { sourceLabel, files, localUnsupported, warnings };
}
