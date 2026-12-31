//! 应用事件总线。核心层发布，UI 层订阅。

use std::sync::{Arc, Mutex};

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

/// 登录会话数和本次运行的累计字节。进度快照可能重发，只有完成事件入账。
#[derive(Clone, Copy, Debug, Default)]
pub struct ServerTotals {
    pub connections: i32,
    pub bytes_in: u64,
    pub bytes_out: u64,
}

impl ServerTotals {
    fn record(&mut self, event: &AppEvent) {
        match event {
            AppEvent::Login { ok: true, .. } => {
                self.connections = self.connections.saturating_add(1)
            }
            AppEvent::Logout { .. } => self.connections = (self.connections - 1).max(0),
            AppEvent::ServerState {
                state: ServerState::Stopped | ServerState::Error(_),
                ..
            } => self.connections = 0,
            AppEvent::TransferCompleted {
                direction, bytes, ..
            } => match direction {
                Direction::Upload => self.bytes_in = self.bytes_in.saturating_add(*bytes),
                Direction::Download => self.bytes_out = self.bytes_out.saturating_add(*bytes),
            },
            _ => {}
        }
    }
}

/// 线程安全的事件总线。克隆开销很小（内部是 Arc 的 broadcast sender）。
#[derive(Clone)]
pub struct EventBus {
    tx: Arc<broadcast::Sender<AppEvent>>,
    totals: Arc<Mutex<ServerTotals>>,
}

impl EventBus {
    pub fn new(capacity: usize) -> Self {
        let (tx, _) = broadcast::channel(capacity);
        Self {
            tx: Arc::new(tx),
            totals: Arc::default(),
        }
    }

    pub fn totals(&self) -> ServerTotals {
        *self.totals.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn publish(&self, event: AppEvent) {
        // 在广播前累计，慢订阅端丢失事件也不会导致计数永久偏差。
        self.totals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(&event);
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

    #[test]
    fn totals_survive_a_slow_subscriber_and_count_completed_bytes_once() {
        let bus = EventBus::new(2);
        let mut slow = bus.subscribe();
        bus.publish(AppEvent::Connect {
            ip: "127.0.0.1".into(),
        });
        bus.publish(AppEvent::Login {
            user: "a".into(),
            ip: String::new(),
            ok: false,
        });
        assert_eq!(bus.totals().connections, 0);
        bus.publish(AppEvent::Login {
            user: "a".into(),
            ip: String::new(),
            ok: true,
        });
        for transferred in [4, 10] {
            bus.publish(AppEvent::TransferProgress(TransferProgress {
                id: 1,
                direction: Direction::Upload,
                file: "test".into(),
                transferred,
                total: 10,
                speed_bps: 2.0,
            }));
        }
        bus.publish(AppEvent::TransferCompleted {
            direction: Direction::Upload,
            file: "test".into(),
            bytes: 10,
            user: "a".into(),
        });
        assert!(matches!(
            slow.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        let totals = bus.clone().totals();
        assert_eq!(
            (totals.connections, totals.bytes_in, totals.bytes_out),
            (1, 10, 0)
        );
        bus.publish(AppEvent::ServerState {
            state: ServerState::Stopped,
            message: String::new(),
        });
        bus.publish(AppEvent::Logout { user: "a".into() });
        assert_eq!(bus.totals().connections, 0);
        assert_eq!(bus.totals().bytes_in, 10);
    }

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
