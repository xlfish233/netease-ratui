use ratatui::layout::{Constraint, Direction, Layout, Rect};

pub(super) const HEADER_HEIGHT: u16 = 2;
pub(super) const FOOTER_HEIGHT: u16 = 3;
pub(super) const TOAST_HEIGHT: u16 = 3;
/// 左栏（导航/信息）固定宽度；渲染与鼠标命中测试共用同一常量
pub(super) const LEFT_WIDTH: u16 = 36;

pub(super) struct CanvasLayout {
    pub header: Rect,
    pub body: Rect,
    pub toast: Rect,
    pub footer: Rect,
}

pub(super) struct HeaderLayout {
    pub tabs: Rect,
    pub context: Rect,
}

pub(super) struct BodyLayout {
    pub left: Rect,
    pub right: Rect,
}

pub(super) fn split_canvas(canvas: Rect) -> CanvasLayout {
    let body_height = canvas
        .height
        .saturating_sub(HEADER_HEIGHT + FOOTER_HEIGHT + TOAST_HEIGHT);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(HEADER_HEIGHT),
            Constraint::Length(body_height),
            Constraint::Length(TOAST_HEIGHT),
            Constraint::Length(FOOTER_HEIGHT),
        ])
        .split(canvas);

    CanvasLayout {
        header: chunks[0],
        body: chunks[1],
        toast: chunks[2],
        footer: chunks[3],
    }
}

pub(super) fn split_header(header: Rect) -> HeaderLayout {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(1), Constraint::Length(1)])
        .split(header);

    HeaderLayout {
        tabs: rows[0],
        context: rows[1],
    }
}

pub(super) fn split_body(body: Rect) -> BodyLayout {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(LEFT_WIDTH), Constraint::Min(0)])
        .split(body);

    BodyLayout {
        left: cols[0],
        right: cols[1],
    }
}
