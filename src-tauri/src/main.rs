// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let mut args: Vec<String> = std::env::args().collect();

    // 同一个可执行文件兼作 CLI：
    // - 以 `skilldock` 的名字被调用（`install-cli` 装的软链 / 开发时的 bin）；
    // - 或显式 `skill-dock cli ...`（打包后的 .app 里只有这个二进制，
    //   内置 skill 就是靠这条路径保证 Agent 永远能调起来）。
    // 两种情况都不初始化 Tauri，所以不会有窗口、不抢单实例。
    let invoked_as_cli = args
        .first()
        .map(|a| {
            std::path::Path::new(a)
                .file_stem()
                .map(|s| s == "skilldock")
                .unwrap_or(false)
        })
        .unwrap_or(false);
    if invoked_as_cli {
        std::process::exit(skill_dock_lib::cli::run(args.drain(1..).collect()));
    }
    if args.get(1).map(|a| a == "cli").unwrap_or(false) {
        std::process::exit(skill_dock_lib::cli::run(args.drain(2..).collect()));
    }

    skill_dock_lib::run();
}
