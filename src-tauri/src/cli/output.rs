//! 输出层：同一份结果，`--json` 走机器信封，人读模式走表格/文本。
//!
//! 信封（成功）：
//! ```json
//! {"schema_version":1,"ok":true,"data":{...},"warnings":[]}
//! ```
//! 信封（失败，仍写 stdout，退出码同时给出）：
//! ```json
//! {"schema_version":1,"ok":false,"error":{"code":"NOT_FOUND","message":"...","data":{"next":"..."}}}
//! ```

use super::error::CliError;
use serde_json::{json, Value};

pub const SCHEMA_VERSION: u32 = 1;

/// 命令的返回值：`data` 给机器，`human` 给人。
pub struct Rendered {
    pub data: Value,
    pub human: String,
}

impl Rendered {
    pub fn new(data: Value, human: impl Into<String>) -> Self {
        Self {
            data,
            human: human.into(),
        }
    }

    /// 人读模式不想单独排版时，直接给人看 JSON。
    pub fn json_only(data: Value) -> Self {
        let human = serde_json::to_string_pretty(&data).unwrap_or_default();
        Self { data, human }
    }
}

pub struct Out {
    pub json: bool,
    pub quiet: bool,
}

impl Out {
    pub fn new(json: bool, quiet: bool) -> Self {
        Self { json, quiet }
    }

    pub fn emit(&self, r: Rendered) {
        if self.json {
            let envelope = json!({
                "schema_version": SCHEMA_VERSION,
                "ok": true,
                "data": r.data,
                "warnings": [],
            });
            println!("{}", serialize(&envelope));
        } else if !self.quiet && !r.human.is_empty() {
            println!("{}", r.human);
        }
    }

    pub fn fail(&self, e: &CliError) -> i32 {
        if self.json {
            let envelope = json!({
                "schema_version": SCHEMA_VERSION,
                "ok": false,
                "error": {
                    "code": e.code,
                    "message": e.message,
                    "data": e.data,
                },
            });
            println!("{}", serialize(&envelope));
        } else {
            eprintln!("错误[{}]: {}", e.code, e.message);
            if let Some(next) = e.data.get("next").and_then(|v| v.as_str()) {
                eprintln!("下一步: {next}");
            }
        }
        e.exit
    }
}

fn serialize(v: &Value) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "{}".to_string())
}

pub fn print_json(v: &Value) {
    println!("{}", serialize(v));
}

// ---------------------------------------------------------------------------
// 人读表格
// ---------------------------------------------------------------------------

/// 等宽表格。中文按两列宽计算，避免 Agent 名字里有 CJK 时列错位。
pub fn table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let mut widths: Vec<usize> = headers.iter().map(|h| display_width(h)).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(display_width(cell));
            }
        }
    }

    let render = |cells: &[String], w: &[usize]| -> String {
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            let pad = w.get(i).copied().unwrap_or(0).saturating_sub(display_width(cell));
            line.push_str(&" ".repeat(pad));
        }
        line.trim_end().to_string()
    };

    let header_cells: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
    let mut out = render(&header_cells, &widths);
    out.push('\n');
    out.push_str(&render(&widths.iter().map(|w| "-".repeat(*w)).collect::<Vec<_>>(), &widths));
    for row in rows {
        out.push('\n');
        out.push_str(&render(row, &widths));
    }
    out
}

pub fn display_width(s: &str) -> usize {
    s.chars()
        .map(|c| {
            let cp = c as u32;
            let wide = (0x1100..=0x115F).contains(&cp)
                || (0x2E80..=0xA4CF).contains(&cp)
                || (0xAC00..=0xD7A3).contains(&cp)
                || (0xF900..=0xFAFF).contains(&cp)
                || (0xFE30..=0xFE6F).contains(&cp)
                || (0xFF00..=0xFF60).contains(&cp)
                || (0xFFE0..=0xFFE6).contains(&cp)
                || (0x20000..=0x3FFFD).contains(&cp);
            if wide {
                2
            } else {
                1
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_aligns_cjk() {
        let t = table(
            &["NAME", "COUNT"],
            &[vec!["共享目录".to_string(), "12".to_string()]],
        );
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(lines.len(), 3);
        // 「共享目录」占 8 列宽，COUNT 表头是 5 列 → 后续列对齐不受影响。
        assert!(lines[1].starts_with("------"));
    }
}
