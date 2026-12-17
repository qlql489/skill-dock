//! `skilldock` CLI 入口：参数 → 分发 → 统一输出/退出码。
//!
//! Tauri 完全不参与这里：CLI 是个普通进程。写操作优先交给正在运行的 GUI
//! （控制 socket，见 `ipc`），GUI 没跑时自己抢 `state.lock` 直跑。

pub mod args;
pub mod cmds;
pub mod error;
pub mod output;
pub mod remote;
pub mod schema;

pub const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn run(raw: Vec<String>) -> i32 {
    // 解析都可能失败，先按原始 token 判断是否要 JSON，保证错误也有信封。
    let want_json = raw.iter().any(|a| a == "--json" || a == "-j");
    let mut args = match args::Args::parse(raw) {
        Ok(a) => a,
        Err(e) => return output::Out::new(want_json, false).fail(&e),
    };
    let out = output::Out::new(args.g.json, args.g.quiet);

    match dispatch(&mut args) {
        Ok(rendered) => {
            out.emit(rendered);
            error::EXIT_OK
        }
        Err(e) => out.fail(&e),
    }
}

fn dispatch(args: &mut args::Args) -> Result<output::Rendered, error::CliError> {
    if args.is_empty() {
        return Ok(schema::root_help());
    }
    if args.has_flag("--help") || args.has_flag("-h") {
        return Ok(schema::command_help(&args.tokens));
    }

    let head = args.shift().unwrap_or_default();
    match head.as_str() {
        "version" | "--version" | "-V" => Ok(cmds::cmd_version()),
        "schema" => {
            args.finish()?;
            Ok(schema::catalog_rendered())
        }
        "help" => Ok(schema::command_help(&args.tokens)),
        "status" => cmds::cmd_status(args),
        "doctor" => cmds::cmd_doctor(args),
        "agents" => match args.peek() {
            Some("list") | None => {
                if args.peek() == Some("list") {
                    args.shift();
                }
                cmds::cmd_agents_list(args)
            }
            Some("enable") => {
                args.shift();
                cmds::cmd_agents_set_enabled(args, true)
            }
            Some("disable") => {
                args.shift();
                cmds::cmd_agents_set_enabled(args, false)
            }
            Some(other) => Err(cmds::unsupported(&format!("agents {other}"))),
        },
        "skills" => match args.shift().as_deref() {
            Some("list") => cmds::cmd_skills_list(args),
            Some("show") => cmds::cmd_skills_show(args),
            Some("migrate") => cmds::cmd_skills_migrate(args),
            Some("delete") => cmds::cmd_skills_delete(args),
            Some(other) => Err(cmds::unsupported(&format!("skills {other}"))),
            None => Err(error::CliError::usage("skills 需要子命令")
                .with_next("skilldock skills list --json")),
        },
        "sources" => match args.peek() {
            Some("list") | None => {
                if args.peek() == Some("list") {
                    args.shift();
                }
                cmds::cmd_sources_list(args)
            }
            Some("add") => {
                args.shift();
                cmds::cmd_sources_add(args)
            }
            Some("rescan") => {
                args.shift();
                cmds::cmd_sources_rescan(args)
            }
            Some("check-updates") => {
                args.shift();
                cmds::cmd_sources_check_updates(args)
            }
            Some("update") => {
                args.shift();
                cmds::cmd_sources_update(args)
            }
            Some("remove") => {
                args.shift();
                cmds::cmd_sources_remove(args)
            }
            Some(other) => Err(cmds::unsupported(&format!("sources {other}"))),
        },
        "discover" => cmds::cmd_discover(args),
        "adopt" => cmds::cmd_adopt(args),
        "groups" => match args.peek() {
            Some("list") | None => {
                if args.peek() == Some("list") {
                    args.shift();
                }
                cmds::cmd_groups_list(args)
            }
            Some("create") => {
                args.shift();
                cmds::cmd_groups_create(args)
            }
            Some("update") => {
                args.shift();
                cmds::cmd_groups_update(args)
            }
            Some("delete") => {
                args.shift();
                cmds::cmd_groups_delete(args)
            }
            Some("apply") => {
                args.shift();
                cmds::cmd_groups_apply(args)
            }
            Some(other) => Err(cmds::unsupported(&format!("groups {other}"))),
        },
        "market" => match args.shift().as_deref() {
            Some("search") => cmds::cmd_market_search(args),
            Some("install") => cmds::cmd_market_install(args),
            Some(other) => Err(cmds::unsupported(&format!("market {other}"))),
            None => Err(error::CliError::usage("market 需要子命令（search / install）")
                .with_next("skilldock market search <query> --json")),
        },
        "install" => cmds::cmd_install(args),
        "uninstall" => cmds::cmd_uninstall(args),
        other => Err(error::CliError::usage(format!("未知命令 {other}"))
            .with_next("skilldock --help")),
    }
}
