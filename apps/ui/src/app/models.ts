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

/** A member's pick as a form holds it: its harness, model, effort, and the read it was picked from. */
export interface Pick {
  harness: string;
  model: string;
  effort: string;
  read: string | null;
}

/** What a member already on the board runs on, as the form was opened on it. */
export type Own = Pick | null;

/** Whether `pick` is the member's own, as it is on the board: sent as it is, whatever its list says now. */
function asItIs(pick: Pick, own: Own): boolean {
  return own !== null && own.harness === pick.harness && own.model === pick.model && own.effort === pick.effort;
}

/**
 * What a member's pick waits on before the form may be sent, in words; `null` when it may be.
 * A new member, or one given another model, waits for a usable list of its harness's (one that
 * lists a model it runs: a list that may be out of date is usable, and gives no default), and
 * for a model of that list picked from the read the form holds, at an effort the model lists.
 * A member's own, as it is on the board, waits on nothing. No harness picked yet is the
 * harness field's to say.
 */
export function pickWaits(pick: Pick, read: ModelRead | undefined, own: Own): string | null {
  if (pick.harness === "" || asItIs(pick, own)) {
    return null;
  }
  const name = harnessName(pick.harness);
  if (!read || read.state === "reading") {
    return `waiting for ${name}'s models…`;
  }
  if (!read.listing.models.some((model) => !model.disabled)) {
    return `no model of ${name}'s can be picked: Refresh reads its list again.`;
  }
  if (pick.model === "") {
    return `pick a model of ${name}'s.`;
  }
  const chosen = read.listing.models.find((model) => modelOf(model) === pick.model);
  if (!chosen || chosen.disabled) {
    return `${pick.model} is not in ${name}'s list now: pick another.`;
  }
  if (pick.read !== read.read) {
    return `waiting for ${name}'s models…`;
  }
  if (pick.effort !== "" && !chosen.efforts.includes(pick.effort)) {
    return `${pick.model} does not take the effort ${pick.effort}: pick another.`;
  }
  return null;
}

/**
 * A pick, against a list read again (a Refresh, or the list a dialog opened on): a model still
 * listed, and run, is picked from the new read, at its effort where the model still lists it,
 * else at the model's default (said). A model gone from the list is left as it is, for the
 * person to pick another ([`pickWaits`] says so): nothing is swapped behind their back. `null`
 * where the pick stands as it is.
 */
export function revalidated(pick: Pick, read: ModelRead | undefined): { pick: Pick; said: string | null } | null {
  if (read?.state !== "read" || read.read === null || pick.model === "" || pick.read === read.read) {
    return null;
  }
  const chosen = read.listing.models.find((model) => modelOf(model) === pick.model && !model.disabled);
  if (!chosen) {
    // The read it was picked from no longer stands for it.
    return pick.read === null ? null : { pick: { ...pick, read: null }, said: null };
  }
  const effort = pick.effort === "" || chosen.efforts.includes(pick.effort) ? pick.effort : (chosen.defaultEffort ?? "");
  const said = effort === pick.effort ? null : `${pick.model} does not take the effort ${pick.effort} now: ${effort === "" ? "the harness's own" : effort} is picked.`;
  return { pick: { ...pick, effort, read: read.read }, said };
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
