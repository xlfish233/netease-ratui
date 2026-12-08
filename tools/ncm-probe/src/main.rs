//! 网易云 API 协议级探测工具。
//!
//! 独立复刻 weapi/eapi 请求加密（算法与 `src/netease/crypto.rs` 一致，代码不共享），
//! 直接打真实接口，用于 A/B 判定「上游端点问题 vs 本项目请求问题」。
//! 方法论见 TESTING.md「上游 API 排查」。
//!
//! 用法：
//!   cargo run -p ncm-probe -- eapi /api/cloudsearch/pc \
//!       '{"s":"周杰伦","type":1,"limit":5,"offset":0,"total":true}'
//!   cargo run -p ncm-probe -- weapi /api/register/anonimous \
//!       "{\"username\":\"$(cargo run -q -p ncm-probe -- anon-username DEVICE_ID)\"}"
//!   cargo run -p ncm-probe -- eapi /api/register/anonimous '{"username":"..."}'

use clap::{Parser, ValueEnum};
use rand::Rng;
use serde_json::{Map, Value};
use std::collections::HashMap;

mod crypto;

const UA_WEAPI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36 Edg/124.0.0.0";
const UA_EAPI: &str = "NeteaseMusic 9.0.90/5038 (iPhone; iOS 16.2; zh_CN)";

#[derive(Copy, Clone, ValueEnum)]
enum Mode {
    /// eapi 加密（AES-ECB + MD5 摘要），走 interface.music.163.com
    Eapi,
    /// weapi 加密（双 AES-CBC + RSA），走 music.163.com
    Weapi,
    /// 只输出匿名注册用户名构造结果（不发请求）
    AnonUsername,
}

#[derive(Parser)]
#[command(
    about = "网易云 API 协议级探测：独立复刻 weapi/eapi，直接打真实接口做 A/B 判定（方法论见 TESTING.md）"
)]
struct Args {
    #[arg(value_enum)]
    mode: Mode,
    /// 带 /api 前缀的原始路径；anon-username 时为 device_id
    uri: String,
    /// JSON 请求体（eapi 自动附加 header 对象）
    #[arg(default_value = "{}")]
    data: String,
    #[arg(long, default_value = "https://music.163.com")]
    domain: String,
    #[arg(long, default_value = "https://interface.music.163.com")]
    api_domain: String,
    /// 设备号（默认 52 个 0）
    #[arg(long)]
    device_id: Option<String>,
    /// 附加 Cookie，如 "MUSIC_U=xxx; __csrf=yyy"
    #[arg(long, default_value = "")]
    cookie: String,
}

fn parse_cookie(raw: &str) -> HashMap<String, String> {
    raw.split(';')
        .filter_map(|part| part.split_once('='))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect()
}

/// `/api/foo` → `/foo`（weapi/eapi URL 拼接规则）
fn strip_api(uri: &str) -> &str {
    uri.strip_prefix("/api").unwrap_or(uri)
}

fn cookie_string(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
        .collect::<Vec<_>>()
        .join("; ")
}

fn now_millis() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();

    if matches!(args.mode, Mode::AnonUsername) {
        println!("{}", crypto::anon_username(&args.uri));
        return Ok(());
    }

    let device_id = args.device_id.clone().unwrap_or_else(|| "0".repeat(52));
    let cookies = parse_cookie(&args.cookie);
    let mut data: Map<String, Value> = serde_json::from_str::<Value>(&args.data)
        .map_err(|e| format!("data 不是合法 JSON: {e}"))?
        .as_object()
        .cloned()
        .ok_or("data 必须是 JSON object")?;

    let (url, form, cookie_str) = match args.mode {
        Mode::Eapi => {
            let now_ms = now_millis();
            let mut rng = rand::thread_rng();
            let mut header_pairs: Vec<(String, String)> = vec![
                (
                    "osver".into(),
                    cookies
                        .get("osver")
                        .cloned()
                        .unwrap_or_else(|| "undefined".into()),
                ),
                (
                    "deviceId".into(),
                    cookies
                        .get("deviceId")
                        .cloned()
                        .unwrap_or_else(|| device_id.clone()),
                ),
                (
                    "os".into(),
                    cookies.get("os").cloned().unwrap_or_else(|| "pc".into()),
                ),
                (
                    "appver".into(),
                    cookies
                        .get("appver")
                        .cloned()
                        .unwrap_or_else(|| "8.20.20.231215173437".into()),
                ),
                ("versioncode".into(), "140".into()),
                ("mobilename".into(), String::new()),
                ("buildver".into(), now_ms.to_string()),
                ("resolution".into(), "1920x1080".into()),
                (
                    "__csrf".into(),
                    cookies.get("__csrf").cloned().unwrap_or_default(),
                ),
                ("channel".into(), "netease".into()),
                (
                    "requestId".into(),
                    format!("{now_ms}_{:04}", rng.gen_range(0..1000usize)),
                ),
            ];
            for k in ["MUSIC_U", "MUSIC_A"] {
                if let Some(v) = cookies.get(k) {
                    header_pairs.push((k.to_owned(), v.clone()));
                }
            }
            let header_obj: Map<String, Value> = header_pairs
                .iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect();
            // eapi 的 Cookie 头 = header 字段的镜像（与真实客户端一致）
            let cookie_str = cookie_string(&header_pairs);
            data.insert("header".into(), Value::Object(header_obj));
            let params = crypto::eapi(&args.uri, &Value::Object(data))?;
            let url = format!(
                "{}/eapi{}",
                args.api_domain.trim_end_matches('/'),
                strip_api(&args.uri)
            );
            (url, vec![("params", params)], cookie_str)
        }
        Mode::Weapi => {
            data.insert(
                "csrf_token".into(),
                Value::String(cookies.get("__csrf").cloned().unwrap_or_default()),
            );
            let (params, enc_sec_key) = crypto::weapi(&Value::Object(data))?;
            let url = format!(
                "{}/weapi{}",
                args.domain.trim_end_matches('/'),
                strip_api(&args.uri)
            );
            let mut merged: Vec<(String, String)> = vec![
                ("os".into(), "pc".into()),
                ("appver".into(), "3.1.17.204416".into()),
                ("channel".into(), "netease".into()),
                ("deviceId".into(), device_id.clone()),
                ("__remember_me".into(), "true".into()),
            ];
            merged.extend(cookies.iter().map(|(k, v)| (k.clone(), v.clone())));
            (
                url,
                vec![("params", params), ("encSecKey", enc_sec_key)],
                cookie_string(&merged),
            )
        }
        Mode::AnonUsername => unreachable!(),
    };

    let mut req = client_post(&url).header("Cookie", cookie_str).form(&form);
    req = match args.mode {
        Mode::Eapi => req.header("User-Agent", UA_EAPI),
        _ => req
            .header("Referer", &args.domain)
            .header("User-Agent", UA_WEAPI),
    };

    let resp = req.send().await?;
    let status = resp.status().as_u16();
    let body = resp.text().await?;
    println!("HTTP {status}  {url}");
    println!("{body}");
    Ok(())
}

fn client_post(url: &str) -> reqwest::RequestBuilder {
    reqwest::Client::new()
        .post(url)
        .header("Content-Type", "application/x-www-form-urlencoded")
}
