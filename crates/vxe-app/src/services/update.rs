//! 检查更新 / 下载 / 校验 / 单文件替换的状态机与后台线程。
//!
//! UI 只读取 [`UpdatePhase`]；所有网络与磁盘工作都在后台线程完成，经 `mpsc`
//! 事件回到主循环的 [`UpdateRuntime::poll`]（每 50 ms 调用一次），不会阻塞 GPUI。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use vxe_core::config::{app_dir, program_dir};
use vxe_core::update::{
    self as core_update, NoteDocument, PendingSuccess, ReleaseInfo, UpdateError, UpdateStateFile,
    LATEST_MANIFEST_URL, MAX_DOWNLOAD_BYTES, RELEASES_API_URL, UPDATE_TEMP_NAME,
};

use vxe_win::update_http::{self, DownloadRequest, HttpRequest};

/// 编译期版本号（`v3.7.4` 形式，来自 build.rs 的 git tag / VXE_RELEASE_VERSION）。
pub const CURRENT_VERSION: &str = env!("VXE_VERSION");

const TOAST_DURATION: Duration = Duration::from_millis(2200);
const MANIFEST_MAX_BYTES: u64 = 256 * 1024;
const API_MAX_BYTES: u64 = 512 * 1024;
const SUMS_MAX_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub struct DownloadView {
    pub release: ReleaseInfo,
    pub downloaded: u64,
    pub total: u64,
    pub speed_bps: f64,
}

/// 关于卡片更新区的全部界面状态。
#[derive(Clone, Debug, PartialEq)]
pub enum UpdatePhase {
    Idle,
    Checking,
    UpToDate {
        current: String,
        latest: String,
    },
    Available {
        release: ReleaseInfo,
    },
    Downloading(DownloadView),
    Verifying {
        release: ReleaseInfo,
    },
    Applying {
        release: ReleaseInfo,
    },
    Restarting {
        release: ReleaseInfo,
    },
    Success {
        from: String,
        to: String,
        notes: NoteDocument,
    },
    CheckFailed {
        message: String,
    },
    DownloadFailed {
        downloaded: u64,
        total: u64,
        message: String,
    },
    VerifyFailed {
        expected: String,
        actual: String,
        message: String,
    },
    ApplyFailed {
        message: String,
        rolled_back: bool,
    },
}

impl UpdatePhase {
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking
                | Self::Downloading(_)
                | Self::Verifying { .. }
                | Self::Applying { .. }
                | Self::Restarting { .. }
        )
    }

    pub fn is_checking(&self) -> bool {
        matches!(self, Self::Checking)
    }

    pub fn is_success(&self) -> bool {
        matches!(self, Self::Success { .. })
    }

    /// 发现更新后（含下载、校验、替换与等待重启阶段）已知的新版本信息。
    ///
    /// 总览页更新提示胶囊只在有值时出现；检查中、无更新、失败与更新完成
    /// 状态返回 None。
    pub fn pending_release(&self) -> Option<&ReleaseInfo> {
        match self {
            Self::Available { release }
            | Self::Verifying { release }
            | Self::Applying { release }
            | Self::Restarting { release } => Some(release),
            Self::Downloading(view) => Some(&view.release),
            _ => None,
        }
    }
}

/// 自动检查间隔（秒）；`None` 表示 `never` 不自动检查。
pub fn update_frequency_interval_secs(frequency: &str) -> Option<u64> {
    match frequency {
        "6h" => Some(6 * 60 * 60),
        "12h" => Some(12 * 60 * 60),
        "daily" => Some(24 * 60 * 60),
        "never" => None,
        _ => Some(24 * 60 * 60),
    }
}

/// 纯函数：在 `now_unix` 时刻是否应自动检查更新。
///
/// `last_check_unix` 为最近一次检查（或尝试）时间；`None` 表示从未检查过，
/// 非 `never` 时立即到期。`never` 永不触发；未知频率按 `daily` 处理。
pub fn auto_check_due(frequency: &str, last_check_unix: Option<u64>, now_unix: u64) -> bool {
    let Some(interval) = update_frequency_interval_secs(frequency) else {
        return false;
    };
    match last_check_unix {
        None => true,
        Some(last) => now_unix.saturating_sub(last) >= interval,
    }
}

/// 纯函数：本次轮询是否应自动发起一次检查。
///
/// 每次进程启动后的首次轮询走 `startup_pending` 分支：除 `never` 外一律检查，
/// 不受上次检查时间与所选间隔影响。运行中的轮询继续按 [`auto_check_due`] 到期检查。
pub fn auto_check_should_start(
    frequency: &str,
    startup_pending: bool,
    last_check_unix: Option<u64>,
    now_unix: u64,
) -> bool {
    if startup_pending {
        update_frequency_interval_secs(frequency).is_some()
    } else {
        auto_check_due(frequency, last_check_unix, now_unix)
    }
}

struct CheckOutcome {
    available: Option<ReleaseInfo>,
    current: String,
    latest: String,
}

enum DownloadFailure {
    Cancelled,
    Network(String),
    Io(String),
    TooLarge(u64),
    Verify {
        expected: String,
        actual: String,
        size_ok: bool,
    },
}

enum ApplyFailure {
    Verify {
        expected: String,
        actual: String,
    },
    Io {
        message: String,
        rolled_back: bool,
    },
}

enum UpdateEvent {
    Checked(Result<CheckOutcome, UpdateError>),
    DownloadProgress {
        downloaded: u64,
        total: u64,
        speed_bps: f64,
    },
    DownloadVerifying,
    DownloadDone(Result<(), DownloadFailure>),
    ApplyDone(Result<PathBuf, ApplyFailure>),
}

#[derive(Clone, Debug)]
pub struct ToastView {
    pub text: String,
    pub until: Instant,
}

#[derive(Default, Debug)]
pub struct UpdatePoll {
    pub changed: bool,
    pub launch: Option<PathBuf>,
    /// 本轮轮询处理了一次「发现可用新版本」的检查结果。
    pub found_update: bool,
}

/// 更新运行时：UI 状态 + 后台事件接收端 + 状态文件。
pub struct UpdateRuntime {
    pub phase: UpdatePhase,
    pub toast: Option<ToastView>,
    state_path: PathBuf,
    state: UpdateStateFile,
    worker_rx: Option<Receiver<UpdateEvent>>,
    cancel: Option<Arc<AtomicBool>>,
    cancel_pending: bool,
    last_release: Option<ReleaseInfo>,
    last_downloaded: u64,
    /// 自动检查计时锚点：最近一次检查尝试/成功时间（Unix 秒）。
    last_check_anchor: Option<u64>,
    /// 进程启动后的自动检查尚未处理；首个空闲轮询消费它。
    startup_check_pending: bool,
    download_temp: PathBuf,
    exe_path: PathBuf,
}

impl UpdateRuntime {
    pub fn load() -> Self {
        Self::load_at(app_dir(), &program_dir())
    }

    pub fn load_at(state_dir: &Path, program_dir: &Path) -> Self {
        let state_path = UpdateStateFile::path_in(state_dir);
        let mut state = UpdateStateFile::load(&state_path);
        let had_pending = state.pending_success.is_some();
        let success = state.consume_pending_success(CURRENT_VERSION);
        if had_pending && state.save(&state_path).is_err() {
            eprintln!("[update] 无法清除已消费的 pending_success");
        }
        let phase = match success {
            Some(pending) => UpdatePhase::Success {
                from: pending.from_version,
                to: pending.to_version,
                notes: pending.notes,
            },
            None => UpdatePhase::Idle,
        };
        let last_check_anchor = state.last_check.as_ref().map(|last| last.checked_at);
        Self {
            phase,
            toast: None,
            state_path,
            state,
            worker_rx: None,
            cancel: None,
            cancel_pending: false,
            last_release: None,
            last_downloaded: 0,
            last_check_anchor,
            startup_check_pending: true,
            download_temp: update_temp_path(program_dir),
            exe_path: program_dir.join("VXE.exe"),
        }
    }

    pub fn visible_toast(&self) -> Option<&str> {
        self.toast
            .as_ref()
            .filter(|toast| Instant::now() < toast.until)
            .map(|toast| toast.text.as_str())
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.toast = Some(ToastView {
            text: text.into(),
            until: Instant::now() + TOAST_DURATION,
        });
    }

    fn save_state(&mut self) {
        if let Err(error) = self.state.save(&self.state_path) {
            eprintln!("[update] 保存 update-state.json 失败：{error}");
        }
    }

    /// 点击「检查更新」：后台读取 latest.json，失败时回退 GitHub API。
    pub fn check_now(&mut self) {
        if self.phase.is_busy() || self.worker_rx.is_some() {
            return;
        }
        self.toast = None;
        self.last_release = None;
        self.last_downloaded = 0;
        self.last_check_anchor = Some(now_unix());
        self.phase = UpdatePhase::Checking;
        let (sender, receiver) = mpsc::channel();
        let current = CURRENT_VERSION.to_owned();
        let spawned = std::thread::Builder::new()
            .name("vxe-update-check".to_owned())
            .spawn(move || {
                let result = run_check(&current);
                let _ = sender.send(UpdateEvent::Checked(result));
            });
        match spawned {
            Ok(_) => {
                self.worker_rx = Some(receiver);
                self.cancel = None;
                self.cancel_pending = false;
            }
            Err(error) => {
                self.phase = UpdatePhase::CheckFailed {
                    message: check_error_message(&UpdateError::Network(format!(
                        "无法启动检查线程：{error}"
                    ))),
                };
            }
        }
    }

    /// 开始（或重试）下载并自动接续校验与应用。
    pub fn start_download(&mut self) {
        if self.phase.is_busy() || self.worker_rx.is_some() || self.cancel_pending {
            return;
        }
        let release = match &self.phase {
            UpdatePhase::Available { release } => release.clone(),
            UpdatePhase::DownloadFailed { .. }
            | UpdatePhase::VerifyFailed { .. }
            | UpdatePhase::ApplyFailed { .. } => match self.last_release.clone() {
                Some(release) => release,
                None => return,
            },
            _ => return,
        };
        if !self_update_supported(&self.exe_path) {
            self.notify("当前为开发环境或非正式位置，不提供应用内更新，请前往发布页下载");
            return;
        }
        if release.url.is_empty()
            || core_update::parse_allowed_https_url(&release.url).is_err()
            || core_update::normalize_sha256(&release.sha256).is_none()
            || release.size == 0
            || release.size > MAX_DOWNLOAD_BYTES
        {
            self.notify("更新包信息不完整，请前往发布页下载");
            return;
        }
        self.toast = None;
        self.last_release = Some(release.clone());
        self.last_downloaded = 0;
        self.phase = UpdatePhase::Downloading(DownloadView {
            release: release.clone(),
            downloaded: 0,
            total: release.size,
            speed_bps: 0.0,
        });
        let temp = self.download_temp.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancel);
        let (sender, receiver) = mpsc::channel();
        let worker_release = release.clone();
        let current = CURRENT_VERSION.to_owned();
        let spawned = std::thread::Builder::new()
            .name("vxe-update-download".to_owned())
            .spawn(move || {
                let _ = fs::remove_file(&temp);
                let agent = user_agent(&current);
                let headers = [("Accept", "application/octet-stream")];
                let request = DownloadRequest::new(
                    &agent,
                    &headers,
                    worker_release.size,
                    MAX_DOWNLOAD_BYTES,
                );
                let progress_sender = sender.clone();
                let mut progress = move |downloaded: u64, total: u64, speed_bps: f64| {
                    let _ = progress_sender.send(UpdateEvent::DownloadProgress {
                        downloaded,
                        total,
                        speed_bps,
                    });
                };
                let result = update_http::download_to_file(
                    &worker_release.url,
                    &temp,
                    &request,
                    &cancel_worker,
                    &mut progress,
                );
                match result {
                    Ok(_) => {
                        let _ = sender.send(UpdateEvent::DownloadVerifying);
                        let size = fs::metadata(&temp).map(|meta| meta.len()).unwrap_or(0);
                        match core_update::sha256_file_hex(&temp) {
                            Ok(actual) => {
                                let size_ok = size == worker_release.size;
                                if size_ok && actual == worker_release.sha256 {
                                    let _ = sender.send(UpdateEvent::DownloadDone(Ok(())));
                                } else {
                                    let _ = fs::remove_file(&temp);
                                    let _ = sender.send(UpdateEvent::DownloadDone(Err(
                                        DownloadFailure::Verify {
                                            expected: worker_release.sha256.clone(),
                                            actual,
                                            size_ok,
                                        },
                                    )));
                                }
                            }
                            Err(error) => {
                                let _ = fs::remove_file(&temp);
                                let _ = sender.send(UpdateEvent::DownloadDone(Err(
                                    DownloadFailure::Io(format!("读取更新包失败：{error}")),
                                )));
                            }
                        }
                    }
                    Err(error) => {
                        let _ = fs::remove_file(&temp);
                        let failure = match error {
                            UpdateError::Cancelled => DownloadFailure::Cancelled,
                            UpdateError::Io(message) => DownloadFailure::Io(message),
                            UpdateError::TooLarge(size) => DownloadFailure::TooLarge(size),
                            other => DownloadFailure::Network(other.to_string()),
                        };
                        let _ = sender.send(UpdateEvent::DownloadDone(Err(failure)));
                    }
                }
            });
        match spawned {
            Ok(_) => {
                self.worker_rx = Some(receiver);
                self.cancel = Some(cancel);
                self.cancel_pending = false;
            }
            Err(error) => {
                self.phase = UpdatePhase::DownloadFailed {
                    downloaded: 0,
                    total: release.size,
                    message: format!(
                        "无法启动下载线程：{error}，下载已停止。当前版本 {CURRENT_VERSION} 保持不变。"
                    ),
                };
            }
        }
    }

    /// 取消正在进行的下载：立即回到「发现新版本」并提示。
    pub fn cancel_download(&mut self) {
        if !matches!(self.phase, UpdatePhase::Downloading(_)) {
            return;
        }
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        self.cancel_pending = true;
        if let Some(release) = self.last_release.clone() {
            self.phase = UpdatePhase::Available { release };
        } else {
            self.phase = UpdatePhase::Idle;
        }
        self.notify("已取消下载，版本保持不变");
    }

    /// 「跳过此版本」：记录 skipped_version，隐藏面板并提示。
    pub fn skip_version(&mut self) {
        let UpdatePhase::Available { release } = self.phase.clone() else {
            return;
        };
        self.state.skip_version(&release.version);
        self.save_state();
        self.phase = UpdatePhase::Idle;
        self.notify(format!("已跳过 {}", release.version));
    }

    /// 成功面板点「完成」。
    pub fn dismiss_success(&mut self) {
        if matches!(self.phase, UpdatePhase::Success { .. }) {
            self.phase = UpdatePhase::Idle;
            self.toast = None;
            self.last_release = None;
        }
    }

    /// 替换失败后点「重试」：优先直接重试替换，临时包不在则重新下载。
    pub fn retry_apply(&mut self) {
        if !matches!(self.phase, UpdatePhase::ApplyFailed { .. }) {
            return;
        }
        if self.phase.is_busy() || self.worker_rx.is_some() {
            return;
        }
        if !self_update_supported(&self.exe_path) {
            self.notify("当前为开发环境或非正式位置，不提供应用内更新，请前往发布页下载");
            return;
        }
        let Some(release) = self.last_release.clone() else {
            return;
        };
        if !self.download_temp.is_file() {
            self.start_download();
            return;
        }
        self.spawn_apply(release);
    }

    fn spawn_apply(&mut self, release: ReleaseInfo) {
        if self.worker_rx.is_some() {
            return;
        }
        if !self_update_supported(&self.exe_path) {
            self.notify("当前为开发环境或非正式位置，不提供应用内更新，请前往发布页下载");
            return;
        }
        self.last_release = Some(release.clone());
        self.state.pending_success = Some(PendingSuccess {
            from_version: CURRENT_VERSION.to_owned(),
            to_version: release.version.clone(),
            notes: release.notes.clone(),
        });
        if let Err(error) = self.state.save(&self.state_path) {
            self.state.pending_success = None;
            self.phase = UpdatePhase::ApplyFailed {
                message: format!(
                    "无法写入更新状态：{error}，当前版本 {CURRENT_VERSION} 保持不变。"
                ),
                rolled_back: false,
            };
            return;
        }
        self.phase = UpdatePhase::Applying {
            release: release.clone(),
        };
        let temp = self.download_temp.clone();
        let exe = self.exe_path.clone();
        let expected = release.sha256.clone();
        let expected_size = release.size;
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vxe-update-apply".to_owned())
            .spawn(move || {
                match core_update::sha256_file_hex(&temp) {
                    Ok(actual) => {
                        let size = fs::metadata(&temp).map(|meta| meta.len()).unwrap_or(0);
                        if actual != expected || size != expected_size {
                            let _ = fs::remove_file(&temp);
                            let _ = sender.send(UpdateEvent::ApplyDone(Err(
                                ApplyFailure::Verify { expected, actual },
                            )));
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = sender.send(UpdateEvent::ApplyDone(Err(ApplyFailure::Io {
                            message: format!("读取更新包失败：{error}"),
                            rolled_back: false,
                        })));
                        return;
                    }
                }
                match swap_in_place(&exe, &temp) {
                    Ok(()) => {
                        let _ = sender.send(UpdateEvent::ApplyDone(Ok(exe)));
                    }
                    Err(failure) => {
                        let _ = sender.send(UpdateEvent::ApplyDone(Err(ApplyFailure::Io {
                            message: failure.message,
                            rolled_back: failure.rolled_back,
                        })));
                    }
                }
            });
        match spawned {
            Ok(_) => {
                self.worker_rx = Some(receiver);
                self.cancel = None;
                self.cancel_pending = false;
            }
            Err(error) => {
                self.clear_pending_success();
                self.phase = UpdatePhase::ApplyFailed {
                    message: format!(
                        "无法启动替换线程：{error}，当前版本 {CURRENT_VERSION} 保持不变。"
                    ),
                    rolled_back: false,
                };
            }
        }
    }

    fn clear_pending_success(&mut self) {
        if self.state.pending_success.take().is_some() {
            self.save_state();
        }
    }

    /// 新进程启动失败时由主循环调用：把已替换的文件回滚到旧版本并展示 apply-failed。
    pub fn launch_failed(&mut self, exe_path: &Path, reason: &str) {
        let rolled_back = rollback_after_launch_failure(exe_path, &self.download_temp);
        self.clear_pending_success();
        self.phase = UpdatePhase::ApplyFailed {
            message: if rolled_back {
                format!("无法启动新版本（{reason}），已自动回滚到 {CURRENT_VERSION}。")
            } else {
                format!("无法启动新版本（{reason}），当前版本 {CURRENT_VERSION} 保持不变。")
            },
            rolled_back,
        };
    }

    /// 主机每 50 ms 调用的非阻塞轮询；`frequency` 为当前配置的更新频率。
    pub fn poll(&mut self, now: Instant, frequency: &str) -> UpdatePoll {
        let mut poll = UpdatePoll::default();
        if let Some(toast) = &self.toast
            && now >= toast.until
        {
            self.toast = None;
            poll.changed = true;
        }
        loop {
            let event = match self.worker_rx.as_ref() {
                None => break,
                Some(receiver) => match receiver.try_recv() {
                    Ok(event) => event,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.worker_rx = None;
                        self.cancel = None;
                        self.cancel_pending = false;
                        self.handle_worker_disconnect();
                        poll.changed = true;
                        break;
                    }
                },
            };
            if self.handle_event(event, &mut poll) {
                poll.changed = true;
            }
        }
        if !self.phase.is_busy() && self.worker_rx.is_none() && !self.cancel_pending {
            let startup_pending = std::mem::take(&mut self.startup_check_pending);
            if auto_check_should_start(
                frequency,
                startup_pending,
                self.last_check_anchor,
                now_unix(),
            ) {
                self.check_now();
                poll.changed = true;
            }
        }
        poll
    }

    fn handle_event(&mut self, event: UpdateEvent, poll: &mut UpdatePoll) -> bool {
        match event {
            UpdateEvent::Checked(result) => {
                self.worker_rx = None;
                self.cancel = None;
                if !matches!(self.phase, UpdatePhase::Checking) {
                    return false;
                }
                match result {
                    Ok(CheckOutcome {
                        available,
                        current,
                        latest,
                    }) => {
                        let checked_at = now_unix();
                        match available {
                            Some(release) => {
                                poll.found_update = true;
                                self.state.record_check(
                                    &current,
                                    &release.version,
                                    true,
                                    checked_at,
                                );
                                self.last_check_anchor = Some(checked_at);
                                self.save_state();
                                self.last_release = Some(release.clone());
                                self.phase = UpdatePhase::Available { release };
                            }
                            None => {
                                self.state.record_check(&current, &latest, false, checked_at);
                                self.last_check_anchor = Some(checked_at);
                                self.save_state();
                                self.phase = UpdatePhase::UpToDate { current, latest };
                            }
                        }
                    }
                    Err(error) => {
                        self.phase = UpdatePhase::CheckFailed {
                            message: check_error_message(&error),
                        };
                    }
                }
                true
            }
            UpdateEvent::DownloadProgress {
                downloaded,
                total,
                speed_bps,
            } => {
                if self.cancel_pending {
                    return false;
                }
                self.last_downloaded = downloaded;
                if let UpdatePhase::Downloading(view) = &mut self.phase {
                    let previous = view.downloaded;
                    view.downloaded = downloaded;
                    if total > 0 {
                        view.total = total;
                    }
                    view.speed_bps = speed_bps;
                    previous != downloaded
                } else {
                    false
                }
            }
            UpdateEvent::DownloadVerifying => {
                if self.cancel_pending {
                    return false;
                }
                if let Some(release) = self.last_release.clone()
                    && matches!(self.phase, UpdatePhase::Downloading(_))
                {
                    self.phase = UpdatePhase::Verifying { release };
                    return true;
                }
                false
            }
            UpdateEvent::DownloadDone(result) => {
                self.worker_rx = None;
                self.cancel = None;
                let cancel_pending = std::mem::take(&mut self.cancel_pending);
                if cancel_pending {
                    let _ = fs::remove_file(&self.download_temp);
                    return false;
                }
                match result {
                    Ok(()) => {
                        if let Some(release) = self.last_release.clone() {
                            self.spawn_apply(release);
                            return true;
                        }
                        false
                    }
                    Err(DownloadFailure::Cancelled) => {
                        let _ = fs::remove_file(&self.download_temp);
                        if let Some(release) = self.last_release.clone() {
                            self.phase = UpdatePhase::Available { release };
                        } else {
                            self.phase = UpdatePhase::Idle;
                        }
                        true
                    }
                    Err(DownloadFailure::Verify {
                        expected,
                        actual,
                        size_ok,
                    }) => {
                        let current = CURRENT_VERSION;
                        let message = if !size_ok && actual == expected {
                            format!(
                                "更新包大小与发布清单不一致，更新已取消；当前版本 {current} 不受影响。"
                            )
                        } else {
                            format!(
                                "SHA-256 与发布清单不一致，更新已取消；当前版本 {current} 不受影响。"
                            )
                        };
                        self.phase = UpdatePhase::VerifyFailed {
                            expected,
                            actual,
                            message,
                        };
                        true
                    }
                    Err(failure) => {
                        let total = self
                            .last_release
                            .as_ref()
                            .map(|release| release.size)
                            .unwrap_or(0);
                        let message = download_failure_message(failure);
                        self.phase = UpdatePhase::DownloadFailed {
                            downloaded: self.last_downloaded,
                            total,
                            message,
                        };
                        true
                    }
                }
            }
            UpdateEvent::ApplyDone(result) => {
                self.worker_rx = None;
                self.cancel = None;
                match result {
                    Ok(exe_path) => {
                        let release = self.last_release.clone().unwrap_or_else(|| ReleaseInfo {
                            version: "v?".to_owned(),
                            url: String::new(),
                            size: 0,
                            sha256: String::new(),
                            notes: NoteDocument::default(),
                            published_at: None,
                        });
                        self.phase = UpdatePhase::Restarting { release };
                        poll.launch = Some(exe_path);
                        true
                    }
                    Err(ApplyFailure::Verify { expected, actual }) => {
                        self.clear_pending_success();
                        self.phase = UpdatePhase::VerifyFailed {
                            expected,
                            actual,
                            message: format!(
                                "SHA-256 与发布清单不一致，更新已取消；当前版本 {} 不受影响。",
                                CURRENT_VERSION
                            ),
                        };
                        true
                    }
                    Err(ApplyFailure::Io {
                        message,
                        rolled_back,
                    }) => {
                        self.clear_pending_success();
                        let current = CURRENT_VERSION;
                        let text = if rolled_back {
                            format!("无法替换 VXE.exe（{message}），已自动回滚到 {current}。")
                        } else {
                            format!("无法替换 VXE.exe（{message}），当前版本 {current} 保持不变。")
                        };
                        self.phase = UpdatePhase::ApplyFailed {
                            message: text,
                            rolled_back,
                        };
                        true
                    }
                }
            }
        }
    }

    fn handle_worker_disconnect(&mut self) {
        match &self.phase {
            UpdatePhase::Checking => {
                self.phase = UpdatePhase::CheckFailed {
                    message: check_error_message(&UpdateError::Network(
                        "检查线程异常中断".to_owned(),
                    )),
                };
            }
            UpdatePhase::Downloading(_) | UpdatePhase::Verifying { .. } => {
                let total = self
                    .last_release
                    .as_ref()
                    .map(|release| release.size)
                    .unwrap_or(0);
                self.phase = UpdatePhase::DownloadFailed {
                    downloaded: self.last_downloaded,
                    total,
                    message: format!(
                        "网络连接中断，下载已停止。当前版本 {CURRENT_VERSION} 保持不变。"
                    ),
                };
            }
            UpdatePhase::Applying { .. } => {
                self.clear_pending_success();
                self.phase = UpdatePhase::ApplyFailed {
                    message: format!(
                        "更新线程异常中断，当前版本 {CURRENT_VERSION} 保持不变。"
                    ),
                    rolled_back: false,
                };
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 检查更新（静态清单优先，API 回退）
// ---------------------------------------------------------------------------

pub fn user_agent(version: &str) -> String {
    format!(
        "VXE/{}",
        version.trim().trim_start_matches(['v', 'V'])
    )
}

fn fetch_latest_manifest(version: &str) -> Result<ReleaseInfo, UpdateError> {
    let agent = user_agent(version);
    let headers = [("Accept", "application/json"), ("Cache-Control", "no-cache")];
    let request = HttpRequest::new(&agent, &headers, MANIFEST_MAX_BYTES);
    let response = update_http::get_bytes(LATEST_MANIFEST_URL, &request)?;
    if response.status != 200 {
        return Err(UpdateError::HttpStatus(response.status));
    }
    let text = String::from_utf8_lossy(&response.body);
    core_update::parse_latest_manifest(&text)
}

fn fetch_api_parsed(version: &str) -> Result<core_update::ApiRelease, UpdateError> {
    let agent = user_agent(version);
    let headers = [
        ("Accept", "application/vnd.github+json"),
        ("X-GitHub-Api-Version", "2022-11-28"),
    ];
    let request = HttpRequest::new(&agent, &headers, API_MAX_BYTES);
    let response = update_http::get_bytes(RELEASES_API_URL, &request)?;
    if response.status != 200 {
        return Err(UpdateError::HttpStatus(response.status));
    }
    core_update::parse_release_api(&String::from_utf8_lossy(&response.body))
}

fn resolve_api_release(
    api: core_update::ApiRelease,
    version: &str,
) -> Result<ReleaseInfo, UpdateError> {
    let agent = user_agent(version);
    let sums_text = if api.digest_sha256.is_none() {
        match api.sums_url.clone() {
            Some(url) => {
                let sums_headers = [("Accept", "text/plain")];
                let sums_request = HttpRequest::new(&agent, &sums_headers, SUMS_MAX_BYTES);
                match update_http::get_bytes(&url, &sums_request) {
                    Ok(sums) if sums.status == 200 => {
                        Some(String::from_utf8_lossy(&sums.body).into_owned())
                    }
                    _ => None,
                }
            }
            None => None,
        }
    } else {
        None
    };
    core_update::resolve_api_release(api, sums_text.as_deref())
}

fn release_outcome(release: ReleaseInfo, current: &str) -> CheckOutcome {
    if core_update::is_newer_version(&release.version, current) {
        CheckOutcome {
            available: Some(release),
            current: current.to_owned(),
            latest: String::new(),
        }
    } else {
        let latest = release.version;
        CheckOutcome {
            available: None,
            current: current.to_owned(),
            latest,
        }
    }
}

fn run_check(current: &str) -> Result<CheckOutcome, UpdateError> {
    let manifest_error = match fetch_latest_manifest(current) {
        Ok(release) => return Ok(release_outcome(release, current)),
        Err(error) => error,
    };
    let api = match fetch_api_parsed(current) {
        Ok(api) => api,
        Err(api_error) => {
            if manifest_error == UpdateError::MissingSha256
                || api_error == UpdateError::MissingSha256
            {
                return Err(UpdateError::MissingSha256);
            }
            return Err(api_error);
        }
    };
    // 已经是最新版本时不需要下载安装包，也不要求发布方补齐 SHA-256。
    if !core_update::is_newer_version(&api.version, current) {
        return Ok(CheckOutcome {
            available: None,
            current: current.to_owned(),
            latest: api.version,
        });
    }
    match resolve_api_release(api, current) {
        Ok(release) => Ok(release_outcome(release, current)),
        Err(api_error) => {
            if manifest_error == UpdateError::MissingSha256
                || api_error == UpdateError::MissingSha256
            {
                return Err(UpdateError::MissingSha256);
            }
            Err(api_error)
        }
    }
}

fn check_error_message(error: &UpdateError) -> String {
    let current = CURRENT_VERSION;
    match error {
        UpdateError::MissingSha256 => format!(
            "发布清单缺少可验证的 SHA-256，已停止下载安装；请前往发布页手动下载。当前版本 {current} 不受影响。"
        ),
        UpdateError::TooLarge(_) => format!(
            "更新包超过大小上限，已停止检查。当前版本 {current} 不受影响。"
        ),
        UpdateError::InvalidUrl(_) | UpdateError::InvalidManifest(_) | UpdateError::Parse(_) => {
            format!(
                "发布清单信息无效，请前往发布页手动下载。当前版本 {current} 不受影响。"
            )
        }
        _ => format!(
            "无法连接 GitHub，请检查网络或代理后重试。当前版本 {current} 不受影响。"
        ),
    }
}

fn download_failure_message(failure: DownloadFailure) -> String {
    let current = CURRENT_VERSION;
    match failure {
        DownloadFailure::Network(detail) => {
            if !detail.trim().is_empty() {
                eprintln!("[update] 下载失败：{detail}");
            }
            format!("网络连接中断，下载已停止。当前版本 {current} 保持不变。")
        }
        DownloadFailure::Cancelled => {
            format!("网络连接中断，下载已停止。当前版本 {current} 保持不变。")
        }
        DownloadFailure::TooLarge(size) => {
            eprintln!("[update] 更新包过大：{size} 字节");
            format!("更新包超过大小上限，下载已停止。当前版本 {current} 保持不变。")
        }
        DownloadFailure::Io(message) => {
            format!("{message}，下载已停止。当前版本 {current} 保持不变。")
        }
        DownloadFailure::Verify { .. } => {
            format!("更新包校验失败，当前版本 {current} 保持不变。")
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 格式化（UI 共享）
// ---------------------------------------------------------------------------

pub fn format_size_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

pub fn format_speed(bytes_per_sec: f64) -> String {
    if !bytes_per_sec.is_finite() || bytes_per_sec <= 0.0 {
        return "0 KB/s".to_owned();
    }
    if bytes_per_sec >= 1_000_000.0 {
        format!("{:.1} MB/s", bytes_per_sec / 1_000_000.0)
    } else if bytes_per_sec >= 1_000.0 {
        format!("{:.0} KB/s", bytes_per_sec / 1_000.0)
    } else {
        format!("{:.0} B/s", bytes_per_sec)
    }
}

pub fn short_hash(hash: &str) -> String {
    let hash = hash.trim();
    if hash.len() > 10 {
        format!("{}…{}", &hash[..6], &hash[hash.len() - 4..])
    } else {
        hash.to_owned()
    }
}

// ---------------------------------------------------------------------------
// 单文件便携版替换 / 回滚与遗留清理
// ---------------------------------------------------------------------------

pub fn update_temp_path(dir: &Path) -> PathBuf {
    dir.join(UPDATE_TEMP_NAME)
}

pub fn backup_path(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_os_string();
    name.push(".old");
    PathBuf::from(name)
}

/// `target/debug`、`target/release`、`target/verify` 等构建树内路径不算正式安装位置。
fn in_build_tree(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(component, std::path::Component::Normal(part) if part.to_string_lossy().eq_ignore_ascii_case("target"))
    })
}

/// 仅正式发行目录中的单文件 `VXE.exe` 才启用应用内下载替换。
pub fn self_update_supported(exe: &Path) -> bool {
    if cfg!(debug_assertions) {
        return false;
    }
    let Some(name) = exe.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name.eq_ignore_ascii_case("VXE.exe") && !in_build_tree(exe)
}

fn io_reason(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "文件被占用或权限不足".to_owned(),
        io::ErrorKind::NotFound => "文件不存在".to_owned(),
        io::ErrorKind::AlreadyExists => "目标文件已存在".to_owned(),
        _ => format!("文件写入失败（错误 {}）", error.raw_os_error().unwrap_or(0)),
    }
}

#[derive(Debug)]
pub struct SwapFailure {
    pub message: String,
    pub rolled_back: bool,
}

/// 旧 `VXE.exe` → `VXE.exe.old`，已校验的 `VXE.update.exe` → `VXE.exe`；失败自动回滚。
pub fn swap_in_place(exe: &Path, temp: &Path) -> Result<(), SwapFailure> {
    if !temp.is_file() {
        return Err(SwapFailure {
            message: "更新包文件不存在".to_owned(),
            rolled_back: false,
        });
    }
    let backup = backup_path(exe);
    if backup.exists()
        && let Err(error) = fs::remove_file(&backup)
    {
        return Err(SwapFailure {
            message: io_reason(&error),
            rolled_back: false,
        });
    }
    if let Err(error) = fs::rename(exe, &backup) {
        return Err(SwapFailure {
            message: io_reason(&error),
            rolled_back: false,
        });
    }
    if let Err(error) = fs::rename(temp, exe) {
        let rolled_back = fs::rename(&backup, exe).is_ok();
        return Err(SwapFailure {
            message: io_reason(&error),
            rolled_back,
        });
    }
    Ok(())
}

/// 新进程启动失败后回滚：新 `VXE.exe` 退回 `VXE.update.exe`，`VXE.exe.old` 恢复为 `VXE.exe`。
pub fn rollback_after_launch_failure(exe: &Path, temp: &Path) -> bool {
    let backup = backup_path(exe);
    if !backup.is_file() {
        return false;
    }
    if exe.is_file() && fs::rename(exe, temp).is_err() && fs::remove_file(exe).is_err() {
        return false;
    }
    fs::rename(&backup, exe).is_ok()
}

/// 启动时清理上次更新遗留的临时包与备份（备份可能因旧进程仍在退出而稍后才可删）。
pub fn cleanup_leftovers_async(dir: &Path) {
    let dir = dir.to_path_buf();
    let _ = std::thread::Builder::new()
        .name("vxe-update-cleanup".to_owned())
        .spawn(move || {
            let temp = update_temp_path(&dir);
            match fs::remove_file(&temp) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => eprintln!("[update] 清理 VXE.update.exe 失败：{error}"),
            }
            let backup = backup_path(&dir.join("VXE.exe"));
            for attempt in 0..12 {
                match fs::remove_file(&backup) {
                    Ok(()) => break,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Err(error) if attempt == 11 => {
                        eprintln!("[update] 清理 VXE.exe.old 失败：{error}");
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(300)),
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-app-update-{name}-{stamp}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn formatting_helpers_match_demo_units() {
        assert_eq!(format_size_mb(20_610_048), "20.6 MB");
        assert_eq!(format_speed(1_800_000.0), "1.8 MB/s");
        assert_eq!(format_speed(512_000.0), "512 KB/s");
        assert_eq!(format_speed(f64::NAN), "0 KB/s");
        assert_eq!(
            short_hash("c3f1a8c3f1a8c3f1a8c3f1a8c3f1a8c3f1a8c3f1a8c3f1a8c3f1a8c3f1a89a2e"),
            "c3f1a8…9a2e"
        );
        assert_eq!(user_agent("v3.7.4"), "VXE/3.7.4");
    }

    #[test]
    fn build_tree_locations_are_not_self_update_targets() {
        assert!(in_build_tree(Path::new(
            r"D:\work\VXE\GitHub-VXE\target\debug\VXE.exe"
        )));
        assert!(in_build_tree(Path::new(
            r"D:\work\VXE\GitHub-VXE\target\release\VXE.exe"
        )));
        assert!(!in_build_tree(Path::new(
            r"D:\work\VXE\GitHub-VXE\release\VXE.exe"
        )));
        // 测试二进制为 debug 构建，正式替换开关必须关闭。
        assert!(!self_update_supported(Path::new(
            r"D:\work\VXE\GitHub-VXE\release\VXE.exe"
        )));
    }

    #[test]
    fn swap_and_rollback_keep_old_exe_recoverable() {
        let dir = temp_dir("swap");
        let exe = dir.join("VXE.exe");
        let temp = update_temp_path(&dir);
        fs::write(&exe, b"old-exe").unwrap();
        fs::write(&temp, b"new-exe").unwrap();

        swap_in_place(&exe, &temp).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"new-exe");
        assert_eq!(fs::read(backup_path(&exe)).unwrap(), b"old-exe");
        assert!(!temp.exists());

        // 模拟新进程启动失败的回滚：新 exe 退回 update，旧 exe 恢复。
        assert!(rollback_after_launch_failure(&exe, &temp));
        assert_eq!(fs::read(&exe).unwrap(), b"old-exe");
        assert_eq!(fs::read(&temp).unwrap(), b"new-exe");
        assert!(!backup_path(&exe).exists());

        // 临时包不存在时拒绝替换且不改动旧版本。
        fs::remove_file(&temp).unwrap();
        let failure = swap_in_place(&exe, &temp).err().unwrap();
        assert!(!failure.rolled_back);
        assert_eq!(fs::read(&exe).unwrap(), b"old-exe");

        // 遗留备份会先被清理，再完成替换。
        fs::write(&temp, b"newer-exe").unwrap();
        fs::write(backup_path(&exe), b"stale-backup").unwrap();
        swap_in_place(&exe, &temp).unwrap();
        assert_eq!(fs::read(&exe).unwrap(), b"newer-exe");
        assert_eq!(fs::read(backup_path(&exe)).unwrap(), b"old-exe");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runtime_loads_pending_success_only_for_matching_version() {
        let dir = temp_dir("pending");
        let state_path = UpdateStateFile::path_in(&dir);
        let mut state = UpdateStateFile::default();
        let expected_notes = core_update::parse_notes_text("## 修复设备\n\n- 新增 A");
        state.pending_success = Some(PendingSuccess {
            from_version: "v3.7.4".to_owned(),
            to_version: CURRENT_VERSION.to_owned(),
            notes: expected_notes.clone(),
        });
        state.skip_version("v3.7.9");
        state.save(&state_path).unwrap();

        let runtime = UpdateRuntime::load_at(&dir, &dir);
        match runtime.phase {
            UpdatePhase::Success { from, to, notes } => {
                assert_eq!(from, "v3.7.4");
                assert_eq!(to, CURRENT_VERSION);
                assert_eq!(notes, expected_notes);
            }
            other => panic!("expected success phase, got {other:?}"),
        }
        let persisted = UpdateStateFile::load(&state_path);
        assert!(persisted.pending_success.is_none());
        assert_eq!(persisted.skipped_version.as_deref(), Some("v3.7.9"));

        let mut stale = UpdateStateFile::default();
        stale.pending_success = Some(PendingSuccess {
            from_version: "v3.7.4".to_owned(),
            to_version: "v9.9.9".to_owned(),
            notes: NoteDocument::default(),
        });
        stale.save(&state_path).unwrap();
        let runtime = UpdateRuntime::load_at(&dir, &dir);
        assert_eq!(runtime.phase, UpdatePhase::Idle);
        assert!(
            UpdateStateFile::load(&state_path)
                .pending_success
                .is_none()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn runtime_loads_legacy_flat_success_notes() {
        let dir = temp_dir("legacy-notes");
        let state_path = UpdateStateFile::path_in(&dir);
        let legacy = serde_json::json!({
            "schema": 1,
            "pending_success": {
                "from_version": "v3.7.4",
                "to_version": CURRENT_VERSION,
                "notes": ["新增 A", "修复 B"]
            }
        });
        fs::write(&state_path, legacy.to_string()).unwrap();
        let runtime = UpdateRuntime::load_at(&dir, &dir);
        match runtime.phase {
            UpdatePhase::Success { from, to, notes } => {
                assert_eq!(from, "v3.7.4");
                assert_eq!(to, CURRENT_VERSION);
                assert_eq!(
                    notes,
                    NoteDocument::from_legacy_notes(&[
                        "新增 A".to_owned(),
                        "修复 B".to_owned()
                    ])
                );
            }
            other => panic!("expected success phase, got {other:?}"),
        }
        assert!(UpdateStateFile::load(&state_path).pending_success.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn skip_version_and_toast_expire() {
        let dir = temp_dir("skip");
        let release = ReleaseInfo {
            version: "v3.7.5".to_owned(),
            url: "https://github.com/xuexinxs/VXE/releases/download/v3.7.5/VXE.exe".to_owned(),
            size: 1024,
            sha256:
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
                    .to_owned(),
            notes: NoteDocument::default(),
            published_at: None,
        };
        let mut runtime = UpdateRuntime::load_at(&dir, &dir);
        runtime.phase = UpdatePhase::Available {
            release: release.clone(),
        };
        runtime.skip_version();
        assert_eq!(runtime.phase, UpdatePhase::Idle);
        assert_eq!(runtime.visible_toast(), Some("已跳过 v3.7.5"));
        let persisted = UpdateStateFile::load(&UpdateStateFile::path_in(&dir));
        assert!(persisted.is_skipped("v3.7.5"));

        let poll = runtime.poll(Instant::now() + Duration::from_secs(5), "never");
        assert!(poll.changed);
        assert!(runtime.toast.is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn update_frequency_intervals_and_auto_check_due_boundaries() {
        assert_eq!(update_frequency_interval_secs("6h"), Some(6 * 3600));
        assert_eq!(update_frequency_interval_secs("12h"), Some(12 * 3600));
        assert_eq!(update_frequency_interval_secs("daily"), Some(24 * 3600));
        assert_eq!(update_frequency_interval_secs("never"), None);
        assert_eq!(update_frequency_interval_secs("bogus"), Some(24 * 3600));

        for frequency in ["6h", "12h", "daily", "bogus"] {
            assert!(auto_check_due(frequency, None, 0), "{frequency} never checked");
        }
        assert!(!auto_check_due("never", None, 0));
        assert!(!auto_check_due("never", Some(0), u64::MAX));

        let last = 1_000_000;
        let cases = [
            ("6h", 6 * 3600),
            ("12h", 12 * 3600),
            ("daily", 24 * 3600),
        ];
        for (frequency, interval) in cases {
            assert!(!auto_check_due(frequency, Some(last), last + interval - 1));
            assert!(auto_check_due(frequency, Some(last), last + interval));
            assert!(auto_check_due(frequency, Some(last), last + interval + 10));
        }

        // 时钟回拨 / 未来时间戳：在锚点之后一个周期前不触发。
        assert!(!auto_check_due("6h", Some(last), last - 100));
        assert!(auto_check_due("6h", Some(last), last + 6 * 3600));

        // 自动检查失败：锚点落在此次尝试时刻，顺延到下一个周期。
        let failed_at = 2_000_000;
        assert!(!auto_check_due("6h", Some(failed_at), failed_at + 6 * 3600 - 1));
        assert!(auto_check_due("6h", Some(failed_at), failed_at + 6 * 3600));
    }

    #[test]
    fn runtime_auto_check_anchor_uses_persisted_last_check() {
        let dir = temp_dir("anchor");
        let state_path = UpdateStateFile::path_in(&dir);
        let mut state = UpdateStateFile::default();
        state.record_check("v3.7.4", "v3.7.4", false, 500);
        state.save(&state_path).unwrap();

        let runtime = UpdateRuntime::load_at(&dir, &dir);
        assert_eq!(runtime.last_check_anchor, Some(500));
        assert!(!auto_check_due("never", runtime.last_check_anchor, 600));
        assert!(!auto_check_due("daily", runtime.last_check_anchor, 500 + 24 * 3600 - 1));
        assert!(auto_check_due("daily", runtime.last_check_anchor, 500 + 24 * 3600));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn startup_check_runs_once_per_launch_unless_never() {
        let recent = 1_000_000;
        // 启动后的首次检查忽略上次检查时间：只要不是「从不」就到期。
        for frequency in ["6h", "12h", "daily", "bogus"] {
            assert!(auto_check_should_start(
                frequency,
                true,
                Some(recent),
                recent + 1
            ));
        }
        assert!(!auto_check_should_start("never", true, None, recent));

        // 启动检查被消费后，运行中重新按间隔判断。
        let cases = [
            ("6h", 6 * 3600),
            ("12h", 12 * 3600),
            ("daily", 24 * 3600),
        ];
        for (frequency, interval) in cases {
            assert!(!auto_check_should_start(
                frequency,
                false,
                Some(recent),
                recent + 1
            ));
            assert!(!auto_check_should_start(
                frequency,
                false,
                Some(recent),
                recent + interval - 1
            ));
            assert!(auto_check_should_start(
                frequency,
                false,
                Some(recent),
                recent + interval
            ));
        }
        assert!(!auto_check_should_start("never", false, None, u64::MAX));
    }

    #[test]
    fn check_result_reports_found_update_once() {
        let dir = temp_dir("found");
        let release = ReleaseInfo {
            version: "v9.9.9".to_owned(),
            url: "https://github.com/xuexinxs/VXE/releases/download/v9.9.9/VXE.exe".to_owned(),
            size: 2048,
            sha256:
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
                    .to_owned(),
            notes: NoteDocument::default(),
            published_at: None,
        };
        let mut runtime = UpdateRuntime::load_at(&dir, &dir);
        assert!(runtime.startup_check_pending);
        runtime.phase = UpdatePhase::Checking;
        let (sender, receiver) = mpsc::channel();
        runtime.worker_rx = Some(receiver);
        sender
            .send(UpdateEvent::Checked(Ok(CheckOutcome {
                available: Some(release.clone()),
                current: CURRENT_VERSION.to_owned(),
                latest: release.version.clone(),
            })))
            .unwrap();
        drop(sender);

        let poll = runtime.poll(Instant::now(), "never");
        assert!(poll.found_update);
        assert!(poll.changed);
        assert!(!runtime.startup_check_pending);
        assert!(matches!(runtime.phase, UpdatePhase::Available { .. }));
        assert_eq!(
            runtime.phase.pending_release().map(|r| r.version.as_str()),
            Some("v9.9.9")
        );

        // 后续空闲轮询不会重复上报同一次发现。
        let next = runtime.poll(Instant::now() + Duration::from_secs(1), "never");
        assert!(!next.found_update);

        // 下载等后续阶段仍保留提示所需的新版本；检查中/无更新/错误不显示。
        runtime.phase = UpdatePhase::Downloading(DownloadView {
            release: release.clone(),
            downloaded: 12,
            total: release.size,
            speed_bps: 0.0,
        });
        assert_eq!(
            runtime.phase.pending_release().map(|r| r.version.as_str()),
            Some("v9.9.9")
        );
        runtime.phase = UpdatePhase::Checking;
        assert!(runtime.phase.pending_release().is_none());
        runtime.phase = UpdatePhase::UpToDate {
            current: CURRENT_VERSION.to_owned(),
            latest: release.version.clone(),
        };
        assert!(runtime.phase.pending_release().is_none());
        runtime.phase = UpdatePhase::CheckFailed {
            message: "network".to_owned(),
        };
        assert!(runtime.phase.pending_release().is_none());

        fs::remove_dir_all(dir).unwrap();
    }
}
