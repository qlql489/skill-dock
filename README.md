<div align="center">

<img src="public/skill-dock-icon.png" alt="SkillDock Logo" width="120" />

# SkillDock

### 一个应用，统一管理所有 AI Agent 的 Skills

[![Release](https://img.shields.io/github/v/release/qlql489/skill-dock?style=flat-square&color=3b82f6)](https://github.com/qlql489/skill-dock/releases/latest)
[![Platform](https://img.shields.io/badge/platform-macOS%2011%2B%20%7C%20Windows%2010%2B%20%7C%20Linux%20x64-blue?style=flat-square)](#)
[![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?style=flat-square&logo=tauri&logoColor=white)](https://tauri.app)
[![Built with](https://img.shields.io/badge/built%20with-Rust%20%2B%20TypeScript-C12127?style=flat-square)](#)

**[中文](README.md)** | **[English](README_EN.md)**

<p align="center">
  <a href="#主要功能">功能</a> ·
  <a href="#界面预览">界面预览</a> ·
  <a href="#架构概览">架构概览</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#更多文档">在线文档</a>
</p>

</div>

## SkillDock 是什么

SkillDock 是一个把散落在各个 AI Agent 目录里的技能（Skills）收拢到一个桌面工作台的统一管理工具。

本地文件夹、Git 仓库、压缩包与技能市场里的技能统一纳入管理，再以符号链接的方式安装到 Claude Code、Codex、Cursor、Gemini CLI 等 38+ 个 Agent 的技能目录——磁盘上始终只有一份文件，改完即生效，卸载干净不留残余；配合中央仓库 Git 双向同步与状态清单，多台电脑之间可以一键保持同步。

<a id="界面预览"></a>
## 界面预览

<img src="img/main.png" alt="SkillDock 主界面：中央技能库" width="960" />

使用隔离的示例技能集截取，不包含个人数据。

<a id="快速开始"></a>
## 快速开始

### 下载

**macOS**：从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载 `.dmg` 文件，双击安装。同时支持 Apple Silicon (arm64) 和 Intel (x86_64)。

如果 macOS 提示「无法验证开发者」或「Apple 无法检查此 App 是否包含恶意软件」，按下面步骤放行：

1. 先尝试双击打开一次，让系统弹出拦截提示
2. 打开「系统设置」→「隐私与安全性」
3. 滚动到「安全性」区域，点击「仍要打开」
4. 输入登录密码确认后，再次打开 SkillDock

「仍要打开」按钮通常只会在你第一次被拦截后的约 1 小时内出现。

**Windows**：从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载 `.msi` 安装包运行。

**Linux (x64)**：从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载 `.deb` 或 `.AppImage`：

```sh
# Debian / Ubuntu 安装 .deb
sudo apt install ./SkillDock-v*-Linux-x64.deb

# 或直接运行免安装 .AppImage（支持应用内自动更新）
chmod +x SkillDock-v*-Linux-x64.AppImage
./SkillDock-v*-Linux-x64.AppImage
# 注：Ubuntu 24.04 若未安装 libfuse2，可加 APPIMAGE_EXTRACT_AND_RUN=1 运行
```

### 从源码构建

前置要求：Node.js 18+、Rust 工具链、[pnpm](https://pnpm.io)

```sh
pnpm install
pnpm dev            # 开发模式（Vite HMR + 原生窗口）
pnpm tauri:build    # 本地打包（.app / .dmg，不含更新签名产物）
```

### 使用流程

1. 点左栏「添加skills」，选一个本地文件夹、Git 仓库或 `.zip`/`.skill` 压缩包作为来源，应用会递归索引所有 `SKILL.md`
2. 在「agents」页确认你的 Agent 已被检测/启用（38+ 个内置目标，兼容 `~/.agents/skills` 的 Agent 自动关联共享目录，也可添加自定义目录）
3. 在「中央技能库」点开任意技能，打开 Agent 开关即完成安装——安装是符号链接，Agent 立即可见
4. 需要跨电脑同步时，在「设置 → 中央仓库」绑定一个私有 Git 仓库；另一台电脑填同一个地址即可一键同步并自动对齐 Agent

<a id="主要功能"></a>
## 主要功能

### 🔗 一个技能库，所有 Agent 共用
把散落在 `~/.claude/skills/`、`~/.codex/skills/` 等目录里的技能收拢到同一个中央技能库
- 本地文件夹、Git 仓库（自动识别并截断子目录链接）、`.zip` / `.skill` 压缩包三种来源，递归索引全部 `SKILL.md`
- 平铺 / 按来源、单行列表 / 多列卡片视图，支持全局 `⌘K` 快速跳转、筛选、搜索与自定义排序
- 启动时和每 30 分钟自动检查来源更新（本地按文件变更，Git 按 `git ls-remote`）
- 本地来源有文件监听，改动实时同步到所有已安装的 Agent

### 🔄 跨机 Git 双向同步 & 状态迁移
让多台电脑（macOS / Windows / Linux）轻松保持技能与安装关系一致
- **存储与状态分离**：新安装默认中央仓库独立在 `~/SkillDock/skills`，与应用运行状态目录 `~/.skill-dock/` 物理分离；老用户可在设置页一键安全迁移并自动重连软链
- **双向 Git 同步**：中央仓库和任意本地来源均可绑定远端 Git 地址，同步前展示本地改动与远端提交预览，执行 `commit → pull --rebase → push`（冲突自动中止变基保护现场）
- **可移植状态清单（`.skilldock-sync.json`）**：中央仓库默认随 Git 同步不含本机绝对路径与 UUID 的逻辑清单；新电脑只需绑定同一个中央仓库 Git 地址，即可自动识别并修正本机 Agent 路径、跳过未装 Agent、拉取关联仓库并重建软链；反向推送时按 Agent 合并，不抹除其他机器专属 Agent 的记录
- **离线导出 / 导入向导**：无 Git 场景下也可导出纯逻辑 JSON 快照，导入时逐项核对本机 Agent 状态与目录地址

### 🖥 一键安装到任意 Agent
安装就是建立符号链接：磁盘上始终只有一份文件
- 内置 38+ 主流 Agent 目标（Claude Code、Codex、Cursor、Gemini CLI、Trae、CodeBuddy、Kiro、Qwen Coder、Qoder、MiMo、ZCode 等），启动时自动检测
- **通用 skills 目录节点（`~/.agents/skills`）**：兼容该共享目录的 Agent 自动关联，一次安装多端共用，避免重复软链
- 支持跨 Agent 一键复制、自定义 Agent 目录与额外观察目录

### 📁 本机与项目级 Skill 管理
- **本机 skill 管理**：扫描各 Agent 目录中已存在但未纳管的技能，支持一键收编进中央仓库并自动改指关联软链
- **项目 skill 管理**：注册本地代码仓库，集中管理项目内的 `.claude/skills` 等目录，支持启停、与中央库双向比对更新及收编

### ⌨️ 命令行 `skilldock` CLI & 内置 Agent 助手
- 同一个二进制兼作 CLI（`skilldock status / skills / sources / agents / groups / market / install / doctor`），支持 `--json`、`--dry-run`，不启动 GUI 窗口
- 内置 `skilldock` 操作技能，一键装到你的 AI Agent 后，可直接用自然语言让 Agent 帮你查询、安装、卸载或体检技能

### 📦 技能市场
不离开应用就能发现和安装新技能
- 内置 [skills.sh](https://skills.sh)、腾讯 SkillHub、ClawHub 三个市场的搜索与热门榜单
- 支持自选安装目标仓库（默认中央仓库，也可切到任一本地来源）

### 🗂 组合与待办
- 「组合」把一组技能打包，一键批量安装/卸载到所选 Agents
- 「待办」页集中呈现失效/冲突软链、有更新的来源与未检测到的 Agent

### 🩺 安全的更新与卸载
- 更新检查是**被动的**：只比较远端 SHA，绝不自动拉取——因为软链直连，pull 会立即传导到每个 Agent
- 应用更新前提供 git diff 级别的逐文件预览，确认后才落盘
- 符号链接所有权保护：真实目录永不覆盖；外部软链只在显式确认后替换
- 彻底删除会先卸干净所有软链，目录进废纸篓可恢复

### 🌐 网络代理、自动更新与外观
- **网络代理**：默认自动探测本机常见 HTTP / SOCKS5 代理端口，也支持自定义或关闭直连
- **应用内自动更新**：每 10 分钟静默检查新版本，minisign 签名校验，设置页一键下载升级
- **外观**：六种预设主题色 + 自定义取色器，即时生效并持久化

<a id="架构概览"></a>
## 架构概览

- **桌面容器**：基于 Tauri 2.0 构建，安装体积小、启动快
- **前端界面**：Vite + 原生 TypeScript（无框架），按页面拆分视图模块
- **本地能力**：Rust 侧负责扫描、软链管理、Git 双向同步、状态迁移、市场下载与 CLI
- **安装模型**：中央技能库 → 符号链接 → 各 Agent 目录；启动时对账（reconcile），失效/冲突链接如实标出

## 技术栈

| 层级 | 技术选型 |
|------|----------|
| **桌面框架** | [Tauri 2.0](https://tauri.app) — 基于 Rust 的轻量级桌面框架 |
| **前端** | Vite + 原生 TypeScript（无框架） |
| **后端** | Rust（Tokio 异步运行时） |
| **Git 操作** | 系统 `git` 二进制（带超时、代理注入与冲突保护） |
| **市场下载** | 系统 `curl` + 安全解压 |
| **内容哈希** | blake3（用于更新检测） |
| **文件监听** | notify |
| **文档站** | VitePress + GitHub Pages |
| **自动更新** | tauri-plugin-updater（minisign 签名校验） |

## 数据目录与中央仓库

SkillDock 将**运行状态**与**技能存储**物理分离：

1. **应用数据目录**（不进 Git）：新安装默认在 `~/.skill-dock/`；从旧版 Skill Manager 升级时沿用 `~/.skill-manager/`，配置零丢失：
   - `state.json` — 本机来源索引、Agent 路径、软链台账与偏好设置
   - `repos/<uuid>/` — 第三方 Git 来源的本地只读克隆缓存
2. **中央仓库**（纯 Skill 文件，可独立绑定 Git 同步）：新安装默认在 `~/SkillDock/skills/`（可在设置页更改并一键迁移）：
   - 存放收编、市场安装或自建的技能目录
   - 开启状态清单同步时自动维护 `.skilldock-sync.json`（不含本机绝对路径与缓存）

技能本体永远留在你的来源目录，`state.json` 只记录索引与软链关系——删掉应用，技能文件原封不动。

## 常见问题

### SkillDock 依赖什么运行？

独立运行，无外部依赖。添加 Git 来源、使用跨机 Git 同步或技能市场时需要系统 `git` / `curl`（macOS 与主流 Linux 自带，Windows 建议安装 Git for Windows）。

### 安装技能会动我 Agent 目录里已有的东西吗？

不会。SkillDock 只创建/移除自己建立的符号链接；对真实目录永远拒绝写入，对外部软链只在显式确认后替换。「本机 skill 管理」页可以把已存在的技能安全收编进库，而不是覆盖它们。

### 支持哪些 Agent？

内置 38+ 目标（启动时按本机环境自动探测启用），支持共享目录节点与自定义目录，详见 [在线文档](https://qlql489.github.io/skill-dock/)。

<a id="更多文档"></a>
## 更多文档

- 文档目录：[`docs/`](docs)
- 本地预览：`pnpm docs:dev`
- 在线文档：<https://qlql489.github.io/skill-dock/>

## 开发者：发布新版本

```sh
# 1. 修改 package.json 的 version（唯一版本号源）
# 2. 同步版本号到 Cargo.toml / Cargo.lock（CI 会强校验一致性）
pnpm sync:version
# 3. 提交代码、打 tag 并推送，CI 自动构建四端产物（macOS arm64/x64、Windows x64、Linux x64）并生成 latest.json
git commit -am "release: v0.2.1"
git tag -a v0.2.1 -m "SkillDock v0.2.1"
git push origin main v0.2.1
```

构建签名密钥与 GitHub secrets 的一次性配置见 [`.github/workflows/release.yml`](.github/workflows/release.yml) 头部说明。

### 作者

本软件由 [jacob](https://github.com/qlql489) 独立开发
