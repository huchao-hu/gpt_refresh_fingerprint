use std::fs;
use std::path::Path;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// API Key 模式固定隔离键
pub const APIKEY_MODE_KEY: &str = "apikey_mode";

/// 从 auth.json 读取到的用户身份主体
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserIdentity {
    /// 确定性安全目录键（与现有 Python 脚本字节级一致：acct_<sha256[:12]>）
    pub account_key: String,
    /// 本机完整邮箱（不落盘明文 Token）
    pub email: String,
    /// 隐私脱敏邮箱（如 va***s@i***d.com）
    pub masked_email: String,
}

/// auth.json 解析状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthReadResult {
    /// 未登录或无有效凭据
    SignedOut,
    /// 文件正处于半写入状态，调用方应延后重试
    HalfWrittenRetry,
    /// 已解析出合法账号主体
    LoggedIn(UserIdentity),
}

/// 将用户主体标识转为与 Python 版完全一致的 `acct_<sha256前12位>` 安全键
pub fn hash_identity_key(raw_identity: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_identity.as_bytes());
    let hex_digest = hex::encode(hasher.finalize());
    format!("acct_{}", &hex_digest[..12])
}

/// 将邮箱脱敏为人类可辨认的提示串（如 va***s@i***d.com）
pub fn mask_email_hint(email: &str) -> String {
    let trimmed = email.trim();
    let Some((local, domain)) = trimmed.split_once('@') else {
        return String::new();
    };
    if local.is_empty() || domain.is_empty() {
        return String::new();
    }

    let local_chars: Vec<char> = local.chars().collect();
    let masked_local = match local_chars.len() {
        0 => String::new(),
        1 | 2 => format!("{}***", local_chars[0]),
        n => format!(
            "{}{}***{}",
            local_chars[0],
            local_chars[1],
            local_chars[n - 1]
        ),
    };

    let mut domain_parts = domain.split('.');
    let host = domain_parts.next().unwrap_or_default();
    let suffix_parts: Vec<&str> = domain_parts.collect();
    let suffix = if suffix_parts.is_empty() {
        String::new()
    } else {
        format!(".{}", suffix_parts.join("."))
    };

    let host_chars: Vec<char> = host.chars().collect();
    let masked_host = match host_chars.len() {
        0 => String::new(),
        1 | 2 => format!("{}***", host_chars[0]),
        n => format!("{}***{}", host_chars[0], host_chars[n - 1]),
    };

    format!("{masked_local}@{masked_host}{suffix}")
}

/// 本地安全解码 JWT Payload 段（不校验签名、不发起网络请求）
pub fn decode_jwt_payload(token: &str) -> Option<Value> {
    let mut parts = token.split('.');
    let _header = parts.next()?;
    let payload_b64 = parts.next()?;
    let _sig = parts.next()?;
    if parts.next().is_some() {
        return None;
    }

    // 去除可能附带的 '=' 填充后使用 URL_SAFE_NO_PAD 解码
    let trimmed = payload_b64.trim_end_matches('=');
    let bytes = URL_SAFE_NO_PAD.decode(trimmed.as_bytes()).ok()?;
    let val: Value = serde_json::from_slice(&bytes).ok()?;
    val.is_object().then_some(val)
}

/// 从 JSON 对象中的 JWT 提取完整邮箱
fn extract_email_from_tokens(tokens: &Value) -> String {
    for key in ["id_token", "access_token"] {
        let Some(tok) = tokens.get(key).and_then(Value::as_str) else {
            continue;
        };
        let Some(claims) = decode_jwt_payload(tok) else {
            continue;
        };
        let email = claims
            .get("email")
            .and_then(Value::as_str)
            .or_else(|| {
                claims
                    .get("https://api.openai.com/profile")
                    .and_then(|p| p.get("email"))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default()
            .trim();
        if email.contains('@') {
            return email.to_string();
        }
    }
    String::new()
}

/// 解析 auth.json 提取当前用户身份主体与完整邮箱
pub fn extract_auth_identity(auth_file: &Path) -> AuthReadResult {
    if !auth_file.exists() {
        return AuthReadResult::SignedOut;
    }
    let Ok(raw_text) = fs::read_to_string(auth_file) else {
        return AuthReadResult::HalfWrittenRetry;
    };
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return AuthReadResult::SignedOut;
    }
    let Ok(data) = serde_json::from_str::<Value>(trimmed) else {
        return AuthReadResult::HalfWrittenRetry;
    };
    if !data.is_object() {
        return AuthReadResult::SignedOut;
    }

    if let Some(tokens) = data.get("tokens").filter(|v| v.is_object()) {
        let access_tok = tokens
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let id_tok = tokens
            .get("id_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();
        let account_id = tokens
            .get("account_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim();

        let email = extract_email_from_tokens(tokens);
        let masked_email = mask_email_hint(&email);

        // 优先从 access_token / id_token 中提取 chatgpt_user_id 或 sub（同号切工作区保持同一键）
        for tok in [access_tok, id_tok] {
            if let Some(claims) = decode_jwt_payload(tok) {
                let user_id = claims
                    .get("https://api.openai.com/auth")
                    .and_then(|a| a.get("chatgpt_user_id"))
                    .and_then(Value::as_str)
                    .or_else(|| claims.get("sub").and_then(Value::as_str))
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                if let Some(uid) = user_id {
                    return AuthReadResult::LoggedIn(UserIdentity {
                        account_key: hash_identity_key(uid),
                        email,
                        masked_email,
                    });
                }
            }
        }

        if !account_id.is_empty() {
            return AuthReadResult::LoggedIn(UserIdentity {
                account_key: hash_identity_key(&format!("account:{account_id}")),
                email,
                masked_email,
            });
        }

        if !access_tok.is_empty() {
            let prefix: String = access_tok.chars().take(48).collect();
            return AuthReadResult::LoggedIn(UserIdentity {
                account_key: hash_identity_key(&format!("tok:{prefix}")),
                email,
                masked_email,
            });
        }
    }

    if let Some(api_key) = data.get("OPENAI_API_KEY").and_then(Value::as_str) {
        let key_clean = api_key.trim();
        if !key_clean.is_empty() && !key_clean.eq_ignore_ascii_case("null") {
            return AuthReadResult::LoggedIn(UserIdentity {
                account_key: APIKEY_MODE_KEY.to_string(),
                email: "API Key 模式".to_string(),
                masked_email: "API Key 模式".to_string(),
            });
        }
    }

    AuthReadResult::SignedOut
}
