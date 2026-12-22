// The desktop shell decides which startup notices and actions are available.
export type NoticeSurface = "banner" | "modal";
export type NoticeCadence = "oncePerVersion" | "onceEver";
export type NoticeTone = "notice" | "info";
export type NoticeActionKind =
  | "installRipgrep"
  | "copyCommand"
  | "openOfficialLink"
  | "openLocalNetworkSettings"
  | "recheck"
  | "dismiss"
  | "dismissForever";

export interface NoticeAction {
  kind: NoticeActionKind;
  label: string;
  primary: boolean;
}

export interface StartupNotice {
  id: string;
  surface: NoticeSurface;
  cadence: NoticeCadence;
  tone: NoticeTone;
  title: string;
  detail: string;
  commandHint: string | null;
  busy: boolean;
  statusText: string | null;
  error: string | null;
  actions: NoticeAction[];
}

export interface NoticesSnapshot {
  revision: number;
  notices: StartupNotice[];
}

export interface NoticesApi {
  snapshot(): Promise<NoticesSnapshot>;
  dismiss(id: string, forever: boolean): Promise<NoticesSnapshot>;
  runAction(id: string, action: NoticeActionKind): Promise<NoticesSnapshot>;
  /** Resolves once events can be received, so the first read cannot miss the startup probe. */
  onChanged(listener: (snapshot: NoticesSnapshot) => void): Promise<() => void>;
}
