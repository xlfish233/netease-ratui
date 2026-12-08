use super::header::tab_title;
use super::player_status::footer_progress_line;
use super::utils::{canvas_rect, is_unauth_login_page};
use crate::app::{AppSnapshot, AppViewSnapshot, PlaylistMode, View, tab_configs};
use crate::messages::app::AppCommand;
use crossterm::{
    event::{MouseButton, MouseEvent, MouseEventKind},
    terminal,
};
use ratatui::layout::Rect;
use std::time::Instant;
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthStr;

/// Layout constants matching layout.rs
const HEADER_HEIGHT: u16 = 3;
const FOOTER_HEIGHT: u16 = 3;
const TOAST_HEIGHT: u16 = 3;
const LEFT_WIDTH: u16 = 24;
const CENTER_WIDTH: u16 = 58;
/// 列表块上下边框总行数：视图 List 均带 `Block::default().borders(Borders::ALL)`，
/// 面板高减去此值即列表可视行数。
const LIST_BORDER_HEIGHT: u16 = 2;

/// Double-click time window in milliseconds.
const DOUBLE_CLICK_WINDOW_MS: u64 = 500;

/// Which body panel was clicked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Panel {
    Left,
    Center,
    #[allow(dead_code)]
    Right,
}

/// Tracks the last click for double-click detection.
#[derive(Debug, Clone)]
struct LastClick {
    panel: Panel,
    item_index: usize,
    timestamp: Instant,
}

/// Double-click detector: maintains last click state and determines
/// whether the current click constitutes a double-click on the same item.
#[derive(Debug, Clone, Default)]
pub(crate) struct DoubleClickDetector {
    last_click: Option<LastClick>,
}

impl DoubleClickDetector {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Check if this click is a double-click on the same item.
    /// Returns `true` if it's a double-click, `false` if it's a single click.
    /// Updates internal state with the current click.
    fn check_and_update(&mut self, panel: Panel, item_index: usize) -> bool {
        let now = Instant::now();
        let is_double = self.last_click.as_ref().is_some_and(|lc| {
            lc.panel == panel
                && lc.item_index == item_index
                && lc.timestamp.elapsed().as_millis() <= DOUBLE_CLICK_WINDOW_MS as u128
        });
        self.last_click = Some(LastClick {
            panel,
            item_index,
            timestamp: now,
        });
        is_double
    }

    /// Invalidate the last click (e.g., when panel changes or non-LeftDown event).
    fn invalidate(&mut self) {
        self.last_click = None;
    }
}

// Thread-local double-click detector shared across mouse events.
thread_local! {
    static DOUBLE_CLICK: std::cell::RefCell<DoubleClickDetector> = std::cell::RefCell::new(DoubleClickDetector::new());
}

pub(super) async fn handle_mouse(
    app: &AppSnapshot,
    mouse: MouseEvent,
    tx: &mpsc::Sender<AppCommand>,
) {
    if app.help_visible {
        return;
    }
    let Ok((cols, rows)) = terminal::size() else {
        return;
    };
    let Some(canvas) = canvas_rect(Rect {
        x: 0,
        y: 0,
        width: cols,
        height: rows,
    }) else {
        return;
    };

    handle_mouse_with_canvas(app, mouse, &canvas, tx).await;
}

/// Core mouse handling logic, separated for testability.
/// Takes a pre-computed canvas rect so tests don't need terminal::size().
async fn handle_mouse_with_canvas(
    app: &AppSnapshot,
    mouse: MouseEvent,
    canvas: &Rect,
    tx: &mpsc::Sender<AppCommand>,
) {
    // Help overlay blocks all mouse events
    if app.help_visible {
        return;
    }

    // Menu overlay blocks all mouse events; swallowed clicks must not
    // bridge a double-click across the menu either.
    if app.menu_visible {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        return;
    }

    if mouse.column < canvas.x
        || mouse.row < canvas.y
        || mouse.column >= canvas.x + canvas.width
        || mouse.row >= canvas.y + canvas.height
    {
        return;
    }

    let column = mouse.column - canvas.x;
    let row = mouse.row - canvas.y;

    // Handle scroll events for volume control (anywhere in canvas)
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            let _ = tx.send(AppCommand::PlayerVolumeUp).await;
            return;
        }
        MouseEventKind::ScrollDown => {
            let _ = tx.send(AppCommand::PlayerVolumeDown).await;
            return;
        }
        MouseEventKind::Down(MouseButton::Left) => {}
        _ => return,
    }

    if is_unauth_login_page(app) {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        return;
    }

    // Tabs row (row 0 within header)
    if row == 0 {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        if let Some(tab_index) = calculate_tab_index(app, column) {
            let _ = tx.send(AppCommand::TabTo { index: tab_index }).await;
        }
        return;
    }

    // Footer area: last FOOTER_HEIGHT rows
    let footer_start = canvas.height.saturating_sub(FOOTER_HEIGHT);
    if row >= footer_start {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        // Progress bar seek: footer 行与 canvas 同 x 起点，column 即 footer 行内列，
        // 映射到渲染出的进度条格子区间上（与 draw_footer 共用同一几何计算）
        if app.player.can_seek() {
            let (_, bar_start, bar_end) = footer_progress_line(&app.player);
            let ratio = seek_ratio(column, bar_start, bar_end);
            let target_ms = (ratio * app.player.play_total_ms.unwrap() as f64).round() as u64;
            let _ = tx
                .send(AppCommand::PlayerSeekAbsoluteMs { ms: target_ms })
                .await;
        }
        return;
    }

    // Body area: rows after header, before footer+toast
    let body_start = HEADER_HEIGHT;
    let body_end = canvas.height.saturating_sub(FOOTER_HEIGHT + TOAST_HEIGHT);
    if row < body_start || row >= body_end {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        return;
    }

    // 左/中面板均占满 body 高，列表可视行数 = body 高 − 列表块上下边框
    // （与 layout.rs split_canvas 的 body 高、视图 List 的 Borders::ALL 同源）
    let list_visible_height =
        ((body_end - body_start) as usize).saturating_sub(LIST_BORDER_HEIGHT as usize);

    // Determine which body panel was clicked
    if column < LEFT_WIDTH {
        // Left panel click
        handle_left_panel_click(app, row - body_start, list_visible_height, tx).await;
    } else if column < LEFT_WIDTH + CENTER_WIDTH {
        // Center panel click
        handle_center_panel_click(app, row - body_start, list_visible_height, tx).await;
    } else {
        // Right panel: no list click action, invalidate double-click
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
    }
}

/// 复刻 ratatui List 渲染的滚动偏移公式（get_items_bounds）。
/// 视图每帧新建 ListState（offset 从 0 起）、列表项均为单行、未设置 scroll_padding，
/// 因此偏移是确定性的：
/// - 选中项已在可视区内（selected + 1 <= visible_height）→ 不滚动，offset = 0；
/// - 否则窗口下滑使选中项贴底 → offset = selected + 1 - visible_height；
/// - 条目数不超过可视高 → 选中项必然在屏内 → offset = 0。
///   selected 超出条目范围时按最后一项计（与视图 select 前的 clamp 一致）。
fn visible_offset(selected: usize, item_count: usize, visible_height: usize) -> usize {
    if item_count == 0 || visible_height == 0 {
        return 0;
    }
    let selected = selected.min(item_count - 1);
    (selected + 1).saturating_sub(visible_height)
}

/// Calculate list item index from a mouse row within a panel.
/// Accounts for the border (top border = 1 row) and the list scroll offset
/// (the top visible row may not be item 0 once the selection scrolled).
/// Returns None if the row is outside the list content area.
fn row_to_item_index(row_in_panel: u16, item_count: usize, offset: usize) -> Option<usize> {
    // Border offset: top border = 1 row
    let content_row = row_in_panel as usize;
    if content_row == 0 {
        return None; // Top border
    }
    // Subtract top border, add scroll offset
    let index = content_row - 1 + offset;
    if index < item_count {
        Some(index)
    } else {
        None
    }
}

async fn handle_left_panel_click(
    app: &AppSnapshot,
    row: u16,
    visible_height: usize,
    tx: &mpsc::Sender<AppCommand>,
) {
    if app.view == View::Playlists
        && let AppViewSnapshot::Playlists(state) = &app.view_state
    {
        let count = state.playlists.len();
        // 视图每帧新建 ListState，ratatui 会按选中项滚动窗口，
        // 可见首行条目号 = visible_offset(...)，行号换算需加上该偏移
        let offset = visible_offset(state.playlists_selected, count, visible_height);
        if let Some(index) = row_to_item_index(row, count, offset) {
            let is_double =
                DOUBLE_CLICK.with(|dc| dc.borrow_mut().check_and_update(Panel::Left, index));
            if is_double {
                let _ = tx.send(AppCommand::PlaylistsOpenSelected).await;
            } else {
                let _ = tx.send(AppCommand::PlaylistsMoveTo { index }).await;
            }
        } else {
            DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        }
    } else {
        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
    }
}

async fn handle_center_panel_click(
    app: &AppSnapshot,
    row: u16,
    visible_height: usize,
    tx: &mpsc::Sender<AppCommand>,
) {
    match (&app.view, &app.view_state) {
        (View::Playlists, AppViewSnapshot::Playlists(state)) => {
            match state.playlist_mode {
                PlaylistMode::Tracks => {
                    let count = state.playlist_tracks.len();
                    // 与左面板同理：行号换算加上 ratatui 的滚动偏移
                    let offset =
                        visible_offset(state.playlist_tracks_selected, count, visible_height);
                    if let Some(index) = row_to_item_index(row, count, offset) {
                        let is_double = DOUBLE_CLICK
                            .with(|dc| dc.borrow_mut().check_and_update(Panel::Center, index));
                        if is_double {
                            let _ = tx.send(AppCommand::PlaylistTracksPlaySelected).await;
                        } else {
                            let _ = tx.send(AppCommand::PlaylistTracksMoveTo { index }).await;
                        }
                    } else {
                        DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
                    }
                }
                PlaylistMode::List => {
                    // In List mode, center panel shows playlist detail (not a list)
                    DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
                }
            }
        }
        (View::Search, AppViewSnapshot::Search(state)) => {
            let count = state.search_results.len();
            // 与左面板同理：行号换算加上 ratatui 的滚动偏移
            let offset = visible_offset(state.search_selected, count, visible_height);
            if let Some(index) = row_to_item_index(row, count, offset) {
                let is_double =
                    DOUBLE_CLICK.with(|dc| dc.borrow_mut().check_and_update(Panel::Center, index));
                if is_double {
                    let _ = tx.send(AppCommand::SearchPlaySelected).await;
                } else {
                    let _ = tx.send(AppCommand::SearchMoveTo { index }).await;
                }
            } else {
                DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
            }
        }
        _ => {
            DOUBLE_CLICK.with(|dc| dc.borrow_mut().invalidate());
        }
    }
}

pub(super) fn calculate_tab_index(app: &AppSnapshot, column: u16) -> Option<usize> {
    let configs = tab_configs(app.logged_in);

    const DIVIDER_WIDTH: u16 = 1;
    const PADDING_LEFT_WIDTH: u16 = 1;
    const PADDING_RIGHT_WIDTH: u16 = 1;

    let mut x = 0u16;

    for (i, cfg) in configs.iter().enumerate() {
        // 与 header.rs 渲染共用同一标题串（含 [FN] 后缀）量宽，
        // 避免命中区间比可见 tab 窄导致的错位/死区
        let title_width = tab_title(cfg.title, i).width() as u16;
        let divider_width = if i < configs.len() - 1 {
            DIVIDER_WIDTH
        } else {
            0
        };

        let tab_start = x;
        let tab_end = x
            .saturating_add(PADDING_LEFT_WIDTH)
            .saturating_add(title_width)
            .saturating_add(PADDING_RIGHT_WIDTH);

        if column >= tab_start && column < tab_end {
            return Some(i);
        }

        x = tab_end.saturating_add(divider_width);
    }

    None
}

/// 将点击列映射到进度条格子区间 `[bar_start, bar_end)` 内的比例。
/// 区间左侧（前缀区）clamp 到 0.0，区间右侧 clamp 到 1.0。
fn seek_ratio(column: u16, bar_start: usize, bar_end: usize) -> f64 {
    let span = bar_end.saturating_sub(bar_start);
    if span == 0 {
        return 0.0;
    }
    let pos = (column as isize - bar_start as isize).clamp(0, span as isize);
    pos as f64 / span as f64
}

/// Calculate canvas-local coordinates for testing.
/// Given a canvas origin (canvas_x, canvas_y), returns a MouseEvent
/// positioned at the specified (local_col, local_row) within the canvas.
#[cfg(test)]
fn make_mouse_event(local_col: u16, local_row: u16, canvas_x: u16, canvas_y: u16) -> MouseEvent {
    MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: canvas_x + local_col,
        row: canvas_y + local_row,
        modifiers: crossterm::event::KeyModifiers::NONE,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, Song};
    use crate::audio_worker::{AudioBufferState, AudioStreamHint};
    use crate::domain::model::Playlist;
    use crate::ui::tui::utils::{MIN_CANVAS_HEIGHT, MIN_CANVAS_WIDTH};
    use std::sync::Arc;

    fn song(id: i64, name: &str, artists: &str) -> Song {
        Song {
            id,
            name: name.to_owned(),
            artists: artists.to_owned(),
            duration_ms: None,
        }
    }

    /// Helper: create a test canvas at origin (0, 0) with minimum dimensions.
    fn test_canvas() -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: MIN_CANVAS_WIDTH,
            height: MIN_CANVAS_HEIGHT,
        }
    }

    /// Helper: run handle_mouse with the test canvas
    async fn run_mouse(app: &AppSnapshot, mouse: MouseEvent, tx: &mpsc::Sender<AppCommand>) {
        // Reset double-click state before each test for isolation
        DOUBLE_CLICK.with(|dc| *dc.borrow_mut() = DoubleClickDetector::new());
        let canvas = test_canvas();
        handle_mouse_with_canvas(app, mouse, &canvas, tx).await;
    }

    /// Helper: run handle_mouse without resetting double-click state (for double-click tests)
    async fn run_mouse_keep_dc(
        app: &AppSnapshot,
        mouse: MouseEvent,
        tx: &mpsc::Sender<AppCommand>,
    ) {
        let canvas = test_canvas();
        handle_mouse_with_canvas(app, mouse, &canvas, tx).await;
    }

    /// Helper: reset double-click detector state
    fn reset_dc() {
        DOUBLE_CLICK.with(|dc| *dc.borrow_mut() = DoubleClickDetector::new());
    }

    /// VAL-MOUSE-001: 左键单击歌单列表项选中
    #[tokio::test]
    async fn click_playlist_list_selects_item() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlists = Arc::new(vec![
            Playlist {
                id: 1,
                name: "我喜欢的音乐".to_owned(),
                track_count: 100,
                special_type: 5,
            },
            Playlist {
                id: 2,
                name: "歌单B".to_owned(),
                track_count: 50,
                special_type: 0,
            },
            Playlist {
                id: 3,
                name: "歌单C".to_owned(),
                track_count: 30,
                special_type: 0,
            },
        ]);
        app.playlists_selected = 0;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on left panel (col 0-23), row in body
        // Body starts at row 3 (HEADER_HEIGHT)
        // Within panel, row 0 = top border, row 1 = item 0, row 2 = item 1, row 3 = item 2
        let mouse = make_mouse_event(5, HEADER_HEIGHT + 3, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlaylistsMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsMoveTo { index } if index == 2),
            "期望 PlaylistsMoveTo {{ index: 2 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// VAL-MOUSE-002: 左键单击歌曲列表项选中
    #[tokio::test]
    async fn click_playlist_tracks_selects_item() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ui_focus: crate::app::UiFocus::BodyCenter,
            ..Default::default()
        };
        app.playlist_mode = PlaylistMode::Tracks;
        app.playlist_tracks = Arc::new(vec![
            song(1, "Song A", "Artist A"),
            song(2, "Song B", "Artist B"),
            song(3, "Song C", "Artist C"),
            song(4, "Song D", "Artist D"),
        ]);
        app.playlist_tracks_selected = 0;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on center panel (col 24+), row within body
        // Body starts at row 3, center panel starts at col 24
        // Within panel, row 0 = top border, row 1 = item 0, row 2 = item 1, ...
        // Click on item 3 (Song D): row = HEADER_HEIGHT + 4 = 7
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 4, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlaylistTracksMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistTracksMoveTo { index } if index == 3),
            "期望 PlaylistTracksMoveTo {{ index: 3 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// VAL-MOUSE-003: 左键单击搜索结果选中
    #[tokio::test]
    async fn click_search_result_selects_item() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![
            song(1, "Result A", "Artist A"),
            song(2, "Result B", "Artist B"),
            song(3, "Result C", "Artist C"),
        ]);
        app.search_selected = 0;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on center panel, item index 1 (Result B)
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 2, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 SearchMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 1),
            "期望 SearchMoveTo {{ index: 1 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// Click on top border row should not select any item
    #[tokio::test]
    async fn click_on_border_row_does_not_select() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on the top border row (row 0 within panel = row HEADER_HEIGHT in canvas)
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "点击边框行不应发送命令");
    }

    /// Click below the last item should not select
    #[tokio::test]
    async fn click_below_items_does_not_select() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click 5 rows below body_start (only 1 item, so row 1+5 = way past items)
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 6, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "点击列表底部之外不应发送命令");
    }

    /// Click on right panel should not trigger any list selection
    #[tokio::test]
    async fn click_right_panel_does_not_select() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on right panel (col >= LEFT_WIDTH + CENTER_WIDTH)
        let mouse = make_mouse_event(LEFT_WIDTH + CENTER_WIDTH + 5, HEADER_HEIGHT + 1, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "右侧面板点击不应发送命令");
    }

    /// Click in footer area without a playing song should not trigger anything
    #[tokio::test]
    async fn click_footer_does_not_trigger() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Footer starts at canvas.height - FOOTER_HEIGHT = 29 - 3 = 26
        let mouse = make_mouse_event(LEFT_WIDTH + 10, MIN_CANVAS_HEIGHT - FOOTER_HEIGHT, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "无播放时页脚区域点击不应发送命令");
    }

    /// Empty list should not trigger selection
    #[tokio::test]
    async fn click_empty_list_does_not_select() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "空列表点击不应发送命令");
    }

    /// Playlists List mode center panel click should not trigger (it shows detail, not a list)
    #[tokio::test]
    async fn click_playlists_list_mode_center_does_not_select() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlist_mode = PlaylistMode::List;
        app.playlists = Arc::new(vec![Playlist {
            id: 1,
            name: "test".to_owned(),
            track_count: 10,
            special_type: 0,
        }]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(
            rx.try_recv().is_err(),
            "歌单列表模式下中间面板点击不应发送命令"
        );
    }

    // ==================== Double-click tests ====================

    /// VAL-MOUSE-004: 双击歌曲列表项触发播放
    #[tokio::test]
    async fn double_click_playlist_tracks_plays_selected() {
        reset_dc();

        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlist_mode = PlaylistMode::Tracks;
        app.playlist_tracks = Arc::new(vec![
            song(1, "Song A", "Artist A"),
            song(2, "Song B", "Artist B"),
            song(3, "Song C", "Artist C"),
        ]);
        let snapshot = AppSnapshot::from_app(&app);

        // First click: selects item 1 (Song B) — row 2 within panel (row 0 = border, row 1 = item 0, row 2 = item 1)
        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);
        let mouse1 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 2, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;

        let cmd = rx.try_recv().expect("第一次点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistTracksMoveTo { index } if index == 1),
            "第一次点击应发送 PlaylistTracksMoveTo {{ index: 1 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "第一次点击不应发送其他命令");

        // Second click on same item: triggers play
        let mouse2 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 2, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;

        let cmd = rx.try_recv().expect("双击应发送播放命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistTracksPlaySelected),
            "双击应发送 PlaylistTracksPlaySelected，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "双击不应发送其他命令");
    }

    /// VAL-MOUSE-005: 双击搜索结果触发播放
    #[tokio::test]
    async fn double_click_search_result_plays_selected() {
        reset_dc();

        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![
            song(1, "Result A", "Artist A"),
            song(2, "Result B", "Artist B"),
            song(3, "Result C", "Artist C"),
        ]);
        let snapshot = AppSnapshot::from_app(&app);

        // First click: selects item 2 (Result C)
        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);
        let mouse1 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 3, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;

        let cmd = rx.try_recv().expect("第一次点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 2),
            "第一次点击应发送 SearchMoveTo {{ index: 2 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "第一次点击不应发送其他命令");

        // Second click on same item: triggers play
        let mouse2 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 3, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;

        let cmd = rx.try_recv().expect("双击应发送播放命令");
        assert!(
            matches!(cmd, AppCommand::SearchPlaySelected),
            "双击应发送 SearchPlaySelected，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "双击不应发送其他命令");
    }

    /// VAL-MOUSE-013: 跨面板快速点击不误触发双击
    #[tokio::test]
    async fn cross_panel_clicks_do_not_trigger_double_click() {
        reset_dc();

        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlist_mode = PlaylistMode::Tracks;
        app.playlists = Arc::new(vec![Playlist {
            id: 1,
            name: "歌单A".to_owned(),
            track_count: 10,
            special_type: 0,
        }]);
        app.playlist_tracks = Arc::new(vec![
            song(1, "Song A", "Artist A"),
            song(2, "Song B", "Artist B"),
        ]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // First click: left panel, item 0 (row 1 within panel)
        let mouse1 = make_mouse_event(5, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlaylistsMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsMoveTo { index } if index == 0),
            "第一次点击应发送 PlaylistsMoveTo {{ index: 0 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");

        // Second click: center panel (same item index 0 but different panel)
        let mouse2 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;

        // Should just be a single click select, NOT a play
        let cmd = rx.try_recv().expect("应发送 PlaylistTracksMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistTracksMoveTo { index } if index == 0),
            "跨面板点击应发送 PlaylistTracksMoveTo {{ index: 0 }}，而非播放命令，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "跨面板点击不应触发播放命令");
    }

    /// Double-clicking different items should just select, not play
    #[tokio::test]
    async fn double_click_different_items_just_selects() {
        reset_dc();

        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![
            song(1, "Result A", "Artist A"),
            song(2, "Result B", "Artist B"),
        ]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // First click: item 0
        let mouse1 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;

        let cmd = rx.try_recv().expect("应发送 SearchMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 0),
            "第一次点击应发送 SearchMoveTo {{ index: 0 }}，实际收到 {:?}",
            cmd
        );

        // Second click: different item (item 1)
        let mouse2 = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 2, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;

        let cmd = rx.try_recv().expect("应发送 SearchMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 1),
            "点击不同项应发送 SearchMoveTo {{ index: 1 }}，而非播放命令，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不同项点击不应触发播放");
    }

    /// Double-click on playlist list opens the playlist
    #[tokio::test]
    async fn double_click_playlist_list_opens_selected() {
        reset_dc();

        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlists = Arc::new(vec![
            Playlist {
                id: 1,
                name: "歌单A".to_owned(),
                track_count: 10,
                special_type: 0,
            },
            Playlist {
                id: 2,
                name: "歌单B".to_owned(),
                track_count: 20,
                special_type: 0,
            },
        ]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // First click: selects item 1 (row 2 = item index 1)
        let mouse1 = make_mouse_event(5, HEADER_HEIGHT + 2, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;

        let cmd = rx.try_recv().expect("第一次点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsMoveTo { index } if index == 1),
            "第一次点击应发送 PlaylistsMoveTo {{ index: 1 }}，实际收到 {:?}",
            cmd
        );

        // Second click: opens playlist
        let mouse2 = make_mouse_event(5, HEADER_HEIGHT + 2, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;

        let cmd = rx.try_recv().expect("双击应发送打开命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsOpenSelected),
            "双击应发送 PlaylistsOpenSelected，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "双击不应发送其他命令");
    }

    /// Clicking outside canvas invalidates double-click state
    #[tokio::test]
    async fn click_outside_canvas_does_not_trigger() {
        reset_dc();

        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click outside canvas (far right, past canvas width)
        let outside_mouse = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: MIN_CANVAS_WIDTH + 10,
            row: HEADER_HEIGHT + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse_keep_dc(&snapshot, outside_mouse, &tx).await;
        assert!(rx.try_recv().is_err(), "canvas 外点击不应发送命令");
    }

    /// Unit test for DoubleClickDetector
    #[test]
    fn double_click_detector_same_item_double_click() {
        let mut dc = DoubleClickDetector::new();
        assert!(!dc.check_and_update(Panel::Center, 0), "首次点击不应是双击");
        assert!(
            dc.check_and_update(Panel::Center, 0),
            "同位置快速点击应是双击"
        );
    }

    /// Unit test: different items should not trigger double-click
    #[test]
    fn double_click_detector_different_items_no_double() {
        let mut dc = DoubleClickDetector::new();
        assert!(!dc.check_and_update(Panel::Center, 0), "首次点击");
        assert!(!dc.check_and_update(Panel::Center, 1), "不同项不应触发双击");
    }

    /// Unit test: different panels should not trigger double-click
    #[test]
    fn double_click_detector_different_panels_no_double() {
        let mut dc = DoubleClickDetector::new();
        assert!(!dc.check_and_update(Panel::Left, 0), "首次点击左面板");
        assert!(
            !dc.check_and_update(Panel::Center, 0),
            "不同面板不应触发双击"
        );
    }

    /// Unit test: invalidate resets double-click state
    #[test]
    fn double_click_detector_invalidate_resets() {
        let mut dc = DoubleClickDetector::new();
        assert!(!dc.check_and_update(Panel::Center, 0), "首次点击");
        dc.invalidate();
        assert!(
            !dc.check_and_update(Panel::Center, 0),
            "invalidate 后不应触发双击"
        );
    }

    // ==================== Progress bar seek tests ====================

    /// VAL-MOUSE-006: 点击进度条 1/4 位置 Seek 到对应位置
    /// （点击列按渲染出的进度条区间换算，而非整行/整画布宽）
    #[tokio::test]
    async fn progress_bar_seek_quarter_position() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000); // 4 minutes
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click at 1/4 of the progress bar span in the footer row
        let (_, bar_start, bar_end) = footer_progress_line(&snapshot.player);
        let quarter_col = (bar_start + (bar_end - bar_start) / 4) as u16;
        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(quarter_col, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerSeekAbsoluteMs 命令");
        if let AppCommand::PlayerSeekAbsoluteMs { ms } = cmd {
            let expected = (240_000.0f64 * 0.25).round() as u64;
            assert!(
                (ms as i64 - expected as i64).unsigned_abs() <= 1000,
                "seek 目标时间应 ≈ {expected}ms（±1000ms），实际 {ms}ms"
            );
        } else {
            panic!("期望 PlayerSeekAbsoluteMs，实际收到 {:?}", cmd);
        }
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// VAL-MOUSE-007: 点击进度条 3/4 位置 Seek
    #[tokio::test]
    async fn progress_bar_seek_three_quarter_position() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000); // 4 minutes
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click at 3/4 of the progress bar span in the footer row
        let (_, bar_start, bar_end) = footer_progress_line(&snapshot.player);
        let three_quarter_col = (bar_start + (bar_end - bar_start) * 3 / 4) as u16;
        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(three_quarter_col, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerSeekAbsoluteMs 命令");
        if let AppCommand::PlayerSeekAbsoluteMs { ms } = cmd {
            let expected = (240_000.0f64 * 0.75).round() as u64;
            assert!(
                (ms as i64 - expected as i64).unsigned_abs() <= 1000,
                "seek 目标时间应 ≈ {expected}ms（±1000ms），实际 {ms}ms"
            );
        } else {
            panic!("期望 PlayerSeekAbsoluteMs，实际收到 {:?}", cmd);
        }
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// 进度条映射数学：区间内按比例，区间外 clamp 到 0..1
    #[test]
    fn seek_ratio_maps_bar_span_proportionally() {
        // 已知几何：前缀 52 列，'[' 在 col 52，格子区 [53, 77)（24 格），']' 在 col 77
        let (bar_start, bar_end) = (53usize, 77usize);
        assert!(
            (seek_ratio(65, bar_start, bar_end) - 0.5).abs() < 1e-9,
            "点条中点 ratio 应 ≈ 0.5"
        );
        assert_eq!(
            seek_ratio(53, bar_start, bar_end),
            0.0,
            "点条左缘 ratio 应为 0"
        );
        assert_eq!(
            seek_ratio(77, bar_start, bar_end),
            1.0,
            "点条右缘 ratio 应为 1"
        );
        assert_eq!(
            seek_ratio(0, bar_start, bar_end),
            0.0,
            "点前缀区应 clamp 到 0"
        );
        assert_eq!(
            seek_ratio(121, bar_start, bar_end),
            1.0,
            "点条右侧应 clamp 到 1"
        );
    }

    /// 点击进度条中点应 seek 到歌曲中点（而非整画布宽比例）
    #[tokio::test]
    async fn progress_bar_seek_middle_of_bar() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let (_, bar_start, bar_end) = footer_progress_line(&snapshot.player);
        let mid_col = (bar_start + (bar_end - bar_start) / 2) as u16;
        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(mid_col, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerSeekAbsoluteMs 命令");
        if let AppCommand::PlayerSeekAbsoluteMs { ms } = cmd {
            let expected = 120_000u64;
            assert!(
                (ms as i64 - expected as i64).unsigned_abs() <= 1000,
                "点击进度条中点应 seek 到 ≈ {expected}ms（±1000ms），实际 {ms}ms"
            );
        } else {
            panic!("期望 PlayerSeekAbsoluteMs，实际收到 {:?}", cmd);
        }
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// Click at the very start of the footer seeks to ~0ms
    #[tokio::test]
    async fn progress_bar_seek_start_position() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(0, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerSeekAbsoluteMs 命令");
        assert!(
            matches!(cmd, AppCommand::PlayerSeekAbsoluteMs { ms } if ms < 2000),
            "点击进度条开头应 seek 到接近 0ms，实际 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// Click at the very end of the footer seeks to near total_ms
    #[tokio::test]
    async fn progress_bar_seek_end_position() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(MIN_CANVAS_WIDTH - 1, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerSeekAbsoluteMs 命令");
        if let AppCommand::PlayerSeekAbsoluteMs { ms } = cmd {
            assert!(
                ms >= 238_000,
                "点击进度条末尾应 seek 到接近 240000ms，实际 {ms}ms"
            );
        } else {
            panic!("期望 PlayerSeekAbsoluteMs，实际收到 {:?}", cmd);
        }
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// No seek when play_total_ms is None
    #[tokio::test]
    async fn progress_bar_seek_no_song_no_seek() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = None;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(MIN_CANVAS_WIDTH / 2, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "无播放时页脚点击不应发送命令");
    }

    #[tokio::test]
    async fn progress_bar_seek_blocked_when_streaming_not_seekable() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        app.play_stream_hint = Some(AudioStreamHint::progressive(
            AudioBufferState::Buffering,
            false,
            256 * 1024,
            Some(1024 * 1024),
        ));
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let mouse = make_mouse_event(MIN_CANVAS_WIDTH / 2, footer_row, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(
            rx.try_recv().is_err(),
            "流式下载中页脚点击不应发送 seek 命令"
        );
    }

    // ==================== Scroll volume tests ====================

    /// VAL-MOUSE-008: 滚轮上滚增大音量
    #[tokio::test]
    async fn scroll_up_sends_volume_up() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let scroll_mouse = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: MIN_CANVAS_WIDTH / 2,
            row: MIN_CANVAS_HEIGHT / 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, scroll_mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerVolumeUp 命令");
        assert!(
            matches!(cmd, AppCommand::PlayerVolumeUp),
            "期望 PlayerVolumeUp，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// VAL-MOUSE-009: 滚轮下滚减小音量
    #[tokio::test]
    async fn scroll_down_sends_volume_down() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let scroll_mouse = MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: MIN_CANVAS_WIDTH / 2,
            row: MIN_CANVAS_HEIGHT / 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, scroll_mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 PlayerVolumeDown 命令");
        assert!(
            matches!(cmd, AppCommand::PlayerVolumeDown),
            "期望 PlayerVolumeDown，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    #[tokio::test]
    async fn unauth_login_page_blocks_click_commands_but_keeps_scroll_volume() {
        let snapshot = AppSnapshot::from_app(&App::default());
        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let click_mouse = make_mouse_event(1, 0, 0, 0);
        run_mouse(&snapshot, click_mouse, &tx).await;
        assert!(rx.try_recv().is_err(), "未登录专页点击不应触发隐藏布局命令");

        let scroll_mouse = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: MIN_CANVAS_WIDTH / 2,
            row: MIN_CANVAS_HEIGHT / 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, scroll_mouse, &tx).await;

        let cmd = rx.try_recv().expect("滚轮应继续调整音量");
        assert!(
            matches!(cmd, AppCommand::PlayerVolumeUp),
            "期望 PlayerVolumeUp，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    // ==================== Tab click regression test ====================

    /// VAL-MOUSE-010: 点击页签切换视图（回归测试）
    #[tokio::test]
    async fn tab_click_still_works_with_seek_and_scroll() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on row 0 (tabs row), at a tab position
        // Tab configs for logged_in: ["歌单", "搜索", "歌词", "设置"]
        // Tab 0 渲染为 " 歌单[F1] "（"歌单[F1]" CJK 双宽共 8 列，含 padding 占 10 列），
        // 占 col 0-9；col 10 为分隔符
        let mouse = make_mouse_event(1, 0, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 TabTo 命令");
        assert!(
            matches!(cmd, AppCommand::TabTo { index } if index == 0),
            "期望 TabTo {{ index: 0 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// VAL-MOUSE-014: tab 命中测试与渲染共用标题串（含 [FN] 后缀）
    /// 旧实现只按 title 宽度量宽，可见 tab 中部大量列错位/死区
    #[test]
    fn tab_hit_test_uses_rendered_title_width() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        // 可见布局: " 歌单[F1] | 搜索[F2] | 歌词[F3] | 设置[F4] "
        // tab0 占 col 0-9，分隔符 col 10，tab1 从 col 11 开始（占 col 11-20）
        assert_eq!(
            calculate_tab_index(&snapshot, 11),
            Some(1),
            "点可见第 2 个 tab 起始列应命中 index 1"
        );
        assert_eq!(
            calculate_tab_index(&snapshot, 10),
            None,
            "点 tab0/tab1 之间的分隔符列应返回 None"
        );
        assert_eq!(
            calculate_tab_index(&snapshot, 15),
            Some(1),
            "点可见第 2 个 tab 中部应命中 index 1（旧实现误判为 2）"
        );
        assert_eq!(
            calculate_tab_index(&snapshot, 1),
            Some(0),
            "点 tab0 内部应命中 index 0"
        );
    }

    /// 点击可见第 2 个 tab 起始列应发送 TabTo{index:1}（端到端）
    #[tokio::test]
    async fn tab_click_second_tab_sends_tabto() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // tab1（" 搜索[F2] "）起始列 col 11
        let mouse = make_mouse_event(11, 0, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 TabTo 命令");
        assert!(
            matches!(cmd, AppCommand::TabTo { index } if index == 1),
            "期望 TabTo {{ index: 1 }}，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// 点击 tab 之间的分隔符列不应发送命令
    #[tokio::test]
    async fn tab_click_divider_column_sends_nothing() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        let mouse = make_mouse_event(10, 0, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "点击分隔符列不应发送命令");
    }

    // ==================== Help dialog mouse blocking ====================

    /// VAL-MOUSE-011: 帮助弹窗可见时鼠标不穿透
    #[tokio::test]
    async fn help_visible_blocks_all_mouse_events() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            help_visible: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        app.search_results = Arc::new(vec![song(1, "Song A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Try left click on body
        let click_mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse(&snapshot, click_mouse, &tx).await;

        // Try scroll
        let scroll_mouse = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: MIN_CANVAS_WIDTH / 2,
            row: MIN_CANVAS_HEIGHT / 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, scroll_mouse, &tx).await;

        // Try footer click
        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let footer_mouse = make_mouse_event(MIN_CANVAS_WIDTH / 2, footer_row, 0, 0);
        run_mouse(&snapshot, footer_mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "帮助弹窗可见时鼠标不应发送任何命令");
    }

    // ==================== Menu overlay mouse blocking ====================

    /// VAL-MOUSE-015: 菜单浮层可见时鼠标不穿透（与帮助弹窗同型）
    #[tokio::test]
    async fn menu_visible_blocks_all_mouse_events() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            menu_visible: true,
            ..Default::default()
        };
        app.play_total_ms = Some(240_000);
        app.search_results = Arc::new(vec![song(1, "Song A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Try left click on body
        let click_mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse(&snapshot, click_mouse, &tx).await;

        // Try scroll
        let scroll_mouse = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: MIN_CANVAS_WIDTH / 2,
            row: MIN_CANVAS_HEIGHT / 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, scroll_mouse, &tx).await;

        // Try footer click
        let footer_row = MIN_CANVAS_HEIGHT - FOOTER_HEIGHT;
        let footer_mouse = make_mouse_event(MIN_CANVAS_WIDTH / 2, footer_row, 0, 0);
        run_mouse(&snapshot, footer_mouse, &tx).await;

        assert!(rx.try_recv().is_err(), "菜单浮层可见时鼠标不应发送任何命令");
    }

    /// 菜单浮层吞掉的点击要失效双击状态：
    /// 菜单前后的两次单击不得被拼成双击（否则误触播放/打开）
    #[tokio::test]
    async fn menu_swallowed_click_breaks_double_click_chain() {
        reset_dc();

        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![song(1, "Result A", "Artist A")]);
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // 菜单打开前：单击 item 0（记录双击状态）
        let click = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, click, &tx).await;
        let cmd = rx.try_recv().expect("第一次点击应发送选中命令");
        assert!(matches!(cmd, AppCommand::SearchMoveTo { index: 0 }));

        // 菜单打开：同一位置点击被浮层吞掉
        let mut menu_app = app.clone();
        menu_app.menu_visible = true;
        let menu_snapshot = AppSnapshot::from_app(&menu_app);
        run_mouse_keep_dc(&menu_snapshot, click, &tx).await;
        assert!(rx.try_recv().is_err(), "菜单浮层期间点击不应发送命令");

        // 菜单关闭：再点同一项应是普通单击选中，而非双击播放
        run_mouse_keep_dc(&snapshot, click, &tx).await;
        let cmd = rx.try_recv().expect("菜单关闭后点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index: 0 }),
            "菜单期间的点击不应把前后两次单击拼成双击，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    // ==================== Canvas outside mouse ignore ====================

    /// VAL-MOUSE-012: Canvas 外鼠标事件忽略
    #[tokio::test]
    async fn outside_canvas_mouse_ignored() {
        let app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click outside canvas (beyond canvas width)
        let outside_click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: MIN_CANVAS_WIDTH + 10,
            row: HEADER_HEIGHT + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, outside_click, &tx).await;

        // Scroll outside canvas
        let outside_scroll = MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: MIN_CANVAS_WIDTH + 10,
            row: HEADER_HEIGHT + 1,
            modifiers: crossterm::event::KeyModifiers::NONE,
        };
        run_mouse(&snapshot, outside_scroll, &tx).await;

        assert!(rx.try_recv().is_err(), "canvas 外鼠标事件不应发送命令");
    }

    // ==================== Cross-area flow tests ====================

    /// VAL-CROSS-002: Toast 显示时鼠标点击列表项不受影响
    /// 验证 Toast 不阻断鼠标事件：当 Toast 可见时，鼠标点击列表项应正常发送选中命令
    #[tokio::test]
    async fn cross_area_toast_visible_mouse_click_still_works() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![
            song(1, "Result A", "Artist A"),
            song(2, "Result B", "Artist B"),
            song(3, "Result C", "Artist C"),
        ]);
        app.toast = Some(crate::app::Toast::info("test toast"));
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);

        // Click on search result item 1 (Result B) — should work despite Toast being visible
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 2, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("Toast 显示时鼠标点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 1),
            "Toast 显示时期望 SearchMoveTo {{ index: 1 }}，实际收到 {:?}",
            cmd
        );
        assert!(
            rx.try_recv().is_err(),
            "Toast 显示时鼠标操作不应发送额外命令"
        );
    }

    // ==================== Scroll offset tests ====================

    /// 偏移公式：选中项在屏内 → 0
    #[test]
    fn visible_offset_selected_on_screen_is_zero() {
        assert_eq!(visible_offset(0, 20, 10), 0);
        assert_eq!(
            visible_offset(9, 20, 10),
            0,
            "selected=9 恰好贴底仍无需滚动"
        );
    }

    /// 偏移公式：选中项超出可视高 → selected + 1 - height
    #[test]
    fn visible_offset_selected_below_screen_scrolls() {
        assert_eq!(visible_offset(10, 20, 10), 1);
        assert_eq!(visible_offset(15, 20, 10), 6);
        assert_eq!(visible_offset(19, 20, 10), 10, "选中最后一项时偏移最大");
    }

    /// 偏移公式：条目不超过可视高 / 空列表 / 越界 selected → 0 或按最后一项计
    #[test]
    fn visible_offset_short_list_and_out_of_range() {
        assert_eq!(visible_offset(0, 3, 10), 0, "短列表不滚动");
        assert_eq!(visible_offset(2, 3, 10), 0);
        assert_eq!(
            visible_offset(25, 3, 10),
            0,
            "短列表越界 selected clamp 后仍为 0"
        );
        assert_eq!(visible_offset(0, 0, 10), 0, "空列表恒为 0");
        assert_eq!(
            visible_offset(25, 20, 10),
            10,
            "越界 selected 按最后一项计，与视图 select 前的 clamp 一致"
        );
    }

    /// 列表滚动后点击顶部可见行应选中滚动偏移后的条目，而非第 0 条。
    /// 画布高 21 → body 高 12 → 列表可视 10 行；20 条、selected=15 时
    /// offset = 15 + 1 - 10 = 6，顶部可见行是条目 6。
    #[tokio::test]
    async fn click_scrolled_list_top_row_selects_offset_item() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(
            (0..20)
                .map(|i| song(i, &format!("Song {i}"), "Artist"))
                .collect(),
        );
        app.search_selected = 15;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);
        let canvas = Rect {
            x: 0,
            y: 0,
            width: MIN_CANVAS_WIDTH,
            height: 21,
        };
        DOUBLE_CLICK.with(|dc| *dc.borrow_mut() = DoubleClickDetector::new());
        // 顶部内容行（面板内 row 1）= canvas 内 HEADER_HEIGHT + 1
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 1, 0, 0);
        handle_mouse_with_canvas(&snapshot, mouse, &canvas, &tx).await;

        let cmd = rx.try_recv().expect("应发送 SearchMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 6),
            "滚动后点击顶部可见行应选中 index 6，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// 短列表（3 条、selected=0）点击行为与旧实现一致：不加偏移，行号即条目号
    #[tokio::test]
    async fn click_short_list_ignores_offset() {
        let mut app = App {
            view: View::Search,
            logged_in: true,
            ..Default::default()
        };
        app.search_results = Arc::new(vec![
            song(1, "Result A", "Artist A"),
            song(2, "Result B", "Artist B"),
            song(3, "Result C", "Artist C"),
        ]);
        app.search_selected = 0;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);
        // 点击面板内 row 3（row 0 = 边框，row 1 = 条目 0）→ 应选中条目 2
        let mouse = make_mouse_event(LEFT_WIDTH + 10, HEADER_HEIGHT + 3, 0, 0);
        run_mouse(&snapshot, mouse, &tx).await;

        let cmd = rx.try_recv().expect("应发送 SearchMoveTo 命令");
        assert!(
            matches!(cmd, AppCommand::SearchMoveTo { index } if index == 2),
            "短列表点击行号应直接映射为条目号 index 2，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }

    /// 左面板歌单列表同样加滚动偏移：选中项贴底后（生产画布恒为 29 行，
    /// 列表可视 18 行）点击顶部可见行选中偏移后的歌单，双击打开同一歌单
    #[tokio::test]
    async fn double_click_scrolled_left_panel_opens_offset_playlist() {
        let mut app = App {
            view: View::Playlists,
            logged_in: true,
            ..Default::default()
        };
        app.playlists = Arc::new(
            (0..25)
                .map(|i| Playlist {
                    id: i,
                    name: format!("歌单{i}"),
                    track_count: 10,
                    special_type: 0,
                })
                .collect(),
        );
        // 25 条、可视 18 行、selected=24 贴底 → offset = 24 + 1 - 18 = 7
        app.playlists_selected = 24;
        let snapshot = AppSnapshot::from_app(&app);

        let (tx, mut rx) = mpsc::channel::<AppCommand>(8);
        reset_dc();
        // 顶部内容行（面板内 row 1）= canvas 内 HEADER_HEIGHT + 1
        let mouse1 = make_mouse_event(5, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse1, &tx).await;
        let cmd = rx.try_recv().expect("第一次点击应发送选中命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsMoveTo { index } if index == 7),
            "滚动后点击顶部可见行应选中歌单 index 7，实际收到 {:?}",
            cmd
        );

        let mouse2 = make_mouse_event(5, HEADER_HEIGHT + 1, 0, 0);
        run_mouse_keep_dc(&snapshot, mouse2, &tx).await;
        let cmd = rx.try_recv().expect("双击应发送打开歌单命令");
        assert!(
            matches!(cmd, AppCommand::PlaylistsOpenSelected),
            "双击顶部可见行应打开偏移后的歌单，实际收到 {:?}",
            cmd
        );
        assert!(rx.try_recv().is_err(), "不应发送其他命令");
    }
}
