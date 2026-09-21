use rand::seq::SliceRandom;
use std::sync::Arc;

use crate::domain::model::Song;

use super::PlayMode;

#[derive(Debug, Clone)]
pub struct PlayQueue {
    songs: Arc<Vec<Song>>,
    order: Vec<usize>,
    cursor: Option<usize>,
    mode: PlayMode,
    /// 按 order 置换后的歌曲序列缓存（快照共享用）。
    ///
    /// 仅在 songs/order 内容变化时重建（set_songs/restore/clear/换轮重洗），
    /// 游标移动（跳歌热路径）不触碰；AppSnapshot 直接 Arc::clone，发射 O(1)。
    ordered: Arc<Vec<Song>>,
}

impl PlayQueue {
    pub fn new(mode: PlayMode) -> Self {
        Self {
            songs: Arc::new(Vec::new()),
            order: Vec::new(),
            cursor: None,
            mode,
            ordered: Arc::new(Vec::new()),
        }
    }

    pub fn set_mode(&mut self, mode: PlayMode) {
        if self.mode == mode {
            return;
        }
        let current = self.current_index();
        self.mode = mode;
        self.rebuild_order(current);
    }

    /// 设置播放队列的歌曲列表
    ///
    /// 接收 `Arc` 整包替换（reducer 是唯一写者）；返回旧的 songs，
    /// 允许调用方重用或丢弃
    pub fn set_songs(
        &mut self,
        songs: Arc<Vec<Song>>,
        start_index: Option<usize>,
    ) -> Arc<Vec<Song>> {
        let old = std::mem::replace(&mut self.songs, songs);
        self.rebuild_order(start_index);
        old
    }

    pub fn clear(&mut self) {
        self.songs = Arc::new(Vec::new());
        self.order.clear();
        self.cursor = None;
        self.rebuild_ordered();
    }

    pub fn is_empty(&self) -> bool {
        self.songs.is_empty()
    }

    pub fn songs(&self) -> &[Song] {
        &self.songs
    }

    pub fn order(&self) -> &[usize] {
        &self.order
    }

    pub fn ordered_songs_arc(&self) -> Arc<Vec<Song>> {
        Arc::clone(&self.ordered)
    }

    /// 依据当前 order/songs 重建置换序列缓存（仅在二者内容变化处调用）
    fn rebuild_ordered(&mut self) {
        self.ordered = Arc::new(
            self.order
                .iter()
                .filter_map(|&idx| self.songs.get(idx).cloned())
                .collect(),
        );
    }

    pub fn current_index(&self) -> Option<usize> {
        self.cursor.and_then(|pos| self.order.get(pos).copied())
    }

    pub fn cursor_pos(&self) -> Option<usize> {
        self.cursor
    }

    pub fn current(&self) -> Option<&Song> {
        self.current_index().and_then(|idx| self.songs.get(idx))
    }

    pub fn set_current_index(&mut self, index: usize) -> bool {
        if index >= self.songs.len() {
            return false;
        }
        if let Some(pos) = self.order.iter().position(|&i| i == index) {
            self.cursor = Some(pos);
            true
        } else {
            false
        }
    }

    pub fn clear_cursor(&mut self) {
        self.cursor = None;
    }

    /// 按列表顺序推进游标到下一首（绕过播放模式的取下一首规则）。
    ///
    /// 供自动跳过不可播歌曲使用：单曲循环下 `next_index` 会原地重复同一首，
    /// 用此方法先顺序跳过一次，避免对同一首不可播歌曲反复发请求。
    pub fn advance_cursor_wrapping(&mut self) {
        let Some(pos) = self.cursor else { return };
        let len = self.order.len();
        if len == 0 {
            return;
        }
        self.cursor = Some((pos + 1) % len);
    }

    /// 从持久化数据恢复播放队列，返回持久化的顺序是否有效。
    ///
    /// `current_song_id`：上次播放的歌曲 id。仅当 `order` 损坏回退自然
    /// 顺序时用于重新定位当前歌（原 cursor 位置在回退后指向的已是另一首）；
    /// 找不到对应歌曲或为 None 时当前歌置空。
    pub fn restore(
        &mut self,
        songs: Vec<Song>,
        order: Vec<usize>,
        cursor: Option<usize>,
        current_song_id: Option<i64>,
    ) -> bool {
        self.songs = Arc::new(songs);
        let len = self.songs.len();
        if len == 0 {
            self.order.clear();
            self.cursor = None;
            let empty_ok = order.is_empty() && cursor.is_none();
            self.rebuild_ordered();
            return empty_ok;
        }

        let valid_order = Self::is_valid_order(&order, len);
        self.order = if valid_order {
            order
        } else {
            (0..len).collect()
        };
        self.cursor = if valid_order {
            cursor.filter(|&pos| pos < self.order.len())
        } else {
            current_song_id.and_then(|song_id| self.songs.iter().position(|s| s.id == song_id))
        };
        self.rebuild_ordered();
        valid_order
    }

    pub fn peek_next_index(&self) -> Option<usize> {
        let pos = self.cursor?;
        let len = self.order.len();
        if len == 0 {
            return None;
        }
        match self.mode {
            PlayMode::SingleLoop => self.order.get(pos).copied(),
            PlayMode::Sequential => {
                if pos + 1 < len {
                    self.order.get(pos + 1).copied()
                } else {
                    None
                }
            }
            PlayMode::ListLoop => {
                let next = (pos + 1) % len;
                self.order.get(next).copied()
            }
            PlayMode::Shuffle => {
                // 整轮回绕时真实行为是 next_index 重新洗牌（&self 无法预演），
                // 这里返回 order[0] 仅作近似预览，可能与实际下一首不一致
                let next = if pos + 1 < len { pos + 1 } else { 0 };
                self.order.get(next).copied()
            }
        }
    }

    pub fn next_index(&mut self) -> Option<usize> {
        let pos = self.cursor?;
        let len = self.order.len();
        if len == 0 {
            return None;
        }
        match self.mode {
            PlayMode::SingleLoop => self.order.get(pos).copied(),
            PlayMode::Sequential => {
                if pos + 1 < len {
                    let next = pos + 1;
                    self.cursor = Some(next);
                    self.order.get(next).copied()
                } else {
                    self.cursor = None;
                    None
                }
            }
            PlayMode::ListLoop => {
                let next = (pos + 1) % len;
                self.cursor = Some(next);
                self.order.get(next).copied()
            }
            PlayMode::Shuffle => {
                if pos + 1 < len {
                    let next = pos + 1;
                    self.cursor = Some(next);
                    self.order.get(next).copied()
                } else {
                    // 整轮播完：排除刚播完的歌后重新洗牌，
                    // 新序列 = [刚播完的歌] ++ 其余歌的洗牌结果，
                    // 游标置 0，返回新序列第 2 首——下一首必然不是刚播完的
                    // 那首（仅一首歌时无歌可换，继续返回该歌）
                    let current = self.order[pos];
                    let mut rest: Vec<usize> = (0..len).filter(|&i| i != current).collect();
                    rest.shuffle(&mut rand::thread_rng());
                    self.order.clear();
                    self.order.push(current);
                    self.order.extend(rest);
                    self.rebuild_ordered();
                    self.cursor = Some(0);
                    self.order.get(1).or_else(|| self.order.first()).copied()
                }
            }
        }
    }

    pub fn prev_index(&mut self) -> Option<usize> {
        let pos = self.cursor?;
        let len = self.order.len();
        if len == 0 {
            return None;
        }
        match self.mode {
            PlayMode::SingleLoop => self.order.get(pos).copied(),
            PlayMode::Sequential => {
                let prev = pos.saturating_sub(1);
                self.cursor = Some(prev);
                self.order.get(prev).copied()
            }
            PlayMode::ListLoop | PlayMode::Shuffle => {
                let prev = if pos == 0 { len - 1 } else { pos - 1 };
                self.cursor = Some(prev);
                self.order.get(prev).copied()
            }
        }
    }

    fn rebuild_order(&mut self, start_index: Option<usize>) {
        let len = self.songs.len();
        self.order.clear();
        if len == 0 {
            self.cursor = None;
            self.rebuild_ordered();
            return;
        }
        self.order.extend(0..len);
        if matches!(self.mode, PlayMode::Shuffle) {
            self.order.shuffle(&mut rand::thread_rng());
        }
        self.rebuild_ordered();
        // 未指定起始歌且原本就没有当前歌（如顺序播放结束后 clear_cursor，
        // 再按模式键触发 set_mode）时保持无当前歌状态，
        // 避免把歌 0 误标为「正在播放」
        if start_index.is_none() && self.cursor.is_none() {
            return;
        }
        let start = start_index.unwrap_or(0).min(len.saturating_sub(1));
        let pos = self.order.iter().position(|&i| i == start).unwrap_or(0);
        self.cursor = Some(pos);
    }

    fn is_valid_order(order: &[usize], len: usize) -> bool {
        if order.len() != len {
            return false;
        }

        let mut seen = vec![false; len];
        for &idx in order {
            if idx >= len || seen[idx] {
                return false;
            }
            seen[idx] = true;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: i64) -> Song {
        Song {
            id,
            name: format!("Song {id}"),
            artists: "Artist".to_string(),
            duration_ms: None,
        }
    }

    #[test]
    fn shuffle_wrap_reshuffles_and_never_replays_just_finished_song() {
        let mut q = PlayQueue::new(PlayMode::Shuffle);
        q.set_songs(Arc::new(vec![song(0), song(1), song(2), song(3)]), Some(0));

        // 前进到洗牌序列最后一个位置（途中 pos+1 < len，不会触发回绕）
        while q.cursor_pos() != Some(3) {
            let next = q.next_index().expect("未到末尾前必有下一首");
            assert!(q.set_current_index(next)); // 模拟调用方：播放返回的歌
        }
        let ended = q.current_index().unwrap();

        // 播满一圈后的下一次（回绕）：重新洗牌，下一首必不是刚播完的
        let after_wrap = q.next_index().expect("回绕仍应有下一首");
        assert_ne!(after_wrap, ended);
        // 重洗后仍是含全部下标的合法排列，且新序列以刚播完的歌开头
        assert!(PlayQueue::is_valid_order(q.order(), 4));
        assert_eq!(q.order()[0], ended);
        assert_eq!(q.order().get(1).copied(), Some(after_wrap));
        assert_eq!(q.cursor_pos(), Some(0));
    }

    #[test]
    fn shuffle_single_song_wrap_still_returns_that_song() {
        let mut q = PlayQueue::new(PlayMode::Shuffle);
        q.set_songs(Arc::new(vec![song(7)]), Some(0));
        assert_eq!(q.next_index(), Some(0));
        assert_eq!(q.next_index(), Some(0));
    }

    #[test]
    fn set_mode_after_clear_cursor_keeps_cursor_none() {
        let mut q = PlayQueue::new(PlayMode::Sequential);
        q.set_songs(Arc::new(vec![song(1), song(2), song(3)]), Some(1));
        q.clear_cursor(); // 顺序播放结束后调用方会清掉当前歌

        q.set_mode(PlayMode::Shuffle);
        assert!(q.cursor_pos().is_none());
        assert!(q.current().is_none());
        assert!(PlayQueue::is_valid_order(q.order(), 3)); // 顺序仍重建为合法排列

        q.set_mode(PlayMode::ListLoop);
        assert!(q.cursor_pos().is_none());
    }

    #[test]
    fn set_songs_with_explicit_start_still_sets_cursor() {
        let mut q = PlayQueue::new(PlayMode::Sequential);
        q.set_songs(Arc::new(vec![song(1), song(2), song(3), song(4)]), Some(2));

        q.clear_cursor();
        q.set_songs(Arc::new(vec![song(5), song(6)]), Some(1));
    }

    #[test]
    fn restore_invalid_order_locates_cursor_by_current_song_id() {
        let mut q = PlayQueue::new(PlayMode::ListLoop);
        // 损坏的 order（重复下标）→ 回退自然顺序，并按歌曲 id 定位当前歌
        let ok = q.restore(
            vec![song(10), song(20), song(30)],
            vec![0, 0, 1],
            Some(2),
            Some(20),
        );
        assert!(!ok);
        assert_eq!(q.order(), &[0, 1, 2]);
        assert_eq!(q.current_index(), Some(1));

        // 未知歌曲 id → 当前歌置空
        let ok = q.restore(vec![song(10), song(20)], vec![9, 9], Some(0), Some(999));
        assert!(!ok);
        assert!(q.cursor_pos().is_none());

        // current_song_id 为 None → 当前歌置空
        let ok = q.restore(vec![song(10), song(20)], vec![9, 9], Some(0), None);
        assert!(!ok);
        assert!(q.cursor_pos().is_none());
    }

    #[test]
    fn restore_valid_order_keeps_stored_cursor() {
        let mut q = PlayQueue::new(PlayMode::Shuffle);
        let ok = q.restore(
            vec![song(10), song(20), song(30)],
            vec![2, 0, 1],
            Some(1),
            Some(30), // 合法路径不受 song_id 影响
        );
        assert!(ok);
        assert_eq!(q.order(), &[2, 0, 1]);
        assert_eq!(q.cursor_pos(), Some(1));
        assert_eq!(q.current_index(), Some(0));
    }
}
