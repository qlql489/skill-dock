//! GUI 控制 socket。
//!
//! CLI 在 App 运行时把**写操作**交给 GUI 进程执行：GUI 内存里那份 `AppState`
//! 是唯一写者，避免了「两个进程各改一份、后写的覆盖先写的」的静默丢数据。
//!
//! 为什么只做写通道：读操作直接读 `state.json` 就够了——它每次都是临时文件 +
//! rename 原子替换，任何时刻都是完整快照，走 IPC 只会多一层延迟和失败模式。
//!
//! 协议：Unix domain socket，一行一个 JSON。
//! 请求 `{"method":"install","params":{...}}`；
//! 响应与 CLI 的 `--json` 信封完全一致（`{schema_version,ok,data,warnings}` 或
//! `{schema_version,ok:false,error}`），Agent 看到的错误码不因走不走 socket 而变。

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::ops::{self, InstallRequest, OpError, UninstallRequest};
use crate::state::AppState;

pub const SOCKET_FILE: &str = "control.sock";

pub fn socket_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SOCKET_FILE)
}

/// 控制通道现在真的可用吗（而不是只留下一个上次崩溃的死文件）。
pub fn available(data_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        std::os::unix::net::UnixStream::connect(socket_path(data_dir)).is_ok()
    }
    #[cfg(not(unix))]
    {
        let _ = data_dir;
        false
    }
}

#[derive(Debug, Deserialize)]
struct Request {
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Debug, Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: &'a str,
    #[serde(skip_serializing_if = "Value::is_null")]
    data: &'a Value,
}

/// 在后台线程里监听控制 socket。失败只记日志：CLI 会退化成「抢锁直跑」，
/// GUI 本身的功能不受影响。
///
/// `on_change` 在每次成功写入后触发，GUI 用它通知前端刷新（CLI 改的东西
/// 已经落进内存状态，界面得跟着动）。
pub fn serve(state: Arc<AppState>, on_change: Arc<dyn Fn() + Send + Sync>) {
    #[cfg(unix)]
    unix::serve(state, on_change);

    #[cfg(not(unix))]
    {
        let _ = (state, on_change);
        log::warn!("Windows 尚未实现控制 socket，CLI 在 App 运行时只能读、写会返回 BUSY");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::time::Duration;

    pub fn serve(state: Arc<AppState>, on_change: Arc<dyn Fn() + Send + Sync>) {
        let path = super::socket_path(&state.data_dir);
        // 能走到这里说明 state.lock 已经被本进程持有，所以磁盘上残留的 socket
        // 一定是上次崩溃留下的死文件，可以放心删。
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("清理旧控制 socket 失败（{}）：{e}", path.display());
            }
        }
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(e) => {
                log::warn!("控制 socket 监听失败（{}）：{e}", path.display());
                return;
            }
        };
        // 谁都能读 data 目录，但只有本用户能连：unix socket 的 connect 会检查
        // 文件写权限。0600 + 目录权限即可，不用再做 peer credential 校验。
        if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
            log::warn!("控制 socket 权限设置失败：{e}");
            let _ = std::fs::remove_file(&path);
            return;
        }
        log::info!("控制 socket 就绪：{}", path.display());

        std::thread::spawn(move || {
            for conn in listener.incoming() {
                match conn {
                    Ok(stream) => {
                        let st = state.clone();
                        let cb = on_change.clone();
                        std::thread::spawn(move || {
                            if let Err(e) = handle(stream, &st, cb.as_ref()) {
                                log::debug!("控制连接结束：{e}");
                            }
                        });
                    }
                    Err(e) => log::warn!("控制 socket accept 失败：{e}"),
                }
            }
        });
    }

    /// 一个连接一个请求：CLI 每次写操作新建连接，不需要长连接或会话状态。
    fn handle(
        stream: UnixStream,
        state: &AppState,
        on_change: &(dyn Fn() + Send + Sync),
    ) -> std::io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(180)))?;
        stream.set_write_timeout(Some(Duration::from_secs(180)))?;
        let mut writer = stream.try_clone()?;
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line)?;
        if line.trim().is_empty() {
            return Ok(());
        }

        let response = dispatch(state, on_change, line.trim());
        let mut body = serde_json::to_string(&response).unwrap_or_else(|_| "{\"ok\":false}".into());
        body.push('\n');
        writer.write_all(body.as_bytes())?;
        writer.flush()
    }

    fn parse_and_run<T: serde::de::DeserializeOwned>(
        method: &str,
        params: Value,
        f: impl FnOnce(T) -> Result<Value, OpError>,
    ) -> Result<Value, OpError> {
        serde_json::from_value::<T>(params)
            .map_err(|e| OpError::usage(format!("{method} 参数不合法：{e}")))
            .and_then(f)
    }

    fn dispatch(state: &AppState, on_change: &(dyn Fn() + Send + Sync), line: &str) -> Value {
        let req: Request = match serde_json::from_str(line) {
            Ok(r) => r,
            Err(e) => return error_value(OpError::usage(format!("无法解析请求：{e}"))),
        };

        let outcome = match req.method.as_str() {
            "install" => parse_and_run::<InstallRequest>("install", req.params, |r| {
                ops::do_install(state, &r)
            }),
            "uninstall" => parse_and_run::<UninstallRequest>("uninstall", req.params, |r| {
                ops::do_uninstall(state, &r)
            }),
            "sources.add_local" => {
                parse_and_run::<ops::SourceAddLocalRequest>("sources.add_local", req.params, |r| {
                    ops::do_source_add_local(state, &r)
                })
            }
            "sources.add_git" => {
                parse_and_run::<ops::SourceAddGitRequest>("sources.add_git", req.params, |r| {
                    ops::do_source_add_git(state, &r)
                })
            }
            "sources.add_zip" => {
                parse_and_run::<ops::SourceAddZipRequest>("sources.add_zip", req.params, |r| {
                    ops::do_source_add_zip(state, &r)
                })
            }
            "sources.rescan" => {
                parse_and_run::<ops::SourceRescanRequest>("sources.rescan", req.params, |r| {
                    ops::do_source_rescan(state, &r)
                })
            }
            "sources.update" => {
                parse_and_run::<ops::SourceUpdateRequest>("sources.update", req.params, |r| {
                    ops::do_source_update(state, &r)
                })
            }
            "sources.remove" => {
                parse_and_run::<ops::SourceRemoveRequest>("sources.remove", req.params, |r| {
                    ops::do_source_remove(state, &r)
                })
            }
            "adopt" => parse_and_run::<ops::AdoptOpRequest>("adopt", req.params, |r| {
                ops::do_adopt(state, &r)
            }),
            "skills.migrate" => {
                parse_and_run::<ops::SkillMigrateRequest>("skills.migrate", req.params, |r| {
                    ops::do_skill_migrate(state, &r)
                })
            }
            "skills.delete" => {
                parse_and_run::<ops::SkillDeleteRequest>("skills.delete", req.params, |r| {
                    ops::do_skill_delete(state, &r)
                })
            }
            "doctor.fix" => {
                parse_and_run::<ops::DoctorFixRequest>("doctor.fix", req.params, |r| {
                    ops::do_doctor_fix(state, &r)
                })
            }
            "agents.set_enabled" => {
                parse_and_run::<ops::AgentSetEnabledRequest>(
                    "agents.set_enabled",
                    req.params,
                    |r| ops::do_agent_set_enabled(state, &r),
                )
            }
            "groups.create" => {
                parse_and_run::<ops::GroupCreateRequest>("groups.create", req.params, |r| {
                    ops::do_group_create(state, &r)
                })
            }
            "groups.update" => {
                parse_and_run::<ops::GroupUpdateRequest>("groups.update", req.params, |r| {
                    ops::do_group_update(state, &r)
                })
            }
            "groups.delete" => {
                parse_and_run::<ops::GroupDeleteRequest>("groups.delete", req.params, |r| {
                    ops::do_group_delete(state, &r)
                })
            }
            "groups.apply" => {
                parse_and_run::<ops::GroupApplyRequest>("groups.apply", req.params, |r| {
                    ops::do_group_apply(state, &r)
                })
            }
            "market.install" => {
                parse_and_run::<ops::MarketInstallRequest>("market.install", req.params, |r| {
                    ops::do_market_install(state, &r)
                })
            }
            other => Err(OpError::usage(format!("控制接口不支持 {other}"))
                .with_next("skilldock schema --json 查看支持的命令")),
        };

        match outcome {
            Ok(data) => {
                on_change();
                json!({
                    "schema_version": crate::cli::output::SCHEMA_VERSION,
                    "ok": true,
                    "data": data,
                    "warnings": [],
                })
            }
            Err(e) => error_value(e),
        }
    }

    fn error_value(e: OpError) -> Value {
        json!({
            "schema_version": crate::cli::output::SCHEMA_VERSION,
            "ok": false,
            "error": ErrorBody { code: e.code, message: &e.message, data: &e.data },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Skill;
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use uuid::Uuid;

    /// 测试数据目录必须短：macOS 的 unix socket 路径上限是 104 字节，
    /// `std::env::temp_dir()` 在 macOS 上本身就占掉 49 字节。
    fn short_dir(tag: &str) -> std::path::PathBuf {
        let id = Uuid::new_v4().simple().to_string();
        let dir = std::path::PathBuf::from(format!("/tmp/sd-{tag}-{}", &id[..8]));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fixture() -> (Arc<AppState>, std::path::PathBuf, std::path::PathBuf) {
        let dir = short_dir("ipc");
        let vault = dir.join("vault");
        std::fs::create_dir_all(vault.join("demo-skill")).unwrap();
        std::fs::write(
            vault.join("demo-skill/SKILL.md"),
            "---\nname: demo-skill\ndescription: test\n---\n",
        )
        .unwrap();
        let agents = dir.join("agents/fake");
        std::fs::create_dir_all(&agents).unwrap();

        let state = Arc::new(AppState::load(dir.clone()).unwrap());
        {
            let mut guard = state.inner.write();
            // 复用内置目标的结构，只改 id/目录，避免测试跟着字段增删漂移。
            let mut fake = guard.targets[0].clone();
            fake.id = "fake".into();
            fake.name = "Fake".into();
            fake.skills_dir = agents.clone();
            fake.extra_dirs.clear();
            fake.enabled = true;
            fake.is_shared_dir = false;
            fake.linked_to = None;
            fake.link_touched = false;
            guard.targets.retain(|t| t.id != "fake");
            guard.targets.push(fake);

            guard.skills.insert(
                "00000000-0000-0000-0000-000000000000:demo-skill".into(),
                Skill {
                    id: "00000000-0000-0000-0000-000000000000:demo-skill".into(),
                    source_id: Uuid::nil(),
                    name: "demo-skill".into(),
                    description: "test".into(),
                    relative_path: "demo-skill".into(),
                    absolute_path: vault.join("demo-skill"),
                    has_skill_md: true,
                    content_hash: String::new(),
                    modified_at: chrono::Utc::now(),
                    size_bytes: 0,
                    is_shared: false,
                    is_symlink: false,
                    symlink_target: None,
                },
            );
        }
        state.save().unwrap();
        (state, dir, agents)
    }

    fn wait_for_socket(path: &std::path::Path) {
        for _ in 0..150 {
            if path.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("控制 socket 没有出现：{}", path.display());
    }

    #[test]
    fn socket_path_lives_in_data_dir() {
        let p = super::socket_path(std::path::Path::new("/tmp/sd"));
        assert_eq!(p, std::path::PathBuf::from("/tmp/sd/control.sock"));
    }

    /// 端到端：serve 起来后用 CLI 的同一个客户端发 install/uninstall，
    /// 验证「socket → ops → 落盘」这条链路和本地直跑结果一致。
    #[test]
    fn install_and_uninstall_over_socket() {
        let (state, dir, agents) = fixture();
        let changed = Arc::new(AtomicUsize::new(0));
        let counter = changed.clone();
        super::serve(
            state.clone(),
            Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            }),
        );
        wait_for_socket(&super::socket_path(&dir));

        let install = json!({"skill": "demo-skill", "to": ["fake"]});
        let data = crate::cli::remote::call(&dir, "install", install.clone())
            .expect("控制通道可用")
            .expect("安装应成功");
        assert_eq!(data["applied"], 1, "{data}");
        assert_eq!(changed.load(Ordering::SeqCst), 1, "写操作后应通知界面刷新");
        assert!(agents.join("demo-skill").is_symlink(), "应建立软链");

        // 幂等重试：不再计数，也不改动作
        let again = crate::cli::remote::call(&dir, "install", install)
            .unwrap()
            .unwrap();
        assert_eq!(again["applied"], 0);
        assert_eq!(again["actions"][0]["action"], "already-installed");

        // 未知方法：内层错误（说明 GUI 收到了请求），不能被当成「没连上」回退
        let err = crate::cli::remote::call(&dir, "nope", json!({}))
            .unwrap()
            .unwrap_err();
        assert_eq!(err.code, "USAGE");
        assert_eq!(err.exit, crate::cli::error::EXIT_USAGE);

        let data = crate::cli::remote::call(&dir, "uninstall", json!({"skill": "demo-skill"}))
            .unwrap()
            .unwrap();
        assert_eq!(data["applied"], 1);
        assert!(!agents.join("demo-skill").exists(), "软链应被移除");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unavailable_channel_is_outer_error() {
        let dir = short_dir("none");
        // 没有 socket 监听：外层 Err 让调用方回退到抢锁直跑
        assert!(
            crate::cli::remote::call(&dir, "install", json!({})).is_err(),
            "没有 socket 时必须是传输层错误"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
