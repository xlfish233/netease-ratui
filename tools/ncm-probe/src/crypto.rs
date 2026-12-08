//! weapi/eapi 加密的独立实现。
//!
//! 算法与 `src/netease/crypto.rs` 一致，但代码与依赖用法刻意不共享：探测器要能
//! 排除「自家实现有 bug」的嫌疑，才能把问题判定到上游。

use aes::Aes128;
use base64::Engine;
use block_padding::Pkcs7;
use cbc::cipher::{BlockEncryptMut, KeyInit, KeyIvInit};
use md5::{Digest, Md5};
use rand::RngCore;
use rsa::pkcs8::DecodePublicKey;
use rsa::traits::PublicKeyParts;
use serde_json::Value;

const IV: &[u8] = b"0102030405060708";
const PRESET_KEY: &[u8] = b"0CoJUm6Qyw8W8jud";
const EAPI_KEY: &[u8] = b"e82ckenh8dichen8";
const ID_XOR_KEY: &[u8] = b"3go8&$8*3*3h0k(2)2";
const BASE62: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
const PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----\n\
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDgtQn2JZ34ZC28NWYpAUd98iZ3\n\
7BUrX/aKzmFbt7clFSs6sXqHauqKWqdtLkF2KexO40H1YTX8z2lSgBBOAxLsvakl\n\
V8k4cBFK9snQXE9/DDaFt6Rr7iVZMldczhC0JNgTz+SHXT6CBHuX3e9SdB1Ua44o\n\
ncaTWz7OBGLbCiK45wIDAQAB\n\
-----END PUBLIC KEY-----";

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
type Aes128EcbEnc = ecb::Encryptor<Aes128>;

fn aes_cbc_b64(pt: &[u8], key: &[u8]) -> Result<String, String> {
    let mut buf = pt.to_vec();
    let len = buf.len();
    buf.resize(len + 16, 0);
    let ct = Aes128CbcEnc::new(key.into(), IV.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, len)
        .map_err(|_| "AES-CBC 填充失败".to_owned())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(ct))
}

fn aes_ecb_hex_upper(pt: &[u8], key: &[u8]) -> Result<String, String> {
    let mut buf = pt.to_vec();
    let len = buf.len();
    buf.resize(len + 16, 0);
    let ct = Aes128EcbEnc::new(key.into())
        .encrypt_padded_mut::<Pkcs7>(&mut buf, len)
        .map_err(|_| "AES-ECB 填充失败".to_owned())?;
    Ok(hex::encode_upper(ct))
}

/// weapi 的 encSecKey：反转密钥左补零到 128 字节后按 RSA 原样模幂（无填充），hex 输出
fn rsa_none_hex(pt: &[u8]) -> Result<String, String> {
    let pk = rsa::RsaPublicKey::from_public_key_pem(PUBLIC_KEY_PEM)
        .map_err(|e| format!("公钥解析失败: {e}"))?;
    let mut padded = vec![0u8; 128usize.saturating_sub(pt.len())];
    padded.extend_from_slice(pt);
    let m = rsa::BigUint::from_bytes_be(&padded);
    let c = m.modpow(pk.e(), pk.n());
    let bytes = c.to_bytes_be();
    let mut out = vec![0u8; 128 - bytes.len()];
    out.extend_from_slice(&bytes);
    Ok(hex::encode(out))
}

fn random_base62_16() -> [u8; 16] {
    let mut rng = rand::thread_rng();
    let mut raw = [0u8; 16];
    rng.fill_bytes(&mut raw);
    let mut out = [0u8; 16];
    for (i, b) in raw.iter().enumerate() {
        out[i] = BASE62[*b as usize % BASE62.len()];
    }
    out
}

/// weapi 表单：`(params, encSecKey)`；`sk` 固定注入仅用于测试可复现
pub fn weapi_with_sk(data: &Value, sk: &[u8; 16]) -> Result<(String, String), String> {
    let text = serde_json::to_string(data).map_err(|e| e.to_string())?;
    let p1 = aes_cbc_b64(text.as_bytes(), PRESET_KEY)?;
    let params = aes_cbc_b64(p1.as_bytes(), sk)?;
    let mut reversed = *sk;
    reversed.reverse();
    Ok((params, rsa_none_hex(&reversed)?))
}

pub fn weapi(data: &Value) -> Result<(String, String), String> {
    weapi_with_sk(data, &random_base62_16())
}

/// eapi 表单：`params` = AES-ECB(hex 大写) of `{uri}-36cd479b6b5-{json}-36cd479b6b5-{md5}`
pub fn eapi(uri: &str, data: &Value) -> Result<String, String> {
    let text = serde_json::to_string(data).map_err(|e| e.to_string())?;
    let msg = format!("nobody{uri}use{text}md5forencrypt");
    let digest = hex::encode(Md5::digest(msg.as_bytes()));
    let payload = format!("{uri}-36cd479b6b5-{text}-36cd479b6b5-{digest}");
    aes_ecb_hex_upper(payload.as_bytes(), EAPI_KEY)
}

/// 匿名注册用户名构造（device_id → XOR → MD5 → base64 拼接再 base64）
pub fn anon_username(device_id: &str) -> String {
    let xored: Vec<u8> = device_id
        .as_bytes()
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ ID_XOR_KEY[i % ID_XOR_KEY.len()])
        .collect();
    let enc_id = base64::engine::general_purpose::STANDARD.encode(Md5::digest(&xored));
    base64::engine::general_purpose::STANDARD.encode(format!("{device_id} {enc_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use block_padding::Pkcs7;
    use cbc::cipher::{BlockDecryptMut, KeyInit, KeyIvInit};

    fn aes_cbc_unpad_b64(ct_b64: &str, key: &[u8]) -> String {
        let ct = base64::engine::general_purpose::STANDARD
            .decode(ct_b64)
            .unwrap();
        let mut buf = ct;
        let pt = cbc::Decryptor::<Aes128>::new(key.into(), IV.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .unwrap();
        String::from_utf8(pt.to_vec()).unwrap()
    }

    #[test]
    fn eapi_params_self_consistent() {
        let data = serde_json::json!({"s": "周杰伦", "type": 1});
        let params = eapi("/api/cloudsearch/pc", &data).unwrap();
        let ct = hex::decode(&params).unwrap();
        let mut buf = ct;
        let pt = ecb::Decryptor::<Aes128>::new(EAPI_KEY.into())
            .decrypt_padded_mut::<Pkcs7>(&mut buf)
            .unwrap();
        let text = String::from_utf8(pt.to_vec()).unwrap();
        assert!(text.starts_with("/api/cloudsearch/pc-36cd479b6b5-"));
        assert!(text.contains(r#""s":"周杰伦""#));
    }

    #[test]
    fn weapi_roundtrip_decrypts_to_original_json() {
        let data = serde_json::json!({"username": "abc", "csrf_token": ""});
        let sk: [u8; 16] = *b"abcdefghijklmnop";
        let (params, enc_sec_key) = weapi_with_sk(&data, &sk).unwrap();
        let p1 = aes_cbc_unpad_b64(&params, &sk);
        let text = aes_cbc_unpad_b64(&p1, PRESET_KEY);
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), data);
        assert_eq!(enc_sec_key.len(), 256);
    }

    #[test]
    fn anon_username_golden() {
        // 与真实接口联调时验证过的输出（tools 转写前的 Python 实现实测值）
        assert_eq!(
            anon_username("4C2EDE907400DCA83067ED8FE79FD19BAECA592C97738604A172"),
            "NEMyRURFOTA3NDAwRENBODMwNjdFRDhGRTc5RkQxOUJBRUNBNTkyQzk3NzM4NjA0QTE3MiBKbk9QczVhOGhjL09RUEVUZzdyNmV3PT0="
        );
    }
}
