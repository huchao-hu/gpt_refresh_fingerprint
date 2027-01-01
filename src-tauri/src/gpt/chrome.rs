//! Rust 内直接发送指纹请求，同一任务共用 TLS、HTTP/2 连接池和 Cookie 会话。
pub(super) use super::fingerprint::Fingerprint;
use super::{metrics, R};
use futures_util::StreamExt;
use reqwest::Url;
use serde::Serialize;
use std::{
    io::{Cursor, Read},
    sync::Arc,
    time::Duration,
};
use wreq::{
    cookie::{CookieStore, Cookies, Jar},
    header::{HeaderMap, HeaderName, HeaderValue, OrigHeaderMap},
    http2::{StreamDependency, StreamId},
    redirect::Policy,
    retry, IntoEmulation, Method, StatusCode, Uri, Version,
};
use wreq_util::{Emulation, Platform, Profile};

const ERROR: &str = "浏览器指纹请求失败，请检查网络或本次代理";
const MAX_BODY: usize = 1024 * 1024;
const CHAT: &str = "https://chatgpt.com/";

/// 精确映射 qq-code/curl_cffi 的 impersonate 名称，未知版本不能自动退回其他指纹。
fn emulation(fingerprint: &Fingerprint) -> R<wreq::Emulation> {
    let profile = match fingerprint.impersonate.as_str() {
        "chrome124" => Profile::Chrome124,
        "chrome131" | "chrome131_android" => Profile::Chrome131,
        "chrome136" => Profile::Chrome136,
        "chrome145" => Profile::Chrome145,
        "chrome146" => Profile::Chrome146,
        "safari17_2_ios" => Profile::SafariIos17_2,
        "safari18_0_ios" => Profile::SafariIPad18,
        _ => return Err("保存的浏览器指纹版本不受支持，请重新登录 GPT".into()),
    };
    let platform = match fingerprint.sec_ch_ua_platform.as_str() {
        "\"macOS\"" => Platform::MacOS,
        "\"Android\"" => Platform::Android,
        "\"iPhone\"" | "\"iPad\"" => Platform::IOS,
        _ => Platform::Windows,
    };
    // qq-code 显式关闭 curl_cffi 默认请求头，UA/Client Hints 只来自其指纹池。
    let mut options: wreq::Emulation = Emulation::builder()
        .profile(profile)
        .platform(platform)
        .headers(false)
        .build()
        .into_emulation();
    if let Some(tls) = &mut options.tls_options {
        // 固定为 qq-code 档案的 AES 优先顺序，避免本机编译方式改变 TLS 1.3 排序。
        tls.aes_hw_override = Some(true);
        if fingerprint.impersonate == "chrome131_android" {
            // curl_cffi 的 Android 131 档案未启用桌面版的 ML-KEM 密钥组。
            tls.curves_list = Some("X25519:P-256:P-384".into());
        }
        if fingerprint.impersonate == "safari18_0_ios" {
            // iOS 18 相较 17.2 移除了 ECDSA/SHA-1，其余签名算法顺序仍保留。
            tls.sigalgs_list = Some("ecdsa_secp256r1_sha256:rsa_pss_rsae_sha256:rsa_pkcs1_sha256:ecdsa_secp384r1_sha384:rsa_pss_rsae_sha384:rsa_pss_rsae_sha384:rsa_pkcs1_sha384:rsa_pss_rsae_sha512:rsa_pkcs1_sha512:rsa_pkcs1_sha1".into());
        }
    }
    if let Some(http2) = &mut options.http2_options {
        let safari = fingerprint.impersonate.starts_with("safari");
        let weight = if fingerprint.impersonate == "safari17_2_ios" {
            254
        } else {
            255
        };
        // curl_cffi 的实际 HEADERS 帧权重与 wreq 默认值不同，线上采样后固定对齐。
        http2.headers_stream_dependency =
            Some(StreamDependency::new(StreamId::zero(), weight, !safari));
    }
    Ok(options)
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("chatgpt.com" | "auth.openai.com" | "sentinel.openai.com")
        )
}

fn network_error(error: wreq::Error) -> String {
    let detail = if error.is_timeout() {
        "请求超时"
    } else if error.is_connect() {
        "连接失败"
    } else if error.is_builder() {
        "请求参数无效"
    } else {
        "传输异常"
    };
    format!("{ERROR}（{detail}）")
}

// 退出请求需要区分真正的超时和其他传输失败。其他调用继续收到原来的错误信息。
pub(super) enum SendError {
    Timeout(String),
    Other(String),
}

impl From<wreq::Error> for SendError {
    fn from(error: wreq::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout(network_error(error))
        } else {
            Self::Other(network_error(error))
        }
    }
}

struct CurlCookies(Arc<Jar>);

impl CookieStore for CurlCookies {
    fn set_cookies(&self, headers: &mut dyn Iterator<Item = &HeaderValue>, uri: &Uri) {
        self.0.set_cookies(headers, uri);
    }

    fn cookies(&self, uri: &Uri, version: Version) -> Cookies {
        let creation_order: Vec<_> = self.0.get_all().collect();
        let mut selected: Vec<_> = self.0.matches(uri).collect();
        let index = |cookie: &wreq::cookie::Cookie<'_>| {
            creation_order
                .iter()
                .position(|entry| {
                    entry.host() == cookie.host()
                        && entry.name() == cookie.name()
                        && entry.path() == cookie.path()
                        && entry.domain() == cookie.domain()
                })
                .unwrap_or(0)
        };
        // curl_cffi 将 Jar 转给 libcurl 时，同路径 Cookie 以相反的创建顺序发送。
        selected.sort_by(|a, b| {
            b.path()
                .unwrap_or("/")
                .len()
                .cmp(&a.path().unwrap_or("/").len())
                .then_with(|| index(b).cmp(&index(a)))
        });
        let pairs: Vec<_> = selected
            .into_iter()
            .filter_map(|cookie| {
                let mut value =
                    HeaderValue::from_str(&format!("{}={}", cookie.name(), cookie.value())).ok()?;
                value.set_sensitive(true);
                Some(value)
            })
            .collect();
        if pairs.is_empty() {
            return Cookies::Empty;
        }
        if version == Version::HTTP_2 {
            return Cookies::Uncompressed(pairs);
        }
        let text = pairs
            .iter()
            .filter_map(|value| value.to_str().ok())
            .collect::<Vec<_>>()
            .join("; ");
        HeaderValue::from_str(&text)
            .map(Cookies::Compressed)
            .unwrap_or(Cookies::Empty)
    }
}

pub(super) struct Client {
    http: wreq::Client,
    cookies: Arc<Jar>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Client {
    pub fn runtime() -> R<tokio::runtime::Runtime> {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "无法初始化浏览器指纹请求".into())
    }

    pub fn new(proxy: &str, device: &str, fingerprint: Fingerprint, cookie: &str) -> R<Self> {
        let runtime = Self::runtime()?;
        let mut client = {
            let _entered = runtime.enter();
            Self::on_runtime(proxy, device, fingerprint, cookie)?
        };
        client.runtime = Some(runtime);
        Ok(client)
    }

    pub fn on_runtime(
        proxy: &str,
        device: &str,
        fingerprint: Fingerprint,
        cookie: &str,
    ) -> R<Self> {
        let _stage = metrics::start(metrics::Stage::ClientPrepare);
        let cookies = Arc::new(Jar::default());
        for (origin, domain) in [
            ("https://auth.openai.com/", ".openai.com"),
            (CHAT, ".chatgpt.com"),
        ] {
            cookies.add(
                format!("oai-did={device}; Domain={domain}; Path=/; Secure"),
                origin,
            );
        }
        for part in cookie.split(';') {
            let Some((name, value)) = part.trim().split_once('=') else {
                continue;
            };
            if name == "oai-did"
                || name.is_empty()
                || value.is_empty()
                || HeaderName::from_bytes(name.as_bytes()).is_err()
                || HeaderValue::from_str(value).is_err()
            {
                continue;
            }
            // __Host- Cookie 按 host-only 恢复，分段 session-token 保持各自的名字。
            let domain = if name.starts_with("__Host-") {
                ""
            } else {
                "; Domain=.chatgpt.com"
            };
            cookies.add(format!("{name}={value}; Path=/; Secure{domain}"), CHAT);
        }
        let http = {
            let mut builder = wreq::Client::builder()
                .emulation(emulation(&fingerprint)?)
                .cookie_provider(CurlCookies(Arc::clone(&cookies)))
                .redirect(Policy::none())
                .retry(retry::Policy::never())
                .https_only(true)
                .timeout(Duration::from_secs(90));
            let proxy = proxy.trim();
            if !proxy.is_empty() {
                let normalized = if proxy
                    .get(..10)
                    .is_some_and(|p| p.eq_ignore_ascii_case("socks5h://"))
                {
                    format!("socks5://{}", &proxy[10..])
                } else {
                    proxy.to_owned()
                };
                builder = builder
                    .no_proxy()
                    .proxy(wreq::Proxy::all(&normalized).map_err(|_| "本次代理地址无效")?);
            }
            builder.build().map_err(network_error)?
        };
        Ok(Self {
            http,
            cookies,
            runtime: None,
        })
    }

    pub fn cookie(&self) -> String {
        self.cookies
            .matches(CHAT)
            .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn get<'a>(&'a self, url: &str) -> RequestBuilder<'a> {
        RequestBuilder::new(self, "GET", url)
    }
    pub fn post<'a>(&'a self, url: &str) -> RequestBuilder<'a> {
        RequestBuilder::new(self, "POST", url)
    }

    fn outgoing(&self, request: RequestBuilder<'_>) -> R<wreq::RequestBuilder> {
        let method = Method::from_bytes(request.method.as_bytes()).map_err(|_| "请求方法无效")?;
        let mut outgoing = self.http.request(method, request.url.as_str());
        let mut order = OrigHeaderMap::with_capacity(request.headers.len() + 3);
        // curl_cffi 在自定义请求头前放置自动生成的 Accept-Encoding。
        order.insert("accept-encoding");
        order.insert("cookie");
        outgoing = outgoing.header("accept-encoding", "gzip, deflate, br");
        for (name, value) in request.headers {
            let header = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "请求头名称无效")?;
            let value = HeaderValue::from_str(&value).map_err(|_| "请求头内容无效")?;
            order.insert(header.clone());
            outgoing = outgoing.header(header, value);
        }
        outgoing = outgoing.orig_headers(order);
        if request.method == "POST" || !request.body.is_empty() {
            outgoing = outgoing.body(request.body);
        }
        Ok(outgoing)
    }

    async fn execute(&self, request: RequestBuilder<'_>) -> Result<Response, SendError> {
        let url = Url::parse(&request.url).map_err(|_| SendError::Other("请求地址无效".into()))?;
        if !allowed(&url) || request.body.len() > MAX_BODY {
            return Err(SendError::Other("浏览器指纹请求超出允许范围".into()));
        }
        let outgoing = self.outgoing(request).map_err(SendError::Other)?;
        let response = {
            let _stage = metrics::start(metrics::Stage::Request);
            outgoing.send().await?
        };
        let status = response.status();
        let headers = response.headers().clone();
        let _stage = metrics::start(metrics::Stage::ResponseRead);
        let mut body = Vec::with_capacity(
            response
                .content_length()
                .unwrap_or(4096)
                .min(MAX_BODY as u64) as usize,
        );
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if chunk.len() > MAX_BODY.saturating_sub(body.len()) {
                return Err(SendError::Other("浏览器指纹响应内容过大".into()));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Response {
            status,
            headers,
            body: Cursor::new(body),
        })
    }
}

pub(super) struct RequestBuilder<'a> {
    client: &'a Client,
    method: &'static str,
    url: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl<'a> RequestBuilder<'a> {
    fn new(client: &'a Client, method: &'static str, url: &str) -> Self {
        Self {
            client,
            method,
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }
    pub fn header(mut self, name: &str, value: impl ToString) -> Self {
        self.headers
            .retain(|(key, _)| !key.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.to_string()));
        self
    }
    pub fn headers(mut self, values: Vec<(String, String)>) -> Self {
        self.headers.extend(values);
        self
    }
    pub fn bearer_auth(self, token: &str) -> Self {
        self.header("authorization", format!("Bearer {token}"))
    }
    pub fn body(mut self, value: impl Into<Vec<u8>>) -> Self {
        self.body = value.into();
        self
    }
    pub fn form(mut self, values: &[(&str, &str)]) -> Self {
        let mut url = Url::parse(CHAT).expect("static URL");
        url.query_pairs_mut().extend_pairs(values.iter().copied());
        self.body = url.query().unwrap_or_default().as_bytes().to_vec();
        self.header("content-type", "application/x-www-form-urlencoded")
    }
    pub fn json(mut self, value: &impl Serialize) -> Self {
        self.body = serde_json::to_vec(value).unwrap_or_default();
        self.header("content-type", "application/json")
    }
    pub fn send(self) -> R<Response> {
        self.send_classified().map_err(|err| match err {
            SendError::Timeout(message) | SendError::Other(message) => message,
        })
    }
    pub fn send_classified(self) -> Result<Response, SendError> {
        let client = self.client;
        let runtime = client
            .runtime
            .as_ref()
            .ok_or_else(|| SendError::Other("同步请求缺少执行环境".into()))?;
        runtime.block_on(client.execute(self))
    }
    pub async fn send_async(self) -> R<Response> {
        self.client.execute(self).await.map_err(|err| match err {
            SendError::Timeout(message) | SendError::Other(message) => message,
        })
    }
}

pub(super) struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: Cursor<Vec<u8>>,
}
impl Response {
    pub fn status(&self) -> StatusCode {
        self.status
    }
    pub fn headers(&self) -> &HeaderMap {
        &self.headers
    }
    pub fn buffered_body(&self) -> &[u8] {
        self.body.get_ref()
    }
}
impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.body.read(buf)
    }
}

#[cfg(test)]
#[path = "chrome/tests.rs"]
mod tests;
