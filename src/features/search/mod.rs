use std::sync::Arc;

use crate::core::FeatureOutcome;
use crate::core::prelude::{
    app::App,
    audio::AudioCommand,
    effects::CoreEffects,
    infra::{RequestKey, RequestTracker},
    messages::AppCommand,
};
use crate::core::utils;
use crate::domain::model::Song;
use crate::netease::actor::{NeteaseCommand, NeteaseEvent};

/// 分页大小：PageDown/PageUp 一次跳转的行数
const PAGE_SIZE: usize = 10;

/// 处理搜索相关的 AppCommand
/// 返回 [`FeatureOutcome::Handled`] 表示命令已处理；[`FeatureOutcome::NotMine`]
/// 表示不是搜索命令，交由级联后续 handler
#[allow(clippy::too_many_arguments)]
pub async fn handle_search_command(
    cmd: AppCommand,
    app: &mut App,
    req_id: &mut u64,
    request_tracker: &mut RequestTracker<RequestKey>,
    song_request_titles: &mut std::collections::HashMap<i64, String>,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    match cmd {
        AppCommand::SearchSubmit => {
            let q = app.search_input.trim().to_owned();
            if q.is_empty() {
                app.search_status = "请输入关键词".to_owned();
                effects.emit_state(app);
                return FeatureOutcome::Handled;
            }
            app.search_status = "搜索中...".to_owned();
            app.search_results = Arc::new(Vec::new());
            app.search_selected = 0;
            effects.emit_state(app);
            let id = request_tracker.issue(RequestKey::SourceSearch, || utils::next_id(req_id));
            effects.send_netease_hi_warn(
                NeteaseCommand::CloudSearchSongs {
                    req_id: id,
                    keywords: q,
                    limit: 30,
                    offset: 0,
                },
                "NeteaseActor 通道已关闭：CloudSearchSongs 发送失败",
            );
        }
        AppCommand::SearchInputBackspace => {
            app.search_input.pop();
            effects.emit_state(app);
        }
        AppCommand::SearchInputChar { c } => {
            app.search_input.push(c);
            effects.emit_state(app);
        }
        AppCommand::SearchMoveUp => {
            if app.search_selected > 0 {
                app.search_selected -= 1;
                effects.emit_state(app);
            }
        }
        AppCommand::SearchMoveDown => {
            if !app.search_results.is_empty() && app.search_selected + 1 < app.search_results.len()
            {
                app.search_selected += 1;
                effects.emit_state(app);
            }
        }
        AppCommand::SearchMoveTo { index } => {
            if !app.search_results.is_empty() && index < app.search_results.len() {
                app.search_selected = index;
                effects.emit_state(app);
            }
        }
        AppCommand::SearchPageDown => {
            if !app.search_results.is_empty() {
                let new_idx = (app.search_selected + PAGE_SIZE)
                    .min(app.search_results.len().saturating_sub(1));
                if new_idx != app.search_selected {
                    app.search_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::SearchPageUp => {
            if !app.search_results.is_empty() {
                let new_idx = app.search_selected.saturating_sub(PAGE_SIZE);
                if new_idx != app.search_selected {
                    app.search_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::SearchJumpTop => {
            if !app.search_results.is_empty() && app.search_selected != 0 {
                app.search_selected = 0;
                effects.emit_state(app);
            }
        }
        AppCommand::SearchJumpBottom => {
            if !app.search_results.is_empty() {
                let last = app.search_results.len().saturating_sub(1);
                if app.search_selected != last {
                    app.search_selected = last;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::SearchPlaySelected => {
            if let Some(s) = app.search_results.get(app.search_selected) {
                // 单曲播放：队列只装这首歌，Ended/Next/Prev/seek 才有对象
                let _old = app.play_queue.set_songs(Arc::new(vec![s.clone()]), Some(0));
                let title = format!("{} - {}", s.name, s.artists);
                app.play_status = format!("获取播放链接中: {title}");
                effects.emit_state(app);
                song_request_titles.clear();
                let id = request_tracker.issue(RequestKey::SongUrl, || utils::next_id(req_id));
                song_request_titles.insert(s.id, title);

                // 先停止当前播放
                effects.send_audio(AudioCommand::Stop);

                effects.send_netease_hi_warn(
                    NeteaseCommand::SongUrl {
                        req_id: id,
                        id: s.id,
                        br: app.play_br,
                    },
                    "NeteaseActor 通道已关闭：SongUrl 发送失败",
                );
            }
        }
        _ => return FeatureOutcome::NotMine,
    }
    FeatureOutcome::Handled
}

/// 处理搜索相关的 NeteaseEvent::SearchSongs
/// req_id: 请求ID，用于匹配pending请求
/// songs: 搜索结果曲目列表
/// 返回 [`FeatureOutcome::NotMine`] 表示 req_id 不匹配/过期，交由级联后续 handler；
/// 其余情形已消费，返回 [`FeatureOutcome::Handled`]
pub async fn handle_search_songs_event(
    req_id: u64,
    songs: Vec<Song>,
    app: &mut App,
    request_tracker: &mut RequestTracker<RequestKey>,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    if !request_tracker.accept(&RequestKey::SourceSearch, req_id) {
        // 过期请求，丢弃
        tracing::trace!(req_id, "搜索响应过期，丢弃（Netease）");
        return FeatureOutcome::NotMine;
    }
    app.search_results = Arc::new(songs);
    app.search_selected = 0;
    app.search_status = format!("结果: {} 首", app.search_results.len());
    effects.emit_state(app);
    FeatureOutcome::Handled
}

/// 处理搜索相关的 NeteaseEvent::Error（仅拦截 SourceSearch 请求的错误）
/// 返回 [`FeatureOutcome::NotMine`] 表示事件不是搜索错误或 req_id 过期，
/// 交由级联后续 handler；已消费返回 [`FeatureOutcome::Handled`]
pub async fn handle_search_error_event(
    _req_id: u64,
    _evt: &NeteaseEvent,
    app: &mut App,
    request_tracker: &mut RequestTracker<RequestKey>,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    let NeteaseEvent::Error {
        req_id: evt_req_id,
        error,
    } = _evt
    else {
        return FeatureOutcome::NotMine;
    };
    if !request_tracker.accept(&RequestKey::SourceSearch, *evt_req_id) {
        return FeatureOutcome::NotMine;
    }
    app.search_status = format!("搜索失败: {error}");
    effects.emit_state(app);
    FeatureOutcome::Handled
}
