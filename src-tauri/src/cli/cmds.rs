//! 各子命令的实现。只做「解析参数 → 调 ops → 排版」，判定逻辑都在 `ops` 里。

use super::args::Args;
use super::error::CliError;
use super::output::{table, Rendered};
use crate::lock::ProcessLock;
use crate::ops::{self, InstallPlan, SkillFilter};
use crate::state::AppState;
use serde_json::{json, Value};
use std::sync::Arc;

pub fn open_state(args: &Args) -> Result<Arc<AppState>, CliError> {
    let dir = match &args.g.data_dir {
        Some(p) => p.clone(),
        None => crate::paths::data_dir()
            .map_err(|e| CliError::internal(format!("找不到数据目录：{e}")))?,
    };
    let state = AppState::load(dir)
        .map(Arc::new)
        .map_err(|e| CliError::internal(format!("读取状态失败：{e}")))?;
    let snap = state.snapshot();
    crate::proxy::init(snap.ui.proxy_enabled, snap.ui.proxy_url);
    Ok(state)
}

/// 写操作必须在没有别的写者时进行。GUI 在跑时它的内存副本会覆盖我们的结果，
/// 所以拿不到锁就明确失败，而不是赌一把。
fn acquire_write_lock(state: &AppState) -> Result<ProcessLock, CliError> {
    std::fs::create_dir_all(&state.data_dir)
        .map_err(|e| CliError::internal(format!("创建数据目录失败：{e}")))?;
    let path = state.data_dir.join("state.lock");
    match crate::lock::try_acquire(&path) {
        Ok(Some(lock)) => Ok(lock),
        Ok(None) => Err(CliError::busy("SkillDock 正在运行，此刻不能直接改状态")
            .with_next("稍后重试；或先退出 App 再执行")),
        Err(e) => Err(CliError::internal(format!("获取状态锁失败：{e}"))),
    }
}

/// 写操作的统一入口：App 在跑就把请求交给它的控制 socket（全进程只有一个
/// 写者，不会丢状态），否则自己抢 state.lock 直跑。dry-run 只读，永远走本地。
fn run_mutation(
    state: &AppState,
    args: &Args,
    method: &str,
    params: Value,
    local: impl FnOnce(&AppState) -> Result<Value, ops::OpError>,
) -> Result<Value, CliError> {
    if !args.g.dry_run {
        match super::remote::call(&state.data_dir, method, params) {
            Ok(Ok(data)) => return Ok(data),
            // GUI 收到并拒绝了请求：这是真实执行结果，不能回退重试。
            Ok(Err(e)) => return Err(e),
            // 连不上控制通道 = GUI 没在跑（或 socket 是上次崩溃留下的），走本地。
            Err(_) => {}
        }
    }
    let _lock = if args.g.dry_run {
        None
    } else {
        Some(acquire_write_lock(state)?)
    };
    Ok(local(state)?)
}

fn plans_of(data: &Value) -> Vec<InstallPlan> {
    data.get("actions")
        .and_then(|a| serde_json::from_value(a.clone()).ok())
        .unwrap_or_default()
}

fn optional_positional(args: &mut Args) -> Result<Option<String>, CliError> {
    let mut rest = args.take_positionals();
    if rest.is_empty() {
        return Ok(None);
    }
    let first = rest.remove(0);
    if let Some(extra) = rest.first() {
        return Err(CliError::usage(format!("多余的参数 {extra}")));
    }
    Ok(Some(first))
}

fn one_positional(args: &mut Args, name: &str) -> Result<String, CliError> {
    let mut rest = args.take_positionals();
    let value = if rest.is_empty() {
        return Err(CliError::usage(format!("缺少 {name}"))
            .with_next("skilldock schema --json 查看用法"));
    } else {
        rest.remove(0)
    };
    if let Some(extra) = rest.first() {
        return Err(CliError::usage(format!("多余的参数 {extra}")));
    }
    Ok(value)
}

// ---------------------------------------------------------------------------
// 只读
// ---------------------------------------------------------------------------

pub fn cmd_version() -> Rendered {
    let data = json!({
        "cli_version": super::CLI_VERSION,
        "schema_version": super::output::SCHEMA_VERSION,
    });
    Rendered::new(data, format!("skilldock {}", super::CLI_VERSION))
}

pub fn cmd_status(args: &mut Args) -> Result<Rendered, CliError> {
    args.finish()?;
    let state = open_state(args)?;
    let gui_running = crate::lock::is_busy(&state.data_dir.join("state.lock"));
    let reachable = crate::ipc::available(&state.data_dir);
    let socket = crate::ipc::socket_path(&state.data_dir);
    let data = ops::status_view(
        &state,
        gui_running,
        if reachable { Some(socket.as_path()) } else { None },
    );

    let vault = data["vault_path"].as_str().unwrap_or("-");
    let vault_note = if data["vault_exists"].as_bool().unwrap_or(false) {
        "存在"
    } else {
        "不存在"
    };
    let human = format!(
        "SkillDock CLI {}\n数据目录  {}\n中央仓库  {}（{}）\nGUI       {}\n来源 {} · skill {} · 启用 Agent {} · 安装 {}",
        super::CLI_VERSION,
        data["data_dir"].as_str().unwrap_or("-"),
        vault,
        vault_note,
        if gui_running { "运行中" } else { "未运行" },
        data["counts"]["sources"],
        data["counts"]["skills"],
        data["counts"]["targets_enabled"],
        data["counts"]["installations"],
    );
    Ok(Rendered::new(data, human))
}

pub fn cmd_doctor(args: &mut Args) -> Result<Rendered, CliError> {
    let fix = args.take_flag("--fix");
    args.finish()?;
    let state = open_state(args)?;
    if fix {
        let req = ops::DoctorFixRequest {
            dry_run: args.g.dry_run,
        };
        let params = serde_json::to_value(&req).unwrap_or(Value::Null);
        let data = run_mutation(&state, args, "doctor.fix", params, |st| {
            ops::do_doctor_fix(st, &req)
        })?;
        let repaired = data["repaired"].as_u64().unwrap_or(0);
        let pruned = data["pruned"].as_u64().unwrap_or(0);
        let total = data["actions"].as_array().map(|a| a.len()).unwrap_or(0);
        let human = if total == 0 {
            "所有安装链接都正常，无需修复。".to_string()
        } else if args.g.dry_run {
            format!("（预览，未落盘）发现 {total} 条待处理链接。")
        } else {
            format!("修复完成：重连 {repaired} 条，清理失效记录 {pruned} 条。")
        };
        return Ok(Rendered::new(data, human));
    }
    let snap = state.snapshot();
    let mut checks: Vec<Value> = Vec::new();

    checks.push(json!({
        "name": "数据目录",
        "ok": state.data_dir.is_dir(),
        "detail": state.data_dir.to_string_lossy(),
    }));
    checks.push(json!({
        "name": "状态文件",
        "ok": state.state_path.is_file(),
        "detail": state.state_path.to_string_lossy(),
    }));

    let vault = crate::discover::effective_vault_dir_for(&snap.ui.vault_path, &state.data_dir);
    checks.push(json!({
        "name": "中央仓库",
        "ok": vault.as_ref().map(|p| p.is_dir()).unwrap_or(false),
        "detail": vault.as_ref().map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
    }));

    let mut broken: Vec<Value> = Vec::new();
    for inst in &snap.installations {
        let path = &inst.link_path;
        let ok = match crate::symlinks::classify(path) {
            crate::symlinks::Occupant::Symlink(Some(dest)) => {
                let real = if dest.is_absolute() {
                    dest.clone()
                } else {
                    path.parent().map(|p| p.join(&dest)).unwrap_or(dest.clone())
                };
                real.exists()
            }
            crate::symlinks::Occupant::Symlink(None) => false,
            crate::symlinks::Occupant::Absent => false,
            _ => true,
        };
        if !ok {
            broken.push(json!({
                "skill_id": inst.skill_id,
                "target_id": inst.target_id,
                "link_path": path.to_string_lossy(),
            }));
        }
    }
    checks.push(json!({
        "name": "安装链接",
        "ok": broken.is_empty(),
        "detail": if broken.is_empty() {
            format!("{} 条都正常", snap.installations.len())
        } else {
            format!("{} 条失效", broken.len())
        },
    }));

    // GUI 在跑的时候，写操作要靠控制 socket 才能成功；socket 该在却连不上
    // 说明它没起来（比如路径超过 unix socket 长度上限），得让用户看见。
    let gui_running = crate::lock::is_busy(&state.data_dir.join("state.lock"));
    let reachable = crate::ipc::available(&state.data_dir);
    checks.push(json!({
        "name": "控制通道",
        "ok": reachable || !gui_running,
        "detail": if reachable {
            "可用，CLI 写操作会交给 App 执行".to_string()
        } else if gui_running {
            format!("App 在运行但 {} 连不上", crate::ipc::socket_path(&state.data_dir).display())
        } else {
            "App 未运行，写操作直接抢锁执行".to_string()
        },
    }));

    let healthy = checks.iter().all(|c| c["ok"].as_bool().unwrap_or(false));
    let data = json!({
        "healthy": healthy,
        "checks": checks,
        "broken_links": broken,
    });

    let mut human = String::new();
    for c in &data["checks"].as_array().cloned().unwrap_or_default() {
        let mark = if c["ok"].as_bool().unwrap_or(false) { "✓" } else { "✗" };
        human.push_str(&format!(
            "{mark} {}  {}\n",
            c["name"].as_str().unwrap_or(""),
            c["detail"].as_str().unwrap_or("")
        ));
    }
    human.push_str(if healthy { "\n整体正常。" } else { "\n有问题需要处理。" });
    Ok(Rendered::new(data, human.trim_end().to_string()))
}

pub fn cmd_agents_list(args: &mut Args) -> Result<Rendered, CliError> {
    args.finish()?;
    let state = open_state(args)?;
    let snap = state.snapshot();
    let agents = ops::agents_view(&snap);
    let rows: Vec<Vec<String>> = agents
        .iter()
        .map(|a| {
            vec![
                a["id"].as_str().unwrap_or("").to_string(),
                a["name"].as_str().unwrap_or("").to_string(),
                if a["enabled"].as_bool().unwrap_or(false) {
                    "启用".into()
                } else {
                    "禁用".into()
                },
                a["installed"].to_string(),
                a["install_dir"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    let human = table(&["ID", "NAME", "状态", "已装", "安装目录"], &rows);
    Ok(Rendered::new(json!({ "agents": agents }), human))
}

pub fn cmd_skills_list(args: &mut Args) -> Result<Rendered, CliError> {
    let source = args.take_value("--source")?;
    let agent = args.take_value("--agent")?;
    let query = args.take_value("--query")?;
    let limit = match args.take_value("--limit")? {
        Some(v) => Some(
            v.parse::<usize>()
                .map_err(|_| CliError::usage("--limit 需要一个整数"))?,
        ),
        None => None,
    };
    args.finish()?;

    let state = open_state(args)?;
    let snap = state.snapshot();
    let filter = SkillFilter {
        source,
        agent,
        query,
        limit,
    };
    let skills = ops::skills_view(&snap, &filter)?;
    let rows: Vec<Vec<String>> = skills
        .iter()
        .map(|s| {
            vec![
                s["id"].as_str().unwrap_or("").to_string(),
                s["name"].as_str().unwrap_or("").to_string(),
                s["source_name"].as_str().unwrap_or("-").to_string(),
                s["installed_to"]
                    .as_array()
                    .map(|a| a.len())
                    .unwrap_or(0)
                    .to_string(),
            ]
        })
        .collect();
    let human = if rows.is_empty() {
        "没有匹配的 skill。".to_string()
    } else {
        table(&["ID", "NAME", "来源", "已装"], &rows)
    };
    Ok(Rendered::new(json!({ "skills": skills, "total": skills.len() }), human))
}

pub fn cmd_skills_show(args: &mut Args) -> Result<Rendered, CliError> {
    let raw = one_positional(args, "skill")?;
    args.finish()?;
    let state = open_state(args)?;
    let snap = state.snapshot();
    let skill = ops::resolve_skill(&snap, &raw)?;
    let data = ops::skill_view(&snap, &skill);

    let installed = data["installed_to"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let human = format!(
        "{}\n  id        {}\n  来源      {}\n  路径      {}\n  大小      {} bytes\n  已装到    {}\n\n{}",
        data["name"].as_str().unwrap_or(""),
        data["id"].as_str().unwrap_or(""),
        data["source_name"].as_str().unwrap_or("-"),
        data["path"].as_str().unwrap_or(""),
        data["size_bytes"],
        if installed.is_empty() { "（未安装）" } else { &installed },
        data["description"].as_str().unwrap_or("").trim(),
    );
    Ok(Rendered::new(data, human))
}

pub fn cmd_sources_list(args: &mut Args) -> Result<Rendered, CliError> {
    args.finish()?;
    let state = open_state(args)?;
    let snap = state.snapshot();
    let sources = ops::sources_view(&snap);
    let rows: Vec<Vec<String>> = sources
        .iter()
        .map(|s| {
            vec![
                s["id"].as_str().unwrap_or("").to_string(),
                s["name"].as_str().unwrap_or("").to_string(),
                s["kind"].as_str().unwrap_or("").to_string(),
                s["skill_count"].to_string(),
                s["location"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    let human = table(&["ID", "NAME", "KIND", "数量", "位置"], &rows);
    Ok(Rendered::new(json!({ "sources": sources }), human))
}

// ---------------------------------------------------------------------------
// 写操作
// ---------------------------------------------------------------------------

fn plans_table(plans: &[InstallPlan]) -> String {
    let rows: Vec<Vec<String>> = plans
        .iter()
        .map(|p| {
            vec![
                p.action.clone(),
                p.skill_name.clone(),
                p.target_id.clone(),
                p.link_path.clone(),
            ]
        })
        .collect();
    table(&["动作", "SKILL", "AGENT", "链接"], &rows)
}

pub fn cmd_install(args: &mut Args) -> Result<Rendered, CliError> {
    let to = args.take_values("--to")?;
    let raw = one_positional(args, "skill")?;
    args.finish()?;
    if to.is_empty() {
        return Err(CliError::usage("缺少 --to <agent>")
            .with_next("skilldock install <skill> --to claude"));
    }

    let state = open_state(args)?;
    let req = ops::InstallRequest {
        skill: raw,
        to,
        replace: args.g.replace,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "install", params, |st| ops::do_install(st, &req))?;

    let plans = plans_of(&data);
    let human = if args.g.dry_run {
        format!("（预览，未落盘）\n{}", plans_table(&plans))
    } else {
        let applied = data.get("applied").and_then(|v| v.as_u64()).unwrap_or(0);
        format!("已安装 {applied} 个目标\n{}", plans_table(&plans))
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_uninstall(args: &mut Args) -> Result<Rendered, CliError> {
    let from = args.take_values("--from")?;
    let raw = one_positional(args, "skill")?;
    args.finish()?;

    let state = open_state(args)?;
    let req = ops::UninstallRequest {
        skill: raw,
        from,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "uninstall", params, |st| ops::do_uninstall(st, &req))?;

    let plans = plans_of(&data);
    let name = data
        .pointer("/skill/name")
        .and_then(|v| v.as_str())
        .unwrap_or("该 skill")
        .to_string();
    let applied = data.get("applied").and_then(|v| v.as_u64()).unwrap_or(0);
    let human = if plans.is_empty() {
        format!("「{name}」没有安装记录，无需操作。")
    } else if args.g.dry_run {
        format!("（预览，未落盘）\n{}", plans_table(&plans))
    } else {
        format!("已移除 {applied} 个目标的软链\n{}", plans_table(&plans))
    };
    Ok(Rendered::new(data, human))
}

/// 未实现的命令也走统一信封，别让 Agent 拿到裸 panic。
pub fn unsupported(name: &str) -> CliError {
    CliError::usage(format!("命令 {name} 尚未实现"))
        .with_next("skilldock schema --json 查看当前可用命令")
}

// ---------------------------------------------------------------------------
// P0: 来源管理 / 发现与收编 / 迁移与删除
// ---------------------------------------------------------------------------

pub fn cmd_sources_add(args: &mut Args) -> Result<Rendered, CliError> {
    let kind = args.shift().ok_or_else(|| {
        CliError::usage("sources add 需要指定类型：local | git | zip")
            .with_next("skilldock sources add git <url> --json")
    })?;
    let name = args.take_value("--name")?;
    let branch = args.take_value("--branch")?;
    let target = one_positional(args, if kind == "git" || kind == "github" { "url" } else { "path" })?;
    args.finish()?;

    let state = open_state(args)?;
    match kind.as_str() {
        "local" => {
            if branch.is_some() {
                return Err(CliError::usage("--branch 仅用于 sources add git"));
            }
            let req = ops::SourceAddLocalRequest {
                path: target,
                name,
                dry_run: args.g.dry_run,
            };
            let params = serde_json::to_value(&req).unwrap_or(Value::Null);
            let data = run_mutation(&state, args, "sources.add_local", params, |st| {
                ops::do_source_add_local(st, &req)
            })?;
            let human = if args.g.dry_run {
                format!("（预览，未落盘）将添加本地来源 {}", data["location"].as_str().unwrap_or(""))
            } else {
                format!(
                    "已添加本地来源「{}」，扫描到 {} 个 skill。",
                    data["source"]["name"].as_str().unwrap_or(""),
                    data["skills_found"]
                )
            };
            Ok(Rendered::new(data, human))
        }
        "git" | "github" => {
            let req = ops::SourceAddGitRequest {
                url: target,
                name,
                branch,
                dry_run: args.g.dry_run,
            };
            let params = serde_json::to_value(&req).unwrap_or(Value::Null);
            let data = run_mutation(&state, args, "sources.add_git", params, |st| {
                ops::do_source_add_git(st, &req)
            })?;
            let human = if args.g.dry_run {
                format!("（预览，未落盘）将克隆 Git 仓库 {}", data["location"].as_str().unwrap_or(""))
            } else {
                format!(
                    "已克隆 Git 来源「{}」，扫描到 {} 个 skill。",
                    data["source"]["name"].as_str().unwrap_or(""),
                    data["skills_found"]
                )
            };
            Ok(Rendered::new(data, human))
        }
        "zip" => {
            if branch.is_some() {
                return Err(CliError::usage("--branch 仅用于 sources add git"));
            }
            let req = ops::SourceAddZipRequest {
                path: target,
                name,
                dry_run: args.g.dry_run,
            };
            let params = serde_json::to_value(&req).unwrap_or(Value::Null);
            let data = run_mutation(&state, args, "sources.add_zip", params, |st| {
                ops::do_source_add_zip(st, &req)
            })?;
            let human = if args.g.dry_run {
                format!("（预览，未落盘）将导入压缩包 {}", data["path"].as_str().unwrap_or(""))
            } else {
                format!(
                    "已导入压缩包至「{}」，扫描到 {} 个 skill。",
                    data["source"]["name"].as_str().unwrap_or(""),
                    data["skills_found"]
                )
            };
            Ok(Rendered::new(data, human))
        }
        other => Err(CliError::usage(format!("不支持的来源类型 {other}（应为 local | git | zip）"))
            .with_next("skilldock schema --json")),
    }
}

pub fn cmd_sources_rescan(args: &mut Args) -> Result<Rendered, CliError> {
    let source = optional_positional(args)?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::SourceRescanRequest { source };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "sources.rescan", params, |st| {
        ops::do_source_rescan(st, &req)
    })?;
    let human = format!(
        "已重新扫描 {} 个来源，共索引 {} 个 skill。",
        data["rescanned"], data["total_skills"]
    );
    Ok(Rendered::new(data, human))
}

pub fn cmd_sources_check_updates(args: &mut Args) -> Result<Rendered, CliError> {
    let source = optional_positional(args)?;
    args.finish()?;
    let state = open_state(args)?;
    let data = ops::do_source_check_updates(&state, source.as_deref())?;
    let rows: Vec<Vec<String>> = data["sources"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|s| {
            let status = if let Some(err) = s["error"].as_str() {
                format!("失败: {err}")
            } else if s["has_update"].as_bool().unwrap_or(false) {
                "有更新".into()
            } else {
                "最新".into()
            };
            vec![
                s["name"].as_str().unwrap_or("").to_string(),
                s["branch"].as_str().unwrap_or("-").to_string(),
                status,
            ]
        })
        .collect();
    let human = if rows.is_empty() {
        "没有可检查的 Git 来源。".to_string()
    } else {
        format!(
            "检查了 {} 个 Git 来源，{} 个有更新\n{}",
            data["checked"],
            data["updates_available"],
            table(&["来源", "分支", "状态"], &rows)
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_sources_update(args: &mut Args) -> Result<Rendered, CliError> {
    let source = optional_positional(args)?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::SourceUpdateRequest {
        source,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "sources.update", params, |st| {
        ops::do_source_update(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）检查了 {} 个 Git 来源，{} 个有更新。",
            data["checked"], data["updates_available"]
        )
    } else {
        format!(
            "已拉取 {} 个 Git 来源，其中 {} 个有新提交。",
            data["total"], data["updated"]
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_sources_remove(args: &mut Args) -> Result<Rendered, CliError> {
    let source = one_positional(args, "source")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::SourceRemoveRequest {
        source,
        yes: args.g.yes,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "sources.remove", params, |st| {
        ops::do_source_remove(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将移除来源「{}」（关联 {} 条安装记录）。",
            data["source"]["name"].as_str().unwrap_or(""),
            data["associated_installations"]
        )
    } else {
        format!(
            "已移除来源「{}」。",
            data["removed"]["name"].as_str().unwrap_or("")
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_discover(args: &mut Args) -> Result<Rendered, CliError> {
    let agent = args.take_value("--agent")?;
    let unmanaged_only = args.take_flag("--unmanaged-only");
    let include_disabled = args.take_flag("--include-disabled");
    args.finish()?;
    let state = open_state(args)?;
    let data = ops::do_discover(&state, agent.as_deref(), unmanaged_only, include_disabled)?;
    let rows: Vec<Vec<String>> = data["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|it| {
            vec![
                it["name"].as_str().unwrap_or("").to_string(),
                if it["managed"].as_bool().unwrap_or(false) {
                    "已纳管".into()
                } else {
                    "未纳管".into()
                },
                it["links"].as_array().map(|a| a.len()).unwrap_or(0).to_string(),
                it["real_path"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    let human = if rows.is_empty() {
        "没有发现匹配的本机 skill。".to_string()
    } else {
        format!(
            "共发现 {} 个本机 skill（其中 {} 个未纳管）\n{}",
            data["total"],
            data["unmanaged"],
            table(&["NAME", "状态", "落点数", "真实路径"], &rows)
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_adopt(args: &mut Args) -> Result<Rendered, CliError> {
    let to_source = args.take_value("--to-source")?;
    let path = one_positional(args, "path")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::AdoptOpRequest {
        path,
        to_source,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "adopt", params, |st| ops::do_adopt(st, &req))?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将收编 {} 至 {}",
            data["real_path"].as_str().unwrap_or(""),
            data["dest_root"].as_str().unwrap_or("")
        )
    } else {
        format!(
            "已收编至 {}，改指 {} 个软链。",
            data["new_path"].as_str().unwrap_or(""),
            data["repointed"]
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_skills_migrate(args: &mut Args) -> Result<Rendered, CliError> {
    let to_source = args.take_value("--to-source")?;
    let skill = one_positional(args, "skill")?;
    args.finish()?;
    let to_source = to_source.ok_or_else(|| {
        CliError::usage("缺少 --to-source <source>（可填目标本地来源 id/名称或 vault）")
            .with_next("skilldock skills migrate <skill> --to-source vault --dry-run --json")
    })?;
    let state = open_state(args)?;
    let req = ops::SkillMigrateRequest {
        skill,
        to_source,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "skills.migrate", params, |st| {
        ops::do_skill_migrate(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将迁移「{}」至 {}（台账 {} 个软链）。",
            data["skill"]["name"].as_str().unwrap_or(""),
            data["dest_path"].as_str().unwrap_or(""),
            data["ledger_links"]
        )
    } else {
        format!(
            "已迁移至 {}（新 ID：{}），同步改指 {} 个软链。",
            data["new_path"].as_str().unwrap_or(""),
            data["new_skill_id"].as_str().unwrap_or(""),
            data["repointed"]
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_skills_delete(args: &mut Args) -> Result<Rendered, CliError> {
    let skill = one_positional(args, "skill")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::SkillDeleteRequest {
        skill,
        yes: args.g.yes,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "skills.delete", params, |st| {
        ops::do_skill_delete(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将彻底删除「{}」（卸载 {} 个软链，原目录移入废纸篓）。",
            data["skill"]["name"].as_str().unwrap_or(""),
            data["will_remove_links"]
        )
    } else {
        format!(
            "已彻底删除「{}」（卸载 {} 个软链，原目录已移入废纸篓）。",
            data["deleted"]["name"].as_str().unwrap_or(""),
            data["removed_links"]
        )
    };
    Ok(Rendered::new(data, human))
}

// ---------------------------------------------------------------------------
// P1: Agent 启停 / 组合管理 / 市场搜索与安装
// ---------------------------------------------------------------------------

pub fn cmd_agents_set_enabled(args: &mut Args, enabled: bool) -> Result<Rendered, CliError> {
    let agent = one_positional(args, "agent")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::AgentSetEnabledRequest {
        agent,
        enabled,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "agents.set_enabled", params, |st| {
        ops::do_agent_set_enabled(st, &req)
    })?;
    let verb = if enabled { "启用" } else { "禁用" };
    let human = if args.g.dry_run {
        format!("（预览，未落盘）将{verb} Agent「{}」。", data["name"].as_str().unwrap_or(""))
    } else {
        format!("已{verb} Agent「{}」。", data["name"].as_str().unwrap_or(""))
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_groups_list(args: &mut Args) -> Result<Rendered, CliError> {
    args.finish()?;
    let state = open_state(args)?;
    let snap = state.snapshot();
    let groups = ops::groups_view(&snap);
    let rows: Vec<Vec<String>> = groups
        .iter()
        .map(|g| {
            let names = g["skills"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m["name"].as_str().or_else(|| m["id"].as_str()))
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            vec![
                g["id"].as_str().unwrap_or("").to_string(),
                g["name"].as_str().unwrap_or("").to_string(),
                g["count"].to_string(),
                names,
            ]
        })
        .collect();
    let human = if rows.is_empty() {
        "还没有创建组合。".to_string()
    } else {
        table(&["ID", "NAME", "数量", "成员"], &rows)
    };
    Ok(Rendered::new(json!({ "groups": groups }), human))
}

pub fn cmd_groups_create(args: &mut Args) -> Result<Rendered, CliError> {
    let skills = args.take_values("--skills")?;
    let name = one_positional(args, "name")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::GroupCreateRequest {
        name,
        skills,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "groups.create", params, |st| {
        ops::do_group_create(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将创建组合「{}」（{} 个 skill）。",
            data["name"].as_str().unwrap_or(""),
            data["skill_ids"].as_array().map(|a| a.len()).unwrap_or(0)
        )
    } else {
        format!(
            "已创建组合「{}」（ID：{}）。",
            data["group"]["name"].as_str().unwrap_or(""),
            data["group"]["id"].as_str().unwrap_or("")
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_groups_update(args: &mut Args) -> Result<Rendered, CliError> {
    let name = args.take_value("--name")?;
    let has_skills = args.has_flag("--skills");
    let skills_list = args.take_values("--skills")?;
    let add = args.take_values("--add")?;
    let remove = args.take_values("--remove")?;
    let group = one_positional(args, "group")?;
    args.finish()?;

    let state = open_state(args)?;
    let req = ops::GroupUpdateRequest {
        group,
        name,
        skills: if has_skills { Some(skills_list) } else { None },
        add,
        remove,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "groups.update", params, |st| {
        ops::do_group_update(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将更新组合「{}」（{} 个 skill）。",
            data["group"]["name"].as_str().unwrap_or(""),
            data["group"]["skill_ids"].as_array().map(|a| a.len()).unwrap_or(0)
        )
    } else {
        format!(
            "已更新组合「{}」（当前 {} 个 skill）。",
            data["group"]["name"].as_str().unwrap_or(""),
            data["group"]["skill_ids"].as_array().map(|a| a.len()).unwrap_or(0)
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_groups_delete(args: &mut Args) -> Result<Rendered, CliError> {
    let group = one_positional(args, "group")?;
    args.finish()?;
    let state = open_state(args)?;
    let req = ops::GroupDeleteRequest {
        group,
        yes: args.g.yes,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "groups.delete", params, |st| {
        ops::do_group_delete(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!("（预览，未落盘）将删除组合「{}」。", data["group"]["name"].as_str().unwrap_or(""))
    } else {
        format!("已删除组合「{}」。", data["deleted"]["name"].as_str().unwrap_or(""))
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_groups_apply(args: &mut Args) -> Result<Rendered, CliError> {
    let to = args.take_values("--to")?;
    let action = args.take_value("--action")?.unwrap_or_else(|| "install".into());
    let group = one_positional(args, "group")?;
    args.finish()?;
    if to.is_empty() {
        return Err(CliError::usage("缺少 --to <agent>")
            .with_next("skilldock groups apply <group> --to claude --dry-run --json"));
    }
    let state = open_state(args)?;
    let req = ops::GroupApplyRequest {
        group,
        to,
        action,
        replace: args.g.replace,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "groups.apply", params, |st| {
        ops::do_group_apply(st, &req)
    })?;
    let plans = plans_of(&data);
    let applied = data["applied"].as_u64().unwrap_or(0);
    let human = if args.g.dry_run {
        format!("（预览，未落盘）\n{}", plans_table(&plans))
    } else {
        format!("组合操作完成（变更 {applied} 项）\n{}", plans_table(&plans))
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_market_search(args: &mut Args) -> Result<Rendered, CliError> {
    let provider = args.take_value("--provider")?.unwrap_or_else(|| "skills.sh".into());
    let limit = match args.take_value("--limit")? {
        Some(v) => v.parse::<usize>().map_err(|_| CliError::usage("--limit 需要一个整数"))?,
        None => 20,
    };
    let query = one_positional(args, "query")?;
    args.finish()?;
    // 市场搜索虽是只读，但仍需加载一次状态以初始化代理设置（自动探测本机代理）。
    let _ = open_state(args);
    let data = ops::do_market_search(&provider, &query, limit)?;
    let rows: Vec<Vec<String>> = data["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|it| {
            vec![
                it["skill_id"].as_str().unwrap_or("").to_string(),
                it["source"].as_str().unwrap_or("-").to_string(),
                it["installs"].to_string(),
                it["name"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    let human = if rows.is_empty() {
        format!("在 {provider} 上没有搜到「{query}」。")
    } else {
        format!(
            "市场搜索（{provider}）共命中 {} 条\n{}",
            data["total"],
            table(&["SKILL_ID", "SOURCE", "热度", "名称"], &rows)
        )
    };
    Ok(Rendered::new(data, human))
}

pub fn cmd_market_install(args: &mut Args) -> Result<Rendered, CliError> {
    let provider = args.take_value("--provider")?.unwrap_or_else(|| "skills.sh".into());
    let source = args.take_value("--source")?.unwrap_or_default();
    let to = args.take_values("--to")?;
    let skill_id = one_positional(args, "skill_id")?;
    args.finish()?;

    let state = open_state(args)?;
    let req = ops::MarketInstallRequest {
        skill_id,
        source,
        provider,
        to,
        replace: args.g.replace,
        dry_run: args.g.dry_run,
    };
    let params = serde_json::to_value(&req).unwrap_or(Value::Null);
    let data = run_mutation(&state, args, "market.install", params, |st| {
        ops::do_market_install(st, &req)
    })?;
    let human = if args.g.dry_run {
        format!(
            "（预览，未落盘）将从 {} 下载 {} 至 {}",
            data["provider"].as_str().unwrap_or(""),
            data["skill_id"].as_str().unwrap_or(""),
            data["target_dir"].as_str().unwrap_or("")
        )
    } else {
        format!(
            "已从市场下载并入库：{}（{}）",
            data["library_skill_id"].as_str().unwrap_or(""),
            data["dest"].as_str().unwrap_or("")
        )
    };
    Ok(Rendered::new(data, human))
}

#[allow(dead_code)]
fn _unused(_: &Value) {}
