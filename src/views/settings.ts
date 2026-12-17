// Settings shell — application preferences.  The shell owns navigation;
// section content is supplied by renderers so each section can grow without
// coupling it to the route. (Agent 管理已合并到 Agents 页，设置只留通用偏好。)

import { api } from "../api";
import { paintIcons } from "../icon";
import { store, tildePath } from "../store";
import { toast } from "../toast";
import { ACCENT_PRESETS, applyAccentColor, changeAccent, getAccent } from "../appearance";
import { getAddDefaultInstallTargets, setAddDefaultInstallTargets, getShowLinkedAgents, setShowLinkedAgents, getVaultPath, migrateVaultPath, getVaultSyncManifest, setVaultSyncManifest, getMarketTargetSourceId, setMarketTargetSourceId, getProxySettingsCache, loadProxySettings, saveProxySettings, detectProxy } from "../prefs";
import type { DetectedProxy, ProxySettings } from "../types";
import { openModal } from "../modal";
import { openGitSyncModal } from "../git-sync-modal";
import { openExportStateModal, openImportStateModal } from "../migration-modal";
import { reinstallBuiltinSkill } from "../builtin-skill";
import {
  UPDATER_ENABLED,
  UPDATER_DISABLED_REASON,
  checkForAppUpdate,
  downloadAndInstallUpdate,
  getAppVersion,
  getUpdateState,
  onUpdateState,
  relaunchToUpdate,
} from "../updater";

export type SettingsSectionId = "general";

export interface SettingsSectionContext {
  /** Section currently shown in the right-hand pane. */
  section: SettingsSectionId;
  /** The reserved right-hand content mount (`.settings-page__body`). */
  body: HTMLElement;
  /** Navigate to another settings section without knowing the hash format. */
  navigate: (section: SettingsSectionId) => void;
}

export type SettingsSectionRenderer = (context: SettingsSectionContext) => void;

export interface SettingsRenderOptions {
  section?: SettingsSectionId;
  renderers?: Partial<Record<SettingsSectionId, SettingsSectionRenderer>>;
}

const SECTION_META: Record<SettingsSectionId, { label: string; description: string; icon: string }> = {
  general: {
    label: "通用",
    description: "应用行为、外观与默认设置",
    icon: "settings",
  },
};

function isSettingsSection(value: string | undefined): value is SettingsSectionId {
  return value === "general";
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/\"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** 设置行里的代理状态文案。 */
function proxyLabel(proxy: ProxySettings | null): string {
  if (!proxy) return "…";
  if (!proxy.enabled) return "直连";
  if (proxy.configured_url) return proxy.configured_url;
  if (proxy.effective_url) return `自动 · ${proxy.effective_url}`;
  return proxy.detected_ready ? "自动 · 未检测到本地代理" : "自动 · 检测中…";
}

function defaultSectionRenderer(context: SettingsSectionContext): void {
  renderGeneralSection(context);
}

function renderGeneralSection({ body }: SettingsSectionContext): void {
  const snap = store.get();
  const githubSources = snap.sources.filter((source) => source.kind === "github").length;
  const proxy = getProxySettingsCache();
  // 市场安装仓库的可选项：中央仓库（默认）+ 各本地来源。
  // 中央仓库本身、旧版市场专用目录（<数据目录>/market）都不重复列出。
  const normPath = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const vaultLoc = normPath(getVaultPath());
  const dataLoc = normPath(snap.data_dir);
  const vaultInsideDataDir = vaultLoc === `${dataLoc}/skills` || vaultLoc.startsWith(`${dataLoc}/`);
  const legacyMarketLoc = `${dataLoc}/market`;
  const vaultSource = snap.sources.find(
    (s) => s.kind === "local" && normPath(s.location) === vaultLoc,
  );
  const vaultGitRemote = vaultSource?.git_remote ?? "";
  const marketRepoOptions = snap.sources
    .filter(
      (source) =>
        source.kind === "local" &&
        normPath(source.location) !== legacyMarketLoc &&
        normPath(source.location) !== vaultLoc &&
        source.name !== "中央仓库",
    )
    .map(
      (source) =>
        `<option value="${escapeHtml(source.id)}">${escapeHtml(source.name)}（${escapeHtml(tildePath(source.location))}）</option>`,
    )
    .join("");
  body.innerHTML = `
    <div class="settings-groups">
      <section class="settings-group" aria-labelledby="settings-appearance-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-appearance-title">外观</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>主题颜色</strong>
            <span>选择应用的主题色，立即生效并自动保存。</span>
          </div>
          <div class="accent-picker">
            <div class="accent-picker__presets">
              ${ACCENT_PRESETS.map(
                (p) => `
                <button class="accent-swatch" data-accent="${p.value}"
                        style="background:${p.value}"
                        title="${p.name}" aria-label="${p.name}">
                  <span class="accent-swatch__check">✓</span>
                </button>`,
              ).join("")}
              <label class="accent-swatch accent-swatch--custom" title="自定义颜色">
                <input type="color" data-accent-custom value="${escapeHtml(getAccent())}" />
                <span class="accent-swatch__check">✓</span>
              </label>
            </div>
            <code class="accent-picker__value" data-accent-value>${escapeHtml(getAccent())}</code>
          </div>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-add-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-add-title">添加来源</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>添加 skills 默认安装到已启用的 Agents</strong>
            <span>打开后，添加来源时的「全部安装」步骤会自动勾选 Agents 页里所有已启用的 Agents，点确定即完成安装。关闭后每次手动挑选。</span>
          </div>
          <button class="switch" data-add-default-targets role="switch" aria-checked="true" title="切换默认安装到已启用的 Agents">
            <span class="switch__thumb"></span>
          </button>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-agents-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-agents-title">Agents 列表</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>显示已关联的 Agent</strong>
            <span>关闭后，与「通用skills目录」共读同一目录的 Agent 不再单列，收进 Agents 页该目录的关联列表。</span>
          </div>
          <button class="switch" data-show-linked role="switch" aria-checked="true" title="切换是否单列显示已关联的 Agent">
            <span class="switch__thumb"></span>
          </button>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-sync-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-sync-title">同步</h3>
          </div>
          <span class="settings-group__status"><span class="badge-dot badge-dot--success"></span>本机</span>
        </header>
        <div class="settings-row" style="align-items:flex-start">
          <div class="settings-row__copy" style="min-width:280px">
            <strong>中央仓库</strong>
            <span>纯 Skill 文件存储目录（与运行状态分离），便于直接绑定 Git 做跨机同步。默认位于 <code>~/SkillDock/skills</code>。</span>
            ${
              vaultInsideDataDir
                ? `<span class="settings-row__result" style="color:var(--warn, #d97706);margin-top:4px;display:block">当前仍位于数据目录内，建议迁移到独立目录 <code>~/SkillDock/skills</code> 以避免状态文件与 Skill 混放。</span>`
                : ""
            }
          </div>
          <div style="display:flex;flex-direction:column;align-items:flex-end;gap:8px;flex-shrink:0;max-width:460px">
            <code data-vault-code title="${escapeHtml(getVaultPath())}" style="max-width:100%;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${escapeHtml(tildePath(getVaultPath()))}</code>
            <div style="display:flex;gap:6px;flex-wrap:wrap;justify-content:flex-end">
              ${
                vaultInsideDataDir
                  ? `<button class="btn btn--primary btn--sm" data-quick-migrate-vault style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="13"></span>迁至独立目录</button>`
                  : ""
              }
              <button class="btn btn--ghost btn--sm" data-vault-git-sync title="${vaultGitRemote ? escapeHtml(`已绑定：${vaultGitRemote}`) : "为中央仓库绑定远端 Git 进行双向同步"}" style="white-space:nowrap;flex-shrink:0"><span data-icon="git" data-size="13"></span>${vaultGitRemote ? "Git 同步" : "绑定 Git"}</button>
              <button class="btn btn--ghost btn--sm" data-change-vault style="white-space:nowrap;flex-shrink:0"><span data-icon="edit" data-size="13"></span>更改路径</button>
              <button class="btn btn--ghost btn--sm" data-open-vault style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="13"></span>打开文件夹</button>
            </div>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>随中央仓库同步状态清单</strong>
            <span>开启后，中央仓库 Git 同步会自动维护不含本机绝对路径的 <code>.skilldock-sync.json</code>（记录来源、Agent 安装关系与组合）。新电脑只需绑定同一个中央仓库 Git 即可一键识别并还原，建议使用私有仓库；普通本地仓不会写入该文件。</span>
          </div>
          <button class="switch" data-vault-sync-manifest role="switch" aria-checked="true" title="切换是否随中央仓库 Git 同步状态清单">
            <span class="switch__thumb"></span>
          </button>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>市场安装仓库</strong>
            <span>技能市场安装的技能会复制到这个本地仓库，默认中央仓库。切换只影响之后的安装，已装技能留在原处。</span>
          </div>
          <div class="settings-row__control">
            <select class="select" data-market-target style="width:340px;max-width:46vw" title="选择技能市场的默认安装仓库">
              <option value="">中央仓库（${escapeHtml(tildePath(getVaultPath()))}）</option>
              ${marketRepoOptions}
            </select>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>数据目录</strong>
            <span>状态文件、技能索引和 Git 缓存的存储位置（app 内部数据，不是 skill 本体）。</span>
          </div>
          <div class="settings-row__control settings-row__control--path">
            <code title="${escapeHtml(snap.data_dir)}">${escapeHtml(tildePath(snap.data_dir))}</code>
            <button class="btn btn--ghost" data-change-data title="目录迁移需要确认后执行"><span data-icon="edit" data-size="14"></span>更改目录</button>
            <button class="btn btn--ghost" data-open-data><span data-icon="folder" data-size="14"></span>打开文件夹</button>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>状态文件</strong>
            <span>保存来源、Agent、安装关系和组合配置。</span>
          </div>
          <div class="settings-row__control settings-row__control--path">
            <code title="${escapeHtml(snap.state_path)}">${escapeHtml(tildePath(snap.state_path))}</code>
            <button class="btn btn--ghost" data-reveal-state><span data-icon="external" data-size="14"></span>在访达中显示</button>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>离线状态导出与导入</strong>
            <span>不使用 Git 同步清单时的离线备份/手动迁移入口。导入时会逐项检测本机 Agent 状态与目录地址后再执行恢复。</span>
          </div>
          <div class="settings-row__control" style="display:flex;gap:8px;align-items:center">
            <button class="btn btn--ghost" data-export-state style="white-space:nowrap;flex-shrink:0"><span data-icon="download" data-size="14"></span>导出状态</button>
            <button class="btn btn--primary" data-import-state style="white-space:nowrap;flex-shrink:0"><span data-icon="upload" data-size="14"></span>导入状态</button>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>默认同步方式</strong>
            <span>Agent 目录通过符号链接指向来源 Skill，修改可实时生效。</span>
          </div>
          <div class="settings-segment" aria-label="默认同步方式">
            <span class="settings-segment__item is-active"><span data-icon="link" data-size="14"></span>符号链接</span>
            <span class="settings-segment__item is-disabled" title="当前版本暂不支持文件复制">文件复制</span>
          </div>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-cli-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-cli-title">Agent 助手</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>让 Agent 帮你操作 SkillDock</strong>
            <span>把 SkillDock 的操作说明装进中央仓库；装到 Agent 后，它就能帮你查有哪些 skill、装到指定 Agent、卸载、检查状态。启动时自动跟随版本更新；你手动改过说明则不覆盖。</span>
          </div>
          <div class="settings-row__control">
            <button class="btn btn--ghost" data-reinstall-builtin><span data-icon="refresh" data-size="14"></span>重新写入</button>
          </div>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-network-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-network-title">网络</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>网络代理</strong>
            <span>技能市场、Git 克隆/更新和应用更新使用这个代理。默认自动探测本机常见代理端口；关闭后市场与 Git 不再注入代理（应用更新沿用系统代理）。</span>
          </div>
          <div class="settings-row__control settings-row__control--path">
            <code data-proxy-code title="${escapeHtml(proxyLabel(proxy))}">${escapeHtml(proxyLabel(proxy))}</code>
            <button class="btn btn--ghost" data-change-proxy><span data-icon="edit" data-size="14"></span>配置</button>
          </div>
        </div>
      </section>

      <section class="settings-group" aria-labelledby="settings-update-title">
        <header class="settings-group__head">
          <div>
            <h3 id="settings-update-title">应用更新</h3>
          </div>
        </header>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>当前版本</strong>
            <span>启动后每 10 分钟自动检查新版本;下载安装始终需要手动确认。</span>
            <span class="settings-row__result" data-app-update-status aria-live="polite"></span>
          </div>
          <div class="app-update-version">
            <span class="settings-version" data-app-version>…</span>
            <span class="app-update-badge" data-app-update-badge hidden></span>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>应用更新</strong>
            <span data-app-update-hint>检查并安装 SkillDock 的新版本,安装完成后重启生效。</span>
          </div>
          <div class="settings-row__control app-update-control">
            <div class="app-update-progress" data-app-update-progress hidden>
              <div class="app-update-progress__fill" data-app-update-progress-fill></div>
            </div>
            <button class="btn btn--primary" data-app-update-action><span data-icon="refresh" data-size="14"></span>检查更新</button>
          </div>
        </div>
        <div class="settings-row">
          <div class="settings-row__copy">
            <strong>来源更新</strong>
            <span>检查 ${githubSources} 个 Git 来源是否有新的 Skill 或提交。</span>
            <span class="settings-row__result" data-update-result aria-live="polite"></span>
          </div>
          <button class="btn btn--primary" data-check-updates><span data-icon="refresh" data-size="14"></span>检查更新</button>
        </div>
      </section>
    </div>
  `;

  body.querySelector<HTMLButtonElement>("[data-open-data]")?.addEventListener("click", async () => {
    try { await api.openPath(snap.data_dir); }
    catch (error) { toast(`打开失败：${error}`, "error"); }
  });

  // ---- 中央仓库（纳入管理默认目的地）：查看 / 迁移 / 修改 / 打开 ----
  body.querySelector<HTMLButtonElement>("[data-open-vault]")?.addEventListener("click", async () => {
    try { await api.openPath(getVaultPath()); }
    catch (error) { toast(`打开失败：${error}`, "error"); }
  });
  body.querySelector<HTMLButtonElement>("[data-vault-git-sync]")?.addEventListener("click", () => {
    openGitSyncModal("vault", "中央仓库", () => {
      renderGeneralSection({ section: "general", body, navigate: () => {} });
    });
  });
  body.querySelector<HTMLButtonElement>("[data-export-state]")?.addEventListener("click", () => {
    openExportStateModal();
  });
  body.querySelector<HTMLButtonElement>("[data-import-state]")?.addEventListener("click", () => {
    void openImportStateModal();
  });

  const openVaultModal = (initialPath: string, defaultMoveFiles: boolean) => {
    const field = document.createElement("div");
    field.className = "col";
    field.style.gap = "12px";
    field.innerHTML = `
      <p class="field__hint" style="margin:0">中央仓库只存放纯 Skill 文件，与应用状态目录独立。支持 <code>~</code> 开头路径；留空恢复默认路径 <code>~/SkillDock/skills</code>。</p>
      <div class="row" style="gap:6px">
        <input class="input" data-vault-input value="${escapeHtml(initialPath)}"
               placeholder="~/SkillDock/skills" spellcheck="false" style="flex:1" />
        <button type="button" class="btn btn--ghost" data-pick-vault style="white-space:nowrap;flex-shrink:0"><span data-icon="folder" data-size="14"></span>选择</button>
      </div>
      <label class="row" style="gap:8px;align-items:flex-start;cursor:pointer;font-size:var(--fs-sm);color:var(--ink)">
        <input type="checkbox" data-vault-move ${defaultMoveFiles ? "checked" : ""} style="margin-top:3px" />
        <span>
          <strong>同时迁移现有技能并自动更新软链</strong>
          <div class="field__hint" style="margin:2px 0 0">复制现有技能（含 <code>.git</code>）、自动重连各 Agent 软链，并将旧目录移入废纸篓可恢复。取消勾选则仅更改配置路径。</div>
        </span>
      </label>
    `;
    paintIcons(field);
    const footer = document.createElement("div");
    footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="cancel">取消</button>
      <button class="btn btn--primary" data-act="save">确定</button>
    `;
    const modal = openModal({ title: "中央仓库路径", body: field, footer, width: 540 });
    footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => modal.close());
    field.querySelector<HTMLButtonElement>("[data-pick-vault]")?.addEventListener("click", async () => {
      try {
        const picked = await api.pickFolder();
        if (picked) {
          const input = field.querySelector<HTMLInputElement>("[data-vault-input]")!;
          input.value = tildePath(picked);
        }
      } catch (error) {
        toast(`选择目录失败：${error}`, "error");
      }
    });
    const save = async (e: Event) => {
      const btn = e.currentTarget as HTMLButtonElement;
      const input = field.querySelector<HTMLInputElement>("[data-vault-input]")!;
      const moveBox = field.querySelector<HTMLInputElement>("[data-vault-move]")!;
      btn.disabled = true;
      try {
        const res = await migrateVaultPath(input.value.trim(), moveBox.checked);
        await store.refresh();
        if (moveBox.checked && (res.moved_entries > 0 || res.repointed_links > 0)) {
          toast(
            `中央仓库已迁移至 ${tildePath(res.new_path)}（移动 ${res.moved_entries} 项，重连 ${res.repointed_links} 条软链）`,
            "success",
          );
        } else {
          toast(`中央仓库路径已更新为 ${tildePath(res.new_path)}`, "success");
        }
        modal.close();
        renderGeneralSection({ section: "general", body, navigate: () => {} });
      } catch (error) {
        toast(`操作失败：${error}`, "error");
        btn.disabled = false;
      }
    };
    footer.querySelector("[data-act='save']")!.addEventListener("click", save);
    field.querySelector("[data-vault-input]")?.addEventListener("keydown", (e) => {
      if ((e as KeyboardEvent).key === "Enter") save(e);
    });
    setTimeout(() => field.querySelector<HTMLInputElement>("[data-vault-input]")?.focus(), 50);
  };

  body.querySelector<HTMLButtonElement>("[data-quick-migrate-vault]")?.addEventListener("click", () => {
    openVaultModal("~/SkillDock/skills", true);
  });
  body.querySelector<HTMLButtonElement>("[data-change-vault]")?.addEventListener("click", () => {
    openVaultModal(tildePath(getVaultPath()), true);
  });

  // ---- 市场安装仓库：默认中央仓库，可切到任一本地来源 ----
  const marketSelect = body.querySelector<HTMLSelectElement>("[data-market-target]");
  if (marketSelect) {
    const currentId = getMarketTargetSourceId();
    if (currentId && !Array.from(marketSelect.options).some((o) => o.value === currentId)) {
      const stale = document.createElement("option");
      stale.value = currentId;
      stale.textContent = "所选仓库已不存在（请重新选择）";
      marketSelect.append(stale);
    }
    marketSelect.value = currentId;
    marketSelect.addEventListener("change", async () => {
      const prev = getMarketTargetSourceId();
      marketSelect.disabled = true;
      try {
        await setMarketTargetSourceId(marketSelect.value);
        toast(
          marketSelect.value
            ? "市场安装仓库已切换，之后的安装会进入所选仓库"
            : "市场安装仓库已恢复为中央仓库",
          "success",
        );
      } catch (error) {
        marketSelect.value = prev;
        toast(`保存失败：${error}`, "error");
      } finally {
        marketSelect.disabled = false;
      }
    });
  }

  // ---- 网络代理：默认自动探测本地常见端口，也可手动指定 ----
  const updateProxyRow = (next: ProxySettings): void => {
    const code = body.querySelector<HTMLElement>("[data-proxy-code]");
    if (!code) return;
    const label = proxyLabel(next);
    code.textContent = label;
    code.title = next.effective_url || label;
  };
  if (!proxy) {
    void loadProxySettings().then((next) => {
      if (next) updateProxyRow(next);
    });
  }

  const openProxyModal = async (): Promise<void> => {
    const info = getProxySettingsCache() ?? (await loadProxySettings());
    if (!info) {
      toast("读取代理设置失败", "error");
      return;
    }
    let enabled = info.enabled;

    const field = document.createElement("div");
    field.className = "col";
    field.style.gap = "12px";
    field.innerHTML = `
      <div class="row" style="justify-content:space-between;align-items:center;gap:12px">
        <div class="col" style="gap:2px;flex:1">
          <strong style="font-size:var(--fs-sm);color:var(--ink)">启用代理</strong>
          <span class="field__hint" style="margin:0">关闭后市场与 Git 请求直连；应用更新沿用它自己的系统代理。</span>
        </div>
        <button class="switch" data-proxy-enabled role="switch" aria-checked="true" title="切换网络代理">
          <span class="switch__thumb"></span>
        </button>
      </div>
      <div class="col" style="gap:6px">
        <span class="field__hint" style="margin:0">代理地址（留空 = 自动使用下面检测到的代理）</span>
        <input class="input" data-proxy-input value="${escapeHtml(info.configured_url)}"
               placeholder="${escapeHtml(info.detected[0]?.url ?? "http://127.0.0.1:7890")}" spellcheck="false" />
      </div>
      <div class="col" style="gap:6px">
        <div class="row" style="justify-content:space-between;align-items:center">
          <span class="field__hint" style="margin:0">本机检测到的代理</span>
          <button class="btn btn--ghost btn--sm" data-proxy-redetect><span data-icon="refresh" data-size="12"></span>重新检测</button>
        </div>
        <div class="row" style="gap:6px;flex-wrap:wrap" data-proxy-detected></div>
      </div>
      <p class="field__hint" style="margin:0">
        支持 http://、https://、socks5://；不写协议默认 http。SOCKS 仅用于市场与 Git，应用更新需要 HTTP(S) 代理。
      </p>
    `;

    const input = field.querySelector<HTMLInputElement>("[data-proxy-input]")!;
    const switchBtn = field.querySelector<HTMLButtonElement>("[data-proxy-enabled]")!;
    const detectedHost = field.querySelector<HTMLElement>("[data-proxy-detected]")!;
    const redetectBtn = field.querySelector<HTMLButtonElement>("[data-proxy-redetect]")!;

    const paintSwitch = (): void => {
      switchBtn.classList.toggle("is-on", enabled);
      switchBtn.setAttribute("aria-checked", String(enabled));
      input.disabled = !enabled;
    };
    paintSwitch();
    switchBtn.addEventListener("click", () => {
      enabled = !enabled;
      paintSwitch();
    });

    const paintDetected = (detected: DetectedProxy[]): void => {
      if (detected.length === 0) {
        detectedHost.innerHTML = `<span class="field__hint" style="margin:0">未检测到常见本地代理端口；可以直接填写上面的地址。</span>`;
        return;
      }
      detectedHost.innerHTML = detected
        .map(
          (p) =>
            `<button class="btn btn--ghost btn--sm" data-proxy-pick="${escapeHtml(p.url)}" title="${escapeHtml(p.kind === "http" ? "HTTP 代理" : "SOCKS5 代理")}">${escapeHtml(p.url)}</button>`,
        )
        .join("");
      detectedHost.querySelectorAll<HTMLButtonElement>("[data-proxy-pick]").forEach((btn) => {
        btn.addEventListener("click", () => {
          input.value = btn.dataset.proxyPick ?? "";
          enabled = true;
          paintSwitch();
        });
      });
    };
    paintDetected(info.detected);

    redetectBtn.addEventListener("click", async () => {
      redetectBtn.disabled = true;
      const prev = redetectBtn.innerHTML;
      redetectBtn.textContent = "检测中…";
      try {
        const next = await detectProxy();
        input.placeholder = next.detected[0]?.url ?? "http://127.0.0.1:7890";
        paintDetected(next.detected);
        updateProxyRow(next);
      } catch (error) {
        toast(`检测失败：${error}`, "error");
      } finally {
        redetectBtn.disabled = false;
        redetectBtn.innerHTML = prev;
        paintIcons(redetectBtn);
      }
    });

    const footer = document.createElement("div");
    footer.style.cssText = "display:flex;gap:8px;justify-content:flex-end;width:100%";
    footer.innerHTML = `
      <button class="btn btn--ghost" data-act="cancel">取消</button>
      <button class="btn btn--primary" data-act="save">保存</button>
    `;
    const modal = openModal({ title: "网络代理", body: field, footer, width: 560 });
    footer.querySelector("[data-act='cancel']")!.addEventListener("click", () => modal.close());

    const saveBtn = footer.querySelector<HTMLButtonElement>("[data-act='save']")!;
    saveBtn.addEventListener("click", async () => {
      saveBtn.disabled = true;
      try {
        const next = await saveProxySettings(enabled, input.value.trim());
        updateProxyRow(next);
        toast(enabled ? "网络代理已更新" : "网络代理已关闭，之后直连", "success");
        modal.close();
        // 更新检查的句柄可能带着旧代理，静默重查一次让新设置生效。
        void checkForAppUpdate({ silent: true });
      } catch (error) {
        toast(`保存失败：${error}`, "error");
        saveBtn.disabled = false;
      }
    });
  };

  body.querySelector<HTMLButtonElement>("[data-change-proxy]")?.addEventListener("click", () => {
    void openProxyModal();
  });

  // ---- 添加来源：默认勾选上次安装的 Agents ----
  const addTargetsSwitch = body.querySelector<HTMLButtonElement>("[data-add-default-targets]");
  if (addTargetsSwitch) {
    const paintSwitch = () => {
      const on = getAddDefaultInstallTargets();
      addTargetsSwitch.classList.toggle("is-on", on);
      addTargetsSwitch.setAttribute("aria-checked", String(on));
      addTargetsSwitch.title = on ? "已开启：添加 skills 默认安装到已启用的 Agents" : "已关闭：每次手动挑选 Agents";
    };
    paintSwitch();
    addTargetsSwitch.addEventListener("click", async () => {
      try {
        await setAddDefaultInstallTargets(!getAddDefaultInstallTargets());
      } catch (error) {
        toast(`保存失败：${error}`, "error");
      }
      paintSwitch();
    });
  }

  // ---- Agents 列表：已关联 Agent 是否单列显示 ----
  const vaultManifestSwitch = body.querySelector<HTMLButtonElement>("[data-vault-sync-manifest]");
  if (vaultManifestSwitch) {
    const paintVaultManifest = () => {
      const on = getVaultSyncManifest();
      vaultManifestSwitch.classList.toggle("is-on", on);
      vaultManifestSwitch.setAttribute("aria-checked", String(on));
      vaultManifestSwitch.title = on
        ? "已开启：中央仓库同步会自动携带 .skilldock-sync.json 清单"
        : "已关闭：中央仓库仅同步纯 Skill 文件，不写入 .skilldock-sync.json";
    };
    paintVaultManifest();
    vaultManifestSwitch.addEventListener("click", async () => {
      try {
        await setVaultSyncManifest(!getVaultSyncManifest());
      } catch (error) {
        toast(`保存失败：${error}`, "error");
      }
      paintVaultManifest();
    });
  }

  const showLinkedSwitch = body.querySelector<HTMLButtonElement>("[data-show-linked]");
  if (showLinkedSwitch) {
    const paintSwitch = () => {
      const on = getShowLinkedAgents();
      showLinkedSwitch.classList.toggle("is-on", on);
      showLinkedSwitch.setAttribute("aria-checked", String(on));
      showLinkedSwitch.title = on ? "已开启：已关联的 Agent 单列显示" : "已关闭：已关联的 Agent 收进「通用skills目录」的关联列表";
    };
    paintSwitch();
    showLinkedSwitch.addEventListener("click", async () => {
      try {
        await setShowLinkedAgents(!getShowLinkedAgents());
      } catch (error) {
        toast(`保存失败：${error}`, "error");
      }
      paintSwitch();
    });
  }

  body.querySelector<HTMLButtonElement>("[data-reinstall-builtin]")?.addEventListener("click", async (event) => {
    const button = event.currentTarget as HTMLButtonElement;
    button.disabled = true;
    try {
      await reinstallBuiltinSkill();
    } finally {
      button.disabled = false;
    }
  });

  // ---- 主题色 ----
  const syncAccentVisual = () => {
    const cur = getAccent().toLowerCase();
    body.querySelectorAll<HTMLElement>(".accent-swatch").forEach((sw) => {
      const v = (sw.dataset.accent ?? "").toLowerCase();
      sw.classList.toggle("is-active", !!v && v === cur);
    });
    const valueEl = body.querySelector<HTMLElement>("[data-accent-value]");
    if (valueEl) valueEl.textContent = cur;
  };
  syncAccentVisual();

  body.querySelectorAll<HTMLButtonElement>(".accent-swatch[data-accent]").forEach((sw) => {
    sw.addEventListener("click", async () => {
      if (await changeAccent(sw.dataset.accent!)) syncAccentVisual();
    });
  });
  body.querySelector<HTMLInputElement>("[data-accent-custom]")?.addEventListener("input", async (e) => {
    const v = (e.target as HTMLInputElement).value;
    if (await changeAccent(v)) syncAccentVisual();
  });
  body.querySelector<HTMLButtonElement>("[data-change-data]")?.addEventListener("click", () => {
    toast("数据目录迁移会移动状态文件和 Git 缓存；确认迁移规则后再执行。", "info");
  });
  body.querySelector<HTMLButtonElement>("[data-reveal-state]")?.addEventListener("click", async () => {
    try { await api.revealInFinder(snap.state_path); }
    catch (error) { toast(`打开失败：${error}`, "error"); }
  });
  body.querySelector<HTMLButtonElement>("[data-check-updates]")?.addEventListener("click", async (event) => {
    const button = event.currentTarget as HTMLButtonElement;
    const result = body.querySelector<HTMLElement>("[data-update-result]");
    button.disabled = true;
    if (result) result.textContent = "正在检查…";
    try {
      const report = await api.checkUpdates();
      const count = report.updates.length;
      if (result) result.textContent = count > 0 ? `发现 ${count} 个来源有更新。` : "所有来源均为最新。";
      toast(count > 0 ? `发现 ${count} 个来源有更新` : "没有可用更新", count > 0 ? "info" : "success");
    } catch (error) {
      if (result) result.textContent = `检查失败：${error}`;
      toast(`检查失败：${error}`, "error");
    } finally {
      button.disabled = false;
    }
  });

  // ---- 应用更新:单按钮状态机,渲染跟随 src/updater.ts 的全局状态 ----
  const versionEl = body.querySelector<HTMLElement>("[data-app-version]");
  const badgeEl = body.querySelector<HTMLElement>("[data-app-update-badge]");
  const statusEl = body.querySelector<HTMLElement>("[data-app-update-status]");
  const hintEl = body.querySelector<HTMLElement>("[data-app-update-hint]");
  const progressEl = body.querySelector<HTMLElement>("[data-app-update-progress]");
  const progressFillEl = body.querySelector<HTMLElement>("[data-app-update-progress-fill]");
  const actionBtn = body.querySelector<HTMLButtonElement>("[data-app-update-action]");
  void getAppVersion().then((v) => {
    if (versionEl) versionEl.textContent = `v${v}`;
  });
  const paintAppUpdate = () => {
    const s = getUpdateState();
    if (badgeEl) {
      if (s.status === "available" || s.status === "downloading") {
        badgeEl.hidden = false;
        badgeEl.textContent = `新版本 v${s.version}`;
      } else if (s.status === "ready") {
        badgeEl.hidden = false;
        badgeEl.textContent = "待重启生效";
      } else if (s.status === "latest") {
        badgeEl.hidden = false;
        badgeEl.textContent = "已是最新";
      } else {
        badgeEl.hidden = true;
      }
    }
    if (statusEl) {
      const isError = s.status === "error";
      statusEl.classList.toggle("is-error", isError);
      statusEl.textContent = isError ? (s.message ?? "检查失败") : "";
    }
    if (progressEl && progressFillEl) {
      progressEl.hidden = s.status !== "downloading";
      progressFillEl.style.width = `${s.progress}%`;
    }
    if (!actionBtn) return;
    actionBtn.disabled = s.status === "checking" || s.status === "downloading";
    let icon = "refresh";
    let label = "检查更新";
    if (s.status === "checking") {
      label = "检查中…";
    } else if (s.status === "available") {
      icon = "download";
      label = `下载并安装 v${s.version}`;
    } else if (s.status === "downloading") {
      icon = "download";
      label = `下载中 ${s.progress}%`;
    } else if (s.status === "ready") {
      label = "重启应用";
    }
    actionBtn.innerHTML = `<span data-icon="${icon}" data-size="14"></span>${escapeHtml(label)}`;
    paintIcons(actionBtn);
  };
  paintAppUpdate();
  const unsubscribeAppUpdate = onUpdateState(paintAppUpdate);
  // 离开设置页时退订。#view-mount 上的 cleanup 事件不冒泡,document 捕获阶段接得住。
  document.addEventListener("cleanup", () => unsubscribeAppUpdate(), { once: true, capture: true });
  if (hintEl && !UPDATER_ENABLED) hintEl.textContent = UPDATER_DISABLED_REASON;
  actionBtn?.addEventListener("click", () => {
    const s = getUpdateState();
    if (s.status === "ready") void relaunchToUpdate();
    else if (s.status === "available") void downloadAndInstallUpdate();
    else if (s.status !== "checking" && s.status !== "downloading") void checkForAppUpdate({ silent: false });
  });
}

/**
 * Render the settings shell.
 *
 * `renderers` is intentionally optional: the page is useful as a navigable
 * shell today, while callers can inject concrete section content incrementally
 * without changing the sidebar or route handling.
 */
export function renderSettings(
  mount: HTMLElement,
  sectionOrOptions: SettingsSectionId | SettingsRenderOptions = "general",
): void {
  const options: SettingsRenderOptions =
    typeof sectionOrOptions === "string" ? { section: sectionOrOptions } : sectionOrOptions;
  let activeSection: SettingsSectionId = isSettingsSection(options.section) ? options.section : "general";

  mount.innerHTML = "";
  const view = document.createElement("div");
  view.className = "settings-page";
  mount.append(view);

  const sidebar = document.createElement("aside");
  sidebar.className = "settings-page__sidebar";
  sidebar.innerHTML = `
    <button class="settings-page__back btn btn--ghost btn--sm" data-settings-back>
      <span data-icon="arrowLeft" data-size="14"></span>
      <span>返回应用</span>
    </button>
    <div class="settings-page__heading">
      <div class="kicker">偏好设置</div>
      <h1 class="settings-page__title">设置</h1>
    </div>
    <nav class="settings-page__nav" aria-label="设置分类">
      ${Object.entries(SECTION_META).map(([id, meta]) => `
        <button class="settings-page__nav-item" data-settings-section="${id}" type="button">
          <span class="settings-page__nav-icon" data-icon="${meta.icon}" data-size="15"></span>
          <span class="settings-page__nav-label">${meta.label}</span>
        </button>
      `).join("")}
    </nav>
  `;

  const content = document.createElement("section");
  content.className = "settings-page__content";
  const body = document.createElement("div");
  body.className = "settings-page__body";
  content.append(body);

  view.append(sidebar, content);

  const navigate = (next: SettingsSectionId) => {
    if (next === activeSection) return;
    location.hash = `#/settings/${next}`;
  };

  function paintSection(): void {
    sidebar.querySelectorAll<HTMLButtonElement>("[data-settings-section]").forEach((button) => {
      button.toggleAttribute("data-active", button.dataset.settingsSection === activeSection);
    });
    body.dataset.section = activeSection;
    body.innerHTML = "";
    const renderer = options.renderers?.[activeSection] ?? defaultSectionRenderer;
    renderer({ section: activeSection, body, navigate });
    paintIcons(view);
  }

  sidebar.querySelector<HTMLButtonElement>("[data-settings-back]")?.addEventListener("click", () => {
    location.hash = "#/library";
  });
  sidebar.querySelectorAll<HTMLButtonElement>("[data-settings-section]").forEach((button) => {
    button.addEventListener("click", () => {
      const next = button.dataset.settingsSection;
      if (!isSettingsSection(next)) return;
      navigate(next);
    });
  });

  paintSection();
}
