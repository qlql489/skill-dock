# 下载安装

## 安装 SkillDock

### macOS

1. 从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载最新的 `.dmg`
2. 双击打开,把 SkillDock 拖进「应用程序」
3. 启动应用

同时支持 Apple Silicon (arm64) 和 Intel (x86_64)。

### Windows

从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载 `.msi` 安装包,双击运行,按向导完成安装。

### Linux (x64)

从 [Releases](https://github.com/qlql489/skill-dock/releases) 下载 `.deb` 或 `.AppImage`:

```sh
# Debian / Ubuntu 安装 .deb
sudo apt install ./SkillDock-v*-Linux-x64.deb

# 或直接运行免安装 .AppImage（支持应用内自动更新）
chmod +x SkillDock-v*-Linux-x64.AppImage
./SkillDock-v*-Linux-x64.AppImage
```

> Ubuntu 24.04 默认未预装旧版 `libfuse2`,如直接运行 `.AppImage` 提示 FUSE 相关错误,可加上环境变量运行:
> `APPIMAGE_EXTRACT_AND_RUN=1 ./SkillDock-v*-Linux-x64.AppImage`

## macOS 提示「无法验证开发者」怎么办

首次打开如果弹出「无法验证 App 是否包含恶意软件」或「无法打开,因为无法验证开发者」:

1. 先把弹窗关掉(点「完成」)
2. 打开「系统设置」→「隐私与安全性」
3. 滚动到「安全性」区域,点击「仍要打开」
4. 输入登录密码确认,再次打开 SkillDock

「仍要打开」按钮通常只在第一次被拦截后的约 1 小时内出现,出现后尽快点。

## 需要额外装什么吗

- 日常使用:**不需要任何额外依赖**
- 添加 GitHub 来源、跨机 Git 同步或使用技能市场:需要系统 `git` 和 `curl`(macOS 与主流 Linux 自带;Windows 建议安装 [Git for Windows](https://gitforwindows.org),它同时提供 `git` 和 `curl`)

## 下一步

去 [第一个技能](./first-skill) 装一个技能试试。
