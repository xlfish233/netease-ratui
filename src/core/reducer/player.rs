use super::{CoreState, UiAction};
use crate::audio_worker::{AudioCommand, AudioEvent};
use crate::core::FeatureOutcome;
use crate::core::effects::CoreEffects;
use crate::core::infra::RequestKey;
use crate::features::player;
use crate::messages::app::AppCommand;
use crate::netease::actor::NeteaseEvent;

pub async fn handle_ui(
    cmd: &AppCommand,
    state: &mut CoreState,
    effects: &mut CoreEffects,
) -> UiAction {
    let control_cmd = match cmd {
        AppCommand::PlayerTogglePause => AppCommand::PlayerTogglePause,
        AppCommand::PlayerStop => AppCommand::PlayerStop,
        AppCommand::PlayerPrev => AppCommand::PlayerPrev,
        AppCommand::PlayerNext => AppCommand::PlayerNext,
        AppCommand::PlayerSeekBackwardMs { ms } => AppCommand::PlayerSeekBackwardMs { ms: *ms },
        AppCommand::PlayerSeekForwardMs { ms } => AppCommand::PlayerSeekForwardMs { ms: *ms },
        AppCommand::PlayerSeekAbsoluteMs { ms } => AppCommand::PlayerSeekAbsoluteMs { ms: *ms },
        _ => return UiAction::NotHandled,
    };

    let mut ctx = player::control::PlayerControlCtx {
        req_id: &mut state.req_id,
        request_tracker: &mut state.request_tracker,
        song_request_titles: &mut state.song_request_titles,
        next_song_cache: &mut state.next_song_cache,
        effects,
    };
    player::control::handle_player_control_command(control_cmd, &mut state.app, &mut ctx).await;

    UiAction::Handled
}

pub async fn handle_netease_event(
    evt: &NeteaseEvent,
    state: &mut CoreState,
    effects: &mut CoreEffects,
) -> FeatureOutcome {
    match evt {
        NeteaseEvent::SongUrlUnavailable { req_id, id } => {
            // 检查是否为预缓存请求
            if state.next_song_cache.owns_req(*req_id) {
                // 预缓存失败，静默忽略
                tracing::debug!(req_id, song_id = id, "预缓存歌曲无可用链接");
                return FeatureOutcome::Handled;
            }

            // 检查 req_id 是否过期
            if !state.request_tracker.accept(&RequestKey::SongUrl, *req_id) {
                return FeatureOutcome::NotMine;
            }

            // 自动播放下一首
            tracing::info!(song_id = id, "歌曲无可用播放链接，自动跳转到下一首");
            state.app.play_status = "歌曲不可播放，自动跳过...".to_owned();

            // 清理该歌曲的请求标题（如果有）
            state.song_request_titles.remove(id);

            skip_unavailable_to_next(state, effects).await;
            FeatureOutcome::Handled
        }
        NeteaseEvent::Error { req_id, error } => {
            // 预缓存请求失败：清掉 pending 以允许后续重试
            if state.next_song_cache.on_error(*req_id) {
                tracing::warn!(req_id, "预缓存失败: {}", error);
                return FeatureOutcome::Handled;
            }

            // 只拦截当前有效的播放链接请求；其余错误（登录/搜索/预加载等）
            // 返回 NotMine，交由级联后续 handler 处理
            if !state.request_tracker.accept(&RequestKey::SongUrl, *req_id) {
                return FeatureOutcome::NotMine;
            }

            // 获取播放链接失败（如网络错误）：与无可用链接一致自动跳过，
            // 否则 play_status 会永久停留在「获取播放链接中」
            tracing::warn!(req_id, err = %error, "获取播放链接失败，自动跳转到下一首");
            state.app.play_status = "获取链接失败，自动跳过...".to_owned();

            // 错误事件不携带歌曲 ID，清空请求标题表（每次发请求前都会整体重建）
            state.song_request_titles.clear();

            skip_unavailable_to_next(state, effects).await;
            FeatureOutcome::Handled
        }
        NeteaseEvent::SongUrl { req_id, song_url } => {
            if state.next_song_cache.owns_req(*req_id) {
                state
                    .next_song_cache
                    .on_song_url(*req_id, song_url, effects, &state.app);
                return FeatureOutcome::Handled;
            }

            if !state.request_tracker.accept(&RequestKey::SongUrl, *req_id) {
                return FeatureOutcome::NotMine;
            }

            if let Some(title) = state.song_request_titles.remove(&song_url.id) {
                let duration_ms = state
                    .app
                    .play_queue
                    .songs()
                    .iter()
                    .find(|song| song.id == song_url.id)
                    .and_then(|song| song.duration_ms);
                state.app.play_status = format!("已获取链接，准备缓存: {title}");
                state.app.play_song_id = Some(song_url.id);
                effects.emit_state(&state.app);
                effects.send_audio_warn(
                    AudioCommand::PlayTrack {
                        id: song_url.id,
                        br: state.app.play_br,
                        url: song_url.url.clone(),
                        title,
                        duration_ms,
                    },
                    "AudioWorker 通道已关闭：PlayTrack 发送失败",
                );
            }

            FeatureOutcome::Handled
        }
        _ => FeatureOutcome::NotMine,
    }
}

/// SongUrlUnavailable / 获取链接失败后共用的自动跳过逻辑：
/// 连续不可播计数守卫（列表播满一圈则停止）→ 单曲循环先顺序推进 → 请求下一首。
async fn skip_unavailable_to_next(state: &mut CoreState, effects: &mut CoreEffects) {
    // 连续不可播放守卫：跳满一整圈仍无一可用（列表/单曲循环/随机模式下
    // 自动跳过会无限循环请求），停止播放而不是发起下一轮请求风暴
    state.app.consecutive_unavailable = state.app.consecutive_unavailable.saturating_add(1);
    let queue_len = state.app.play_queue.songs().len();
    if queue_len > 0 && state.app.consecutive_unavailable as usize >= queue_len {
        tracing::warn!(
            consecutive = state.app.consecutive_unavailable,
            "队列中歌曲均不可播放，停止自动跳过"
        );
        state.app.play_status = "列表歌曲均不可播放".to_owned();
        state.app.consecutive_unavailable = 0;
        state.app.play_queue.clear_cursor();
        effects.send_audio_warn(AudioCommand::Stop, "AudioWorker 通道已关闭：Stop 发送失败");
        effects.emit_state(&state.app);
        return;
    }

    // 单曲循环下 next_index 会原地重复同一首不可播歌曲，先按列表顺序跳过一次
    if matches!(state.app.play_mode, crate::app::PlayMode::SingleLoop) {
        state.app.play_queue.advance_cursor_wrapping();
    }

    // 自动播放下一首
    let ctx = player::audio::AudioEventCtx {
        request_tracker: &mut state.request_tracker,
        song_request_titles: &mut state.song_request_titles,
        req_id: &mut state.req_id,
        next_song_cache: &mut state.next_song_cache,
    };
    player::playback::play_next(
        &mut state.app,
        ctx.request_tracker,
        ctx.song_request_titles,
        ctx.req_id,
        ctx.next_song_cache,
        effects,
    )
    .await;

    effects.emit_state(&state.app);
}

pub async fn handle_audio_event(evt: AudioEvent, state: &mut CoreState, effects: &mut CoreEffects) {
    let is_stopped = matches!(evt, AudioEvent::Stopped);

    let mut ctx = player::audio::AudioEventCtx {
        request_tracker: &mut state.request_tracker,
        song_request_titles: &mut state.song_request_titles,
        req_id: &mut state.req_id,
        next_song_cache: &mut state.next_song_cache,
    };
    player::audio::handle_audio_event(&mut state.app, evt, &mut ctx, effects).await;

    if is_stopped {
        state.next_song_cache.reset();
    }

    effects.emit_state(&state.app);
}

#[cfg(test)]
mod tests {
    use super::handle_netease_event;
    use crate::audio_worker::AudioCommand;
    use crate::core::FeatureOutcome;
    use crate::core::effects::CoreEffect;
    use crate::core::infra::RequestKey;
    use crate::core::reducer::CoreState;
    use crate::domain::model::SongUrl;
    use crate::netease::actor::NeteaseEvent;
    use std::sync::Arc;

    #[tokio::test]
    async fn song_url_starts_playback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        let req_id = 42;
        state.request_tracker.issue(RequestKey::SongUrl, || req_id);
        state
            .song_request_titles
            .insert(7, "artist - title".to_owned());

        let handled = handle_netease_event(
            &NeteaseEvent::SongUrl {
                req_id,
                song_url: SongUrl {
                    id: 7,
                    url: "http://example.com".to_owned(),
                },
            },
            &mut state,
            &mut effects,
        )
        .await;

        assert!(matches!(handled, FeatureOutcome::Handled));
        assert_eq!(
            state.app.play_status,
            "已获取链接，准备缓存: artist - title"
        );
        assert_eq!(state.app.play_song_id, Some(7));
        assert!(effects.actions.iter().any(|effect| {
            matches!(
                effect,
                CoreEffect::SendAudio {
                    cmd: AudioCommand::PlayTrack { id: 7, .. },
                    ..
                }
            )
        }));
    }

    #[tokio::test]
    async fn outdated_song_url_is_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        state.request_tracker.issue(RequestKey::SongUrl, || 1);
        state.song_request_titles.insert(1, "old".to_owned());
        state.request_tracker.issue(RequestKey::SongUrl, || 2);
        state.song_request_titles.insert(1, "new".to_owned());

        let stale = NeteaseEvent::SongUrl {
            req_id: 1,
            song_url: SongUrl {
                id: 1,
                url: "stale".to_owned(),
            },
        };
        let handled_stale = handle_netease_event(&stale, &mut state, &mut effects).await;
        assert!(matches!(handled_stale, FeatureOutcome::NotMine));
        assert_eq!(state.app.play_song_id, None);
        assert_eq!(
            state.song_request_titles.get(&1).map(String::as_str),
            Some("new")
        );

        let fresh = NeteaseEvent::SongUrl {
            req_id: 2,
            song_url: SongUrl {
                id: 1,
                url: "fresh".to_owned(),
            },
        };
        let handled_fresh = handle_netease_event(&fresh, &mut state, &mut effects).await;
        assert!(matches!(handled_fresh, FeatureOutcome::Handled));
        assert_eq!(state.app.play_song_id, Some(1));
        assert_eq!(state.app.play_status, "已获取链接，准备缓存: new");
        assert!(!state.song_request_titles.contains_key(&1));
    }

    fn song(id: i64) -> crate::domain::model::Song {
        crate::domain::model::Song {
            id,
            name: format!("song-{id}"),
            artists: "artist".to_owned(),
            ..Default::default()
        }
    }

    fn extract_song_url_req(
        effects: &crate::core::effects::CoreEffects,
        song_id: i64,
    ) -> Option<u64> {
        effects.actions.iter().find_map(|effect| match effect {
            CoreEffect::SendNeteaseHi {
                cmd: crate::netease::actor::NeteaseCommand::SongUrl { req_id, id, .. },
                ..
            } if *id == song_id => Some(*req_id),
            _ => None,
        })
    }

    #[tokio::test]
    async fn unavailable_songs_stop_after_full_queue_cycle() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 默认 ListLoop 模式，3 首歌的队列
        state
            .app
            .play_queue
            .set_songs(Arc::new(vec![song(1), song(2), song(3)]), Some(0));

        // 第 1 首不可播 → 应跳到第 2 首（发出第 2 首的 SongUrl 请求）
        let req1 = 100;
        state.request_tracker.issue(RequestKey::SongUrl, || req1);
        state.song_request_titles.insert(1, "song-1".to_owned());
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::SongUrlUnavailable {
                    req_id: req1,
                    id: 1
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));
        // 跳过后 request_play_at_index 会把状态覆写为拉取下一首的提示
        assert_eq!(state.app.play_status, "获取播放链接中: song-2 - artist");
        let req2 = extract_song_url_req(&effects, 2).expect("应请求第 2 首");

        // 第 2 首不可播 → 跳到第 3 首
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::SongUrlUnavailable {
                    req_id: req2,
                    id: 2
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));
        let req3 = extract_song_url_req(&effects, 3).expect("应请求第 3 首");

        // 第 3 首也不可播 → 连续 3 次 = 队列长度 → 停止而非无限循环
        let before = effects.actions.len();
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::SongUrlUnavailable {
                    req_id: req3,
                    id: 3
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));
        assert_eq!(state.app.play_status, "列表歌曲均不可播放");
        assert!(state.app.play_queue.current_index().is_none());
        assert_eq!(state.app.consecutive_unavailable, 0);
        assert!(effects.actions.iter().skip(before).any(|effect| {
            matches!(
                effect,
                CoreEffect::SendAudio {
                    cmd: AudioCommand::Stop,
                    ..
                }
            )
        }));
        // 停止后不再发起新的 SongUrl 请求
        assert!(
            !effects
                .actions
                .iter()
                .skip(before)
                .any(|effect| matches!(effect, CoreEffect::SendNeteaseHi { .. }))
        );
    }

    #[tokio::test]
    async fn single_loop_unavailable_skips_forward_not_repeat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 单曲循环，3 首歌，当前第 1 首
        state
            .app
            .play_queue
            .set_songs(Arc::new(vec![song(1), song(2), song(3)]), Some(0));
        state
            .app
            .play_queue
            .set_mode(crate::app::PlayMode::SingleLoop);
        state.app.play_mode = crate::app::PlayMode::SingleLoop;

        let req1 = 200;
        state.request_tracker.issue(RequestKey::SongUrl, || req1);
        state.song_request_titles.insert(1, "song-1".to_owned());
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::SongUrlUnavailable {
                    req_id: req1,
                    id: 1
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));

        // 不应原地重复请求第 1 首，而是顺序跳过到第 2 首
        assert!(extract_song_url_req(&effects, 2).is_some());
        assert!(extract_song_url_req(&effects, 1).is_none());
    }

    #[tokio::test]
    async fn song_url_error_skips_to_next_song() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 3 首歌的队列，第 1 首获取链接失败
        state
            .app
            .play_queue
            .set_songs(Arc::new(vec![song(1), song(2), song(3)]), Some(0));
        let req1 = 101;
        state.request_tracker.issue(RequestKey::SongUrl, || req1);
        state.song_request_titles.insert(1, "song-1".to_owned());

        let handled = handle_netease_event(
            &NeteaseEvent::Error {
                req_id: req1,
                error: crate::error::MessageError::other("网络错误"),
            },
            &mut state,
            &mut effects,
        )
        .await;

        assert!(matches!(handled, FeatureOutcome::Handled));
        // 失败歌曲的请求标题被清理，不再泄漏
        assert!(!state.song_request_titles.contains_key(&1));
        // 发出下一首的 SongUrl 请求，而不是停在「获取播放链接中」
        assert!(extract_song_url_req(&effects, 2).is_some());
        // 跳过后 request_play_at_index 会把状态覆写为拉取下一首的提示
        assert_eq!(state.app.play_status, "获取播放链接中: song-2 - artist");
    }

    #[tokio::test]
    async fn song_url_error_full_cycle_stops() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 2 首歌均获取链接失败 → 连续失败数达到队列长度 → 停止
        state
            .app
            .play_queue
            .set_songs(Arc::new(vec![song(1), song(2)]), Some(0));
        let req1 = 201;
        state.request_tracker.issue(RequestKey::SongUrl, || req1);
        state.song_request_titles.insert(1, "song-1".to_owned());
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::Error {
                    req_id: req1,
                    error: crate::error::MessageError::other("超时"),
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));
        // 跳过时 request_play_at_index 会插入第 2 首的标题并发起请求
        let req2 = extract_song_url_req(&effects, 2).expect("应请求第 2 首");

        let before = effects.actions.len();
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::Error {
                    req_id: req2,
                    error: crate::error::MessageError::other("超时"),
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::Handled
        ));
        assert_eq!(state.app.play_status, "列表歌曲均不可播放");
        assert!(state.app.play_queue.current_index().is_none());
        assert_eq!(state.app.consecutive_unavailable, 0);
        // 请求标题表清空，不再泄漏
        assert!(state.song_request_titles.is_empty());
        assert!(effects.actions.iter().skip(before).any(|effect| {
            matches!(
                effect,
                CoreEffect::SendAudio {
                    cmd: AudioCommand::Stop,
                    ..
                }
            )
        }));
        // 停止后不再发起新的 SongUrl 请求
        assert!(
            !effects
                .actions
                .iter()
                .skip(before)
                .any(|effect| matches!(effect, CoreEffect::SendNeteaseHi { .. }))
        );
    }

    #[tokio::test]
    async fn non_song_url_error_falls_through() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        // 两次 issue 后 req_id=1 已过期；999 从未发起
        state.request_tracker.issue(RequestKey::SongUrl, || 1);
        state.request_tracker.issue(RequestKey::SongUrl, || 2);
        state.song_request_titles.insert(1, "song-1".to_owned());
        state.app.play_status = "获取播放链接中: song-1 - artist".to_owned();

        // 过期的 SongUrl 错误 → 返回 NotMine 交给级联后续 handler
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::Error {
                    req_id: 1,
                    error: crate::error::MessageError::other("过期"),
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::NotMine
        ));
        // 非 SongUrl 请求的错误 → 返回 NotMine
        assert!(matches!(
            handle_netease_event(
                &NeteaseEvent::Error {
                    req_id: 999,
                    error: crate::error::MessageError::other("搜索失败"),
                },
                &mut state,
                &mut effects
            )
            .await,
            FeatureOutcome::NotMine
        ));
        // 状态未被改动
        assert_eq!(state.app.play_status, "获取播放链接中: song-1 - artist");
        assert!(state.song_request_titles.contains_key(&1));
    }

    #[tokio::test]
    async fn prefetch_song_url_error_is_silently_handled() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut state = CoreState::new(dir.path());
        let mut effects = crate::core::effects::CoreEffects::default();

        state
            .app
            .play_queue
            .set_songs(Arc::new(vec![song(1), song(2)]), Some(0));
        state
            .next_song_cache
            .prefetch_next(&state.app, &mut effects, &mut state.req_id)
            .await;
        let prefetch_req = effects
            .actions
            .iter()
            .find_map(|effect| match effect {
                CoreEffect::SendNeteaseLo {
                    cmd: crate::netease::actor::NeteaseCommand::SongUrl { req_id, .. },
                    ..
                } => Some(*req_id),
                _ => None,
            })
            .expect("应发出预缓存请求");

        let handled = handle_netease_event(
            &NeteaseEvent::Error {
                req_id: prefetch_req,
                error: crate::error::MessageError::other("网络错误"),
            },
            &mut state,
            &mut effects,
        )
        .await;

        // 预缓存失败被静默处理：不跳歌、不停播
        assert!(matches!(handled, FeatureOutcome::Handled));
        assert_eq!(state.app.play_queue.current_index(), Some(0));
        assert!(!effects.actions.iter().any(|effect| {
            matches!(
                effect,
                CoreEffect::SendAudio {
                    cmd: AudioCommand::Stop,
                    ..
                }
            )
        }));
    }
}
