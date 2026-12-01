import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { EvolutionDialog } from "@/components/sessions/EvolutionDialog";
import { sessionsApi } from "@/lib/api/sessions";
import type { SessionMeta } from "@/types";

vi.mock("@/lib/api/sessions", () => ({
  sessionsApi: {
    getEvolutionOverview: vi.fn(async () => ({
      enabled: false,
      modelConfigured: false,
      stats: {
        sessions: 0,
        atoms: 0,
        scenes: 0,
        skills: 0,
        recommendations: 0,
        pending: 0,
        questions: 0,
        persona: "",
        updatedAt: undefined,
      },
      assets: [],
    })),
    listPendingUpdates: vi.fn(async () => []),
  },
}));

describe("EvolutionDialog", () => {
  const renderDialog = (
    onOpenChange: (open: boolean) => void,
    sessions: SessionMeta[] = [],
  ) => {
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    return render(
      <QueryClientProvider client={queryClient}>
        <EvolutionDialog
          open
          onOpenChange={onOpenChange}
          sessions={sessions}
          preferredSessions={[]}
          onConfigure={() => {}}
        />
      </QueryClientProvider>,
    );
  };

  it("has a visible close button that closes the dialog", () => {
    const onOpenChange = vi.fn();
    renderDialog(onOpenChange);

    const close = screen.getByTestId("evolution-dialog-close");
    expect(close).toBeInTheDocument();
    expect(close).toHaveAttribute("aria-label", "关闭本地记忆中心");

    fireEvent.click(close);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });

  it("stat cards link to the assets view with the matching filter", async () => {
    vi.mocked(sessionsApi.getEvolutionOverview).mockResolvedValueOnce({
      enabled: true,
      modelConfigured: true,
      stats: {
        sessions: 2,
        atoms: 7,
        scenes: 2,
        skills: 1,
        recommendations: 6,
        pending: 0,
        questions: 0,
        persona: "",
        updatedAt: undefined,
      },
      assets: [],
    });
    renderDialog(vi.fn());

    await waitFor(() => {
      expect(screen.queryByText("正在读取本地记忆资产…")).toBeNull();
    });

    // 默认在经验问答页，资产筛选不可见
    expect(screen.queryByLabelText("资产类型")).toBeNull();

    fireEvent.click(screen.getByTestId("evolution-stat-recommendation"));

    // 点击「建议」统计卡片后，跳到记忆资产 tab 并套用对应筛选
    const select = screen.getByLabelText("资产类型");
    expect(select).toHaveValue("recommendation");

    fireEvent.click(screen.getByTestId("evolution-stat-skill"));
    expect(screen.getByLabelText("资产类型")).toHaveValue("skill");
  });

  it("selects all visible sessions and clears them", async () => {
    vi.mocked(sessionsApi.getEvolutionOverview).mockResolvedValueOnce({
      enabled: true,
      modelConfigured: true,
      stats: {
        sessions: 3,
        atoms: 0,
        scenes: 0,
        skills: 0,
        recommendations: 0,
        pending: 0,
        questions: 0,
        persona: "",
        updatedAt: undefined,
      },
      assets: [],
    });
    const sessions: SessionMeta[] = [1, 2, 3].map((n) => ({
      providerId: "workbuddy",
      sessionId: `s${n}`,
      sourcePath: `/tmp/s${n}.jsonl`,
      title: `会话${n}`,
    }));
    renderDialog(vi.fn(), sessions);
    await waitFor(() => {
      expect(screen.queryByText("正在读取本地记忆资产…")).toBeNull();
    });

    const counter = screen.getByText(/^\d+\/30$/);
    expect(counter).toHaveTextContent("0/30");

    fireEvent.click(screen.getByTestId("evolution-select-all"));
    expect(counter).toHaveTextContent("3/30");

    fireEvent.click(screen.getByTestId("evolution-clear-selection"));
    expect(counter).toHaveTextContent("0/30");
  });

  it("exposes the close button even while sessions are being extracted", () => {
    const onOpenChange = vi.fn();
    // Simulate a long-running extraction call; closing must still work.
    vi.mocked(sessionsApi.getEvolutionOverview).mockImplementationOnce(
      () =>
        new Promise(() => {
          /* stays pending like a long query */
        }),
    );
    renderDialog(onOpenChange);

    const close = screen.getByTestId("evolution-dialog-close");
    fireEvent.click(close);
    expect(onOpenChange).toHaveBeenCalledWith(false);
  });
});
