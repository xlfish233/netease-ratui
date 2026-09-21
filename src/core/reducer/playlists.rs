use super::{CoreState, UiAction};
use crate::core::FeatureOutcome;
use crate::core::effects::CoreEffects;
use crate::features::playlists as playlists_handlers;
use crate::messages::app::AppCommand;
use crate::netease::actor::NeteaseEvent;

pub use playlists_handlers::PlaylistTracksLoad;

pub async fn handle_ui(
    cmd: &AppCommand,
    state: &mut CoreState,
    effects: &mut CoreEffects,
) -> UiAction {
    match cmd {
        AppCommand::PlaylistsMoveUp
        | AppCommand::PlaylistsMoveDown
        | AppCommand::PlaylistsMoveTo { .. }
        | AppCommand::PlaylistsPageDown
        | AppCommand::PlaylistsPageUp
        | AppCommand::PlaylistsJumpTop
        | AppCommand::PlaylistsJumpBottom
        | AppCommand::PlaylistsOpenSelected
        | AppCommand::PlaylistTracksMoveUp
        | AppCommand::PlaylistTracksMoveDown
        | AppCommand::PlaylistTracksMoveTo { .. }
        | AppCommand::PlaylistTracksPageDown
        | AppCommand::PlaylistTracksPageUp
        | AppCommand::PlaylistTracksJumpTop
        | AppCommand::PlaylistTracksJumpBottom
        | AppCommand::PlaylistTracksPlaySelected => {
            let playlist_cmd = match cmd {
                AppCommand::PlaylistsMoveUp => AppCommand::PlaylistsMoveUp,
                AppCommand::PlaylistsMoveDown => AppCommand::PlaylistsMoveDown,
                AppCommand::PlaylistsMoveTo { index } => {
                    AppCommand::PlaylistsMoveTo { index: *index }
                }
                AppCommand::PlaylistsPageDown => AppCommand::PlaylistsPageDown,
                AppCommand::PlaylistsPageUp => AppCommand::PlaylistsPageUp,
                AppCommand::PlaylistsJumpTop => AppCommand::PlaylistsJumpTop,
                AppCommand::PlaylistsJumpBottom => AppCommand::PlaylistsJumpBottom,
                AppCommand::PlaylistsOpenSelected => AppCommand::PlaylistsOpenSelected,
                AppCommand::PlaylistTracksMoveUp => AppCommand::PlaylistTracksMoveUp,
                AppCommand::PlaylistTracksMoveDown => AppCommand::PlaylistTracksMoveDown,
                AppCommand::PlaylistTracksMoveTo { index } => {
                    AppCommand::PlaylistTracksMoveTo { index: *index }
                }
                AppCommand::PlaylistTracksPageDown => AppCommand::PlaylistTracksPageDown,
                AppCommand::PlaylistTracksPageUp => AppCommand::PlaylistTracksPageUp,
                AppCommand::PlaylistTracksJumpTop => AppCommand::PlaylistTracksJumpTop,
                AppCommand::PlaylistTracksJumpBottom => AppCommand::PlaylistTracksJumpBottom,
                AppCommand::PlaylistTracksPlaySelected => AppCommand::PlaylistTracksPlaySelected,
                _ => unreachable!("checked by outer match"),
            };
            playlists_handlers::handle_playlists_command(
                playlist_cmd,
                &mut state.app,
                &mut state.req_id,
                &mut state.request_tracker,
                &mut state.song_request_titles,
                &mut state.playlist_tracks_loader,
                &mut state.preload_mgr,
                effects,
                &mut state.next_song_cache,
            )
            .await;
            UiAction::Handled
        }
        AppCommand::Back => {
            // 非 Playlists 视图的 Back 与歌单无关（此前无论返回值一律按
            // Handled 吞掉；现按真实意图放行级联——后续 handler 目前均不
            // 匹配 Back，运行时行为不变）
            match playlists_handlers::handle_playlists_back_command(
                AppCommand::Back,
                &mut state.app,
                &mut state.playlist_tracks_loader,
                effects,
            )
            .await
            {
                FeatureOutcome::Handled => UiAction::Handled,
                FeatureOutcome::NotMine | FeatureOutcome::Logout => UiAction::NotHandled,
            }
        }
        _ => UiAction::NotHandled,
    }
}

pub async fn handle_netease_event(
    evt: &NeteaseEvent,
    state: &mut CoreState,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    match evt {
        NeteaseEvent::Playlists { req_id, playlists } => {
            playlists_handlers::handle_playlists_event(
                *req_id,
                playlists.clone(),
                &mut state.app,
                &mut state.request_tracker,
                &mut state.preload_mgr,
                effects,
                &mut state.req_id,
                state.settings.preload_count,
            )
            .await
        }
        NeteaseEvent::PlaylistTrackIds {
            req_id,
            playlist_id,
            ids,
        } => {
            if state.preload_mgr.owns_req(*req_id)
                && state
                    .preload_mgr
                    .on_playlist_track_ids(
                        &mut state.app,
                        effects,
                        &mut state.req_id,
                        *req_id,
                        *playlist_id,
                        ids,
                    )
                    .await
            {
                playlists_handlers::refresh_playlist_list_status(&mut state.app);
                effects.emit_state(&state.app);
                return FeatureOutcome::Handled;
            }

            // 用户发起的歌单详情流程。此前此处把 Some(true)/Some(false) 一律
            // 吞成 handled；现由 feature 层直接返回明确语义：
            // Handled=已消费推进，或该请求属预加载管理器（事件已有归属）；
            // NotMine=req_id 过期的迟到响应，丢弃并放行级联（下游无人认领）
            playlists_handlers::handle_playlist_detail_event(
                *req_id,
                *playlist_id,
                ids.clone(),
                &mut state.app,
                &mut state.request_tracker,
                &mut state.playlist_tracks_loader,
                &state.preload_mgr,
                effects,
                &mut state.req_id,
            )
            .await
        }
        NeteaseEvent::Songs { req_id, songs } => {
            if state.preload_mgr.owns_req(*req_id)
                && state
                    .preload_mgr
                    .on_songs(&mut state.app, effects, &mut state.req_id, *req_id, songs)
                    .await
            {
                playlists_handlers::refresh_playlist_list_status(&mut state.app);
                effects.emit_state(&state.app);
                return FeatureOutcome::Handled;
            }

            // 同上：过期分块（无加载流程/inflight 不匹配/req_id 过期）→ NotMine
            playlists_handlers::handle_songs_event(
                *req_id,
                songs.clone(),
                &mut state.app,
                &mut state.request_tracker,
                &mut state.playlist_tracks_loader,
                &mut state.preload_mgr,
                effects,
                &mut state.req_id,
            )
            .await
        }
        _ => FeatureOutcome::NotMine,
    }
}

#[cfg(test)]
mod tests {
    use super::handle_ui;
    use crate::app::{Playlist, PlaylistMode, View};
    use crate::core::effects::CoreEffect;
    use crate::core::infra::RequestKey;
    use crate::core::reducer::{CoreState, UiAction};
    use crate::messages::app::AppCommand;
    use crate::netease::actor::NeteaseCommand;
    use std::sync::Arc;

    #[tokio::test]
    async fn playlists_open_selected_requests_detail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        state.app.playlists = Arc::new(vec![Playlist {
            id: 1,
            name: "test".to_owned(),
            track_count: 0,
            special_type: 0,
        }]);
        state.app.playlists_selected = 0;
        state.app.playlist_mode = PlaylistMode::List;

        let outcome = handle_ui(&AppCommand::PlaylistsOpenSelected, &mut state, &mut effects).await;

        assert!(matches!(outcome, UiAction::Handled));
        assert_eq!(state.app.playlists_status, "加载歌单歌曲中...");
        assert_eq!(
            state
                .request_tracker
                .get_pending(&RequestKey::PlaylistDetail),
            Some(1)
        );
        assert!(effects.actions.iter().any(|effect| {
            matches!(
                effect,
                CoreEffect::SendNeteaseHi {
                    cmd: NeteaseCommand::PlaylistDetail { playlist_id: 1, .. },
                    ..
                }
            )
        }));
    }

    /// Back 命令级联语义：Playlists 视图内由歌单 handler 消费；视图外不得
    /// 由本 handler 吞掉（旧行为无论视图一律 Handled，语义修正后放行级联）
    #[tokio::test]
    async fn back_outside_playlists_view_is_not_handled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 非 Playlists 视图：Back 与歌单无关，放行级联
        state.app.view = View::Search;
        let outcome = handle_ui(&AppCommand::Back, &mut state, &mut effects).await;
        assert!(matches!(outcome, UiAction::NotHandled));

        // Playlists 视图：Back 回到列表模式，由本 handler 消费
        state.app.view = View::Playlists;
        state.app.playlist_mode = PlaylistMode::Tracks;
        let outcome = handle_ui(&AppCommand::Back, &mut state, &mut effects).await;
        assert!(matches!(outcome, UiAction::Handled));
        assert!(matches!(state.app.playlist_mode, PlaylistMode::List));
    }
}
