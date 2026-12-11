use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use super::PlayQueue;
use crate::audio_worker::AudioStreamHint;
use crate::domain::model::LyricLine;
use crate::keybindings::{KeyBindings, SharedKeyBindings};

pub use crate::domain::model::{Playlist, Song};

pub fn playback_elapsed_ms(
    started_at: Option<Instant>,
    paused: bool,
    paused_at: Option<Instant>,
    paused_accum_ms: u64,
) -> u64 {
    let Some(started_at) = started_at else {
        return 0;
    };

    let now = if paused {
        paused_at.unwrap_or_else(Instant::now)
    } else {
        Instant::now()
    };

    u64::try_from(
        now.duration_since(started_at)
            .as_millis()
            .saturating_sub(paused_accum_ms as u128),
    )
    .unwrap_or(u64::MAX)
}

/// 默认操作菜单选项
pub fn default_menu_items() -> Vec<String> {
    vec![
        "收藏到我喜欢".to_owned(),
        "下载歌曲".to_owned(),
        "加入歌单".to_owned(),
        "分享".to_owned(),
    ]
}

/// Toast 通知级别
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToastLevel {
    Error, // 红色，8秒自动消失
    #[allow(dead_code)]
    Warning, // 黄色，5秒自动消失
    Info,  // 灰色，3秒自动消失
}

impl ToastLevel {
    /// 获取自动消失的持续时间（毫秒）
    pub fn duration_ms(&self) -> Option<u64> {
        match self {
            Self::Error => Some(8000),   // 8秒自动消失
            Self::Warning => Some(5000), // 5秒自动消失
            Self::Info => Some(3000),    // 3秒自动消失
        }
    }
}

/// Toast 通知消息
#[derive(Debug, Clone)]
pub struct Toast {
    pub message: String,
    pub level: ToastLevel,
    pub timestamp: Instant,
}

impl Toast {
    pub fn new(message: impl Into<String>, level: ToastLevel) -> Self {
        Self {
            message: message.into(),
            level,
            timestamp: Instant::now(),
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Error)
    }

    #[allow(dead_code)]
    pub fn warning(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Warning)
    }

    pub fn info(message: impl Into<String>) -> Self {
        Self::new(message, ToastLevel::Info)
    }

    /// 检查是否已过期
    pub fn is_expired(&self) -> bool {
        if let Some(duration) = self.level.duration_ms() {
            self.timestamp.elapsed().as_millis() >= duration as u128
        } else {
            false
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Login,
    Playlists,
    Search,
    Lyrics,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UiFocus {
    HeaderSearch,
    BodyLeft,
    BodyCenter,
    BodyRight,
}

/// 标签页配置：统一管理标题与对应的 View
#[derive(Debug, Clone, Copy)]
pub struct TabConfig {
    pub title: &'static str,
    pub view: View,
}

/// 获取当前登录状态下的标签页配置
pub fn tab_configs(logged_in: bool) -> &'static [TabConfig] {
    if logged_in {
        &[
            TabConfig {
                title: "歌单",
                view: View::Playlists,
            },
            TabConfig {
                title: "搜索",
                view: View::Search,
            },
            TabConfig {
                title: "歌词",
                view: View::Lyrics,
            },
            TabConfig {
                title: "设置",
                view: View::Settings,
            },
        ]
    } else {
        &[
            TabConfig {
                title: "登录",
                view: View::Login,
            },
            TabConfig {
                title: "搜索",
                view: View::Search,
            },
            TabConfig {
                title: "歌词",
                view: View::Lyrics,
            },
            TabConfig {
                title: "设置",
                view: View::Settings,
            },
        ]
    }
}

/// 根据 View 查找其在标签页列表中的索引
pub fn tab_index_for_view(view: View, logged_in: bool) -> Option<usize> {
    tab_configs(logged_in).iter().position(|c| c.view == view)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaylistMode {
    List,
    Tracks,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PlaylistPreload {
    pub status: PreloadStatus,
    pub songs: Vec<Song>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum PreloadStatus {
    #[allow(dead_code)]
    NotStarted,
    Loading {
        loaded: usize,
        total: usize,
    },
    Completed,
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayMode {
    Sequential,
    ListLoop,
    SingleLoop,
    Shuffle,
}

impl PlayMode {
    /// 序列化到 settings.json / player_state.json 的稳定字符串（两处持久化共用，勿各自复制）
    pub fn to_config_string(self) -> &'static str {
        match self {
            PlayMode::Sequential => "Sequential",
            PlayMode::ListLoop => "ListLoop",
            PlayMode::SingleLoop => "SingleLoop",
            PlayMode::Shuffle => "Shuffle",
        }
    }

    /// 解析持久化字符串；未知值告警并回退列表循环（与历史行为一致）
    pub fn from_config_str(s: &str) -> PlayMode {
        match s {
            "Sequential" => PlayMode::Sequential,
            "ListLoop" => PlayMode::ListLoop,
            "SingleLoop" => PlayMode::SingleLoop,
            "Shuffle" => PlayMode::Shuffle,
            other => {
                tracing::warn!(mode = other, "未知播放模式字符串，回退列表循环");
                PlayMode::ListLoop
            }
        }
    }
}

/// 大集合字段（搜索结果/歌单/歌单曲目/歌词/播放队列）用 `Arc` 承载：
/// reducer 是唯一写者，每次整包替换而非原地修改；`AppSnapshot::from_app`
/// 发射时对这些字段仅做 `Arc::clone`（O(1)），避免高频发射下的全量深拷贝。
#[derive(Debug, Clone)]
pub struct App {
    pub view: View,
    pub ui_focus: UiFocus,
    pub help_visible: bool,
    pub toast: Option<Toast>,

    pub menu_visible: bool,
    pub menu_selected: usize,
    pub menu_items: Vec<String>,

    pub login_qr_url: Option<String>,
    pub login_qr_ascii: Option<String>,
    pub login_unikey: Option<String>,
    pub login_status: String,
    pub logged_in: bool,
    pub login_cookie_input: String,
    pub login_cookie_input_visible: bool,

    pub search_input: String,
    pub search_results: Arc<Vec<Song>>,
    pub search_selected: usize,
    pub search_status: String,

    pub now_playing: Option<String>,
    pub play_status: String,
    pub paused: bool,
    pub play_started_at: Option<Instant>,
    pub play_total_ms: Option<u64>,
    pub play_stream_hint: Option<AudioStreamHint>,
    pub play_paused_at: Option<Instant>,
    pub play_paused_accum_ms: u64,
    /// 待恢复的播放进度 `(song_id, seek_ms)`：NeedsReload 时与歌曲 id 一起保存；
    /// NowPlaying/PlaybackHint 消费时仅当 song_id 与正在开播的歌曲一致才应用，
    /// 不一致直接丢弃，避免切歌后把旧进度打到新歌上
    pub pending_seek: Option<(i64, u64)>,
    pub play_id: Option<u64>,
    pub play_queue: PlayQueue,
    pub play_mode: PlayMode,
    pub volume: f32,
    pub play_song_id: Option<i64>,
    pub play_error_count: u32,
    /// 连续「无可用播放链接」计数（NowPlaying 成功或更换队列时清零），防止列表全不可播时无限自动跳歌
    pub consecutive_unavailable: u32,
    pub play_br: i64,
    pub crossfade_ms: u64,

    pub account_uid: Option<i64>,
    pub account_nickname: Option<String>,
    pub playlists: Arc<Vec<Playlist>>,
    pub playlists_selected: usize,
    pub playlist_mode: PlaylistMode,
    pub playlist_tracks: Arc<Vec<Song>>,
    pub playlist_tracks_selected: usize,
    pub playlists_status: String,

    pub playlist_preloads: HashMap<i64, PlaylistPreload>,
    pub preload_summary: String,

    pub lyrics_song_id: Option<i64>,
    pub lyrics: Arc<Vec<LyricLine>>,
    pub lyrics_status: String,
    pub lyrics_follow: bool,
    pub lyrics_selected: usize,
    pub lyrics_offset_ms: i64,

    pub settings_selected: usize,
    pub settings_group_selected: usize,
    pub settings_status: String,

    /// Shared keybindings (immutable after startup, cheap to clone via Arc).
    pub keybindings: SharedKeyBindings,
}

impl Default for App {
    fn default() -> Self {
        Self {
            view: View::Login,
            ui_focus: UiFocus::BodyCenter,
            help_visible: false,
            toast: None,
            menu_visible: false,
            menu_selected: 0,
            menu_items: default_menu_items(),
            login_qr_url: None,
            login_qr_ascii: None,
            login_unikey: None,
            login_status: "按 l 生成二维码；q 退出；Ctrl+Tab 切换页面".to_owned(),
            logged_in: false,
            login_cookie_input: String::new(),
            login_cookie_input_visible: false,
            search_input: String::new(),
            search_results: Arc::new(Vec::new()),
            search_selected: 0,
            search_status: "输入关键词，回车搜索".to_owned(),
            now_playing: None,
            play_status: "未播放".to_owned(),
            paused: false,
            play_started_at: None,
            play_total_ms: None,
            play_stream_hint: None,
            play_paused_at: None,
            play_paused_accum_ms: 0,
            pending_seek: None,
            play_id: None,
            play_queue: PlayQueue::new(PlayMode::ListLoop),
            play_mode: PlayMode::ListLoop,
            volume: 1.0,
            play_song_id: None,
            play_error_count: 0,
            consecutive_unavailable: 0,
            play_br: 999_000,
            crossfade_ms: 300,
            account_uid: None,
            account_nickname: None,
            playlists: Arc::new(Vec::new()),
            playlists_selected: 0,
            playlist_mode: PlaylistMode::List,
            playlist_tracks: Arc::new(Vec::new()),
            playlist_tracks_selected: 0,
            playlists_status: "等待登录后加载歌单".to_owned(),

            playlist_preloads: HashMap::new(),
            preload_summary: String::new(),

            lyrics_song_id: None,
            lyrics: Arc::new(Vec::new()),
            lyrics_status: "暂无歌词".to_owned(),
            lyrics_follow: true,
            lyrics_selected: 0,
            lyrics_offset_ms: 0,

            settings_selected: 0,
            settings_group_selected: 0,
            settings_status: "←→ 调整 | Enter 操作 | Ctrl+Tab 切换".to_owned(),

            keybindings: Arc::new(KeyBindings::default()),
        }
    }
}

impl App {
    pub fn can_seek(&self) -> bool {
        self.play_total_ms.is_some()
            && self
                .play_stream_hint
                .as_ref()
                .map(|hint| hint.seekable)
                .unwrap_or(true)
    }

    pub fn playback_elapsed_ms(&self) -> u64 {
        playback_elapsed_ms(
            self.play_started_at,
            self.paused,
            self.play_paused_at,
            self.play_paused_accum_ms,
        )
    }
}

#[derive(Debug, Clone)]
pub struct AppSnapshot {
    pub view: View,
    pub logged_in: bool,
    pub account_nickname: Option<String>,
    pub ui_focus: UiFocus,
    pub help_visible: bool,
    pub toast: Option<Toast>,
    pub menu_visible: bool,
    pub menu_selected: usize,
    pub menu_items: Vec<String>,
    pub search_input: String,
    pub player: PlayerSnapshot,
    pub queue: Arc<Vec<Song>>,
    pub queue_pos: Option<usize>,
    pub view_state: AppViewSnapshot,
    pub keybindings: SharedKeyBindings,
}

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub now_playing: Option<String>,
    pub play_status: String,
    pub paused: bool,
    pub play_started_at: Option<Instant>,
    pub play_total_ms: Option<u64>,
    pub play_stream_hint: Option<AudioStreamHint>,
    pub play_paused_at: Option<Instant>,
    pub play_paused_accum_ms: u64,
    pub play_mode: PlayMode,
    pub volume: f32,
    pub play_br: i64,
}

impl PlayerSnapshot {
    pub fn can_seek(&self) -> bool {
        self.play_total_ms.is_some()
            && self
                .play_stream_hint
                .as_ref()
                .map(|hint| hint.seekable)
                .unwrap_or(true)
    }

    pub fn playback_elapsed_ms(&self) -> u64 {
        playback_elapsed_ms(
            self.play_started_at,
            self.paused,
            self.play_paused_at,
            self.play_paused_accum_ms,
        )
    }
}

#[derive(Debug, Clone)]
pub enum AppViewSnapshot {
    Login(LoginSnapshot),
    Playlists(PlaylistsSnapshot),
    Search(SearchSnapshot),
    Lyrics(LyricsSnapshot),
    Settings(SettingsSnapshot),
}

#[derive(Debug, Clone)]
pub struct LoginSnapshot {
    pub login_qr_url: Option<String>,
    pub login_qr_ascii: Option<String>,
    pub login_status: String,
    pub login_cookie_input: String,
    pub login_cookie_input_visible: bool,
}

#[derive(Debug, Clone)]
pub struct SearchSnapshot {
    pub search_results: Arc<Vec<Song>>,
    pub search_selected: usize,
    pub search_status: String,
}

#[derive(Debug, Clone)]
pub struct PlaylistsSnapshot {
    pub playlist_mode: PlaylistMode,
    pub playlists: Arc<Vec<Playlist>>,
    pub playlists_selected: usize,
    pub playlist_tracks: Arc<Vec<Song>>,
    pub playlist_tracks_selected: usize,
    pub playlists_status: String,
}

#[derive(Debug, Clone)]
pub struct LyricsSnapshot {
    pub lyrics: Arc<Vec<LyricLine>>,
    pub lyrics_status: String,
    pub lyrics_follow: bool,
    pub lyrics_selected: usize,
    pub lyrics_offset_ms: i64,
}

#[derive(Debug, Clone)]
pub struct SettingsSnapshot {
    pub settings_selected: usize,
    pub settings_group_selected: usize,
    pub settings_status: String,
    pub lyrics_offset_ms: i64,
    pub crossfade_ms: u64,
}

impl AppSnapshot {
    /// 从 App 创建 UI 渲染快照
    ///
    /// ## 架构说明
    ///
    /// ### 为什么需要克隆？
    /// 本函数会克隆 App 状态中的数据，这是设计上的必要权衡：
    ///
    /// 1. **线程隔离与安全**
    ///    - Core 线程（tokio）：处理业务逻辑、网络请求、音频播放
    ///    - UI 线程（ratatui）：处理渲染、用户输入
    ///    - 两个线程通过 `tokio::sync::mpsc` 通信，需要传递拥有所有权的消息
    ///
    /// 2. **避免长期引用导致的数据竞争**
    ///    - App 在 Core 线程中持续更新（播放进度、网络响应等）
    ///    - UI 渲染需要快照时间点的状态
    ///    - 如果使用引用，App 更新时可能导致 UI 读取到不一致的状态
    ///
    /// 3. **类型系统要求**
    ///    - 快照经 `tokio::sync::watch` 发往 UI（最新者胜），需要拥有所有权
    ///    - 大集合字段（歌单/曲目/搜索结果/歌词）以 `Arc` 共享，克隆为 O(1)
    ///
    /// ### 性能考虑
    ///
    /// **调用频率**：
    /// - 每次状态变化时调用一次（播放、搜索、用户操作等）
    /// - UI 刷新频率：200ms 一次（但只在状态变化时才创建新快照）
    /// - 大部分时间快照未变化，UI 只重绘相同内容
    ///
    /// **克隆开销分析**：
    /// - 小字符串（`now_playing: Option<String>`）- 开销小
    /// - 大集合（`Arc<Vec<Song>>` 歌单/曲目/搜索结果、`Arc<Vec<LyricLine>>` 歌词）
    ///   - `from_app` 仅 `Arc::clone` 引用计数递增，O(1) 无深拷贝
    /// - `queue` 直接共享 PlayQueue 内置换序列的 Arc 缓存（仅 order/songs 变化时重建），O(1)
    ///
    /// ## 使用示例
    ///
    /// ```text
    /// // 在 Core 线程中创建快照
    /// effects.emit_state(app);
    ///
    /// // 在 UI 线程中接收快照（watch 最新者胜）
    /// if state_rx.has_changed().unwrap_or(false) {
    ///     app = state_rx.borrow_and_update().clone();
    /// }
    /// ```
    pub fn from_app(app: &App) -> Self {
        let player = PlayerSnapshot {
            now_playing: app.now_playing.clone(),
            play_status: app.play_status.clone(),
            paused: app.paused,
            play_started_at: app.play_started_at,
            play_total_ms: app.play_total_ms,
            play_stream_hint: app.play_stream_hint.clone(),
            play_paused_at: app.play_paused_at,
            play_paused_accum_ms: app.play_paused_accum_ms,
            play_mode: app.play_mode,
            volume: app.volume,
            play_br: app.play_br,
        };

        let view_state = match app.view {
            View::Login => AppViewSnapshot::Login(LoginSnapshot {
                login_qr_url: app.login_qr_url.clone(),
                login_qr_ascii: app.login_qr_ascii.clone(),
                login_status: app.login_status.clone(),
                login_cookie_input: app.login_cookie_input.clone(),
                login_cookie_input_visible: app.login_cookie_input_visible,
            }),
            View::Playlists => AppViewSnapshot::Playlists(PlaylistsSnapshot {
                playlist_mode: app.playlist_mode,
                playlists: Arc::clone(&app.playlists),
                playlists_selected: app.playlists_selected,
                playlist_tracks: if matches!(app.playlist_mode, PlaylistMode::Tracks) {
                    Arc::clone(&app.playlist_tracks)
                } else {
                    Arc::new(Vec::new())
                },
                playlist_tracks_selected: app.playlist_tracks_selected,
                playlists_status: app.playlists_status.clone(),
            }),
            View::Search => AppViewSnapshot::Search(SearchSnapshot {
                search_results: Arc::clone(&app.search_results),
                search_selected: app.search_selected,
                search_status: app.search_status.clone(),
            }),
            View::Lyrics => AppViewSnapshot::Lyrics(LyricsSnapshot {
                lyrics: Arc::clone(&app.lyrics),
                lyrics_status: app.lyrics_status.clone(),
                lyrics_follow: app.lyrics_follow,
                lyrics_selected: app.lyrics_selected,
                lyrics_offset_ms: app.lyrics_offset_ms,
            }),
            View::Settings => AppViewSnapshot::Settings(SettingsSnapshot {
                settings_selected: app.settings_selected,
                settings_group_selected: app.settings_group_selected,
                settings_status: app.settings_status.clone(),
                lyrics_offset_ms: app.lyrics_offset_ms,
                crossfade_ms: app.crossfade_ms,
            }),
        };

        Self {
            view: app.view,
            logged_in: app.logged_in,
            account_nickname: app.account_nickname.clone(),
            ui_focus: app.ui_focus,
            help_visible: app.help_visible,
            toast: app.toast.clone(),
            menu_visible: app.menu_visible,
            menu_selected: app.menu_selected,
            menu_items: app.menu_items.clone(),
            search_input: app.search_input.clone(),
            player,
            queue: app.play_queue.ordered_songs_arc(),
            queue_pos: app.play_queue.cursor_pos(),
            view_state,
            keybindings: app.keybindings.clone(),
        }
    }
}
