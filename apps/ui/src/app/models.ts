// The models each harness lists, as the host reads them from it when a dialog opens: every
// installed harness at once, side by side, and again on Refresh. Nothing is kept between
// openings: what a harness offered an hour ago is not what it offers now (ConsensFlow 3's rule).

import { useCallback, useEffect, useRef, useState } from "react";
import type { HarnessView } from "../bindings/HarnessView";
import type { ModelChoice } from "../bindings/ModelChoice";
import type { ModelListing } from "../bindings/ModelListing";
import { ask } from "../host/board";
import type { Bridge } from "../host/bridge";
import { harnessName } from "./words";

/** One harness's models: being read, or read (a listing, which may say why it lists none). */
export type ModelRead = { state: "reading" } | { state: "read"; listing: ModelListing; read: string | null };

/** What a picker shows beside a contributor model (`cf_proto::models::CONTRIBUTOR_WARNING`). */
export const CONTRIBUTOR_WARNING = "Contributor model: Meta may train on what it sees, including your code.";

/** What `--model` takes for a model: `provider/id` where it has a provider, its id else. */
export function modelOf(choice: ModelChoice): string {
  return choice.provider ? `${choice.provider}/${choice.id}` : choice.id;
}

/**
 * The model a harness starts on where nothing names one: the one it marks, unless that is a
 * contributor model, then its twin that is not, else the first that is neither a contributor
 * model nor disabled. None from a stale list (`ModelListing::default_model`).
 */
export function defaultModel(listing: ModelListing): ModelChoice | null {
  if (listing.freshness.state === "stale") {
    return null;
  }
  const usable = (model: ModelChoice) => !model.contributor && !model.disabled;
  const marked = listing.models.find((model) => model.markedDefault);
  if (marked && usable(marked)) {
    return marked;
  }
  if (marked?.contributor) {
    const twin = listing.models.find((model) => model.id === marked.id.replace(/-contributor$/, "") && model.provider === marked.provider);
    if (twin && usable(twin)) {
      return twin;
    }
  }
  return listing.models.find(usable) ?? null;
}

/** A model as its option reads: `id (label) [provider] · default`. */
export function optionText(choice: ModelChoice, isDefault: boolean): string {
  const label = choice.label && choice.label !== choice.id ? ` (${choice.label})` : "";
  const provider = choice.provider ? ` [${choice.provider}]` : "";
  const marks = [isDefault ? "default" : null, choice.contributor ? "contributor" : null, choice.disabled ? "listed, and not run" : null].filter(Boolean);
  return `${choice.id}${label}${provider}${marks.length ? ` · ${marks.join(" · ")}` : ""}`;
}

/** What a picker says of a harness's read, where it says anything: reading, failed, empty, or out of date. */
export function readWords(harness: string, read: ModelRead | undefined): string | null {
  const name = harnessName(harness);
  if (!read || read.state === "reading") {
    return `Reading ${name}'s models…`;
  }
  const { listing } = read;
  const why = listing.freshness.state === "stale" ? listing.freshness.why : null;
  if (listing.models.length === 0) {
    if (listing.readAt === null) {
      return `${name}'s models could not be read: ${why ?? "it did not say why"}`;
    }
    return `${name} lists no model${why ? `: ${why}` : "."}`;
  }
  return why ? `This list may be out of date: ${why}` : null;
}

/** Reads every installed harness's models as a dialog opens, and one again on Refresh. */
export function useModels(bridge: Bridge, harnesses: HarnessView[] | null): { reads: Record<string, ModelRead>; refresh: (harness: string) => void } {
  const [reads, setReads] = useState<Record<string, ModelRead>>({});
  // The last ask of each harness: an earlier one answered later is not shown over it.
  const asked = useRef<Record<string, number>>({});
  const readOne = useCallback(
    (harness: string, refresh: boolean) => {
      const mine = (asked.current[harness] ?? 0) + 1;
      asked.current[harness] = mine;
      setReads((was) => ({ ...was, [harness]: { state: "reading" } }));
      void ask(bridge, null, { call: "models", harness, refresh }).then((answer) => {
        if (asked.current[harness] !== mine) {
          return;
        }
        const read: ModelRead =
          answer.ok && answer.reply.reply === "models"
            ? { state: "read", listing: answer.reply.listing, read: answer.reply.read }
            : { state: "read", listing: { models: [], readAt: null, freshness: { state: "stale", why: answer.ok ? "the host answered something else" : answer.why }, how: "" }, read: null };
        setReads((was) => ({ ...was, [harness]: read }));
      });
    },
    [bridge],
  );
  useEffect(() => {
    for (const harness of harnesses ?? []) {
      if (harness.installed) {
        readOne(harness.id, false);
      }
    }
  }, [harnesses, readOne]);
  return { reads, refresh: (harness: string) => readOne(harness, true) };
}
