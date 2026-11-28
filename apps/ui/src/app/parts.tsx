// Small pieces the screens share.

import type { ReactNode } from "react";
import type { Tone } from "./words";

const DOT: Record<Tone, string> = {
  good: "bg-good",
  warn: "bg-warn",
  bad: "bg-bad",
  brand: "bg-brand",
  quiet: "bg-line-strong",
};

export function Dot({ tone, pulse = false }: { tone: Tone; pulse?: boolean }) {
  return <span className={`inline-block h-2 w-2 shrink-0 rounded-full ${DOT[tone]} ${pulse ? "animate-pulse" : ""}`} />;
}

export function Chip({ children, tone = "quiet", title }: { children: ReactNode; tone?: Tone; title?: string | undefined }) {
  const look: Record<Tone, string> = {
    good: "border-good/40 text-good",
    warn: "border-warn/50 text-warn",
    bad: "border-bad/50 text-bad",
    brand: "border-brand-line text-brand bg-brand-deep/60",
    quiet: "border-line-strong text-muted",
  };
  return (
    <span title={title} className={`inline-flex items-center rounded-md border px-1.5 py-0.5 font-mono text-[11px] leading-none ${look[tone]}`}>
      {children}
    </span>
  );
}

export function Button({
  children,
  onClick,
  kind = "plain",
  disabled = false,
  title,
}: {
  children: ReactNode;
  onClick?: () => void;
  kind?: "plain" | "brand" | "danger";
  disabled?: boolean;
  title?: string | undefined;
}) {
  const look = {
    plain: "border-line-strong text-soft hover:border-muted hover:text-ink",
    brand: "border-brand-line bg-brand-deep text-brand hover:bg-brand-line/60",
    danger: "border-bad/50 text-bad hover:bg-bad/10",
  }[kind];
  return (
    <button
      type="button"
      title={title}
      disabled={disabled}
      onClick={onClick}
      className={`rounded-md border px-2.5 py-1 font-mono text-xs transition-colors ${look}`}
    >
      {children}
    </button>
  );
}

/** A sheet over the right side of the window, closed with its button or Esc. */
export function Sheet({ title, onClose, children, wide = false }: { title: ReactNode; onClose: () => void; children: ReactNode; wide?: boolean }) {
  return (
    <div className="absolute inset-0 z-20 flex justify-end bg-black/50" onMouseDown={onClose}>
      <aside
        className={`flex h-full ${wide ? "w-[min(920px,90vw)]" : "w-[min(560px,90vw)]"} flex-col border-l border-line-strong bg-raised shadow-2xl`}
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            onClose();
          }
        }}
      >
        <header className="flex items-center justify-between gap-3 border-b border-line px-4 py-3">
          <div className="min-w-0 flex-1 text-[15px] font-semibold">{title}</div>
          <Button onClick={onClose}>Close</Button>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">{children}</div>
      </aside>
    </div>
  );
}

export function Label({ children }: { children: ReactNode }) {
  return <div className="mb-1 font-mono text-[11px] uppercase tracking-wider text-muted">{children}</div>;
}

export function Problem({ children }: { children: ReactNode }) {
  return <div className="rounded-md border border-bad/40 bg-bad/10 px-3 py-2 text-sm text-bad">{children}</div>;
}
