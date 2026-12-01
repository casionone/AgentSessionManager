import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { EvolutionDialog } from "@/components/sessions/EvolutionDialog";
import { sessionsApi } from "@/lib/api/sessions";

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
        updatedAt: null,
      },
      assets: [],
    })),
    listPendingUpdates: vi.fn(async () => []),
  },
}));

describe("EvolutionDialog", () => {
  const renderDialog = (onOpenChange: (open: boolean) => void) => {
    const queryClient = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    return render(
      <QueryClientProvider client={queryClient}>
        <EvolutionDialog
          open
          onOpenChange={onOpenChange}
          sessions={[]}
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
