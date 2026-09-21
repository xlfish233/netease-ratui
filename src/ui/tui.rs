// TUI 子模块
mod event_loop;
mod guard;
mod header;
mod keyboard;
mod layout;
mod login_view;
mod lyrics_view;
mod menu;
mod mouse;
mod overlays;
mod panels;
mod player_status;
mod playlists_view;
mod search_view;
mod settings_view;
mod styles;
mod toast;
mod utils;
mod views;
mod widgets;

use crate::app::AppSnapshot;
use crate::messages::app::{AppCommand, AppEvent};
use std::io;
use tokio::sync::mpsc;
use tokio::sync::watch;

/// 主 TUI 入口点 - 从 main.rs 调用
pub async fn run_tui(
    app: AppSnapshot,
    tx: mpsc::Sender<AppCommand>,
    rx: mpsc::Receiver<AppEvent>,
    state_rx: watch::Receiver<AppSnapshot>,
) -> io::Result<()> {
    event_loop::run_tui_internal(app, tx, rx, state_rx).await
}
