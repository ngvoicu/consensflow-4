// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SpecExportBundle } from "../../bindings/SpecExportBundle";
import {
  buildCombinedExportPayload,
  buildExportPayload,
  buildZip,
  crc32,
  defaultSaveExport,
  saveCombinedExportBundles,
  saveExportBundle,
  setExportSaverForTests,
} from "./exportBundle";

afterEach(() => {
  setExportSaverForTests(null);
  vi.useRealTimers();
  vi.restoreAllMocks();
  delete (window as unknown as Record<string, unknown>).showSaveFilePicker;
});

/** Minimal independent ZIP parser used strictly by tests to validate STORE ZIP structure & CRC-32. */
function parseStoreZip(bytes: Uint8Array): Array<{ path: string; text: string; crc: number; method: number; flags: number }> {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const decoder = new TextDecoder();

  // Locate EOCD at end of buffer (no zip comment)
  const eocdOffset = bytes.length - 22;
  expect(view.getUint32(eocdOffset, true)).toBe(0x06054b50);
  const totalEntries = view.getUint16(eocdOffset + 10, true);
  const cdSize = view.getUint32(eocdOffset + 12, true);
  const cdOffset = view.getUint32(eocdOffset + 16, true);
  expect(cdOffset + cdSize).toBe(eocdOffset);

  const out: Array<{ path: string; text: string; crc: number; method: number; flags: number }> = [];
  let cursor = cdOffset;
  for (let i = 0; i < totalEntries; i += 1) {
    expect(view.getUint32(cursor, true)).toBe(0x02014b50);
    const flags = view.getUint16(cursor + 8, true);
    const method = view.getUint16(cursor + 10, true);
    const crc = view.getUint32(cursor + 16, true);
    const compSize = view.getUint32(cursor + 20, true);
    const uncompSize = view.getUint32(cursor + 24, true);
    const nameLen = view.getUint16(cursor + 28, true);
    const extraLen = view.getUint16(cursor + 30, true);
    const commentLen = view.getUint16(cursor + 32, true);
    const localOffset = view.getUint32(cursor + 42, true);
    const cdName = decoder.decode(bytes.subarray(cursor + 46, cursor + 46 + nameLen));

    // Cross-check matching local file header
    expect(view.getUint32(localOffset, true)).toBe(0x04034b50);
    expect(view.getUint16(localOffset + 6, true)).toBe(flags);
    expect(view.getUint16(localOffset + 8, true)).toBe(method);
    expect(view.getUint32(localOffset + 14, true)).toBe(crc);
    expect(view.getUint32(localOffset + 18, true)).toBe(compSize);
    expect(view.getUint32(localOffset + 22, true)).toBe(uncompSize);
    const localNameLen = view.getUint16(localOffset + 26, true);
    const localExtraLen = view.getUint16(localOffset + 28, true);
    const localName = decoder.decode(bytes.subarray(localOffset + 30, localOffset + 30 + localNameLen));
    expect(localName).toBe(cdName);

    const dataStart = localOffset + 30 + localNameLen + localExtraLen;
    const data = bytes.subarray(dataStart, dataStart + uncompSize);
    expect(crc32(data)).toBe(crc);

    out.push({
      path: cdName,
      text: decoder.decode(data),
      crc,
      method,
      flags,
    });
    cursor += 46 + nameLen + extraLen + commentLen;
  }
  expect(cursor).toBe(eocdOffset);
  return out;
}

describe("exportBundle: deterministic CRC-32, STORE ZIP, and Markdown exports", () => {
  it("computes standard IEEE 802.3 CRC-32 check vectors", () => {
    expect(crc32(new Uint8Array(0))).toBe(0x00000000);
    expect(crc32(new TextEncoder().encode("123456789"))).toBe(0xcbf43926);
  });

  it("builds a deterministic STORE ZIP archive preserving relative paths, UTF-8, and CRC-32", () => {
    const entries = [
      { path: "INDEX.md", content: "# Project Specs\n\n- [Auth](./auth-flow/SPEC.md)\n" },
      { path: "auth-flow/SPEC.md", content: "# Auth Flow\n\nSupports OAuth2 — café ✓\n" },
      { path: "auth-flow/reports/audit.md", content: "# Audit Report\n\nPass.\n" },
    ];
    const ts = Date.UTC(2026, 11, 17, 12, 30, 0);
    const first = buildZip(entries, ts);
    const second = buildZip(entries, ts);

    expect(first).toEqual(second);
    const parsed = parseStoreZip(first);
    expect(parsed.map((e) => e.path)).toEqual(["INDEX.md", "auth-flow/SPEC.md", "auth-flow/reports/audit.md"]);
    expect(parsed[1]?.text).toContain("café ✓");
    expect(parsed.every((e) => e.method === 0 && (e.flags & 0x0800) !== 0)).toBe(true);
  });

  it("builds direct UTF-8 <slug>.md for single-spec 1-file bundles and <projectSlug>-specs.zip for multi-file bundles", () => {
    const singleBundle: SpecExportBundle = {
      projectSlug: "alpha",
      exportedAtMs: Date.UTC(2026, 11, 17, 10, 0, 0),
      specCount: 1,
      files: [{ path: "auth-flow/SPEC.md", content: "# Auth Flow\n\nHello.\n" }],
    };
    const mdPayload = buildExportPayload(singleBundle, "auth-flow");
    expect(mdPayload.kind).toBe("markdown");
    expect(mdPayload.filename).toBe("auth-flow.md");
    expect(mdPayload.mimeType).toBe("text/markdown;charset=utf-8");
    expect(new TextDecoder().decode(mdPayload.bytes)).toBe("# Auth Flow\n\nHello.\n");

    const multiBundle: SpecExportBundle = {
      projectSlug: "alpha",
      exportedAtMs: Date.UTC(2026, 11, 17, 10, 0, 0),
      specCount: 2,
      files: [
        { path: "INDEX.md", content: "# Index\n" },
        { path: "auth-flow/SPEC.md", content: "# Auth\n" },
        { path: "billing/SPEC.md", content: "# Billing\n" },
      ],
    };
    const zipPayload = buildExportPayload(multiBundle);
    expect(zipPayload.kind).toBe("zip");
    expect(zipPayload.filename).toBe("alpha-specs.zip");
    expect(zipPayload.mimeType).toBe("application/zip");
    const parsed = parseStoreZip(zipPayload.bytes);
    expect(parsed.map((e) => e.path)).toEqual(["INDEX.md", "auth-flow/SPEC.md", "billing/SPEC.md"]);
  });

  it("handles showSaveFilePicker confirmed write, AbortError cancel, and write failure cleanly", async () => {
    const payload = buildExportPayload(
      {
        projectSlug: "alpha",
        exportedAtMs: 1_700_000_000_000,
        specCount: 1,
        files: [{ path: "auth/SPEC.md", content: "# Auth\n" }],
      },
      "auth",
    );

    // 1. Success via showSaveFilePicker -> confirmed: true
    const written: ArrayBuffer[] = [];
    const closeSpy = vi.fn(async () => undefined);
    (window as unknown as Record<string, unknown>).showSaveFilePicker = vi.fn(async () => ({
      name: "picked-auth.md",
      createWritable: async () => ({
        write: async (data: ArrayBuffer) => {
          written.push(data);
        },
        close: closeSpy,
      }),
    }));
    const ok = await defaultSaveExport(payload, { requireConfirmed: true });
    expect(ok).toEqual({ ok: true, filename: "picked-auth.md", confirmed: true });
    expect(written).toHaveLength(1);
    expect(closeSpy).toHaveBeenCalledOnce();

    // 2. User cancels file picker -> cancelled: true (must NOT fall back to anchor download)
    const abortErr = new DOMException("User cancelled", "AbortError");
    (window as unknown as Record<string, unknown>).showSaveFilePicker = vi.fn(async () => {
      throw abortErr;
    });
    const cancelled = await defaultSaveExport(payload, { requireConfirmed: true });
    expect(cancelled).toEqual({ ok: false, cancelled: true });

    // 3. Write failure -> aborts writable and returns error
    const abortSpy = vi.fn(async () => undefined);
    (window as unknown as Record<string, unknown>).showSaveFilePicker = vi.fn(async () => ({
      name: "auth.md",
      createWritable: async () => ({
        write: async () => {
          throw new Error("Disk full");
        },
        close: async () => undefined,
        abort: abortSpy,
      }),
    }));
    const failed = await defaultSaveExport(payload, { requireConfirmed: true });
    expect(failed).toEqual({ ok: false, error: "Disk full" });
    expect(abortSpy).toHaveBeenCalledOnce();
  });

  it("returns confirmed: false and revokes blob URL once on fallback download, and refuses fallback when requireConfirmed is true", async () => {
    vi.useFakeTimers();
    const createUrlSpy = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:mock-spec-export");
    const revokeUrlSpy = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => undefined);
    const clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => undefined);

    const bundle: SpecExportBundle = {
      projectSlug: "demo",
      exportedAtMs: 1_700_000_000_000,
      specCount: 1,
      files: [{ path: "demo/SPEC.md", content: "# Demo\n" }],
    };

    // Non-destructive fallback: returns confirmed: false and revokes blob URL after timer
    const res = await saveExportBundle(bundle, { singleSlug: "demo" });
    expect(res).toEqual({ ok: true, filename: "demo.md", confirmed: false });
    expect(createUrlSpy).toHaveBeenCalledTimes(1);
    expect(clickSpy).toHaveBeenCalledTimes(1);
    expect(revokeUrlSpy).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1000);
    expect(revokeUrlSpy).toHaveBeenCalledTimes(1);
    expect(revokeUrlSpy).toHaveBeenCalledWith("blob:mock-spec-export");

    // Destructive requireConfirmed: refuses fallback completely with zero anchor clicks
    const refused = await saveExportBundle(bundle, { singleSlug: "demo", requireConfirmed: true });
    expect(refused.ok).toBe(false);
    if (!refused.ok) {
      expect(refused.unconfirmed).toBe(true);
      expect(refused.error).toContain("cf4 spec export --out");
    }
    expect(clickSpy).toHaveBeenCalledTimes(1);

    // Empty bundle rejected
    const emptyRes = await saveExportBundle({
      projectSlug: "demo",
      exportedAtMs: 1_700_000_000_000,
      specCount: 0,
      files: [],
    });
    expect(emptyRes.ok).toBe(false);
  });

  it("refuses unconfirmed custom savers when requireConfirmed is true and catches thrown errors cleanly", async () => {
    const bundle: SpecExportBundle = {
      projectSlug: "demo",
      exportedAtMs: 1_700_000_000_000,
      specCount: 1,
      files: [{ path: "s/SPEC.md", content: "# S\n" }],
    };

    const unconfirmedCustom = await saveExportBundle(bundle, {
      requireConfirmed: true,
      saveExport: async (payload) => ({ ok: true, filename: payload.filename, confirmed: false }),
    });
    expect(unconfirmedCustom.ok).toBe(false);
    if (!unconfirmedCustom.ok) {
      expect(unconfirmedCustom.unconfirmed).toBe(true);
    }

    const failed = await saveExportBundle(bundle, {
      saveExport: async () => {
        throw new Error("Permission denied");
      },
    });
    expect(failed).toEqual({ ok: false, error: "Permission denied" });
  });

  it("builds and saves a single combined STORE ZIP nesting each thread under <slug>/ and skipping empty bundles", async () => {
    const b1: SpecExportBundle = {
      projectSlug: "pantry",
      exportedAtMs: Date.UTC(2026, 11, 17, 10, 0, 0),
      specCount: 1,
      files: [
        { path: "INDEX.md", content: "# Pantry\n" },
        { path: "auth/SPEC.md", content: "# Auth\n" },
      ],
    };
    const bEmpty: SpecExportBundle = {
      projectSlug: "pantry-docs",
      exportedAtMs: Date.UTC(2026, 11, 17, 11, 0, 0),
      specCount: 0,
      files: [],
    };
    const b2: SpecExportBundle = {
      projectSlug: "pantry-billing",
      exportedAtMs: Date.UTC(2026, 11, 17, 12, 0, 0),
      specCount: 1,
      files: [{ path: "billing/SPEC.md", content: "# Billing\n" }],
    };

    const payload = buildCombinedExportPayload([b1, bEmpty, b2], "pantry");
    expect(payload.kind).toBe("zip");
    expect(payload.filename).toBe("pantry-specs.zip");
    expect(payload.mimeType).toBe("application/zip");
    const parsed = parseStoreZip(payload.bytes);
    expect(parsed.map((e) => e.path)).toEqual([
      "pantry/INDEX.md",
      "pantry/auth/SPEC.md",
      "pantry-billing/billing/SPEC.md",
    ]);
    expect(parsed[2]?.text).toBe("# Billing\n");

    // Even a single 1-file bundle in combined mode emits a ZIP under <slug>/.
    const singleCombined = buildCombinedExportPayload([b2], "pantry");
    expect(singleCombined.kind).toBe("zip");
    expect(parseStoreZip(singleCombined.bytes).map((e) => e.path)).toEqual(["pantry-billing/billing/SPEC.md"]);

    // saveCombinedExportBundles writes once and enforces requireConfirmed.
    const captured: string[] = [];
    const saved = await saveCombinedExportBundles([b1, bEmpty, b2], "pantry", {
      requireConfirmed: true,
      saveExport: async (p, opts) => {
        expect(opts?.requireConfirmed).toBe(true);
        captured.push(p.filename);
        return { ok: true, filename: p.filename, confirmed: true };
      },
    });
    expect(saved).toEqual({ ok: true, filename: "pantry-specs.zip", confirmed: true });
    expect(captured).toEqual(["pantry-specs.zip"]);

    const emptyCombined = await saveCombinedExportBundles([bEmpty], "pantry", { requireConfirmed: true });
    expect(emptyCombined.ok).toBe(false);
  });
});
