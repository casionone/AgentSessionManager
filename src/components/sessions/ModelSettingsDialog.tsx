import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { toast } from "sonner";
import {
  AlertTriangle,
  CheckCircle2,
  Loader2,
  Plus,
  ShieldAlert,
  Trash2,
  X,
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
import { extractErrorMessage } from "@/utils/errorUtils";
import type { ModelConfig, ModelSettings } from "@/types";

interface ModelSettingsDialogProps {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}

/** 常用模型预设：一键填入 base_url 与默认模型名。 */
const PRESETS: Array<{ label: string; baseUrl: string; model: string }> = [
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
    label: "智谱 GLM",
    baseUrl: "https://open.bigmodel.cn/api/paas/v4",
    model: "glm-4-flash",
  },
  {
    label: "通义千问",
    baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
    model: "qwen-plus",
  },
  {
    label: "OpenAI",
    baseUrl: "https://api.openai.com/v1",
    model: "gpt-4o-mini",
  },
  {
    label: "本地 Ollama",
    baseUrl: "http://127.0.0.1:11434/v1",
    model: "qwen2.5",
  },
];

export function ModelSettingsDialog({
  open,
  onOpenChange,
}: ModelSettingsDialogProps) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const [settings, setSettings] = useState<ModelSettings>({ models: [] });
  const [loaded, setLoaded] = useState(false);
  const [saving, setSaving] = useState(false);
  const [testingIndex, setTestingIndex] = useState<number | null>(null);
  const [authorizeTarget, setAuthorizeTarget] = useState<
    "tagging" | "evolution" | null
  >(null);

  const settingsQuery = useQuery({
    queryKey: ["modelSettings"],
    queryFn: () => sessionsApi.listModelSettings(),
    enabled: open,
    staleTime: 10_000,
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
      setTestingIndex(null);
      setAuthorizeTarget(null);
    }
  }, [open]);

  const models = settings.models ?? [];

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

  const addModel = useCallback(
    (preset?: { label: string; baseUrl: string; model: string }) => {
      setSettings((prev) => ({
        ...prev,
        models: [
          ...(prev.models ?? []),
          {
            name: preset?.label ?? "",
            baseUrl: preset?.baseUrl ?? "",
            model: preset?.model ?? "",
            apiKey: "",
          },
        ],
      }));
    },
    [],
  );

  const removeModel = useCallback((index: number) => {
    setSettings((prev) => {
      const nextModels = (prev.models ?? []).filter((_, i) => i !== index);
      return {
        ...prev,
        models: nextModels,
        taggingModelIndex:
          prev.taggingModelIndex === index
            ? undefined
            : prev.taggingModelIndex !== undefined &&
                prev.taggingModelIndex > index
              ? prev.taggingModelIndex - 1
              : prev.taggingModelIndex,
        evolutionModelIndex:
          prev.evolutionModelIndex === index
            ? undefined
            : prev.evolutionModelIndex !== undefined &&
                prev.evolutionModelIndex > index
              ? prev.evolutionModelIndex - 1
              : prev.evolutionModelIndex,
      };
    });
  }, []);

  const handleTest = useCallback(
    async (index: number) => {
      const config = models[index];
      setTestingIndex(index);
      try {
        await sessionsApi.pingModel(config);
        toast.success(
          t("sessionManager.modelTestOk", { defaultValue: "连接成功" }),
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

  const requestEnableFeature = useCallback(
    (feature: "tagging" | "evolution", checked: boolean) => {
      if (checked) {
        // 两项能力独立授权，且必须保存配置后才生效。
        setAuthorizeTarget(feature);
      } else {
        setSettings((prev) => ({
          ...prev,
          ...(feature === "tagging"
            ? { taggingEnabled: false }
            : { evolutionEnabled: false }),
        }));
      }
    },
    [],
  );

  const handleSave = useCallback(async () => {
    setSaving(true);
    try {
      await sessionsApi.saveModelSettings(settings);
      await queryClient.invalidateQueries({ queryKey: ["modelSettings"] });
      await queryClient.invalidateQueries({ queryKey: ["evolutionOverview"] });
      toast.success(
        t("sessionManager.modelSettingsSaved", {
          defaultValue: "模型配置已保存",
        }),
      );
      onOpenChange(false);
    } catch (error) {
      toast.error(
        t("sessionManager.modelSettingsSaveFailed", {
          defaultValue: "保存失败：{{error}}",
          error: extractErrorMessage(error),
        }),
      );
    } finally {
      setSaving(false);
    }
  }, [settings, queryClient, onOpenChange, t]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-h-[85vh] max-w-2xl overflow-y-auto">
        <DialogHeader>
          <DialogTitle className="pr-8">
            {t("sessionManager.modelSettingsTitle", {
              defaultValue: "模型配置",
            })}
          </DialogTitle>
          <DialogDescription>
            {t("sessionManager.modelSettingsDesc", {
              defaultValue:
                "配置用于语义打标和本地自进化的 OpenAI 兼容模型。两项能力分别授权，均默认关闭。",
            })}
          </DialogDescription>
          <Button
            type="button"
            variant="ghost"
            size="icon"
            aria-label="关闭模型配置"
            data-testid="model-settings-dialog-close"
            onClick={() => onOpenChange(false)}
            className="absolute right-4 top-4 size-8"
          >
            <X className="size-4" />
          </Button>
        </DialogHeader>

        <div className="space-y-4 px-6 py-2">
          <div className="rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-sm text-amber-700 dark:text-amber-300">
            <div className="flex items-start gap-2">
              <ShieldAlert className="mt-0.5 size-4 shrink-0" />
              <span>
                {t("sessionManager.modelPrivacyNote", {
                  defaultValue:
                    "语义打标与自进化默认关闭。启用后，只有主动打标、提炼或问答时才调用模型；远程端点会收到所选会话正文或问题与召回经验。记忆资产只保存在本机，建议使用本地 Ollama 或可信内网模型。",
                })}
              </span>
            </div>
          </div>

          <div className="flex flex-wrap gap-2">
            <span className="self-center text-xs text-muted-foreground">
              {t("sessionManager.modelPresets", { defaultValue: "快速添加：" })}
            </span>
            {PRESETS.map((preset) => (
              <Button
                key={preset.label}
                type="button"
                variant="outline"
                size="sm"
                onClick={() => addModel(preset)}
              >
                + {preset.label}
              </Button>
            ))}
            <Button
              type="button"
              variant="ghost"
              size="sm"
              onClick={() => addModel()}
            >
              <Plus className="size-3.5" />
              {t("sessionManager.modelCustom", { defaultValue: "自定义" })}
            </Button>
          </div>

          {models.length === 0 && (
            <p className="py-6 text-center text-sm text-muted-foreground">
              {t("sessionManager.modelEmpty", {
                defaultValue: "还没有模型配置，请从上方预设添加或自定义。",
              })}
            </p>
          )}

          {models.map((model, index) => (
            <div key={index} className="space-y-3 rounded-lg border p-3">
              <div className="flex items-center justify-between">
                <strong className="text-sm">
                  {model.name ||
                    t("sessionManager.modelUntitled", {
                      defaultValue: "未命名模型",
                    })}
                </strong>
                <div className="flex gap-1">
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    disabled={
                      testingIndex === index || !model.baseUrl || !model.model
                    }
                    onClick={() => void handleTest(index)}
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
                    size="icon"
                    aria-label={t("sessionManager.modelRemove", {
                      defaultValue: "移除模型",
                    })}
                    onClick={() => removeModel(index)}
                  >
                    <Trash2 className="size-3.5" />
                  </Button>
                </div>
              </div>
              <div className="grid grid-cols-2 gap-2">
                <label className="space-y-1 text-xs">
                  <span>
                    {t("sessionManager.modelName", { defaultValue: "名称" })}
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
                    {t("sessionManager.modelId", { defaultValue: "模型名" })}
                  </span>
                  <input
                    className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                    value={model.model}
                    placeholder="deepseek-chat"
                    onChange={(e) =>
                      patchModel(index, { model: e.target.value })
                    }
                  />
                </label>
              </div>
              <label className="block space-y-1 text-xs">
                <span>Base URL</span>
                <input
                  className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                  value={model.baseUrl}
                  placeholder="https://api.deepseek.com/v1"
                  onChange={(e) =>
                    patchModel(index, { baseUrl: e.target.value })
                  }
                />
              </label>
              <label className="block space-y-1 text-xs">
                <span>API Key</span>
                <input
                  type="password"
                  className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                  value={model.apiKey ?? ""}
                  placeholder={t("sessionManager.modelApiKeyHint", {
                    defaultValue: "本地模型可留空",
                  })}
                  onChange={(e) =>
                    patchModel(index, { apiKey: e.target.value })
                  }
                />
              </label>
              <label className="block space-y-1 text-xs">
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
                  placeholder={t(
                    "sessionManager.agentSettingsTemperatureHint",
                    {
                      defaultValue: "留空",
                    },
                  )}
                  onChange={(e) =>
                    patchModel(index, {
                      temperature:
                        e.target.value === ""
                          ? undefined
                          : Number(e.target.value),
                    })
                  }
                />
                <span className="block text-muted-foreground">
                  {t("sessionManager.agentSettingsTemperatureNote", {
                    defaultValue:
                      "Code Plan 类端点会路由到不同后端，留空可避开 temperature 约束导致的 400。",
                  })}
                </span>
              </label>
            </div>
          ))}

          <div className="space-y-3 rounded-lg border p-3">
            <label className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={Boolean(settings.taggingEnabled)}
                onCheckedChange={(checked) =>
                  requestEnableFeature("tagging", checked === true)
                }
              />
              <span>
                {t("sessionManager.modelEnableTagging", {
                  defaultValue: "启用语义打标（会话内容将发送给所选模型）",
                })}
              </span>
            </label>
            {settings.taggingEnabled && (
              <label className="block space-y-1 text-xs">
                <span>
                  {t("sessionManager.modelTaggingModel", {
                    defaultValue: "打标使用模型",
                  })}
                </span>
                <select
                  className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                  value={settings.taggingModelIndex ?? ""}
                  onChange={(e) =>
                    setSettings((prev) => ({
                      ...prev,
                      taggingModelIndex:
                        e.target.value === ""
                          ? undefined
                          : Number(e.target.value),
                    }))
                  }
                >
                  <option value="">
                    {t("sessionManager.modelSelectPlaceholder", {
                      defaultValue: "请选择",
                    })}
                  </option>
                  {models.map((model, index) => (
                    <option key={index} value={index}>
                      {model.name || model.model}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>

          <div className="space-y-3 rounded-lg border p-3">
            <label className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={Boolean(settings.evolutionEnabled)}
                onCheckedChange={(checked) =>
                  requestEnableFeature("evolution", checked === true)
                }
              />
              <span>启用本地自进化（主动提炼或问答时发送所选内容给模型）</span>
            </label>
            {settings.evolutionEnabled && (
              <>
                <label className="block space-y-1 text-xs">
                  <span>提炼与经验问答使用模型</span>
                  <select
                    className="w-full rounded border bg-background px-2 py-1.5 text-sm"
                    value={settings.evolutionModelIndex ?? ""}
                    onChange={(e) =>
                      setSettings((prev) => ({
                        ...prev,
                        evolutionModelIndex:
                          e.target.value === ""
                            ? undefined
                            : Number(e.target.value),
                      }))
                    }
                  >
                    <option value="">请选择</option>
                    {models.map((model, index) => (
                      <option key={index} value={index}>
                        {model.name || model.model}
                      </option>
                    ))}
                  </select>
                </label>
                <p className="text-xs leading-5 text-muted-foreground">
                  提炼所选会话生成原子记忆、场景、长期画像和可复用
                  Skill；后续经验问答先本地召回，再让模型结合证据回答。原始会话只读，不后台扫描或自动调用模型。
                </p>
              </>
            )}
          </div>

          {authorizeTarget && (
            <div className="rounded-md border border-destructive/40 bg-destructive/10 p-3 text-sm">
              <div className="flex items-start gap-2">
                <AlertTriangle className="mt-0.5 size-4 shrink-0 text-destructive" />
                <div className="space-y-2">
                  <p className="font-medium">
                    {authorizeTarget === "tagging"
                      ? t("sessionManager.modelAuthorizeTitle", {
                          defaultValue: "确认开启语义打标？",
                        })
                      : "确认开启本地自进化？"}
                  </p>
                  <p className="text-muted-foreground">
                    {authorizeTarget === "tagging"
                      ? "开启后，你主动打标的会话正文会发送到所选模型端点进行分类。请确认端点可信。"
                      : "开启后，你主动提炼的会话正文，以及问答中的问题和召回经验，会发送到所选模型端点。常见凭据会先正则脱敏，但不能替代人工审查；建议优先使用本地 Ollama。"}
                  </p>
                  <div className="flex gap-2">
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => {
                        setSettings((prev) => ({
                          ...prev,
                          ...(authorizeTarget === "tagging"
                            ? { taggingEnabled: true }
                            : { evolutionEnabled: true }),
                        }));
                        setAuthorizeTarget(null);
                      }}
                    >
                      {t("sessionManager.modelAuthorizeConfirm", {
                        defaultValue: "我已知晓，开启",
                      })}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      variant="ghost"
                      onClick={() => setAuthorizeTarget(null)}
                    >
                      {t("sessionManager.modelAuthorizeCancel", {
                        defaultValue: "取消",
                      })}
                    </Button>
                  </div>
                </div>
              </div>
            </div>
          )}
        </div>

        <DialogFooter>
          <Button
            type="button"
            variant="ghost"
            onClick={() => onOpenChange(false)}
          >
            {t("sessionManager.modelCancel", { defaultValue: "取消" })}
          </Button>
          <Button
            type="button"
            disabled={saving}
            onClick={() => void handleSave()}
          >
            {saving && <Loader2 className="size-4 animate-spin" />}
            {t("sessionManager.modelSave", { defaultValue: "保存" })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  );
}
