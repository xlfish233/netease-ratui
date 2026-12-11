use super::playlists_view::draw_playlist_list;
use super::styles::focus_style;
use super::utils::{apply_lyrics_offset, current_lyric_index, fmt_offset, playback_time_ms};
use crate::app::{AppSnapshot, AppViewSnapshot, UiFocus};
use ratatui::{
    Frame,
    prelude::Rect,
    text::{Line, Text},
    widgets::{Block, Borders, Paragraph},
};

/// 左栏：导航列表（歌单/设置分组）或信息（搜索/歌词/登录）
pub(super) fn draw_left_panel(f: &mut Frame, area: Rect, app: &AppSnapshot) {
    let active = app.ui_focus == UiFocus::BodyLeft;
    match &app.view_state {
        AppViewSnapshot::Playlists(state) => {
            draw_playlist_list(f, area, state, active);
        }
        AppViewSnapshot::Settings(state) => {
            let categories = [("播放", 0usize), ("歌词", 1), ("缓存", 2), ("账号", 3)];
            let lines: Vec<Line> = categories
                .into_iter()
                .map(|(label, idx)| {
                    let mark = if idx == state.settings_group_selected {
                        ">"
                    } else {
                        " "
                    };
                    Line::from(format!("{mark}{label}"))
                })
                .collect();
            draw_info_panel(f, area, "设置分组", lines, active);
        }
        AppViewSnapshot::Search(state) => {
            let mut lines = Vec::new();
            if let Some(s) = state.search_results.get(state.search_selected) {
                lines.push(Line::from(format!("歌曲: {}", s.name)));
                lines.push(Line::from(format!("艺人: {}", s.artists)));
            } else {
                lines.push(Line::from("输入关键词后回车搜索"));
            }
            lines.push(Line::from(""));
            let queue_max = (area.height.saturating_sub(2) as usize).saturating_sub(lines.len());
            lines.extend(queue_preview_lines(app, queue_max));
            draw_info_panel(f, area, "选中详情", lines, active);
        }
        AppViewSnapshot::Lyrics(state) => {
            let mut lines = vec![
                Line::from(format!(
                    "模式: {}",
                    if state.lyrics_follow {
                        "跟随"
                    } else {
                        "锁定"
                    }
                )),
                Line::from(format!("微调: {}", fmt_offset(state.lyrics_offset_ms))),
                Line::from(format!("行数: {}", state.lyrics.len())),
            ];
            if !state.lyrics.is_empty() {
                let (elapsed_ms, _) = playback_time_ms(&app.player);
                let idx = current_lyric_index(
                    &state.lyrics,
                    apply_lyrics_offset(elapsed_ms, state.lyrics_offset_ms),
                )
                .unwrap_or(0);
                if let Some(line) = state.lyrics.get(idx) {
                    lines.push(Line::from(""));
                    lines.push(Line::from(format!("当前: {}", line.text)));
                }
            }
            draw_info_panel(f, area, "歌词信息", lines, active);
        }
        AppViewSnapshot::Login(state) => {
            let lines = vec![
                Line::from(format!(
                    "已登录: {}",
                    if app.logged_in {
                        "是"
                    } else {
                        "否（可扫码或 Cookie 登录）"
                    }
                )),
                Line::from(""),
                Line::from("l 生成二维码"),
                Line::from("c Cookie 登录"),
                Line::from(""),
                Line::from(format!(
                    "登录地址: {}",
                    state.login_qr_url.as_deref().unwrap_or("-")
                )),
            ];
            draw_info_panel(f, area, "登录", lines, active);
        }
    }
}

fn draw_info_panel(f: &mut Frame, area: Rect, title: &str, lines: Vec<Line>, active: bool) {
    let style = focus_style(active);
    let panel = Paragraph::new(Text::from(lines))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(title.to_owned())
                .style(style),
        )
        .style(style);
    f.render_widget(panel, area);
}

pub(super) fn queue_preview_lines(app: &AppSnapshot, max_lines: usize) -> Vec<Line<'_>> {
    if max_lines == 0 {
        return Vec::new();
    }
    if app.queue.is_empty() {
        return vec![Line::from("队列: 空")];
    }

    let total = app.queue.len();
    let start = app.queue_pos.unwrap_or(0).min(total.saturating_sub(1));
    let mut lines = Vec::with_capacity(max_lines);
    lines.push(Line::from(format!("队列:{}/{}", start + 1, total)));
    let max_songs = max_lines.saturating_sub(1);
    for (i, song) in app.queue.iter().skip(start).take(max_songs).enumerate() {
        let idx = start + i + 1;
        let marker = if i == 0 { ">" } else { " " };
        lines.push(Line::from(format!(
            "{marker}{}.{}-{}",
            idx, song.name, song.artists
        )));
    }
    lines
}
