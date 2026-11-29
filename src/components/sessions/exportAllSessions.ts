import type { ArchiveEntry, SessionMeta } from "@/types";
import { sessionsApi } from "@/lib/api/sessions";
import { getAgentReaderStyle } from "./reader/agentStyles";
import {
  transcriptToMarkdown,
  type MarkdownExportOptions,
} from "./reader/exportMarkdown";
import { buildTurns } from "./reader/turns";
import { formatSessionTitle, getProviderLabel } from "./utils";
import type { Translate } from "./reader/toolSummary";

/**
 * 全量导出压缩包（M4）。
 *
 * 遍历所有已扫描会话，逐个流式读取正文、转轮次、渲染 Markdown，最后把
 * `(相对路径, 内容)` 条目交给后端 `save_zip_export` 打包成 zip。
 * Markdown 渲染复用阅读器既有的 `buildTurns` / `transcriptToMarkdown`，保证
 * 与单会话「导出 .md」的输出一致。
 */

export interface ExportAllDeps {
  /** 通用翻译（用于 provider 名称）。 */
  t: (key: string, options?: Record<string, unknown>) => string;
  /** 阅读器专用翻译（用于 Markdown 步骤/状态文案）。 */
  rt: Translate;
}

/** 每个会话导出的相对路径（zip 内按 Agent / 项目组织）。 */
const entryPathFor = (meta: SessionMeta): string => {
  const agent = (meta.providerId || "unknown").replace(/[\\/:*?"<>|]+/g, "_");
  const project =
    (meta.projectName || "").replace(/[\\/:*?"<>|]+/g, "_") || "default";
  const filename = sanitizeMdFilename(meta);
  return `${agent}/${project}/${filename}`;
};

const sanitizeMdFilename = (meta: SessionMeta): string => {
  const title = formatSessionTitle(meta)
    .replace(/[\\/:*?"<>|\u0000-\u001f]+/g, " ")
    .replace(/\s+/g, " ")
    .trim()
    .slice(0, 60);
  return `${title || meta.sessionId}.md`;
};

/** 把单条会话渲染为一个 zip 条目。失败返回 `null`（跳过该会话，不中断整体）。 */
const sessionToEntry = async (
  meta: SessionMeta,
  deps: ExportAllDeps,
): Promise<ArchiveEntry | null> => {
  const { providerId, sourcePath } = meta;
  if (!providerId || !sourcePath) return null;

  const style = getAgentReaderStyle(providerId);
  const options: MarkdownExportOptions = {
    style,
    appName: getProviderLabel(providerId, deps.t),
    youLabel: deps.t("sessionManager.you", { defaultValue: "你" }),
    projectDir: meta.projectDir ?? undefined,
    t: deps.rt,
    filter: "all",
  };

  try {
    const messages = await sessionsApi.streamMessages(providerId, sourcePath);
    const turns = buildTurns(messages, { style });
    if (turns.length === 0) return null;
    const content = transcriptToMarkdown(
      formatSessionTitle(meta),
      turns,
      options,
    );
    return { path: entryPathFor(meta), content };
  } catch {
    // 单条读取失败不影响其余会话导出。
    return null;
  }
};

export interface ExportAllResult {
  entries: ArchiveEntry[];
  /** 因读取失败或为空而被跳过的会话数。 */
  skipped: number;
}

/**
 * 把全部会话渲染为 zip 条目集合。
 * `onProgress` 每完成一条回调一次（参数为已完成条数 / 总数）。
 */
export const buildExportAllEntries = async (
  metas: SessionMeta[],
  deps: ExportAllDeps,
  onProgress?: (done: number, total: number) => void,
): Promise<ExportAllResult> => {
  const entries: ArchiveEntry[] = [];
  let skipped = 0;
  let done = 0;

  for (const meta of metas) {
    const entry = await sessionToEntry(meta, deps);
    done += 1;
    if (entry) {
      entries.push(entry);
    } else {
      skipped += 1;
    }
    onProgress?.(done, metas.length);
  }

  return { entries, skipped };
};
