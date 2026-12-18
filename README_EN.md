<div align="center">

<img src="public/skill-dock-icon.png" alt="SkillDock Logo" width="120" />

# SkillDock

### One app to manage Skills for all your AI agents

[![Release](https://img.shields.io/github/v/release/qlql489/skill-dock?style=flat-square&color=3b82f6)](https://github.com/qlql489/skill-dock/releases/latest)
[![Platform](https://img.shields.io/badge/platform-macOS%2011%2B%20%7C%20Windows%2010%2B%20%7C%20Linux%20x64-blue?style=flat-square)](#)
[![Tauri](https://img.shields.io/badge/Tauri-2.0-FFC131?style=flat-square&logo=tauri&logoColor=white)](https://tauri.app)
[![Built with](https://img.shields.io/badge/built%20with-Rust%20%2B%20TypeScript-C12127?style=flat-square)](#)

**[中文](README.md)** | **[English](README_EN.md)**

<p align="center">
  <a href="#features">Features</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#getting-started">Getting Started</a> ·
  <a href="#docs">Docs</a>
</p>

</div>

## What is SkillDock

SkillDock is a desktop workbench that unifies all the skills scattered across your AI agent directories.

Skills from local folders, Git repositories, archives, or skill marketplaces are managed in one place and installed into the skill directories of 38+ agents (Claude Code, Codex, Cursor, Gemini CLI, and more) via symlinks — there is only ever one copy of each file on disk, edits take effect instantly, and uninstalling leaves nothing behind. With central vault Git sync and a portable sync manifest, you can keep multiple machines in sync with one click.

<a id="screenshots"></a>
## Screenshots

<img src="img/main.png" alt="SkillDock main window: central skill library" width="960" />

Captured with an isolated set of demo skills; no personal data is included.

<a id="getting-started"></a>
## Getting Started

### Download

**macOS**: grab the `.dmg` from [Releases](https://github.com/qlql489/skill-dock/releases) and double-click to install. Both Apple Silicon (arm64) and Intel (x86_64) are supported.

If macOS says the app "cannot be verified" or "contains malware", allow it like this:

1. Try double-clicking the app once so the system shows the blocking dialog
2. Open "System Settings" → "Privacy & Security"
3. Scroll to the "Security" section and click "Open Anyway"
4. Enter your login password, then open SkillDock again

The "Open Anyway" button usually only appears for about an hour after the first block.

**Windows**: download the `.msi` installer from [Releases](https://github.com/qlql489/skill-dock/releases) and run it.

**Linux (x64)**: download the `.deb` or `.AppImage` from [Releases](https://github.com/qlql489/skill-dock/releases):

```sh
# Debian / Ubuntu (.deb)
sudo apt install ./SkillDock-v*-Linux-x64.deb

# Or run the portable .AppImage (supports in-app auto-updates)
chmod +x SkillDock-v*-Linux-x64.AppImage
./SkillDock-v*-Linux-x64.AppImage
# Tip: on Ubuntu 24.04 without libfuse2, prefix with APPIMAGE_EXTRACT_AND_RUN=1
```

### Build from source

Prerequisites: Node.js 18+, the Rust toolchain, and [pnpm](https://pnpm.io)

```sh
pnpm install
pnpm dev            # dev mode (Vite HMR + native window)
pnpm tauri:build    # local package (.app / .dmg, no updater artifacts)
```

### Typical workflow

1. Click "Add skills" in the sidebar and add a local folder, Git repo, or `.zip`/`.skill` archive — every `SKILL.md` gets indexed recursively
2. In the "agents" page, confirm your agents are detected/enabled (38+ built-in targets; agents sharing `~/.agents/skills` link automatically, or add any custom directory)
3. Open any skill in the library and flip an agent toggle — installation is a symlink, visible to the agent immediately
4. To sync across machines, bind a private Git repo to the Central Vault in Settings; bind the same Git URL on another machine to pull and auto-reconcile agents in one click

<a id="features"></a>
## Features

### 🔗 One library, every agent
Collect skills scattered across `~/.claude/skills/`, `~/.codex/skills/` and friends into a single central library
- Three source types: local folders, Git repos (web subdirectory URLs auto-normalized), and `.zip` / `.skill` archives — all indexed recursively
- Flat / by-source tabs, list / card grid views, `⌘K` command palette, search, filtering, and custom ordering
- Update checks at launch and every 30 minutes (file changes for local sources, `git ls-remote` for Git repos)
- Local sources are file-watched, so edits reach every installed agent in real time

### 🔄 Cross-machine Git bidirectional sync & migration
Keep skills and agent installations synchronized across macOS, Windows, and Linux
- **Separated storage & state**: new installs keep the Central Vault cleanly at `~/SkillDock/skills`, decoupled from runtime state in `~/.skill-dock/`; existing users can migrate in one click with automatic symlink repointing
- **Bidirectional Git sync**: bind any local source or the Central Vault to a Git remote, preview local changes & remote commits, and run `commit → pull --rebase → push` (conflicts auto-abort rebase safely)
- **Portable sync manifest (`.skilldock-sync.json`)**: optionally synced alongside the Central Vault without machine-specific absolute paths or UUIDs; a new machine binds the same vault Git URL to auto-detect local agents, fix paths, clone linked sources, and restore symlinks — merging per agent on push so other machines' agents are never wiped
- **Offline export / import wizard**: export a portable JSON snapshot and verify every local agent path before restoring

### 🖥 Install anywhere in one click
Installing is just a symlink: one copy of each file on disk
- 38+ built-in agent targets (Claude Code, Codex, Cursor, Gemini CLI, Trae, CodeBuddy, Kiro, Qwen Coder, Qoder, MiMo, ZCode, and more) — auto-detected at launch
- **Shared skills directory node (`~/.agents/skills`)**: compatible agents link to the shared node so one symlink serves all of them
- Cross-agent copy wizard, custom agents, and extra observed directories

### 📁 Local & project-level skill management
- **Local skills**: discover unmanaged skills inside agent folders and adopt them into the Central Vault while repointing existing symlinks
- **Project skills**: register local code workspaces to toggle, diff, adopt, or sync project-level `.claude/skills` directories with the central library

### ⌨️ `skilldock` CLI & built-in agent helper
- The same binary serves as a headless CLI (`skilldock status / skills / sources / agents / groups / market / install / doctor`) with `--json` and `--dry-run`
- Built-in `skilldock` helper skill lets your AI agents inspect, install, uninstall, and diagnose skills for you

### 📦 Skill marketplaces
Discover and install skills without leaving the app
- Search and trending leaderboards for [skills.sh](https://skills.sh), Tencent SkillHub and ClawHub
- Choose your target local repository (defaults to Central Vault)

### 🗂 Groups & pending items
- "Groups" bundle a set of skills and apply/remove them across selected agents in one action
- The "Pending" page gathers broken/conflicting symlinks, outdated sources, and undetected agents

### 🩺 Safe updates & uninstall
- Update checks are **passive**: only remote SHAs are compared, never auto-pulled — with direct symlinks a pull would propagate instantly to every agent
- Updates ship with a git-diff-level file preview; nothing changes until you confirm
- Symlink ownership protection: real directories are never overwritten; foreign symlinks are only replaced after explicit confirmation
- "Delete forever" uninstalls every symlink first and moves the folder to the trash, recoverable

### 🌐 Network proxy, auto-update & appearance
- **Network proxy**: auto-detects local HTTP / SOCKS5 proxy ports with manual override or direct mode
- **In-app auto-update**: silent checks every 10 minutes with minisign signature verification
- **Appearance**: six preset accent colors plus a custom color picker, applied instantly and persisted

<a id="architecture"></a>
## Architecture

- **Desktop shell**: built on Tauri 2.0 — small binary, fast startup
- **Frontend**: Vite + vanilla TypeScript (no framework), one view module per page
- **Local capabilities**: the Rust side handles scanning, symlink management, Git sync, state migration, marketplace downloads, and CLI
- **Install model**: central library → symlink → each agent directory; startup reconciliation flags broken/conflicting links honestly

## Tech Stack

| Layer | Technology |
|-------|------------|
| **Desktop framework** | [Tauri 2.0](https://tauri.app) — lightweight Rust-based desktop framework |
| **Frontend** | Vite + vanilla TypeScript (no framework) |
| **Backend** | Rust (Tokio async runtime) |
| **Git operations** | system `git` binary (with timeouts, proxy injection & conflict safety) |
| **Market downloads** | system `curl` + safe extraction |
| **Content hashing** | blake3 (for update detection) |
| **File watching** | notify |
| **Docs site** | VitePress + GitHub Pages |
| **Auto-update** | tauri-plugin-updater (minisign signature verification) |

## Data directory & Central Vault

SkillDock physically separates **runtime state** from **skill storage**:

1. **App data directory** (never committed to Git): `~/.skill-dock/` for new installs (upgrades from Skill Manager keep `~/.skill-manager/`):
   - `state.json` — local source index, agent paths, symlink ledger, and preferences
   - `repos/<uuid>/` — read-only local clones for third-party Git sources
2. **Central Vault** (pure skill files, ready for Git sync): defaults to `~/SkillDock/skills/` (configurable & migratable in Settings):
   - Stores adopted, marketplace-installed, or personal skills
   - Maintains `.skilldock-sync.json` when manifest sync is enabled (no machine-specific absolute paths or cache)

Skill files always stay in their source directories; `state.json` only records indexes and symlink relations — uninstall the app and your skills are untouched.

## FAQ

### What does SkillDock depend on?

Nothing external to run. System `git` / `curl` are needed only for Git sources, cross-machine Git sync, and marketplaces (bundled with macOS and most Linux distros; on Windows install Git for Windows).

### Will it touch things already in my agent directories?

No. SkillDock only creates/removes the symlinks it owns; real directories are always refused, and unknown symlinks are only replaced after explicit confirmation. The "Local skills" page can adopt existing skills into the library instead of overwriting them.

### Which agents are supported?

38+ built-in targets (auto-detected at launch), shared directory node, plus custom directories. See the [online docs](https://qlql489.github.io/skill-dock/) for details.

<a id="docs"></a>
## Docs

- Docs directory: [`docs/`](docs)
- Local preview: `pnpm docs:dev`
- Online: <https://qlql489.github.io/skill-dock/>

## For maintainers: releasing a new version

```sh
# 1. Bump the version in package.json (the single source of truth)
# 2. Mirror version into Cargo.toml / Cargo.lock (enforced by CI)
pnpm sync:version
# 3. Commit, tag, and push — CI builds all four targets (macOS arm64/x64, Windows x64, Linux x64) and publishes latest.json
git commit -am "release: v0.2.1"
git tag -a v0.2.1 -m "SkillDock v0.2.1"
git push origin main v0.2.1
```

One-time setup for the signing key and GitHub secrets is documented at the top of [`.github/workflows/release.yml`](.github/workflows/release.yml).

### Author

Built independently by [jacob](https://github.com/qlql489)
