import { useCallback, useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  BrainCircuit,
  CheckCircle2,
  Database,
  FileSearch,
  GitCompareArrows,
  Layers3,
  Loader2,
  MessageSquareText,
  Search,
  Settings,
  Sparkles,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { sessionsApi } from "@/lib/api/sessions";
import { extractErrorMessage } from "@/utils/errorUtils";
import { cn } from "@/lib/utils";
import type {
  AskOutcome,
  EvolutionProgress,
  MemoryAsset,
  MemoryExportTarget,
  PendingUpdate,
  SessionMeta,
} from "@/types";
import { getSessionKey } from "./utils";

interface EvolutionDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  sessions: SessionMeta[];
  preferredSessions: SessionMeta[];
  onConfigure: () => void;
}

type View = "ask" | "assets" | "persona" | "pending" | "export";
type AssetFilter = "all" | "atom" | "scene" | "skill" | "recommendation";

const assetKindLabel = (kind: string) => {
  if (kind === "scene") return "L2 场景";
  if (kind === "skill") return "Skill";
  const labels: Record<string, string> = {
    "atom:work_fact": "工作事实",
    "atom:decision": "已做决定",
    "atom:preference": "长期偏好",
    "atom:constraint": "约束",
    "atom:failure": "失败经验",
    recommendation: "后续建议",
  };
  return labels[kind] ?? "L1 原子记忆";
};

export function EvolutionDialog({
  open,
  onOpenChange,
  sessions,
  preferredSessions,
  onConfigure,
}: EvolutionDialogProps) {
  const queryClient = useQueryClient();
  const [view, setView] = useState<View>("ask");
  const [assetFilter, setAssetFilter] = useState<AssetFilter>("all");
  const [search, setSearch] = useState("");
  const [sessionSearch, setSessionSearch] = useState("");
  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(new Set());
  const [progress, setProgress] = useState<EvolutionProgress | null>(null);
  const [evolving, setEvolving] = useState(false);
  const [question, setQuestion] = useState("");
  const [capture, setCapture] = useState(true);
  const [asking, setAsking] = useState(false);
  const [answer, setAnswer] = useState<AskOutcome | null>(null);
  const [deleteTarget, setDeleteTarget] = useState<MemoryAsset | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [exportDir, setExportDir] = useState("");
  const [pruneCandidates, setPruneCandidates] = useState<MemoryAsset[]>([]);
  const [pruning, setPruning] = useState(false);
  // 需求5：待确认的增量更新与多选。
  const [pendingIds, setPendingIds] = useState<Set<string>>(new Set());
  const [resolving, setResolving] = useState(false);

  const overviewQuery = useQuery({
    queryKey: ["evolutionOverview"],
    queryFn: () => sessionsApi.getEvolutionOverview(),
    enabled: open,
  });
  const overview = overviewQuery.data;

  const pendingQuery = useQuery({
    queryKey: ["evolutionPending"],
    queryFn: () => sessionsApi.listPendingUpdates(),
    enabled: open,
  });
  const pendingUpdates = pendingQuery.data ?? [];

  /** 确认或拒绝后刷新两侧数据，避免计数与列表不同步。 */
  const refreshEvolution = useCallback(async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["evolutionOverview"] }),
      queryClient.invalidateQueries({ queryKey: ["evolutionPending"] }),
    ]);
  }, [queryClient]);

  useEffect(() => {
    if (!open) return;
    setSelectedKeys(
      new Set(
        preferredSessions
          .filter((session) => Boolean(session.sourcePath))
          .map(getSessionKey),
      ),
    );
    setProgress(null);
  }, [open, preferredSessions]);

  const eligibleSessions = useMemo(
    () => sessions.filter((session) => Boolean(session.sourcePath)),
    [sessions],
  );
  const visibleSessions = useMemo(() => {
    const query = sessionSearch.trim().toLowerCase();
    return eligibleSessions
      .filter((session) =>
        [
          session.title,
          session.projectName,
          session.projectDir,
          session.providerId,
        ]
          .filter(Boolean)
          .join(" ")
          .toLowerCase()
          .includes(query),
      )
      .slice(0, 200);
  }, [eligibleSessions, sessionSearch]);

  const filteredAssets = useMemo(() => {
    const query = search.trim().toLowerCase();
    return (overview?.assets ?? []).filter((asset) => {
      if (assetFilter !== "all" && !asset.kind.startsWith(assetFilter))
        return false;
      return [asset.title, asset.content, asset.project, asset.sourceLabel]
        .join(" ")
        .toLowerCase()
        .includes(query);
    });
  }, [assetFilter, overview?.assets, search]);

  const refresh = async () => {
    await refreshEvolution();
  };

  /** 确认所选增量更新：写回资产并递增版本。 */
  const confirmPending = async () => {
    if (pendingIds.size === 0 || resolving) return;
    setResolving(true);
    try {
      const outcome = await sessionsApi.confirmEvolutionUpdates([
        ...pendingIds,
      ]);
      setPendingIds(new Set());
      await refreshEvolution();
      toast.success(`已应用 ${outcome.applied} 条增量更新`);
    } catch (error) {
      toast.error(`确认失败：${extractErrorMessage(error)}`);
    } finally {
      setResolving(false);
    }
  };

  /** 拒绝所选增量更新：丢弃提议，已落地资产不变。 */
  const rejectPending = async () => {
    if (pendingIds.size === 0 || resolving) return;
    setResolving(true);
    try {
      const outcome = await sessionsApi.rejectEvolutionUpdates([...pendingIds]);
      setPendingIds(new Set());
      await refreshEvolution();
      toast.success(`已忽略 ${outcome.rejected} 条增量更新`);
    } catch (error) {
      toast.error(`操作失败：${extractErrorMessage(error)}`);
    } finally {
      setResolving(false);
    }
  };

  const evolve = async () => {
    const selected = eligibleSessions.filter((session) =>
      selectedKeys.has(getSessionKey(session)),
    );
    if (selected.length === 0) {
      toast.error("请先勾选要提炼的会话");
      return;
    }
    if (selected.length > 30) {
      toast.error("单批最多提炼 30 条会话，请缩小选择范围");
      return;
    }
    setEvolving(true);
    setProgress(null);
    try {
      const outcomes = await sessionsApi.evolveSessions(selected, setProgress);
      const changed = outcomes.reduce((sum, item) => sum + item.changed, 0);
      const failures = outcomes.filter((item) => item.error);
      const skipped = outcomes.filter(
        (item) => !item.error && item.changed === 0,
      ).length;
      toast.success(
        `提炼完成：更新 ${changed} 项资产，${skipped} 条会话无变化`,
      );
      failures.forEach((item) =>
        toast.error(`${item.sessionId}：${item.error ?? "提炼失败"}`),
      );
      await refresh();
    } catch (error) {
      toast.error(`提炼失败：${extractErrorMessage(error)}`);
    } finally {
      setEvolving(false);
    }
  };

  const ask = async () => {
    if (!question.trim() || asking) return;
    setAsking(true);
    try {
      const result = await sessionsApi.askEvolvedMemory(question, capture);
      setAnswer(result);
      if (result.captured) {
        toast.success("回答已保存到本地记忆，可在后续问题中召回");
        await refresh();
      }
    } catch (error) {
      toast.error(`经验问答失败：${extractErrorMessage(error)}`);
    } finally {
      setAsking(false);
    }
  };

  const remove = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    try {
      await sessionsApi.deleteEvolutionAsset(deleteTarget.id);
      toast.success("已删除本地记忆资产，原始会话未改变");
      setDeleteTarget(null);
      await refresh();
    } catch (error) {
      toast.error(`删除失败：${extractErrorMessage(error)}`);
    } finally {
      setDeleting(false);
    }
  };

  const enabled = Boolean(overview?.enabled && overview.modelConfigured);

  /** 记忆只有被下一次任务读到才算闭环，所以这里把「写到哪里」讲清楚。 */
  const exportMemory = async (target: MemoryExportTarget) => {
    if (exporting) return;
    if ((target === "agents" || target === "claude") && !exportDir.trim()) {
      toast.error("请先填写要写入的项目目录");
      return;
    }
    setExporting(true);
    try {
      const outcome = await sessionsApi.exportEvolvedMemory(
        target,
        target === "snapshot" || target === "skill"
          ? undefined
          : exportDir.trim(),
      );
      toast.success(`已写入${outcome.target}（${outcome.assets} 项）`, {
        description: outcome.path,
      });
      await refresh();
    } catch (error) {
      toast.error(`导出失败：${extractErrorMessage(error)}`);
    } finally {
      setExporting(false);
    }
  };

  const loadPruneCandidates = async () => {
    setPruning(true);
    try {
      const list = await sessionsApi.listPruneCandidates();
      setPruneCandidates(list);
      if (list.length === 0) {
        toast.success(
          "没有需要淘汰的记忆：低价值资产都已通过近期召回或优先级保护",
        );
      }
    } catch (error) {
      toast.error(`读取待淘汰记忆失败：${extractErrorMessage(error)}`);
    } finally {
      setPruning(false);
    }
  };

  const pruneOne = async (key: string) => {
    try {
      await sessionsApi.deleteEvolutionAsset(key);
      setPruneCandidates((current) =>
        current.filter((asset) => asset.id !== key),
      );
      await refresh();
    } catch (error) {
      toast.error(`淘汰失败：${extractErrorMessage(error)}`);
    }
  };

  return (
    <>
      <Dialog open={open} onOpenChange={onOpenChange}>
        <DialogContent
          className="h-[85vh] max-w-5xl"
          data-testid="evolution-dialog"
        >
          <DialogHeader>
            <DialogTitle className="flex items-center gap-2 pr-8">
              <BrainCircuit className="size-5 text-primary" />
              本地记忆中心
            </DialogTitle>
            <DialogDescription>
              从所选历史会话沉淀经验，再在下一次问题中召回。资产保存在本机
              SQLite，不修改原始 Agent 会话，也不会训练模型。
            </DialogDescription>
            <Button
              type="button"
              variant="ghost"
              size="icon"
              aria-label="关闭本地记忆中心"
              data-testid="evolution-dialog-close"
              onClick={() => onOpenChange(false)}
              className="absolute right-4 top-4 size-8"
            >
              <X className="size-4" />
            </Button>
          </DialogHeader>

          {overviewQuery.isLoading ? (
            <div
              className="flex min-h-64 items-center justify-center gap-2 text-sm text-muted-foreground"
              role="status"
            >
              <Loader2 className="size-4 animate-spin" />
              正在读取本地记忆资产…
            </div>
          ) : overviewQuery.isError ? (
            <div className="flex min-h-64 flex-col items-center justify-center gap-3 px-6 text-center">
              <p className="text-sm text-destructive">
                读取本地记忆失败：{extractErrorMessage(overviewQuery.error)}
              </p>
              <Button
                variant="outline"
                onClick={() => void overviewQuery.refetch()}
              >
                重试
              </Button>
            </div>
          ) : !enabled ? (
            <div className="flex min-h-64 flex-col items-center justify-center gap-3 px-6 text-center">
              <BrainCircuit className="size-10 text-muted-foreground" />
              <h3 className="font-medium">先启用本地自进化</h3>
              <p className="max-w-xl text-sm leading-6 text-muted-foreground">
                默认不调用任何模型。请配置并显式授权一个 OpenAI
                兼容端点；可使用本机
                Ollama。使用远程端点时，所选正文、问题和召回经验会发送给该端点。
              </p>
              <Button onClick={onConfigure}>
                <Settings className="size-4" />
                打开模型配置
              </Button>
            </div>
          ) : (
            <div className="grid min-h-0 flex-1 grid-cols-1 md:grid-cols-[250px_1fr]">
              <aside className="flex max-h-[38vh] min-h-0 flex-col gap-3 overflow-y-auto border-b p-4 md:max-h-none md:border-b-0 md:border-r">
                <div className="grid grid-cols-4 gap-1 md:grid-cols-2">
                  {[
                    {
                      label: "会话",
                      count: overview?.stats.sessions ?? 0,
                      filter: null,
                    },
                    {
                      label: "原子",
                      count: overview?.stats.atoms ?? 0,
                      filter: "atom" as const,
                    },
                    {
                      label: "场景",
                      count: overview?.stats.scenes ?? 0,
                      filter: "scene" as const,
                    },
                    {
                      label: "Skill",
                      count: overview?.stats.skills ?? 0,
                      filter: "skill" as const,
                    },
                    {
                      label: "建议",
                      count: overview?.stats.recommendations ?? 0,
                      filter: "recommendation" as const,
                    },
                  ].map(({ label, count, filter }) => {
                    const content = (
                      <>
                        <div className="text-lg font-semibold">{count}</div>
                        <div className="text-[11px] text-muted-foreground">
                          {label}
                        </div>
                      </>
                    );
                    if (!filter) {
                      return (
                        <div
                          key={label}
                          title="已提炼的会话数"
                          className="rounded-md bg-muted/50 p-2 text-center"
                        >
                          {content}
                        </div>
                      );
                    }
                    return (
                      <button
                        key={label}
                        type="button"
                        aria-label={`查看${label}资产（${count}）`}
                        data-testid={`evolution-stat-${filter}`}
                        onClick={() => {
                          setAssetFilter(filter);
                          setView("assets");
                        }}
                        className="rounded-md bg-muted/50 p-2 text-center transition-colors hover:bg-primary/10 hover:text-primary focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-primary"
                      >
                        {content}
                      </button>
                    );
                  })}
                </div>
                <div className="flex items-center justify-between gap-2">
                  <span className="text-xs font-medium">选择历史会话</span>
                  <div className="flex items-center gap-2">
                    <span className="text-xs text-muted-foreground">
                      {selectedKeys.size}/30
                    </span>
                    <Button
                      type="button"
                      variant="link"
                      size="sm"
                      className="h-6 px-1 text-[11px]"
                      data-testid="evolution-select-all"
                      onClick={() => {
                        const next = new Set(selectedKeys);
                        for (const session of visibleSessions) {
                          if (next.size >= 30) break;
                          next.add(getSessionKey(session));
                        }
                        setSelectedKeys(next);
                        const remaining = visibleSessions.filter(
                          (session) => !next.has(getSessionKey(session)),
                        ).length;
                        if (remaining > 0) {
                          toast.info(
                            `单批上限 30 条，已选中前 30 条，剩余 ${remaining} 条未选`,
                          );
                        }
                      }}
                      disabled={
                        visibleSessions.length === 0 || selectedKeys.size >= 30
                      }
                    >
                      全选
                    </Button>
                    <Button
                      type="button"
                      variant="link"
                      size="sm"
                      className="h-6 px-1 text-[11px]"
                      data-testid="evolution-clear-selection"
                      onClick={() => setSelectedKeys(new Set())}
                      disabled={selectedKeys.size === 0}
                    >
                      清空
                    </Button>
                  </div>
                </div>
                <div className="relative">
                  <Search className="absolute left-2 top-2 size-3.5 text-muted-foreground" />
                  <input
                    aria-label="搜索待提炼会话"
                    className="w-full rounded border bg-background py-1.5 pl-7 pr-2 text-xs"
                    placeholder="按标题或项目筛选"
                    value={sessionSearch}
                    onChange={(event) => setSessionSearch(event.target.value)}
                  />
                </div>
                <div className="min-h-0 flex-1 space-y-1 overflow-y-auto md:max-h-52">
                  {visibleSessions.map((session) => {
                    const key = getSessionKey(session);
                    return (
                      <label
                        key={key}
                        className="flex cursor-pointer items-start gap-2 rounded p-1.5 text-xs hover:bg-muted"
                      >
                        <Checkbox
                          className="mt-0.5"
                          checked={selectedKeys.has(key)}
                          onCheckedChange={(checked) =>
                            setSelectedKeys((current) => {
                              const next = new Set(current);
                              if (checked === true) {
                                if (next.size >= 30) {
                                  toast.error("单批最多提炼 30 条会话");
                                  return current;
                                }
                                next.add(key);
                              } else next.delete(key);
                              return next;
                            })
                          }
                        />
                        <span className="min-w-0">
                          <span className="line-clamp-2 break-all">
                            {session.title || session.sessionId}
                          </span>
                          <span className="text-[10px] text-muted-foreground">
                            {session.projectName || session.providerId}
                          </span>
                        </span>
                      </label>
                    );
                  })}
                  {visibleSessions.length === 0 && (
                    <p className="py-4 text-center text-xs text-muted-foreground">
                      没有匹配的会话
                    </p>
                  )}
                </div>
                <Button
                  size="sm"
                  disabled={evolving || asking}
                  onClick={() => void evolve()}
                >
                  {evolving ? (
                    <Loader2 className="size-4 animate-spin" />
                  ) : (
                    <Sparkles className="size-4" />
                  )}
                  提炼所选会话
                </Button>
                {progress && (
                  <div
                    role="status"
                    className="text-xs leading-5 text-muted-foreground"
                  >
                    <div className="mb-1 h-1 overflow-hidden rounded bg-muted">
                      <div
                        className="h-full bg-primary transition-all"
                        style={{
                          width: `${Math.round((progress.current / Math.max(progress.total, 1)) * 100)}%`,
                        }}
                      />
                    </div>
                    {progress.current}/{progress.total} · {progress.message}
                    <div className="truncate" title={progress.title}>
                      {progress.title}
                    </div>
                  </div>
                )}
                <p className="text-[11px] leading-4 text-muted-foreground">
                  提炼前会过滤系统/思考/注入正文，并对常见密钥做脱敏；这不是完整的敏感信息审查。
                </p>
              </aside>

              <section className="flex min-h-80 min-w-0 flex-col">
                <div className="flex shrink-0 gap-1 border-b px-4 py-2">
                  {(
                    [
                      ["ask", MessageSquareText, "经验问答"],
                      ["assets", Layers3, "记忆资产"],
                      ["persona", BrainCircuit, "长期画像"],
                      ["pending", GitCompareArrows, "增量确认"],
                      ["export", Database, "回流 Agent"],
                    ] as const
                  ).map(([id, Icon, label]) => (
                    <button
                      key={id}
                      type="button"
                      className={cn(
                        "flex items-center gap-1.5 rounded-md px-3 py-1.5 text-xs",
                        view === id
                          ? "bg-primary/10 text-primary"
                          : "text-muted-foreground hover:bg-muted",
                      )}
                      onClick={() => setView(id)}
                    >
                      <Icon className="size-3.5" />
                      {label}
                    </button>
                  ))}
                </div>

                {view === "ask" && (
                  <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
                    <div className="rounded-lg border bg-muted/20 p-3 text-xs leading-5 text-muted-foreground">
                      检索会综合 L1/L2、Skill 与 L3
                      长期画像。回答仅供当前问题参考；可展开证据核对来源。
                    </div>
                    <textarea
                      aria-label="经验问题"
                      className="min-h-24 w-full resize-y rounded-md border bg-background p-3 text-sm outline-none focus:ring-1 focus:ring-primary"
                      placeholder="例如：之前 Doris 部署时，什么做法已经验证有效？"
                      maxLength={4000}
                      value={question}
                      onChange={(event) => setQuestion(event.target.value)}
                    />
                    <div className="flex flex-wrap items-center justify-between gap-3">
                      <label className="flex items-center gap-2 text-xs">
                        <Checkbox
                          checked={capture}
                          onCheckedChange={(checked) =>
                            setCapture(checked === true)
                          }
                        />
                        回答后沉淀为本地经验
                      </label>
                      <Button
                        size="sm"
                        disabled={asking || evolving || !question.trim()}
                        onClick={() => void ask()}
                      >
                        {asking ? (
                          <Loader2 className="size-4 animate-spin" />
                        ) : (
                          <MessageSquareText className="size-4" />
                        )}
                        检索并回答
                      </Button>
                    </div>
                    {answer && (
                      <div className="space-y-3 border-t pt-4">
                        <div className="whitespace-pre-wrap text-sm leading-6">
                          {answer.answer}
                        </div>
                        <details className="rounded-md border p-3 text-xs">
                          <summary className="cursor-pointer font-medium">
                            本次召回 {answer.recalled.length} 条经验
                            {answer.captured ? " · 已再沉淀" : ""}
                          </summary>
                          <div className="mt-3 space-y-3">
                            {answer.recalled.map((item, index) => (
                              <div
                                key={`${item.kind}-${index}`}
                                className="border-l-2 border-primary/40 pl-3"
                              >
                                <div className="font-medium">
                                  {index + 1}. {item.title}
                                </div>
                                <div className="text-muted-foreground">
                                  {assetKindLabel(item.kind)} ·{" "}
                                  {item.sourceLabel}
                                </div>
                                <p className="mt-1 whitespace-pre-wrap leading-5">
                                  {item.content}
                                </p>
                              </div>
                            ))}
                            {answer.recalled.length === 0 && (
                              <p>
                                未检索到直接相关的记忆，请结合回答判断证据是否充分。
                              </p>
                            )}
                          </div>
                        </details>
                      </div>
                    )}
                  </div>
                )}

                {view === "assets" && (
                  <div className="min-h-0 flex-1 space-y-3 overflow-y-auto p-4">
                    <div className="flex gap-2">
                      <div className="relative min-w-0 flex-1">
                        <FileSearch className="absolute left-2.5 top-2.5 size-3.5 text-muted-foreground" />
                        <input
                          aria-label="搜索记忆资产"
                          className="w-full rounded border bg-background py-2 pl-8 pr-2 text-xs"
                          placeholder="检索已保存的记忆和 Skill"
                          value={search}
                          onChange={(event) => setSearch(event.target.value)}
                        />
                      </div>
                      <select
                        aria-label="资产类型"
                        className="rounded border bg-background px-2 text-xs"
                        value={assetFilter}
                        onChange={(event) =>
                          setAssetFilter(event.target.value as AssetFilter)
                        }
                      >
                        <option value="all">全部</option>
                        <option value="atom">L1 原子记忆</option>
                        <option value="scene">L2 场景</option>
                        <option value="skill">Skill</option>
                        <option value="recommendation">后续建议</option>
                      </select>
                    </div>
                    {filteredAssets.map((asset) => (
                      <article key={asset.id} className="rounded-lg border p-3">
                        <div className="flex items-start justify-between gap-3">
                          <div className="min-w-0">
                            <span className="mr-2 rounded bg-primary/10 px-1.5 py-0.5 text-[10px] text-primary">
                              {assetKindLabel(asset.kind)}
                            </span>
                            <span className="text-xs text-muted-foreground">
                              v{asset.version} · {asset.evidence} 个来源
                            </span>
                            <h4 className="mt-2 break-words text-sm font-medium">
                              {asset.title}
                            </h4>
                          </div>
                          <Button
                            variant="ghost"
                            size="icon"
                            aria-label={`删除 ${asset.title}`}
                            onClick={() => setDeleteTarget(asset)}
                          >
                            <Trash2 className="size-3.5" />
                          </Button>
                        </div>
                        <p className="mt-2 whitespace-pre-wrap break-words text-xs leading-5 text-muted-foreground">
                          {asset.content}
                        </p>
                        <div className="mt-2 break-all text-[11px] text-muted-foreground">
                          来源：{asset.sourceLabel}
                          {asset.project ? ` · ${asset.project}` : ""}
                          {asset.sourcePath && (
                            <div className="mt-1 font-mono text-[10px]">
                              {asset.sourcePath}
                            </div>
                          )}
                        </div>
                      </article>
                    ))}
                    {filteredAssets.length === 0 && (
                      <div className="flex min-h-40 flex-col items-center justify-center gap-2 text-sm text-muted-foreground">
                        <Database className="size-7" />
                        暂无匹配资产，请先选择会话并提炼
                      </div>
                    )}
                  </div>
                )}

                {view === "pending" && (
                  <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
                    <div className="rounded-lg border bg-muted/20 p-3 text-xs leading-5 text-muted-foreground">
                      新资产会直接沉淀；对已有记忆的
                      <b className="text-foreground">增量更新</b>与
                      <b className="text-foreground">推翻</b>
                      只会进入这里，必须你确认后才会写回。每条都带版本信息，可逐字对比前后内容。
                    </div>

                    {pendingUpdates.length > 0 && (
                      <div className="flex flex-wrap items-center gap-2 rounded-lg border px-3 py-2">
                        <span className="text-xs text-muted-foreground">
                          已选 {pendingIds.size} / {pendingUpdates.length}
                        </span>
                        <div className="flex-1" />
                        <Button
                          type="button"
                          size="sm"
                          variant="outline"
                          disabled={pendingIds.size === 0 || resolving}
                          onClick={() => void rejectPending()}
                        >
                          <XCircle className="mr-1 size-3.5" />
                          忽略所选
                        </Button>
                        <Button
                          type="button"
                          size="sm"
                          disabled={pendingIds.size === 0 || resolving}
                          onClick={() => void confirmPending()}
                        >
                          {resolving ? (
                            <Loader2 className="mr-1 size-3.5 animate-spin" />
                          ) : (
                            <CheckCircle2 className="mr-1 size-3.5" />
                          )}
                          确认并应用
                        </Button>
                      </div>
                    )}

                    {pendingUpdates.length === 0 ? (
                      <div className="rounded-lg border border-dashed py-12 text-center text-sm text-muted-foreground">
                        没有待确认的增量更新。提炼结果都是新资产时会自动沉淀。
                      </div>
                    ) : (
                      <div className="space-y-3">
                        {pendingUpdates.map((item: PendingUpdate) => {
                          const checked = pendingIds.has(item.id);
                          const isRetract = item.action === "retract";
                          return (
                            <div
                              key={item.id}
                              className="rounded-lg border p-3 text-sm"
                            >
                              <div className="flex items-start gap-3">
                                <Checkbox
                                  checked={checked}
                                  onCheckedChange={(value) => {
                                    setPendingIds((prev) => {
                                      const next = new Set(prev);
                                      if (value === true) next.add(item.id);
                                      else next.delete(item.id);
                                      return next;
                                    });
                                  }}
                                  className="mt-1"
                                />
                                <div className="min-w-0 flex-1">
                                  <div className="flex flex-wrap items-center gap-2">
                                    <span className="font-medium">
                                      {item.title}
                                    </span>
                                    <span
                                      className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                                        isRetract
                                          ? "bg-destructive/10 text-destructive"
                                          : "bg-primary/10 text-primary"
                                      }`}
                                    >
                                      {isRetract ? "推翻" : "增量更新"}
                                    </span>
                                    <span className="font-mono text-[10px] text-muted-foreground">
                                      v{item.previousVersion} → v
                                      {item.proposedVersion}
                                    </span>
                                  </div>
                                  <div className="mt-1 text-[11px] text-muted-foreground">
                                    {assetKindLabel(item.kind)} ·{" "}
                                    {item.project || "通用"} ·{" "}
                                    {item.sourceLabel}
                                  </div>

                                  {isRetract ? (
                                    <p className="mt-2 rounded bg-muted/40 p-2 text-xs leading-5 line-through opacity-70">
                                      {item.previousContent}
                                    </p>
                                  ) : (
                                    <div className="mt-2 grid gap-2 md:grid-cols-2">
                                      <div className="rounded bg-muted/40 p-2">
                                        <div className="mb-1 text-[10px] font-medium text-muted-foreground">
                                          当前 v{item.previousVersion}
                                        </div>
                                        <p className="text-xs leading-5 opacity-75">
                                          {item.previousContent || "（无）"}
                                        </p>
                                      </div>
                                      <div className="rounded bg-primary/5 p-2 ring-1 ring-primary/20">
                                        <div className="mb-1 text-[10px] font-medium text-primary">
                                          建议 v{item.proposedVersion}
                                        </div>
                                        <p className="text-xs leading-5">
                                          {item.proposedContent}
                                        </p>
                                      </div>
                                    </div>
                                  )}
                                </div>
                              </div>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </div>
                )}

                {view === "export" && (
                  <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
                    <div className="rounded-lg border bg-muted/20 p-3 text-xs leading-5 text-muted-foreground">
                      记忆只有被下一次任务读到才算闭环。这里不注入
                      prompt、不改任何 Agent 配置，
                      只把提炼结果写成它本来就会读取的文件；是否启用由你决定。
                    </div>

                    <div>
                      <label
                        className="text-xs font-medium"
                        htmlFor="memory-export-dir"
                      >
                        项目目录（写入 AGENTS.md / CLAUDE.md 时必填）
                      </label>
                      <input
                        id="memory-export-dir"
                        className="mt-1.5 w-full rounded border bg-background px-2.5 py-2 font-mono text-xs"
                        placeholder="/Users/you/projects/your-repo"
                        value={exportDir}
                        onChange={(event) => setExportDir(event.target.value)}
                      />
                      <p className="mt-1 text-[11px] text-muted-foreground">
                        只会在该目录下新建或替换 ASM-MEMORY
                        标记区块，你手写的内容保持原样。
                      </p>
                    </div>

                    <div className="grid gap-3 sm:grid-cols-2">
                      {(
                        [
                          [
                            "agents",
                            "写入 AGENTS.md",
                            "Codex / OpenCode 等会读取项目根的 AGENTS.md，下次任务直接看到这些经验。",
                          ],
                          [
                            "claude",
                            "写入 CLAUDE.md",
                            "Claude Code 读取项目根的 CLAUDE.md，适合把它当作项目记忆。",
                          ],
                          [
                            "skill",
                            "写成 Claude 技能",
                            "逐个技能落到 ~/.claude/skills/asm-*/SKILL.md，按需触发而不是常驻上下文。",
                          ],
                          [
                            "snapshot",
                            "导出本地快照",
                            "在应用数据目录生成 memory.md 与数据库副本，用于备份或交给其他工具。",
                          ],
                        ] as const
                      ).map(([target, title, desc]) => (
                        <div key={target} className="rounded-lg border p-3">
                          <h4 className="text-sm font-medium">{title}</h4>
                          <p className="mt-1 text-xs leading-5 text-muted-foreground">
                            {desc}
                          </p>
                          <Button
                            className="mt-2"
                            size="sm"
                            variant="outline"
                            disabled={exporting}
                            onClick={() => void exportMemory(target)}
                          >
                            {exporting ? (
                              <Loader2 className="size-3.5 animate-spin" />
                            ) : (
                              <FileSearch className="size-3.5" />
                            )}
                            执行
                          </Button>
                        </div>
                      ))}
                    </div>

                    <div className="rounded-lg border p-3">
                      <div className="flex items-center justify-between gap-3">
                        <div>
                          <h4 className="text-sm font-medium">
                            淘汰低价值记忆
                          </h4>
                          <p className="mt-1 text-xs text-muted-foreground">
                            只列出优先级低于 {60}{" "}
                            且一周内从未被召回、非技能类资产。命中过的记忆不会被列入。
                          </p>
                        </div>
                        <Button
                          size="sm"
                          variant="outline"
                          disabled={pruning}
                          onClick={() => void loadPruneCandidates()}
                        >
                          {pruning ? (
                            <Loader2 className="size-3.5 animate-spin" />
                          ) : (
                            <Trash2 className="size-3.5" />
                          )}
                          检查
                        </Button>
                      </div>
                      {pruneCandidates.length > 0 && (
                        <ul className="mt-3 space-y-2">
                          {pruneCandidates.map((asset) => (
                            <li
                              key={asset.id}
                              className="flex items-start justify-between gap-3 rounded border p-2 text-xs"
                            >
                              <div className="min-w-0">
                                <div className="truncate font-medium">
                                  {asset.title}
                                </div>
                                <div className="text-muted-foreground">
                                  {assetKindLabel(asset.kind)} · 优先级{" "}
                                  {asset.priority} · 从未召回
                                </div>
                              </div>
                              <Button
                                size="sm"
                                variant="ghost"
                                onClick={() => void pruneOne(asset.id)}
                              >
                                淘汰
                              </Button>
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  </div>
                )}

                {view === "persona" && (
                  <div className="min-h-0 flex-1 overflow-y-auto p-5">
                    <div className="mb-3 flex items-center gap-2 text-xs text-muted-foreground">
                      <CheckCircle2 className="size-4" />
                      仅依据最近场景整理，不推断隐私或人格
                    </div>
                    <div className="whitespace-pre-wrap rounded-lg border bg-muted/20 p-4 text-sm leading-6">
                      {overview?.stats.persona ||
                        "暂无长期画像。成功提炼至少一个有场景的会话后生成。"}
                    </div>
                    <p className="mt-3 text-xs text-muted-foreground">
                      累计经验问答：{overview?.stats.questions ?? 0} 次
                    </p>
                  </div>
                )}
              </section>
            </div>
          )}
        </DialogContent>
      </Dialog>
      <ConfirmDialog
        isOpen={Boolean(deleteTarget)}
        pending={deleting}
        title="删除本地记忆资产？"
        message={`将删除「${deleteTarget?.title ?? ""}」及其召回能力。原始 Agent 会话文件不会改变。`}
        confirmText="删除此资产"
        onConfirm={() => void remove()}
        onCancel={() => setDeleteTarget(null)}
      />
    </>
  );
}
