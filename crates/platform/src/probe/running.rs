//! Never consume or log subprocess stdout/stderr. Only the exact, initially
//! empty file reserved for this job can supply a fingerprint report.
use anyhow::{Result, anyhow, ensure};
use rustix::{
    io::Errno,
    process::{
        Pid, Signal, WaitId, WaitIdOptions, WaitIdStatus, geteuid, kill_process_group, waitid,
    },
};
use serde_json::Value;
use std::{
    io::{Read, Seek},
    os::unix::fs::MetadataExt,
    process::Child,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tempfile::{NamedTempFile, TempDir};

const LIMIT: u64 = 1024 * 1024;
const DEADLINE: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(15);
const INVALID: &str = "本机检测报告无效或超过大小限制";

/// A cooperative cancellation handle. Signaling after the job is finished
/// cannot affect another process, even if Linux reuses the PID.
#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

#[must_use = "wait for the approved attempt or drop it to terminate the process group"]
pub struct Running {
    child: Option<Child>,
    pub(super) deadline: Instant,
    cancellation: Cancellation,
    report: Option<NamedTempFile>,
    _dir: TempDir,
}

impl Running {
    pub(super) fn new(
        child: Child,
        dir: TempDir,
        report: Option<NamedTempFile>,
        started: Instant,
    ) -> Self {
        Self {
            child: Some(child),
            deadline: started + DEADLINE,
            cancellation: Cancellation::default(),
            report,
            _dir: dir,
        }
    }

    pub fn cancellation(&self) -> Cancellation {
        self.cancellation.clone()
    }

    /// Call immediately on a blocking thread. Any post-spawn error is
    /// inconclusive: the caller must not retry or release the reservation.
    pub fn wait(mut self) -> Result<Option<Value>> {
        loop {
            ensure!(
                !self.cancellation.0.load(Ordering::Acquire),
                "本机任务已取消"
            );
            ensure!(Instant::now() < self.deadline, "本机任务超时");
            if let Some(file) = &self.report {
                check_report(file)?;
            }
            if let Some(status) = poll(self.child.as_ref().expect("owned until exit"))? {
                self.stop()?;
                ensure!(status.exit_status() == Some(0), "本机任务执行失败");
                return self.report.as_mut().map(read_report).transpose();
            }
            thread::sleep(POLL.min(self.deadline.saturating_duration_since(Instant::now())));
        }
    }

    fn stop(&mut self) -> Result<()> {
        let Some(mut child) = self.child.take() else {
            return Ok(());
        };
        // WNOWAIT keeps even an exited leader's PID reserved while signaling
        // its remaining descendants. Never signal a group after reaping.
        poll(&child)?;
        let pid = Pid::from_child(&child);
        ensure!(pid != Pid::INIT, "本机任务进程组异常");
        let killed = kill_process_group(pid, Signal::KILL);
        if killed.is_err() {
            let _ = child.kill();
        }
        // Even SIGKILL can be delayed by uninterruptible kernel I/O. Do
        // not extend the request deadline to wait for such a child.
        if child.try_wait()?.is_none() {
            thread::Builder::new()
                .name("probe-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                })?;
        }
        ensure!(
            matches!(killed, Ok(()) | Err(Errno::SRCH)),
            "本机任务进程组未能结束"
        );
        Ok(())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

fn poll(child: &Child) -> Result<Option<WaitIdStatus>> {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    loop {
        match waitid(WaitId::Pid(Pid::from_child(child)), options) {
            Err(Errno::INTR) => continue,
            Err(_) => return Err(anyhow!("本机任务状态不可用")),
            Ok(s) => return Ok(s),
        }
    }
}

fn check_report(file: &NamedTempFile) -> Result<u64> {
    let md = file.as_file().metadata()?;
    let named = file.path().symlink_metadata()?;
    ensure!(
        named.is_file()
            && named.ino() == md.ino()
            && named.dev() == md.dev()
            && md.uid() == geteuid().as_raw()
            && md.nlink() == 1
            && md.mode() & 0o077 == 0
            && md.len() <= LIMIT,
        INVALID
    );
    Ok(md.len())
}

fn read_report(file: &mut NamedTempFile) -> Result<Value> {
    let size = check_report(file)?;
    ensure!(size > 0, INVALID);
    let fd = file.as_file_mut();
    fd.rewind()?;
    let mut data = Vec::with_capacity(size as usize);
    fd.take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 == size && check_report(file)? == size,
        INVALID
    );
    let report: Value = serde_json::from_slice(&data).map_err(|_| anyhow!(INVALID))?;
    ensure!(report.is_object(), INVALID);
    Ok(report)
}
