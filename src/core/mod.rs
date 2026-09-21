mod effects;
mod reducer;

pub mod infra;

pub mod utils;

pub mod prelude;
/// feature 层 → reducer 层 统一的处理结果三态语义：
///
/// - `Handled`：本 handler 已消费该命令/事件，级联到此终止。
/// - `NotMine`：与本 handler 无关（非本视图命令、req_id 过期、响应属于已失效的
///   加载流程等），级联应继续尝试下一个 handler。
/// - `Logout`：已确认「退出登录」意图且命令本身已被消费；feature 层不直接执行
///   登出链（停播、清 tracker、重置 App 等写操作收口在 reducer 层），委托调用方
///   执行。仅出现在 SettingsActivate 路径。
///
/// 与 reducer 层 UiAction 的分工：UiAction 是 UI 命令级联在 core::reducer 各
/// handler 之间流转的内部协议（含 Quit）；FeatureOutcome 是 feature 层向 reducer
/// 层汇报单次处理结果的边界协议。Netease 事件级联只会产生 Handled/NotMine 两态。
pub enum FeatureOutcome {
    Handled,
    NotMine,
    Logout,
}

// 公共导出
#[allow(unused_imports)]
pub use effects::{CoreDispatch, CoreEffect, CoreEffects};
pub use reducer::spawn_app_actor;
