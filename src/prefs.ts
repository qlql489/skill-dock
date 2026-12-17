// 应用级偏好（存后端 state.json 的 ui 段）。主题色走 appearance.ts；
// 这里是「添加来源默认勾选 Agents」「显示已关联的 Agent」开关与
// 「中央仓库路径」：启动时预载一份内存缓存，设置页（同步渲染）、
// 发现页收编弹窗直接读缓存，写操作先更缓存再落盘。

import { api } from "./api";
import type { ProxySettings } from "./types";

let addDefaultInstallTargets = true;

export function getAddDefaultInstallTargets(): boolean {
  return addDefaultInstallTargets;
}

/** 启动时调用；旧后端没有该命令时保持默认 true（= 原行为）。 */
export async function loadAddDefaultInstallTargets(): Promise<void> {
  try {
    addDefaultInstallTargets = await api.getAddDefaultInstallTargets();
  } catch {
    // 静默走默认
  }
}

/** 保存失败时回滚缓存并抛错（调用方 toast）。 */
export async function setAddDefaultInstallTargets(enabled: boolean): Promise<void> {
  const prev = addDefaultInstallTargets;
  addDefaultInstallTargets = enabled;
  try {
    await api.setAddDefaultInstallTargets(enabled);
  } catch (e) {
    addDefaultInstallTargets = prev;
    throw e;
  }
}

// ----- Agents 页：已关联 Agent 是否单列显示 -----

let showLinkedAgents = true;

export function getShowLinkedAgents(): boolean {
  return showLinkedAgents;
}

/** 启动时调用；旧后端没有该命令时保持默认 true（= 单列展示）。 */
export async function loadShowLinkedAgents(): Promise<void> {
  try {
    showLinkedAgents = await api.getShowLinkedAgents();
  } catch {
    // 静默走默认
  }
}

/** 保存失败时回滚缓存并抛错（调用方 toast）。 */
export async function setShowLinkedAgents(enabled: boolean): Promise<void> {
  const prev = showLinkedAgents;
  showLinkedAgents = enabled;
  try {
    await api.setShowLinkedAgents(enabled);
  } catch (e) {
    showLinkedAgents = prev;
    throw e;
  }
}

// ----- 中央仓库路径（收编默认目的地）-----

/** 生效路径（绝对路径）。预载完成前先给内置默认，仅影响瞬时显示。 */
let vaultPath = "~/SkillDock/skills";

export function getVaultPath(): string {
  return vaultPath;
}

/** 启动时调用；旧后端没有该命令时保持内置默认。 */
export async function loadVaultPath(): Promise<void> {
  try {
    vaultPath = await api.getVaultPath();
  } catch {
    // 静默走默认
  }
}

/** 保存失败时回滚缓存并抛错（调用方 toast）。 */
export async function setVaultPath(path: string): Promise<void> {
  const prev = vaultPath;
  vaultPath = path;
  try {
    await api.setVaultPath(path);
    await loadVaultPath();
  } catch (e) {
    vaultPath = prev;
    throw e;
  }
}

/** 更改并可选迁移中央仓库路径，成功后刷新本地缓存。 */
export async function migrateVaultPath(path: string, moveFiles: boolean) {
  const res = await api.migrateVaultPath(path, moveFiles);
  vaultPath = res.new_path;
  return res;
}

// ----- 中央仓库 Git 同步是否包含可移植状态清单（.skilldock-sync.json）-----

let vaultSyncManifest = true;

export function getVaultSyncManifest(): boolean {
  return vaultSyncManifest;
}

export async function loadVaultSyncManifest(): Promise<void> {
  try {
    vaultSyncManifest = await api.getVaultSyncManifest();
  } catch {
    // 静默走默认 true
  }
}

export async function setVaultSyncManifest(enabled: boolean): Promise<void> {
  const prev = vaultSyncManifest;
  vaultSyncManifest = enabled;
  try {
    await api.setVaultSyncManifest(enabled);
  } catch (e) {
    vaultSyncManifest = prev;
    throw e;
  }
}

// ----- 市场安装仓库（默认中央仓库）-----

/** 本地来源 id；空串 = 中央仓库。预载完成前按默认值显示。 */
let marketTargetSourceId = "";

export function getMarketTargetSourceId(): string {
  return marketTargetSourceId;
}

/** 启动时调用；旧后端没有该命令时保持默认（中央仓库）。 */
export async function loadMarketTarget(): Promise<void> {
  try {
    marketTargetSourceId = (await api.getMarketTarget()).source_id;
  } catch {
    // 静默走默认
  }
}

/** 保存失败时回滚缓存并抛错（调用方 toast）。 */
export async function setMarketTargetSourceId(sourceId: string): Promise<void> {
  const prev = marketTargetSourceId;
  marketTargetSourceId = sourceId;
  try {
    await api.setMarketTarget(sourceId);
  } catch (e) {
    marketTargetSourceId = prev;
    throw e;
  }
}

// ----- 网络代理 -----

/** 设置页/更新检查共用的运行时快照；启动时预载。 */
let proxySettings: ProxySettings | null = null;

export function getProxySettingsCache(): ProxySettings | null {
  return proxySettings;
}

/** 更新插件只支持 HTTP(S) 代理（reqwest 未启用 SOCKS）；SOCKS 时返回空串。 */
export function getUpdaterProxyUrl(): string {
  const url = proxySettings?.effective_url ?? "";
  return /^https?:\/\//i.test(url) ? url : "";
}

export async function loadProxySettings(): Promise<ProxySettings | null> {
  try {
    proxySettings = await api.getProxySettings();
  } catch {
    // 旧后端/命令失败时保持未配置，网络操作按系统默认走。
  }
  return proxySettings;
}

/** 保存并返回后端解析后的最新状态（可能已把 127.0.0.1:7890 规范成 http://...）。 */
export async function saveProxySettings(enabled: boolean, url: string): Promise<ProxySettings> {
  const next = await api.setProxySettings(enabled, url);
  proxySettings = next;
  return next;
}

export async function detectProxy(): Promise<ProxySettings> {
  const next = await api.detectProxy();
  proxySettings = next;
  return next;
}
