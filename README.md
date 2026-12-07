# Zichen Work

一个基于 **Rust + Tauri 2 + React + TypeScript** 的通用 AI 工作台。
接入任意兼容 OpenAI 接口的大模型，能读写文件、联网检索、解析 Office 文档，
并可通过定时任务在后台自动执行。

## 快速开始

```bash
pnpm install
pnpm tauri dev          # 开发模式
pnpm tauri build        # 打包
```

首次启动后进入「设置 → 模型」，填入 Base URL 与 API Key，
应用会自动拉取该端点的可用模型列表供你选择。

## 功能

### 模型接入
任何实现 `GET /v1/models` 与 `POST /v1/chat/completions` 的服务都可直接接入
（OpenAI、DeepSeek、Moonshot、通义千问、智谱、OpenRouter、Ollama、vLLM、LM Studio…）。
支持 SSE 流式输出、思维链字段（`reasoning_content`）与 function calling。

### 工作目录（会话级）
**每个对话可以各自绑定不同的工作目录**，在输入框下方随时切换：

- **工作目录**：助手可读写该目录内的文件。所有路径经符号链接解析后校验是否越界，
  `../` 与软链绕过都会被拦下。
- **无工作目录**：文件操作限制在**该会话专属**的沙箱目录内。

设置页里的那一项是**新建对话时的默认值**，不影响已有对话。

### 权限
- **完全自动**：所有工具调用直接执行，适合批量任务与无人值守的定时任务。
- **手动批准**：读取类操作自动放行；写入、修改、删除前弹窗逐条确认，
  可对单个工具设置免确认白名单。

### 文件能力
`read_file` · `write_file` · `edit_file`（精确替换，要求锚点唯一）·
`list_dir` · `search_files`（正则 + glob）· `delete_file` · `parse_document`

### 命令执行
`run_command`：在工作目录下执行 shell 命令（构建、测试、git、包管理等），
支持管道与重定向，默认 60 秒超时、最长 600 秒。

> ⚠️ 这是唯一能**突破工作目录沙箱**的工具——命令本身可以访问工作目录之外的路径。
> 手动批准模式下每次调用都会弹窗并显示完整命令；**完全自动模式下会直接执行**，
> 包括定时任务无人值守时。请在了解这一点后再选择权限模式。

### 网络能力
- `web_search`：Bing 优先，被拦截时自动回退 DuckDuckGo
- `fetch_url`：抓取网页 → Readability 打分定位正文 → **转成 GFM Markdown**
  再注入上下文（相比原始 HTML 可省下大量 token）

### Office 解析
Word / Excel / PPT / TXT / CSV 等。`.docx`/`.xlsx`/`.pptx` 本质是 zip + XML，
自行解包抽取；`.xlsx` 输出为 Markdown 表格；旧版 `.doc`/`.ppt` 在 macOS 上
回退到系统 `textutil`；文本文件自动识别 UTF-8 / UTF-16 / GB18030 编码。

### 永久记忆层
跨会话保留用户的偏好与项目背景，**硬上限 3000 token**：

- 每轮对话结束后由一次独立的模型调用反思、提炼候选记忆
- 写入时做近似去重（同一事实重复出现则提升重要度而非新增）
- 注入时按「重要度 × 使用频次 × 新近度」挑选，塞满预算即止
- 超限时持续淘汰评分最低的条目——这是容量绝不膨胀的保证

界面上可以查看「实际注入给模型的内容」，也可手动增删改。

### 定时任务
一次性 / 固定间隔 / cron 表达式三种排期。用自研的 cron 解析器（支持 5 段与 6 段、
区间、步长、列表，日与周字段遵循标准 cron 的**并集**语义）。连续失败 3 次自动熔断。

## 架构

```
src/                        React + TypeScript 前端
  components/               消息流、工具卡片、输入框、审批弹窗、运行环境开关
  views/                    设置 / 任务 / 记忆
  store/app.ts              zustand 状态，处理高频 Agent 事件流
  lib/ipc.ts                IPC 类型化封装
src-tauri/src/
  config.rs                 配置模型与原子读写
  storage/                  SQLite：会话、消息、记忆、任务
    memory.rs               记忆层：去重、预算挑选、淘汰
  llm/                      OpenAI 兼容客户端（SSE 流式 + 工具调用分片拼装）
  tools/                    工具注册、沙箱路径校验、权限门控
  web/                      搜索、抓取、HTML→Markdown
  office/                   docx / xlsx / pptx / 文本解析
  agent/                    Agent 主循环、提示词、记忆沉淀
  tasks.rs                  后台任务调度器
  schedule.rs               cron 解析
```

## 开发

```bash
cd src-tauri && cargo test        # 201 项后端单元测试
cargo clippy --all-targets        # 静态检查
pnpm test                         # 前端组件测试（vitest）
npx tsc --noEmit                  # 类型检查

# 联网冒烟测试：真实执行一次「搜索 → 抓取 → HTML 转 Markdown」
cargo run --example web_probe -- "查询关键词"
```

### 常见问题

**`pnpm tauri dev` 报 `Port 1420 is already in use`**

上一次 dev 会话没退干净（常见于直接关掉终端窗口，而不是按 Ctrl-C），
残留的 vite 仍占着端口。清掉后重试：

```bash
lsof -ti:1420 | xargs kill
pkill -f "target/debug/zichen-work"   # 顺带清掉残留的应用进程
```

端口固定是**故意**的：Tauri 的 `devUrl` 必须与 vite 的端口一致，
所以 `vite.config.ts` 里设了 `strictPort: true`，不让它自动换端口。

## 数据位置

`~/Library/Application Support/com.zichen.work/`

- `config.json` — 全部配置（含 API Key，仅存本机）
- `zichen.db` — 会话、消息、记忆、任务
- `sandboxes/` — 无工作目录模式下的会话沙箱
