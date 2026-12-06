export interface MermaidInitializeConfig {
  startOnLoad?: boolean;
  securityLevel?: "strict" | "loose" | "antiscript" | "sandbox";
  suppressErrorRendering?: boolean;
  secure?: string[];
  dompurifyConfig?: {
    FORBID_TAGS?: string[];
    FORBID_ATTR?: string[];
  };
  theme?: string;
  themeVariables?: Record<string, string | boolean>;
  fontFamily?: string;
}

export interface MermaidDrawer {
  initialize(config: MermaidInitializeConfig): void;
  render(id: string, text: string): Promise<{ svg: string }>;
}

declare const mermaid: MermaidDrawer;
export default mermaid;
