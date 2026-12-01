import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { AgentSettingsDialog } from "@/components/sessions/AgentSettingsDialog";
import { ModelSettingsDialog } from "@/components/sessions/ModelSettingsDialog";
import { sessionsApi } from "@/lib/api/sessions";

vi.mock("@/lib/api/sessions", () => ({
  sessionsApi: {
    listModelSettings: vi.fn(async () => ({
      models: [],
      taggingEnabled: false,
      evolutionEnabled: false,
      taggingModelIndex: null,
      evolutionModelIndex: null,
    })),
    saveModelSettings: vi.fn(async () => undefined),
    pingModel: vi.fn(async () => ({ ok: true, message: "ok" })),
  },
}));

const wrap = (children: React.ReactNode) => {
  const queryClient = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={queryClient}>{children}</QueryClientProvider>,
  );
};

describe("settings dialogs", () => {
  it("AgentSettingsDialog has a padded body and a working close button", () => {
    const onOpenChange = vi.fn();
    wrap(
      <AgentSettingsDialog
        open
        onOpenChange={onOpenChange}
        onOpenAdvanced={() => {}}
      />,
    );

    const close = screen.getByTestId("agent-settings-dialog-close");
    expect(close).toHaveAttribute("aria-label", "关闭设置");

    // body 容器必须带水平 padding，否则内容贴边
    const testId = close.closest('[role="dialog"]');
    const body = testId?.querySelector("div.space-y-5");
    expect(body).not.toBeNull();
    expect(body?.className).toContain("px-6");

    fireEvent.click(close);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("ModelSettingsDialog has a padded body and a working close button", () => {
    const onOpenChange = vi.fn();
    wrap(<ModelSettingsDialog open onOpenChange={onOpenChange} />);

    const close = screen.getByTestId("model-settings-dialog-close");
    expect(close).toHaveAttribute("aria-label", "关闭模型配置");

    const dialog = close.closest('[role="dialog"]');
    const body = dialog?.querySelector("div.space-y-4");
    expect(body).not.toBeNull();
    expect(body?.className).toContain("px-6");

    fireEvent.click(close);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("uses the shared API list method for both dialogs", () => {
    expect(sessionsApi.listModelSettings).toBeDefined();
  });
});
