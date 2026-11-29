export type ProviderFilter =
  | "all"
  | "codex"
  | "claude"
  | "gemini"
  | "copilot"
  | "deepseek"
  | "grokbuild"
  | "halo"
  | "weworker"
  | "astrbot"
  | "workbuddy"
  | "codebuddy"
  | "kimi"
  | "openclaw"
  | "opencode"
  | "zcode"
  | "pi"
  // 探索功能动态添加的 provider id；保留上面的字面量以获得编辑器提示。
  | (string & {});

export type SessionStatusFilter =
  | "all"
  | "residual"
  | "cleanupPending"
  | "archived"
  | "child";

export type SessionListViewMode = "flat" | "grouped" | "time";

export type SessionReaderViewMode = "all" | "dialogue" | "changes";

export interface GroupSelectionState {
  checked: boolean | "indeterminate";
  isSelected: boolean;
  selectedCount: number;
  selectableCount: number;
}

export interface SessionGroupExpansionState {
  expandedProviderIds: Set<string>;
  expandedDirectoryKeys: Set<string>;
  restoredFromStorage: boolean;
}

export const PROVIDER_FILTER_ORDER = [
  "codex",
  "claude",
  "gemini",
  "copilot",
  "deepseek",
  "grokbuild",
  "halo",
  "weworker",
  "astrbot",
  "workbuddy",
  "codebuddy",
  "kimi",
  "openclaw",
  "opencode",
  "zcode",
  "pi",
] as const;
