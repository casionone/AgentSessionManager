import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  AlertTriangle,
  CheckCircle2,
  Compass,
  Loader2,
  Plus,
  Radar,
  Trash2,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { sessionsApi } from "@/lib/api/sessions";
import { cn } from "@/lib/utils";
import { extractErrorMessage } from "@/utils/errorUtils";
import type { CustomSource, CustomSourceLayout, ProbeReport } from "@/types";

interface CustomSourceDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 保存或移除源后通知上层重新扫描会话。 */
  onChanged: () => void;
}

const LAYOUT_LABELS: Record<CustomSourceLayout, string> = {
  json_files: "JSON 会话文件",
  jsonl_files: "JSONL 消息流",
  sqlite: "SQLite 数据库",
};

export function CustomSourceDialog({
  open,
  onOpenChange,
  onChanged,
}: CustomSourceDialogProps) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [input, setInput] = useState("");
  const [componentName, setComponentName] = useState("");
  const [report, setReport] = useState<ProbeReport | null>(null);
  const [probing, setProbing] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const sourcesQuery = useQuery({
    queryKey: ["customSources"],
    queryFn: () => sessionsApi.listCustomSources(),
    enabled: open,
    staleTime: 10_000,
  });
  const sources = sourcesQuery.data?.sources ?? [];

  useEffect(() => {
    if (!open) {
      setError(null);
      setReport(null);
      setProbing(false);
      setSaving(false);
    }
  }, [open]);

  const refresh = useCallback(async () => {
    await queryClient.invalidateQueries({ queryKey: ["customSources"] });
    onChanged();
  }, [onChanged, queryClient]);

  const handleProbe = useCallback(async () => {
    if (!input.trim() || probing) return;
    setProbing(true);
    setError(null);
    setReport(null);
    try {
      const result = await sessionsApi.probeAgentSource(
        input.trim(),
        componentName.trim() || undefined,
      );
      setReport(result);
      if (!result.viable) {
        const detail = result.notes.filter(Boolean).join("；");
        setError(
          `${t("sessionManager.probeNotViable", {
            defaultValue: "未能识别出可读取的消息，请核对下方字段映射",
          })}${detail ? `：${detail}` : ""}`,
        );
      }
    } catch (cause) {
      setError(extractErrorMessage(cause));
    } finally {
      setProbing(false);
    }
  }, [componentName, input, probing, t]);

  const handleSave = useCallback(async () => {
    if (!report || saving) return;
    setSaving(true);
    setError(null);
    const source: CustomSource = {
      id: report.suggestedId,
      name: report.suggestedName,
      root: report.path,
      layout: report.layout,
      fields: report.fields,
      sqlite: report.sqlite ?? null,
      confidence: report.confidence,
      enabled: true,
    };
    try {
      await sessionsApi.saveCustomSource(source);
      toast.success(
        t("sessionManager.customSourceSaved", {
          defaultValue: "已添加自定义 Agent：{{name}}",
          name: source.name,
        }),
      );
      setReport(null);
      setInput("");
      setComponentName("");
      await refresh();
    } catch (cause) {
      setError(extractErrorMessage(cause));
    } finally {
      setSaving(false);
    }
  }, [refresh, report, saving, t]);

  const handleToggle = useCallback(
    async (source: CustomSource) => {
      try {
        await sessionsApi.saveCustomSource({
          ...source,
          enabled: !source.enabled,
        });
        await refresh();
      } catch (cause) {
        setError(extractErrorMessage(cause));
      }
    },
    [refresh],
  );

  const handleRemove = useCallback(
    async (source: CustomSource) => {
      try {
        await sessionsApi.removeCustomSource(source.id);
        await refresh();
      } catch (cause) {
        setError(extractErrorMessage(cause));
      }
    },
    [refresh],
  );

  const updateField = (
    key: keyof NonNullable<ProbeReport["fields"]>,
    value: string,
  ) => {
    setReport((current) =>
      current
        ? {
            ...current,
            fields: { ...current.fields, [key]: value.trim() || null },
          }
        : current,
    );
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-2xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Radar className="size-4 text-fg-2" />
            {t("sessionManager.exploreAgentTitle", {
              defaultValue: "探索第三方 Agent",
            })}
          </DialogTitle>
          <DialogDescription>
            {t("sessionManager.exploreAgentDescription", {
              defaultValue:
                "输入组件名、本机安装路径或代码仓库地址，探测其会话数据并以只读方式接入。探测不会修改原工具的任何文件。",
            })}
          </DialogDescription>
        </DialogHeader>

        <div className="asm-custom-source-body">
          {error && (
            <div
              role="alert"
              className="flex items-start gap-2 rounded-lg border border-danger/35 bg-danger/10 px-3 py-2 text-xs text-danger-text"
            >
              <AlertTriangle className="mt-0.5 size-3.5 shrink-0" />
              <span className="min-w-0 break-words">{error}</span>
            </div>
          )}

          <section className="asm-custom-source-section">
            <h3 className="asm-custom-source-heading">
              {t("sessionManager.exploreProbeTitle", {
                defaultValue: "探测新来源",
              })}
            </h3>
            <label className="asm-custom-source-label">
              {t("sessionManager.exploreComponentName", {
                defaultValue: "组件名称（可选）",
              })}
              <input
                className="asm-custom-source-input"
                value={componentName}
                placeholder="例如 My Agent"
                onChange={(event) => setComponentName(event.target.value)}
              />
            </label>
            <label className="asm-custom-source-label">
              {t("sessionManager.explorePath", {
                defaultValue: "安装路径 / 代码地址（优先填写本机路径）",
              })}
              <input
                className="asm-custom-source-input"
                value={input}
                placeholder="/Users/me/.my-agent  或  https://github.com/org/my-agent"
                onChange={(event) => setInput(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") void handleProbe();
                }}
              />
            </label>
            <div className="flex items-center gap-2">
              <Button
                variant="neutral"
                size="compact"
                disabled={!input.trim() || probing}
                onClick={() => void handleProbe()}
              >
                {probing ? (
                  <Loader2 className="size-3.5 animate-spin" />
                ) : (
                  <Compass className="size-3.5" />
                )}
                {t("sessionManager.exploreProbeButton", {
                  defaultValue: "探测",
                })}
              </Button>
              <span className="text-xs text-fg-3">
                {t("sessionManager.exploreProbeHint", {
                  defaultValue: "仅支持本机 JSON / JSONL / SQLite 数据",
                })}
              </span>
            </div>
          </section>

          {report && (
            <section className="asm-custom-source-section">
              <h3 className="asm-custom-source-heading">
                {t("sessionManager.exploreResultTitle", {
                  defaultValue: "探测结果",
                })}
              </h3>
              <div className="asm-custom-source-result">
                <div className="flex flex-wrap items-center gap-2 text-xs text-fg-2">
                  <span
                    className={cn(
                      "inline-flex items-center gap-1 rounded-full px-2 py-0.5",
                      report.viable
                        ? "bg-success/10 text-success-text"
                        : "bg-warning-soft text-warning-text",
                    )}
                  >
                    {report.viable ? (
                      <CheckCircle2 className="size-3" />
                    ) : (
                      <AlertTriangle className="size-3" />
                    )}
                    {t("sessionManager.exploreConfidence", {
                      defaultValue: "置信度 {{value}}%",
                      value: report.confidence,
                    })}
                  </span>
                  <span>
                    {t("sessionManager.exploreSamples", {
                      defaultValue: "样本 {{count}} 个，消息 {{messages}} 条",
                      count: report.sampleCount,
                      messages: report.messageCount,
                    })}
                  </span>
                  <span>{LAYOUT_LABELS[report.layout]}</span>
                </div>
                <label className="asm-custom-source-label">
                  {t("sessionManager.exploreName", {
                    defaultValue: "显示名称",
                  })}
                  <input
                    className="asm-custom-source-input"
                    value={report.suggestedName}
                    onChange={(event) =>
                      setReport({
                        ...report,
                        suggestedName: event.target.value,
                      })
                    }
                  />
                </label>
                <label className="asm-custom-source-label">
                  {t("sessionManager.exploreId", {
                    defaultValue: "标识（英文 / 数字 / 连字符）",
                  })}
                  <input
                    className="asm-custom-source-input"
                    value={report.suggestedId}
                    onChange={(event) =>
                      setReport({ ...report, suggestedId: event.target.value })
                    }
                  />
                </label>
                <div className="asm-custom-source-grid">
                  <label className="asm-custom-source-label">
                    {t("sessionManager.exploreRoleField", {
                      defaultValue: "角色字段",
                    })}
                    <input
                      className="asm-custom-source-input"
                      value={report.fields.role ?? ""}
                      placeholder="role"
                      onChange={(event) =>
                        updateField("role", event.target.value)
                      }
                    />
                  </label>
                  <label className="asm-custom-source-label">
                    {t("sessionManager.exploreContentField", {
                      defaultValue: "正文字段",
                    })}
                    <input
                      className="asm-custom-source-input"
                      value={report.fields.content ?? ""}
                      placeholder="content"
                      onChange={(event) =>
                        updateField("content", event.target.value)
                      }
                    />
                  </label>
                  <label className="asm-custom-source-label">
                    {t("sessionManager.exploreTimeField", {
                      defaultValue: "时间字段",
                    })}
                    <input
                      className="asm-custom-source-input"
                      value={report.fields.timestamp ?? ""}
                      placeholder="timestamp"
                      onChange={(event) =>
                        updateField("timestamp", event.target.value)
                      }
                    />
                  </label>
                  {report.layout === "json_files" && (
                    <label className="asm-custom-source-label">
                      {t("sessionManager.exploreMessagesKey", {
                        defaultValue: "消息数组键",
                      })}
                      <input
                        className="asm-custom-source-input"
                        value={report.fields.messagesKey ?? ""}
                        placeholder="messages"
                        onChange={(event) =>
                          updateField("messagesKey", event.target.value)
                        }
                      />
                    </label>
                  )}
                </div>
                {report.notes.length > 0 && (
                  <ul className="asm-custom-source-notes">
                    {report.notes.map((note, index) => (
                      <li key={`${index}-${note}`}>· {note}</li>
                    ))}
                  </ul>
                )}
                <div className="flex items-center gap-2">
                  <Button
                    variant="default"
                    size="compact"
                    disabled={
                      saving ||
                      !report.suggestedName.trim() ||
                      !report.suggestedId.trim()
                    }
                    onClick={() => void handleSave()}
                  >
                    {saving ? (
                      <Loader2 className="size-3.5 animate-spin" />
                    ) : (
                      <Plus className="size-3.5" />
                    )}
                    {t("sessionManager.exploreSaveButton", {
                      defaultValue: "添加为只读来源",
                    })}
                  </Button>
                  <span className="text-xs text-fg-3">
                    {t("sessionManager.exploreReadOnlyHint", {
                      defaultValue: "添加后仅可浏览与检索，不支持删除",
                    })}
                  </span>
                </div>
              </div>
            </section>
          )}

          <section className="asm-custom-source-section">
            <h3 className="asm-custom-source-heading">
              {t("sessionManager.exploreSavedTitle", {
                defaultValue: "已添加的来源",
              })}
            </h3>
            {sources.length === 0 ? (
              <p className="text-xs text-fg-3">
                {t("sessionManager.exploreNoSources", {
                  defaultValue: "暂无自定义来源",
                })}
              </p>
            ) : (
              <ul className="asm-custom-source-list">
                {sources.map((source) => (
                  <li key={source.id} className="asm-custom-source-item">
                    <Checkbox
                      checked={source.enabled}
                      aria-label={t("sessionManager.exploreToggleSource", {
                        defaultValue: "启用 {{name}}",
                        name: source.name,
                      })}
                      onCheckedChange={() => void handleToggle(source)}
                    />
                    <div className="min-w-0 flex-1">
                      <div className="truncate text-xs font-medium text-fg-1">
                        {source.name}
                        <span className="ml-2 font-normal text-fg-3">
                          #{source.id}
                        </span>
                      </div>
                      <div
                        className="truncate text-xs text-fg-3"
                        title={source.root}
                      >
                        {LAYOUT_LABELS[source.layout]} · {source.root}
                      </div>
                    </div>
                    <Button
                      variant="ghost"
                      size="icon-compact"
                      aria-label={t("sessionManager.exploreRemoveSource", {
                        defaultValue: "移除 {{name}}",
                        name: source.name,
                      })}
                      onClick={() => void handleRemove(source)}
                    >
                      <Trash2 className="size-3.5" />
                    </Button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>

        <DialogFooter>
          <Button
            variant="outline"
            size="sm"
            onClick={() => onOpenChange(false)}
          >
            {t("common.close", { defaultValue: "关闭" })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
