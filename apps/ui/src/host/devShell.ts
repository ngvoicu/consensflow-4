// For development only: the shell's calls made through the dev server's bridge to a real
// host, when the pages run in a plain browser (see devBridge.ts). In the built window this
// is never used: the word is empty there.

import type { HostRequest } from "../bindings/HostRequest";
import type { HostResponse } from "../bindings/HostResponse";
import type { ShellCalls } from "./link";

declare const __CF4_DEV_BRIDGE__: string | undefined;

type Message = Parameters<Parameters<ShellCalls["connect"]>[0]>[0];

/** The word the dev server made up for its own pages; empty when there is no bridge. */
export function devWord(): string {
  return typeof __CF4_DEV_BRIDGE__ === "string" ? __CF4_DEV_BRIDGE__ : "";
}

export function devShell(word: string): ShellCalls {
  const headers = { "x-cf4-dev": word };
  return {
    async connect(onMessage) {
      const hello = await fetch("/__host/connect", { method: "POST", headers });
      if (!hello.ok) {
        throw new Error(await hello.text());
      }
      const answer = (await hello.json()) as HostResponse;
      void (async () => {
        let told = false;
        try {
          const events = await fetch("/__host/events", { headers });
          if (!events.ok) {
            onMessage({ kind: "gone" });
            return;
          }
          const reader = events.body?.getReader();
          if (!reader) {
            onMessage({ kind: "gone" });
            return;
          }
          const text = new TextDecoder();
          let buffered = "";
          // The bridge says the host is gone and then ends the stream; a stream that ends
          // without the word (the dev server itself stopped) means the same.
          for (;;) {
            const { value, done } = await reader.read();
            if (done) {
              if (!told) {
                onMessage({ kind: "gone" });
              }
              return;
            }
            buffered += text.decode(value, { stream: true });
            let end = buffered.indexOf("\n");
            while (end >= 0) {
              const line = buffered.slice(0, end);
              buffered = buffered.slice(end + 1);
              end = buffered.indexOf("\n");
              if (line !== "") {
                const message = JSON.parse(line) as Message;
                told ||= message.kind === "gone";
                onMessage(message);
              }
            }
          }
        } catch {
          if (!told) {
            onMessage({ kind: "gone" });
          }
        }
      })();
      return answer;
    },
    async request(request: HostRequest) {
      const answer = await fetch("/__host/request", { method: "POST", headers, body: JSON.stringify(request) });
      if (!answer.ok) {
        throw new Error(await answer.text());
      }
      return (await answer.json()) as HostResponse;
    },
  };
}
