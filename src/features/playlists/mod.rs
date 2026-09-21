use std::sync::Arc;

use crate::app::{PlaylistMode, PlaylistPreload, PreloadStatus};

use crate::core::FeatureOutcome;
use crate::core::infra::{NextSongCacheManager, PreloadManager, RequestKey, RequestTracker};
use crate::core::prelude::{
    app::App, effects::CoreEffects, messages::AppCommand, netease::NeteaseCommand,
};
use crate::core::utils;

mod tracks;

pub use tracks::PlaylistTracksLoad;

/// 分页大小：PageDown/PageUp 一次跳转的行数
const PAGE_SIZE: usize = 10;

/// 处理歌单相关的 AppCommand
/// 返回 [`FeatureOutcome::Handled`] 表示命令已处理；[`FeatureOutcome::NotMine`]
/// 表示不是歌单命令，交由级联后续 handler
#[allow(clippy::too_many_arguments)]
pub async fn handle_playlists_command(
    cmd: AppCommand,
    app: &mut App,
    req_id: &mut u64,
    request_tracker: &mut RequestTracker<RequestKey>,
    song_request_titles: &mut std::collections::HashMap<i64, String>,
    playlist_tracks_loader: &mut Option<PlaylistTracksLoad>,
    preload_mgr: &mut PreloadManager,
    effects: &mut CoreEffects,
    next_song_cache: &mut NextSongCacheManager,
) -> FeatureOutcome {
    match cmd {
        AppCommand::PlaylistsMoveUp => {
            if app.playlists_selected > 0 {
                app.playlists_selected -= 1;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistsMoveDown => {
            if !app.playlists.is_empty() && app.playlists_selected + 1 < app.playlists.len() {
                app.playlists_selected += 1;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistsMoveTo { index } => {
            if !app.playlists.is_empty() && index < app.playlists.len() {
                app.playlists_selected = index;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistsPageDown => {
            if !app.playlists.is_empty() {
                let new_idx =
                    (app.playlists_selected + PAGE_SIZE).min(app.playlists.len().saturating_sub(1));
                if new_idx != app.playlists_selected {
                    app.playlists_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistsPageUp => {
            if !app.playlists.is_empty() {
                let new_idx = app.playlists_selected.saturating_sub(PAGE_SIZE);
                if new_idx != app.playlists_selected {
                    app.playlists_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistsJumpTop => {
            if !app.playlists.is_empty() && app.playlists_selected != 0 {
                app.playlists_selected = 0;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistsJumpBottom => {
            if !app.playlists.is_empty() {
                let last = app.playlists.len().saturating_sub(1);
                if app.playlists_selected != last {
                    app.playlists_selected = last;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistsOpenSelected => {
            if matches!(app.playlist_mode, PlaylistMode::List) {
                let Some(playlist_id) = app.playlists.get(app.playlists_selected).map(|p| p.id)
                else {
                    return FeatureOutcome::Handled;
                };

                // 新增：检查前的日志
                tracing::info!(
                    "🎵 [Playlists] 打开歌单: playlist_id={}, playlist_preloads.contains_key={}",
                    playlist_id,
                    app.playlist_preloads.contains_key(&playlist_id)
                );

                // 检查是否已有预加载完成的歌曲
                if let std::collections::hash_map::Entry::Occupied(mut entry) =
                    app.playlist_preloads.entry(playlist_id)
                {
                    let preload = entry.get_mut();
                    tracing::info!(
                        "🎵 [Playlists] 预加载状态: status={:?}, songs={}",
                        preload.status,
                        preload.songs.len()
                    );

                    if matches!(preload.status, PreloadStatus::Completed)
                        && !preload.songs.is_empty()
                    {
                        // 保留 playlist_tracks 给 UI 显示，同时克隆给 play_queue
                        app.playlist_tracks = Arc::new(preload.songs.clone());
                        app.playlist_tracks_selected = 0;
                        app.playlist_mode = PlaylistMode::Tracks;

                        // 克隆一份给 play_queue（不转移 playlist_tracks 的所有权）
                        let _old = app
                            .play_queue
                            .set_songs(Arc::new(preload.songs.clone()), Some(0));
                        app.consecutive_unavailable = 0;

                        next_song_cache.reset(); // 失效预缓存
                        app.playlists_status =
                            format!("歌曲: {} 首（已缓存，p 播放）", app.playlist_tracks.len());
                        // 新增：使用预加载的日志
                        tracing::info!(
                            "🎵 [Playlists] 使用预加载数据: playlist_id={}, songs={}",
                            playlist_id,
                            app.playlist_tracks.len()
                        );
                        effects.emit_state(app);
                        return FeatureOutcome::Handled;
                    }
                }

                // 新增：没有可用预加载的日志
                tracing::info!(
                    "🎵 [Playlists] 无可用预加载，发起网络请求: playlist_id={}",
                    playlist_id
                );

                // 用户主动打开歌单：取消该歌单的预加载（若正在进行），并走高优先级加载
                preload_mgr.cancel_playlist(app, playlist_id);

                app.playlists_status = "加载歌单歌曲中...".to_owned();
                *playlist_tracks_loader = None;
                effects.emit_state(app);
                let id =
                    request_tracker.issue(RequestKey::PlaylistDetail, || utils::next_id(req_id));
                effects.send_netease_hi(NeteaseCommand::PlaylistDetail {
                    req_id: id,
                    playlist_id,
                });
            }
        }
        AppCommand::PlaylistTracksMoveUp => {
            if app.playlist_tracks_selected > 0 {
                app.playlist_tracks_selected -= 1;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistTracksMoveDown => {
            if !app.playlist_tracks.is_empty()
                && app.playlist_tracks_selected + 1 < app.playlist_tracks.len()
            {
                app.playlist_tracks_selected += 1;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistTracksMoveTo { index } => {
            if !app.playlist_tracks.is_empty() && index < app.playlist_tracks.len() {
                app.playlist_tracks_selected = index;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistTracksPageDown => {
            if !app.playlist_tracks.is_empty() {
                let new_idx = (app.playlist_tracks_selected + PAGE_SIZE)
                    .min(app.playlist_tracks.len().saturating_sub(1));
                if new_idx != app.playlist_tracks_selected {
                    app.playlist_tracks_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistTracksPageUp => {
            if !app.playlist_tracks.is_empty() {
                let new_idx = app.playlist_tracks_selected.saturating_sub(PAGE_SIZE);
                if new_idx != app.playlist_tracks_selected {
                    app.playlist_tracks_selected = new_idx;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistTracksJumpTop => {
            if !app.playlist_tracks.is_empty() && app.playlist_tracks_selected != 0 {
                app.playlist_tracks_selected = 0;
                effects.emit_state(app);
            }
        }
        AppCommand::PlaylistTracksJumpBottom => {
            if !app.playlist_tracks.is_empty() {
                let last = app.playlist_tracks.len().saturating_sub(1);
                if app.playlist_tracks_selected != last {
                    app.playlist_tracks_selected = last;
                    effects.emit_state(app);
                }
            }
        }
        AppCommand::PlaylistTracksPlaySelected => {
            if matches!(app.playlist_mode, PlaylistMode::Tracks)
                && let Some(s) = app.playlist_tracks.get(app.playlist_tracks_selected)
            {
                // 先保存歌曲信息，因为后续会转移所有权
                let song_id = s.id;
                let title = format!("{} - {}", s.name, s.artists);
                app.play_status = format!("获取播放链接中: {title}");

                // 克隆一份给 play_queue（保留 playlist_tracks 给 UI 显示）
                let _old = app.play_queue.set_songs(
                    Arc::clone(&app.playlist_tracks),
                    Some(app.playlist_tracks_selected),
                );
                app.consecutive_unavailable = 0;

                next_song_cache.reset(); // 失效预缓存
                effects.emit_state(app);
                song_request_titles.clear();
                let id = request_tracker.issue(RequestKey::SongUrl, || utils::next_id(req_id));
                song_request_titles.insert(song_id, title);
                effects.send_netease_hi(NeteaseCommand::SongUrl {
                    req_id: id,
                    id: song_id,
                    br: app.play_br,
                });
            }
        }
        _ => return FeatureOutcome::NotMine,
    }

    FeatureOutcome::Handled
}

/// 处理歌单列表 Back 命令
/// 返回 [`FeatureOutcome::Handled`] 表示已在 Playlists 视图内消费 Back（回到列表模式）；
/// [`FeatureOutcome::NotMine`] 表示当前不在 Playlists 视图，Back 与本 handler 无关
pub async fn handle_playlists_back_command(
    cmd: AppCommand,
    app: &mut App,
    playlist_tracks_loader: &mut Option<PlaylistTracksLoad>,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    if matches!(cmd, AppCommand::Back) && matches!(app.view, crate::app::View::Playlists) {
        app.playlist_mode = PlaylistMode::List;
        *playlist_tracks_loader = None;
        refresh_playlist_list_status(app);
        effects.emit_state(app);
        return FeatureOutcome::Handled;
    }
    FeatureOutcome::NotMine
}

/// 处理歌单相关的 NeteaseEvent::Playlists
/// 返回 [`FeatureOutcome::NotMine`] 表示 req_id 过期/不匹配，交由级联后续 handler；
/// 其余情形已消费，返回 [`FeatureOutcome::Handled`]
#[allow(clippy::too_many_arguments)]
pub async fn handle_playlists_event(
    req_id: u64,
    playlists: Vec<crate::domain::model::Playlist>,
    app: &mut App,
    request_tracker: &mut RequestTracker<RequestKey>,
    preload_mgr: &mut PreloadManager,
    effects: &mut CoreEffects,
    next_req_id: &mut u64,
    preload_count: usize,
) -> FeatureOutcome {
    let key = RequestKey::Playlists;
    if !request_tracker.accept(&key, req_id) {
        return FeatureOutcome::NotMine;
    }
    app.playlists = Arc::new(playlists);
    app.playlists_selected = app
        .playlists
        .iter()
        .position(|p| p.special_type == 5 || p.name.contains("我喜欢"))
        .unwrap_or(0);
    app.playlist_mode = PlaylistMode::List;
    app.playlist_tracks = Arc::new(Vec::new());
    app.playlist_tracks_selected = 0;

    // 新增：在调用 start_for_playlists 前记录
    tracing::info!(
        "🎵 [Playlists] 收到歌单列表, 准备调用 start_for_playlists, 当前 playlist_preloads count={}",
        app.playlist_preloads.len()
    );

    preload_mgr
        .start_for_playlists(app, effects, next_req_id, preload_count)
        .await;

    // 新增：调用后记录
    tracing::info!(
        "🎵 [Playlists] start_for_playlists 完成, playlist_preloads count={}",
        app.playlist_preloads.len()
    );

    refresh_playlist_list_status(app);
    effects.emit_state(app);
    FeatureOutcome::Handled
}

/// 处理歌单详情相关的事件（PlaylistTrackIds，用户主动打开歌单的加载流程）
/// 返回 [`FeatureOutcome::Handled`]：已消费——正常推进加载，或该请求属于
/// 预加载管理器、事件已有归属，两种情形级联都应终止；
/// [`FeatureOutcome::NotMine`]：req_id 过期/不匹配的迟到响应，丢弃并放行级联
#[allow(clippy::too_many_arguments)]
pub async fn handle_playlist_detail_event(
    req_id: u64,
    playlist_id: i64,
    ids: Vec<i64>,
    app: &mut App,
    request_tracker: &mut RequestTracker<RequestKey>,
    playlist_tracks_loader: &mut Option<PlaylistTracksLoad>,
    preload_mgr: &PreloadManager,
    effects: &mut CoreEffects,
    next_req_id: &mut u64,
) -> FeatureOutcome {
    // 该请求属于预加载管理器：事件已被预加载子系统接管（reducer 层的预加载
    // 分支在前，正常流程到不了这里，保留作独立调用时的防御），级联终止
    if preload_mgr.owns_req(req_id) {
        return FeatureOutcome::Handled;
    }

    let key = RequestKey::PlaylistDetail;
    if !request_tracker.accept(&key, req_id) {
        return FeatureOutcome::NotMine;
    }
    if ids.is_empty() {
        app.playlists_status = "歌单为空或无法解析".to_owned();
        effects.emit_state(app);
        return FeatureOutcome::Handled;
    }

    app.playlists_status = format!("加载歌单歌曲中... 0/{}", ids.len());
    effects.emit_state(app);

    let mut loader = PlaylistTracksLoad::new(playlist_id, ids);
    let id = request_tracker.issue(RequestKey::PlaylistTracks, || utils::next_id(next_req_id));
    let chunk = loader.next_chunk();
    loader.inflight_req_id = Some(id);
    *playlist_tracks_loader = Some(loader);
    effects.send_netease_hi(NeteaseCommand::SongDetailByIds {
        req_id: id,
        ids: chunk,
    });
    FeatureOutcome::Handled
}

/// 处理歌单歌曲批量加载的事件（Songs，用户主动打开歌单的分块加载流程）
/// 返回 [`FeatureOutcome::Handled`]：已消费——推进/完成分块加载，或该请求
/// 属于预加载管理器、事件已有归属；
/// [`FeatureOutcome::NotMine`]：过期/无关响应（无进行中的加载流程、inflight
/// 不匹配、req_id 过期），丢弃并放行级联
#[allow(clippy::too_many_arguments)]
pub async fn handle_songs_event(
    req_id: u64,
    songs: Vec<crate::domain::model::Song>,
    app: &mut App,
    request_tracker: &mut RequestTracker<RequestKey>,
    playlist_tracks_loader: &mut Option<PlaylistTracksLoad>,
    preload_mgr: &mut PreloadManager,
    effects: &mut CoreEffects,
    next_req_id: &mut u64,
) -> FeatureOutcome {
    // 该请求属于预加载管理器：事件已被预加载子系统接管（同上，防御分支），级联终止
    if preload_mgr.owns_req(req_id) {
        return FeatureOutcome::Handled;
    }

    // 无进行中的分块加载流程：多半是 Back/切换歌单后迟到的过期分块，丢弃
    let Some(loader) = playlist_tracks_loader.as_mut() else {
        return FeatureOutcome::NotMine;
    };
    // 非当前 inflight 分块的响应（上一轮加载的迟到分块），丢弃
    if loader.inflight_req_id != Some(req_id) {
        return FeatureOutcome::NotMine;
    }
    if !request_tracker.accept(&RequestKey::PlaylistTracks, req_id) {
        return FeatureOutcome::NotMine;
    }
    loader.inflight_req_id = None;
    loader.songs.extend(songs);

    app.playlists_status = format!("加载歌单歌曲中... {}/{}", loader.songs.len(), loader.total);
    effects.emit_state(app);

    if loader.is_done() {
        let Some(loader) = playlist_tracks_loader.take() else {
            tracing::warn!("pending_playlist_tracks 丢失（已完成但无法 take）");
            return FeatureOutcome::Handled;
        };
        let playlist_id = loader.playlist_id;
        let songs = loader.songs;

        // 更新预加载缓存
        // 克隆保存到预加载缓存（缓存自身持有独立 Vec）
        // playlist_tracks 与 play_queue 通过 Arc 共享同一份 songs，无需再克隆
        if let std::collections::hash_map::Entry::Occupied(mut entry) =
            app.playlist_preloads.entry(playlist_id)
        {
            use crate::core::infra::preload_pub as preload;
            entry.insert(PlaylistPreload {
                status: PreloadStatus::Completed,
                songs: songs.clone(),
            });
            preload::update_preload_summary(app);
        }

        // 队列/曲目共享同一 Arc：一次分配，双处引用
        let songs = Arc::new(songs);
        app.playlist_tracks = Arc::clone(&songs);
        app.playlist_tracks_selected = 0;
        app.playlist_mode = PlaylistMode::Tracks;

        let _old = app.play_queue.set_songs(songs, Some(0));
        app.consecutive_unavailable = 0;

        app.playlists_status = format!("歌曲: {} 首（p 播放）", app.playlist_tracks.len());
        effects.emit_state(app);
        FeatureOutcome::Handled
    } else {
        let id = request_tracker.issue(RequestKey::PlaylistTracks, || utils::next_id(next_req_id));
        let chunk = loader.next_chunk();
        loader.inflight_req_id = Some(id);
        effects.send_netease_hi(NeteaseCommand::SongDetailByIds {
            req_id: id,
            ids: chunk,
        });
        FeatureOutcome::Handled
    }
}

/// 刷新歌单列表状态文本
pub fn refresh_playlist_list_status(app: &mut App) {
    if matches!(app.view, crate::app::View::Playlists)
        && matches!(app.playlist_mode, PlaylistMode::List)
    {
        // 计算普通歌单数量（排除"我喜欢的音乐"）
        let normal_count = app.playlists.iter().filter(|p| p.special_type != 5).count();

        let mut s = format!("歌单[{}]（已选中我喜欢的音乐，回车打开）", normal_count);
        if !app.preload_summary.is_empty() {
            s.push_str(" | ");
            s.push_str(&app.preload_summary);
        }
        app.playlists_status = s;
    }
}

#[cfg(test)]
mod tests {
    use super::{PlaylistTracksLoad, handle_playlist_detail_event, handle_songs_event};
    use crate::app::{App, Playlist};
    use crate::core::infra::{PreloadManager, RequestKey, RequestTracker};
    use crate::core::{CoreEffects, FeatureOutcome};
    use std::sync::Arc;

    fn song(id: i64) -> crate::domain::model::Song {
        crate::domain::model::Song {
            id,
            name: format!("song-{id}"),
            artists: "artist".to_owned(),
            ..Default::default()
        }
    }

    /// 锁定 Songs 事件语义：过期/无关分块响应 → NotMine（旧编码 Some(false)，
    /// 曾被 reducer 层一律吞成 handled）；当前 inflight 分块 → Handled
    #[tokio::test]
    async fn stale_songs_event_is_not_mine() {
        let mut app = App::default();
        let mut tracker = RequestTracker::new();
        let mut effects = CoreEffects::default();
        let mut preload_mgr = PreloadManager::default();
        let mut next_req_id = 1u64;
        let initial_status = app.playlists_status.clone();

        // 无进行中的分块加载流程（如 Back 清掉 loader 后迟到的分块）→ NotMine
        let mut loader: Option<PlaylistTracksLoad> = None;
        let outcome = handle_songs_event(
            999,
            vec![song(1)],
            &mut app,
            &mut tracker,
            &mut loader,
            &mut preload_mgr,
            &mut effects,
            &mut next_req_id,
        )
        .await;
        assert!(matches!(outcome, FeatureOutcome::NotMine));
        // 过期响应不得触碰任何状态
        assert_eq!(app.playlists_status, initial_status);

        let stale_id = tracker.issue(RequestKey::PlaylistTracks, || 1);
        let fresh_id = tracker.issue(RequestKey::PlaylistTracks, || 2);
        let mut l = PlaylistTracksLoad::new(5, vec![10, 20]);
        let _ = l.next_chunk(); // 模拟首块请求已发出（cursor 已覆盖全部 2 首）
        let mut loader = Some(l);

        // req_id 过期（tracker 待态已被下一轮请求覆盖）→ NotMine
        loader.as_mut().unwrap().inflight_req_id = Some(stale_id);
        let outcome = handle_songs_event(
            stale_id,
            vec![song(10)],
            &mut app,
            &mut tracker,
            &mut loader,
            &mut preload_mgr,
            &mut effects,
            &mut next_req_id,
        )
        .await;
        assert!(matches!(outcome, FeatureOutcome::NotMine));

        // inflight 不匹配（上一轮加载的迟到分块）→ NotMine
        let outcome = handle_songs_event(
            999,
            vec![song(10)],
            &mut app,
            &mut tracker,
            &mut loader,
            &mut preload_mgr,
            &mut effects,
            &mut next_req_id,
        )
        .await;
        assert!(matches!(outcome, FeatureOutcome::NotMine));

        // 对照：当前 inflight 分块 → Handled（本次分块收齐，完成加载）
        loader.as_mut().unwrap().inflight_req_id = Some(fresh_id);
        let outcome = handle_songs_event(
            fresh_id,
            vec![song(10), song(20)],
            &mut app,
            &mut tracker,
            &mut loader,
            &mut preload_mgr,
            &mut effects,
            &mut next_req_id,
        )
        .await;
        assert!(matches!(outcome, FeatureOutcome::Handled));
        assert_eq!(app.playlists_status, "歌曲: 2 首（p 播放）");
        assert_eq!(app.playlist_tracks.len(), 2);
    }

    /// 锁定 PlaylistTrackIds 预加载接管分支：属于预加载管理器的请求 → Handled
    /// （旧编码 Some(false)「由预加载管理器处理」，级联应终止而非放行）
    #[tokio::test]
    async fn preload_owned_detail_event_is_handled() {
        let mut app = App {
            playlists: Arc::new(vec![Playlist {
                id: 5,
                name: "预加载目标歌单".to_owned(),
                track_count: 0,
                special_type: 0,
            }]),
            ..Default::default()
        };
        let mut preload_mgr = PreloadManager::default();
        let mut tracker = RequestTracker::new();
        let mut loader: Option<PlaylistTracksLoad> = None;
        let mut effects = CoreEffects::default();
        let mut req_id = 1u64;

        preload_mgr
            .start_for_playlists(&mut app, &mut effects, &mut req_id, 1)
            .await;
        // start_for_playlists 经 next_id 从 1 起发出首个预加载请求 → rid = 1
        let rid = 1;
        assert!(preload_mgr.owns_req(rid), "预加载管理器应已登记该请求");

        let outcome = handle_playlist_detail_event(
            rid,
            5,
            vec![1, 2],
            &mut app,
            &mut tracker,
            &mut loader,
            &preload_mgr,
            &mut effects,
            &mut req_id,
        )
        .await;

        // 预加载管理器已接管该请求：事件已有归属，级联终止；
        // 用户发起的详情加载流程不得被误启动（状态保持默认）
        assert!(matches!(outcome, FeatureOutcome::Handled));
        assert_eq!(app.playlists_status, "等待登录后加载歌单");
    }
}
