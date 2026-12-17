//! 手写参数解析：契约比语法糖重要。
//!
//! - 全局参数可以出现在任意位置（`--json`、`--dry-run`、`--yes`、`--replace`、
//!   `--quiet`、`--data-dir`），先被摘掉，剩下的交给子命令。
//! - 列表型参数同时接受 `--to a,b`、`--to a --to b` 和 `--to=a,b`，少一种
//!   写法就多一类 Agent 调错的机会。
//! - 未知参数直接报用法错误，而不是静默忽略——Agent 拼错 flag 时必须失败，
//!   否则它以为操作生效了。

use super::error::CliError;
use std::path::PathBuf;

#[derive(Debug, Default, Clone)]
pub struct Globals {
    pub json: bool,
    pub quiet: bool,
    pub dry_run: bool,
    pub yes: bool,
    pub replace: bool,
    pub data_dir: Option<PathBuf>,
}

pub struct Args {
    pub g: Globals,
    pub tokens: Vec<String>,
}

impl Args {
    pub fn parse(raw: Vec<String>) -> Result<Self, CliError> {
        let mut g = Globals::default();
        let mut tokens = Vec::new();
        let mut it = raw.into_iter();
        while let Some(tok) = it.next() {
            match tok.as_str() {
                "--json" | "-j" => g.json = true,
                "--quiet" => g.quiet = true,
                "--dry-run" => g.dry_run = true,
                "--yes" | "-y" => g.yes = true,
                "--replace" => g.replace = true,
                "--data-dir" => {
                    let v = it
                        .next()
                        .ok_or_else(|| CliError::usage("--data-dir 需要一个路径"))?;
                    g.data_dir = Some(PathBuf::from(v));
                }
                _ if tok.starts_with("--data-dir=") => {
                    g.data_dir = Some(PathBuf::from(&tok["--data-dir=".len()..]));
                }
                _ => tokens.push(tok),
            }
        }
        Ok(Self { g, tokens })
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn shift(&mut self) -> Option<String> {
        if self.tokens.is_empty() {
            None
        } else {
            Some(self.tokens.remove(0))
        }
    }

    pub fn peek(&self) -> Option<&str> {
        self.tokens.first().map(|s| s.as_str())
    }

    pub fn has_flag(&self, name: &str) -> bool {
        self.tokens.iter().any(|t| t == name || t.starts_with(&format!("{name}=")))
    }

    /// 摘掉一个布尔开关（不带取值），返回是否出现过。
    pub fn take_flag(&mut self, name: &str) -> bool {
        let mut found = false;
        let mut i = 0;
        while i < self.tokens.len() {
            if self.tokens[i] == name {
                self.tokens.remove(i);
                found = true;
                continue;
            }
            i += 1;
        }
        found
    }

    /// 摘掉一个单值参数，返回最后一次出现的值。
    pub fn take_value(&mut self, name: &str) -> Result<Option<String>, CliError> {
        let prefix = format!("{name}=");
        let mut found: Option<String> = None;
        let mut i = 0;
        while i < self.tokens.len() {
            let tok = self.tokens[i].clone();
            if tok == name {
                if i + 1 >= self.tokens.len() {
                    return Err(CliError::usage(format!("{name} 缺少取值")));
                }
                found = Some(self.tokens.remove(i + 1));
                self.tokens.remove(i);
                continue;
            }
            if let Some(v) = tok.strip_prefix(&prefix) {
                found = Some(v.to_string());
                self.tokens.remove(i);
                continue;
            }
            i += 1;
        }
        Ok(found)
    }

    /// 摘掉一个可重复、可逗号分隔的列表参数。
    pub fn take_values(&mut self, name: &str) -> Result<Vec<String>, CliError> {
        let prefix = format!("{name}=");
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.tokens.len() {
            let tok = self.tokens[i].clone();
            if tok == name {
                if i + 1 >= self.tokens.len() {
                    return Err(CliError::usage(format!("{name} 缺少取值")));
                }
                push_list(&mut out, &self.tokens.remove(i + 1));
                self.tokens.remove(i);
                continue;
            }
            if let Some(v) = tok.strip_prefix(&prefix) {
                push_list(&mut out, v);
                self.tokens.remove(i);
                continue;
            }
            i += 1;
        }
        Ok(out)
    }

    /// 取出所有位置参数（不含 `-` 开头的 token）。
    pub fn take_positionals(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = Vec::new();
        for tok in self.tokens.drain(..) {
            if tok.starts_with('-') {
                rest.push(tok);
            } else {
                out.push(tok);
            }
        }
        self.tokens = rest;
        out
    }

    /// 子命令把自己认识的参数摘完后调用：还有残留 → 拼错或多余参数。
    pub fn finish(&self) -> Result<(), CliError> {
        if let Some(tok) = self.tokens.iter().find(|t| t.starts_with('-')) {
            return Err(CliError::usage(format!("未知参数 {tok}"))
                .with_next("skilldock schema --json 查看完整参数表"));
        }
        if let Some(tok) = self.tokens.first() {
            return Err(CliError::usage(format!("多余的参数 {tok}"))
                .with_next("skilldock schema --json 查看完整参数表"));
        }
        Ok(())
    }
}

fn push_list(out: &mut Vec<String>, raw: &str) {
    for part in raw.split(',') {
        let p = part.trim();
        if !p.is_empty() {
            out.push(p.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        Args::parse(args.iter().map(|s| s.to_string()).collect()).unwrap()
    }

    #[test]
    fn globals_are_extracted_from_anywhere() {
        let a = parse(&["install", "pdf", "--to", "claude", "--json", "--dry-run"]);
        assert!(a.g.json && a.g.dry_run && !a.g.yes);
        assert_eq!(a.tokens, vec!["install", "pdf", "--to", "claude"]);
    }

    #[test]
    fn repeated_and_comma_flags_both_work() {
        let mut a = parse(&["install", "x", "--to", "a,b", "--to", "c"]);
        assert_eq!(a.take_values("--to").unwrap(), vec!["a", "b", "c"]);
        assert_eq!(a.take_positionals(), vec!["install", "x"]);
    }

    #[test]
    fn equals_form_works() {
        let mut a = parse(&["--to=a,b", "x"]);
        assert_eq!(a.take_values("--to").unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn unknown_flag_is_an_error() {
        let mut a = parse(&["skills", "list", "--limt", "5"]);
        a.take_value("--limit").unwrap();
        assert!(a.finish().is_err(), "typo must fail");
    }
}
