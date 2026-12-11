//! tmux 驱动的 TUI 端到端测试：启动 → 登录 → 搜索 → 播放。
//!
//! 通过 tmux 注入按键（send-keys）+ 截屏断言（capture-pane）驱动真实二进制，
//! 对应 TESTING.md「真机 E2E 清单」。未登录时把 TUI 生成的二维码还原成终端色块
//! 打印出来等人工扫码（其余步骤全自动）。
//!
//! 用法：
//!   cargo run -p tui-e2e -- --keywords 周杰伦            # 未登录则打印二维码等扫码
//!   cargo run -p tui-e2e -- --keywords 周杰伦 --no-login # 要求已有登录态
//!   cargo run -p tui-e2e -- --keep                       # 跑完保留 tmux 会话继续听歌

use clap::Parser;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

const SESSION: &str = "ncm-e2e";
const COLS: u32 = 140; // TUI 最小 122x29，留余量
const ROWS: u32 = 40;

// 断言串 = 渲染面文案，UI 改版时集中在此调整
const UI_TABS: &str = "歌单 [F1]";
const UI_QR_PANEL: &str = "二维码";
/// 登录态信号：顶栏账号区「已登录 · 昵称」；未登录时顶栏显示「未登录」
const UI_LOGGED_IN: &str = "已登录";
const UI_LOGGED_OUT: &str = "未登录";
/// 焦点在结果列表的信号：底部上下文键位条出现结果列表专属键
const UI_RESULT_HINT: &str = "p 播放";
const UI_PLAYING: &str = "播放中";

/// 顶栏账号区显示「已登录」且全屏无「未登录」= 登录态渲染正确
fn on_logged_in_screen(pane: &str) -> bool {
    pane.contains(UI_LOGGED_IN) && !pane.contains(UI_LOGGED_OUT)
}

#[derive(Parser)]
#[command(about = "tmux 驱动的 TUI 端到端测试（方法论见 TESTING.md「真机 E2E 清单」）")]
struct Args {
    #[arg(long, default_value = "周杰伦")]
    keywords: String,
    /// 跳过扫码，要求已有登录态
    #[arg(long)]
    no_login: bool,
    /// 跑完保留 tmux 会话
    #[arg(long)]
    keep: bool,
    /// 扫码登录等待秒数
    #[arg(long, default_value_t = 300)]
    login_timeout: u64,
    /// 透传给应用的额外参数，如 "--no-audio"
    #[arg(long, default_value = "")]
    app_args: String,
}

fn tmux(args: &[&str]) -> String {
    Command::new("tmux")
        .args(args)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn capture() -> String {
    tmux(&["capture-pane", "-p", "-t", SESSION])
}

fn wait_for<F: Fn(&str) -> bool>(pred: F, timeout: Duration) -> String {
    let deadline = Instant::now() + timeout;
    let mut c = capture();
    while Instant::now() < deadline {
        if pred(&c) {
            return c;
        }
        thread::sleep(Duration::from_secs(1));
        c = capture();
    }
    c
}

fn state_file() -> PathBuf {
    let data_dir = std::env::var("NETEASE_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            PathBuf::from(std::env::var("HOME").unwrap_or_default())
                .join(".local/share/netease-ratui")
        });
    data_dir.join("netease_state.json")
}

fn logged_in() -> bool {
    fs::read_to_string(state_file())
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("cookies")
                .and_then(|c| c.get("MUSIC_U"))
                .and_then(|x| x.as_str())
                .map(str::to_owned)
        })
        .is_some_and(|v| !v.trim().is_empty())
}

/// `时间: 01:13 / 03:58` → `(1, 13)`
fn clock(pane: &str) -> Option<(u32, u32)> {
    let rest = &pane[pane.find("时间: ")? + "时间: ".len()..];
    let mut it = rest.split(':');
    let mm: u32 = it.next()?.trim().parse().ok()?;
    let ss: u32 = it.next()?.get(..2)?.trim().parse().ok()?;
    Some((mm, ss))
}

/// `结果: 30 首` / `结果: 30` → `Some(30)`
fn result_count(pane: &str) -> Option<u32> {
    pane.match_indices("结果: ").find_map(|(i, _)| {
        let rest = &pane[i + "结果: ".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    })
}

/// `状态:播放中…` 所在片段（到下一个边框为止），未在播放返回空
fn play_status(pane: &str) -> &str {
    let Some(i) = pane.find(UI_PLAYING) else {
        return "";
    };
    let rest = &pane[i..];
    &rest[..rest.find(['│', '\n']).unwrap_or(rest.len())]
}

/// Dense1x2 半块字符行 → 模块矩阵（1 = 深色）；一个字符编码上下两个模块行
fn decode_dense1x2(rows: &[String]) -> Vec<Vec<u8>> {
    let w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    let mut out = Vec::with_capacity(rows.len() * 2);
    for r in rows {
        let mut chars: Vec<char> = r.chars().collect();
        chars.resize(w, ' ');
        let (mut top, mut bot) = (Vec::with_capacity(w), Vec::with_capacity(w));
        for c in chars {
            let (t, b) = match c {
                '▀' => (1, 0),
                '▄' => (0, 1),
                '█' => (1, 1),
                _ => (0, 0),
            };
            top.push(t);
            bot.push(b);
        }
        out.push(top);
        out.push(bot);
    }
    out
}

/// 模块矩阵 → Dense1x2 半块字符行（每行 2 个模块行，行尾空白裁掉）
fn encode_dense1x2(m: &[Vec<u8>]) -> Vec<String> {
    let mut out = Vec::new();
    let mut y = 0;
    while y < m.len() {
        let top = &m[y];
        let bot = m.get(y + 1).map(|r| r.as_slice()).unwrap_or(&[]);
        let line: String = top
            .iter()
            .enumerate()
            .map(|(x, t)| {
                let b = bot.get(x).copied().unwrap_or(0);
                match (t, b) {
                    (1, 0) => '▀',
                    (0, 1) => '▄',
                    (1, 1) => '█',
                    _ => ' ',
                }
            })
            .collect();
        out.push(line.trim_end().to_owned());
        y += 2;
    }
    out
}

/// 以深色包围盒为基准裁剪，四周留 4 模块静默区（越界则贴边）
fn crop_around_dark(m: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let ys: Vec<usize> = m
        .iter()
        .enumerate()
        .filter(|(_, r)| r.contains(&1))
        .map(|(y, _)| y)
        .collect();
    let mut xs = Vec::new();
    for (y, r) in m.iter().enumerate() {
        for (x, v) in r.iter().enumerate() {
            if *v == 1 {
                xs.push((y, x));
            }
        }
    }
    let Some(&y_min) = ys.iter().min() else {
        return Vec::new();
    };
    let y_max = *ys.iter().max().unwrap();
    let x_min = xs.iter().map(|(_, x)| *x).min().unwrap();
    let x_max = xs.iter().map(|(_, x)| *x).max().unwrap();
    let y0 = y_min.saturating_sub(4);
    let y1 = (y_max + 4).min(m.len().saturating_sub(1));
    let x0 = x_min.saturating_sub(4);
    let x1 = (x_max + 4).min(m[0].len().saturating_sub(1));
    m[y0..=y1].iter().map(|r| r[x0..=x1].to_vec()).collect()
}

/// 从截屏还原二维码并打印成终端色块（终端可扫）
fn print_qr_art(pane: &str) {
    let lines: Vec<&str> = pane.lines().collect();
    let Some(idx) = lines
        .iter()
        .position(|l| l.contains('┌') && l.contains(UI_QR_PANEL))
    else {
        println!("(未找到二维码面板)");
        return;
    };
    let mut art_rows: Vec<String> = Vec::new();
    for l in &lines[idx + 1..] {
        let seg = l.split('│').nth(1).unwrap_or("");
        if seg.trim().is_empty() || seg.chars().all(|c| matches!(c, ' ' | '▀' | '▄' | '█')) {
            art_rows.push(seg.to_owned());
        } else {
            break;
        }
    }
    let matrix = crop_around_dark(&decode_dense1x2(&art_rows));
    if matrix.is_empty() {
        println!("(二维码尚未渲染)");
        return;
    }
    println!("\n{}\n", encode_dense1x2(&matrix).join("\n"));
}

fn main() {
    let args = Args::parse();
    if Command::new("tmux").arg("--version").output().is_err() {
        eprintln!("需要 tmux");
        std::process::exit(2);
    }

    let mut results: Vec<(String, bool, String)> = Vec::new();
    macro_rules! check {
        ($name:expr, $ok:expr, $detail:expr) => {{
            let ok: bool = $ok;
            let detail: String = $detail;
            println!(
                "[{}] {}{}",
                if ok { "PASS" } else { "FAIL" },
                $name,
                if detail.is_empty() {
                    String::new()
                } else {
                    format!(" — {detail}")
                }
            );
            results.push(($name.to_owned(), ok, detail));
        }};
    }

    let _ = tmux(&["kill-session", "-t", SESSION]);
    let app_cmd = format!("cargo run --quiet -- {}", args.app_args)
        .trim()
        .to_owned();
    let _ = tmux(&[
        "new-session",
        "-d",
        "-s",
        SESSION,
        "-x",
        &COLS.to_string(),
        "-y",
        &ROWS.to_string(),
        &app_cmd,
    ]);

    let c = wait_for(
        |c| c.contains(UI_TABS) || c.contains(UI_QR_PANEL),
        Duration::from_secs(60),
    );
    check!(
        "TUI 启动",
        c.contains(UI_TABS) || c.contains(UI_QR_PANEL),
        String::new()
    );

    // ---- 登录 ----
    if logged_in() {
        let c = wait_for(on_logged_in_screen, Duration::from_secs(20));
        check!(
            "已有登录态（顶栏已登录）",
            on_logged_in_screen(&c),
            String::new()
        );
    } else if args.no_login {
        check!(
            "登录态",
            false,
            "--no-login 但 netease_state.json 无 MUSIC_U".to_owned()
        );
    } else {
        let _ = tmux(&["send-keys", "-t", SESSION, "l"]);
        let c = wait_for(
            |c| c.contains('█') || c.contains('▀') || c.contains('▄'),
            Duration::from_secs(30),
        );
        print_qr_art(&c);
        println!(
            "^^ 请用手机网易云 App 扫码并在手机上确认（{}s 内）",
            args.login_timeout
        );
        let deadline = Instant::now() + Duration::from_secs(args.login_timeout);
        let mut ok = false;
        while Instant::now() < deadline {
            if logged_in() {
                ok = true;
                break;
            }
            thread::sleep(Duration::from_secs(3));
        }
        check!("扫码登录落盘（MUSIC_U）", ok, String::new());
        let c = wait_for(on_logged_in_screen, Duration::from_secs(20));
        check!("TUI 显示已登录", on_logged_in_screen(&c), String::new());
    }

    // ---- 搜索 ----
    let _ = tmux(&["send-keys", "-t", SESSION, "F2"]);
    thread::sleep(Duration::from_millis(1000));
    let _ = tmux(&["send-keys", "-t", SESSION, &args.keywords]);
    thread::sleep(Duration::from_millis(500));
    let _ = tmux(&["send-keys", "-t", SESSION, "Enter"]);
    let c = wait_for(
        |c| result_count(c).is_some_and(|n| n > 0),
        Duration::from_secs(20),
    );
    let n = result_count(&c).unwrap_or(0);
    check!("搜索出结果", n > 0, format!("「{}」{n} 首", args.keywords));

    // ---- 播放（键位：Tab 到结果列表，p 播放；Enter 只用于提交搜索）----
    for _ in 0..5 {
        if capture().contains(UI_RESULT_HINT) {
            break;
        }
        let _ = tmux(&["send-keys", "-t", SESSION, "Tab"]);
        thread::sleep(Duration::from_millis(600));
    }
    check!(
        "焦点到结果列表",
        capture().contains(UI_RESULT_HINT),
        String::new()
    );
    let _ = tmux(&["send-keys", "-t", SESSION, "Down"]);
    thread::sleep(Duration::from_millis(500));
    let _ = tmux(&["send-keys", "-t", SESSION, "p"]);
    let c = wait_for(|c| c.contains(UI_PLAYING), Duration::from_secs(30));
    check!(
        "开始播放",
        c.contains(UI_PLAYING),
        play_status(&c).trim().to_owned()
    );

    let t1 = clock(&capture());
    thread::sleep(Duration::from_secs(4));
    let c2 = capture();
    let t2 = clock(&c2);
    check!(
        "播放进度推进",
        t1.is_some() && t2.is_some() && t2 > t1,
        format!("{t1:?} → {t2:?}")
    );

    // ---- 收尾 ----
    if args.keep {
        println!("\ntmux 会话保留在 {SESSION}（attach 后 q 退出 TUI）");
    } else {
        let _ = tmux(&["kill-session", "-t", SESSION]);
    }

    let n_fail = results.iter().filter(|(_, ok, _)| !ok).count();
    println!(
        "\n{}（共 {} 项检查）",
        if n_fail == 0 {
            "ALL PASS".to_owned()
        } else {
            format!("{n_fail} FAILED")
        },
        results.len()
    );
    std::process::exit(if n_fail > 0 { 1 } else { 0 });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense1x2_roundtrip() {
        let m = vec![vec![1, 0, 1], vec![0, 1, 0], vec![1, 1, 1], vec![0, 0, 1]];
        let art = encode_dense1x2(&m);
        assert_eq!(art, vec!["▀▄▀", "▀▀█"]);
        assert_eq!(decode_dense1x2(&art), m);
    }

    #[test]
    fn crop_keeps_quiet_zone() {
        let mut m = vec![vec![0u8; 12]; 12];
        m[6][6] = 1;
        let c = crop_around_dark(&m);
        // 深色在 (6,6)，四周 4 模块静默区 → 2..=10
        assert_eq!(c.len(), 9);
        assert_eq!(c[4][4], 1);
        assert_eq!(c.iter().flatten().filter(|v| **v == 1).count(), 1);
    }

    #[test]
    fn clock_parses_footer() {
        assert_eq!(clock("时间: 01:13 / 03:58 | 模式: 列表循环"), Some((1, 13)));
        assert_eq!(clock("no time here"), None);
    }

    #[test]
    fn result_count_parses_panel() {
        assert_eq!(result_count("│结果: 30 首││选中: 1"), Some(30));
        assert_eq!(result_count("结果: 0"), Some(0));
        assert_eq!(result_count("nothing"), None);
    }
}
