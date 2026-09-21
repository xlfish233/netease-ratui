use crate::app::{App, AppSnapshot, Toast};
use crate::audio_worker::AudioCommand;
use crate::error::MessageError;
use crate::messages::app::AppEvent;
use crate::netease::actor::NeteaseCommand;
use tokio::sync::{mpsc, watch};

#[derive(Default)]
pub struct CoreEffects {
    pub(super) actions: Vec<CoreEffect>,
}

#[derive(Debug)]
pub enum CoreEffect {
    EmitState(Box<AppSnapshot>),
    #[allow(dead_code)]
    SetToast(Toast),
    EmitToast(String),
    EmitError(MessageError),
    SendNeteaseHi {
        cmd: NeteaseCommand,
        warn: Option<&'static str>,
    },
    SendNeteaseLo {
        cmd: NeteaseCommand,
        warn: Option<&'static str>,
    },
    SendAudio {
        cmd: AudioCommand,
        warn: Option<&'static str>,
    },
}

impl CoreEffects {
    pub fn emit_state(&mut self, app: &App) {
        self.actions
            .push(CoreEffect::EmitState(Box::new(AppSnapshot::from_app(app))));
    }

    #[allow(dead_code)]
    pub fn set_toast(&mut self, toast: Toast) {
        self.actions.push(CoreEffect::SetToast(toast));
    }

    pub fn send_netease_hi(&mut self, cmd: NeteaseCommand) {
        self.actions
            .push(CoreEffect::SendNeteaseHi { cmd, warn: None });
    }

    pub fn send_netease_hi_warn(&mut self, cmd: NeteaseCommand, warn: &'static str) {
        self.actions.push(CoreEffect::SendNeteaseHi {
            cmd,
            warn: Some(warn),
        });
    }

    pub fn send_netease_lo(&mut self, cmd: NeteaseCommand) {
        self.actions
            .push(CoreEffect::SendNeteaseLo { cmd, warn: None });
    }

    #[allow(dead_code)]
    pub(super) fn send_netease_lo_warn(&mut self, cmd: NeteaseCommand, warn: &'static str) {
        self.actions.push(CoreEffect::SendNeteaseLo {
            cmd,
            warn: Some(warn),
        });
    }

    pub fn send_audio(&mut self, cmd: AudioCommand) {
        self.actions.push(CoreEffect::SendAudio { cmd, warn: None });
    }

    pub fn send_audio_warn(&mut self, cmd: AudioCommand, warn: &'static str) {
        self.actions.push(CoreEffect::SendAudio {
            cmd,
            warn: Some(warn),
        });
    }

    pub fn toast(&mut self, message: impl Into<String>) {
        self.actions.push(CoreEffect::EmitToast(message.into()));
    }

    pub fn error(&mut self, err: MessageError) {
        self.actions.push(CoreEffect::EmitError(err));
    }
}

pub struct CoreDispatch<'a> {
    pub(super) tx_netease_hi: &'a mpsc::Sender<NeteaseCommand>,
    pub(super) tx_netease_lo: &'a mpsc::Sender<NeteaseCommand>,
    pub(super) tx_audio: &'a mpsc::Sender<AudioCommand>,
    /// 状态快照通道：watch 最新者胜、非阻塞，UI 渲染慢只丢帧不反压 reducer
    pub(super) tx_state: &'a watch::Sender<AppSnapshot>,
    /// Toast/Error 等低频事件仍走 mpsc（保持与 UI 的有序事件语义）
    pub(super) tx_evt: &'a mpsc::Sender<AppEvent>,
}

pub async fn run_effects(effects: CoreEffects, dispatch: &CoreDispatch<'_>) {
    for effect in effects.actions {
        match effect {
            CoreEffect::SetToast(_) => {
                // 已在 reducer 循环中处理，跳过
            }
            CoreEffect::EmitState(app) => {
                // watch：整包替换最新快照并唤醒接收端，天然合并多帧为最新一帧
                let _ = dispatch.tx_state.send(*app);
            }
            CoreEffect::EmitToast(msg) => {
                let _ = dispatch.tx_evt.send(AppEvent::Toast(msg)).await;
            }
            CoreEffect::EmitError(err) => {
                let _ = dispatch.tx_evt.send(AppEvent::Error(err)).await;
            }
            CoreEffect::SendNeteaseHi { cmd, warn } => {
                if let Err(e) = dispatch.tx_netease_hi.send(cmd).await
                    && let Some(ctx) = warn
                {
                    tracing::warn!(err = %e, "{ctx}");
                }
            }
            CoreEffect::SendNeteaseLo { cmd, warn } => {
                if let Err(e) = dispatch.tx_netease_lo.send(cmd).await
                    && let Some(ctx) = warn
                {
                    tracing::warn!(err = %e, "{ctx}");
                }
            }
            CoreEffect::SendAudio { cmd, warn } => {
                if let Err(e) = dispatch.tx_audio.send(cmd).await
                    && let Some(ctx) = warn
                {
                    tracing::warn!(err = %e, "{ctx}");
                }
            }
        }
    }
}
