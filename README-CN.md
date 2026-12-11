<div align="center">

# cursor-byok · 修复与增强版

运行在本机的 Cursor 模型网关，使用自己配置的模型服务，保留 Agent 工作流。

基于 [leookun/cursor-byok](https://github.com/leookun/cursor-byok) 的 fork，由 [Roshin0320/cursor-byok](https://github.com/Roshin0320/cursor-byok) 维护修复与增强。

[English README](./README.md) · [本 fork 发布页](https://github.com/Roshin0320/cursor-byok/releases) · [反馈问题](https://github.com/Roshin0320/cursor-byok/issues) · [上游使用指南](https://docs.leokun.cn/zh/docs)

[![CI](https://github.com/Roshin0320/cursor-byok/actions/workflows/ci.yml/badge.svg)](https://github.com/Roshin0320/cursor-byok/actions/workflows/ci.yml)
[![License](https://img.shields.io/github/license/Roshin0320/cursor-byok?style=flat-square)](./LICENSE)
[![Platforms](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey?style=flat-square)](https://github.com/Roshin0320/cursor-byok/releases)

</div>

![将 cursor-byok 连接到多种模型 API](./images/en-brand-1.png)

![cursor-byok 控制面板](./images/en-home-1.png)

## 项目简介

cursor-byok 是一个开源的本地模型网关。它在你的设备上运行服务，接收 Cursor 发出的 Agent 请求，将请求转发到你配置的模型服务，并尽可能保留 Cursor Agent 的工具调用、Skills、MCP 和多轮对话能力。

你可以连接兼容 OpenAI 或 Anthropic 协议的服务，自定义服务地址、模型 ID、API Key 和请求参数，也可以使用 Cursor 平台默认选项之外的模型通道。

> [!IMPORTANT]
> cursor-byok 免费且开源，但你连接的模型服务商可能会按用量收费。本项目是独立项目，与 Cursor 或其开发者没有关联，也未获得其认可。

## 本 fork 的修复、新增与优化

本 fork 的独立版本从 **`1.1.0`** 开始。以下内容对应当前 `main` 源码，不代表 `v1.1.0` 已发布，也不代表旧安装包已包含这些改动；其他开发分支不在此列。

### 修复

- **新版 Cursor Agent 运行路径兼容**：调整 bootstrap 中的 Agent 循环开关，保持由 BYOK 服务端执行 Agent 循环，避免请求进入不匹配的本地推理路径。
- **BidiAppend 二进制载荷解析**：支持 Cursor 发送的 `data_binary`，同时处理 `data` 十六进制载荷。存在二进制数据时优先校验并解析二进制，避免将其误当成空载荷。
- **原生模型会话图片恢复**：识别 Cursor CoreMessage 中的 `Uint8Array` 十六进制图片，避免切换到 BYOK 时因图片不是 Base64 字符串而中断历史恢复；保留图片字节、MIME 类型与历史引用；原生工具的结构化结果按 JSON 文本保留，不再被当作空字符串，并覆盖接续后再次重启的回归测试。
- **Codex 账号去重**：Codex 插件 `0.1.8` 使用“账号／工作区 + 用户身份”的组合键，避免共享 `account_id` 的不同用户互相覆盖；同一用户同一工作区的新 Token 仍更新原记录。升级不会自动迁移旧键或恢复被覆盖的凭据；保留原始凭证，备份并重建 Codex 账号列表后再导入，勿直接向旧列表重复导入以免产生重复记录。
- **插件状态更新竞争**：串行化资源写入，仅在资源快照仍匹配时应用后台刷新结果，避免慢请求覆盖期间已更新的凭据。
- **资源错误与限流提示**：不可重试的资源错误不再触发无意义重试；Claude 错误提示区分推理限流与订阅额度耗尽，并在可用时附带经过校验的请求 ID。

### 新增与集成

- **集成 Claude OAuth 连接**：合入[上游 PR #492](https://github.com/leookun/cursor-byok/pull/492)，提供浏览器授权、账号识别、模型目录同步及 Messages 流式推理。在此基础上继续扩展，而非将整个 OAuth 实现视为本 fork 原创。
- **Claude 订阅用量查询**：在插件账号管理中展示 5 小时额度、全部模型和模型专属周额度的剩余比例，以及上游返回的月额外消费、消费上限和预付用量余额。
- **按额度重置时间选择与自动切换账号**：每次调用优先选择未来全部模型周额度重置最早的可用账号。账号因额度、限流或授权问题返回资源错误时，先保存冷却／失效状态及更新后的凭据；尚未输出模型事件时，在同一次调用内自动尝试池中其他可用账号，无需新开对话。每个账号最多尝试一次；全部不可用时明确报错。
- **独立后台刷新**：服务启动后立即开始刷新，随后每 60 秒刷新符合条件的插件资源，不依赖“数据概览”页面是否打开；也支持在账号管理中手动刷新。
- **OAuth 推理兼容补充**：参考[上游 PR #493](https://github.com/leookun/cursor-byok/pull/493)，补充固定系统前缀，原始 instructions 保持为独立、不变的内容块。

### 优化

- **检查点历史查询**：调整 SQLite 查询连接顺序，避免扫描全部检查点与消息关联记录，保留历史消息顺序；配有索引查询计划与顺序回归测试，不宣称未经测量的提速倍数。
- **凭据与用量刷新**：仅在凭据即将过期或用量接口返回 401 后轮换 Token；用量查询失败时保留已有数据，已经轮换的新凭据仍会保存。
- **切号调用记录**：失败账号与后续账号的请求、响应、用量和耗时独立记录；日志中可以保留单次 429，但切换成功时不会把它作为当前调用的最终错误。
- **回归验证**：增加二进制/十六进制载荷、HTTP/gzip 路径、资源选择、插件刷新与状态竞争等测试，便于后续跟进 Cursor 和服务商变化。

> [!NOTE]
> 自动切号仅用于插件明确报告的账号资源错误，且必须尚未输出任何模型事件；已开始输出或工具生成、用户取消、请求参数错误时，不会通过换号重放。只尝试调用开始时可用且尚未尝试的账号，不等待冷却结束，也不是按目标模型的专属额度分别路由。失败账号的冷却／失效状态仍然生效，所有账号均不可用时返回错误。额度可能因刷新失败而陈旧；登录成功或显示有剩余额度，不保证推理可用。请遵守服务商的额度与使用条款。

代表性提交：`162e91c`（Agent 兼容与历史查询）、`0501a45`（集成 PR #492）、`7a9d50d`（OAuth 与插件状态扩展）、`7e1d11a`（用量与账号选择）、`35b06e6`（二进制 BidiAppend）。实现与限制详见 [Claude OAuth 插件说明](./server/plugins/build-in/claude-auth/README.md)。

## 主要功能（继承自上游）

- **自定义模型通道**：配置自己的 API 地址、凭据和模型 ID。
- **多种 API 协议**：支持 OpenAI Responses API、OpenAI Chat Completions API 和 Anthropic Messages API 兼容服务。
- **模型管理**：添加、复制、编辑、排序模型配置，并批量测试连接。
- **连接性能测试**：查看首字延迟、生成速度、总耗时和原始服务商响应。
- **Agent 工作流**：继续使用工具调用、Skills、MCP 和多轮对话。
- **会话指标**：查看 Token 用量、缓存命中率、对话轮次和估算价值。
- **TAB 补全服务**：在公益服务、官方直连和自定义服务之间选择连接方式。
- **跨平台运行**：支持 macOS、Windows 和 Linux。

## 快速开始

1. 从[本 fork 发布页](https://github.com/Roshin0320/cursor-byok/releases)下载对应平台的安装包，并核对发布说明是否包含所需修复。若尚未发布包含这些改动的版本，请按下文[本地开发](#本地开发)从源码构建；上游安装包不包含本 fork 独有的改动。
2. 启动 cursor-byok，打开 **Cursor 配置**，按提示初始化本地 CA（证书颁发机构）。
3. 在模型设置中添加模型，填写服务地址、API Key 和模型名称，然后保存并运行 **测试**。
4. 确认测试通过后，保持 cursor-byok 运行。
5. **首次升级 Cursor 或首次配置模型后，完全退出并重新启动 Cursor，然后新开一个对话**。在模型列表中选择已配置的模型，开始使用 Agent。

基础安装步骤、配置说明和常见问题可参考[上游中文使用指南](https://docs.leokun.cn/zh/docs)；本 fork 的差异以本 README 和本仓库发布说明为准。

> [!WARNING]
> 当前源码中的应用内更新地址和更新验签公钥仍沿用上游配置，**更新检查并非指向本 fork**。独立发布前需要完成下文[自动检查与版本发布](#自动检查与版本发布)中的更新源与签名配置；在此之前，请从本 fork 发布页手动获取包含修复的版本。

> [!TIP]
> 首次升级 Cursor 或首次完成配置后，必须完全退出并重新启动 Cursor，再新开一个对话。配置前已经打开的对话不会加载新连接；使用自定义模型时，请在模型列表中手动选择该模型，不要选择 **Auto**。

### BYOK 重启后继续旧会话

正常检查点使用 32 字节 Blob 标识保存历史，重启后应能继续原会话，不需要每次新开对话。本分支还提供经授权的一次性内联历史导入：在旧会话发送新消息时，严格校验旧 JSON 消息及已完成工具调用，转换为当前格式，将 Blob 同步并收到 Cursor 确认后，再继续模型调用；成功发布的新检查点只含当前格式的历史引用。

导入会保留历史正文、`reasoning_content` 思考内容与 `reasoning_signature` 重放签名，并转换成当前检查点结构；不会重新执行历史中已完成的工具，也不会丢弃无法识别的内容。混合引用与内联内容、缺失工具结果、未知消息字段或待执行工具等无法可靠导入的情况会明确报错。此入口不用于恢复旧格式的未完成工具执行；普通当前格式的工具恢复路径不变。

使用包含此修复的构建，先保存文件、完全退出旧 BYOK，再启动新构建，在**原会话**发送短消息验证。不要清理数据库、重置证书或重新授权账号。模拟重启回归测试不等于对所有真实旧会话的恢复保证。

## 模型配置

每个模型配置都是独立的上游通道，可以单独设置服务商、协议、凭据和生成参数。

![模型设置页面](./images/en-model-1.png)

### 类型与协议选择

| 模型系列 | 模型类型 | 请求协议 |
| --- | --- | --- |
| Claude 系列 | **Anthropic** | Messages API |
| GPT / OpenAI 系列 | **OpenAI** | **Responses API** |
| 其他模型 | **OpenAI** | **Chat Completions API** |

GPT 系列建议使用 **Responses API**。如果使用 Chat Completions，可能无法保留提示词缓存，导致速度变慢和费用增加。

### 常用字段

- **模型类型**：选择 OpenAI 或 Anthropic，决定上游接口格式。
- **请求协议**：OpenAI 类型需要继续选择 Responses API 或 Chat Completions API。
- **服务器地址**：可以填写服务商基础地址，让应用按协议追加标准端点，也可以填写完整请求 URL 并原样使用。
- **API Key**：填写上游服务要求的访问密钥。密钥保存在本机，用于发送模型请求。
- **模型名称**：填写服务商接口接受的模型标识，也可以使用 **获取模型** 读取服务商返回的模型列表。
- **显示名称**：Cursor 模型列表中显示的名称，不会改变发送给上游的模型标识。
- **备注**：显示在 Cursor 的模型说明中。

还可以根据模型能力设置上下文窗口 Token、最大输出 Token、推理或思考强度、自定义 Headers，以及 OpenAI 或 Anthropic 的额外参数。自定义 Headers 和额外参数必须是 JSON 对象，只应填写服务商明确支持的字段。

保存配置后运行 **测试**，确认地址、协议、API Key、模型标识和流式响应都正常，再在 Cursor 中使用该模型。

### Claude OAuth 订阅连接

1. 打开插件管理；如果应用提示，先初始化插件运行环境。
2. 选择 **Claude OAuth**，点击 **Sign in with Claude**，在同机浏览器中完成授权。
3. 同步模型目录，启用上游返回的模型，再运行简短连接测试。
4. 在插件账号管理中查看额度、额外消费和余额；需要时手动刷新。

浏览器必须与服务端在同一台机器上，且 localhost 回调可达。插件不提供凭据文件导入或 API Key 自动兜底。更多限制见 [Claude OAuth 插件说明](./server/plugins/build-in/claude-auth/README.md)。

## TAB 补全服务

Cursor 的 Tab 补全由独立的 TAB 服务处理，不经过模型通道。你可以在 **系统设置 → TAB 设置** 中选择以下模式：

- **使用公益服务（默认）**：使用项目作者部署的公共服务，无需额外配置。
- **直连**：直接连接当前 Cursor 账号对应的官方 TAB 服务，适合账号拥有官方额度的情况。
- **自定义**：自行部署 [`cursor-tab-server`](https://github.com/leookun/cursor-byok/tree/archive/v0.0.49/cursor-tab-server)，然后填写 TAB 服务地址。

修改 TAB 设置后，建议重启 Cursor 并新开一个对话，确保新的连接方式生效。

## 与官方账号并存

新版设计支持 cursor-byok 与 Cursor 官方服务并存：

- 直接在 Cursor 中登录自己的账号。如果之前使用旧版生成的 fake 账户，请先退出该账户，再登录自己的账号。
- 账号拥有官方额度时，官方模型和本地模型可以随时切换混用。
- **Auto 只使用官方模型**，不会自动使用你配置的本地模型。账号没有官方额度时，请手动选择自己配置的模型。
- 插件、代码库索引等 Cursor 功能可以继续使用。

## 数据流转

```text
Cursor ──Agent 请求 / 工具结果──> 本地服务（协议适配 → Agent 执行循环）
  ^                                      │
  │                                      ├──普通模型通道──> 你配置的模型 API
  └────流式响应 / 下一轮工具请求─────────────┤
                                         └──插件模型通道──> 选择可用账号 → 模型 API

本地服务 ──读写──> 本机 SQLite / 插件私有存储（会话、配置、账号凭据与状态）
本地服务启动 ──> 后台刷新循环（立即一次，之后每 60 秒）
                        └──查询用量 / 按需刷新凭据──> 更新账号状态，供后续请求选择
```

后台刷新不会新建 Cursor 对话；一次请求开始时选定账号，刷新结果影响后续选择。API Key、模型配置、应用设置和插件凭据保存在本机，不代表使用 OS 钥匙串加密。模型请求与 OAuth/用量请求仍会发送到相应服务商，请遵守其隐私政策和计费规则。

## 项目结构

```text
cursor-byok/                           # 桌面应用与本地模型网关
├── apps/desktop/                      # 桌面产品入口
│   ├── src/                          # 前端界面
│   │   ├── features/                 # 首页、模型、插件、调用记录与设置
│   │   ├── shell/                    # 窗口框架与页面布局
│   │   ├── shared/                   # 共享 UI、状态、API 与平台能力
│   │   ├── i18n/                     # 本地化运行时与语言目录
│   │   └── styles/                   # 全局主题与排版
│   └── src-tauri/                    # 桌面生命周期、打包与更新
├── server/                           # 本地服务
│   ├── src/                          # Rust 服务实现
│   │   ├── cursor/                   # Cursor 协议、会话与工具适配
│   │   ├── run/                      # Agent 执行循环与工具轮次
│   │   ├── provider/                 # 模型供应商请求与流式响应适配
│   │   ├── plugin/                   # 插件运行、状态与资源选择
│   │   ├── model/                    # 会话、模型与运行数据定义
│   │   ├── store/                    # SQLite 持久化
│   │   ├── control/                  # 桌面管理 API
│   │   ├── local_app/                # Cursor 账号、证书、进程与代理集成
│   │   └── search/                   # Web 与 Semble 搜索接入
│   ├── plugins/build-in/             # 内置认证插件
│   │   └── claude-auth/              # Claude OAuth、凭据刷新与用量查询
│   ├── prompt/                       # Cursor 各工作模式的提示词
│   └── migrations/                   # 数据库结构变更
├── crates/semble-core/               # 本地代码索引与搜索核心库
├── protocols/cursor/                 # Cursor 协议定义
├── support/                          # 仓库辅助设施
│   ├── cursor-protocol-extractor/    # 协议提取与 Go 代码生成
│   ├── cursor-capture/               # 协议抓取与调试
│   └── benchmarks/                   # 搜索与索引基准测试
├── .github/workflows/                # GitHub 自动化入口
│   ├── ci.yml                        # 推送与 PR 的代码检查
│   └── release.yml                   # 版本标签触发的跨平台发布
├── images/                           # README 展示图片
├── Cargo.toml                        # Rust 工作区配置
└── Makefile                          # 开发、检查和构建命令
```

## 本地开发

### 环境要求

- Rust 工具链和 Cargo
- Node.js 22 与 npm
- Tauri 2 的系统构建依赖；Linux 安装列表见 [CI 工作流](./.github/workflows/ci.yml)
- Deno 2.9.6（运行插件检查和测试时需要）
- Docker（仅在构建 Docker 镜像时需要）

### 安装依赖

```bash
npm --prefix apps/desktop ci
```

### 启动开发环境

启动桌面前端：

```bash
make dev-web
```

启动桌面应用：

```bash
make dev-desktop
```

### 检查与构建

运行完整检查：

```bash
make check
```

分别构建各部分：

```bash
make build-web       # 构建桌面前端
make build-server    # 构建 Rust 本地服务
make build-desktop   # 使用本地签名密钥构建 Tauri 桌面安装包
make build-docker    # 构建 Docker 镜像
```

`make check` 不包含插件检查；修改插件时还需单独执行：

```bash
cd server/plugins/build-in/claude-auth
deno task check
deno task lint
deno task fmt
deno task test
deno task test:host
```

## 自动检查与版本发布

**普通推送不会自动生成安装包。** 本仓库区分代码检查与正式发布：

| 操作 | 工作流 | 结果 |
| --- | --- | --- |
| 推送到 `main` 或提交 PR | [CI](./.github/workflows/ci.yml) | Rust 格式、Clippy、测试；插件 Deno 检查与测试；前端类型与生产构建；Windows/macOS 桌面 Clippy。不上传桌面安装包。 |
| 推送 `v*` 标签 | [Release desktop app](./.github/workflows/release.yml) | 校验发布条件后，为 Linux x86_64、Windows x86_64、macOS ARM64/x86_64 构建并发布安装包与更新清单。 |
| 只推送其他分支、只在本地创建标签，或普通推送已存在的标签 | 无对应的新发布触发 | 不会产生新的桌面 Release。 |

### fork 后需要检查的配置

1. **启用 Actions**：在本 fork 的 **Actions** 页面检查工作流是否启用。GitHub fork 的工作流可能默认停用；若普通 `main` 推送连 CI 都没有记录，先检查这一项及仓库 Actions 策略。
2. **配置自己的更新签名**：fork 不会继承上游 Actions Secrets。当前发布流程必须有 `TAURI_SIGNING_PRIVATE_KEY`，密钥有密码时还需 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`。生成自己的签名密钥，将私钥仅保存在安全位置和 Actions Secret 中，不能提交到仓库。
3. **切换更新源和公钥**：将 [Tauri 更新配置](./apps/desktop/src-tauri/tauri.conf.json)中的 `plugins.updater.pubkey` 换成对应公钥，`endpoints` 指向本 fork；同时修改 [Windows 便携版更新地址](./apps/desktop/src-tauri/src/update/mod.rs)。只改下载链接不能完成独立更新配置。
4. **使用新版本并同步版本号**：标签必须等于 `v<桌面版本号>`。同步 [package.json](./apps/desktop/package.json)、[Tauri 配置](./apps/desktop/src-tauri/tauri.conf.json)和 [桌面 Cargo.toml](./apps/desktop/src-tauri/Cargo.toml)，并更新 [npm 锁文件](./apps/desktop/package-lock.json)与 [Cargo.lock](./Cargo.lock)。不要覆盖已有标签或已发布版本。
5. **由仓库所有者触发**：现有发布工作流要求标签推送者等于仓库所有者，且标签提交已包含在远端 `main` 中。满足条件后推送新 `v*` 标签才会触发发布；该流程没有手动运行入口。

发布流程先生成草稿，所有平台构建和更新清单处理成功后才发布为 Latest。已有标签不会因 `main` 更新而移动；下载旧版或上游安装包也不会包含最新源码修复。

> 本节说明的是仓库中工作流的触发条件，不代表已确认 GitHub 端 Actions 开关、Secrets 或最近运行状态。实际失败原因请查看[本 fork 的 Actions 记录](https://github.com/Roshin0320/cursor-byok/actions)。

## 路线与上游

本 fork 重点维护 Cursor 兼容性、Claude OAuth 用量与账号选择，以及本地运行稳定性。上游的长期规划见[上游发布路线图](https://github.com/leookun/cursor-byok/discussions/32)，不代表本 fork 对所有计划作出承诺。

## 反馈与上游社区

- 本 fork 的修复与增强问题：[本仓库 Issues](https://github.com/Roshin0320/cursor-byok/issues)
- 上游文档：[中文使用指南](https://docs.leokun.cn/zh/docs)
- 上游项目：[leookun/cursor-byok](https://github.com/leookun/cursor-byok)
- 上游 Telegram 社区：[cursor_byok](https://t.me/cursor_byok)
- 上游 QQ 群：`1095916242`、`1094411438`、`1095918002`、`1094419321`

提交问题时，请附上操作系统、cursor-byok 版本、模型类型、请求协议、已脱敏的服务地址、错误信息和复现步骤。请勿公开 API Key 或其他凭据。

## 参与贡献

欢迎提交 Issue 和 Pull Request。提交代码前请先阅读项目中的开发说明，并运行 `make check` 确认格式、测试和前端构建检查通过。

## 许可证

本项目采用 [MIT License](./LICENSE) 开源。
