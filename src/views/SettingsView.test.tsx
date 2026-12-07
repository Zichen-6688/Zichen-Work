/**
 * 模型表单的回归测试。
 *
 * 这里锁定的是一类**静默回归**：异步回调里回写状态时用了渲染期的快照，
 * 导致用户在等待期间输入的内容被冲掉。表现是"点获取模型后 URL 和 Key 都没了"，
 * 且不报任何错——只有真正测过才发现。
 */

import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";

// ---- 打桩 IPC --------------------------------------------------------------

const listRemoteModels = vi.fn();
const getConfig = vi.fn();
const upsertModel = vi.fn();

vi.mock("../lib/ipc", async () => {
  const actual = await vi.importActual<typeof import("../lib/ipc")>("../lib/ipc");
  return {
    ...actual,
    listRemoteModels: (...args: unknown[]) => listRemoteModels(...args),
    getConfig: () => getConfig(),
    upsertModel: (...args: unknown[]) => upsertModel(...args),
    setActiveModel: vi.fn(),
    deleteModel: vi.fn(),
    testModel: vi.fn(),
    listToolNames: async () => [],
    appInfo: async () => ({ version: "test", dataDir: "/tmp", dbPath: "/tmp/db" }),
    setTheme: vi.fn(),
    setUiConfig: vi.fn(),
    setWorkspace: vi.fn(),
    setPermission: vi.fn(),
    setSearchConfig: vi.fn(),
    setMemoryConfig: vi.fn(),
    revealPath: vi.fn(),
    pickDirectory: vi.fn(),
  };
});

import { SettingsView } from "./SettingsView";
import { useApp } from "../store/app";
import type { AppConfig } from "../lib/types";

// ---- 工具 ------------------------------------------------------------------

function baseConfig(): AppConfig {
  return {
    models: [],
    activeModel: null,
    workspace: { mode: "none", root: null, maxReadBytes: 262144 },
    permission: { mode: "manual", alwaysAllow: [] },
    search: {
      maxResults: 8,
      maxPageChars: 20000,
      timeoutSecs: 20,
      htmlToMarkdown: true,
    },
    memory: { enabled: true, maxTokens: 3000, autoLearn: true },
    ui: { theme: "dark", sendOnEnter: true, streaming: true },
  };
}

/** 打开「添加模型」表单。 */
async function openForm(user: ReturnType<typeof userEvent.setup>) {
  await user.click(screen.getByRole("button", { name: /添加/ }));
  await screen.findByPlaceholderText("https://api.deepseek.com/v1");
}

// ---- 测试 ------------------------------------------------------------------

describe("模型表单", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    getConfig.mockResolvedValue(baseConfig());
    useApp.setState({ config: baseConfig(), configError: null });
  });

  it("拉取模型列表后不会冲掉已输入的 URL 与 API Key", async () => {
    const user = userEvent.setup();

    // 拉取刻意慢一点，模拟真实网络——这正是快照被写回的时间窗口。
    listRemoteModels.mockImplementation(
      () =>
        new Promise((resolve) =>
          setTimeout(
            () => resolve([{ id: "deepseek-chat", name: "deepseek-chat", contextLength: null }]),
            50,
          ),
        ),
    );

    render(<SettingsView />);
    await openForm(user);

    const urlInput = screen.getByPlaceholderText("https://api.deepseek.com/v1");
    const keyInput = screen.getByPlaceholderText("sk-...");

    await user.type(urlInput, "https://api.deepseek.com/v1");
    await user.type(keyInput, "sk-secret-123");

    // 等自动拉取完成
    await waitFor(() => expect(listRemoteModels).toHaveBeenCalled(), { timeout: 3000 });
    await waitFor(() =>
      expect(screen.getByText(/已获取 1 个/)).toBeTruthy(),
    );

    // 核心断言：输入内容必须原样保留
    expect((urlInput as HTMLInputElement).value).toBe("https://api.deepseek.com/v1");
    expect((keyInput as HTMLInputElement).value).toBe("sk-secret-123");
  });

  it("只返回一个模型时自动选中，且不影响其它字段", async () => {
    const user = userEvent.setup();
    listRemoteModels.mockResolvedValue([
      { id: "only-model", name: "only-model", contextLength: 128000 },
    ]);

    render(<SettingsView />);
    await openForm(user);

    await user.type(
      screen.getByPlaceholderText("https://api.deepseek.com/v1"),
      "https://api.example.com/v1",
    );

    // 拉取成功后渲染的是下拉框（而非手动输入框），单个模型应已被选中。
    await waitFor(() => {
      const select = screen.getByRole("combobox") as HTMLSelectElement;
      expect(select.value).toBe("only-model");
    });

    // 且不得冲掉用户填的 URL
    expect(
      (screen.getByPlaceholderText("https://api.deepseek.com/v1") as HTMLInputElement).value,
    ).toBe("https://api.example.com/v1");
  });

  it("拉取失败时退回手动输入，并保留用户已填内容", async () => {
    const user = userEvent.setup();
    listRemoteModels.mockRejectedValue({
      kind: "llm",
      message: "获取模型列表失败：HTTP 404（该服务未提供 /models 接口，请手动填写模型名称）",
    });

    render(<SettingsView />);
    await openForm(user);

    const urlInput = screen.getByPlaceholderText("https://api.deepseek.com/v1");
    await user.type(urlInput, "https://self-hosted.local/v1");

    await waitFor(() =>
      expect(screen.getByText(/未提供 \/models 接口/)).toBeTruthy(),
    );

    // 手动输入框可用，且 URL 未被清空
    expect(screen.getByPlaceholderText("deepseek-chat")).toBeTruthy();
    expect((urlInput as HTMLInputElement).value).toBe("https://self-hosted.local/v1");
  });

  it("选中模型后不会触发多余的重复拉取", async () => {
    const user = userEvent.setup();
    listRemoteModels.mockResolvedValue([
      { id: "model-a", name: "model-a", contextLength: null },
      { id: "model-b", name: "model-b", contextLength: null },
    ]);

    render(<SettingsView />);
    await openForm(user);

    await user.type(
      screen.getByPlaceholderText("https://api.deepseek.com/v1"),
      "https://api.example.com/v1",
    );

    await waitFor(() => expect(listRemoteModels).toHaveBeenCalledTimes(1), {
      timeout: 3000,
    });

    // 从下拉里选一个模型
    const select = await screen.findByRole("combobox");
    await user.selectOptions(select, "model-b");

    // 给防抖窗口留出时间——若依赖了 editing.model，这里会多出一次请求
    await new Promise((r) => setTimeout(r, 1200));
    expect(listRemoteModels).toHaveBeenCalledTimes(1);

    expect((select as HTMLSelectElement).value).toBe("model-b");
  });

  it("Base URL 为空时不发起请求", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);
    await openForm(user);

    // 只填 Key，不填 URL
    await user.type(screen.getByPlaceholderText("sk-..."), "sk-abc");
    await new Promise((r) => setTimeout(r, 1200));

    expect(listRemoteModels).not.toHaveBeenCalled();
  });
});
