use super::panels::queue_preview_lines;
use super::styles::focus_style;
use crate::app::{AppSnapshot, PlaylistMode, PlaylistsSnapshot};
use ratatui::{
    Frame,
    layout::{Constraint, Direction, Layout},
    prelude::Rect,
    style::{Color, Style},
    text::Line,
    widgets::{Block, Borders, List, ListItem, Paragraph},
};

pub(super) fn draw_playlist_list(
    f: &mut Frame,
    area: Rect,
    state: &PlaylistsSnapshot,
    active: bool,
) {
    let border = focus_style(active);
    let items: Vec<ListItem> = state
        .playlists
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mark = if p.special_type == 5 || p.name.contains("我喜欢") {
                " ♥"
            } else {
                ""
            };
            ListItem::new(Line::from(format!(
                "{}. {}({}首){}",
                i + 1,
                p.name,
                p.track_count,
                mark
            )))
        })
        .collect();

    let list = List::new(items)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title("歌单")
                .border_style(border),
        )
        .highlight_style(Style::default().fg(Color::Yellow));

    let mut st = ratatui::widgets::ListState::default();
    if !state.playlists.is_empty() {
        st.select(Some(
            state
                .playlists_selected
                .min(state.playlists.len().saturating_sub(1)),
        ));
    }
    f.render_stateful_widget(list, area, &mut st);
}

pub(super) fn draw_playlists(
    f: &mut Frame,
    area: Rect,
    state: &PlaylistsSnapshot,
    active: bool,
    app: &AppSnapshot,
) {
    let border = focus_style(active);
    if matches!(state.playlist_mode, PlaylistMode::Tracks) {
        // 右栏：曲目列表 + 选中/队列信息条
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(8), Constraint::Length(5)])
            .split(area);

        let items: Vec<ListItem> = state
            .playlist_tracks
            .iter()
            .enumerate()
            .map(|(i, s)| {
                ListItem::new(Line::from(format!("{}. {} - {}", i + 1, s.name, s.artists)))
            })
            .collect();
        let list = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title("歌曲")
                    .border_style(border),
            )
            .highlight_style(Style::default().fg(Color::Yellow));

        let mut st = ratatui::widgets::ListState::default();
        if !state.playlist_tracks.is_empty() {
            st.select(Some(
                state
                    .playlist_tracks_selected
                    .min(state.playlist_tracks.len().saturating_sub(1)),
            ));
        }
        f.render_stateful_widget(list, chunks[0], &mut st);

        let mut lines = Vec::new();
        if let Some(s) = state.playlist_tracks.get(state.playlist_tracks_selected) {
            lines.push(Line::from(format!("歌曲: {}", s.name)));
            lines.push(Line::from(format!("艺人: {}", s.artists)));
        }
        lines.push(Line::from(""));
        let queue_max = (chunks[1].height.saturating_sub(2) as usize).saturating_sub(lines.len());
        lines.extend(queue_preview_lines(app, queue_max));
        let info = Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title("选中详情")
                .border_style(border),
        );
        f.render_widget(info, chunks[1]);
    } else {
        // 右栏：歌单详情 + 队列
        let mut lines = Vec::new();
        if let Some(p) = state.playlists.get(state.playlists_selected) {
            lines.push(Line::from(format!("歌单: {}", p.name)));
            lines.push(Line::from(format!("曲目: {} 首", p.track_count)));
            lines.push(Line::from(""));
            lines.push(Line::from("Enter 打开歌单"));
        } else {
            lines.push(Line::from("暂无歌单，等待登录后加载"));
        }
        lines.push(Line::from(""));
        let queue_max = (area.height.saturating_sub(2) as usize).saturating_sub(lines.len());
        lines.extend(queue_preview_lines(app, queue_max));
        let panel = Paragraph::new(lines).block(
            Block::default()
                .borders(Borders::ALL)
                .title("歌单详情")
                .border_style(border),
        );
        f.render_widget(panel, area);
    }
}
