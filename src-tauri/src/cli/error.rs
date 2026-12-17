//! CLI 错误类型：统一携带「机器可读 code + 人类可读 message + 下一步提示」，
//! 由 [`crate::ops::OpError`] 映射而来，出口是进程退出码。

use crate::ops::{
    OpError, CODE_BUSY, CODE_CONFLICT, CODE_CONFIRM, CODE_INTERNAL, CODE_NOT_FOUND, CODE_USAGE,
};
use serde_json::Value;

pub const EXIT_OK: i32 = 0;
pub const EXIT_INTERNAL: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_NOT_FOUND: i32 = 3;
pub const EXIT_CONFLICT: i32 = 4;
pub const EXIT_BUSY: i32 = 5;
pub const EXIT_CONFIRM: i32 = 6;

#[derive(Debug, Clone)]
pub struct CliError {
    /// 用 String 而不是 &'static str：socket 会把 GUI 进程里的 code 原样带回来，
    /// 本地映射表覆盖不到时也要能照原样透传给 Agent。
    pub code: String,
    pub message: String,
    pub data: Value,
    pub exit: i32,
}

impl CliError {
    pub fn new(code: &str, exit: i32, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            data: Value::Null,
            exit,
        }
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(CODE_USAGE, EXIT_USAGE, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(CODE_NOT_FOUND, EXIT_NOT_FOUND, message)
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(CODE_CONFLICT, EXIT_CONFLICT, message)
    }

    pub fn busy(message: impl Into<String>) -> Self {
        Self::new(CODE_BUSY, EXIT_BUSY, message)
    }

    pub fn confirm(message: impl Into<String>) -> Self {
        Self::new(CODE_CONFIRM, EXIT_CONFIRM, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(CODE_INTERNAL, EXIT_INTERNAL, message)
    }

    pub fn with_next(mut self, next: impl Into<String>) -> Self {
        if !self.data.is_object() {
            self.data = serde_json::json!({});
        }
        if let Some(obj) = self.data.as_object_mut() {
            obj.insert("next".to_string(), serde_json::json!(next.into()));
        }
        self
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    pub fn from_code(code: &str, message: impl Into<String>, data: Value) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            data,
            exit: exit_for(code),
        }
    }
}

fn exit_for(code: &str) -> i32 {
    match code {
        CODE_USAGE => EXIT_USAGE,
        CODE_NOT_FOUND => EXIT_NOT_FOUND,
        CODE_CONFLICT => EXIT_CONFLICT,
        CODE_BUSY => EXIT_BUSY,
        CODE_CONFIRM => EXIT_CONFIRM,
        _ => EXIT_INTERNAL,
    }
}

impl From<OpError> for CliError {
    fn from(e: OpError) -> Self {
        Self {
            code: e.code.to_string(),
            message: e.message,
            data: e.data,
            exit: exit_for(e.code),
        }
    }
}
