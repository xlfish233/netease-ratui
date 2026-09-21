use super::guard::TuiGuard;
use super::keyboard::handle_key;
use super::mouse::handle_mouse;
use super::views::draw_ui;
use crate::app::{AppSnapshot, Toast};
use crate::messages::app::{AppCommand, AppEvent};
use crossterm::event::{self, Event};
use ratatui::{Terminal, backend::CrosstermBackend};
use std::io;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::sync::watch;

pub(super) async fn run_tui_internal(
    mut app: AppSnapshot,
    tx: mpsc::Sender<AppCommand>,
    mut rx: mpsc::Receiver<AppEvent>,
    mut state_rx: watch::Receiver<AppSnapshot>,
) -> io::Result<()> {
    let _guard = TuiGuard::enter()?;
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = Terminal::new(backend)?;

    let _ = tx.send(AppCommand::Bootstrap).await;

    let tick_rate = Duration::from_millis(200);
    let mut last_tick = Instant::now();

    loop {
        while let Ok(evt) = rx.try_recv() {
            match evt {
                AppEvent::Toast(s) => {
                    app.toast = Some(Toast::info(s));
                }
                AppEvent::Error(e) => {
                    app.toast = Some(Toast::error(format!("错误: {e}")));
                }
            }
        }

        // 状态快照走 watch（最新者胜）：非阻塞取最新一帧，多帧更新自动合并；
        // 渲染慢只丢帧，不会经通道反压卡住 reducer 循环
        if state_rx.has_changed().unwrap_or(false) {
            app = state_rx.borrow_and_update().clone();
        }

        // 检查 Toast 是否过期
        if let Some(toast) = &app.toast
            && toast.is_expired()
        {
            app.toast = None;
        }

        terminal.draw(|f| draw_ui(f, &app))?;

        let timeout = tick_rate.saturating_sub(last_tick.elapsed());
        if event::poll(timeout)? {
            match event::read()? {
                Event::Key(key) if handle_key(&app, key, &tx).await => {
                    break;
                }
                Event::Key(_) => {}
                Event::Mouse(mouse) => {
                    handle_mouse(&app, mouse, &tx).await;
                }
                _ => {}
            }
        }

        if last_tick.elapsed() >= tick_rate {
            last_tick = Instant::now();
        }
    }

    Ok(())
}
