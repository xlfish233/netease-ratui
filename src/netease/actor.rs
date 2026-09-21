use crate::domain::model::{Account, LoginStatus, LyricLine, Playlist, Song, SongUrl};
use crate::error::MessageError;
use crate::netease::models::convert::ModelError;
use crate::netease::models::{convert, dto};
use crate::netease::{NeteaseClient, NeteaseClientConfig};

use serde_json::Value;
use tokio::sync::mpsc;

async fn emit_error(
    tx_evt: &mpsc::Sender<NeteaseEvent>,
    req_id: u64,
    ctx: &'static str,
    err: MessageError,
) {
    tracing::warn!(req_id, ctx, err = %err, "NeteaseActor 请求失败");
    let _ = tx_evt
        .send(NeteaseEvent::Error { req_id, error: err })
        .await;
}

// 辅助函数：将 ModelError 转换为 MessageError
fn model_error_to_message(err: ModelError) -> MessageError {
    MessageError::other(err.to_string())
}

#[derive(Debug)]
pub enum NeteaseCommand {
    Init {
        req_id: u64,
    },
    #[allow(dead_code)]
    EnsureAnonymous {
        req_id: u64,
    },
    LoginQrKey {
        req_id: u64,
    },
    LoginQrCheck {
        req_id: u64,
        key: String,
    },
    UserAccount {
        req_id: u64,
    },
    UserPlaylists {
        req_id: u64,
        uid: i64,
    },
    PlaylistDetail {
        req_id: u64,
        playlist_id: i64,
    },
    SongDetailByIds {
        req_id: u64,
        ids: Vec<i64>,
    },
    CloudSearchSongs {
        req_id: u64,
        keywords: String,
        limit: i64,
        offset: i64,
    },
    SongUrl {
        req_id: u64,
        id: i64,
        br: i64,
    },
    Lyric {
        req_id: u64,
        song_id: i64,
    },
    LogoutLocal {
        req_id: u64,
    },
    LoginSetCookie {
        req_id: u64,
        music_u: String,
    },
}

#[derive(Debug)]
pub enum NeteaseEvent {
    ClientReady {
        req_id: u64,
        logged_in: bool,
    },
    AnonymousReady {
        req_id: u64,
    },
    LoginQrKey {
        req_id: u64,
        unikey: String,
    },
    LoginQrStatus {
        req_id: u64,
        status: LoginStatus,
    },
    Account {
        req_id: u64,
        account: Account,
    },
    Playlists {
        req_id: u64,
        playlists: Vec<Playlist>,
    },
    PlaylistTrackIds {
        req_id: u64,
        playlist_id: i64,
        ids: Vec<i64>,
    },
    Songs {
        req_id: u64,
        songs: Vec<Song>,
    },
    SearchSongs {
        req_id: u64,
        songs: Vec<Song>,
    },
    SongUrl {
        req_id: u64,
        song_url: SongUrl,
    },
    /// 歌曲 URL 不可用（版权限制、VIP 专享等）
    SongUrlUnavailable {
        req_id: u64,
        id: i64,
    },
    Lyric {
        req_id: u64,
        song_id: i64,
        lyrics: Vec<LyricLine>,
    },
    LoggedOut {
        req_id: u64,
    },
    LoginCookieSet {
        req_id: u64,
        success: bool,
        message: String,
    },
    Error {
        req_id: u64,
        error: MessageError,
    },
}

/// 判定命令能否在独立 tokio 任务里并发执行（不写会话/全局状态）。
/// 返回 false 的命令必须留在主循环串行 inline 处理，保证写 cookie 的
/// 链路（如 CookieLogin→user_account 验证/回滚）不与其它请求交错。
fn is_concurrent_safe(cmd: &NeteaseCommand) -> bool {
    match cmd {
        // 启动握手：需保证与后续命令的先后顺序（如先于首个搜索），串行
        NeteaseCommand::Init { .. } => false,
        // 未登录时会调 register_anonymous 写 MUSIC_A cookie 并落盘，写会话
        NeteaseCommand::EnsureAnonymous { .. } => false,
        // 只读：ensure_anonymous 在启动期由串行 EnsureAnonymous 完成后为纯读检查
        NeteaseCommand::LoginQrKey { .. } => true,
        // QR 轮询只读（803 确认登录时的 Set-Cookie 写回由 send 的短写锁保护，无交错风险）
        NeteaseCommand::LoginQrCheck { .. } => true,
        // 纯查询端点，只读
        NeteaseCommand::UserAccount { .. } => true,
        NeteaseCommand::UserPlaylists { .. } => true,
        NeteaseCommand::PlaylistDetail { .. } => true,
        NeteaseCommand::SongDetailByIds { .. } => true,
        NeteaseCommand::CloudSearchSongs { .. } => true,
        NeteaseCommand::SongUrl { .. } => true,
        NeteaseCommand::Lyric { .. } => true,
        // 清空全部 cookie 并落盘，写会话
        NeteaseCommand::LogoutLocal { .. } => false,
        // 写 MUSIC_U 并联动 user_account 验证/失败回滚：登录链路必须整体串行
        NeteaseCommand::LoginSetCookie { .. } => false,
    }
}

/// 处理单条命令并把结果事件回发 reducer。
/// 并发路径下由独立 tokio 任务调用（句柄 clone 进任务）；串行路径由主循环 inline await。
/// 任务内 `tx_evt.send().await` 的背压只阻塞本任务，不影响主循环收命令。
async fn handle_command(
    client: NeteaseClient,
    tx_evt: mpsc::Sender<NeteaseEvent>,
    cmd: NeteaseCommand,
) {
    match cmd {
        NeteaseCommand::Init { req_id } => {
            let _ = tx_evt
                .send(NeteaseEvent::ClientReady {
                    req_id,
                    logged_in: client.is_logged_in(),
                })
                .await;
        }
        NeteaseCommand::EnsureAnonymous { req_id } => match client.ensure_anonymous().await {
            Ok(()) => {
                let _ = tx_evt.send(NeteaseEvent::AnonymousReady { req_id }).await;
            }
            Err(e) => {
                emit_error(&tx_evt, req_id, "EnsureAnonymous", e.into()).await;
            }
        },
        NeteaseCommand::LoginQrKey { req_id } => match client.login_qr_key().await {
            Ok(v) => match parse::<dto::LoginQrKeyResp>(v).and_then(convert::extract_unikey) {
                Ok(unikey) => {
                    let _ = tx_evt
                        .send(NeteaseEvent::LoginQrKey { req_id, unikey })
                        .await;
                }
                Err(e) => {
                    emit_error(
                        &tx_evt,
                        req_id,
                        "LoginQrKey(parse)",
                        model_error_to_message(e),
                    )
                    .await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "LoginQrKey(request)", e.into()).await;
            }
        },
        NeteaseCommand::LoginQrCheck { req_id, key } => match client.login_qr_check(&key).await {
            Ok(v) => match parse::<dto::LoginQrCheckResp>(v) {
                Ok(v) => {
                    let status = convert::to_login_status(v);
                    let _ = tx_evt
                        .send(NeteaseEvent::LoginQrStatus { req_id, status })
                        .await;
                }
                Err(e) => {
                    emit_error(
                        &tx_evt,
                        req_id,
                        "LoginQrCheck(parse)",
                        model_error_to_message(e),
                    )
                    .await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "LoginQrCheck(request)", e.into()).await;
            }
        },
        NeteaseCommand::UserAccount { req_id } => match client.user_account().await {
            Ok(v) => match parse::<dto::UserAccountResp>(v).and_then(convert::to_account) {
                Ok(account) => {
                    let _ = tx_evt.send(NeteaseEvent::Account { req_id, account }).await;
                }
                Err(e) => {
                    emit_error(
                        &tx_evt,
                        req_id,
                        "UserAccount(parse)",
                        model_error_to_message(e),
                    )
                    .await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "UserAccount(request)", e.into()).await;
            }
        },
        NeteaseCommand::UserPlaylists { req_id, uid } => {
            match client.user_playlist(uid, 200, 0).await {
                Ok(v) => match parse::<dto::UserPlaylistResp>(v) {
                    Ok(v) => {
                        let playlists = convert::to_playlists(v);
                        let _ = tx_evt
                            .send(NeteaseEvent::Playlists { req_id, playlists })
                            .await;
                    }
                    Err(e) => {
                        emit_error(
                            &tx_evt,
                            req_id,
                            "UserPlaylists(parse)",
                            model_error_to_message(e),
                        )
                        .await;
                    }
                },
                Err(e) => {
                    emit_error(&tx_evt, req_id, "UserPlaylists(request)", e.into()).await;
                }
            }
        }
        NeteaseCommand::PlaylistDetail {
            req_id,
            playlist_id,
        } => match client.playlist_detail(playlist_id).await {
            Ok(v) => match parse::<dto::PlaylistDetailResp>(v) {
                Ok(v) => {
                    let ids = convert::to_playlist_track_ids(v);
                    let _ = tx_evt
                        .send(NeteaseEvent::PlaylistTrackIds {
                            req_id,
                            playlist_id,
                            ids,
                        })
                        .await;
                }
                Err(e) => {
                    emit_error(
                        &tx_evt,
                        req_id,
                        "PlaylistDetail(parse)",
                        model_error_to_message(e),
                    )
                    .await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "PlaylistDetail(request)", e.into()).await;
            }
        },
        NeteaseCommand::SongDetailByIds { req_id, ids } => {
            match client.song_detail_by_ids(&ids).await {
                Ok(v) => match parse::<dto::SongDetailResp>(v) {
                    Ok(v) => {
                        let songs = convert::to_song_list_from_detail(v);
                        let _ = tx_evt.send(NeteaseEvent::Songs { req_id, songs }).await;
                    }
                    Err(e) => {
                        emit_error(
                            &tx_evt,
                            req_id,
                            "SongDetailByIds(parse)",
                            model_error_to_message(e),
                        )
                        .await;
                    }
                },
                Err(e) => {
                    emit_error(&tx_evt, req_id, "SongDetailByIds(request)", e.into()).await;
                }
            }
        }
        NeteaseCommand::CloudSearchSongs {
            req_id,
            keywords,
            limit,
            offset,
        } => match client.cloudsearch(&keywords, 1, limit, offset).await {
            Ok(v) => match parse::<dto::CloudSearchResp>(v) {
                Ok(v) => {
                    let songs = convert::to_song_list_from_search(v);
                    let _ = tx_evt
                        .send(NeteaseEvent::SearchSongs { req_id, songs })
                        .await;
                }
                Err(e) => {
                    emit_error(
                        &tx_evt,
                        req_id,
                        "CloudSearchSongs(parse)",
                        model_error_to_message(e),
                    )
                    .await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "CloudSearchSongs(request)", e.into()).await;
            }
        },
        NeteaseCommand::SongUrl { req_id, id, br } => {
            match client.song_url(&[id], br).await {
                Ok(v) => {
                    match parse::<dto::SongUrlResp>(v)
                        .and_then(|resp| convert::to_song_url(resp, id))
                    {
                        Ok(song_url) => {
                            let _ = tx_evt
                                .send(NeteaseEvent::SongUrl { req_id, song_url })
                                .await;
                        }
                        Err(ModelError::Empty | ModelError::MissingField("data[0].url")) => {
                            // 歌曲无可用 URL（版权限制、响应为空或无本曲记录），发送特殊事件
                            tracing::warn!(req_id, song_id = id, "歌曲无可用播放链接，自动跳过");
                            let _ = tx_evt
                                .send(NeteaseEvent::SongUrlUnavailable { req_id, id })
                                .await;
                        }
                        Err(e) => {
                            emit_error(
                                &tx_evt,
                                req_id,
                                "SongUrl(parse/convert)",
                                model_error_to_message(e),
                            )
                            .await;
                        }
                    }
                }
                Err(e) => {
                    emit_error(&tx_evt, req_id, "SongUrl(request)", e.into()).await;
                }
            }
        }
        NeteaseCommand::Lyric { req_id, song_id } => match client.lyric(song_id).await {
            Ok(v) => match parse::<dto::LyricResp>(v) {
                Ok(v) => {
                    let lyrics = convert::to_lyrics(v);
                    let _ = tx_evt
                        .send(NeteaseEvent::Lyric {
                            req_id,
                            song_id,
                            lyrics,
                        })
                        .await;
                }
                Err(e) => {
                    emit_error(&tx_evt, req_id, "Lyric(parse)", model_error_to_message(e)).await;
                }
            },
            Err(e) => {
                emit_error(&tx_evt, req_id, "Lyric(request)", e.into()).await;
            }
        },
        NeteaseCommand::LogoutLocal { req_id } => match client.logout_local() {
            Ok(()) => {
                let _ = tx_evt.send(NeteaseEvent::LoggedOut { req_id }).await;
            }
            Err(e) => {
                emit_error(&tx_evt, req_id, "LogoutLocal", e.into()).await;
            }
        },
        NeteaseCommand::LoginSetCookie { req_id, music_u } => {
            match client.set_cookie_and_validate(&music_u).await {
                Ok(account) => {
                    let _ = tx_evt
                        .send(NeteaseEvent::LoginCookieSet {
                            req_id,
                            success: true,
                            message: format!("登录成功: {}", account.nickname),
                        })
                        .await;
                }
                Err(e) => {
                    emit_error(&tx_evt, req_id, "LoginSetCookie", e.into()).await;
                }
            }
        }
    }
}

pub fn spawn_netease_actor(
    cfg: NeteaseClientConfig,
) -> (
    mpsc::Sender<NeteaseCommand>,
    mpsc::Sender<NeteaseCommand>,
    mpsc::Receiver<NeteaseEvent>,
) {
    let (tx_hi, mut rx_hi) = mpsc::channel::<NeteaseCommand>(64);
    let (tx_lo, mut rx_lo) = mpsc::channel::<NeteaseCommand>(64);
    let (tx_evt, rx_evt) = mpsc::channel::<NeteaseEvent>(64);

    // actor 本体跑在 tokio 多线程 runtime 上（main.rs 的 #[tokio::main] 默认
    // multi_thread），spawn 出的任务可被其它工作线程并行执行；
    // 即便换成 current_thread flavor，也只是失去并行性、不会死锁。
    tokio::spawn(async move {
        let client = match NeteaseClient::new(cfg) {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(err = %e, "初始化 NeteaseClient 失败");
                let _ = tx_evt
                    .send(NeteaseEvent::Error {
                        req_id: 0,
                        error: MessageError::from_netease(e),
                    })
                    .await;
                return;
            }
        };

        loop {
            let cmd = tokio::select! {
                biased;
                Some(cmd) = rx_hi.recv() => cmd,
                Some(cmd) = rx_lo.recv() => cmd,
                else => break,
            };

            if is_concurrent_safe(&cmd) {
                // 并发命令：clone 轻量句柄后交给独立任务，主循环立刻回去收下一条，
                // 一条慢请求（如 30s 超时的搜索）不再阻塞 2s QR 轮询/用户操作。
                // JoinHandle 不收集（防火即燃）：任务自含错误回发（emit_error），
                // panic 由 tracing panic hook 记日志；收集句柄反而要维护任务表，
                // 且 actor 退出时不必等在途请求。
                let client = client.clone();
                let tx_evt = tx_evt.clone();
                tokio::spawn(async move {
                    handle_command(client, tx_evt, cmd).await;
                });
            } else {
                // 串行命令：inline await，与前一条命令保持严格顺序
                handle_command(client.clone(), tx_evt.clone(), cmd).await;
            }
        }
    });

    (tx_hi, tx_lo, rx_evt)
}

fn parse<T: serde::de::DeserializeOwned>(v: Value) -> Result<T, convert::ModelError> {
    serde_json::from_value(v).map_err(convert::ModelError::BadJson)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 逐条命令断言串行/并发分类。is_concurrent_safe 的 match 无通配分支，
    /// 新增 NeteaseCommand 变体时编译器会强制在此同步补上判定。
    #[test]
    fn command_concurrency_classification() {
        // —— 写会话/全局状态 → 串行 ——
        // Init：启动握手，保证与后续命令顺序
        assert!(!is_concurrent_safe(&NeteaseCommand::Init { req_id: 0 }));
        // EnsureAnonymous：可能 register_anonymous 写 MUSIC_A
        assert!(!is_concurrent_safe(&NeteaseCommand::EnsureAnonymous {
            req_id: 0
        }));
        // LogoutLocal：清空 cookie 并落盘
        assert!(!is_concurrent_safe(&NeteaseCommand::LogoutLocal {
            req_id: 0
        }));
        // LoginSetCookie：写 MUSIC_U + user_account 验证/回滚
        assert!(!is_concurrent_safe(&NeteaseCommand::LoginSetCookie {
            req_id: 0,
            music_u: String::new(),
        }));

        // —— 只读查询 → 并发 ——
        assert!(is_concurrent_safe(&NeteaseCommand::LoginQrKey {
            req_id: 0
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::LoginQrCheck {
            req_id: 0,
            key: String::new(),
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::UserAccount {
            req_id: 0
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::UserPlaylists {
            req_id: 0,
            uid: 0
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::PlaylistDetail {
            req_id: 0,
            playlist_id: 0,
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::SongDetailByIds {
            req_id: 0,
            ids: vec![],
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::CloudSearchSongs {
            req_id: 0,
            keywords: String::new(),
            limit: 0,
            offset: 0,
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::SongUrl {
            req_id: 0,
            id: 0,
            br: 0,
        }));
        assert!(is_concurrent_safe(&NeteaseCommand::Lyric {
            req_id: 0,
            song_id: 0,
        }));
    }
}
