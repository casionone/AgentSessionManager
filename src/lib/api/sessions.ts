import { Channel, invoke } from "@tauri-apps/api/core";
import type {
  ArchiveEntry,
  ConfirmOutcome,
  ContentRef,
  ContentSearchResult,
  CustomSource,
  CustomSourceConfig,
  AskOutcome,
  EvolutionOutcome,
  EvolutionOverview,
  EvolutionProgress,
  ExportOutcome,
  ExportPreview,
  ImageRef,
  MemoryAsset,
  MemoryExportTarget,
  ModelConfig,
  ModelSettings,
  PendingUpdate,
  ProbeReport,
  SessionIndexStatus,
  SessionMessage,
  SessionMeta,
  SessionTags,
  TagOutcome,
  TurnIndex,
} from "@/types";

export interface BlockContent {
  text: string;
  totalLen: number;
  truncated: boolean;
  nextOffset?: number;
}

export interface BlockContentPage {
  offset?: number;
  limit?: number;
}

export interface DeleteSessionOptions {
  providerId: string;
  sessionId: string;
  sourcePath: string;
  includeProject?: boolean;
}

/** 后端 `TranscriptChunk` 的分块消息，字段一一对应。 */
export type TranscriptChunk =
  | {
      kind: "header";
      total: number;
      approxBytes: number;
      turns?: TurnIndex[];
    }
  | { kind: "messages"; start: number; messages: SessionMessage[] }
  | { kind: "done"; delivered: number }
  | { kind: "error"; message: string };

/** 后端 delete_session 的结构化结果（tag + snake_case 变体名）。 */
export type DeleteSessionReply =
  | { status: "deleted"; warnings?: string[] }
  | { status: "not_found" }
  | { status: "cleanup_pending"; warnings: string[] };

export interface DeleteSessionResult extends DeleteSessionOptions {
  success: boolean;
  error?: string;
  warnings?: string[];
}

export const sessionsApi = {
  async list(
    onWarnings?: (warnings: string[]) => void,
  ): Promise<SessionMeta[]> {
    const report = await invoke<
      { sessions: SessionMeta[]; warnings: string[] } | SessionMeta[]
    >("list_sessions");
    if (Array.isArray(report)) {
      onWarnings?.([]);
      return report;
    }
    onWarnings?.(report.warnings);
    return report.sessions;
  },

  async getMessages(
    providerId: string,
    sourcePath: string,
  ): Promise<SessionMessage[]> {
    const messages = await invoke<SessionMessage[]>("get_session_messages", {
      providerId,
      sourcePath,
    });
    return messages.map((msg, idx) => ({
      ...msg,
      content: msg.content ?? "",
      transcriptIndex: msg.transcriptIndex ?? msg.index ?? idx,
    }));
  },

  async getBlockContent(
    providerId: string,
    sourcePath: string,
    contentRef: ContentRef,
    page: BlockContentPage = {},
  ): Promise<BlockContent> {
    return await invoke<BlockContent>("get_session_block_content", {
      providerId,
      sourcePath,
      contentRef,
      offset: page.offset,
      limit: page.limit,
    });
  },

  async getImage(
    providerId: string,
    sourcePath: string,
    image: ImageRef,
  ): Promise<string> {
    return await invoke<string>("get_session_image", {
      providerId,
      sourcePath,
      image,
    });
  },

  /**
   * 在后端完整未截断会话记录中搜索匹配所有关键词的消息下标（0..total-1）。
   * 若后端暂未提供该命令或调用失败，返回 `null` 以便前端无缝回退本地搜索。
   */
  async searchMessages(
    providerId: string,
    sourcePath: string,
    query: string,
  ): Promise<number[] | null> {
    try {
      return await invoke<number[]>("search_session_messages", {
        providerId,
        sourcePath,
        query,
      });
    } catch {
      return null;
    }
  },

  /**
   * 取回一条被截断消息的全文。
   *
   * `expectedChars` / `expectedIdentity` 描述列表里那一版正文：会话在两次请求之间
   * 被改写时，后端会拒绝返回并提示重新打开。长度单独不足以确认身份，摘要才是判据。
   */
  async getMessageContent(
    providerId: string,
    sourcePath: string,
    index: number,
    expectedChars: number,
    expectedIdentity?: string,
  ): Promise<string> {
    return await invoke("get_message_content", {
      providerId,
      sourcePath,
      index,
      expectedChars,
      expectedIdentity,
    });
  },

  /**
   * 分块流式读取会话正文：每收到一块就通过 `onProgress` 交出累计结果，供界面边到
   * 边渲染。invoke 完成不代表 Channel 已送达（大包经异步 fetch 传输）；只有命令
   * 成功且收到完整的 header/messages/done 才返回独立快照。停滞或取消会结束等待。
   */
  async streamMessages(
    providerId: string,
    sourcePath: string,
    onProgress?: (messages: SessionMessage[]) => void,
    signal?: AbortSignal,
  ): Promise<SessionMessage[]> {
    if (signal?.aborted) {
      throw new DOMException("会话读取已取消", "AbortError");
    }
    const channel = new Channel<TranscriptChunk>();
    return new Promise<SessionMessage[]>((resolve, reject) => {
      const messages: SessionMessage[] = [];
      let total: number | undefined;
      let done = false;
      let invoked = false;
      let settled = false;
      let timer: ReturnType<typeof setTimeout>;

      const cleanup = () => {
        settled = true;
        clearTimeout(timer);
        signal?.removeEventListener("abort", abort);
        // 传输层仍可收到迟到的包，但不得再改动结果或触发界面更新。
        channel.onmessage = () => {};
      };
      const fail = (error: unknown) => {
        if (settled) return;
        cleanup();
        reject(error);
      };
      const abort = () =>
        fail(new DOMException("会话读取已取消", "AbortError"));
      const armTimeout = () => {
        clearTimeout(timer);
        // 空会话同样必须有 header + done；缺包/命令停滞不应永久显示加载中。
        timer = setTimeout(
          () => fail(new Error("会话读取超时：消息流未完整结束，请重试")),
          30_000,
        );
      };
      const complete = () => {
        if (settled || !invoked || !done) return;
        const snapshot = messages.slice();
        cleanup();
        resolve(snapshot);
      };
      const protocolError = (detail: string) =>
        new Error(`会话消息流不完整：${detail}`);
      const isCount = (value: number) =>
        Number.isSafeInteger(value) && value >= 0;

      signal?.addEventListener("abort", abort, { once: true });
      armTimeout();
      channel.onmessage = (chunk) => {
        if (settled) return;
        try {
          if (chunk.kind === "error") throw new Error(chunk.message);
          if (done) throw protocolError("done 后收到额外数据");
          switch (chunk.kind) {
            case "header":
              if (total !== undefined || !isCount(chunk.total)) {
                throw protocolError("header total 无效或重复");
              }
              total = chunk.total;
              break;
            case "messages":
              if (
                total === undefined ||
                !isCount(chunk.start) ||
                chunk.start !== messages.length ||
                !Array.isArray(chunk.messages) ||
                messages.length + chunk.messages.length > total
              ) {
                throw protocolError("messages start/total 不匹配");
              }
              for (const [offset, message] of chunk.messages.entries()) {
                messages.push({
                  ...message,
                  content: message.content ?? "",
                  transcriptIndex:
                    message.transcriptIndex ??
                    message.index ??
                    chunk.start + offset,
                });
              }
              onProgress?.(messages.slice());
              break;
            case "done":
              if (
                total === undefined ||
                !isCount(chunk.delivered) ||
                chunk.delivered !== total ||
                messages.length !== total
              ) {
                throw protocolError("done delivered/total 与已收消息不匹配");
              }
              done = true;
              break;
            default:
              throw protocolError("未知分块类型");
          }
          // onProgress 的调用方也可能同步取消请求。
          if (settled) return;
          armTimeout();
          complete();
        } catch (error) {
          fail(error);
        }
      };
      // 同时观察两条完成路径；Done 即使先到，也不能吞掉命令稍后的 rejection。
      try {
        void invoke("stream_session_messages", {
          providerId,
          sourcePath,
          onChunk: channel,
        }).then(() => {
          if (settled) return;
          invoked = true;
          armTimeout();
          complete();
        }, fail);
      } catch (error) {
        fail(error);
      }
    });
  },

  async delete(options: DeleteSessionOptions): Promise<DeleteSessionReply> {
    const {
      providerId,
      sessionId,
      sourcePath,
      includeProject = false,
    } = options;
    return await invoke("delete_session", {
      providerId,
      sessionId,
      sourcePath,
      includeProject,
    });
  },

  async deleteMany(
    items: DeleteSessionOptions[],
  ): Promise<DeleteSessionResult[]> {
    return await invoke("delete_sessions", { items });
  },

  async syncContentIndex(): Promise<SessionIndexStatus> {
    return await invoke<SessionIndexStatus>("sync_session_index");
  },

  async searchContent(
    query: string,
    providerId?: string | null,
    signal?: AbortSignal,
    limit = 200,
  ): Promise<ContentSearchResult> {
    if (signal?.aborted) {
      throw new DOMException("正文搜索已取消", "AbortError");
    }
    const searchId = `search-${Date.now()}-${Math.random().toString(36).slice(2, 9)}`;
    const onAbort = () => {
      void invoke("cancel_session_content_search", { searchId }).catch(
        () => undefined,
      );
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    try {
      return await invoke<ContentSearchResult>("search_session_content", {
        query,
        providerId: providerId && providerId !== "all" ? providerId : undefined,
        limit,
        searchId,
      });
    } finally {
      signal?.removeEventListener("abort", onAbort);
    }
  },

  async clearContentIndex(): Promise<void> {
    await invoke("clear_session_index");
  },

  async revealPath(path: string): Promise<void> {
    await invoke("reveal_session_path", { path });
  },

  async openExternalUrl(url: string): Promise<void> {
    await invoke("open_external_url", { url });
  },

  async saveMarkdownExport(
    defaultFilename: string,
    content: string,
    defaultDir?: string,
  ): Promise<string | null> {
    return await invoke<string | null>("save_markdown_export", {
      defaultFilename,
      defaultDir,
      content,
    });
  },

  /**
   * 全量导出压缩包：把一组 `(path, content)` 条目打包成 zip 并弹系统保存面板。
   * `path` 必须为 zip 内相对路径（后端会拒绝越界与绝对路径）。
   */
  async saveZipExport(
    defaultFilename: string,
    entries: ArchiveEntry[],
    defaultDir?: string,
  ): Promise<string | null> {
    return await invoke<string | null>("save_zip_export", {
      defaultFilename,
      defaultDir,
      entries,
    });
  },

  /** 生成指定会话的结构化元数据标签（M2，无需模型）。 */
  async getSessionTags(meta: SessionMeta): Promise<SessionTags> {
    return await invoke<SessionTags>("get_session_tags", { meta });
  },

  /** 读取模型配置（M1）。 */
  async listModelSettings(): Promise<ModelSettings> {
    return await invoke<ModelSettings>("list_model_settings");
  },

  /** 保存模型配置（M1）。 */
  async saveModelSettings(settings: ModelSettings): Promise<void> {
    await invoke("save_model_settings", { settings });
  },

  /** 测试模型连接（M1），返回回复文本。 */
  async pingModel(config: ModelConfig): Promise<string> {
    return await invoke<string>("ping_model", { config });
  },

  /** 单条会话语义打标（M3）。 */
  async tagSession(meta: SessionMeta): Promise<TagOutcome> {
    return await invoke<TagOutcome>("tag_session_with_model", { meta });
  },

  /** 批量会话语义打标（M3）。 */
  async tagSessions(metas: SessionMeta[]): Promise<TagOutcome[]> {
    return await invoke<TagOutcome[]>("tag_sessions_with_model", { metas });
  },

  /** 读取本地记忆、场景、Skill 和长期画像。 */
  async getEvolutionOverview(): Promise<EvolutionOverview> {
    return await invoke<EvolutionOverview>("get_evolution_overview");
  },

  /** 用户显式发起所选会话的增量提炼，原始 Agent 文件保持只读。 */
  async evolveSessions(
    metas: SessionMeta[],
    onProgress: (progress: EvolutionProgress) => void,
  ): Promise<EvolutionOutcome[]> {
    const channel = new Channel<EvolutionProgress>();
    channel.onmessage = onProgress;
    return await invoke<EvolutionOutcome[]>("evolve_sessions", {
      metas,
      onProgress: channel,
    });
  },

  /** 先本地检索，再把问题、召回经验和回答写入模型请求。 */
  async askEvolvedMemory(
    question: string,
    capture: boolean,
  ): Promise<AskOutcome> {
    return await invoke<AskOutcome>("ask_evolved_memory", {
      question,
      capture,
    });
  },

  async deleteEvolutionAsset(key: string): Promise<void> {
    await invoke("delete_evolution_asset", { key });
  },

  /** 预览将要写给 Agent 的记忆文件正文，不做任何写入。 */
  async previewMemoryExport(): Promise<ExportPreview> {
    return await invoke<ExportPreview>("preview_memory_export");
  },

  /** 把本地记忆写入 Agent 可读取的位置（快照 / AGENTS.md / CLAUDE.md / 技能目录）。 */
  async exportEvolvedMemory(
    target: MemoryExportTarget,
    projectDir?: string,
  ): Promise<ExportOutcome> {
    return await invoke<ExportOutcome>("export_evolved_memory", {
      target,
      projectDir: projectDir?.trim() || null,
    });
  },

  /** 长期未被召回的低价值记忆，供用户确认后清理。 */
  async listPruneCandidates(): Promise<MemoryAsset[]> {
    return await invoke<MemoryAsset[]>("list_prune_candidates");
  },

  /** 列出待确认的增量更新。 */
  async listPendingUpdates(): Promise<PendingUpdate[]> {
    return await invoke<PendingUpdate[]>("list_pending_updates");
  },

  /** 确认指定增量更新，写回资产并记录版本历史。 */
  async confirmEvolutionUpdates(ids: string[]): Promise<ConfirmOutcome> {
    return await invoke<ConfirmOutcome>("confirm_evolution_updates", { ids });
  },

  /** 拒绝指定增量更新，不动已落地资产。 */
  async rejectEvolutionUpdates(ids: string[]): Promise<ConfirmOutcome> {
    return await invoke<ConfirmOutcome>("reject_evolution_updates", { ids });
  },

  /** 查看某条资产的版本演进历史。 */
  async evolutionAssetHistory(key: string): Promise<PendingUpdate[]> {
    return await invoke<PendingUpdate[]>("evolution_asset_history", { key });
  },

  /** 探测本机路径能否作为第三方 Agent 的只读会话源。 */
  async probeAgentSource(
    input: string,
    componentName?: string,
  ): Promise<ProbeReport> {
    return await invoke<ProbeReport>("probe_agent_source", {
      input,
      componentName: componentName?.trim() || undefined,
    });
  },

  async listCustomSources(): Promise<CustomSourceConfig> {
    return await invoke<CustomSourceConfig>("list_custom_sources");
  },

  async saveCustomSource(source: CustomSource): Promise<CustomSourceConfig> {
    return await invoke<CustomSourceConfig>("save_custom_source", { source });
  },

  async removeCustomSource(id: string): Promise<CustomSourceConfig> {
    return await invoke<CustomSourceConfig>("remove_custom_source", { id });
  },
};
