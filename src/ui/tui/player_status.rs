use super::utils::{br_label, fmt_mmss, playback_time_ms};
use super::widgets::progress_bar_text;
use crate::app::{AppSnapshot, AppViewSnapshot, PlayMode, PlayerSnapshot, PlaylistMode, UiFocus};
use ratatui::{
    Frame,
    prelude::Rect,
    text::{Line, Text},
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

/// 构造 footer 第二行（进度行）文本，并给出进度条格子的列区间。
///
/// 渲染（`draw_footer`）与鼠标命中测试（`mouse.rs`）共用此函数，
/// 保证点击列映射与实际渲染的进度条位置完全一致。
///
/// 返回 `(行文本, bar_start, bar_end)`：`[bar_start, bar_end)` 为进度条
/// 内部格子（`[` 与 `]` 之间）在本行占据的列区间。
pub(super) fn footer_progress_line(player: &PlayerSnapshot) -> (String, usize, usize) {
    /// 进度条内部格数，与下方 progress_bar_text 调用保持一致
    const BAR_WIDTH: usize = 24;

    let (elapsed_ms, total_ms) = playback_time_ms(player);
    let progress = progress_bar_text(elapsed_ms, total_ms, BAR_WIDTH);
    let time_text = format!(
        "{} / {}{}",
        fmt_mmss(elapsed_ms),
        total_ms.map(fmt_mmss).unwrap_or_else(|| "--:--".to_owned()),
        if player.paused { " (暂停)" } else { "" }
    );
    let mode_text = match player.play_mode {
        PlayMode::Sequential => "顺序",
        PlayMode::ListLoop => "列表循环",
        PlayMode::SingleLoop => "单曲循环",
        PlayMode::Shuffle => "随机",
    };

    let prefix = format!(
        "时间: {time_text} | 模式: {mode_text} | 音量: {:.0}% | 音质: {} | ",
        (player.volume.clamp(0.0, 2.0) * 100.0),
        br_label(player.play_br),
    );
    // progress 形如 `进度: [####----]`：末列为 `]`，其前 BAR_WIDTH 格为刻度区。
    // 从行尾反推格子区间，不依赖 "进度: " 标签的具体宽度（CJK 双宽易错）。
    let bar_end = prefix.width() + progress.width() - 1;
    let bar_start = bar_end - BAR_WIDTH;
    (format!("{prefix}{progress}"), bar_start, bar_end)
}

pub(super) fn draw_footer(f: &mut Frame, area: Rect, app: &AppSnapshot) {
    let player = &app.player;
    let now = player.now_playing.as_deref().unwrap_or("-");
    let (progress_line, _, _) = footer_progress_line(player);

    let lines = vec![
        Line::from(format!("♪ {now} · {}", player.play_status)),
        Line::from(progress_line),
        Line::from(key_hints(app)),
    ];

    let footer = Paragraph::new(Text::from(lines));
    f.render_widget(footer, area);
}

/// 上下文键位提示（与 keyboard.rs 的实际绑定一一对应）：焦点相关键在前，播放/全局键在后
fn key_hints(app: &AppSnapshot) -> String {
    let focus_part = match &app.view_state {
        AppViewSnapshot::Playlists(state) => match (app.ui_focus, &state.playlist_mode) {
            (UiFocus::BodyLeft, _) => "↑↓ 选择 · Enter 打开 · b 返回",
            (UiFocus::BodyCenter, PlaylistMode::List) => "↑↓ 选择 · Enter 打开",
            (UiFocus::BodyCenter, PlaylistMode::Tracks) => "↑↓ 选择 · p 播放 · b 返回",
            _ => "b 返回",
        },
        AppViewSnapshot::Search(_) => match app.ui_focus {
            UiFocus::HeaderSearch => "输入关键词 · Enter 搜索 · Backspace 删除",
            UiFocus::BodyCenter => "↑↓ 选择 · p 播放 · PgUp/PgDn 翻页",
            _ => "",
        },
        AppViewSnapshot::Lyrics(_) => match app.ui_focus {
            UiFocus::BodyCenter => "↑↓ 滚动 · o 跟随/锁定 · g 回当前句",
            _ => "",
        },
        AppViewSnapshot::Settings(_) => match app.ui_focus {
            UiFocus::BodyLeft => "↑↓ 选择分组 · Enter 进入",
            UiFocus::BodyCenter => "↑↓ 选择 · ←→ 调整 · Enter 操作",
            _ => "",
        },
        AppViewSnapshot::Login(_) => "l 生成二维码 · c Cookie 登录",
    };
    let seek = if app.player.can_seek() {
        "Ctrl+←/→ 快进"
    } else {
        "Ctrl+←/→ 快进(缓存后可用)"
    };
    let playback = format!("空格 播放/暂停 · [ ] 上/下曲 · M 模式 · {seek} · Alt+↑/↓ 音量");
    let global = "Tab 焦点 · 1-4 区域 · ? 帮助 · q 退出";
    if focus_part.is_empty() {
        format!("{playback} · {global}")
    } else {
        format!("{focus_part} · {playback} · {global}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, AppSnapshot};
    use unicode_width::UnicodeWidthChar;

    /// 返回 s 中占据第 col 列的字符（按显示宽度逐字符推进）
    fn char_at_col(s: &str, col: usize) -> String {
        let mut cur = 0usize;
        for ch in s.chars() {
            let w = UnicodeWidthChar::width(ch).unwrap_or(0).max(1);
            if cur <= col && col < cur + w {
                return ch.to_string();
            }
            cur += w;
        }
        String::new()
    }

    /// 进度行输出与旧实现逐字节一致（重构不改渲染）
    /// App 默认值：音量 1.0 → 100%，模式 列表循环，音质 999k → 最高，
    /// 未开始播放 → 时间 00:00 / --:--，进度条全 '-'
    #[test]
    fn footer_progress_line_matches_original_format() {
        let app = App {
            play_total_ms: Some(240_000),
            ..Default::default()
        };
        let snapshot = AppSnapshot::from_app(&app);

        let (line, _, _) = footer_progress_line(&snapshot.player);
        assert_eq!(
            line,
            "时间: 00:00 / --:-- | 模式: 列表循环 | 音量: 100% | 音质: 最高 | 进度: [------------------------]"
        );
    }

    /// bar_start/bar_end 必须与行内实际渲染的 `[`/`]`/格子位置吻合，
    /// 鼠标命中测试才能点到正确的列
    #[test]
    fn footer_progress_line_span_matches_rendered_bar() {
        for paused in [false, true] {
            let app = App {
                play_total_ms: Some(240_000),
                paused,
                ..Default::default()
            };
            let snapshot = AppSnapshot::from_app(&app);

            let (line, bar_start, bar_end) = footer_progress_line(&snapshot.player);
            assert_eq!(bar_end - bar_start, 24, "格子区应为 24 列");
            assert_eq!(
                char_at_col(&line, bar_start - 1),
                "[",
                "bar_start 前一列应是 '['"
            );
            assert_eq!(char_at_col(&line, bar_end), "]", "bar_end 列应是 ']'");
            for col in bar_start..bar_end {
                let ch = char_at_col(&line, col);
                assert!(
                    ch == "#" || ch == "-",
                    "col {col} 应在进度条格子内，实际 {ch:?}"
                );
            }
        }
    }
}
