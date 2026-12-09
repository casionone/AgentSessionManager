import { describe, expect, it } from "vitest";
import { uniqueEntryPath } from "@/components/sessions/exportAllSessions";

describe("exportAllSessions entry paths", () => {
  it("keeps the first path and suffixes later duplicates before the extension", () => {
    const used = new Set<string>();
    const base = "workbuddy/default/开源项目雷达（大数据·办公·AI提效）.md";

    expect(uniqueEntryPath(base, used)).toBe(base);
    expect(uniqueEntryPath(base, used)).toBe(
      "workbuddy/default/开源项目雷达（大数据·办公·AI提效）-2.md",
    );
    expect(uniqueEntryPath(base, used)).toBe(
      "workbuddy/default/开源项目雷达（大数据·办公·AI提效）-3.md",
    );
    expect(used.size).toBe(3);
  });

  it("handles paths without an extension", () => {
    const used = new Set<string>();
    expect(uniqueEntryPath("README", used)).toBe("README");
    expect(uniqueEntryPath("README", used)).toBe("README-2");
  });

  it("does not collide with an existing suffixed name", () => {
    const used = new Set(["a/x.md", "a/x-2.md", "a/x-3.md"]);
    expect(uniqueEntryPath("a/x.md", used)).toBe("a/x-4.md");
  });
});
