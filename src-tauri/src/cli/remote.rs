//! CLI 侧的控制 socket 客户端：把写操作发给正在运行的 App。

use super::error::CliError;
use serde_json::{json, Value};
use std::path::Path;

/// 返回值有两层含义，别合并：
/// - 外层 `Err`：**没有可用的控制通道**（App 没在跑，或 socket 是上次崩溃留下的
///   死文件）→ 调用方回退到「抢锁直跑」。
/// - 内层 `Err`：App 收到了请求并执行失败 → 原样返回给 Agent；此时绝不能回退
///   重试，否则同一个冲突会被执行两遍、错误码还会变。
pub fn call(
    data_dir: &Path,
    method: &str,
    params: Value,
) -> std::io::Result<Result<Value, CliError>> {
    #[cfg(unix)]
    {
        unix::call(data_dir, method, params)
    }
    #[cfg(not(unix))]
    {
        let _ = (data_dir, method, params);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "当前平台没有控制 socket",
        ))
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use crate::ipc;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    pub fn call(
        data_dir: &Path,
        method: &str,
        params: Value,
    ) -> std::io::Result<Result<Value, CliError>> {
        let mut stream = UnixStream::connect(ipc::socket_path(data_dir))?;
        // 安装/克隆/市场下载可能涉及网络请求，放宽到 180s 避免抢先于 git 120s 超时断开。
        stream.set_read_timeout(Some(Duration::from_secs(180)))?;
        stream.set_write_timeout(Some(Duration::from_secs(180)))?;

        let mut line = serde_json::to_string(&json!({"method": method, "params": params}))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()?;

        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response)?;
        let response = response.trim();
        if response.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "控制通道没有返回内容",
            ));
        }
        let value: Value = serde_json::from_str(response)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

        if value.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            return Ok(Ok(value.get("data").cloned().unwrap_or(Value::Null)));
        }

        let error = value.get("error").cloned().unwrap_or(Value::Null);
        let code = error
            .get("code")
            .and_then(|v| v.as_str())
            .unwrap_or("INTERNAL");
        let message = error
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("SkillDock 执行失败");
        let data = error.get("data").cloned().unwrap_or(Value::Null);
        Ok(Err(CliError::from_code(code, message, data)))
    }
}
