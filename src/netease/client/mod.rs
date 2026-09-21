mod config;
mod cookie;
mod error;
mod types;

pub use config::{ClientState, NeteaseClientConfig};
pub use error::NeteaseError;
pub use types::{QrPlatform, ValidateCookieResult};

use crate::netease::crypto::{self, CryptoMode};
use crate::netease::util;
use cookie::{cookie_obj_to_string, create_header_cookie, process_cookie_object, update_cookies};
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderValue, REFERER, SET_COOKIE, USER_AGENT};
use serde_json::{Value, json};
use std::fs;
use std::time::Duration;
use types::{UA_API_IPHONE, UA_LINUX, UA_WEAPI_PC};

#[derive(Debug)]
pub struct NeteaseClient {
    http: reqwest::Client,
    pub cfg: NeteaseClientConfig,
    pub state: ClientState,
}

impl NeteaseClient {
    pub fn new(cfg: NeteaseClientConfig) -> Result<Self, NeteaseError> {
        fs::create_dir_all(&cfg.data_dir).map_err(NeteaseError::Io)?;

        // 仅 API 调用走此 client；音频下载在 src/audio_worker/transfer.rs 自带超时
        let http = reqwest::Client::builder()
            .user_agent("netease-ratui")
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(NeteaseError::Reqwest)?;

        let mut client = Self {
            http,
            state: config::load_state(&cfg.data_dir)?,
            cfg,
        };

        if client.state.device_id.is_none() {
            client.state.device_id = Some(util::generate_device_id());
            client.save_state()?;
        }

        Ok(client)
    }

    fn device_id(&self) -> &str {
        self.state.device_id.as_deref().unwrap_or("UNKNOWN")
    }

    fn save_state(&self) -> Result<(), NeteaseError> {
        config::save_state(&self.cfg.data_dir, &self.state)
    }

    // ========== Auth Methods ==========

    pub fn is_logged_in(&self) -> bool {
        self.state
            .cookies
            .get("MUSIC_U")
            .is_some_and(|v| !v.trim().is_empty())
    }

    #[allow(dead_code)]
    pub fn cookie_string(&self) -> String {
        self.state
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub async fn ensure_anonymous(&mut self) -> Result<(), NeteaseError> {
        if self.is_logged_in() {
            return Ok(());
        }
        if self.state.cookies.contains_key("MUSIC_A") {
            return Ok(());
        }
        self.register_anonymous().await?;
        Ok(())
    }

    pub async fn register_anonymous(&mut self) -> Result<Value, NeteaseError> {
        let device_id = self.device_id().to_owned();
        let username = util::build_anonymous_username(&device_id);
        self.request(
            "/api/register/anonimous",
            json!({ "username": username }),
            CryptoMode::Weapi,
        )
        .await
    }

    pub async fn login_qr_key(&mut self) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/login/qrcode/unikey",
            json!({ "type": 3 }),
            CryptoMode::Eapi,
        )
        .await
    }

    pub fn login_qr_url(&self, key: &str, platform: QrPlatform) -> String {
        use cookie::generate_chain_id;
        let mut url = format!("https://music.163.com/login?codekey={key}");
        if matches!(platform, QrPlatform::Web) {
            let chain_id = generate_chain_id(&self.state.cookies);
            url.push_str("&chainId=");
            url.push_str(&chain_id);
        }
        url
    }

    pub async fn login_qr_check(&mut self, key: &str) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/login/qrcode/client/login",
            json!({ "key": key, "type": 3 }),
            CryptoMode::Eapi,
        )
        .await
    }

    pub fn logout_local(&mut self) -> Result<(), NeteaseError> {
        self.state.cookies.clear();
        self.save_state()?;
        Ok(())
    }

    pub async fn set_cookie_and_validate(
        &mut self,
        music_u: &str,
    ) -> Result<ValidateCookieResult, NeteaseError> {
        self.state
            .cookies
            .insert("MUSIC_U".to_owned(), music_u.to_owned());
        self.save_state()?;

        match self.user_account().await {
            Ok(v) => {
                let resp: crate::netease::models::dto::UserAccountResp =
                    serde_json::from_value(v).map_err(NeteaseError::Serde)?;
                let account = resp.account.ok_or_else(|| {
                    NeteaseError::CookieValidationFailed("未找到账号信息".to_owned())
                })?;
                let profile = resp.profile.ok_or_else(|| {
                    NeteaseError::CookieValidationFailed("未找到用户资料".to_owned())
                })?;
                Ok(ValidateCookieResult {
                    uid: account.id,
                    nickname: profile.nickname,
                })
            }
            Err(e) => match classify_validation_failure(&e) {
                ValidationFailure::Auth => {
                    self.state.cookies.remove("MUSIC_U");
                    self.save_state()?;
                    Err(NeteaseError::CookieValidationFailed(format!(
                        "Cookie 验证失败: {e}"
                    )))
                }
                ValidationFailure::Transient => {
                    // 网络抖动等瞬时故障：不能证明 cookie 无效，保留 MUSIC_U，
                    // 提示「稍后自动重试」而非误导用户重新登录
                    Err(NeteaseError::CookieValidationFailed(format!(
                        "网络异常，登录状态已保留，稍后自动重试（{e}）"
                    )))
                }
            },
        }
    }

    // ========== API Methods ==========

    pub async fn cloudsearch(
        &mut self,
        keywords: &str,
        kind: i64,
        limit: i64,
        offset: i64,
    ) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/cloudsearch/pc",
            json!({
              "s": keywords,
              "type": kind,
              "limit": limit,
              "offset": offset,
              "total": true,
            }),
            CryptoMode::Eapi,
        )
        .await
    }

    pub async fn song_url(&mut self, ids: &[i64], br: i64) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        let ids_str = serde_json::to_string(ids).map_err(NeteaseError::Serde)?;
        self.request(
            "/api/song/enhance/player/url",
            json!({ "ids": ids_str, "br": br }),
            CryptoMode::Eapi,
        )
        .await
    }

    pub async fn lyric(&mut self, id: i64) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/song/lyric",
            json!({
              "id": id,
              "tv": -1,
              "lv": -1,
              "rv": -1,
              "kv": -1,
              "_nmclfl": 1,
            }),
            CryptoMode::Eapi,
        )
        .await
    }

    pub async fn user_account(&mut self) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request("/api/nuser/account/get", json!({}), CryptoMode::Weapi)
            .await
    }

    pub async fn user_playlist(
        &mut self,
        uid: i64,
        limit: i64,
        offset: i64,
    ) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/user/playlist",
            json!({
              "uid": uid,
              "limit": limit,
              "offset": offset,
              "includeVideo": true,
            }),
            CryptoMode::Weapi,
        )
        .await
    }

    pub async fn playlist_detail(&mut self, id: i64) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        self.request(
            "/api/v6/playlist/detail",
            json!({
              "id": id,
              "n": 100000,
              "s": 8,
            }),
            CryptoMode::Weapi,
        )
        .await
    }

    pub async fn song_detail_by_ids(&mut self, ids: &[i64]) -> Result<Value, NeteaseError> {
        self.ensure_anonymous().await?;
        let c = ids.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>();
        let c = serde_json::to_string(&c).map_err(NeteaseError::Serde)?;
        self.request("/api/v3/song/detail", json!({ "c": c }), CryptoMode::Weapi)
            .await
    }

    // ========== Request Methods ==========

    async fn request(
        &mut self,
        uri: &str,
        mut data: Value,
        crypto: CryptoMode,
    ) -> Result<Value, NeteaseError> {
        if !data.is_object() {
            return Err(NeteaseError::BadInput("data 必须是 JSON object"));
        }

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/x-www-form-urlencoded"),
        );

        let mut cookie = process_cookie_object(&self.state.cookies, self.device_id(), uri);

        let (url, form, _should_return_early) = match crypto {
            CryptoMode::Weapi => {
                headers.insert(
                    REFERER,
                    HeaderValue::from_str(&self.cfg.domain)
                        .map_err(|e| NeteaseError::BadHeader(format!("REFERER: {e}")))?,
                );
                headers.insert(USER_AGENT, HeaderValue::from_static(UA_WEAPI_PC));
                let csrf = cookie.get("__csrf").cloned().unwrap_or_default();
                data.as_object_mut()
                    .ok_or(NeteaseError::BadInput("data 必须是 JSON object"))?
                    .insert("csrf_token".to_owned(), Value::String(csrf));

                let f = crypto::weapi(&data).map_err(|e| NeteaseError::Crypto(format!("{e}")))?;
                cookie.insert("os".to_owned(), "pc".to_owned());

                let url = format!(
                    "{}/weapi/{}",
                    self.cfg.domain.trim_end_matches('/'),
                    uri.trim_start_matches("/api/"),
                );
                let form = vec![("params", f.params), ("encSecKey", f.enc_sec_key)];
                (url, form, false)
            }
            CryptoMode::Linuxapi => {
                headers.insert(USER_AGENT, HeaderValue::from_static(UA_LINUX));
                let url = format!(
                    "{}/api/linux/forward",
                    self.cfg.domain.trim_end_matches('/')
                );
                let linux_obj = json!({
                    "method": "POST",
                    "url": format!("{}{}", self.cfg.domain.trim_end_matches('/'), uri),
                    "params": data,
                });
                let f = crypto::linuxapi(&linux_obj)
                    .map_err(|e| NeteaseError::Crypto(format!("{e}")))?;
                let form = vec![("eparams", f.eparams)];
                (url, form, false)
            }
            CryptoMode::Eapi => {
                use cookie::build_eapi_header;
                headers.insert(USER_AGENT, HeaderValue::from_static(UA_API_IPHONE));
                let header = build_eapi_header(&cookie, self.device_id());
                let header_cookie = create_header_cookie(&header);

                data.as_object_mut()
                    .ok_or(NeteaseError::BadInput("data 必须是 JSON object"))?
                    .insert("header".to_owned(), json!(header));

                self.state.cookies.insert(
                    "os".to_owned(),
                    cookie.get("os").cloned().unwrap_or_else(|| "pc".to_owned()),
                );

                let f =
                    crypto::eapi(uri, &data).map_err(|e| NeteaseError::Crypto(format!("{e}")))?;
                let url = format!(
                    "{}/eapi/{}",
                    self.cfg.api_domain.trim_end_matches('/'),
                    uri.trim_start_matches("/api/"),
                );
                let form = vec![("params", f.params)];

                headers.insert(
                    "Cookie",
                    HeaderValue::from_str(&header_cookie).map_err(|e| {
                        NeteaseError::BadHeader(format!("Cookie(header cookie): {e}"))
                    })?,
                );
                return self.send(url, uri, headers, form).await;
            }
        };

        headers.insert(
            "Cookie",
            HeaderValue::from_str(&cookie_obj_to_string(&cookie))
                .map_err(|e| NeteaseError::BadHeader(format!("Cookie: {e}")))?,
        );
        self.send(url, uri, headers, form).await
    }

    async fn send(
        &mut self,
        url: String,
        uri: &str,
        headers: HeaderMap,
        form: Vec<(&'static str, String)>,
    ) -> Result<Value, NeteaseError> {
        let resp = match self
            .http
            .post(url.clone())
            .headers(headers.clone())
            .form(&form)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                if url.contains("https://interface.music.163.com/") {
                    tracing::warn!(url = %url, err = %e, "请求失败，降级到 music.163.com");
                    let fallback =
                        url.replace("https://interface.music.163.com/", "https://music.163.com/");
                    self.http
                        .post(fallback)
                        .headers(headers)
                        .form(&form)
                        .send()
                        .await
                        .map_err(NeteaseError::Reqwest)?
                } else {
                    return Err(NeteaseError::Reqwest(e));
                }
            }
        };

        if !resp.status().is_success() {
            return Err(NeteaseError::Api {
                code: resp.status().as_u16() as i32,
                msg: format!("HTTP {}", resp.status()),
            });
        }

        let set_cookies = resp
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok().map(ToOwned::to_owned))
            .collect::<Vec<String>>();

        let bytes = resp.bytes().await.map_err(NeteaseError::Reqwest)?;
        let body: Value = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()));

        update_cookies(&mut self.state.cookies, &set_cookies);
        self.save_state()?;

        // 业务码校验：HTTP 200 但 body 携带错误码（如 -460 反作弊、301 未登录）时
        // 不能当成功解析，否则会得到「搜索无结果/歌单为空」的假象
        if let Some(code) = body_api_code(&body)
            && !is_acceptable_api_code(uri, Some(code))
        {
            return Err(NeteaseError::Api {
                code: code as i32,
                msg: api_error_message(&body),
            });
        }

        Ok(body)
    }
}

// ========== API 业务码校验（纯函数，便于单测） ==========

/// API 响应 body 顶层携带的业务码；非 object、无 code 字段或非整数时返回 None
fn body_api_code(body: &Value) -> Option<i64> {
    body.as_object()?.get("code")?.as_i64()
}

/// 二维码轮询端点：800(已过期)/801(待扫码)/802(已扫码待确认)/803(确认登录)
/// 都是合法的轮询状态码，不能按错误处理
fn is_qr_check_uri(uri: &str) -> bool {
    uri.contains("/api/login/qrcode/client/login")
}

/// 判断 API 业务码是否放行：
/// - 200 或 body 无 code 字段 → 放行
/// - 二维码轮询端点的 800-803（轮询状态码）→ 放行
/// - 其余（如 -460 反作弊、301 未登录、400 参数错误）→ 拒绝
fn is_acceptable_api_code(uri: &str, code: Option<i64>) -> bool {
    match code {
        None => true,
        Some(200) => true,
        Some(c) => is_qr_check_uri(uri) && (800..=803).contains(&c),
    }
}

/// 提取 API 错误响应中的人类可读信息（NetEase 错误体用 msg 或 message 字段）
fn api_error_message(body: &Value) -> String {
    ["msg", "message"]
        .iter()
        .find_map(|k| body.get(k).and_then(Value::as_str))
        .unwrap_or("未知错误")
        .to_owned()
}

/// user_account() 验证失败的分类：决定删除还是保留 MUSIC_U
enum ValidationFailure {
    /// 认证形失败：服务器明确拒绝该 cookie → 删除 MUSIC_U
    Auth,
    /// 瞬时失败（网络/超时/风控）：cookie 可能仍有效 → 保留 MUSIC_U 待重试
    Transient,
}

/// 把 user_account() 的失败分类为「认证形」或「瞬时」。
/// 原则：只有服务器明确判定未登录/凭证无效时才删 cookie，网络抖动不丢登录态。
fn classify_validation_failure(err: &NeteaseError) -> ValidationFailure {
    match err {
        // 鉴权类业务码（-100 需要登录 / 301 未登录）→ cookie 已被服务器拒绝
        NeteaseError::Api { code, .. } if NeteaseError::is_auth_code(*code) => {
            ValidationFailure::Auth
        }
        // 其它业务错误（如 -460 网络频繁）不能证明 cookie 无效 → 保留
        NeteaseError::Api { .. } => ValidationFailure::Transient,
        // 结构性验证失败（响应缺 account/profile）→ cookie 未被接受
        NeteaseError::CookieValidationFailed(_) => ValidationFailure::Auth,
        // 网络/IO/序列化/加密等基础设施错误 → 保留
        _ => ValidationFailure::Transient,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    fn test_cfg(data_dir: &Path) -> NeteaseClientConfig {
        NeteaseClientConfig {
            domain: "https://music.163.com".to_owned(),
            api_domain: "https://interface.music.163.com".to_owned(),
            data_dir: data_dir.to_path_buf(),
        }
    }

    #[test]
    fn new_survives_corrupted_state_file() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(config::state_path(dir.path()), "损坏的 state").unwrap();

        let client = NeteaseClient::new(test_cfg(dir.path()));
        let client = client.expect("损坏的 state 文件不应导致 NeteaseClient::new 失败");
        assert!(client.state.cookies.is_empty());
        assert!(client.state.device_id.is_some(), "应重新生成 device_id");
    }

    #[test]
    fn new_regenerates_device_id_and_persists() {
        let dir = tempfile::tempdir().unwrap();

        let client = NeteaseClient::new(test_cfg(dir.path())).unwrap();
        assert!(client.state.device_id.is_some());

        let reloaded = config::load_state(dir.path()).unwrap();
        assert_eq!(reloaded.device_id, client.state.device_id);
    }
    #[test]
    fn api_code_gate_accepts_200_and_missing_code() {
        assert!(is_acceptable_api_code("/api/cloudsearch/pc", Some(200)));
        assert!(is_acceptable_api_code("/api/v3/song/detail", None));
        assert_eq!(
            body_api_code(&serde_json::json!({ "code": 200, "result": {} })),
            Some(200)
        );
        assert_eq!(body_api_code(&serde_json::json!({ "songs": [] })), None);
        // 非 object body（如纯文本响应）无业务码
        assert_eq!(body_api_code(&Value::String("ok".to_owned())), None);
    }

    #[test]
    fn api_code_gate_rejects_error_codes() {
        assert!(!is_acceptable_api_code("/api/cloudsearch/pc", Some(-460)));
        assert!(!is_acceptable_api_code("/api/nuser/account/get", Some(301)));
        assert!(!is_acceptable_api_code("/api/user/playlist", Some(400)));
    }

    #[test]
    fn api_code_gate_exempts_qr_polling_codes() {
        let qr = "/api/login/qrcode/client/login";
        for code in 800..=803 {
            assert!(
                is_acceptable_api_code(qr, Some(code)),
                "QR 轮询 code={code} 应放行"
            );
        }
        // 豁免只对二维码轮询端点生效
        assert!(!is_acceptable_api_code("/api/cloudsearch/pc", Some(801)));
        // 二维码端点的其它错误码仍拒绝
        assert!(!is_acceptable_api_code(qr, Some(-460)));
    }

    #[test]
    fn api_error_message_prefers_msg_then_message() {
        assert_eq!(
            api_error_message(&serde_json::json!({ "code": -460, "msg": "网络频繁" })),
            "网络频繁"
        );
        assert_eq!(
            api_error_message(&serde_json::json!({ "code": 301, "message": "未登录" })),
            "未登录"
        );
        assert_eq!(
            api_error_message(&serde_json::json!({ "code": 500 })),
            "未知错误"
        );
    }

    #[test]
    fn classify_auth_failures_remove_cookie() {
        // 鉴权类业务码 → 删除路径
        for code in [-100, 301] {
            assert!(
                matches!(
                    classify_validation_failure(&NeteaseError::Api {
                        code,
                        msg: "未登录".to_owned()
                    }),
                    ValidationFailure::Auth
                ),
                "code={code} 应归类为认证形失败"
            );
        }
        // 结构性验证失败 → 删除路径
        assert!(matches!(
            classify_validation_failure(&NeteaseError::CookieValidationFailed(
                "未找到账号信息".to_owned()
            )),
            ValidationFailure::Auth
        ));
    }

    #[test]
    fn classify_transient_failures_keep_cookie() {
        // 风控类业务码（-460 网络频繁）→ 保留路径
        assert!(matches!(
            classify_validation_failure(&NeteaseError::Api {
                code: -460,
                msg: "网络频繁".to_owned()
            }),
            ValidationFailure::Transient
        ));
        // IO 超时 → 保留路径
        let io_err = NeteaseError::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "request timed out",
        ));
        assert!(matches!(
            classify_validation_failure(&io_err),
            ValidationFailure::Transient
        ));
    }

    #[tokio::test]
    async fn classify_reqwest_error_keeps_cookie() {
        // 非法 URL 在本地即失败，不产生网络 IO，可得到真实的 reqwest::Error
        let err = reqwest::Client::new()
            .post("not a url")
            .form(&[("params", "x")])
            .send()
            .await
            .unwrap_err();
        assert!(matches!(
            classify_validation_failure(&NeteaseError::Reqwest(err)),
            ValidationFailure::Transient
        ));
    }

    #[test]
    fn is_logged_in_requires_non_empty_music_u() {
        let dir = tempfile::tempdir().unwrap();
        let mut client = NeteaseClient::new(test_cfg(dir.path())).unwrap();

        client
            .state
            .cookies
            .insert("MUSIC_U".to_owned(), "token".to_owned());
        assert!(client.is_logged_in());

        // 空值（服务端删除指令被 update_cookies 落库后不应出现，但防御性判断）
        client
            .state
            .cookies
            .insert("MUSIC_U".to_owned(), String::new());
        assert!(!client.is_logged_in(), "空 MUSIC_U 不应视为已登录");

        client
            .state
            .cookies
            .insert("MUSIC_U".to_owned(), "   ".to_owned());
        assert!(!client.is_logged_in(), "纯空白 MUSIC_U 不应视为已登录");

        client.state.cookies.remove("MUSIC_U");
        assert!(!client.is_logged_in());
    }
}
