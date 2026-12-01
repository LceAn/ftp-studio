//! 应用事件总线。核心层发布，UI 层订阅。

use std::sync::Arc;

use tokio::sync::broadcast;

/// 服务端/服务器状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerState {
    Stopped,
    Running,
    Error(String),
}

#[derive(Debug, Clone)]
pub struct TransferProgress {
    pub id: u64,
    pub direction: Direction,
    pub file: String,
    pub transferred: u64,
    pub total: u64,
    pub speed_bps: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Upload,
    Download,
}

#[derive(Debug, Clone)]
pub enum AppEvent {
    ServerState {
        state: ServerState,
        message: String,
    },
    Connect {
        ip: String,
    },
    Disconnect {
        ip: String,
    },
    Login {
        user: String,
        ip: String,
        ok: bool,
    },
    Logout {
        user: String,
    },
    /// 一次传输完成（libunftp 只在完成后给事件，没有中间进度）。
    TransferCompleted {
        direction: Direction,
        file: String,
        bytes: u64,
        user: String,
    },
    TransferProgress(TransferProgress),
    TransferDone {
        id: u64,
        file: String,
        ok: bool,
        error: Option<String>,
    },
    Log {
        level: LogLevel,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

/// 线程安全的事件总线。克隆开销很小（内部是 Arc 的 broadcast sender）。
#[derive(Clone)]
pub struct EventBus {
    tx: Arc<broadcast::Sender<AppEvent>>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self { tx: Arc::new(tx) }
    }

    pub fn publish(&self, event: AppEvent) {
        // 无订阅者时 send 会返回 Err，属正常情况，忽略。
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<AppEvent> {
        self.tx.subscribe()
    }

    pub fn log(&self, level: LogLevel, message: impl Into<String>) {
        self.publish(AppEvent::Log {
            level,
            message: message.into(),
        });
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new(256)
    }
}

impl std::fmt::Debug for EventBus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EventBus")
            .field("subscribers", &self.tx.receiver_count())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn publishes_to_subscribers() {
        let bus = EventBus::new(8);
        let mut rx = bus.subscribe();
        bus.publish(AppEvent::Connect {
            ip: "10.0.0.1".into(),
        });
        match rx.recv().await.unwrap() {
            AppEvent::Connect { ip } => assert_eq!(ip, "10.0.0.1"),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[tokio::test]
    async fn multiple_subscribers_each_receive() {
        let bus = EventBus::new(8);
        let mut a = bus.subscribe();
        let mut b = bus.subscribe();
        bus.log(LogLevel::Info, "hello");
        assert!(a.recv().await.is_ok());
        assert!(b.recv().await.is_ok());
    }
}
