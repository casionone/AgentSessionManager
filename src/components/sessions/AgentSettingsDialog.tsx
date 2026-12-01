import { useCallback, useEffect, useMemo, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  Check,
  CheckCircle2,
  Cpu,
  Loader2,
  Plus,
  Settings2,
  ShieldAlert,
  Sparkles,
  Trash2,
  X,
  Zap,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { sessionsApi } from "@/lib/api/sessions";
import { extractErrorMessage } from "@/utils/errorUtils";
import type { ModelConfig, ModelSettings } from "@/types";

interface AgentSettingsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  /** 打开legacy详细配置面板（保留兼容）。 */
  onOpenAdvanced?: () => void;
}

/** 与 ModelSettingsDialog 共享预设，方便快速新增 Code Plan 等端点。 */
const PRESETS: Array<{ label: string; baseUrl: string; model: string }> = [
  {
    label: "方舟 Code Plan",
    baseUrl: "https://ark.cn-beijing.volces.com/api/coding/v3",
    model: "ark-code-latest",
  },
  {
    label: "DeepSeek",
    baseUrl: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
  },
  {
    label: "Moonshot Kimi",
    baseUrl: "https://api.moonshot.cn/v1",
    model: "moonshot-v1-8k",
  },
  {
    label: "本地 Ollama",
    baseUrl: "http://127.0.0.1:11434/v1",
    model: "qwen2.5",
  },
];

type Role = "tagging" | "evolution";

/** 遮掉 key 的中间部分，仅供展示。 */
function maskKey(key?: string): string {
  if (!key) return "未设置密钥";
  if (key.length <= 10) return `${key.slice(0, 2)}••••`;
  return `${key.slice(0, 6)}••••${key.slice(-4)}`;
}

/**
 * 统一设置面板（cc-switch 风格）。
 *
 * 与旧的 ModelSettingsDialog 表单式编辑不同，这里把「已保存的配置」当作
 * 可切换的槽位：点一下就立即把某个配置设为打标/自进化所用模型并保存，
 * 不需要编辑完再点保存。适合有多个端点、需要频繁切换的场景。
 */
export function AgentSettingsDialog({
  open,
  onOpenChange,
  onOpenAdvanced,
}: AgentSettingsDialogProps) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [settings, setSettings] = useState<ModelSettings>({ models: [] });
  const [loaded, setLoaded] = useState(false);
  const [busy, setBusy] = useState(false);
  const [testingIndex, setTestingIndex] = useState<number | null>(null);
  const [editingIndex, setEditingIndex] = useState<number | null>(null);
  const [confirmEnable, setConfirmEnable] = useState<Role | null>(null);
  /** 待授权后立刻激活的模型索引（从卡片上的用途按钮进入时设置）。 */
  const [pendingActivate, setPendingActivate] = useState<number | null>(null);

  const settingsQuery = useQuery({
    queryKey: ["modelSettings"],
    queryFn: () => sessionsApi.listModelSettings(),
    enabled: open,
    staleTime: 5_000,
  });

  useEffect(() => {
    if (settingsQuery.data && !loaded) {
      setSettings(settingsQuery.data);
      setLoaded(true);
    }
  }, [settingsQuery.data, loaded]);

  useEffect(() => {
    if (!open) {
      setLoaded(false);
      setEditingIndex(null);
      setConfirmEnable(null);
      setPendingActivate(null);
      setTestingIndex(null);
    }
  }, [open]);

  const models = useMemo(() => settings.models ?? [], [settings.models]);

  /** 立即保存并刷新（快速切换的核心）。 */
  const commit = useCallback(
    async (next: ModelSettings, successMessage: string) => {
      setBusy(true);
      try {
        await sessionsApi.saveModelSettings(next);
        setSettings(next);
        await queryClient.invalidateQueries({ queryKey: ["modelSettings"] });
        await queryClient.invalidateQueries({
          queryKey: ["evolutionOverview"],
        });
        toast.success(successMessage);
      } catch (error) {
        toast.error(
          t("sessionManager.modelSettingsSaveFailed", {
            defaultValue: "保存失败：{{error}}",
            error: extractErrorMessage(error),
          }),
        );
      } finally {
        setBusy(false);
      }
    },
    [queryClient, t],
  );

  /** 一键把某配置设为指定用途。 */
  const activate = useCallback(
    (index: number, role: Role) => {
      if (busy) return;
      const indexField =
        role === "tagging" ? "taggingModelIndex" : "evolutionModelIndex";
      const enabledField =
        role === "tagging" ? "taggingEnabled" : "evolutionEnabled";
      const already = settings[indexField] === index;

      if (already) {
        void commit(
          { ...settings, [indexField]: undefined },
          t("sessionManager.agentSettingsDeactivated", {
            defaultValue: "已取消该用途的模型选择",
          }),
        );
        return;
      }

      // 能力尚未开启时，先走与开关一致的隐私授权确认，避免绕过显式授权。
      if (!settings[enabledField]) {
        setPendingActivate(index);
        setConfirmEnable(role);
        return;
      }

      void commit(
        { ...settings, [indexField]: index },
        t("sessionManager.agentSettingsActivated", {
          defaultValue: "已切换并启用",
        }),
      );
    },
    [settings, busy, commit, t],
  );

  const toggleFeature = useCallback(
    (role: Role) => {
      if (busy) return;
      const field = role === "tagging" ? "taggingEnabled" : "evolutionEnabled";
      const enabled = Boolean(settings[field]);
      if (enabled) {
        void commit(
          { ...settings, [field]: false },
          t("sessionManager.agentSettingsDisabled", {
            defaultValue: "已关闭",
          }),
        );
      } else {
        setConfirmEnable(role);
      }
    },
    [settings, busy, commit, t],
  );

  const confirmEnableNow = useCallback(() => {
    if (!confirmEnable) return;
    const role = confirmEnable;
    const enabledField =
      role === "tagging" ? "taggingEnabled" : "evolutionEnabled";
    const indexField =
      role === "tagging" ? "taggingModelIndex" : "evolutionModelIndex";
    const targetIndex = pendingActivate;
    setConfirmEnable(null);
    setPendingActivate(null);

    void commit(
      {
        ...settings,
        [enabledField]: true,
        ...(targetIndex === null ? {} : { [indexField]: targetIndex }),
      },
      targetIndex === null
        ? t("sessionManager.agentSettingsEnabled", { defaultValue: "已开启" })
        : t("sessionManager.agentSettingsActivated", {
            defaultValue: "已切换并启用",
          }),
    );

    if (targetIndex === null && settings[indexField] === undefined) {
      toast.info(
        t("sessionManager.agentSettingsPickModelHint", {
          defaultValue: "接下来在下方卡片上点一次「打标」或「自进化」选择模型",
        }),
      );
    }
  }, [confirmEnable, pendingActivate, settings, commit, t]);

  const removeModel = useCallback(
    (index: number) => {
      if (busy) return;
      const nextModels = models.filter((_, i) => i !== index);
      const fix = (v: number | undefined) =>
        v === index ? undefined : v !== undefined && v > index ? v - 1 : v;
      void commit(
        {
          ...settings,
          models: nextModels,
          taggingModelIndex: fix(settings.taggingModelIndex),
          evolutionModelIndex: fix(settings.evolutionModelIndex),
        },
        t("sessionManager.agentSettingsRemoved", { defaultValue: "已移除" }),
      );
    },
    [busy, models, settings, commit, t],
  );

  const addModel = useCallback(
    (preset?: { label: string; baseUrl: string; model: string }) => {
      if (busy) return;
      void commit(
        {
          ...settings,
          models: [
            ...models,
            {
              name: preset?.label ?? "",
              baseUrl: preset?.baseUrl ?? "",
              model: preset?.model ?? "",
              apiKey: "",
            },
          ],
        },
        t("sessionManager.agentSettingsAdded", {
          defaultValue: "已添加，可编辑后测试",
        }),
      ).then(() => setEditingIndex(models.length));
    },
    [busy, settings, models, commit, t],
  );

  const patchModel = useCallback(
    (index: number, patch: Partial<ModelConfig>) => {
      setSettings((prev) => {
        const nextModels = [...(prev.models ?? [])];
        nextModels[index] = { ...nextModels[index], ...patch };
        return { ...prev, models: nextModels };
      });
    },
    [],
  );

  const saveInlineEdit = useCallback(() => {
    if (editingIndex === null) return;
    void commit(
      settings,
      t("sessionManager.agentSettingsUpdated", { defaultValue: "已更新" }),
    );
    setEditingIndex(null);
  }, [editingIndex, settings, commit, t]);

  const testModel = useCallback(
    async (index: number) => {
      const config = models[index];
      if (!config?.baseUrl || !config.model) return;
      setTestingIndex(index);
      try {
        const reply = await sessionsApi.pingModel(config);
        toast.success(
          t("sessionManager.modelTestOk", { defaultValue: "连接成功" }) +
            (reply ? `：${reply.slice(0, 60)}` : ""),
        );
      } catch (error) {
        toast.error(
          t("sessionManager.modelTestFailed", {
            defaultValue: "连接失败：{{error}}",
            error: extractErrorMessage(error),
          }),
        );
      } finally {
        setTestingIndex(null);
      }
    },
    [models, t],
  );

  const taggingIndex = settings.taggingModelIndex;
  const evolutionIndex = settings.evolutionModelIndex;
  const taggingActive =
    Boolean(settings.taggingEnabled) &&
    taggingIndex !== undefined &&
    models[taggingIndex] !== undefined;
  const evolutionActive =
    Boolean(settings.evolutionEnabled) &&
    evolutionIndex !== undefined &&
    models[evolutionIndex] !== undefined;

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[88vh] max-w-3xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2 pr-8">
            <Settings2 className="size-4" />
            {t("sessionManager.agentSettingsTitle", {
              defaultValue: "设置",
            })}
          </DialogTitle>
          <DialogDescription>
            {t("sessionManager.agentSettingsDesc", {
              defaultValue:
                "集中管理模型端点与能力开关。点击卡片即可切换当前使用的模型，立即生效。",
            })}
          </DialogDescription>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="关闭设置"
            data-testid="agent-settings-dialog-close"
            onClick={() => onOpenChange(false)}
            className="absolute right-4 top-4 size-8"
          >
            <X className="size-4" />
          </Button>
        </DialogHeader>

        <div className="space-y-5 px-6 py-2">
          <div className="rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-sm text-amber-700 dark:text-amber-300">
            <div className="flex items-start gap-2">
              <ShieldAlert className="mt-0.5 size-4 shrink-0" />
              <span>
                {t("sessionManager.modelPrivacyNote", {
                  defaultValue:
                    "语义打标与自进化默认关闭。启用后，只有主动打标、提炼或问答时才调用模型；远程端点会收到所选会话正文或问题与召回经验。记忆资产只保存在本机。",
                })}
              </span>
            </div>
          </div>

          {/* 能力开关：状态总览 */}
          <div className="grid gap-3 sm:grid-cols-2">
            <button
              type="button"
              disabled={busy}
              onClick={() => toggleFeature("tagging")}
              className={`flex items-center gap-3 rounded-lg border p-3 text-left transition-colors ${
                taggingActive
                  ? "border-emerald-500/50 bg-emerald-500/10"
                  : "border-border hover:bg-muted/50"
              }`}
            >
              <Zap
                className={`size-5 shrink-0 ${taggingActive ? "text-emerald-500" : "text-muted-foreground"}`}
              />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2 text-sm font-medium">
                  {t("sessionManager.agentSettingsTagging", {
                    defaultValue: "语义打标",
                  })}
                  {taggingActive && (
                    <Check className="size-3.5 text-emerald-500" />
                  )}
                </div>
                <div className="truncate text-xs text-muted-foreground">
                  {taggingActive && models[taggingIndex!]
                    ? `${models[taggingIndex!].name || models[taggingIndex!].model} · ${models[taggingIndex!].model}`
                    : t("sessionManager.agentSettingsNotActive", {
                        defaultValue: "未启用",
                      })}
                </div>
              </div>
            </button>

            <button
              type="button"
              disabled={busy}
              onClick={() => toggleFeature("evolution")}
              className={`flex items-center gap-3 rounded-lg border p-3 text-left transition-colors ${
                evolutionActive
                  ? "border-violet-500/50 bg-violet-500/10"
                  : "border-border hover:bg-muted/50"
              }`}
            >
              <Sparkles
                className={`size-5 shrink-0 ${evolutionActive ? "text-violet-500" : "text-muted-foreground"}`}
              />
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2 text-sm font-medium">
                  {t("sessionManager.agentSettingsEvolution", {
                    defaultValue: "本地自进化",
                  })}
                  {evolutionActive && (
                    <Check className="size-3.5 text-violet-500" />
                  )}
                </div>
                <div className="truncate text-xs text-muted-foreground">
                  {evolutionActive && models[evolutionIndex!]
                    ? `${models[evolutionIndex!].name || models[evolutionIndex!].model} · ${models[evolutionIndex!].model}`
                    : t("sessionManager.agentSettingsNotActive", {
                        defaultValue: "未启用",
                      })}
                </div>
              </div>
            </button>
          </div>

          {/* 配置卡片列表 */}
          <div className="space-y-2">
            <div className="flex items-center justify-between">
              <h3 className="text-sm font-medium">
                {t("sessionManager.agentSettingsProfiles", {
                  defaultValue: "模型配置",
                })}
              </h3>
              <span className="text-xs text-muted-foreground">
                {models.length}
              </span>
            </div>

            {models.length === 0 && (
              <p className="rounded-lg border border-dashed p-6 text-center text-sm text-muted-foreground">
                {t("sessionManager.modelEmpty", {
                  defaultValue: "还没有模型配置，请从下方预设添加。",
                })}
              </p>
            )}

            {models.map((model, index) => {
              const isTagging =
                taggingIndex === index && settings.taggingEnabled;
              const isEvolution =
                evolutionIndex === index && settings.evolutionEnabled;
              const isEditing = editingIndex === index;
              return (
                <div
                  key={index}
                  className={`rounded-lg border p-3 transition-colors ${
                    isTagging || isEvolution
                      ? "border-primary/50 bg-primary/5"
                      : "border-border"
                  }`}
                >
                  <div className="flex items-start gap-3">
                    <div className="mt-0.5 flex size-9 shrink-0 items-center justify-center rounded-md bg-muted">
                      <Cpu className="size-4 text-muted-foreground" />
                    </div>
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <strong className="truncate text-sm">
                          {model.name || model.model || "未命名"}
                        </strong>
                        {isTagging && (
                          <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] font-medium text-emerald-600 dark:text-emerald-400">
                            {t("sessionManager.agentSettingsTagBadge", {
                              defaultValue: "打标中",
                            })}
                          </span>
                        )}
                        {isEvolution && (
                          <span className="rounded bg-violet-500/15 px-1.5 py-0.5 text-[10px] font-medium text-violet-600 dark:text-violet-400">
                            {t("sessionManager.agentSettingsEvoBadge", {
                              defaultValue: "自进化",
                            })}
                          </span>
                        )}
                      </div>
                      <div className="mt-0.5 truncate text-xs text-muted-foreground">
                        {model.model} · {model.baseUrl}
                      </div>
                      <div className="mt-0.5 text-xs text-muted-foreground">
                        {maskKey(model.apiKey)}
                        {model.temperature !== undefined &&
                          ` · temperature=${model.temperature}`}
                      </div>
                    </div>
                    <div className="flex shrink-0 flex-wrap justify-end gap-1">
                      <Button
                        type="button"
                        variant={isTagging ? "default" : "outline"}
                        size="sm"
                        disabled={busy}
                        onClick={() => activate(index, "tagging")}
                        title={t("sessionManager.agentSettingsUseTagging", {
                          defaultValue: "用此配置打标",
                        })}
                      >
                        <Zap className="size-3.5" />
                        {t("sessionManager.agentSettingsTagging", {
                          defaultValue: "打标",
                        })}
                      </Button>
                      <Button
                        type="button"
                        variant={isEvolution ? "default" : "outline"}
                        size="sm"
                        disabled={busy}
                        onClick={() => activate(index, "evolution")}
                        title={t("sessionManager.agentSettingsUseEvolution", {
                          defaultValue: "用此配置自进化",
                        })}
                      >
                        <Sparkles className="size-3.5" />
                        {t("sessionManager.agentSettingsEvolution", {
                          defaultValue: "自进化",
                        })}
                      </Button>
                    </div>
                  </div>

                  <div className="mt-2 flex flex-wrap items-center gap-1 border-t pt-2">
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={
                        testingIndex === index || !model.baseUrl || !model.model
                      }
                      onClick={() => void testModel(index)}
                    >
                      {testingIndex === index ? (
                        <Loader2 className="size-3.5 animate-spin" />
                      ) : (
                        <CheckCircle2 className="size-3.5" />
                      )}
                      {t("sessionManager.modelTest", { defaultValue: "测试" })}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => setEditingIndex(isEditing ? null : index)}
                    >
                      {t("sessionManager.agentSettingsEdit", {
                        defaultValue: "编辑",
                      })}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="text-destructive"
                      disabled={busy}
                      onClick={() => removeModel(index)}
                    >
                      <Trash2 className="size-3.5" />
                    </Button>
                  </div>

                  {isEditing && (
                    <div className="mt-3 grid gap-2 rounded-md bg-muted/40 p-3 sm:grid-cols-2">
                      <label className="space-y-1 text-xs">
                        <span>
                          {t("sessionManager.modelName", {
                            defaultValue: "名称",
                          })}
                        </span>
                        <input
                          className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                          value={model.name ?? ""}
                          onChange={(e) =>
                            patchModel(index, { name: e.target.value })
                          }
                        />
                      </label>
                      <label className="space-y-1 text-xs">
                        <span>
                          {t("sessionManager.modelId", {
                            defaultValue: "模型名",
                          })}
                        </span>
                        <input
                          className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                          value={model.model}
                          onChange={(e) =>
                            patchModel(index, { model: e.target.value })
                          }
                        />
                      </label>
                      <label className="space-y-1 text-xs sm:col-span-2">
                        <span>Base URL</span>
                        <input
                          className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                          value={model.baseUrl}
                          onChange={(e) =>
                            patchModel(index, { baseUrl: e.target.value })
                          }
                        />
                      </label>
                      <label className="space-y-1 text-xs sm:col-span-2">
                        <span>API Key</span>
                        <input
                          type="password"
                          className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                          value={model.apiKey ?? ""}
                          onChange={(e) =>
                            patchModel(index, { apiKey: e.target.value })
                          }
                        />
                      </label>
                      <label className="space-y-1 text-xs">
                        <span>
                          {t("sessionManager.agentSettingsTemperature", {
                            defaultValue: "温度（留空=服务端默认，推荐）",
                          })}
                        </span>
                        <input
                          type="number"
                          step="0.1"
                          min="0"
                          max="2"
                          className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                          value={model.temperature ?? ""}
                          placeholder="留空"
                          onChange={(e) =>
                            patchModel(index, {
                              temperature:
                                e.target.value === ""
                                  ? undefined
                                  : Number(e.target.value),
                            })
                          }
                        />
                      </label>
                      <div className="flex items-end sm:col-span-2">
                        <Button
                          type="button"
                          size="sm"
                          disabled={busy}
                          onClick={saveInlineEdit}
                        >
                          {t("sessionManager.agentSettingsSaveEdit", {
                            defaultValue: "保存修改",
                          })}
                        </Button>
                      </div>
                    </div>
                  )}
                </div>
              );
            })}

            <div className="flex flex-wrap items-center gap-2 pt-1">
              <span className="text-xs text-muted-foreground">
                {t("sessionManager.modelPresets", {
                  defaultValue: "快速添加：",
                })}
              </span>
              {PRESETS.map((preset) => (
                <Button
                  key={preset.label}
                  type="button"
                  variant="outline"
                  size="sm"
                  disabled={busy}
                  onClick={() => addModel(preset)}
                >
                  <Plus className="size-3.5" />
                  {preset.label}
                </Button>
              ))}
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={busy}
                onClick={() => addModel()}
              >
                {t("sessionManager.modelCustom", { defaultValue: "自定义" })}
              </Button>
            </div>
          </div>

          {confirmEnable && (
            <div className="rounded-md border border-destructive/40 bg-destructive/10 p-3 text-sm">
              <p className="font-medium">
                {confirmEnable === "tagging"
                  ? t("sessionManager.modelAuthorizeTitle", {
                      defaultValue: "确认开启语义打标？",
                    })
                  : "确认开启本地自进化？"}
              </p>
              <p className="mt-1 text-muted-foreground">
                {confirmEnable === "tagging"
                  ? "开启后，你主动打标的会话正文会发送到所选模型端点进行分类。请确认端点可信。"
                  : "开启后，你主动提炼的会话正文，以及问答中的问题和召回经验，会发送到所选模型端点。常见凭据会先正则脱敏，但不能替代人工审查。"}
              </p>
              <div className="mt-2 flex gap-2">
                <Button type="button" size="sm" onClick={confirmEnableNow}>
                  {t("sessionManager.modelAuthorizeConfirm", {
                    defaultValue: "我已知晓，开启",
                  })}
                </Button>
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setConfirmEnable(null);
                    setPendingActivate(null);
                  }}
                >
                  {t("sessionManager.modelAuthorizeCancel", {
                    defaultValue: "取消",
                  })}
                </Button>
              </div>
            </div>
          )}
        </div>

        {onOpenAdvanced && (
          <div className="flex justify-end border-t px-6 py-3">
            <Button
              type="button"
              variant="link"
              size="sm"
              onClick={() => {
                onOpenChange(false);
                onOpenAdvanced();
              }}
            >
              {t("sessionManager.agentSettingsAdvanced", {
                defaultValue: "打开详细配置",
              })}
            </Button>
          </div>
        )}
      </DialogContent>
    </Dialog>
  );
}
