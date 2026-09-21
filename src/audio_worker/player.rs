use rodio::mixer::Mixer;
use rodio::{Decoder, OutputStream, Sink, Source};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::streaming::StreamingSession;

pub struct PlayerState {
    mixer: Mixer,
    #[allow(dead_code)]
    stream: OutputStream,
    current: Option<Arc<Sink>>,
    path: Option<PathBuf>,
    play_id: u64,
    paused: bool,
    volume: f32,
    seekable: bool,
}

impl PlayerState {
    pub fn new(mixer: Mixer, stream: OutputStream) -> Self {
        Self {
            mixer,
            stream,
            current: None,
            path: None,
            play_id: 0,
            paused: false,
            volume: 1.0,
            seekable: false,
        }
    }

    pub fn play_id(&self) -> u64 {
        self.play_id
    }

    pub fn next_play_id(&mut self) -> u64 {
        self.play_id = self.play_id.wrapping_add(1).max(1);
        self.play_id
    }

    pub fn stop(&mut self) {
        self.play_id = self.play_id.wrapping_add(1).max(1);
        self.stop_current();
        self.path = None;
        self.seekable = false;
    }

    pub fn stop_keep_play_id(&mut self) {
        self.stop_current();
    }

    fn stop_current(&mut self) {
        if let Some(cur) = self.current.take() {
            tracing::debug!(play_id = self.play_id, "Stopping current sink");
            cur.stop();
        }
    }

    pub fn take_current_for_fade(&mut self) -> Option<Arc<Sink>> {
        self.current.take()
    }

    pub fn current_sink(&self) -> Option<Arc<Sink>> {
        self.current.as_ref().map(Arc::clone)
    }

    pub fn set_path(&mut self, path: PathBuf) {
        self.path = Some(path);
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.path.clone()
    }

    pub fn set_seekable(&mut self, seekable: bool) {
        self.seekable = seekable;
    }

    pub fn seekable(&self) -> bool {
        self.seekable
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    pub fn attach_sink(&mut self, sink: Arc<Sink>) {
        self.current = Some(sink);
    }

    pub fn build_sink(
        &self,
        path: &Path,
        seek: Option<Duration>,
        title: &str,
        fallback_duration_ms: Option<u64>,
    ) -> Result<(Sink, Option<u64>), String> {
        build_sink_from_path(&self.mixer, path, seek, title, fallback_duration_ms)
    }

    pub fn build_streaming_sink(
        &self,
        session: &StreamingSession,
        title: &str,
        fallback_duration_ms: Option<u64>,
    ) -> Result<(Sink, Option<u64>), String> {
        build_sink_from_streaming_session(&self.mixer, session, title, fallback_duration_ms)
    }
}

/// `seek_to_ms` 的执行结果，供调用方（engine）区分两种 Ok 情形：
///
/// - `Applied`：seek 真正生效——按目标位置重建了 sink，播放状态已更新；
/// - `Ignored`：seek 是 no-op（无活动路径 / 流式源尚未 seekable），
///   播放状态保持不变。
///
/// 该区分对 engine 的 Ended 上报守卫至关重要：Ended 已上报后守卫若被 no-op
/// seek 误清，空 sink 会在下一个 tick_end 再次上报旧 play_id 的 Ended，
/// 导致 reducer 双跳过。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SeekOutcome {
    Applied,
    Ignored,
}

pub(super) fn seek_to_ms(state: &mut PlayerState, position_ms: u64) -> Result<SeekOutcome, String> {
    let Some(path) = state.path() else {
        tracing::warn!(position_ms, "seek ignored: no active path");
        return Ok(SeekOutcome::Ignored);
    };
    if !state.seekable() {
        tracing::info!(
            position_ms,
            "seek ignored: current source is not seekable yet"
        );
        return Ok(SeekOutcome::Ignored);
    }

    let seek = Duration::from_millis(position_ms);
    // Build the new sink first; if building fails, keep current playback running.
    let (sink, _duration_ms) = state.build_sink(&path, Some(seek), "seek", None)?;

    state.stop_keep_play_id();

    let sink = Arc::new(sink);
    sink.set_volume(state.volume());
    if state.paused() {
        sink.pause();
    } else {
        sink.play();
    }

    state.attach_sink(Arc::clone(&sink));
    tracing::trace!(
        position_ms,
        paused = state.paused(),
        sink_empty = sink.empty(),
        "seek applied"
    );
    Ok(SeekOutcome::Applied)
}

fn build_sink_from_path(
    mixer: &Mixer,
    path: &Path,
    seek: Option<Duration>,
    title: &str,
    fallback_duration_ms: Option<u64>,
) -> Result<(Sink, Option<u64>), String> {
    let file = File::open(path).map_err(|e| format!("打开音频文件失败({title}): {e}"))?;
    let decoder =
        Decoder::new(BufReader::new(file)).map_err(|e| format!("解码失败({title}): {e}"))?;
    let duration_ms = decoder
        .total_duration()
        .map(|d| d.as_millis() as u64)
        .or(fallback_duration_ms);
    let source: Box<dyn Source + Send> = if let Some(seek) = seek {
        Box::new(decoder.skip_duration(seek))
    } else {
        Box::new(decoder)
    };

    let sink = Sink::connect_new(mixer);
    sink.append(source);
    Ok((sink, duration_ms))
}

fn build_sink_from_streaming_session(
    mixer: &Mixer,
    session: &StreamingSession,
    title: &str,
    fallback_duration_ms: Option<u64>,
) -> Result<(Sink, Option<u64>), String> {
    let reader = session
        .open_reader()
        .map_err(|e| format!("打开流式音频失败({title}): {e}"))?;
    let decoder = Decoder::builder()
        .with_data(BufReader::new(reader))
        .with_seekable(false)
        .build()
        .map_err(|e| format!("解码流式音频失败({title}): {e}"))?;
    let duration_ms = decoder
        .total_duration()
        .map(|d| d.as_millis() as u64)
        .or(fallback_duration_ms);

    let sink = Sink::connect_new(mixer);
    sink.append(Box::new(decoder) as Box<dyn Source + Send>);
    Ok((sink, duration_ms))
}
