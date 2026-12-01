//! FTP Studio 核心逻辑：配置、服务端、客户端、传输队列与事件总线。
//!
//! 与 UI 完全解耦，UI 层只订阅 [`events::AppEvent`]。

pub mod client;
pub mod config;
pub mod events;
pub mod server;

pub use client::{RemoteProfile, RemoteEntry};
pub use config::AppConfig;
pub use events::{AppEvent, EventBus};
pub use server::FtpServer;
