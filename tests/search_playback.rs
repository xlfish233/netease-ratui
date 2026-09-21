use std::sync::Arc;

use netease_ratui::app::App;
use netease_ratui::core::CoreEffects;
use netease_ratui::core::infra::{RequestKey, RequestTracker};
use netease_ratui::domain::model::Song;
use netease_ratui::features::search::handle_search_command;
use netease_ratui::messages::app::AppCommand;

#[tokio::test]
async fn search_play_selected_uses_song_url_request() {
    let mut app = App {
        search_results: Arc::new(vec![Song {
            id: 1,
            name: "Song".to_owned(),
            artists: "Artist".to_owned(),
            ..Default::default()
        }]),
        ..Default::default()
    };
    let mut req_id = 1u64;
    let mut tracker = RequestTracker::new();
    let mut titles = std::collections::HashMap::new();
    let mut effects = CoreEffects::default();

    handle_search_command(
        AppCommand::SearchPlaySelected,
        &mut app,
        &mut req_id,
        &mut tracker,
        &mut titles,
        &mut effects,
    )
    .await;

    assert!(tracker.accept(&RequestKey::SongUrl, 1));
    assert!(titles.contains_key(&1));
    // 单曲播放后队列必须包含这首歌且有当前曲目，否则 Ended/Next/Prev/seek 全部失效
    assert_eq!(app.play_queue.songs().len(), 1);
    assert_eq!(app.play_queue.current().map(|s| s.id), Some(1));
}
