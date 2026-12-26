//! 设备诊断执行器：严格只读、只测目标实例，按模式预算生成带设备名的日志。
//!
//! 普通测试约 3 秒、全量测试约 30 秒且可随时取消；日志写到 exe 同目录
//! `diag-normal-<设备名>.txt` / `diag-full-<设备名>.txt`（同设备同模式覆盖旧文件），
//! 默认脱敏、上限 1 MB。

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use vxe_core::battery::{self, BatteryState, DeviceSpec, ReadResult, models, profiles};
use vxe_win::diag::{self, DiagEvent, IoStatus, TargetProbe};
use vxe_win::{
    bleadv, bt, discover, gatt, hid, hidbatt, hidpp, rfcomm, serial, stdhid, wgi, xinput,
};

use crate::services::refresh;

pub const MAX_LOG_BYTES: usize = 1024 * 1024;
pub const FEEDBACK_URL: &str = "https://docs.qq.com/form/page/DV2pOaVBwTEhERkNY";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagMode {
    Normal,
    Full,
}

impl DiagMode {
    pub const fn limit_ms(self) -> u64 {
        match self {
            DiagMode::Normal => 3_000,
            DiagMode::Full => 30_000,
        }
    }

    pub const fn log_name(self) -> &'static str {
        match self {
            DiagMode::Normal => "diag-normal.txt",
            DiagMode::Full => "diag-full.txt",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            DiagMode::Normal => "普通测试",
            DiagMode::Full => "全量测试",
        }
    }
}

/// `diag-normal-<设备名>.txt` / `diag-full-<设备名>.txt`：设备名里的空白与
/// Windows 文件名非法字符换成 `_`，合并连续 `_`；过滤后为空则退回固定名。
fn log_file_name(mode: DiagMode, device: &str) -> String {
    let mut clean = String::new();
    for ch in device.trim().chars() {
        let mapped = if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        if mapped == '_' {
            if clean.is_empty() || clean.ends_with('_') {
                continue;
            }
            clean.push('_');
        } else {
            clean.push(mapped);
        }
    }
    let clean: String = clean
        .trim_end_matches(|ch| ch == '_' || ch == '.')
        .chars()
        .take(60)
        .collect();
    let clean = clean.trim_end_matches(|ch| ch == '_' || ch == '.');
    if clean.is_empty() {
        return mode.log_name().to_string();
    }
    let base = mode.log_name().strip_suffix(".txt").unwrap_or(mode.log_name());
    format!("{base}-{clean}.txt")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageStatus {
    Ok,
    Fail,
    Wait,
    Info,
}

#[derive(Clone, Debug)]
pub struct DiagStage {
    pub id: String,
    pub status: StageStatus,
    pub title: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct DiagResult {
    pub mode: DiagMode,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    pub limit_ms: u64,
    pub log_path: Option<PathBuf>,
    pub log_size: u64,
    pub truncated: bool,
    pub error: Option<String>,
    pub summary: String,
}

/// 卡片/弹层/测试窗口共用的脱敏目标摘要。
#[derive(Clone, Debug)]
pub struct DiagTargetView {
    pub name: String,
    pub vid: String,
    pub pid: String,
    pub link: String,
    pub profile: String,
    pub identity: String,
    /// 身份一栏的标签：主窗为「实例」，添加设备窗口为「型号」。
    pub identity_label: &'static str,
}

pub fn describe_target(spec: &DeviceSpec, label: &str) -> DiagTargetView {
    let channel = resolve_channel(spec);
    let identity = match &channel {
        Channel::Hid => {
            if spec.instance.trim().is_empty() {
                "（未记录实例）".to_string()
            } else {
                diag::mask_instance(&spec.instance)
            }
        }
        other => other.key_masked(spec),
    };
    let profile = if spec.profile.trim().is_empty() {
        channel.label().to_string()
    } else {
        spec.profile.trim().to_string()
    };
    DiagTargetView {
        name: if label.trim().is_empty() {
            spec.label.trim().to_string()
        } else {
            label.trim().to_string()
        },
        vid: spec.vid.trim().to_ascii_uppercase(),
        pid: spec.pid.trim().to_ascii_uppercase(),
        link: spec.link.trim().to_string(),
        profile,
        identity,
        identity_label: "实例",
    }
}

/// 添加设备窗口的目标摘要：身份一栏显示所选型号（未入库设备没有配置实例）。
pub fn describe_add_target(spec: &DeviceSpec, label: &str, model_label: &str) -> DiagTargetView {
    let mut target = describe_target(spec, label);
    target.identity_label = "型号";
    target.identity = if model_label.trim().is_empty() {
        "未指定".to_string()
    } else {
        model_label.trim().to_string()
    };
    target
}

#[derive(Clone, Debug)]
pub enum ProgressEvent {
    Online(bool),
    Stage(DiagStage),
    ObservedFrames(u32),
    Finished(DiagResult),
}

#[derive(Clone, Debug, Default)]
pub struct DiagMarks {
    pub entries: Vec<u64>,
}

pub struct DiagRequest {
    pub spec: DeviceSpec,
    pub label: String,
    pub mode: DiagMode,
    pub actual_model: String,
    pub log_dir: PathBuf,
    pub cancel: Arc<AtomicBool>,
    pub marks: Arc<Mutex<DiagMarks>>,
    pub tx: Sender<ProgressEvent>,
}

// ---------------------------------------------------------------------------
// Log buffer & bounded text
// ---------------------------------------------------------------------------

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

struct BoundedBody {
    text: String,
    truncated: bool,
}

impl BoundedBody {
    fn new() -> Self {
        Self {
            text: String::new(),
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &str) {
        if self.truncated {
            return;
        }
        if self.text.len() + chunk.len() <= MAX_LOG_BYTES {
            self.text.push_str(chunk);
        } else {
            let remaining = MAX_LOG_BYTES.saturating_sub(self.text.len());
            let cut = floor_char_boundary(chunk, remaining);
            self.text.push_str(&chunk[..cut]);
            self.truncated = true;
        }
    }

    fn line(&mut self, text: &str) {
        self.push(text);
        self.push("\n");
    }
}

fn compose_log(header: &[String], body: &BoundedBody, closing: &[String]) -> (String, bool) {
    let mut text = String::new();
    for line in header {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(&body.text);
    let mut truncated = body.truncated;
    if truncated {
        text.push_str("\n…[日志正文超过 1 MB，已截断]\n");
    }
    for line in closing {
        text.push_str(line);
        text.push('\n');
    }
    if text.len() > MAX_LOG_BYTES {
        truncated = true;
        let marker = "\n…[日志超过 1 MB，已截断]\n";
        let budget = MAX_LOG_BYTES.saturating_sub(marker.len());
        let cut = floor_char_boundary(&text, budget);
        text.truncate(cut);
        text.push_str(marker);
    }
    (text, truncated)
}

// ---------------------------------------------------------------------------
// Shared run state & UI sink
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
struct AttemptStats {
    open_ok: u32,
    open_fail: u32,
    last_open_error: Option<String>,
    write_ok: u32,
    write_fail: u32,
    last_write_error: Option<String>,
    read_replies: u32,
    read_frames: u32,
    read_timeouts: u32,
    parse_rejects: u32,
    last_reject: Option<String>,
}

struct Shared {
    body: BoundedBody,
    attempt_no: u32,
    attempt: AttemptStats,
    marks_seen: u32,
    observed_frames: u64,
    emit_io_stages: bool,
    tx: Sender<ProgressEvent>,
}

impl Shared {
    fn send(&self, event: ProgressEvent) {
        let _ = self.tx.send(event);
    }

    fn stage(
        &self,
        id: impl Into<String>,
        status: StageStatus,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) {
        self.send(ProgressEvent::Stage(DiagStage {
            id: id.into(),
            status,
            title: title.into(),
            detail: detail.into(),
        }));
    }

    fn stage_io(
        &self,
        id: impl Into<String>,
        status: StageStatus,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) {
        if self.emit_io_stages {
            self.stage(id, status, title, detail);
        }
    }

    fn log_at(&mut self, elapsed_ms: u64, text: &str) {
        self.body
            .push(&format!("[+{:.3}s] {text}\n", elapsed_ms as f64 / 1000.0));
    }

    fn section(&mut self, text: &str) {
        self.body.line(text);
    }

    fn begin_attempt(&mut self, attempt_no: u32) {
        self.attempt_no = attempt_no;
        self.attempt = AttemptStats::default();
    }
}

fn hex_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return "（空）".to_string();
    }
    bytes
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn display_hex(bytes: &[u8], limit: usize) -> String {
    if bytes.len() <= limit {
        return hex_bytes(bytes);
    }
    let head = bytes[..limit]
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<Vec<_>>()
        .join(" ");
    format!("{head} …（共 {} B）", bytes.len())
}

fn make_sink(shared: Rc<RefCell<Shared>>, start: Instant) -> diag::Sink {
    Rc::new(move |event: DiagEvent| {
        let mut s = shared.borrow_mut();
        let elapsed = start.elapsed().as_millis() as u64;
        let n = s.attempt_no;
        match event {
            DiagEvent::Open {
                path,
                access,
                overlapped,
                ok,
                error,
            } => {
                let access_text = format!(
                    "{access}{}",
                    if overlapped { "·重叠" } else { "·同步" }
                );
                if ok {
                    s.attempt.open_ok += 1;
                    s.log_at(elapsed, &format!("打开接口成功：{path}（{access_text}）"));
                    s.stage_io(
                        format!("attempt-{n}-open"),
                        StageStatus::Ok,
                        "接口打开成功",
                        format!("{path} · {access_text}"),
                    );
                } else {
                    s.attempt.open_fail += 1;
                    let reason = error
                        .map(|code| format!("错误码 {code}"))
                        .unwrap_or_else(|| "未知错误".to_string());
                    let detail = format!("{path}（{access_text}）→ {reason}");
                    s.attempt.last_open_error = Some(detail.clone());
                    s.log_at(elapsed, &format!("打开接口失败：{detail}"));
                    s.stage_io(
                        format!("attempt-{n}-open"),
                        StageStatus::Fail,
                        "接口打开失败",
                        detail,
                    );
                }
            }
            DiagEvent::Write {
                path,
                bytes,
                transferred,
                expected,
                status,
            } => {
                s.log_at(
                    elapsed,
                    &format!(
                        "写入请求 ({} B) → {path}：{}",
                        bytes.len(),
                        hex_bytes(&bytes)
                    ),
                );
                let complete = status == IoStatus::Ok && transferred == expected;
                let status_text = if complete {
                    format!("成功（{transferred}/{expected} B）")
                } else if status == IoStatus::Ok {
                    format!("写入不完整（{transferred}/{expected} B）")
                } else {
                    format!("{}（{transferred}/{expected} B）", status.text())
                };
                if complete {
                    s.attempt.write_ok += 1;
                    s.log_at(elapsed, &format!("写入结果：{status_text}"));
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Ok,
                        "写入请求成功",
                        format!("{} B 已写入 · {path}", bytes.len()),
                    );
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Wait,
                        "等待回包…",
                        "读取预算内等待输入报告（只读）",
                    );
                } else {
                    s.attempt.write_fail += 1;
                    let detail = format!("{status_text} · {path}");
                    s.attempt.last_write_error = Some(detail.clone());
                    s.log_at(elapsed, &format!("写入结果：{detail}"));
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Fail,
                        "写入请求失败",
                        detail,
                    );
                }
            }
            DiagEvent::Read {
                path,
                bytes,
                transferred,
                expected,
                status,
            } => {
                if !bytes.is_empty() {
                    s.attempt.read_replies += 1;
                    s.attempt.read_frames += 1;
                    s.observed_frames += 1;
                    s.log_at(
                        elapsed,
                        &format!(
                            "收到原始回包 ({} B，transferred={transferred}，缓冲上限 {expected} B) ← {path}：{}",
                            bytes.len(),
                            hex_bytes(&bytes)
                        ),
                    );
                    let frames = s.observed_frames.min(u64::from(u32::MAX)) as u32;
                    s.send(ProgressEvent::ObservedFrames(frames));
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Ok,
                        "收到回包",
                        format!("{} B · {}", bytes.len(), display_hex(&bytes, 64)),
                    );
                } else {
                    s.attempt.read_timeouts += 1;
                    let text = match &status {
                        IoStatus::TimedOut => "超时（等待窗口内无回包/0 字节）".to_string(),
                        IoStatus::Cancelled => "已取消".to_string(),
                        IoStatus::Ok => "0 字节（无回包）".to_string(),
                        other => other.text(),
                    };
                    s.log_at(elapsed, &format!("等待回包：{text} ← {path}"));
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Fail,
                        "等待回包失败",
                        format!("{text} · {path}"),
                    );
                }
            }
            DiagEvent::OutputReportWrite {
                path,
                bytes,
                ok,
                error,
            } => {
                s.log_at(
                    elapsed,
                    &format!(
                        "写入输出报告 HidD_SetOutputReport ({} B) → {path}：{}",
                        bytes.len(),
                        hex_bytes(&bytes)
                    ),
                );
                if ok {
                    s.attempt.write_ok += 1;
                    s.log_at(elapsed, "写入结果：成功");
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Ok,
                        "写入请求成功",
                        format!("{} B 输出报告 · {path}", bytes.len()),
                    );
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Wait,
                        "等待回包…",
                        "读取预算内等待输入报告（只读）",
                    );
                } else {
                    s.attempt.write_fail += 1;
                    let reason = error
                        .map(|code| format!("错误码 {code}"))
                        .unwrap_or_else(|| "未知错误".to_string());
                    let detail = format!("{reason} · {path}");
                    s.attempt.last_write_error = Some(detail.clone());
                    s.log_at(elapsed, &format!("写入结果：失败（{detail}）"));
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Fail,
                        "写入请求失败",
                        detail,
                    );
                }
            }
            DiagEvent::FeatureWrite {
                path,
                bytes,
                ok,
                error,
            } => {
                s.log_at(
                    elapsed,
                    &format!(
                        "写入 Feature 请求 HidD_SetFeature ({} B) → {path}：{}",
                        bytes.len(),
                        hex_bytes(&bytes)
                    ),
                );
                if ok {
                    s.attempt.write_ok += 1;
                    s.log_at(elapsed, "写入结果：成功");
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Ok,
                        "写入请求成功",
                        format!("{} B Feature 报告 · {path}", bytes.len()),
                    );
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Wait,
                        "等待回包…",
                        "Feature 写入后读取 GetFeature 应答（只读）",
                    );
                } else {
                    s.attempt.write_fail += 1;
                    let reason = error
                        .map(|code| format!("错误码 {code}"))
                        .unwrap_or_else(|| "未知错误".to_string());
                    let detail = format!("{reason} · {path}");
                    s.attempt.last_write_error = Some(detail.clone());
                    s.log_at(elapsed, &format!("写入结果：失败（{detail}）"));
                    s.stage_io(
                        format!("attempt-{n}-write"),
                        StageStatus::Fail,
                        "写入请求失败",
                        detail,
                    );
                }
            }
            DiagEvent::FeatureRead {
                path,
                report_id,
                bytes,
                ok,
                error,
                requested,
            } => {
                if ok {
                    s.attempt.read_replies += 1;
                    s.attempt.read_frames += 1;
                    s.observed_frames += 1;
                    s.log_at(
                        elapsed,
                        &format!(
                            "收到 Feature 原始回包 (report_id=0x{report_id:02X}，请求 {requested} B，实际 {} B) ← {path}：{}",
                            bytes.len(),
                            hex_bytes(&bytes)
                        ),
                    );
                    let frames = s.observed_frames.min(u64::from(u32::MAX)) as u32;
                    s.send(ProgressEvent::ObservedFrames(frames));
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Ok,
                        "收到回包",
                        format!("{} B · {}", bytes.len(), display_hex(&bytes, 64)),
                    );
                } else {
                    s.attempt.read_timeouts += 1;
                    let reason = error
                        .map(|code| format!("错误码 {code}"))
                        .unwrap_or_else(|| "未知错误".to_string());
                    s.log_at(
                        elapsed,
                        &format!(
                            "Feature 读取失败（report_id=0x{report_id:02X}，请求 {requested} B）：{reason} ← {path}"
                        ),
                    );
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Fail,
                        "等待回包失败",
                        format!("GetFeature 失败：{reason}"),
                    );
                }
            }
            DiagEvent::InputReportRead {
                path,
                report_id,
                bytes,
                ok,
                error,
                requested,
            } => {
                if ok {
                    s.attempt.read_replies += 1;
                    s.attempt.read_frames += 1;
                    s.observed_frames += 1;
                    s.log_at(
                        elapsed,
                        &format!(
                            "收到 InputReport 原始回包 (report_id=0x{report_id:02X}，请求 {requested} B，实际 {} B) ← {path}：{}",
                            bytes.len(),
                            hex_bytes(&bytes)
                        ),
                    );
                    let frames = s.observed_frames.min(u64::from(u32::MAX)) as u32;
                    s.send(ProgressEvent::ObservedFrames(frames));
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Ok,
                        "收到回包",
                        format!("{} B · {}", bytes.len(), display_hex(&bytes, 64)),
                    );
                } else {
                    s.attempt.read_timeouts += 1;
                    let reason = error
                        .map(|code| format!("错误码 {code}"))
                        .unwrap_or_else(|| "未知错误".to_string());
                    s.log_at(
                        elapsed,
                        &format!(
                            "InputReport 读取失败（report_id=0x{report_id:02X}，请求 {requested} B）：{reason} ← {path}"
                        ),
                    );
                    s.stage_io(
                        format!("attempt-{n}-wait"),
                        StageStatus::Fail,
                        "等待回包失败",
                        format!("GetInputReport 失败：{reason}"),
                    );
                }
            }
            DiagEvent::ParseReject { profile, reason } => {
                s.attempt.parse_rejects += 1;
                s.attempt.last_reject = Some(reason.clone());
                s.log_at(
                    elapsed,
                    &format!("解析被拒（协议 {profile}）：{reason}"),
                );
                s.stage_io(
                    format!("attempt-{n}-parse"),
                    StageStatus::Fail,
                    "解析被拒",
                    format!("{reason}（原始帧已记录）"),
                );
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Attempt outcomes & conclusions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Failure {
    layer: &'static str,
    category: String,
    reason: String,
    suggestion: String,
}

#[derive(Clone, Debug)]
struct AttemptOutcome {
    level: Option<u8>,
    charging: bool,
    failure: Option<Failure>,
}

impl AttemptOutcome {
    fn ok(level: u8, charging: bool) -> Self {
        Self {
            level: Some(level),
            charging,
            failure: None,
        }
    }

    fn fail(
        layer: &'static str,
        category: impl Into<String>,
        reason: impl Into<String>,
        suggestion: impl Into<String>,
    ) -> Self {
        Self {
            level: None,
            charging: false,
            failure: Some(Failure {
                layer,
                category: category.into(),
                reason: reason.into(),
                suggestion: suggestion.into(),
            }),
        }
    }

    fn is_ok(&self) -> bool {
        self.failure.is_none()
    }

    fn ok_summary(&self) -> String {
        let charging = if self.charging { "，充电中" } else { "" };
        format!("读取正常（电量 {}%{charging}）", self.level.unwrap_or(0))
    }

    fn summary(&self) -> String {
        match &self.failure {
            Some(failure) => format!("卡在{}（{}）", failure.layer, failure.category),
            None => self.ok_summary(),
        }
    }

    fn full_detail(&self) -> String {
        match &self.failure {
            Some(failure) => format!(
                "卡在{} · {}：{}",
                failure.layer, failure.category, failure.reason
            ),
            None => self.ok_summary(),
        }
    }
}

#[derive(Clone, Debug)]
struct FlowConclusion {
    cancelled: bool,
    summary: String,
    where_line: String,
    suggestion: String,
}

impl FlowConclusion {
    fn is_ok(&self) -> bool {
        !self.cancelled && self.summary.starts_with("读取正常")
    }
}

fn reject_short(reason: &str) -> String {
    let cut = reason
        .find(['（', '('])
        .map_or(reason, |index| &reason[..index]);
    let short = cut.trim();
    if short.is_empty() {
        "解析未通过".to_string()
    } else {
        short.to_string()
    }
}

fn reject_suggestion(reason: &str) -> &'static str {
    if reason.contains("接收器拒绝读取") {
        "接收器明确拒绝电量读取（已知 NuPhy Air V3 在 U1 接收器 19F5:2620 上不提供电量）；重测不会改变，可改用蓝牙（系统电量）或换有线/其他型号。"
    } else {
        "原始回包已保留但被拒；请把日志发送给开发者判断协议匹配错误或固件变体。"
    }
}

fn state_text(state: BatteryState) -> &'static str {
    match state {
        BatteryState::Ok => "ok",
        BatteryState::Sleep => "sleep",
        BatteryState::Absent => "absent",
        BatteryState::Error => "error",
    }
}

fn outcome_from_hid(
    result: &ReadResult,
    stats: &AttemptStats,
    profile: &profiles::Profile,
) -> AttemptOutcome {
    if result.state == BatteryState::Ok
        && let Some(level) = result.level
    {
        return AttemptOutcome::ok(level.clamp(0, 100), result.charging);
    }
    if stats.open_fail > 0 && stats.open_ok == 0 {
        let reason = stats
            .last_open_error
            .clone()
            .unwrap_or_else(|| "打开接口失败（CreateFileW 失败/路径不存在）".to_string());
        return AttemptOutcome::fail(
            "打开接口",
            "接口打开失败",
            reason,
            "请关闭占用该设备的厂商软件或其他电量工具后重试；日志保留打开错误码。",
        );
    }
    if stats.write_fail > 0 && stats.write_ok == 0 && stats.read_replies == 0 {
        let reason = stats
            .last_write_error
            .clone()
            .unwrap_or_else(|| "写入请求失败（WriteFile/HidD 写入失败）".to_string());
        return AttemptOutcome::fail(
            "写入请求",
            "写入请求失败",
            reason,
            "接口能打开但写入失败；请关闭厂商软件或重新插拔接收器后重试。",
        );
    }
    if stats.read_replies == 0 {
        if stats.open_fail == 0
            && stats.open_ok == 0
            && stats.write_fail == 0
            && stats.write_ok == 0
            && stats.read_timeouts == 0
        {
            return AttemptOutcome::fail(
                "接口列表",
                "未进入接口读取",
                format!(
                    "读取器在打开目标接口前返回 {}（无匹配接口/多接口歧义/协议门控未通过，详见接口列表）",
                    state_text(result.state)
                ),
                "请查看接口列表中每个接口的匹配/跳过原因；多接口歧义时关闭厂商软件或确认型号后重试。",
            );
        }
        let reason = if stats.read_timeouts > 0 {
            format!(
                "等待窗口/读取预算内无回包（超时或中止 {} 次；设备仍返回 {} 状态）",
                stats.read_timeouts,
                state_text(result.state)
            )
        } else if stats.open_ok == 0 && stats.write_ok == 0 {
            "未产生任何目标接口 I/O（无匹配候选接口或协议门控未通过）".to_string()
        } else if stats.write_fail > 0 {
            format!(
                "请求写入失败且无回包：{}",
                stats
                    .last_write_error
                    .clone()
                    .unwrap_or_else(|| "写入失败".to_string())
            )
        } else {
            "请求已写入但未收到回包（无回包/超时）".to_string()
        };
        return AttemptOutcome::fail(
            "等待回包",
            "无回包/超时",
            reason,
            "请先操作设备（移动鼠标/按键/开关耳机/重新插拔接收器）后用全量测试重试；若仍无回包，可能是设备休眠或接收器未转发。",
        );
    }
    let reason = stats.last_reject.clone().unwrap_or_else(|| {
        format!(
            "收到 {} 个原始回包，但协议 {} 未解析出有效电量（专用解析/长度/标记/状态/校验/电量范围不符，原始帧已保留）",
            stats.read_replies, profile.id
        )
    });
    let category = format!("回包被拒：{}", reject_short(&reason));
    AttemptOutcome::fail(
        "解析结论",
        category,
        reason.clone(),
        reject_suggestion(&reason),
    )
}

fn outcome_from_present_probe(probe: &TargetProbe, channel: &Channel) -> AttemptOutcome {
    match probe {
        TargetProbe::Offline { detail } => AttemptOutcome::fail(
            "设备快照",
            "目标离线/未枚举到",
            detail.clone(),
            "请确认设备/接收器已连接、系统通道在线后重试；诊断不会转去测试其他设备。",
        ),
        TargetProbe::Present { result, detail } => match result {
            Ok(Some((level, charging))) => AttemptOutcome::ok(*level, *charging),
            Ok(None) => AttemptOutcome::fail(
                "系统通道 API",
                "系统通道未返回电量",
                detail.clone(),
                format!(
                    "{} 已枚举到目标，但 API 未返回有效电量；请确认设备已唤醒/已连接后台轮询通道后用全量测试重试。",
                    channel.label()
                ),
            ),
            Err(reason) => AttemptOutcome::fail(
                "系统通道 API",
                "系统通道 API 失败",
                format!("{reason}；{detail}"),
                "系统通道 API 返回错误；请确认设备在线/未被其他软件占用后重试，错误详情已写入日志。",
            ),
        },
    }
}

fn conclusion_from_outcomes(outcomes: &[AttemptOutcome], full: bool) -> FlowConclusion {
    if outcomes.is_empty() {
        return FlowConclusion {
            cancelled: false,
            summary: "未执行读取（时间预算不足）".to_string(),
            where_line: "测试预算 · 未开始读取".to_string(),
            suggestion: "请关闭占用设备的程序或稍后重试。".to_string(),
        };
    }
    let total = outcomes.len();
    let ok_count = outcomes.iter().filter(|outcome| outcome.is_ok()).count();
    let last = outcomes.last().expect("non-empty outcomes");
    if ok_count == total {
        let where_line = if full {
            "无（读取正常，多轮采样一致）".to_string()
        } else {
            "无（读取正常）".to_string()
        };
        return FlowConclusion {
            cancelled: false,
            summary: last.ok_summary(),
            where_line,
            suggestion: "本次测试只读当前设备，未修改任何配置；若问题偶发，可稍后用全量测试再次确认。"
                .to_string(),
        };
    }
    let failed = total - ok_count;
    if ok_count > 0 {
        if last.is_ok() {
            return FlowConclusion {
                cancelled: false,
                summary: format!(
                    "读取正常（最近一次电量 {}%）；{total} 次中 {failed} 次失败/超时",
                    last.level.unwrap_or(0)
                ),
                where_line: format!(
                    "间歇读取：最近一次成功；失败 {failed} 次（详细原因见时间线）"
                ),
                suggestion: "读取不稳定；请操作设备后用全量测试收集完整时间线，并把日志发送给开发者。"
                    .to_string(),
            };
        }
        let failure = last.failure.as_ref().expect("failed outcome");
        return FlowConclusion {
            cancelled: false,
            summary: format!("{}；{total} 次中 {ok_count} 次成功", last.summary()),
            where_line: format!("{} · {}：{}", failure.layer, failure.category, failure.reason),
            suggestion: failure.suggestion.clone(),
        };
    }
    let failure = last.failure.as_ref().expect("failed outcome");
    FlowConclusion {
        cancelled: false,
        summary: last.summary(),
        where_line: format!("{} · {}：{}", failure.layer, failure.category, failure.reason),
        suggestion: failure.suggestion.clone(),
    }
}

// ---------------------------------------------------------------------------
// Channel classification
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Channel {
    Hid,
    Audio,
    XInput(u32),
    Wgi(u32),
    Serial,
    HidBatt,
    StdHid,
    Hidpp,
    Gatt,
    BleAdv,
    Rfcomm,
}

impl Channel {
    fn label(&self) -> &'static str {
        match self {
            Channel::Hid => "HID 协议",
            Channel::Audio => "Windows 蓝牙系统属性",
            Channel::XInput(_) => "XInput 手柄",
            Channel::Wgi(_) => "Windows.Gaming.Input 手柄",
            Channel::Serial => "USB 串口",
            Channel::HidBatt => "HID 电池 IOCTL",
            Channel::StdHid => "标准 HID 电池字段",
            Channel::Hidpp => "罗技 HID++",
            Channel::Gatt => "GATT 电池服务（后台缓存）",
            Channel::BleAdv => "BLE 广播监听（后台缓存）",
            Channel::Rfcomm => "RFCOMM（后台缓存）",
        }
    }

    fn probe(&self, spec: &DeviceSpec) -> TargetProbe {
        match self {
            Channel::Hid => TargetProbe::offline("内部错误：HID 通道不使用系统探针"),
            Channel::Audio => bt::diagnose_target(&spec.bt_addr),
            Channel::XInput(slot) => xinput::diagnose_target(*slot),
            Channel::Wgi(slot) => wgi::diagnose_target(*slot),
            Channel::Serial => serial::diagnose_target(&spec.instance),
            Channel::HidBatt => hidbatt::diagnose_target(&spec.instance),
            Channel::StdHid => stdhid::diagnose_target(&spec.instance),
            Channel::Hidpp => hidpp::diagnose_target(&spec.instance),
            Channel::Gatt => gatt::diagnose_target(&spec.bt_addr),
            Channel::BleAdv => bleadv::diagnose_target(&spec.bt_addr),
            Channel::Rfcomm => rfcomm::diagnose_target(&spec.bt_addr),
        }
    }

    fn is_cache_channel(&self) -> bool {
        matches!(
            self,
            Channel::Gatt | Channel::BleAdv | Channel::Rfcomm
        )
    }

    fn key_masked(&self, spec: &DeviceSpec) -> String {
        match self {
            Channel::Hid => {
                if spec.instance.trim().is_empty() {
                    "（未记录实例）".to_string()
                } else {
                    diag::mask_instance(&spec.instance)
                }
            }
            Channel::Audio
            | Channel::Gatt
            | Channel::BleAdv
            | Channel::Rfcomm => {
                if spec.bt_addr.trim().is_empty() {
                    "（配置缺少 bt_addr）".to_string()
                } else {
                    diag::mask_bt_addr(&spec.bt_addr)
                }
            }
            Channel::XInput(slot) | Channel::Wgi(slot) => format!("槽位 {slot}"),
            Channel::Serial | Channel::HidBatt | Channel::StdHid => {
                if spec.instance.trim().is_empty() {
                    "（配置缺少接口路径 instance）".to_string()
                } else {
                    diag::mask_path(&spec.instance)
                }
            }
            Channel::Hidpp => {
                let trimmed = spec.instance.trim();
                if trimmed.is_empty() {
                    "（配置缺少 HID++ 实例）".to_string()
                } else if let Some((path, slot)) = trimmed.rsplit_once('#') {
                    format!("{}#{slot}", diag::mask_path(path))
                } else {
                    diag::mask_instance(trimmed)
                }
            }
        }
    }
}

fn resolve_channel(spec: &DeviceSpec) -> Channel {
    if battery::is_audio(spec) {
        return Channel::Audio;
    }
    let profile = spec.profile.trim();
    if profile.eq_ignore_ascii_case(xinput::PROFILE_ID) {
        return Channel::XInput(spec.pid.trim().parse::<u32>().unwrap_or(u32::MAX));
    }
    if profile.eq_ignore_ascii_case(wgi::PROFILE_ID) {
        return Channel::Wgi(spec.pid.trim().parse::<u32>().unwrap_or(u32::MAX));
    }
    if profile.eq_ignore_ascii_case(serial::PROFILE_ID) {
        return Channel::Serial;
    }
    if profile.eq_ignore_ascii_case(hidbatt::PROFILE_ID) {
        return Channel::HidBatt;
    }
    if profile.eq_ignore_ascii_case(stdhid::PROFILE_ID) {
        return Channel::StdHid;
    }
    if profile.eq_ignore_ascii_case(hidpp::PROFILE_ID) {
        return Channel::Hidpp;
    }
    if profile.eq_ignore_ascii_case(gatt::PROFILE_ID) {
        return Channel::Gatt;
    }
    if profile.eq_ignore_ascii_case(bleadv::PROFILE_ID) {
        return Channel::BleAdv;
    }
    if profile.eq_ignore_ascii_case(rfcomm::PROFILE_ID) {
        return Channel::Rfcomm;
    }
    Channel::Hid
}

// ---------------------------------------------------------------------------
// Worker context / helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum WaitEnd {
    Reached,
    Cancelled,
    Deadline,
}

struct Ctx<'a> {
    req: &'a DiagRequest,
    start: Instant,
    op_deadline: Instant,
    shared: Rc<RefCell<Shared>>,
}

impl Ctx<'_> {
    fn elapsed_ms(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }

    fn elapsed_s(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn line(&self, text: &str) {
        let ms = self.elapsed_ms();
        self.shared.borrow_mut().log_at(ms, text);
    }

    fn stage(
        &self,
        id: impl Into<String>,
        status: StageStatus,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) {
        self.shared
            .borrow()
            .stage(id, status, title, detail);
    }

    fn stage_io(
        &self,
        id: impl Into<String>,
        status: StageStatus,
        title: impl Into<String>,
        detail: impl Into<String>,
    ) {
        self.shared
            .borrow()
            .stage_io(id, status, title, detail);
    }

    fn cancelled(&self) -> bool {
        self.req.cancel.load(Ordering::Relaxed)
    }

    fn budget_left(&self) -> Duration {
        self.op_deadline.saturating_duration_since(Instant::now())
    }

    fn drain_marks(&self) -> u32 {
        let entries = {
            let mut marks = self
                .req
                .marks
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            std::mem::take(&mut marks.entries)
        };
        let mut count = 0;
        for ms in entries {
            let mut shared = self.shared.borrow_mut();
            shared.marks_seen += 1;
            let index = shared.marks_seen;
            shared.log_at(
                ms,
                &format!(
                    "[用户操作标记 #{index}] 用户点击「标记：我已操作设备」；写入时间线与日志"
                ),
            );
            count += 1;
        }
        count
    }

    fn wait_until(&self, target: Instant) -> WaitEnd {
        loop {
            self.drain_marks();
            if self.cancelled() {
                return WaitEnd::Cancelled;
            }
            let now = Instant::now();
            if now >= self.op_deadline {
                return WaitEnd::Deadline;
            }
            if now >= target {
                return WaitEnd::Reached;
            }
            let slice = target
                .saturating_duration_since(now)
                .min(self.op_deadline.saturating_duration_since(now))
                .min(Duration::from_millis(40));
            std::thread::sleep(slice.max(Duration::from_millis(1)));
        }
    }

    fn wait_for(&self, duration: Duration) -> WaitEnd {
        self.wait_until(Instant::now() + duration)
    }

    fn set_deadline(&self, deadline: Instant) {
        diag::set_deadline(deadline.min(self.op_deadline));
    }

    fn finalize(
        &self,
        start_stamp: &str,
        target_desc: &str,
        flow: FlowConclusion,
    ) -> DiagResult {
        self.drain_marks();
        let elapsed_ms = self.elapsed_ms();
        let limit_ms = self.req.mode.limit_ms();
        let (marks_seen, frames, body_truncated) = {
            let shared = self.shared.borrow();
            (
                shared.marks_seen,
                shared.observed_frames,
                shared.body.truncated,
            )
        };
        let header = vec![
            "VXE 设备诊断日志".to_string(),
            "设备诊断功能除设备信息及当前电脑环境外，全程脱敏，无个人信息，全程本地运行"
                .to_string(),
            format!("系统: {}", vxe_win::winutil::os_version_string()),
            format!("测试开始: {start_stamp}"),
            format!(
                "测试模式: {}（上限 {} 秒）",
                self.req.mode.label(),
                limit_ms / 1000
            ),
            format!(
                "结果: {}",
                if flow.cancelled {
                    "已取消（部分日志，见最终结论）"
                } else {
                    "已完成（见最终结论）"
                }
            ),
            format!(
                "预算: 仅当前设备 · 只读查询 · 时长上限 {} 秒 · 日志 ≤ 1 MB",
                limit_ms / 1000
            ),
        ];
        let size_slot = format!("日志大小: {:>10} B（上限 1 MB）", " ");
        let closing = vec![
            String::new(),
            "--- 边界与预算 ---".to_string(),
            format!(
                "仅当前设备: 是（{target_desc}；未向其他设备发送查询）"
            ),
            "只读查询: 是（仅现有协议/系统通道的只读查询；未写配置、未改固件、未保存协议）"
                .to_string(),
            format!(
                "时长: 已用 {:.1} 秒 / 上限 {} 秒{}",
                elapsed_ms as f64 / 1000.0,
                limit_ms / 1000,
                if flow.cancelled { "（已取消）" } else { "" }
            ),
            format!(
                "日志上限: 1 MB（{}）",
                if body_truncated {
                    "正文已截断并注明"
                } else {
                    "未截断"
                }
            ),
            size_slot.clone(),
            format!(
                "用户操作标记: {}",
                if marks_seen > 0 {
                    format!("{marks_seen} 次")
                } else {
                    "无".to_string()
                }
            ),
            format!("收到原始回包帧数: {frames}"),
            String::new(),
            "--- 最终结论 ---".to_string(),
            format!(
                "状态: {}",
                if flow.cancelled {
                    "已取消（部分日志）"
                } else {
                    "已完成"
                }
            ),
            format!("结果: {}", flow.summary),
            format!("卡在哪一层: {}", flow.where_line),
            format!("建议: {}", flow.suggestion),
            String::new(),
            "（日志结束）".to_string(),
        ];
        let (mut text, truncated) = compose_log(&header, &self.shared.borrow().body, &closing);
        if let Some(index) = text.find(&size_slot) {
            let size_line = format!("日志大小: {:>10} B（上限 1 MB）", text.len());
            text.replace_range(index..index + size_slot.len(), &size_line);
        }
        let path = self
            .req
            .log_dir
            .join(log_file_name(self.req.mode, &self.req.label));
        let write_result = std::fs::create_dir_all(&self.req.log_dir)
            .and_then(|()| std::fs::write(&path, text.as_bytes()));
        let (log_path, log_size, error) = match write_result {
            Ok(()) => {
                let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(text.len() as u64);
                (Some(path), size, None)
            }
            Err(write_error) => (
                None,
                0,
                Some(format!(
                    "写入日志失败：{write_error}（{}）",
                    path.display()
                )),
            ),
        };
        let result = DiagResult {
            mode: self.req.mode,
            cancelled: flow.cancelled,
            elapsed_ms,
            limit_ms,
            log_path,
            log_size,
            truncated,
            error,
            summary: flow.summary,
        };
        self.shared
            .borrow()
            .send(ProgressEvent::Finished(result.clone()));
        result
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// 后台线程入口：所有路径都只读当前设备，结束时写日志并通过事件通道回报。
pub fn run(request: DiagRequest) {
    let start = Instant::now();
    let hard_deadline = start + Duration::from_millis(request.mode.limit_ms());
    let reserve = match request.mode {
        DiagMode::Normal => Duration::from_millis(260),
        DiagMode::Full => Duration::from_millis(1000),
    };
    let op_deadline = hard_deadline
        .checked_sub(reserve)
        .unwrap_or(hard_deadline);
    let shared = Rc::new(RefCell::new(Shared {
        body: BoundedBody::new(),
        attempt_no: 0,
        attempt: AttemptStats::default(),
        marks_seen: 0,
        observed_frames: 0,
        emit_io_stages: request.mode == DiagMode::Normal,
        tx: request.tx.clone(),
    }));
    let started_copy = start;
    let hard_copy = hard_deadline;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let ctx = Ctx {
            req: &request,
            start: started_copy,
            op_deadline,
            shared: shared.clone(),
        };
        run_inner(&ctx)
    }));
    if outcome.is_err() {
        let elapsed_ms = start.elapsed().as_millis() as u64;
        let summary = "诊断线程异常结束（未生成有效结论）".to_string();
        let result = DiagResult {
            mode: request.mode,
            cancelled: request.cancel.load(Ordering::Relaxed),
            elapsed_ms: elapsed_ms.min(hard_copy.saturating_duration_since(start).as_millis() as u64 + 1000),
            limit_ms: request.mode.limit_ms(),
            log_path: None,
            log_size: 0,
            truncated: false,
            error: Some("诊断执行器异常，请重试".to_string()),
            summary,
        };
        let _ = request.tx.send(ProgressEvent::Finished(result));
    }
}

fn local_stamp() -> String {
    let (year, month, day, hour, minute, second) = crate::state::local_now_parts();
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

fn run_inner(ctx: &Ctx<'_>) -> DiagResult {
    let spec = &ctx.req.spec;
    let start_stamp = local_stamp();
    let channel = resolve_channel(spec);
    match channel {
        Channel::Hid => run_hid(ctx, spec, &channel, &start_stamp),
        Channel::Hidpp => run_hidpp(ctx, spec, &start_stamp),
        other => run_system(ctx, spec, other, &start_stamp),
    }
}

// ---------------------------------------------------------------------------
// HID branch
// ---------------------------------------------------------------------------

fn run_hid(ctx: &Ctx<'_>, spec: &DeviceSpec, _channel: &Channel, start_stamp: &str) -> DiagResult {
    let dirs = refresh::profile_dirs();
    let (table, _errors) = profiles::load(&dirs);
    let model_table = models::load(&table);
    let snap = discover::target_snapshot_with(spec, &table, &model_table);
    ctx.shared.borrow().send(ProgressEvent::Online(snap.online));
    log_hid_identity(ctx, spec, &snap);

    let target_desc = if snap.resolved_instance.is_empty() {
        format!("目标实例 {}", diag::mask_instance(&spec.instance))
    } else {
        format!("目标实例 {}", diag::mask_instance(&snap.resolved_instance))
    };

    if !snap.online {
        let detail = format!(
            "设备快照：未枚举到目标实例（{}）；来源=仅配置记录；未发送任何查询",
            snap.detail
        );
        ctx.line(&detail);
        ctx.stage(
            "snap",
            StageStatus::Fail,
            "设备快照：本次未枚举到目标实例",
            format!("{}；仅配置记录，未发送查询", snap.detail),
        );
        ctx.line("最终结论: 卡在设备快照（离线/仅配置记录），未发送查询");
        ctx.stage(
            "conclude",
            StageStatus::Fail,
            "最终结论：离线 / 仅配置记录",
            "请确认接收器/设备已连接后重试；诊断不会转去测试其他设备。",
        );
        return ctx.finalize(
            start_stamp,
            &target_desc,
            FlowConclusion {
                cancelled: false,
                summary: "离线 / 仅配置记录".to_string(),
                where_line: format!("设备快照 · 目标未枚举到/仅配置记录：{}", snap.detail),
                suggestion: "请确认接收器/设备已连接并枚举后重试；诊断只匹配当前目标实例，不会测试其他设备。"
                    .to_string(),
            },
        );
    }

    let effective_profile = profiles::for_device(spec, &table);
    let Some(profile) = effective_profile else {
        let profile_id = if spec.profile.trim().is_empty() {
            "（空）".to_string()
        } else {
            spec.profile.trim().to_string()
        };
        ctx.line(&format!("协议缺失: 配置/推断协议 {profile_id} 在协议表中不存在，未发送任何查询"));
        ctx.stage(
            "snap",
            StageStatus::Fail,
            "设备快照：未命中可用协议",
            format!("协议 {profile_id} 不存在；未发送任何查询"),
        );
        ctx.line("最终结论: 卡在设备快照（未命中可用协议），未发送查询");
        ctx.stage(
            "conclude",
            StageStatus::Fail,
            "最终结论：未命中可用协议",
            "请确认设备型号/协议配置后重试；VXE 只诊断已识别且有内置协议的设备。",
        );
        return ctx.finalize(
            start_stamp,
            &target_desc,
            FlowConclusion {
                cancelled: false,
                summary: "未命中可用协议".to_string(),
                where_line: format!(
                    "设备快照 · 配置/推断协议 {profile_id} 不在协议表中（原始枚举可能命中 {})",
                    snap.matched_profile_id.as_deref().unwrap_or("无")
                ),
                suggestion: "请确认设备型号/协议配置后重试；VXE 只诊断已识别且有内置协议的设备，不做未知协议探索。"
                    .to_string(),
            },
        );
    };

    ctx.shared.borrow().send(ProgressEvent::Online(true));
    let matched_count = snap.interfaces.iter().filter(|row| row.matched).count();
    ctx.line(&format!(
        "设备快照: {}；匹配协议 {}（{}）；候选接口 {} 个（命中 {}）；候选型号 {}；共享冲突={}",
        snap.detail,
        profile.id,
        profile.label,
        snap.interfaces.len(),
        matched_count,
        candidate_labels(&snap),
        if snap.shared_conflict { "是" } else { "否" }
    ));
    ctx.stage(
        "snap",
        StageStatus::Ok,
        format!("设备快照完成：{} 个候选接口", snap.interfaces.len()),
        format!(
            "命中协议 {} · 候选型号 {} · 型号码 {} · 共享冲突 {}",
            profile.id,
            candidate_labels(&snap),
            model_code_text(&snap),
            if snap.shared_conflict { "是" } else { "否" }
        ),
    );

    let mut spec_eff = spec.clone();
    spec_eff.instance = snap.resolved_instance.clone();
    let sink = make_sink(ctx.shared.clone(), ctx.start);
    let _guard = diag::activate(
        sink,
        snap.target_paths.clone(),
        ctx.op_deadline,
        ctx.req.cancel.clone(),
    );
    let flow = if ctx.req.mode == DiagMode::Normal {
        run_hid_normal(ctx, &spec_eff, profile, &snap)
    } else {
        run_hid_full(ctx, &spec_eff, profile, &snap, &table)
    };
    drop(_guard);
    ctx.finalize(start_stamp, &target_desc, flow)
}

fn candidate_labels(snap: &discover::TargetSnapshot) -> String {
    if snap.candidates.is_empty() {
        return "无候选".to_string();
    }
    snap.candidates
        .iter()
        .map(|candidate| candidate.label.clone())
        .collect::<Vec<_>>()
        .join(" / ")
}

fn model_code_text(snap: &discover::TargetSnapshot) -> String {
    if let Some(code) = snap.model_code {
        format!("0x{code:04X}")
    } else if snap.model_code_attempted {
        "未读到（已尝试身份码/型号码读取；超时/无应答）".to_string()
    } else {
        "不适用/未读取（无需型号码分流）".to_string()
    }
}

fn user_claim_matches(displayed: &str, product: &str, claim: &str) -> bool {
    let claim = claim.trim().to_lowercase();
    if claim.is_empty() {
        return false;
    }
    let displayed = displayed.trim().to_lowercase();
    let product = product.trim().to_lowercase();
    if (!displayed.is_empty() && (displayed.contains(&claim) || claim.contains(&displayed)))
        || product.contains(&claim)
    {
        return true;
    }
    let normalize = |text: &str| -> String {
        text.chars()
            .filter(|ch| !ch.is_whitespace() && !matches!(ch, '-' | '_' | '/' | '·'))
            .collect()
    };
    let haystack = format!("{} {}", normalize(&displayed), normalize(&product));
    let tokens: Vec<String> = claim
        .split_whitespace()
        .map(normalize)
        .filter(|token| !token.is_empty())
        .collect();
    !tokens.is_empty() && tokens.iter().all(|token| haystack.contains(token.as_str()))
}

fn log_hid_identity(ctx: &Ctx<'_>, spec: &DeviceSpec, snap: &discover::TargetSnapshot) {
    let mut shared = ctx.shared.borrow_mut();
    shared.section("");
    shared.section("--- 设备身份 ---");
    shared.section(&format!("目标设备: {}", ctx.req.label));
    shared.section(&format!("配置 id/key: {} / {}", spec.id, spec.key));
    let wired = if spec.wired_pid.trim().is_empty() {
        String::new()
    } else {
        format!("（有线 PID: {}）", spec.wired_pid.trim())
    };
    shared.section(&format!("VID:PID: {}:{}{wired}", spec.vid, spec.pid));
    shared.section(&format!("连接方式: {}", spec.link));
    shared.section(&format!(
        "在线状态: {}",
        if snap.online {
            snap.detail.clone()
        } else {
            format!("仅配置记录（{}）", snap.detail)
        }
    ));
    shared.section(&format!(
        "命中协议: {}（{}）{}",
        if snap.profile_id.is_empty() {
            "（空）"
        } else {
            snap.profile_id.as_str()
        },
        if snap.profile_label.is_empty() {
            "未找到"
        } else {
            snap.profile_label.as_str()
        },
        if snap.profile_found { "" } else { " [配置协议未找到]" }
    ));
    if let Some(matched) = &snap.matched_profile_id
        && *matched != snap.profile_id
    {
        shared.section(&format!(
            "同 VID:PID 其它候选协议（仅记录，不冒用）: {}（{}）",
            matched,
            snap.matched_profile_label.as_deref().unwrap_or("")
        ));
    }
    shared.section(&format!("候选型号: {}", candidate_labels(snap)));
    shared.section(&format!("型号码: {}", model_code_text(snap)));
    shared.section(&format!(
        "共享冲突: {}",
        if snap.shared_conflict {
            "是（共用 VID:PID 的候选型号协议不同或身份码未解析）"
        } else {
            "否"
        }
    ));
    let instance = if snap.resolved_instance.is_empty() {
        &spec.instance
    } else {
        &snap.resolved_instance
    };
    shared.section(&format!(
        "实例标识: {}（已脱敏）",
        if instance.trim().is_empty() {
            "（空）".to_string()
        } else {
            diag::mask_instance(instance)
        }
    ));
    if spec.instance.trim().is_empty() && !snap.resolved_instance.trim().is_empty() {
        shared.section("实例匹配说明: 配置未记录实例，按当前枚举唯一实例绑定（同 VID:PID 多实例时保守判离线）");
    }
    shared.section(&format!(
        "名称读取: {}；产品串「{}」；厂商串「{}」",
        snap.name_note,
        if snap.product.trim().is_empty() {
            "（空）"
        } else {
            snap.product.trim()
        },
        if snap.manufacturer.trim().is_empty() {
            "（空）"
        } else {
            snap.manufacturer.trim()
        }
    ));
    shared.section(&format!(
        "显示型号: {}{}",
        if snap.selected_model_label.is_empty() {
            "未识别"
        } else {
            snap.selected_model_label.as_str()
        },
        if snap.configured_model.trim().is_empty() {
            String::new()
        } else {
            format!("（配置 model: {}）", snap.configured_model.trim())
        }
    ));
    shared.section(&format!(
        "型号校验: {}",
        snap.mismatch_note
            .as_deref()
            .unwrap_or("未发现显示型号与实际型号码不符")
    ));
    if let Some(note) = &snap.note {
        shared.section(&format!("快照备注: {note}"));
    }
    shared.section(&format!(
        "用户声明实际型号: {}",
        if ctx.req.actual_model.trim().is_empty() {
            "未提供".to_string()
        } else {
            ctx.req.actual_model.trim().to_string()
        }
    ));
    if !ctx.req.actual_model.trim().is_empty() {
        let matches = user_claim_matches(
            &snap.selected_model_label,
            &snap.product,
            &ctx.req.actual_model,
        );
        shared.section(&format!(
            "用户声明与显示型号校验: {}",
            if matches {
                "一致（用户声明包含于显示型号/产品串）"
            } else {
                "不一致：显示型号可能与实际不符，请开发者结合型号码/原始日志核对"
            }
        ));
    }
    shared.section("");
    shared.section("--- 接口列表（目标实例） ---");
    if !snap.online {
        shared.section("（目标本次未枚举到；无目标接口数据，未发送任何查询）");
    } else {
        for (index, row) in snap.interfaces.iter().enumerate() {
            shared.section(&format!(
                "接口 {}: {} · usage 0x{:04X}:0x{:04X} · in {}/out {}/feat {} · {} · 产品串「{}」",
                index + 1,
                row.masked,
                row.usage_page,
                row.usage,
                row.in_len,
                row.out_len,
                row.feat_len,
                row.reason,
                row.product.trim()
            ));
        }
        let matched = snap.interfaces.iter().filter(|row| row.matched).count();
        shared.section(&format!(
            "目标实例接口总数: {}（命中 {} / 跳过 {}；仅列目标实例，其他设备不参与）",
            snap.interfaces.len(),
            matched,
            snap.interfaces.len() - matched
        ));
    }
}

// ---------------------------------------------------------------------------
// HID normal
// ---------------------------------------------------------------------------

fn run_hid_normal(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    profile: &profiles::Profile,
    snap: &discover::TargetSnapshot,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试 ---");
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut phase = "普通测试读取";
    let mut cancelled = false;
    for attempt_no in 1..=2 {
        if attempt_no == 2 && ctx.budget_left() < Duration::from_millis(250) {
            break;
        }
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
        if ctx.budget_left().is_zero() {
            break;
        }
        let outcome = run_hid_attempt(
            ctx,
            spec,
            profile,
            snap,
            attempt_no,
            if attempt_no == 1 {
                "普通测试读取"
            } else {
                "普通测试第二次读取"
            },
            None,
            None,
        );
        outcomes.push(outcome);
        ctx.drain_marks();
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
        if outcomes.last().is_some_and(AttemptOutcome::is_ok) {
            break;
        }
        if attempt_no == 1 {
            phase = "普通测试第二次读取";
            if ctx.wait_for(Duration::from_millis(120)) == WaitEnd::Cancelled {
                cancelled = true;
                break;
            }
        }
    }
    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试并操作设备；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    let conclusion = conclusion_from_outcomes(&outcomes, false);
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

// ---------------------------------------------------------------------------
// HID attempt execution
// ---------------------------------------------------------------------------

fn run_hid_attempt(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    profile: &profiles::Profile,
    snap: &discover::TargetSnapshot,
    io_attempt_no: u32,
    label: &str,
    passive_wait_override: Option<u32>,
    cap: Option<Duration>,
) -> AttemptOutcome {
    let attempt_deadline = cap
        .map(|limit| Instant::now() + limit)
        .map_or(ctx.op_deadline, |deadline| deadline.min(ctx.op_deadline));
    ctx.set_deadline(attempt_deadline);
    ctx.drain_marks();
    ctx.shared.borrow_mut().begin_attempt(io_attempt_no);
    ctx.line(&format!(
        "第 {io_attempt_no} 次尝试（{label}）：协议 {}（{}），实例 {}，模式 {}",
        profile.id,
        profile.label,
        diag::mask_instance(&snap.resolved_instance),
        ctx.req.mode.label()
    ));
    let is_passive = profile.request.transport == profiles::Transport::Passive;
    let outcome = if is_passive {
        let wait_ms = passive_wait_override.unwrap_or_else(|| {
            profile
                .passive
                .as_ref()
                .map(|passive| passive.initial_wait_ms.clamp(100, 10_000) as u32)
                .unwrap_or(2500)
        });
        run_passive_attempt(ctx, spec, profile, io_attempt_no, wait_ms)
    } else {
        let raw = hid::diagnose_read(spec, profile);
        let stats = ctx.shared.borrow().attempt.clone();
        ctx.line(&format!(
            "读取返回状态: {}，电量: {}，充电: {}",
            state_text(raw.state),
            raw.level
                .map(|level| format!("{level}%"))
                .unwrap_or_else(|| "无".to_string()),
            if raw.charging { "是" } else { "否" }
        ));
        let outcome = outcome_from_hid(&raw, &stats, profile);
        log_and_stage_outcome(ctx, &outcome, io_attempt_no, &profile.id);
        outcome
    };
    outcome
}

fn log_and_stage_outcome(
    ctx: &Ctx<'_>,
    outcome: &AttemptOutcome,
    attempt_no: u32,
    _profile_id: &str,
) {
    match &outcome.failure {
        None => {
            ctx.line(&format!(
                "第 {attempt_no} 次结果：{}；解析成功，最终状态=ok",
                outcome.ok_summary()
            ));
            ctx.stage_io(
                format!("attempt-{attempt_no}-parse"),
                StageStatus::Ok,
                "解析成功",
                outcome.ok_summary(),
            );
        }
        Some(failure) => {
            ctx.line(&format!(
                "第 {attempt_no} 次结果：{}；卡在{}：{}（{}）",
                outcome.summary(),
                failure.layer,
                failure.category,
                failure.reason
            ));
            if ctx.req.mode == DiagMode::Normal {
                if failure.layer == "解析结论" {
                    ctx.stage_io(
                        format!("attempt-{attempt_no}-parse"),
                        StageStatus::Fail,
                        "解析被拒",
                        failure.reason.clone(),
                    );
                } else if failure.layer == "等待回包" {
                    ctx.stage_io(
                        format!("attempt-{attempt_no}-parse"),
                        StageStatus::Fail,
                        "解析跳过：无原始回包",
                        "无帧可解析；拒绝原因: 无回包/超时",
                    );
                }
            }
        }
    }
}

fn run_passive_attempt(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    profile: &profiles::Profile,
    attempt_no: u32,
    requested_wait_ms: u32,
) -> AttemptOutcome {
    let (path, in_len) = match hid::passive_path(spec, profile) {
        Some(found) => found,
        None => {
            ctx.line("被动等待: 目标实例未找到匹配协议门控的被动接口（passive_path=None），未读取");
            let outcome = AttemptOutcome::fail(
                "打开接口",
                "未找到被动监听接口",
                "passive_path 未匹配目标实例的协议接口（usage/长度/接口门控或实例不符）",
                "请查看接口列表跳过原因，确认型号/协议或设备连接后重试。",
            );
            log_and_stage_outcome(ctx, &outcome, attempt_no, &profile.id);
            return outcome;
        }
    };
    let budget = ctx.budget_left();
    if ctx.cancelled() || budget.is_zero() {
        let outcome = AttemptOutcome::fail(
            "等待回包",
            "已取消/预算用尽",
            "被动等待开始前已取消或时间预算用尽",
            "可在方便时重试。",
        );
        ctx.line("被动等待: 开始前已取消或预算用尽，跳过等待");
        return outcome;
    }
    let remaining_ms = budget.as_millis().min(u128::from(u32::MAX)) as u32;
    let wait_ms = requested_wait_ms.clamp(1, 10_000).min(remaining_ms.max(1));
    ctx.line(&format!(
        "被动等待: 目标接口 {} · in_len {} · 等待窗口 {} ms（只读监听，不发送写入请求）",
        diag::mask_path(&path),
        in_len,
        wait_ms
    ));
    ctx.stage_io(
        format!("attempt-{attempt_no}-wait"),
        StageStatus::Wait,
        "等待回包…",
        format!("被动监听窗口 {wait_ms} ms（不写设备）"),
    );
    let outcome = match hid::PassiveReader::open(&path) {
        None => {
            let stats = ctx.shared.borrow().attempt.clone();
            let reason = stats
                .last_open_error
                .clone()
                .unwrap_or_else(|| "打开被动监听接口失败（CreateFileW 失败/被占用/权限）".to_string());
            AttemptOutcome::fail(
                "打开接口",
                "接口打开失败",
                reason,
                "请关闭占用该设备的厂商软件或其他电量工具后重试；日志保留打开错误码。",
            )
        }
        Some(reader) => {
            let reading = reader.read(usize::from(in_len).max(1), wait_ms, profile);
            let stats = ctx.shared.borrow().attempt.clone();
            match reading {
                Some((level, charging)) => AttemptOutcome::ok(level, charging),
                None => {
                    if ctx.cancelled() {
                        AttemptOutcome::fail(
                            "等待回包",
                            "已取消",
                            "被动等待期间用户取消",
                            "",
                        )
                    } else if stats.open_fail > 0 && stats.open_ok == 0 {
                        let reason = stats
                            .last_open_error
                            .clone()
                            .unwrap_or_else(|| "打开被动监听接口失败".to_string());
                        AttemptOutcome::fail(
                            "打开接口",
                            "接口打开失败",
                            reason,
                            "请关闭占用该设备的厂商软件或其他电量工具后重试；日志保留打开错误码。",
                        )
                    } else if stats.read_replies > 0 && stats.parse_rejects > 0 {
                        let reason = stats
                            .last_reject
                            .clone()
                            .unwrap_or_else(|| "被动回包解析被拒".to_string());
                        AttemptOutcome::fail(
                            "解析结论",
                            format!("回包被拒：{}", reject_short(&reason)),
                            reason,
                            "原始被动回包已保留但被拒；请把日志发送给开发者判断协议匹配错误或固件变体。",
                        )
                    } else if stats.read_replies > 0 {
                        AttemptOutcome::fail(
                            "解析结论",
                            "回包被拒：专用解析未通过",
                            format!(
                                "被动窗口收到 {} 个原始回包但未解析出有效电量（原始帧已保留）",
                                stats.read_replies
                            ),
                            "原始被动回包已保留但被拒；请把日志发送给开发者判断协议匹配错误或固件变体。",
                        )
                    } else {
                        AttemptOutcome::fail(
                            "等待回包",
                            "无回包/超时",
                            format!(
                                "被动等待窗口 {wait_ms} ms 内未收到任何输入报告（超时）"
                            ),
                            "请先操作设备（移动鼠标/按键/开关耳机/重新插拔接收器）后用全量测试重试；若仍无回包，可能是设备休眠或未推送。",
                        )
                    }
                }
            }
        }
    };
    log_and_stage_outcome(ctx, &outcome, attempt_no, &profile.id);
    outcome
}

// ---------------------------------------------------------------------------
// HID full
// ---------------------------------------------------------------------------

fn is_garbled_name(text: &str) -> bool {
    text.contains('\u{FFFD}')
        || text.contains("锟斤拷")
        || text.chars().any(|ch| {
            (ch.is_control() && !ch.is_whitespace())
                || ('\u{E000}'..='\u{F8FF}').contains(&ch)
        })
}

fn run_names_model_retry(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    snap: &discover::TargetSnapshot,
    io_attempt_no: u32,
) -> (bool, String) {
    ctx.set_deadline(Instant::now() + Duration::from_millis(1800));
    ctx.shared.borrow_mut().begin_attempt(io_attempt_no);
    ctx.line(&format!(
        "第 {io_attempt_no} 次尝试（重试名称/型号码）：重新枚举目标实例接口产品串并重试身份码/型号码读取"
    ));
    let all = hid::list_all_interfaces(true);
    let vid = spec.vid.trim().to_ascii_uppercase();
    let pid = spec.pid.trim().to_ascii_uppercase();
    let wired = spec.wired_pid.trim().to_ascii_uppercase();
    let targets: Vec<&hid::HidInterfaceInfo> = all
        .iter()
        .filter(|info| {
            info.dev.vid.eq_ignore_ascii_case(&vid)
                && (info.dev.pid.eq_ignore_ascii_case(&pid)
                    || (!wired.is_empty() && info.dev.pid.eq_ignore_ascii_case(&wired)))
                && info
                    .dev
                    .instance
                    .eq_ignore_ascii_case(&snap.resolved_instance)
        })
        .collect();
    let product = targets
        .iter()
        .map(|info| info.dev.product.trim())
        .find(|text| !text.is_empty())
        .unwrap_or("");
    let manufacturer = targets
        .iter()
        .map(|info| info.dev.manufacturer.trim())
        .find(|text| !text.is_empty())
        .unwrap_or("");
    let name_ok = !product.is_empty() && !is_garbled_name(product);
    ctx.line(&format!(
        "重试名称读取: {}（产品串「{}」；厂商串「{}」；目标接口 {} 个）",
        if name_ok { "成功" } else { "失败（空或乱码）" },
        if product.is_empty() { "（空）" } else { product },
        if manufacturer.is_empty() { "（空）" } else { manufacturer },
        targets.len()
    ));

    let compx_identity = vid == "373B" && pid == "10C9";
    let mchose_keyboard = vid == "3837" && pid == "1015";
    let code_iface = if compx_identity {
        targets.iter().any(|info| {
            info.dev.usage_page == 0xFF02
                && info.dev.usage == 0x0002
                && info.out_len == 17
                && info.in_len == 17
        })
    } else if mchose_keyboard {
        targets.iter().any(|info| {
            info.dev.usage_page == 0xFF80
                && info.dev.usage == 0x0001
                && info.out_len == 64
                && info.in_len == 64
        })
    } else {
        targets.iter().any(|info| {
            info.dev.usage_page == 0xFF02
                && info.dev.usage == 0x0002
                && info.out_len == 20
                && info.in_len >= 20
        })
    };
    let missing_iface = if compx_identity {
        "无 0xFF02:0x0002 17/17 接口"
    } else if mchose_keyboard {
        "无 0xFF80:0x0001 64/64 接口"
    } else {
        "无 0xFF02:0x0002 20B 接口"
    };
    let code_note = if !snap.model_code_attempted && !snap.shared_conflict {
        ctx.line("重试型号码: 不适用（当前 VID:PID 无需型号型号码分流，未发送查询）");
        "型号码不适用（当前 VID:PID 无需分流）".to_string()
    } else if !code_iface {
        ctx.line(&format!("重试型号码: 不适用（目标实例{missing_iface}）"));
        format!("型号码不适用（{missing_iface}）")
    } else {
        let method = if compx_identity {
            "CompX 0x10 身份查询，17/17 FF02:0002"
        } else if mchose_keyboard {
            "MCHOSE 0x0900 配对 PID，FF80:0001 64/64"
        } else {
            "会话帧 13 05 01，350ms×2/接口"
        };
        let mut last_code = None;
        for try_no in 1..=2 {
            if ctx.cancelled() || ctx.budget_left().is_zero() {
                break;
            }
            let code = discover::read_model_identity_for(
                &spec.vid,
                &spec.pid,
                &snap.resolved_instance,
            );
            ctx.line(&format!(
                "重试型号码 第 {try_no} 次（{method}）：{}",
                code.map(|value| format!("0x{value:04X}"))
                    .unwrap_or_else(|| "未读到（无有效应答/超时）".to_string())
            ));
            last_code = code;
            if code.is_some() {
                break;
            }
            if try_no == 1 && ctx.wait_for(Duration::from_millis(120)) != WaitEnd::Reached {
                break;
            }
        }
        match last_code {
            Some(code) => format!("身份码/型号码重试结果 0x{code:04X}"),
            None => "身份码/型号码重试 2 次仍未读到".to_string(),
        }
    };
    let detail = format!(
        "名称{}（产品串「{}」）；{}",
        if name_ok { "读取成功" } else { "读取失败" },
        if product.is_empty() { "（空）" } else { product },
        code_note
    );
    ctx.line(&format!("重试名称/型号码结果: {detail}"));
    (name_ok, detail)
}

fn run_hid_full(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    profile: &profiles::Profile,
    snap: &discover::TargetSnapshot,
    table: &HashMap<String, profiles::Profile>,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试（全量测试） ---");
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut last_outcome: Option<AttemptOutcome> = None;
    let mut io_attempt_no = 0u32;
    let mut phase = "遍历候选接口";
    let mut cancelled = false;
    let mut budget_hit = false;

    hid::clear_read_throttle_for(spec);
    ctx.line("节流: 已清除目标设备的逐设备读取间隔（仅内存态，不写配置）");
    ctx.stage(
        "throttle",
        StageStatus::Ok,
        "清除读取节流（仅本次测试）",
        "仅忽略目标设备的逐设备读取节流；不修改配置",
    );

    let before_fp = interface_fingerprint(snap);
    ctx.line(&format!(
        "重枚举基线: 全量 HID 接口 {} 个；目标实例接口 {} 个（接口列表指纹已记录，测试结束后重新枚举对比）",
        snap.total_hid_interfaces,
        before_fp.len()
    ));

    ctx.line("候选接口遍历（目标实例）:");
    for (index, row) in snap.interfaces.iter().enumerate() {
        ctx.line(&format!(
            "  接口 {}：usage 0x{:04X}:0x{:04X} · in/out/feat {}/{}/{} · {}",
            index + 1,
            row.usage_page,
            row.usage,
            row.in_len,
            row.out_len,
            row.feat_len,
            row.reason
        ));
    }
    let matched = snap.interfaces.iter().filter(|row| row.matched).count();
    let skipped = snap.interfaces.len() - matched;
    let total = snap.interfaces.len();
    let compact = snap
        .interfaces
        .iter()
        .enumerate()
        .map(|(index, row)| {
            format!(
                "接口{} {}",
                index + 1,
                if row.matched { "命中" } else { "跳过" }
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    ctx.stage(
        "candidates",
        StageStatus::Ok,
        "遍历候选接口",
        format!("目标实例 {total} 个接口：命中 {matched} / 跳过 {skipped} · {compact}（完整原因见日志）"),
    );

    let schedule = [300u64, 4200, 8200, 11800, 15200, 18600];
    let mut names_done = false;
    let mut passive_done = false;
    for (round_index, offset_ms) in schedule.iter().enumerate() {
        let round = round_index + 1;
        phase = "多轮采样等待";
        let target = ctx.start + Duration::from_millis(*offset_ms);
        match ctx.wait_until(target) {
            WaitEnd::Cancelled => {
                cancelled = true;
                break;
            }
            WaitEnd::Deadline => {
                budget_hit = true;
                break;
            }
            WaitEnd::Reached => {}
        }
        if ctx.budget_left().is_zero() {
            budget_hit = true;
            break;
        }
        phase = "多轮采样";
        ctx.stage(
            format!("round-{round}"),
            StageStatus::Wait,
            format!("多轮采样：第 {round}/6 轮"),
            "读取中（当前协议/目标接口，只读）…",
        );
        io_attempt_no += 1;
        let label = format!("多轮采样 第 {round}/6 轮");
        let cap = if profile.request.transport == profiles::Transport::Passive {
            None
        } else {
            Some(Duration::from_millis(1800))
        };
        let passive_wait = (profile.request.transport == profiles::Transport::Passive)
            .then_some(900u32);
        let outcome = run_hid_attempt(
            ctx,
            spec,
            profile,
            snap,
            io_attempt_no,
            &label,
            passive_wait,
            cap,
        );
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "状态时间线 多轮采样 第 {round}/6 轮（已用 {:.1} 秒）：{}",
            elapsed,
            outcome.full_detail()
        ));
        ctx.stage(
            format!("round-{round}"),
            if outcome.is_ok() {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            },
            format!("多轮采样：第 {round}/6 轮"),
            format!("{} · 已用 {:.1} 秒", outcome.full_detail(), elapsed),
        );
        outcomes.push(outcome.clone());
        last_outcome = Some(outcome);
        ctx.drain_marks();
        if ctx.cancelled() {
            cancelled = true;
            break;
        }

        if round == 1 && !names_done {
            names_done = true;
            phase = "重试名称/型号码";
            ctx.stage(
                "names",
                StageStatus::Wait,
                "重试名称 / 型号码",
                "重新枚举产品串并重试会话 ACK 型号码（只读）…",
            );
            io_attempt_no += 1;
            let (name_ok, detail) = run_names_model_retry(ctx, spec, snap, io_attempt_no);
            ctx.stage(
                "names",
                if name_ok {
                    StageStatus::Ok
                } else {
                    StageStatus::Fail
                },
                "重试名称 / 型号码",
                detail,
            );
            ctx.drain_marks();
            if ctx.cancelled() {
                cancelled = true;
                break;
            }
        }

        if round == 2 && !passive_done {
            passive_done = true;
            phase = "被动通道延长等待";
            let is_passive = profile.request.transport == profiles::Transport::Passive;
            let custom_elan = profile.id == "elan-000a-passive";
            if is_passive {
                ctx.stage(
                    "passive",
                    StageStatus::Wait,
                    "被动通道延长等待",
                    "延长被动监听等待窗口（只读，不写设备）…",
                );
                io_attempt_no += 1;
                let cap = ctx.budget_left();
                let wait_ms = cap.as_millis().min(4500) as u32;
                let outcome = run_hid_attempt(
                    ctx,
                    spec,
                    profile,
                    snap,
                    io_attempt_no,
                    "被动通道延长等待",
                    Some(wait_ms.max(1)),
                    Some(Duration::from_millis(u64::from(wait_ms.max(1)))),
                );
                ctx.line(&format!(
                    "被动通道延长等待结果: {}",
                    outcome.full_detail()
                ));
                ctx.stage(
                    "passive",
                    if outcome.is_ok() {
                        StageStatus::Ok
                    } else {
                        StageStatus::Fail
                    },
                    "被动通道延长等待",
                    format!("窗口 {wait_ms} ms · {} · 已用 {:.1} 秒", outcome.full_detail(), ctx.elapsed_s()),
                );
                outcomes.push(outcome.clone());
                last_outcome = Some(outcome);
            } else if custom_elan {
                ctx.line("被动通道延长等待: 专用被动读取器（elan-000a-passive）每轮已含最长 2.5 秒被动窗口，跳过额外延长");
                ctx.stage(
                    "passive",
                    StageStatus::Ok,
                    "被动通道延长等待",
                    "专用被动读取器每轮已含 2.5 秒窗口，跳过额外延长",
                );
            } else {
                ctx.line("被动通道延长等待: 目标协议为非被动通道，跳过");
                ctx.stage(
                    "passive",
                    StageStatus::Info,
                    "被动通道延长等待",
                    "目标协议非被动通道，跳过",
                );
            }
            ctx.drain_marks();
            if ctx.cancelled() {
                cancelled = true;
                break;
            }
        }
    }

    // Built-in template sweep (records results only, never saves a profile).
    if !cancelled && !ctx.cancelled() && !budget_hit {
        ctx.drain_marks();
        let all_ok = !outcomes.is_empty() && outcomes.iter().all(AttemptOutcome::is_ok);
        if all_ok && last_outcome.is_some() {
            ctx.line("内置模板试读: 跳过（当前协议已稳定读取电量，不再轮试其他内置模板）");
            ctx.stage(
                "templates",
                StageStatus::Ok,
                "内置模板试读：跳过",
                "当前协议已稳定读取电量，不再轮试其他内置模板",
            );
        } else if let Some(interface) = &snap.probe_interface {
            phase = "内置模板试读";
            ctx.stage(
                "templates",
                StageStatus::Wait,
                "内置模板试读",
                "按请求签名去重轮试现有内置模板（只读查询，仅记录，不保存协议）…",
            );
            io_attempt_no += 1;
            ctx.shared.borrow_mut().begin_attempt(io_attempt_no);
            ctx.set_deadline(ctx.op_deadline);
            ctx.line(&format!(
                "第 {io_attempt_no} 次尝试（内置模板试读）：目标接口 usage 0x{:04X}:0x{:04X}，仅记录结果，不保存协议",
                interface.dev.usage_page, interface.dev.usage
            ));
            let shared_for_cb = ctx.shared.clone();
            let ctx_for_cb = ctx;
            let sweep_deadline = ctx.op_deadline;
            let result = discover::sweep_builtin_templates(
                spec,
                &snap.resolved_instance,
                interface,
                table,
                &ctx.req.cancel,
                sweep_deadline,
                &mut |report| {
                    let line = format!(
                        "内置模板试读 {}（{}）: {} 请求 {} → {}；仅记录，不保存协议",
                        report.template_id,
                        report.template_label,
                        report.transport,
                        report.request,
                        report.outcome
                    );
                    ctx_for_cb.line(&line);
                    shared_for_cb.borrow().stage(
                        "templates",
                        if report.hit_level.is_some() {
                            StageStatus::Ok
                        } else {
                            StageStatus::Info
                        },
                        format!("内置模板试读：{}", report.template_id),
                        format!(
                            "{} · {} → {}（仅记录，不保存协议）",
                            report.template_label, report.request, report.outcome
                        ),
                    );
                },
            );
            let summary = format!(
                "内置模板试读汇总: 命中 {}/{} 组；因时间预算跳过 {} 组；被动模板 {} 组不参与主动请求轮试；仅记录，未保存任何协议",
                result.hits,
                result.groups_total,
                result.skipped_budget,
                result.skipped_passive
            );
            ctx.line(&summary);
            ctx.stage(
                "templates-sum",
                if result.hits > 0 {
                    StageStatus::Ok
                } else {
                    StageStatus::Info
                },
                format!(
                    "内置模板试读汇总：{}/{} 命中",
                    result.hits, result.groups_total
                ),
                format!(
                    "跳过超时 {} 组 · 被动模板 {} 组未参与 · 仅记录，未保存协议",
                    result.skipped_budget, result.skipped_passive
                ),
            );
        } else {
            ctx.line("内置模板试读: 跳过（无目标候选接口可用于试读）");
            ctx.stage(
                "templates",
                StageStatus::Info,
                "内置模板试读：跳过",
                "无目标候选接口可用于试读",
            );
        }
        ctx.drain_marks();
    }
    if ctx.cancelled() {
        cancelled = true;
    }

    // Before/after re-enumeration comparison.
    let renum_done = ctx.budget_left() >= Duration::from_millis(250);
    let after_all = if renum_done {
        hid::list_all_interfaces(false)
    } else {
        ctx.line("前后重枚举对比: 时间预算不足，跳过结束时重枚举（已保留测试前基线）");
        Vec::new()
    };
    let after_fp = interface_fingerprint_from(&after_all, spec, &snap.resolved_instance);
    let after_present = !after_fp.is_empty();
    if !cancelled && !renum_done {
        ctx.stage(
            "renum",
            StageStatus::Info,
            "前后重枚举对比：跳过",
            "结束时时间预算不足，未重新枚举",
        );
    } else if !cancelled {
        phase = "前后重枚举对比";
        ctx.line(&format!(
            "前后重枚举对比: 测试前全量 HID 接口 {} 个/目标实例 {} 个；测试后全量 {} 个/目标实例 {} 个；实例 {}；目标接口列表{}",
            snap.total_hid_interfaces,
            before_fp.len(),
            after_all.len(),
            after_fp.len(),
            if after_present { "仍在" } else { "消失（未枚举到）" },
            if before_fp == after_fp { "一致" } else { "发生变化" }
        ));
        let (status, title) = if !after_present {
            (StageStatus::Fail, "前后重枚举对比：目标实例消失")
        } else if before_fp == after_fp {
            (StageStatus::Ok, "前后重枚举对比：接口一致")
        } else {
            (StageStatus::Info, "前后重枚举对比：接口发生变化")
        };
        ctx.stage(
            "renum",
            status,
            title,
            format!(
                "接口数 {} → {}；全量 HID 接口 {} → {}；实例{}",
                before_fp.len(),
                after_fp.len(),
                snap.total_hid_interfaces,
                after_all.len(),
                if after_present { "仍在" } else { "未枚举到" }
            ),
        );
    }

    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试并操作设备；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    if budget_hit {
        ctx.line(&format!(
            "时间上限: 已达到测试预算（已用 {:.1} 秒 / 上限 {} 秒），停止后续阶段并写日志",
            ctx.elapsed_s(),
            ctx.req.mode.limit_ms() as f64 / 1000.0
        ));
    }
    let mut conclusion = conclusion_from_outcomes(&outcomes, true);
    if !conclusion.is_ok()
        && ctx.shared.borrow().marks_seen == 0
        && !conclusion.suggestion.is_empty()
    {
        conclusion.suggestion.push_str(
            "（测试期间未记录「我已操作设备」标记；如设备可能休眠，请先唤醒设备后用全量测试重试。）",
        );
    }
    if !after_present && conclusion.is_ok() {
        conclusion.where_line = "读取成功，但测试结束时目标实例已不在枚举中（可能被拔出/切换）".to_string();
        conclusion.suggestion = "测试结束前目标实例已消失；请确认设备/接收器连接稳定后再试。".to_string();
    }
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

// ---------------------------------------------------------------------------
// System channel branch
// ---------------------------------------------------------------------------

fn win32_error_name(code: u32) -> &'static str {
    match code {
        2 => "ERROR_FILE_NOT_FOUND",
        3 => "ERROR_PATH_NOT_FOUND",
        5 => "ERROR_ACCESS_DENIED",
        6 => "ERROR_INVALID_HANDLE",
        32 => "ERROR_SHARING_VIOLATION",
        33 => "ERROR_LOCK_VIOLATION",
        87 => "ERROR_INVALID_PARAMETER",
        _ => "",
    }
}

fn hidpp_where_text(report_len: u16, slot: u8, collection: &str, masked_path: &str) -> String {
    if collection.is_empty() {
        format!("{masked_path} · 槽位 {slot}（{}B）", report_len)
    } else {
        format!("{masked_path}（{collection} · 槽位 {slot}）")
    }
}

fn log_hidpp_probe(ctx: &Ctx<'_>, probe: &hidpp::HidppDiagProbe, label: &str) {
    let masked = diag::mask_path(&probe.path);
    let where_text = hidpp_where_text(
        probe.report_len,
        probe.slot,
        &probe.collection,
        &masked,
    );
    ctx.line(&format!("HID++ 探测（{label}）：目标接口在场 {where_text}"));
    match &probe.outcome {
        hidpp::HidppDiagOutcome::Reading { level, charging } => {
            ctx.line(&format!(
                "打开接口成功；写查询帧成功；收到匹配应答：电量 {level}%（充电={}）",
                if *charging { "是" } else { "否" }
            ));
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::OpenFailed { win32 }) => {
            let name = win32_error_name(*win32);
            let suffix = if name.is_empty() {
                String::new()
            } else {
                format!(" {name}")
            };
            ctx.line(&format!(
                "打开接口失败 · Win32 {win32}{suffix}（CreateFileW 读写失败，未发送任何查询帧）"
            ));
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::WriteFailed) => {
            ctx.line(&format!(
                "打开接口成功；写入查询帧失败（WriteFile 未写满 {} 字节），未等待应答",
                probe.report_len
            ));
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::ReadTimeout) => {
            ctx.line("打开接口成功；写查询帧成功；读应答超时（等待窗口内未收到匹配的 HID++ 应答）");
        }
        hidpp::HidppDiagOutcome::Unavailable { detail } => {
            ctx.line(&format!("未读到电量：{detail}"));
        }
        hidpp::HidppDiagOutcome::Offline { detail } => {
            ctx.line(&format!("离线：{detail}"));
        }
    }
}

fn hidpp_probe_stages(
    ctx: &Ctx<'_>,
    probe: &hidpp::HidppDiagProbe,
    prefix: &str,
    include_enum: bool,
) -> AttemptOutcome {
    let masked = diag::mask_path(&probe.path);
    let where_text = hidpp_where_text(
        probe.report_len,
        probe.slot,
        &probe.collection,
        &masked,
    );
    if include_enum {
        ctx.stage(
            format!("{prefix}-enum"),
            StageStatus::Ok,
            "枚举目标接口",
            format!("在场 · {where_text}"),
        );
    }
    match &probe.outcome {
        hidpp::HidppDiagOutcome::Offline { detail } => AttemptOutcome::fail(
            "设备快照",
            "目标未枚举到",
            detail.clone(),
            "请确认接收器/设备已连接并枚举到目标路径后重试。",
        ),
        hidpp::HidppDiagOutcome::Unavailable { detail } => {
            ctx.stage(
                format!("{prefix}-blocked"),
                StageStatus::Fail,
                "未读到电量",
                detail.clone(),
            );
            AttemptOutcome::fail(
                "目标接口",
                "不可读取",
                detail.clone(),
                "请确认目标接口属于罗技 HID++ FF00/FF43 集合，且未被其他程序占用后重试。",
            )
        }
        hidpp::HidppDiagOutcome::Reading { level, charging } => {
            ctx.stage(
                format!("{prefix}-open"),
                StageStatus::Ok,
                "打开接口（读写）",
                "成功",
            );
            ctx.stage(
                format!("{prefix}-write"),
                StageStatus::Ok,
                "写查询帧",
                format!("查询帧已写入（{}B）", probe.report_len),
            );
            ctx.stage(
                format!("{prefix}-read"),
                StageStatus::Ok,
                "读应答",
                format!(
                    "匹配应答 · 电量 {level}%{}",
                    if *charging { "（充电中）" } else { "" }
                ),
            );
            AttemptOutcome::ok(*level, *charging)
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::OpenFailed { win32 }) => {
            let name = win32_error_name(*win32);
            let suffix = if name.is_empty() {
                String::new()
            } else {
                format!(" {name}")
            };
            let detail = format!("CreateFileW 失败 · Win32 {win32}{suffix}");
            ctx.stage(
                format!("{prefix}-open"),
                StageStatus::Fail,
                format!("打开接口失败 · Win32 {win32}"),
                detail.clone(),
            );
            ctx.stage(
                format!("{prefix}-stop"),
                StageStatus::Info,
                "未继续",
                "打开失败，未发送任何查询帧（只读保护）",
            );
            AttemptOutcome::fail(
                "打开接口",
                format!("打开接口失败 · Win32 {win32}"),
                detail,
                "接口被其他程序占用，通常是罗技官方驱动（G HUB）。退出驱动后点「重新扫描」即可恢复电量显示。",
            )
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::WriteFailed) => {
            ctx.stage(
                format!("{prefix}-open"),
                StageStatus::Ok,
                "打开接口（读写）",
                "成功",
            );
            let detail = format!("WriteFile 未写满 {} 字节 · 已中止", probe.report_len);
            ctx.stage(
                format!("{prefix}-write"),
                StageStatus::Fail,
                "写查询帧失败",
                detail.clone(),
            );
            ctx.stage(
                format!("{prefix}-stop"),
                StageStatus::Info,
                "未继续",
                "写帧失败，未等待应答（只读保护）",
            );
            AttemptOutcome::fail(
                "写查询帧",
                "写查询帧失败",
                detail,
                "接口能打开但查询帧没写出去，不属于共享冲突；先点「重新扫描」，仍失败再用全量测试取证。",
            )
        }
        hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::ReadTimeout) => {
            ctx.stage(
                format!("{prefix}-open"),
                StageStatus::Ok,
                "打开接口（读写）",
                "成功",
            );
            ctx.stage(
                format!("{prefix}-write"),
                StageStatus::Ok,
                "写查询帧",
                format!("查询帧已写入（{}B）", probe.report_len),
            );
            let detail =
                "等待窗口内未收到匹配的 HID++ 应答（可能被官方驱动抢答，或该槽位没有设备）";
            ctx.stage(
                format!("{prefix}-read"),
                StageStatus::Fail,
                "读应答超时",
                detail,
            );
            AttemptOutcome::fail(
                "读应答",
                "读超时",
                detail,
                "接口可打开但没有应答，可能被官方驱动抢答，或该槽位没有设备；退出官方驱动后重新扫描，仍失败再用全量测试取证。",
            )
        }
    }
}

fn run_hidpp(ctx: &Ctx<'_>, spec: &DeviceSpec, start_stamp: &str) -> DiagResult {
    let target_key = Channel::Hidpp.key_masked(spec);
    let target_desc = format!("系统通道 {} 目标键 {}", Channel::Hidpp.label(), target_key);
    log_system_identity(ctx, spec, &Channel::Hidpp);
    let first = hidpp::diagnose_probe(&spec.instance);
    let online = !matches!(
        first.outcome,
        hidpp::HidppDiagOutcome::Offline { .. }
    );
    ctx.shared.borrow().send(ProgressEvent::Online(online));
    if let hidpp::HidppDiagOutcome::Offline { detail } = &first.outcome {
        ctx.line(&format!(
            "设备快照: 未枚举到目标（{detail}）；来源=仅配置记录/离线；未发送任何查询"
        ));
        ctx.stage(
            "snap",
            StageStatus::Fail,
            "设备快照：本次未枚举到目标",
            format!("{detail}；未发送查询"),
        );
        ctx.line("最终结论: 卡在设备快照（离线/仅配置记录），未发送查询");
        ctx.stage(
            "conclude",
            StageStatus::Fail,
            "最终结论：离线 / 仅配置记录",
            "请确认接收器/设备已连接且路径在场后重试；诊断不会转去测试其他设备。",
        );
        return ctx.finalize(
            start_stamp,
            &target_desc,
            FlowConclusion {
                cancelled: false,
                summary: "离线 / 仅配置记录".to_string(),
                where_line: format!("设备快照 · 目标未枚举到/仅配置记录：{detail}"),
                suggestion: "请确认接收器/设备已连接并枚举到目标路径#槽位后重试；诊断只匹配当前目标实例，不会测试其他设备。"
                    .to_string(),
            },
        );
    }
    let masked = diag::mask_path(&first.path);
    let where_text = hidpp_where_text(
        first.report_len,
        first.slot,
        &first.collection,
        &masked,
    );
    ctx.line(&format!(
        "设备快照: 罗技 HID++ 目标接口在场（{where_text}）；本次枚举在线"
    ));
    ctx.stage(
        "snap",
        StageStatus::Ok,
        "枚举目标接口",
        format!("在场 · {where_text}"),
    );
    let flow = if ctx.req.mode == DiagMode::Normal {
        run_hidpp_normal(ctx, spec, first)
    } else {
        run_hidpp_full(ctx, spec, first)
    };
    ctx.finalize(start_stamp, &target_desc, flow)
}

fn run_hidpp_normal(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    first_probe: hidpp::HidppDiagProbe,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试 ---");
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut cancelled = false;
    let mut phase = "普通测试读取";
    let mut next_probe = Some(first_probe);
    for attempt_no in 1..=2 {
        if attempt_no == 2 {
            if ctx.budget_left() < Duration::from_millis(250) {
                break;
            }
            if ctx.cancelled() {
                cancelled = true;
                break;
            }
            phase = "普通测试第二次读取";
            if ctx.wait_for(Duration::from_millis(120)) != WaitEnd::Reached {
                cancelled = ctx.cancelled();
                break;
            }
        }
        let label = if attempt_no == 1 {
            "普通测试读取"
        } else {
            "普通测试第二次读取"
        };
        let probe = next_probe
            .take()
            .unwrap_or_else(|| hidpp::diagnose_probe(&spec.instance));
        ctx.line(&format!(
            "第 {attempt_no} 次尝试（{label}）：罗技 HID++，目标键 {}",
            Channel::Hidpp.key_masked(spec)
        ));
        log_hidpp_probe(ctx, &probe, label);
        let outcome = hidpp_probe_stages(
            ctx,
            &probe,
            &format!("attempt-{attempt_no}"),
            attempt_no > 1,
        );
        let ok = outcome.is_ok();
        ctx.line(&format!(
            "第 {attempt_no} 次结果：{}；{}",
            outcome.summary(),
            outcome.full_detail()
        ));
        ctx.stage(
            format!("attempt-{attempt_no}-parse"),
            if ok {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            },
            if ok { "解析成功" } else { "解析结论" },
            outcome.full_detail(),
        );
        outcomes.push(outcome);
        ctx.drain_marks();
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
        if ok {
            break;
        }
    }
    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    let conclusion = conclusion_from_outcomes(&outcomes, false);
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

fn run_hidpp_full(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    first_probe: hidpp::HidppDiagProbe,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试（全量测试） ---");
    ctx.line("节流: 罗技 HID++ 系统通道不走 HID 逐设备读取节流（跳过；不写配置）");
    ctx.stage(
        "throttle",
        StageStatus::Info,
        "清除读取节流（仅本次测试）",
        "罗技 HID++ 通道无 HID 逐设备节流；无配置修改",
    );
    ctx.line(&format!(
        "重枚举基线（罗技 HID++）: 测试前目标{}",
        match &first_probe.outcome {
            hidpp::HidppDiagOutcome::Reading { .. } | hidpp::HidppDiagOutcome::Blocked(_) => {
                "接口在场，基线已记录"
            }
            _ => "未枚举到有效接口",
        }
    ));
    ctx.stage(
        "candidates",
        StageStatus::Info,
        "遍历候选接口",
        format!(
            "按目标稳定键 {} 定向查询（只读）",
            Channel::Hidpp.key_masked(spec)
        ),
    );
    let schedule = [300u64, 4200, 8200, 11800, 15200, 18600];
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut cancelled = false;
    let mut budget_hit = false;
    let mut phase = "多轮采样等待";
    let mut next_probe = Some(first_probe);
    for (round_index, offset_ms) in schedule.iter().enumerate() {
        let round = round_index + 1;
        phase = "多轮采样等待";
        match ctx.wait_until(ctx.start + Duration::from_millis(*offset_ms)) {
            WaitEnd::Cancelled => {
                cancelled = true;
                break;
            }
            WaitEnd::Deadline => {
                budget_hit = true;
                break;
            }
            WaitEnd::Reached => {}
        }
        if ctx.budget_left().is_zero() {
            budget_hit = true;
            break;
        }
        phase = "多轮采样";
        let probe = next_probe
            .take()
            .unwrap_or_else(|| hidpp::diagnose_probe(&spec.instance));
        ctx.line(&format!(
            "第 {round} 次尝试（多轮采样 第 {round}/6 轮）：罗技 HID++，目标键 {}",
            Channel::Hidpp.key_masked(spec)
        ));
        log_hidpp_probe(ctx, &probe, &format!("多轮采样 第 {round}/6 轮"));
        let outcome = hidpp_probe_stages(ctx, &probe, &format!("round-{round}"), round > 1);
        let ok = outcome.is_ok();
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "状态时间线 多轮采样 第 {round}/6 轮（已用 {:.1} 秒）：{}",
            elapsed,
            outcome.full_detail()
        ));
        ctx.stage(
            format!("round-{round}-parse"),
            if ok {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            },
            format!("第 {round}/6 轮结论"),
            format!("{} · 已用 {:.1} 秒", outcome.full_detail(), elapsed),
        );
        outcomes.push(outcome);
        ctx.drain_marks();
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
    }
    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    if budget_hit {
        ctx.line("时间预算用尽：停止后续采样，按已收集轮次给出结论");
    }
    let conclusion = conclusion_from_outcomes(&outcomes, true);
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

fn log_system_identity(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    channel: &Channel,
) {
    let mut shared = ctx.shared.borrow_mut();
    shared.section("");
    shared.section("--- 设备身份 ---");
    shared.section(&format!("目标设备: {}", ctx.req.label));
    shared.section(&format!("配置 id/key: {} / {}", spec.id, spec.key));
    let wired = if spec.wired_pid.trim().is_empty() {
        String::new()
    } else {
        format!("（有线 PID: {}）", spec.wired_pid.trim())
    };
    shared.section(&format!("VID:PID: {}:{}{wired}", spec.vid, spec.pid));
    shared.section(&format!("连接方式: {}", spec.link));
    shared.section(&format!("通道: {}", channel.label()));
    shared.section(&format!(
        "目标稳定键: {}（已脱敏；仅查询该目标）",
        channel.key_masked(spec)
    ));
    shared.section(&format!(
        "命中协议/通道: {}{}",
        if spec.profile.trim().is_empty() {
            "（空）"
        } else {
            spec.profile.trim()
        },
        if battery::is_audio(spec) {
            "（is_audio：profile=bt-audio，或旧配置空 profile + link=蓝牙 → Windows 蓝牙系统属性）"
        } else {
            ""
        }
    ));
    shared.section("候选型号/型号码/共享冲突: 不适用（系统通道，无 HID 协议/型号匹配）");
    shared.section("名称读取: 系统通道名称由系统 API/设备节点提供；无 HID 产品串可读");
    shared.section(&format!(
        "用户声明实际型号: {}",
        if ctx.req.actual_model.trim().is_empty() {
            "未提供"
        } else {
            ctx.req.actual_model.trim()
        }
    ));
    shared.section("");
    shared.section("--- 接口列表 ---");
    shared.section("（系统通道无 HID 接口列表；按稳定键定向读取目标通道，不向其他设备发送查询，不伪造收发帧）");
}

fn run_system(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    channel: Channel,
    start_stamp: &str,
) -> DiagResult {
    let target_key = channel.key_masked(spec);
    let target_desc = format!("系统通道 {} 目标键 {}", channel.label(), target_key);
    log_system_identity(ctx, spec, &channel);
    let probe = channel.probe(spec);
    let online = matches!(probe, TargetProbe::Present { .. });
    ctx.shared.borrow().send(ProgressEvent::Online(online));
    match &probe {
        TargetProbe::Offline { detail } => {
            ctx.line(&format!(
                "设备快照: 未枚举到目标（{}）；来源=仅配置记录/离线；未发送任何查询",
                detail
            ));
            ctx.stage(
                "snap",
                StageStatus::Fail,
                "设备快照：本次未枚举到目标",
                format!("{detail}；未发送查询"),
            );
            ctx.line("最终结论: 卡在设备快照（离线/仅配置记录），未发送查询");
            ctx.stage(
                "conclude",
                StageStatus::Fail,
                "最终结论：离线 / 仅配置记录",
                "请确认设备/系统通道在线后重试；诊断不会转去测试其他设备。",
            );
            return ctx.finalize(
                start_stamp,
                &target_desc,
                FlowConclusion {
                    cancelled: false,
                    summary: "离线 / 仅配置记录".to_string(),
                    where_line: format!("设备快照 · 目标未枚举到/缓存未命中：{detail}"),
                    suggestion: "请确认设备在线/已连接并处于系统通道枚举或后台轮询缓存中后重试；诊断只匹配当前目标稳定键。"
                        .to_string(),
                },
            );
        }
        TargetProbe::Present { detail, .. } => {
            ctx.line(&format!(
                "设备快照: 系统通道 API 枚举到目标（{}）；本次枚举在线",
                detail
            ));
            ctx.stage(
                "snap",
                StageStatus::Ok,
                "设备快照：系统通道目标在线",
                format!("{detail}"),
            );
        }
    }
    let flow = if ctx.req.mode == DiagMode::Normal {
        run_system_normal(ctx, spec, &channel, probe)
    } else {
        run_system_full(ctx, spec, &channel, probe)
    };
    ctx.finalize(start_stamp, &target_desc, flow)
}

fn log_system_probe_line(ctx: &Ctx<'_>, probe: &TargetProbe) {
    match probe {
        TargetProbe::Offline { detail } => {
            ctx.line(&format!("系统通道 API 返回: 未枚举到目标（{detail}）"));
        }
        TargetProbe::Present { detail, result } => {
            let result_text = match result {
                Ok(Some((level, charging))) => format!(
                    "返回电量 {level}%（充电={}）",
                    if *charging { "是" } else { "否" }
                ),
                Ok(None) => "API 成功返回但无有效电量".to_string(),
                Err(reason) => format!("API 错误：{reason}"),
            };
            ctx.line(&format!("系统通道 API 返回: {result_text}；详情：{detail}"));
        }
    }
}

fn run_system_normal(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    channel: &Channel,
    first_probe: TargetProbe,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试 ---");
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut cancelled = false;
    let mut phase = "普通测试读取";
    let mut current_probe = first_probe;
    for attempt_no in 1..=2 {
        if attempt_no == 2 {
            if ctx.budget_left() < Duration::from_millis(250) {
                break;
            }
            if ctx.cancelled() {
                cancelled = true;
                break;
            }
            phase = "普通测试第二次读取";
            if ctx.wait_for(Duration::from_millis(120)) != WaitEnd::Reached {
                cancelled = ctx.cancelled();
                break;
            }
            current_probe = channel.probe(spec);
        }
        ctx.drain_marks();
        ctx.line(&format!(
            "第 {attempt_no} 次尝试（{}）：系统通道 {}，目标键 {}",
            if attempt_no == 1 {
                "普通测试读取"
            } else {
                "普通测试第二次读取"
            },
            channel.label(),
            channel.key_masked(spec)
        ));
        log_system_probe_line(ctx, &current_probe);
        let outcome = outcome_from_present_probe(&current_probe, channel);
        ctx.line(&format!(
            "第 {attempt_no} 次结果：{}；{}",
            outcome.summary(),
            outcome.full_detail()
        ));
        ctx.stage(
            format!("attempt-{attempt_no}-api"),
            if outcome.is_ok() {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            },
            format!("系统通道 API 查询（第 {attempt_no} 次）"),
            match &current_probe {
                TargetProbe::Present { detail, .. } => {
                    format!("{} · {}", outcome.full_detail(), detail)
                }
                TargetProbe::Offline { detail } => detail.clone(),
            },
        );
        outcomes.push(outcome);
        if outcomes.last().is_some_and(AttemptOutcome::is_ok) {
            break;
        }
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
    }
    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试并操作设备；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    let conclusion = conclusion_from_outcomes(&outcomes, false);
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

fn run_system_full(
    ctx: &Ctx<'_>,
    spec: &DeviceSpec,
    channel: &Channel,
    first_probe: TargetProbe,
) -> FlowConclusion {
    ctx.line("--- 逐次尝试（全量测试） ---");
    let mut outcomes: Vec<AttemptOutcome> = Vec::new();
    let mut io_attempt_no = 0u32;
    let mut phase = "清除读取节流";
    let mut cancelled = false;
    let mut budget_hit = false;
    hid::clear_read_throttle_for(spec);
    ctx.line("节流: 系统通道不走 HID 逐设备读取节流（跳过；不写配置）");
    ctx.stage(
        "throttle",
        StageStatus::Info,
        "清除读取节流（仅本次测试）",
        "系统通道无 HID 逐设备节流；无配置修改",
    );
    ctx.line(&format!(
        "重枚举基线（系统通道）: 测试前目标{}",
        match &first_probe {
            TargetProbe::Present { .. } => "在线/API 可用，基线已记录",
            TargetProbe::Offline { .. } => "未枚举到",
        }
    ));
    ctx.stage(
        "candidates",
        StageStatus::Info,
        "遍历候选接口",
        "系统通道无 HID 接口列表，按目标稳定键定向查询",
    );

    let schedule = [300u64, 4200, 8200, 11800, 15200, 18600];
    let mut names_done = false;
    let mut passive_done = false;
    for (round_index, offset_ms) in schedule.iter().enumerate() {
        let round = round_index + 1;
        phase = "多轮采样等待";
        let target = ctx.start + Duration::from_millis(*offset_ms);
        match ctx.wait_until(target) {
            WaitEnd::Cancelled => {
                cancelled = true;
                break;
            }
            WaitEnd::Deadline => {
                budget_hit = true;
                break;
            }
            WaitEnd::Reached => {}
        }
        if ctx.budget_left().is_zero() {
            budget_hit = true;
            break;
        }
        phase = "多轮采样";
        ctx.stage(
            format!("round-{round}"),
            StageStatus::Wait,
            format!("多轮采样：第 {round}/6 轮"),
            "系统通道 API 读取中（只读）…",
        );
        io_attempt_no += 1;
        ctx.line(&format!(
            "第 {} 次尝试（多轮采样 第 {round}/6 轮）：系统通道 {}，目标键 {}",
            io_attempt_no,
            channel.label(),
            channel.key_masked(spec)
        ));
        let probe = channel.probe(spec);
        log_system_probe_line(ctx, &probe);
        let outcome = outcome_from_present_probe(&probe, channel);
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "状态时间线 多轮采样 第 {round}/6 轮（已用 {:.1} 秒）：{}",
            elapsed,
            outcome.full_detail()
        ));
        ctx.stage(
            format!("round-{round}"),
            if outcome.is_ok() {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            },
            format!("多轮采样：第 {round}/6 轮"),
            format!("{} · 已用 {:.1} 秒", outcome.full_detail(), elapsed),
        );
        outcomes.push(outcome);
        ctx.drain_marks();
        if ctx.cancelled() {
            cancelled = true;
            break;
        }
        if round == 1 && !names_done {
            names_done = true;
            phase = "重试名称/型号码";
            let detail = match &probe {
                TargetProbe::Present { detail, .. } => detail.clone(),
                TargetProbe::Offline { detail } => detail.clone(),
            };
            let line = format!(
                "重试名称/型号码: 系统通道名称/电量由系统 API 返回（{detail}）；型号码不适用（非 HID 协议），跳过"
            );
            ctx.line(&line);
            ctx.stage(
                "names",
                StageStatus::Info,
                "重试名称 / 型号码：系统通道不适用",
                detail,
            );
        }
        if round == 2 && !passive_done {
            passive_done = true;
            phase = "被动通道延长等待";
            if channel.is_cache_channel() {
                let last_ok = outcomes.last().is_some_and(AttemptOutcome::is_ok);
                if last_ok {
                    ctx.line("被动通道延长等待: 当前缓存已返回有效电量，无需延长等待");
                    ctx.stage(
                        "passive",
                        StageStatus::Ok,
                        "被动通道延长等待",
                        "后台缓存已返回有效电量，无需延长等待",
                    );
                } else {
                    ctx.stage(
                        "passive",
                        StageStatus::Wait,
                        "被动通道延长等待",
                        "延长等待后台缓存/系统通道刷新（只读）…",
                    );
                    let start_wait = Instant::now();
                    let mut found: Option<AttemptOutcome> = None;
                    let mut checks = 0u32;
                    loop {
                        let wait_end = ctx.wait_for(Duration::from_millis(400));
                        if wait_end != WaitEnd::Reached {
                            cancelled = wait_end == WaitEnd::Cancelled || ctx.cancelled();
                            if wait_end == WaitEnd::Deadline {
                                budget_hit = true;
                            }
                            break;
                        }
                        if start_wait.elapsed() >= Duration::from_millis(4000)
                            || ctx.budget_left() < Duration::from_millis(150)
                        {
                            break;
                        }
                        checks += 1;
                        io_attempt_no += 1;
                        ctx.line(&format!(
                            "第 {} 次尝试（被动通道延长等待 第 {checks} 次探测）：系统通道 {}",
                            io_attempt_no,
                            channel.label()
                        ));
                        let probe = channel.probe(spec);
                        log_system_probe_line(ctx, &probe);
                        let outcome = outcome_from_present_probe(&probe, channel);
                        if outcome.is_ok() {
                            found = Some(outcome);
                            break;
                        }
                    }
                    match found {
                        Some(outcome) => {
                            ctx.line(&format!(
                                "被动通道延长等待结果: 命中：{}",
                                outcome.full_detail()
                            ));
                            ctx.stage(
                                "passive",
                                StageStatus::Ok,
                                "被动通道延长等待",
                                format!("等待 {:.1} 秒后命中：{}", start_wait.elapsed().as_secs_f64(), outcome.full_detail()),
                            );
                            outcomes.push(outcome);
                        }
                        None => {
                            ctx.line(&format!(
                                "被动通道延长等待结果: {:.1} 秒内仍无有效电量（{} 次探测）",
                                start_wait.elapsed().as_secs_f64(),
                                checks
                            ));
                            ctx.stage(
                                "passive",
                                StageStatus::Fail,
                                "被动通道延长等待",
                                format!(
                                    "延长等待 {:.1} 秒仍无有效电量（后台轮询/缓存未刷新）",
                                    start_wait.elapsed().as_secs_f64()
                                ),
                            );
                        }
                    }
                }
            } else {
                ctx.line("被动通道延长等待: 目标系统通道非被动缓存通道，跳过");
                ctx.stage(
                    "passive",
                    StageStatus::Info,
                    "被动通道延长等待",
                    "目标系统通道非被动缓存通道，跳过",
                );
            }
            ctx.drain_marks();
            if cancelled || ctx.cancelled() {
                cancelled = true;
                break;
            }
        }
    }

    if !cancelled && !ctx.cancelled() && !budget_hit {
        phase = "内置模板试读";
        ctx.line("内置模板试读: 非 HID 主动协议/通道，跳过（不适用）");
        ctx.stage(
            "templates",
            StageStatus::Info,
            "内置模板试读：跳过",
            "系统通道不适用 HID 内置模板试读",
        );
    }

    if !cancelled {
        phase = "前后重枚举对比";
        if ctx.budget_left() < Duration::from_millis(150) {
            ctx.line("前后重枚举对比（系统通道）: 时间预算不足，跳过结束时探测（已保留测试前基线）");
            ctx.stage(
                "renum",
                StageStatus::Info,
                "前后重枚举对比：跳过",
                "结束时时间预算不足，未重新探测",
            );
        } else {
            let final_probe = channel.probe(spec);
            let before_text = match &first_probe {
                TargetProbe::Present { .. } => "目标在线/API 可用",
                TargetProbe::Offline { .. } => "未枚举到",
            };
            let after_text = match &final_probe {
                TargetProbe::Present {
                    result: Ok(Some((level, _))),
                    ..
                } => {
                    format!("目标在线，API 返回 {level}%")
                }
                TargetProbe::Present { .. } => "目标在线，API 未返回有效电量".to_string(),
                TargetProbe::Offline { detail } => {
                    if detail.is_empty() {
                        "未枚举到".to_string()
                    } else {
                        "未枚举到/缓存未命中".to_string()
                    }
                }
            };
            ctx.line(&format!(
                "前后重枚举对比（系统通道）: 测试前 {before_text}；测试后 {after_text}"
            ));
            let status = if matches!(final_probe, TargetProbe::Present { .. }) {
                StageStatus::Ok
            } else {
                StageStatus::Fail
            };
            ctx.stage(
                "renum",
                status,
                "前后重枚举对比（系统通道）",
                format!("测试前 {before_text} → 测试后 {after_text}"),
            );
        }
    }

    if cancelled || ctx.cancelled() {
        let elapsed = ctx.elapsed_s();
        ctx.line(&format!(
            "[已取消] 用户在已用 {:.1} 秒取消测试（当前阶段：{phase}）",
            elapsed
        ));
        ctx.stage(
            "cancelled",
            StageStatus::Wait,
            "已取消测试",
            format!("用户取消于 已用 {:.1} 秒（当前阶段：{phase}）；保留部分日志", elapsed),
        );
        return FlowConclusion {
            cancelled: true,
            summary: "已取消（部分日志）".to_string(),
            where_line: format!("已取消于「{phase}」"),
            suggestion: "可在方便时重新测试并操作设备；已保留取消前的全部尝试记录。".to_string(),
        };
    }
    if budget_hit {
        ctx.line(&format!(
            "时间上限: 已达到测试预算（已用 {:.1} 秒 / 上限 {} 秒），停止后续阶段并写日志",
            ctx.elapsed_s(),
            ctx.req.mode.limit_ms() as f64 / 1000.0
        ));
    }
    let mut conclusion = conclusion_from_outcomes(&outcomes, true);
    if !conclusion.is_ok()
        && ctx.shared.borrow().marks_seen == 0
        && !conclusion.suggestion.is_empty()
    {
        conclusion.suggestion.push_str(
            "（测试期间未记录「我已操作设备」标记；如设备可能休眠，请先唤醒设备后用全量测试重试。）",
        );
    }
    ctx.line(&format!("最终结论: {}", conclusion.summary));
    ctx.stage(
        "conclude",
        if conclusion.is_ok() {
            StageStatus::Ok
        } else {
            StageStatus::Fail
        },
        format!("最终结论：{}", conclusion.summary),
        format!("{}；{}", conclusion.where_line, conclusion.suggestion),
    );
    conclusion
}

fn interface_fingerprint(
    snap: &discover::TargetSnapshot,
) -> Vec<(String, u16, u16, u16, u16, u16)> {
    let mut rows: Vec<_> = snap
        .interfaces
        .iter()
        .map(|row| {
            (
                row.path.clone(),
                row.usage_page,
                row.usage,
                row.in_len,
                row.out_len,
                row.feat_len,
            )
        })
        .collect();
    rows.sort();
    rows
}

fn interface_fingerprint_from(
    all: &[hid::HidInterfaceInfo],
    spec: &DeviceSpec,
    resolved_instance: &str,
) -> Vec<(String, u16, u16, u16, u16, u16)> {
    let vid = spec.vid.trim().to_ascii_uppercase();
    let pid = spec.pid.trim().to_ascii_uppercase();
    let wired = spec.wired_pid.trim().to_ascii_uppercase();
    let mut rows: Vec<_> = all
        .iter()
        .filter(|info| {
            info.dev.vid.eq_ignore_ascii_case(&vid)
                && (info.dev.pid.eq_ignore_ascii_case(&pid)
                    || (!wired.is_empty() && info.dev.pid.eq_ignore_ascii_case(&wired)))
                && info
                    .dev
                    .instance
                    .eq_ignore_ascii_case(resolved_instance)
        })
        .map(|info| {
            (
                info.dev.path.clone(),
                info.dev.usage_page,
                info.dev.usage,
                info.in_len,
                info.out_len,
                info.feat_len,
            )
        })
        .collect();
    rows.sort();
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn spec_serial_offline() -> DeviceSpec {
        DeviceSpec {
            id: "offline-diag".to_string(),
            key: "offline-diag".to_string(),
            label: "测试离线串口耳机".to_string(),
            vid: "0000".to_string(),
            pid: "0000".to_string(),
            wired_vid: String::new(),
            wired_pid: String::new(),
            wired_match: String::new(),
            wireless_vid: String::new(),
            wireless_pid: String::new(),
            bt_match: String::new(),
            profile: serial::PROFILE_ID.to_string(),
            link: serial::LINK.to_string(),
            bt_addr: String::new(),
            color: "blue".to_string(),
            colors: Default::default(),
            icon: "headset".to_string(),
            model: String::new(),
            instance: r"\\?\usb#vid_0000&pid_0000#offline-test#{e0d1e0e0-0000-0000-0000-000000000000}".to_string(),
        }
    }

    #[test]
    fn user_claim_requires_known_display_or_product_match() {
        assert!(!user_claim_matches("", "", "飞智黑武士4Pro游戏手柄"));
        assert!(!user_claim_matches("", "X98", "前行者 EWEADN X98 Pro"));
        assert!(user_claim_matches(
            "前行者 EWEADN X98 Pro 键盘",
            "X98",
            "前行者 EWEADN X98 Pro"
        ));
        assert!(user_claim_matches("", "X98 Pro Receiver", "x98 pro"));
        assert!(!user_claim_matches(
            "狼蛛 AULA HERO 68 Air 键盘",
            "X98",
            "前行者 EWEADN X98 Pro"
        ));
        assert!(user_claim_matches(
            "狼蛛 AULA G7 Pro 耳机",
            "AULA-G7Pro",
            "狼蛛 G7pro"
        ));
        assert!(user_claim_matches(
            "艾泰克 ATK A9 NK 鼠标",
            "NK mouse NANO dongle",
            "ATK A9"
        ));
    }

    #[test]
    fn bounded_log_never_exceeds_one_mb_and_marks_truncation() {
        let mut body = BoundedBody::new();
        for index in 0..80_000 {
            body.line(&format!("line {index} 012345678901234567890123456789"));
        }
        let (text, truncated) = compose_log(&["header".to_string()], &body, &["closing".to_string()]);
        assert!(text.len() <= MAX_LOG_BYTES);
        assert!(truncated);
        assert!(text.contains("已截断"));
    }

    #[test]
    fn offline_system_channel_writes_named_log_and_result() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-diag-test-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        run(DiagRequest {
            spec: spec_serial_offline(),
            label: "测试离线串口耳机".to_string(),
            mode: DiagMode::Normal,
            actual_model: "QCY H3 Pro".to_string(),
            log_dir: dir.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            marks: Arc::new(Mutex::new(DiagMarks::default())),
            tx,
        });
        let mut finished = None;
        let mut stages = Vec::new();
        while let Ok(event) = rx.try_recv() {
            match event {
                ProgressEvent::Stage(stage) => stages.push(stage),
                ProgressEvent::Finished(result) => finished = Some(result),
                _ => {}
            }
        }
        let result = finished.expect("finished event");
        assert_eq!(result.mode, DiagMode::Normal);
        assert!(result.elapsed_ms <= DiagMode::Normal.limit_ms() + 150);
        assert!(result.error.is_none());
        assert_eq!(
            result.log_path.as_deref(),
            Some(dir.join("diag-normal-测试离线串口耳机.txt").as_path())
        );
        assert!(result.log_size > 0 && result.log_size <= MAX_LOG_BYTES as u64);
        let text = std::fs::read_to_string(dir.join("diag-normal-测试离线串口耳机.txt")).unwrap();
        for needle in [
            "VXE 设备诊断日志",
            "设备诊断功能除设备信息及当前电脑环境外，全程脱敏，无个人信息，全程本地运行",
            "测试模式: 普通测试（上限 3 秒）",
            "用户声明实际型号: QCY H3 Pro",
            "离线 / 仅配置记录",
            "日志大小:",
            "--- 边界与预算 ---",
            "（日志结束）",
        ] {
            assert!(text.contains(needle), "missing {needle:?}\n{text}");
        }
        assert!(!text.contains("格式版本"));
        assert!(!text.contains("程序版本"));
        assert!(!text.contains("日志大小:            B"), "size slot must be filled");
        assert!(stages.iter().any(|stage| stage.id == "conclude"));
        // Named log is overwritten on the next run.
        std::fs::write(dir.join("diag-normal-测试离线串口耳机.txt"), "old").unwrap();
        let (tx, rx) = mpsc::channel();
        run(DiagRequest {
            spec: spec_serial_offline(),
            label: "测试离线串口耳机".to_string(),
            mode: DiagMode::Normal,
            actual_model: String::new(),
            log_dir: dir.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            marks: Arc::new(Mutex::new(DiagMarks::default())),
            tx,
        });
        let overwritten =
            std::fs::read_to_string(dir.join("diag-normal-测试离线串口耳机.txt")).unwrap();
        assert!(overwritten.contains("VXE 设备诊断日志"));
        assert!(!overwritten.starts_with("old"));
        let _ = rx.try_recv();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn log_write_failure_reports_error_without_log_path() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("vxe-diag-nowrite-{stamp}"));
        std::fs::create_dir_all(&dir).unwrap();
        let blocker = dir.join("blocked");
        std::fs::write(&blocker, b"not a directory").unwrap();
        let (tx, rx) = mpsc::channel();
        run(DiagRequest {
            spec: spec_serial_offline(),
            label: "测试离线串口耳机".to_string(),
            mode: DiagMode::Normal,
            actual_model: String::new(),
            log_dir: blocker.clone(),
            cancel: Arc::new(AtomicBool::new(false)),
            marks: Arc::new(Mutex::new(DiagMarks::default())),
            tx,
        });
        let mut finished = None;
        while let Ok(event) = rx.try_recv() {
            if let ProgressEvent::Finished(result) = event {
                finished = Some(result);
            }
        }
        let result = finished.expect("finished event");
        assert!(result.log_path.is_none());
        assert_eq!(result.log_size, 0);
        let error = result.error.expect("write error");
        assert!(error.contains("写入日志失败"), "{error}");
        assert!(result.summary.contains("离线 / 仅配置记录"));
        assert!(!blocker.join("diag-normal-测试离线串口耳机.txt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn log_file_name_appends_sanitized_device_name() {
        assert_eq!(
            log_file_name(DiagMode::Normal, "威界 VXE R1 鼠标"),
            "diag-normal-威界_VXE_R1_鼠标.txt"
        );
        assert_eq!(
            log_file_name(DiagMode::Full, "ATK: N9/Pro?"),
            "diag-full-ATK_N9_Pro.txt"
        );
        assert_eq!(
            log_file_name(DiagMode::Normal, "  多  空格  "),
            "diag-normal-多_空格.txt"
        );
        assert_eq!(log_file_name(DiagMode::Normal, "???"), "diag-normal.txt");
        assert_eq!(log_file_name(DiagMode::Full, ""), "diag-full.txt");
    }

    #[test]
    fn hidpp_open_failure_stages_and_log_show_win32_code() {
        let (tx, rx) = mpsc::channel();
        let shared = Rc::new(RefCell::new(Shared {
            body: BoundedBody::new(),
            attempt_no: 0,
            attempt: AttemptStats::default(),
            marks_seen: 0,
            observed_frames: 0,
            emit_io_stages: true,
            tx,
        }));
        let req = DiagRequest {
            spec: spec_serial_offline(),
            label: "罗技 Logitech GPW5 雪豹 鼠标".to_string(),
            mode: DiagMode::Normal,
            actual_model: String::new(),
            log_dir: std::env::temp_dir(),
            cancel: Arc::new(AtomicBool::new(false)),
            marks: Arc::new(Mutex::new(DiagMarks::default())),
            tx: mpsc::channel().0,
        };
        let ctx = Ctx {
            req: &req,
            start: Instant::now(),
            op_deadline: Instant::now() + Duration::from_secs(3),
            shared: shared.clone(),
        };
        let probe = hidpp::HidppDiagProbe {
            path: r"\\?\hid#vid_046d&pid_c54d&mi_02&col02#8&1a2b3c&0&0000".to_string(),
            collection: "FF00:0002 · 20B".to_string(),
            report_len: 20,
            slot: 1,
            outcome: hidpp::HidppDiagOutcome::Blocked(hidpp::BlockedReason::OpenFailed {
                win32: 32,
            }),
        };
        log_hidpp_probe(&ctx, &probe, "普通测试读取");
        let outcome = hidpp_probe_stages(&ctx, &probe, "attempt-1", false);
        assert_eq!(outcome.summary(), "卡在打开接口（打开接口失败 · Win32 32）");
        assert!(outcome.full_detail().contains("CreateFileW 失败 · Win32 32 ERROR_SHARING_VIOLATION"));
        let failure = outcome.failure.expect("failure");
        assert!(failure.suggestion.contains("G HUB"));
        let log = shared.borrow().body.text.clone();
        assert!(log.contains("打开接口失败 · Win32 32 ERROR_SHARING_VIOLATION"), "{log}");
        assert!(log.contains("未发送任何查询帧"), "{log}");
        let stages: Vec<DiagStage> = rx
            .try_iter()
            .filter_map(|event| match event {
                ProgressEvent::Stage(stage) => Some(stage),
                _ => None,
            })
            .collect();
        let open = stages.iter().find(|stage| stage.id == "attempt-1-open").expect("open stage");
        assert_eq!(open.status, StageStatus::Fail);
        assert_eq!(open.title, "打开接口失败 · Win32 32");
        assert!(open.detail.contains("CreateFileW 失败 · Win32 32 ERROR_SHARING_VIOLATION"));
        assert!(stages.iter().any(|stage| stage.id == "attempt-1-stop" && stage.title == "未继续"));
    }

    #[test]
    fn hid_outcome_no_io_reports_interface_gap() {
        let (table, _) = profiles::load(&[]);
        let profile = &table["vxe-v3-nk"];
        let outcome = outcome_from_hid(
            &ReadResult {
                state: BatteryState::Error,
                level: None,
                charging: false,
            },
            &AttemptStats::default(),
            profile,
        );
        let failure = outcome.failure.expect("failure");
        assert_eq!(failure.layer, "接口列表");
        assert_eq!(failure.category, "未进入接口读取");
    }

    #[test]
    fn refused_nuphy_reply_points_to_dongle_limitation() {
        let (table, _) = profiles::load(&[]);
        let profile = &table["nuphy-io"];
        let mut stats = AttemptStats::default();
        stats.read_replies = 2;
        stats.parse_rejects = 1;
        stats.last_reject = Some(
            "接收器拒绝读取（回包 AA 04/05 FF，无数据）：NuPhy Air V3 在 U1 接收器 19F5:2620 上不提供电量"
                .to_string(),
        );
        let outcome = outcome_from_hid(
            &ReadResult {
                state: BatteryState::Sleep,
                level: None,
                charging: false,
            },
            &stats,
            profile,
        );
        let failure = outcome.failure.expect("failure");
        assert_eq!(failure.category, "回包被拒：接收器拒绝读取");
        assert!(failure.suggestion.contains("不提供电量"), "{}", failure.suggestion);
        assert!(!failure.suggestion.contains("协议匹配错误"));
    }

    #[test]
    fn conclusions_cover_ok_mixed_and_failure() {
        let ok = AttemptOutcome::ok(86, false);
        let fail = AttemptOutcome::fail("等待回包", "无回包/超时", "窗口无回包", "操作设备后重试");
        let all_ok = conclusion_from_outcomes(&[ok.clone(), ok.clone()], true);
        assert!(all_ok.is_ok());
        assert!(all_ok.summary.starts_with("读取正常（电量 86%）"));
        assert!(all_ok.where_line.contains("多轮采样一致"));
        let failed = conclusion_from_outcomes(&[fail.clone(), fail.clone()], false);
        assert!(!failed.is_ok());
        assert!(failed.summary.contains("卡在等待回包"));
        let mixed = conclusion_from_outcomes(&[ok, fail.clone()], false);
        assert!(!mixed.is_ok());
        assert!(mixed.summary.contains("1 次成功"));
    }
}
