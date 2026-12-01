//! 桌面进程（P1：无窗口，只做心跳）。
//!
//! 为什么 P1 不建窗口：overlay 模式下 explorer 的桌面仍在运行，一个全屏置底
//! 窗口会盖住桌面图标和右键菜单，用户看到的就是「桌面坏了」。桌面层必须与
//! 壁纸、图标、右键菜单一起接管（P4），在此之前它只作为被看护的子进程存在，
//! 用来验证宿主的拉起、崩溃计数与回落链路。
//!
//! 心跳写进日志的间隔是 30 s：足够证明进程活着，又不会把 `shell.log` 刷爆。

/// 心跳间隔。
const HEARTBEAT: std::time::Duration = std::time::Duration::from_secs(30);

pub fn run() -> eframe::Result<()> {
    let Some(_mutex) = super::guard::claim_mutex(crate::edition::DESKTOP_MUTEX) else {
        super::guard::log("desktop: another instance is already running; exiting");
        return Ok(());
    };
    super::guard::log(&format!(
        "desktop: start (pid {}, no window in P1)",
        std::process::id()
    ));

    // 被宿主杀掉时也要留下一条「我退出过」的证据，便于排查崩溃循环。
    struct LogOnDrop;
    impl Drop for LogOnDrop {
        fn drop(&mut self) {
            super::guard::log("desktop: exit");
        }
    }
    let _log = LogOnDrop;

    // 退出信号：宿主 kill 时进程直接终止，收不到信号，所以这里只做常驻
    // 心跳；真正的「优雅退出」由 P4 引入窗口消息循环后再补。
    loop {
        std::thread::sleep(HEARTBEAT);
        if super::guard::has_fallen_back() {
            super::guard::log("desktop: host fell back; exiting");
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_is_long_enough_to_keep_log_small() {
        // 一天的心跳行数必须远小于日志滚动阈值（256 KiB / 约 60 B 每行）。
        let per_day = 86_400 / HEARTBEAT.as_secs();
        assert!(per_day < 3_000, "心跳过密会刷爆 shell.log：{per_day} 行/天");
    }
}
