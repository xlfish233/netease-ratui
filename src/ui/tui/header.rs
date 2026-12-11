use super::layout::HeaderLayout;
use crate::app::{AppSnapshot, AppViewSnapshot, UiFocus, tab_configs, tab_index_for_view};
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    style::{Color, Style},
    text::Line,
    widgets::{Paragraph, Tabs},
};

/// Tab 标题（如「歌单 [F1]」）。
/// 渲染与鼠标命中测试共用，保证两处对 tab 可见宽度的计算一致。
pub(super) fn tab_title(title: &str, index: usize) -> String {
    format!("{title} [F{}]", index + 1)
}

/// 顶栏第二行：视图提示；搜索页显示关键词输入与结果数
fn context_text(app: &AppSnapshot) -> String {
    match &app.view_state {
        AppViewSnapshot::Search(state) => {
            let cursor = if matches!(app.ui_focus, UiFocus::HeaderSearch) {
                "▌"
            } else {
                ""
            };
            format!(
                "搜索: {}{cursor}   结果: {} 首   {}",
                app.search_input,
                state.search_results.len(),
                state.search_status
            )
        }
        AppViewSnapshot::Login(state) => state.login_status.clone(),
        AppViewSnapshot::Playlists(state) => state.playlists_status.clone(),
        AppViewSnapshot::Lyrics(state) => state.lyrics_status.clone(),
        AppViewSnapshot::Settings(state) => state.settings_status.clone(),
    }
}

pub(super) fn draw_header(f: &mut Frame, layout: &HeaderLayout, app: &AppSnapshot) {
    let configs = tab_configs(app.logged_in);
    let titles: Vec<Line> = configs
        .iter()
        .enumerate()
        .map(|(i, c)| Line::from(tab_title(c.title, i)))
        .collect();
    let selected = tab_index_for_view(app.view, app.logged_in).unwrap_or(0);

    let tabs = Tabs::new(titles)
        .select(selected)
        .divider("|")
        .padding(" ", " ")
        .style(Style::default().fg(Color::Gray))
        .highlight_style(Style::default().fg(Color::Yellow));
    f.render_widget(tabs, layout.tabs);

    // 右上角账号状态（叠在 tabs 行右侧空白区，不遮标题）
    let account = if app.logged_in {
        match &app.account_nickname {
            Some(n) => format!("已登录 · {n}"),
            None => "已登录".to_owned(),
        }
    } else {
        "未登录".to_owned()
    };
    let acc_width = 28u16.min(layout.tabs.width);
    let acc_area = Rect {
        x: layout.tabs.x + layout.tabs.width - acc_width,
        y: layout.tabs.y,
        width: acc_width,
        height: layout.tabs.height,
    };
    f.render_widget(
        Paragraph::new(Line::from(account)).alignment(Alignment::Right),
        acc_area,
    );

    let context_style = if matches!(app.ui_focus, UiFocus::HeaderSearch) {
        Style::default().fg(Color::Yellow)
    } else {
        Style::default().fg(Color::Gray)
    };
    f.render_widget(
        Paragraph::new(context_text(app)).style(context_style),
        layout.context,
    );
}
