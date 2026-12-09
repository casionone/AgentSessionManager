# AgentSessionManager 演进功能技术方案

> 范围：会话归档导出、自动打标归类、模型配置对接、会话自进化 Skill
> 版本：v0.1（方案稿） · 状态：待评审
> 决策基线：应用负责「导出 + 结构化元数据标签」，语义打标与自进化交给 WorkBuddy Skill；打标默认关闭、显式授权。

---

## 0. 结论速览

| 需求 | 价值 | 成本 | 依赖 | 建议优先级 |
| --- | --- | --- | --- | --- |
| ① 全量导出压缩包 | ★★★★☆ | 低（1–2 天） | 无，可独立 | P1（快赢） |
| ② 会话自动打标归类 | ★★★★☆ | 中 | 依赖③（语义层） | P2 |
| ③ 模型配置对接 | ★★★★★ | 中 | 无 | P0（地基） |
| ④ 会话自进化 Skill | ★★★☆☆ | 中 | 依赖①②③ | P3（收口） |

**整体推进顺序**：③ 模型配置 → ② 打标归类 → ① 导出压缩包（可与②并行）→ ④ 自进化 Skill。

---

## 1. 需求三：模型配置对接（P0 地基）

### 1.1 核心决策：只做 OpenAI 兼容 API，不做多厂商适配

「常规主流模型都要支持」的正确实现是**统一走 OpenAI 兼容的 `/v1/chat/completions`**，用三个字段描述一个模型端点：

```jsonc
{
  "base_url": "https://api.deepseek.com/v1",   // 兼容端点根地址
  "api_key":  "sk-...",                         // 密钥（走系统凭据，不落明文）
  "model":    "deepseek-chat"                    // 模型名
}
```

一次对接即可覆盖：OpenAI、DeepSeek、通义千问、Moonshot Kimi、智谱 GLM、硅基流动、Ollama（本地）、vLLM（内网自建）等——它们全部提供 OpenAI 兼容接口。

**明确不做**：各家私有 SDK / 私有协议（Anthropic Messages API、Gemini 原生 API 等），除非后续确有刚需，避免陷入无休止适配。

### 1.2 架构形态：后端轻量客户端 + 前端配置界面

模型调用放 **Rust 后端**，不放前端 JS，理由：

1. `api_key` 不能暴露给 WebView 渲染进程；
2. 后端能直接复用 `scan_sessions()` / `load_transcript()` 已解析的会话数据，无需前端把正文来回搬运；
3. 批量、重试、限流逻辑放后端更可控。

新增模块 `session_manager/llm.rs`（或 `inference.rs`）：

```rust
/// OpenAI 兼容 chat completion 客户端（同步 + spawn_blocking 调用）
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,   // role + content
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

pub fn chat_complete(
    cfg: &ModelConfig,
    req: &ChatCompletionRequest,
) -> Result<String, String>;
```

依赖选择：现有 `Cargo.toml` 没有 HTTP 客户端，需新增 `reqwest`（`features = ["json", "rustls-tls"]`，避免引入 OpenSSL 系统依赖，保持与现有 `rusqlite` bundled 同思路的离线可构建性）。`ureq` 是更轻的备选。

### 1.3 配置存储与密钥安全

- 模型配置存 `~/.config/AgentSessionManager/models.json`（或系统应用数据目录，与 `custom-sources.json` 同目录）。
- `api_key` **不写明文 JSON**：macOS 用 Keychain、Windows 用 Credential Manager、Linux 用 `secret-service`（`keyring` crate），配置里只存引用。
- 提供「测试连接」命令：`ping_model(cfg)` 发一条极短消息验证端点与密钥。

### 1.4 默认关闭 + 显式授权（合规边界）

本项目现有定位是「全本机离线、内容不上传」。引入模型调用首次打破此边界，必须：

- 打标 / 自进化功能**默认关闭**，入口标注「需联网，会话内容会发送给你配置的模型」；
- 首次开启时弹**显式授权确认**，说明发送范围、去向端点、可随时关闭；
- 建议在配置界面**优先推荐内网/本地模型**（Ollama、vLLM），把「内容不出内网」作为默认推荐路径；
- 更新 README 与隐私 FAQ，把「不上传」的表述改为「本地处理默认开启；仅在你显式启用打标/自进化时，才会将相关内容发送给已配置的模型」。

---

## 2. 需求二：会话自动打标归类（P2 主线）

### 2.1 关键洞察：标签分两层，一半不需要模型

`SessionMeta` 已经包含 `provider_id / title / summary / project_dir / project_name / sidebar_section / created_at`。据此，标签分两类：

**A. 结构化元数据标签（无需 LLM，成本为零）**——直接映射现有字段：

| 标签维度 | 来源字段 | 示例 |
| --- | --- | --- |
| 来源 Agent | `provider_id` | `claude-code`、`workbuddy` |
| 所属项目 | `project_name` / `project_dir` | `agent-session-manager` |
| 时间 | `created_at` / `last_active_at` | 近 7 天 / 本月 |
| 会话类型 | `sidebar_section` / `residual` | 子会话 / 主会话 |

**B. 语义标签（需 LLM）**——对会话正文做归纳，多标签、可重叠：

| 标签维度 | 取值示例 |
| --- | --- |
| 主题/领域 | 数据库、K8s、前端、安全、网络、性能 |
| 任务类型 | 排障调试、功能开发、方案设计、代码重构、知识问答 |

### 2.2 标签 schema（建议第一版）

```jsonc
{
  "sessionId": "abc123",
  "providerId": "claude-code",
  "structured": {                      // A 层：无模型，扫描即得
    "agent": "claude-code",
    "project": "agent-session-manager",
    "archived": false
  },
  "semantic": {                        // B 层：模型生成，可为空
    "domains": ["k8s", "数据库"],       // 主题，多选
    "taskTypes": ["排障调试"],          // 任务类型，多选
    "oneLine": "排查 Doris 集群 OOM 问题", // 一句话摘要
    "confidence": 0.82
  }
}
```

### 2.3 打标流水线（增量 + 可中断）

1. **候选筛选**：只处理「未打标」或「正文指纹变化」的会话（复用现有 `transcript_fingerprint` / `sources_digest` 机制判断是否需要重算）；
2. **批量组装**：每个会话抽取精简正文（复用 `searchable_text` / `project_content`，截断到 token 上限，避免超长思维链）；
3. **调用模型**：用统一 system prompt 约束输出为**严格 JSON**，要求只返回 schema 定义的结构；
4. **解析与容错**：JSON 解析失败/超时/限流 → 该会话标记「待重试」，不阻塞整体；
5. **持久化**：标签存本地 `session-tags.json`（或并入 SQLite 索引库），与会话 `source_path`/指纹关联；
6. **增量**：新增/变更会话只打新增部分，避免每次全量重算。

### 2.4 前端呈现

- 会话列表新增「标签」筛选维度（主题 / 任务类型多选过滤）；
- 会话卡片显示语义标签胶囊（复用现有 `agent-chip` 视觉语言）；
- 提供「重新打标」单会话入口与「批量打标」按钮（受 1.4 授权约束）。

### 2.5 成本估算与风险

- 全量首轮打标：N 会话 × 单条约 200–500 token（输入截断后）。万级会话在本地模型下可接受，外网模型需注意费用。
- **风险**：模型输出不稳定（JSON 格式漂移）→ 用严格 schema + 重试 + 温度调低（0.2–0.3）缓解；标签噪声 → 提供人工修正入口。

---

## 3. 需求一：全量导出压缩包（P1 快赢）

### 3.1 现状与增量

现有 `export.rs` 只支持**单会话 Markdown 另存为**。新增「全量导出压缩包」：

- 新增 `export_archive` Tauri 命令；
- 遍历 `scan_sessions()` 得到的所有 `SessionMeta`；
- 复用 `load_transcript()` + 现有 Markdown 渲染逻辑（`wire_messages`/`wire_range` 已具备正文序列化能力）逐个生成 `.md`；
- 写入临时目录，按 `Agent/项目/时间` 组织目录结构；
- 打包为 zip（新增 `zip` crate；`zstd` 已在依赖中，可作为 zip 内部压缩算法的备选）；
- 弹系统保存框（复用现有 `save_markdown_with_dialog` 的保存面板逻辑，改文件类型为 `.zip`）。

### 3.2 目录结构建议

```
agent-sessions-2026-11-29.zip
└── agent-sessions/
    ├── index.json                      # 清单：会话元数据 + 标签 + 指纹
    ├── claude-code/
    │   └── agent-session-manager/
    │       ├── <session-id>.md
    │       └── ...
    ├── workbuddy/
    │   └── ...
    └── _tags.json                      # 若已打标，附标签清单
```

### 3.3 关键点

- **可中断**：大批量导出用进度回调（Tauri event），支持取消；
- **不碰原始存储**：只读源会话数据，导出到临时目录再打包，零格式侵入（延续项目既有原则）；
- 单会话「导出 .md」保持不变，新增「导出全部」作为列表级批量入口。

---

## 4. 需求四：会话自进化 Skill（P3 收口）

### 4.1 定位

「自进化处理流程」**不是** AgentSessionManager 桌面应用的功能，而是**一个独立的 WorkBuddy Skill**，放在 `~/.workbuddy/skills/`（用户级）。

职责：消费「导出压缩包」或「会话目录」+「标签清单」，自动提炼可复用经验并沉淀到内部知识库。

### 4.2 流程设计

```
输入：导出压缩包 / 会话目录 + 标签清单
  ↓
① 按语义标签聚类（复用需求二的标签，做粗分组）
  ↓
② 对每类会话抽取「结论 / 决策 / 踩坑 / 可复用片段」
  ↓
③ 去重、合并、生成结构化经验条目（Markdown）
  ↓
④ 写入目标知识库（WorkBuddy Library / 内部文档）
  ↓
⑤ 输出「本轮沉淀报告」：新增/更新条目清单 + 待人工复核项
```

### 4.3 与主应用的关系

- AgentSessionManager 只负责**产出**：压缩包 + 标签 + 元数据（`index.json` / `_tags.json`）；
- Skill 负责**消费**：读这些产物，做语义提炼与知识沉淀；
- 二者通过「导出产物」这一文件契约解耦，互不侵入。

---

## 5. 落地里程碑（建议）

| 里程碑 | 内容 | 交付物 | 预估 |
| --- | --- | --- | --- |
| M1 | 模型配置对接（OpenAI 兼容 + 密钥安全 + 默认关闭授权） | `llm.rs` + 配置界面 + 测试连接 | 中 |
| M2 | 结构化元数据标签（无模型层，先上） | `SessionMeta` 字段映射 + 前端筛选 | 低 |
| M3 | 语义打标归类（依赖 M1） | 打标流水线 + schema + 增量 + 前端标签 | 中 |
| M4 | 全量导出压缩包（可与 M2/M3 并行） | `export_archive` + 目录结构 + 进度 | 低 |
| M5 | 会话自进化 Skill（依赖 M1–M4） | WorkBuddy Skill + 沉淀流程 | 中 |

**建议**：M1 先行（地基），M2 + M4 作为低成本快赢并行推进，M3 紧随 M1，M5 最后收口。

---

## 6. 风险与开放问题

1. **合规红线**：语义打标首次让会话内容离开本机，必须守住「默认关闭 + 显式授权 + 优先内网模型」三道关，并同步修订 README / SAFETY 文档的「不上传」表述。
2. **密钥安全**：`api_key` 需接入系统凭据（keyring），不能明文落盘，需评估三端 keyring crate 的成熟度。
3. **模型输出稳定性**：JSON 漂移、超时、限流需容错与重试，否则打标体验差。
4. **成本**：外网模型逐条打标有费用，需在 UI 展示预估或限制批量大小；内网模型则主要受算力约束。
5. **标签体系演进**：第一版 schema 可能偏粗，需预留「人工修正 + 标签字典可配置」的扩展空间。

> 以上方案已对齐当前代码结构（`SessionMeta` 字段、`export.rs`、`wire.rs`、`load_transcript`、Tauri command 模式、`zstd`/`rusqlite` 依赖），可作为评审与排期依据。
