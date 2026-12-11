use ratatui::{
    Frame,
    prelude::Rect,
    text::{Line, Text},
    widgets::{Block, Borders, Clear, Paragraph, Wrap},
};

pub(super) fn draw_help_overlay(f: &mut Frame, area: Rect) {
    let width = area.width.saturating_sub(4).min(84);
    let height = area.height.saturating_sub(4).min(22);
    let popup = centered_rect(area, width, height);

    f.render_widget(Clear, popup);

    let lines = vec![
        Line::from("全部键位"),
        Line::from(""),
        Line::from("页面: F1 歌单 · F2 搜索 · F3 歌词 · F4 设置"),
        Line::from("焦点: Tab / Shift+Tab 循环 · 1-4 直达区域"),
        Line::from("播放: 空格 播放/暂停 · [ 上一首 · ] 下一首 · M 循环模式"),
        Line::from("     Ctrl+←/→ 快进快退 · Alt+↑/↓ 音量 · 滚轮 音量"),
        Line::from("歌单: ↑↓ 选择 · Enter 打开 · b 返回 · 曲目列表 p 播放"),
        Line::from("搜索: 输入关键词回车搜索 · 结果列表 p 播放 · ↑↓/PgUp/PgDn 选择"),
        Line::from("歌词: o 跟随/锁定 · g 回到当前句 · ↑↓ 滚动"),
        Line::from("设置: ↑↓ 选择 · ←→ 调整 · Enter 操作"),
        Line::from("登录: l 生成二维码 · c Cookie 登录"),
        Line::from("鼠标: 单击选择 · 双击打开/播放 · 点击进度条定位 · 滚轮调音量"),
        Line::from(""),
        Line::from("? / Esc 关闭帮助"),
    ];
    let help = Paragraph::new(Text::from(lines))
        .block(Block::default().borders(Borders::ALL).title("帮助"))
        .wrap(Wrap { trim: false });
    f.render_widget(help, popup);
}

fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect {
        x,
        y,
        width,
        height,
    }
}
