//! 进程间互斥：GUI 启动时独占 `state.lock`，CLI 的写操作必须抢到同一个锁。
//!
//! 为什么需要它：GUI 把整份 state 放在内存里，每次改动都整份重写 state.json。
//! 如果 CLI 在 GUI 运行期间也去写，两边各自基于旧快照落盘，后写的会把先写的
//! 静默覆盖掉。读操作不需要锁——state.json 一直是「临时文件 + rename」的原子
//! 替换，任何时刻读到的都是完整快照。
//!
//! 实现：Unix 用 `flock`（进程崩溃时内核自动释放）；Windows 用 `share_mode(0)`
//! 独占打开（句柄关闭即释放，进程被杀也一样）。

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct ProcessLock {
    _file: File,
    #[allow(dead_code)] // 留给控制 socket 拼错误信息
    path: PathBuf,
}

impl ProcessLock {
    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn ensure_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
}

#[cfg(unix)]
pub fn try_acquire(path: &Path) -> std::io::Result<Option<ProcessLock>> {
    use std::os::unix::io::AsRawFd;

    ensure_parent(path);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .open(path)?;
    // SAFETY: fd is valid for the lifetime of `file`; flock only needs the fd.
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        return Ok(Some(ProcessLock {
            _file: file,
            path: path.to_path_buf(),
        }));
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) {
        Ok(None)
    } else {
        Err(err)
    }
}

#[cfg(windows)]
pub fn try_acquire(path: &Path) -> std::io::Result<Option<ProcessLock>> {
    use std::os::windows::fs::OpenOptionsExt;

    const ERROR_SHARING_VIOLATION: i32 = 32;

    ensure_parent(path);
    match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .share_mode(0)
        .open(path)
    {
        Ok(file) => Ok(Some(ProcessLock {
            _file: file,
            path: path.to_path_buf(),
        })),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
        Err(e) => Err(e),
    }
}

/// 带超时的抢锁：GUI 启动时用，等一小会儿让正在跑的 CLI 写完再接管。
pub fn acquire_for(path: &Path, timeout: Duration) -> std::io::Result<Option<ProcessLock>> {
    let start = Instant::now();
    loop {
        if let Some(lock) = try_acquire(path)? {
            return Ok(Some(lock));
        }
        if start.elapsed() >= timeout {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// GUI 进程把锁挂在这里持有到退出（AppState 生命周期之外的全局位置）。
pub fn hold_in_process(lock: ProcessLock) {
    static HOLDER: once_cell::sync::Lazy<parking_lot::Mutex<Option<ProcessLock>>> =
        once_cell::sync::Lazy::new(|| parking_lot::Mutex::new(None));
    *HOLDER.lock() = Some(lock);
}

/// 锁当前是否被别的进程持有。只用于 status/doctor 这类探测，不参与逻辑。
pub fn is_busy(path: &Path) -> bool {
    match try_acquire(path) {
        Ok(Some(lock)) => {
            drop(lock);
            false
        }
        Ok(None) => true,
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_is_busy_until_first_drops() {
        let dir = std::env::temp_dir().join(format!("skilldock-lock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.lock");

        let first = try_acquire(&path).unwrap().expect("first lock");
        assert!(is_busy(&path), "held lock must read as busy");
        assert!(try_acquire(&path).unwrap().is_none(), "second lock must fail");

        drop(first);
        assert!(!is_busy(&path), "released lock must read as free");
        assert!(try_acquire(&path).unwrap().is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
