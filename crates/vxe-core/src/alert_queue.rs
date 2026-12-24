//! 提醒队列：容量 3、同设备合并、串行展示。
//!
//! 队列语义：
//! - 入队：同设备先移除再入队，超过 3 台丢最旧；
//! - 展示：展示期间 `alert_showing` 保护，播完 5850 ms 再取下一台。
//!
//! 载荷统一是 `serde_json::Value`（旧 `AlertPayload` 的序列化形状），
//! 队列本身不知道窗口/线程，只维护顺序与展示标志。

use std::collections::VecDeque;

use serde_json::Value;

pub use crate::surface::AlertPositionMode;

/// 队列上限（旧 `while queue.len() > 3 { pop_front(); }`）。
pub const ALERT_QUEUE_CAP: usize = 3;
/// 单条提醒的完整展示时长（播完提示音后等待 5850 ms）。
pub const ALERT_DISPLAY_MS: u64 = 5850;

/// 队列项：载荷 + 用于同设备合并的设备 id。
#[derive(Clone, Debug, PartialEq)]
pub struct QueuedAlert {
    pub device_id: String,
    pub payload: Value,
}

/// 串行提醒队列。
///
/// `showing` 对应旧 `AppState.alert_showing`：一条提醒正在展示（含其 5850 ms
/// 时间线）时为 `true`；队列空了以后再由 [`AlertQueue::pop_next`] 复位。
#[derive(Clone, Debug, Default)]
pub struct AlertQueue {
    items: VecDeque<QueuedAlert>,
    showing: bool,
}

impl AlertQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// 入队一条提醒，返回「现在是否应立即展示（旧 `!alert_showing.swap(true)`）」。
    ///
    /// 同设备旧项会被替换并移到队尾；队列超过 3 台时丢最旧的一台。
    /// 调用方在返回 `true` 后应立刻 [`AlertQueue::pop_next`] 取首条并展示。
    pub fn push(&mut self, payload: Value, device_id: impl Into<String>) -> bool {
        let device_id = device_id.into();
        self.items.retain(|item| item.device_id != device_id);
        self.items.push_back(QueuedAlert { device_id, payload });
        while self.items.len() > ALERT_QUEUE_CAP {
            self.items.pop_front();
        }
        if self.showing {
            false
        } else {
            self.showing = true;
            true
        }
    }

    /// 取下一条待展示载荷。
    ///
    /// 展示中队列为空时返回 `None` 并复位 `showing`（旧线程 `pop_front` 为空后
    /// 关闭 `alert_showing` 并收起窗口）。未进入展示状态时不会弹空队列。
    pub fn pop_next(&mut self) -> Option<Value> {
        if !self.showing {
            return None;
        }
        match self.items.pop_front() {
            Some(item) => Some(item.payload),
            None => {
                self.showing = false;
                None
            }
        }
    }

    /// 显式标记进入展示状态（例如恢复/调试时先占位再消费队列）。
    pub fn mark_showing(&mut self) {
        self.showing = true;
    }

    /// 队列里还有多少条（不含正在展示的那条）。
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// 是否有提醒正在展示（旧 `alert_showing`）。
    #[cfg(test)]
    pub fn is_showing(&self) -> bool {
        self.showing
    }

    /// 清空队列并复位展示标志（退出/配置重置）。
    pub fn clear(&mut self) {
        self.items.clear();
        self.showing = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn payload(device: &str) -> Value {
        json!({"device": device, "battery": 15, "color": null})
    }

    #[test]
    fn cap_keeps_last_three() {
        let mut queue = AlertQueue::new();
        // 先占用当前展示位，后续 push 都进入等待队列
        assert!(queue.push(payload("current"), "current"));
        assert_eq!(queue.pop_next(), Some(payload("current")));
        assert!(queue.is_showing(), "最后一条展示期间仍算 showing");

        assert!(!queue.push(payload("a"), "a"));
        assert!(!queue.push(payload("b"), "b"));
        assert!(!queue.push(payload("c"), "c"));
        assert_eq!(queue.len(), 3);
        // 第 4 台不同设备 → 丢最旧的 a
        assert!(!queue.push(payload("d"), "d"));
        assert_eq!(queue.len(), 3);

        assert_eq!(queue.pop_next(), Some(payload("b")));
        assert_eq!(queue.pop_next(), Some(payload("c")));
        assert_eq!(queue.pop_next(), Some(payload("d")));
        assert_eq!(queue.pop_next(), None);
        assert!(!queue.is_showing());
    }

    #[test]
    fn same_device_replaces_and_moves_to_back() {
        let mut queue = AlertQueue::new();
        assert!(queue.push(payload("show"), "show"));
        assert_eq!(queue.pop_next(), Some(payload("show")));

        assert!(!queue.push(payload("a"), "a"));
        assert!(!queue.push(payload("b"), "b"));
        // 再次入队同设备 a：旧项被替换并移到 b 后面
        assert!(!queue.push(payload("a2"), "a"));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.pop_next(), Some(payload("b")));
        assert_eq!(queue.pop_next(), Some(payload("a2")));
        assert_eq!(queue.pop_next(), None);
    }

    #[test]
    fn pop_order_is_fifo() {
        let mut queue = AlertQueue::new();
        assert!(queue.push(payload("first"), "first"));
        // 展示第一条
        assert_eq!(queue.pop_next(), Some(payload("first")));
        // 展示期间陆续到达
        assert!(!queue.push(payload("second"), "second"));
        assert!(!queue.push(payload("third"), "third"));
        assert_eq!(queue.pop_next(), Some(payload("second")));
        assert_eq!(queue.pop_next(), Some(payload("third")));
        assert_eq!(queue.pop_next(), None);
    }

    #[test]
    fn showing_flag_lifecycle() {
        let mut queue = AlertQueue::new();
        assert!(!queue.is_showing());
        // 空队列不应弹出，也不会误置 showing
        assert_eq!(queue.pop_next(), None);
        assert!(!queue.is_showing());

        // 空闲时首条入队立即开始展示
        assert!(queue.push(payload("a"), "a"));
        assert!(queue.is_showing());
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.pop_next(), Some(payload("a")));
        assert!(queue.is_showing(), "展示中的最后一条尚未结束");

        // 展示期间入队不抢展示位
        assert!(!queue.push(payload("b"), "b"));
        assert!(queue.is_showing());

        // 队列空后再取 → 复位 showing
        assert_eq!(queue.pop_next(), Some(payload("b")));
        assert!(queue.is_showing());
        assert_eq!(queue.pop_next(), None);
        assert!(!queue.is_showing());

        // mark_showing / clear
        queue.mark_showing();
        assert!(queue.is_showing());
        assert!(!queue.push(payload("c"), "c"), "已展示中");
        queue.clear();
        assert!(!queue.is_showing());
        assert!(queue.is_empty());
    }

    #[test]
    fn position_mode_helper_is_exposed() {
        assert_eq!(AlertPositionMode::default(), AlertPositionMode::Passive);
        assert_ne!(AlertPositionMode::Passive, AlertPositionMode::Position);
    }
}
