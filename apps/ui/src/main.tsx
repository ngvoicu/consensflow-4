import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { ShellLink } from "./host/link";
import { chooseFolder, insideTheShell, tauriMachines, tauriShell, tauriUpdates } from "./host/tauriShell";
import "./styles.css";

async function start(): Promise<void> {
  const root = document.getElementById("root");
  if (!root) {
    return;
  }
  // The page's own two faces are there before it is drawn. A terminal is drawn in the
  // system's monospace, which needs no loading.
  await Promise.all([document.fonts.load('11px "Geist Mono"'), document.fonts.load('13px "Geist"')]).catch(() => undefined);
  if (insideTheShell()) {
    createRoot(root).render(
      <StrictMode>
        <App link={new ShellLink(tauriShell)} chooseFolder={chooseFolder} machines={tauriMachines} updates={tauriUpdates} />
      </StrictMode>,
    );
    return;
  }
  // Everything below is for development and is left out of the window that is built.
  if (!import.meta.env.DEV) {
    createRoot(root).render(<p className="board-empty">These pages are the ConsensFlow 4 window's; they are opened by the app.</p>);
    return;
  }
  // In development the dev server can be asked to reach a real host (CF4_DEV_BRIDGE=1).
  const { devShell, devWord } = await import("./host/devShell");
  if (devWord() !== "") {
    createRoot(root).render(
      <StrictMode>
        <App link={new ShellLink(devShell(devWord()))} note="development: a real host, through the dev server" />
      </StrictMode>,
    );
    return;
  }
  // In a plain browser there is no host to reach: the screens are shown with made-up data.
  const { fixtureLink } = await import("./host/fixture");
  createRoot(root).render(
    <StrictMode>
      <App link={fixtureLink()} note="preview: made-up board, recorded terminals" />
    </StrictMode>,
  );
}

void start();
