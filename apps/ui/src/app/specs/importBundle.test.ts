// @vitest-environment jsdom
import { deflateRawSync } from "node:zlib";
import { afterEach, describe, expect, it, vi } from "vitest";
import { buildZip, crc32 } from "./exportBundle";
import {
  MAX_IMPORT_ENTRIES,
  MAX_IMPORT_FILE_BYTES,
  MAX_IMPORT_TOTAL_BYTES,
  parseZipBytes,
  readImportFiles,
  validateImportPath,
  type FileLike,
} from "./importBundle";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

interface CustomZipEntry {
  path: string;
  rawBytes: Uint8Array;
  method?: 0 | 8 | 99;
  flags?: number;
  externalAttrs?: number;
  overrideCrc?: number;
  overrideUncompressedSize?: number;
  /** Emulates streaming ZIPs with bit-3 data descriptor (0 sizes/CRC in local header). */
  zeroLocalSizes?: boolean;
}

/** Builds a raw ZIP buffer with customizable headers for thorough DEFLATE / security / corruption testing. */
function buildCustomZip(entries: readonly CustomZipEntry[]): Uint8Array {
  const encoder = new TextEncoder();

  interface Prepared {
    nameBytes: Uint8Array;
    payload: Uint8Array;
    method: number;
    flags: number;
    crc: number;
    compressedSize: number;
    uncompressedSize: number;
    externalAttrs: number;
    localOffset: number;
    zeroLocalSizes: boolean;
  }

  const prepared: Prepared[] = [];
  let localSection = 0;
  let centralSection = 0;

  for (const entry of entries) {
    const nameBytes = encoder.encode(entry.path);
    const method = entry.method ?? 0;
    const payload =
      method === 8 ? new Uint8Array(deflateRawSync(entry.rawBytes)) : entry.rawBytes;
    const crc = entry.overrideCrc ?? crc32(entry.rawBytes);
    const uncompressedSize = entry.overrideUncompressedSize ?? entry.rawBytes.byteLength;
    const flags = (entry.flags ?? 0x0800) | (entry.zeroLocalSizes ? 0x0008 : 0);

    prepared.push({
      nameBytes,
      payload,
      method,
      flags,
      crc,
      compressedSize: payload.byteLength,
      uncompressedSize,
      externalAttrs: entry.externalAttrs ?? 0,
      localOffset: localSection,
      zeroLocalSizes: Boolean(entry.zeroLocalSizes),
    });

    localSection += 30 + nameBytes.byteLength + payload.byteLength;
    centralSection += 46 + nameBytes.byteLength;
  }

  const out = new Uint8Array(localSection + centralSection + 22);
  const view = new DataView(out.buffer);
  let cursor = 0;

  for (const item of prepared) {
    view.setUint32(cursor, 0x04034b50, true);
    view.setUint16(cursor + 4, 20, true);
    view.setUint16(cursor + 6, item.flags, true);
    view.setUint16(cursor + 8, item.method, true);
    view.setUint32(cursor + 14, item.zeroLocalSizes ? 0 : item.crc, true);
    view.setUint32(cursor + 18, item.zeroLocalSizes ? 0 : item.compressedSize, true);
    view.setUint32(cursor + 22, item.zeroLocalSizes ? 0 : item.uncompressedSize, true);
    view.setUint16(cursor + 26, item.nameBytes.byteLength, true);
    view.setUint16(cursor + 28, 0, true);
    cursor += 30;
    out.set(item.nameBytes, cursor);
    cursor += item.nameBytes.byteLength;
    out.set(item.payload, cursor);
    cursor += item.payload.byteLength;
  }

  const cdOffset = cursor;
  for (const item of prepared) {
    view.setUint32(cursor, 0x02014b50, true);
    view.setUint16(cursor + 4, (3 << 8) | 20, true);
    view.setUint16(cursor + 6, 20, true);
    view.setUint16(cursor + 8, item.flags, true);
    view.setUint16(cursor + 10, item.method, true);
    view.setUint32(cursor + 16, item.crc, true);
    view.setUint32(cursor + 20, item.compressedSize, true);
    view.setUint32(cursor + 24, item.uncompressedSize, true);
    view.setUint16(cursor + 28, item.nameBytes.byteLength, true);
    view.setUint32(cursor + 38, item.externalAttrs, true);
    view.setUint32(cursor + 42, item.localOffset, true);
    cursor += 46;
    out.set(item.nameBytes, cursor);
    cursor += item.nameBytes.byteLength;
  }

  view.setUint32(cursor, 0x06054b50, true);
  view.setUint16(cursor + 8, prepared.length, true);
  view.setUint16(cursor + 10, prepared.length, true);
  view.setUint32(cursor + 12, centralSection, true);
  view.setUint32(cursor + 16, cdOffset, true);

  return out;
}

function makeFileLike(
  name: string,
  content: string | Uint8Array,
  webkitRelativePath?: string,
): FileLike {
  const bytes = typeof content === "string" ? new TextEncoder().encode(content) : content;
  return {
    name,
    size: bytes.byteLength,
    ...(webkitRelativePath !== undefined ? { webkitRelativePath } : {}),
    async arrayBuffer() {
      const buf = new ArrayBuffer(bytes.byteLength);
      new Uint8Array(buf).set(bytes);
      return buf;
    },
  };
}

describe("importBundle: pure-TS offline ZIP & Markdown bundle reader", () => {
  it("round-trips STORE ZIP archives created by exportBundle.buildZip with UTF-8 paths and content", async () => {
    const entries = [
      { path: "INDEX.md", content: "# Project Specs\n\n- [Auth](./auth-flow/SPEC.md)\n" },
      { path: "auth-flow/SPEC.md", content: "# Auth Flow\n\nSupports OAuth2 — café ✓\n" },
      { path: "auth-flow/reports/audit.md", content: "# Audit\n\nAll checks passed.\n" },
    ];
    const zipBytes = buildZip(entries, Date.UTC(2026, 11, 18, 5, 0, 0));
    const zipFile = makeFileLike("acme-specs.zip", zipBytes);

    const result = await readImportFiles([zipFile]);
    expect(result.error).toBeUndefined();
    expect(result.sourceLabel).toBe("acme-specs.zip");
    expect(result.localUnsupported).toEqual([]);
    expect(result.warnings).toEqual([]);
    expect(result.files).toEqual(entries);
  });

  it("decompresses DEFLATE (method 8) ZIP archives including bit-3 data descriptors and verifies CRC-32", async () => {
    const enc = new TextEncoder();
    const specContent = "# Billing Spec\n\n" + "Metered billing rules.\n".repeat(40);
    const notesContent = "# Notes\n\nUnicode check: 日本語 & émojis ✓\n";
    const zipBytes = buildCustomZip([
      { path: "billing/", rawBytes: new Uint8Array(0), method: 0 },
      { path: "billing/SPEC.md", rawBytes: enc.encode(specContent), method: 8, zeroLocalSizes: true },
      { path: "billing/notes.md", rawBytes: enc.encode(notesContent), method: 8 },
    ]);

    const result = await readImportFiles([makeFileLike("deflated.zip", zipBytes)]);
    expect(result.error).toBeUndefined();
    expect(result.localUnsupported).toEqual([]);
    expect(result.files).toEqual([
      { path: "billing/SPEC.md", content: specContent },
      { path: "billing/notes.md", content: notesContent },
    ]);
  });

  it("reports a graceful error when DecompressionStream is unavailable on a DEFLATE entry", async () => {
    vi.stubGlobal("DecompressionStream", undefined);
    const enc = new TextEncoder();
    const zipBytes = buildCustomZip([
      { path: "stored.md", rawBytes: enc.encode("# Stored OK\n"), method: 0 },
      { path: "deflated.md", rawBytes: enc.encode("# Needs Inflate\n"), method: 8 },
    ]);

    const result = await parseZipBytes(zipBytes, "mixed.zip");
    expect(result.error).toBeUndefined();
    expect(result.files).toEqual([{ path: "stored.md", content: "# Stored OK\n" }]);
    expect(result.localUnsupported).toHaveLength(1);
    expect(result.localUnsupported[0]?.path).toBe("deflated.md");
    expect(result.localUnsupported[0]?.reason).toMatch(/DecompressionStream/i);
  });

  it("supports single and multiple Markdown uploads as well as binary .png and UTF-8 .html attachments with zero silent omissions", async () => {
    const pngBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff]);
    const invalidUtf8Md = new Uint8Array([0x23, 0x20, 0xff, 0xfe, 0x80]);

    const result = await readImportFiles([
      makeFileLike("auth-flow.md", "# Auth Flow\n"),
      makeFileLike("preview.html", "<!doctype html><h1>Legacy HTML</h1>"),
      makeFileLike("diagram.png", pngBytes),
      makeFileLike("broken.md", invalidUtf8Md),
    ]);

    expect(result.error).toBeUndefined();
    expect(result.files).toEqual([
      { path: "auth-flow.md", content: "# Auth Flow\n" },
      { path: "preview.html", content: "<!doctype html><h1>Legacy HTML</h1>" },
      // Binary non-.md preserved with empty content so the host reports it in unsupportedFiles.
      { path: "diagram.png", content: "" },
    ]);
    // Invalid UTF-8 Markdown flagged locally — never silently dropped.
    expect(result.localUnsupported).toEqual([
      { path: "broken.md", reason: "Invalid UTF-8 encoding in Markdown file." },
    ]);
  });

  it("strips shared container folder prefix on folder upload while preserving single-spec folder slugs", async () => {
    const exportFolderResult = await readImportFiles([
      makeFileLike("INDEX.md", "# Index\n", "acme-specs/INDEX.md"),
      makeFileLike("SPEC.md", "# Auth\n", "acme-specs/auth-flow/SPEC.md"),
    ]);
    expect(exportFolderResult.files.map((f) => f.path)).toEqual(["INDEX.md", "auth-flow/SPEC.md"]);

    const singleSpecFolderResult = await readImportFiles([
      makeFileLike("SPEC.md", "# Auth\n", "auth-flow/SPEC.md"),
      makeFileLike("research.md", "# Research\n", "auth-flow/research.md"),
    ]);
    expect(singleSpecFolderResult.files.map((f) => f.path)).toEqual(["auth-flow/SPEC.md", "auth-flow/research.md"]);
  });

  it("rejects path traversal, symlinks, encrypted entries, and corrupted CRC-32 while preserving valid sibling files", async () => {
    const enc = new TextEncoder();
    const zipBytes = buildCustomZip([
      { path: "good/SPEC.md", rawBytes: enc.encode("# Good Spec\n") },
      { path: "../escape.md", rawBytes: enc.encode("# Escape\n") },
      { path: "/absolute.md", rawBytes: enc.encode("# Abs\n") },
      { path: "win\\path.md", rawBytes: enc.encode("# Win\n") },
      { path: "C:drive.md", rawBytes: enc.encode("# Drive\n") },
      { path: "bad\x07ctrl.md", rawBytes: enc.encode("# Ctrl\n") },
      {
        path: "good/link.md",
        rawBytes: enc.encode("/etc/passwd"),
        externalAttrs: (0o120777 << 16) >>> 0,
      },
      {
        path: "secret.md",
        rawBytes: enc.encode("# Encrypted\n"),
        flags: 0x0801,
      },
      {
        path: "corrupt.md",
        rawBytes: enc.encode("# Tampered payload\n"),
        overrideCrc: 0xdeadbeef,
      },
      {
        path: "good/diagram.png",
        rawBytes: new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x00, 0xff]),
      },
      {
        path: "good/index.html",
        rawBytes: enc.encode("<html><body>Spec</body></html>"),
      },
    ]);

    const result = await parseZipBytes(zipBytes, "mixed-security.zip");
    expect(result.error).toBeUndefined();
    expect(result.files).toEqual([
      { path: "good/SPEC.md", content: "# Good Spec\n" },
      { path: "good/diagram.png", content: "" },
      { path: "good/index.html", content: "<html><body>Spec</body></html>" },
    ]);

    const flaggedPaths = result.localUnsupported.map((u) => u.path);
    expect(flaggedPaths).toEqual([
      "../escape.md",
      "/absolute.md",
      "win\\path.md",
      "C:drive.md",
      "bad\x07ctrl.md",
      "good/link.md",
      "secret.md",
      "corrupt.md",
    ]);
    expect(result.localUnsupported.find((u) => u.path === "good/link.md")?.reason).toMatch(/symbolic link/i);
    expect(result.localUnsupported.find((u) => u.path === "secret.md")?.reason).toMatch(/encrypted/i);
    expect(result.localUnsupported.find((u) => u.path === "corrupt.md")?.reason).toMatch(/CRC-32/i);

    expect(validateImportPath("auth-flow/SPEC.md")).toBeNull();
    expect(validateImportPath("a/../b.md")).not.toBeNull();
    for (const reserved of ["CON.md", "good/nul.md", "PRN/SPEC.md", "aux", "COM1.txt", "good/lpt9.md"]) {
      expect(validateImportPath(reserved)).toMatch(/reserved Windows device name/i);
    }
  });

  it("enforces per-file (512 KiB), zip-bomb total (16 MiB), and max entries (400) safety caps", async () => {
    // 1. Per-file cap (both declared >512 KiB and a lying-header DEFLATE bomb inflating past 512 KiB).
    const oversizedBytes = new Uint8Array(MAX_IMPORT_FILE_BYTES + 1).fill(0x61); // 'a'
    const bombZip = buildCustomZip([
      { path: "small/SPEC.md", rawBytes: new TextEncoder().encode("# Small OK\n") },
      { path: "too-big.md", rawBytes: oversizedBytes, method: 8 },
      {
        path: "lying-bomb.md",
        rawBytes: oversizedBytes,
        method: 8,
        // Lies in header claiming only 100 bytes uncompressed!
        overrideUncompressedSize: 100,
      },
    ]);
    const bombRes = await parseZipBytes(bombZip, "bomb.zip");
    expect(bombRes.files).toEqual([{ path: "small/SPEC.md", content: "# Small OK\n" }]);
    expect(bombRes.localUnsupported.map((u) => u.path)).toEqual(["too-big.md", "lying-bomb.md"]);
    expect(bombRes.localUnsupported[0]?.reason).toMatch(/512 KiB/);
    expect(bombRes.localUnsupported[1]?.reason).toMatch(/512 KiB/);

    // 2. Total uncompressed 16 MiB cap across 33 deflated 512 KiB entries (33 * 512 KiB = 16.5 MiB).
    const maxChunk = new Uint8Array(MAX_IMPORT_FILE_BYTES).fill(0x62); // compresses tiny with DEFLATE!
    const totalEntries = Math.floor(MAX_IMPORT_TOTAL_BYTES / MAX_IMPORT_FILE_BYTES) + 2; // 34 entries
    const zip34 = buildCustomZip(
      Array.from({ length: totalEntries }, (_, i) => ({
        path: `chunk-${i}.md`,
        rawBytes: maxChunk,
        method: 8 as const,
      })),
    );
    const totalRes = await parseZipBytes(zip34, "total-bomb.zip");
    expect(totalRes.files).toHaveLength(32); // Exactly 32 * 512 KiB = 16 MiB allowed
    expect(totalRes.warnings.some((w) => w.includes("16 MiB"))).toBe(true);
    expect(totalRes.localUnsupported.some((u) => u.path === "chunk-32.md" && u.reason.includes("16 MiB"))).toBe(true);
    expect(totalRes.localUnsupported.some((u) => u.path.includes("+1 more entry"))).toBe(true);

    // 3. Max entries cap (> 400 entries).
    const entries402 = Array.from({ length: MAX_IMPORT_ENTRIES + 2 }, (_, i) => ({
      path: `spec-${i}/SPEC.md`,
      content: `# Spec ${i}\n`,
    }));
    const zip402 = buildZip(entries402);
    const capRes = await parseZipBytes(zip402, "many.zip");
    expect(capRes.files).toHaveLength(MAX_IMPORT_ENTRIES);
    expect(capRes.warnings.some((w) => w.includes("400"))).toBe(true);
    expect(capRes.localUnsupported.some((u) => u.path === `spec-${MAX_IMPORT_ENTRIES}/SPEC.md`)).toBe(true);
    expect(capRes.localUnsupported.some((u) => u.path.includes("+1 more entry"))).toBe(true);
  });

  it("returns a clean error without throwing on invalid or truncated ZIP payloads", async () => {
    const res = await readImportFiles([makeFileLike("corrupt.zip", "this is definitely not a zip file")]);
    expect(res.error).toMatch(/not a valid zip/i);
    expect(res.files).toEqual([]);
  });

  it("refuses .zip files larger than 16 MiB BEFORE calling file.arrayBuffer()", async () => {
    const arrayBufferSpy = vi.fn(async () => new ArrayBuffer(0));
    const hugeZip: FileLike = {
      name: "huge-export.zip",
      size: MAX_IMPORT_TOTAL_BYTES + 1,
      arrayBuffer: arrayBufferSpy,
    };

    const res = await readImportFiles([hugeZip]);
    expect(res.error).toMatch(/16 MiB/i);
    expect(res.files).toEqual([]);
    expect(arrayBufferSpy).not.toHaveBeenCalled();

    const rawRes = await parseZipBytes(new Uint8Array(MAX_IMPORT_TOTAL_BYTES + 1), "oversized-raw.zip");
    expect(rawRes.error).toMatch(/16 MiB/i);
    expect(rawRes.files).toEqual([]);
  });

  it("charges rejected streamed/decompressed bytes against the 16 MiB aggregate cap", async () => {
    // 1. Many lying-header DEFLATE entries inflating >512 KiB each (all rejected for per-file cap)
    //    must still count toward the 16 MiB total budget and abort once 16 MiB is exceeded.
    const oversizedPayload = new Uint8Array(MAX_IMPORT_FILE_BYTES + 64).fill(0x61);
    const lyingEntries = Array.from({ length: 35 }, (_, i) => ({
      path: `lying-oversized-${i}.md`,
      rawBytes: oversizedPayload,
      method: 8 as const,
      // Lies in header so each entry actually streams >512 KiB before failing per-file cap.
      overrideUncompressedSize: 100,
    }));
    const lyingZip = buildCustomZip(lyingEntries);

    const lyingRes = await parseZipBytes(lyingZip, "rejected-stream-bomb.zip");
    expect(lyingRes.error).toMatch(/16 MiB/i);
    expect(lyingRes.files).toEqual([]);
    expect(lyingRes.warnings.some((w) => w.includes("16 MiB"))).toBe(true);
    expect(lyingRes.localUnsupported.some((u) => u.reason.includes("16 MiB"))).toBe(true);
    expect(lyingRes.localUnsupported.some((u) => /\+\d+ more entr/.test(u.path))).toBe(true);

    // 2. Many CRC-corrupt 512 KiB DEFLATE entries must also charge their decompressed bytes
    //    against the 16 MiB aggregate budget rather than bypassing it.
    const maxChunk = new Uint8Array(MAX_IMPORT_FILE_BYTES).fill(0x63);
    const corruptZip = buildCustomZip(
      Array.from({ length: 34 }, (_, i) => ({
        path: `corrupt-${i}.md`,
        rawBytes: maxChunk,
        method: 8 as const,
        overrideCrc: 0xdeadbeef,
      })),
    );
    const corruptRes = await parseZipBytes(corruptZip, "corrupt-budget.zip");
    expect(corruptRes.error).toMatch(/16 MiB/i);
    expect(corruptRes.files).toEqual([]);
    expect(corruptRes.localUnsupported.some((u) => u.path === "corrupt-32.md" && u.reason.includes("16 MiB"))).toBe(
      true,
    );

    // 3. Direct multi-file uploads with lying `.size` returning >512 KiB per file must also charge
    //    all read bytes toward the 16 MiB aggregate budget and stop reading remaining files.
    const readSpies: Array<ReturnType<typeof vi.fn>> = [];
    const lyingDirectFiles: FileLike[] = Array.from({ length: 35 }, (_, i) => {
      const spy = vi.fn(async () => new ArrayBuffer(MAX_IMPORT_FILE_BYTES + 64));
      readSpies.push(spy);
      return {
        name: `direct-oversized-${i}.md`,
        size: 100,
        arrayBuffer: spy,
      };
    });
    const directRes = await readImportFiles(lyingDirectFiles);
    expect(directRes.error).toMatch(/16 MiB/i);
    expect(directRes.files).toEqual([]);
    expect(directRes.warnings.some((w) => w.includes("16 MiB"))).toBe(true);
    expect(readSpies[34]).not.toHaveBeenCalled();
  });

  it("reports unsafe, reserved, symlinked, and payload-bearing ZIP directory entries in localUnsupported", async () => {
    const enc = new TextEncoder();
    const zipBytes = buildCustomZip([
      { path: "valid/", rawBytes: new Uint8Array(0), method: 0 },
      { path: "valid/SPEC.md", rawBytes: enc.encode("# Valid Spec\n"), method: 0 },
      { path: "../bad/", rawBytes: new Uint8Array(0), method: 0 },
      { path: "CON/", rawBytes: new Uint8Array(0), method: 0 },
      { path: "good/dir/", rawBytes: enc.encode("sneaky directory payload"), method: 0 },
      {
        path: "good/symdir/",
        rawBytes: new Uint8Array(0),
        method: 0,
        externalAttrs: (0o120777 << 16) >>> 0,
      },
    ]);

    const res = await parseZipBytes(zipBytes, "bad-dirs.zip");
    expect(res.error).toBeUndefined();
    expect(res.files).toEqual([{ path: "valid/SPEC.md", content: "# Valid Spec\n" }]);
    expect(res.localUnsupported.map((u) => u.path)).toEqual(["../bad/", "CON/", "good/dir/", "good/symdir/"]);
    expect(res.localUnsupported.find((u) => u.path === "../bad/")?.reason).toMatch(/traversal/i);
    expect(res.localUnsupported.find((u) => u.path === "CON/")?.reason).toMatch(/reserved Windows device name/i);
    expect(res.localUnsupported.find((u) => u.path === "good/dir/")?.reason).toMatch(/payload/i);
    expect(res.localUnsupported.find((u) => u.path === "good/symdir/")?.reason).toMatch(/symbolic link/i);
  });

  it("fails closed on exact duplicate ZIP and direct-file paths so neither copy is imported", async () => {
    const enc = new TextEncoder();
    const dupZip = buildCustomZip([
      { path: "abc/SPEC.md", rawBytes: enc.encode("# First copy\n"), method: 0 },
      { path: "good/SPEC.md", rawBytes: enc.encode("# Good sibling\n"), method: 0 },
      { path: "abc/SPEC.md", rawBytes: enc.encode("# Second copy\n"), method: 0 },
    ]);

    const zipRes = await parseZipBytes(dupZip, "duplicate.zip");
    expect(zipRes.error).toBeUndefined();
    expect(zipRes.files).toEqual([{ path: "good/SPEC.md", content: "# Good sibling\n" }]);
    expect(zipRes.localUnsupported).toHaveLength(1);
    expect(zipRes.localUnsupported[0]?.path).toBe("abc/SPEC.md");
    expect(zipRes.localUnsupported[0]?.reason).toMatch(/duplicate/i);

    // Tampered EOCD counts: setting diskEntries & totalEntries to 1 (or 0) without shrinking cdSize
    // must be rejected as corrupt instead of silently dropping the second duplicate record.
    const twoDups = buildCustomZip([
      { path: "auth/SPEC.md", rawBytes: enc.encode("# One\n"), method: 0 },
      { path: "auth/SPEC.md", rawBytes: enc.encode("# Two\n"), method: 0 },
    ]);
    const tamperedOne = new Uint8Array(twoDups);
    const eocdPos = tamperedOne.length - 22;
    const oneView = new DataView(tamperedOne.buffer, tamperedOne.byteOffset, tamperedOne.byteLength);
    oneView.setUint16(eocdPos + 8, 1, true);
    oneView.setUint16(eocdPos + 10, 1, true);
    const tamperedOneRes = await parseZipBytes(tamperedOne, "tampered-count-one.zip");
    expect(tamperedOneRes.error).toMatch(/does not match central directory size/i);
    expect(tamperedOneRes.files).toEqual([]);

    const tamperedZero = new Uint8Array(twoDups);
    const zeroView = new DataView(tamperedZero.buffer, tamperedZero.byteOffset, tamperedZero.byteLength);
    zeroView.setUint16(eocdPos + 8, 0, true);
    zeroView.setUint16(eocdPos + 10, 0, true);
    const tamperedZeroRes = await parseZipBytes(tamperedZero, "tampered-count-zero.zip");
    expect(tamperedZeroRes.error).toMatch(/zero entry count with non-empty central directory/i);
    expect(tamperedZeroRes.files).toEqual([]);

    // Gap between central directory end and EOCD must also be refused.
    const gapped = new Uint8Array(twoDups.length + 4);
    gapped.set(twoDups.subarray(0, eocdPos), 0);
    gapped.set(twoDups.subarray(eocdPos), eocdPos + 4);
    const gappedRes = await parseZipBytes(gapped, "gapped-cd.zip");
    expect(gappedRes.error).toMatch(/does not end at end-of-central-directory/i);
    expect(gappedRes.files).toEqual([]);

    const directRes = await readImportFiles([
      makeFileLike("abc.md", "# First\n"),
      makeFileLike("good.md", "# Good\n"),
      makeFileLike("abc.md", "# Second\n"),
    ]);
    expect(directRes.error).toBeUndefined();
    expect(directRes.files).toEqual([{ path: "good.md", content: "# Good\n" }]);
    expect(directRes.localUnsupported).toHaveLength(1);
    expect(directRes.localUnsupported[0]?.path).toBe("abc.md");
    expect(directRes.localUnsupported[0]?.reason).toMatch(/duplicate/i);
  });
});
