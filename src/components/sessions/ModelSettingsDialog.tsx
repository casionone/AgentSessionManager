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
  const [authorizeOpen, setAuthorizeOpen] = useState(false);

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
      setAuthorizeOpen(false);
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

  const requestEnableTagging = useCallback((checked: boolean) => {
    if (checked) {
      // 默认关闭 + 显式授权：勾选时先弹确认，说明内容会发送给模型。
      setAuthorizeOpen(true);
    } else {
      setSettings((prev) => ({ ...prev, taggingEnabled: false }));
    }
  }, []);

  const handleSave = useCallback(async () => {
    setSaving(true);
    try {
      await sessionsApi.saveModelSettings(settings);
      await queryClient.invalidateQueries({ queryKey: ["modelSettings"] });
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
          <DialogTitle>
            {t("sessionManager.modelSettingsTitle", {
              defaultValue: "模型配置",
            })}
          </DialogTitle>
          <DialogDescription>
            {t("sessionManager.modelSettingsDesc", {
              defaultValue:
                "配置用于会话语义打标的模型。支持所有 OpenAI 兼容端点。",
            })}
          </DialogDescription>
        </DialogHeader>

        <div className="space-y-4 py-2">
          <div className="rounded-md border border-amber-500/40 bg-amber-500/10 p-3 text-sm text-amber-700 dark:text-amber-300">
            <div className="flex items-start gap-2">
              <ShieldAlert className="mt-0.5 size-4 shrink-0" />
              <span>
                {t("sessionManager.modelPrivacyNote", {
                  defaultValue:
                    "语义打标默认关闭。开启后，会话正文会发送给你配置的模型端点。建议优先使用内网或本地模型（如 Ollama），避免敏感内容出网。",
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
            </div>
          ))}

          <div className="space-y-3 rounded-lg border p-3">
            <label className="flex items-center gap-2 text-sm">
              <Checkbox
                checked={Boolean(settings.taggingEnabled)}
                onCheckedChange={(checked) =>
                  requestEnableTagging(checked === true)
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

          {authorizeOpen && (
            <div className="rounded-md border border-destructive/40 bg-destructive/10 p-3 text-sm">
              <div className="flex items-start gap-2">
                <AlertTriangle className="mt-0.5 size-4 shrink-0 text-destructive" />
                <div className="space-y-2">
                  <p className="font-medium">
                    {t("sessionManager.modelAuthorizeTitle", {
                      defaultValue: "确认开启语义打标？",
                    })}
                  </p>
                  <p className="text-muted-foreground">
                    {t("sessionManager.modelAuthorizeBody", {
                      defaultValue:
                        "开启后，你选择的会话正文会被发送到上述模型端点进行分类。这是本项目首次将会话内容发送到本机之外，请确认端点可信（内网/本地模型更安全）。",
                    })}
                  </p>
                  <div className="flex gap-2">
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => {
                        setSettings((prev) => ({
                          ...prev,
                          taggingEnabled: true,
                        }));
                        setAuthorizeOpen(false);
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
                      onClick={() => setAuthorizeOpen(false)}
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
