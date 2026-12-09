export interface SessionMeta {
  providerId: string;
  sessionId: string;
  residual?: boolean;
  /**
   * 父会话的原生 ID（子 Agent 会话 / 分支会话）。
   */
  parentSessionId?: string;
  archived?: boolean;
  cleanupPending?: boolean;
  title?: string;
  summary?: string;
  projectDir?: string | null;
  projectName?: string | null;
  sidebarSection?: { id: string; name: string } | null;
  createdAt?: number;
  lastActiveAt?: number;
  sourcePath?: string;
}

/** 「探索」功能探测出的第三方 Agent 会话源布局。 */
export type CustomSourceLayout = "json_files" | "jsonl_files" | "sqlite";

export interface CustomFieldMap {
  role?: string | null;
  content?: string | null;
  timestamp?: string | null;
  messageId?: string | null;
  title?: string | null;
  createdAt?: string | null;
  updatedAt?: string | null;
  messagesKey?: string | null;
}

export interface CustomSqliteMap {
  conversationTable?: string | null;
  conversationIdColumn?: string | null;
  titleColumn?: string | null;
  updatedColumn?: string | null;
  messageTable?: string | null;
  messageRefColumn?: string | null;
  messageTimeColumn?: string | null;
}

/** 已保存的第三方 Agent 会话源 descriptor。 */
export interface CustomSource {
  id: string;
  name: string;
  root: string;
  layout: CustomSourceLayout;
  fields: CustomFieldMap;
  sqlite?: CustomSqliteMap | null;
  confidence: number;
  enabled: boolean;
  /** 可写来源允许在本管理器中删除会话；默认 false。 */
  writable: boolean;
}

/** 探测结果，尚未保存。 */
export interface ProbeReport {
  path: string;
  suggestedName: string;
  suggestedId: string;
  layout: CustomSourceLayout;
  fields: CustomFieldMap;
  sqlite?: CustomSqliteMap | null;
  confidence: number;
  sampleCount: number;
  messageCount: number;
  notes: string[];
  viable: boolean;
}

export interface CustomSourceConfig {
  sources: CustomSource[];
}

export type ToolKind =
  | "shell"
  | "read"
  | "search"
  | "edit"
  | "write"
  | "web"
  | "mcp"
  | "agent"
  | "ask"
  | "todo"
  | "other";

export type ToolStatus =
  | "success"
  | "error"
  | "interrupted"
  | "pending"
  | "unknown";

export type EventKind =
  | "aborted"
  | "compaction"
  | "model_change"
  | "thinking_level"
  | "hook"
  | "pr_link"
  | "slash_command"
  | "info"
  | "error"
  | "sub_agent"
  | "goal"
  | "other";

export type StepPhase = "start" | "finish";

export type DiffOp = "add" | "update" | "delete" | "rename";

export interface DiffFile {
  path: string;
  op: DiffOp;
  added: number;
  removed: number;
}

export interface DiffSummary {
  files: DiffFile[];
  added: number;
  removed: number;
  full?: ContentRef;
}

export type ContentRef =
  | {
      kind: "jsonl";
      offset: number;
      len: number;
      pointer: string;
      segment?: number;
    }
  | {
      kind: "sqlite";
      table: string;
      id: string;
      column: string;
      pointer: string;
    }
  | {
      kind: "file";
      relPath: string;
      pointer: string;
    }
  | {
      kind: "sidecar";
      relPath: string;
    };

export type ImageSource =
  | { kind: "inline"; content: ContentRef }
  | { kind: "local_file"; path: string };

export interface ImageRef {
  source: ImageSource;
  mediaType: string;
  size: number;
  alt?: string;
}

export interface TextBlock {
  type: "text";
  text: string;
  full?: ContentRef;
}

export interface ThinkingBlock {
  type: "thinking";
  text: string;
  summary?: string;
  redacted?: boolean;
  durationMs?: number;
  full?: ContentRef;
}

export interface ToolCallBlock {
  type: "tool_call";
  id: string;
  rawName: string;
  kind: ToolKind;
  title: string;
  detail?: string;
  server?: string;
  inputPreview: string;
  inputTotalLen: number;
  inputFull?: ContentRef;
  diff?: DiffSummary;
  byUser?: boolean;
}

export interface ToolResultBlock {
  type: "tool_result";
  callId: string;
  status: ToolStatus;
  preview: string;
  totalLen: number;
  lineCount: number;
  truncated: boolean;
  full?: ContentRef;
  exitCode?: number;
  durationMs?: number;
  images?: ImageRef[];
  savedPath?: string;
}

export interface ImageBlock {
  type: "image";
  image: ImageRef;
}

export interface EventBlock {
  type: "event";
  kind: EventKind;
  text?: string;
  url?: string;
  full?: ContentRef;
}

export interface StepBlock {
  type: "step";
  phase: StepPhase;
  tokens?: number;
  costUsd?: number;
  reason?: string;
}

export type SessionBlock =
  | TextBlock
  | ThinkingBlock
  | ToolCallBlock
  | ToolResultBlock
  | ImageBlock
  | EventBlock
  | StepBlock;

export interface MessageMeta {
  model?: string;
  inputTokens?: number;
  outputTokens?: number;
  cacheReadTokens?: number;
  cacheWriteTokens?: number;
  reasoningTokens?: number;
  costUsd?: number;
  durationMs?: number;
  stopReason?: string;
}

export interface TurnIndex {
  turnId: string;
  firstMessageIndex: number;
  lastMessageIndex: number;
  questionPreview: string;
  ts?: number;
  stepCount: number;
  errorCount: number;
  hasFinalReply: boolean;
  aborted: boolean;
}

export interface SessionMessage {
  role: string;
  content: string;
  ts?: number;
  id?: string;
  turnId?: string;
  injected?: boolean;
  blocks?: SessionBlock[];
  meta?: MessageMeta;
  /** 正文被截断时用于取回全文的下标（在会话正文里的绝对位置） */
  index?: number;
  /** 该条消息在后端完整会话记录中的绝对下标（0..total-1），用于会话内全文搜索定位 */
  transcriptIndex?: number;
  /** 该条正文只下发了预览：展开或复制前需要先取回全文 */
  truncated?: boolean;
  /** 全文的字符数，用于提示大小 */
  contentChars?: number;
  /** 全文的身份摘要（16 进制字符串） */
  contentIdentity?: string;
}

export interface ContentHighlight {
  start: number;
  end: number;
}

export type SessionTextRange = ContentHighlight;

export interface ContentSnippet {
  messageIndex: number;
  text: string;
  highlights: ContentHighlight[];
}

export interface SessionContentHit {
  providerId: string;
  sourcePath: string;
  snippets: ContentSnippet[];
  matchCount: number;
}

export interface SessionIndexStatus {
  running: boolean;
  processed: number;
  total: number;
}

export interface ContentSearchResult {
  hits: SessionContentHit[];
  status: SessionIndexStatus;
}

export type SessionContentSearchResult = ContentSearchResult;

/**
 * 会话结构化元数据标签（M2，无需模型）。
 * 与后端 `session_manager::tagging` 字段一一对应。
 */
export type SessionKind = "primary" | "subsession";

export interface StructuredTags {
  agent: string;
  project?: string;
  kind?: SessionKind;
  archived?: boolean;
  cleanupPending?: boolean;
}

export interface SemanticTags {
  domains?: string[];
  taskTypes?: string[];
  oneLine?: string;
  confidence?: number;
}

export interface SessionTags {
  structured: StructuredTags;
  semantic?: SemanticTags;
}

/**
 * 全量导出压缩包条目（M4）。
 * 与后端 `session_manager::archive::ArchiveEntry` 字段一一对应。
 */
export interface ArchiveEntry {
  path: string;
  content: string;
}

/**
 * 模型端点配置（M1）。与后端 `session_manager::llm::ModelConfig` 对应。
 */
export interface ModelConfig {
  name?: string;
  baseUrl: string;
  apiKey?: string;
  model: string;
  /**
   * 采样温度。留空则不发送该字段，由服务端决定。
   * Code Plan 类端点（如方舟 ark-code-latest）会路由到不同后端，
   * 部分后端只允许 temperature=1，留空是唯一全兼容的选择。
   */
  temperature?: number;
}

/**
 * 模型配置集合（M1）。与后端 `session_manager::llm::ModelSettings` 对应。
 */
export interface ModelSettings {
  models?: ModelConfig[];
  taggingEnabled?: boolean;
  taggingModelIndex?: number;
  evolutionEnabled?: boolean;
  evolutionModelIndex?: number;
}

/**
 * 单条会话语义打标结果（M3）。与后端 `tagging_pipeline::TagOutcome` 对应。
 */
export interface TagOutcome {
  sessionId: string;
  tags?: SessionTags;
  error?: string;
}

export interface EvolutionProgress {
  phase: "extracting" | "consolidating" | string;
  current: number;
  total: number;
  title: string;
  message: string;
}

export interface EvolutionStats {
  sessions: number;
  atoms: number;
  scenes: number;
  skills: number;
  /** 基于会话给出的后续使用建议。 */
  recommendations: number;
  /** 等待确认的增量更新数。 */
  pending: number;
  questions: number;
  persona: string;
  updatedAt?: number;
}

/** 待确认的增量更新。确认后才写回资产并记录新版本。 */
export interface PendingUpdate {
  id: string;
  action: "new" | "update" | "retract";
  assetKey: string;
  kind: string;
  title: string;
  proposedContent: string;
  previousVersion: number;
  previousContent: string;
  proposedVersion: number;
  project: string;
  sourceLabel: string;
  priority: number;
  triggerText: string;
  createdAt: number;
  revision: string;
}

export interface ConfirmOutcome {
  accepted: number;
  rejected: number;
  applied: number;
}

export interface MemoryAsset {
  id: string;
  kind: string;
  title: string;
  content: string;
  project: string;
  sourceLabel: string;
  providerId: string;
  sourcePath: string;
  sessionId: string;
  updatedAt: number;
  version: number;
  status: string;
  priority: number;
  evidence: number;
  hits: number;
  lastUsedAt: number;
}

export interface EvolutionOverview {
  enabled: boolean;
  modelConfigured: boolean;
  stats: EvolutionStats;
  assets: MemoryAsset[];
}

export interface EvolutionOutcome {
  sessionId: string;
  changed: number;
  error?: string;
}

export interface RecallItem {
  key: string;
  kind: string;
  title: string;
  content: string;
  score: number;
  sourceLabel: string;
  hits: number;
}

export interface ExportPreview {
  content: string;
  assets: number;
  bytes: number;
}

export type MemoryExportTarget = "snapshot" | "agents" | "claude" | "skill";

export interface ExportOutcome {
  path: string;
  bytes: number;
  assets: number;
  target: string;
  written: boolean;
}

export interface AskOutcome {
  answer: string;
  context: string;
  recalled: RecallItem[];
  captured: boolean;
}
