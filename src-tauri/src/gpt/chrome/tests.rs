use super::*;
use serde_json::{json, Value};

#[test]
fn restores_chunked_cookie_with_device_and_origin_scope() {
    let client = Client::new("", "stable-device", Fingerprint::default(),
        "__Host-csrf=csrf; __Secure-next-auth.session-token.0=first; __Secure-next-auth.session-token.1=second; oai-did=wrong").unwrap();
    let snapshot = client.cookie();
    assert!(snapshot.contains("session-token.0=first"));
    assert!(snapshot.contains("session-token.1=second"));
    assert!(snapshot.contains("oai-did=stable-device"));
    assert!(!snapshot.contains("wrong"));
    let auth: Vec<_> = client.cookies.matches("https://auth.openai.com/").collect();
    assert_eq!(auth.len(), 1);
    assert_eq!(auth[0].name(), "oai-did");
    assert!(!client
        .cookies
        .matches("https://other.chatgpt.com/")
        .any(|c| c.name() == "__Host-csrf"));
}

#[test]
fn unknown_fingerprint_and_external_url_are_rejected() {
    let fingerprint = Fingerprint {
        impersonate: "unknown".into(),
        ..Default::default()
    };
    assert!(emulation(&fingerprint).is_err());
    for url in [
        "http://chatgpt.com/",
        "https://chatgpt.com.evil.test/",
        "https://chatgpt.com:444/",
        "https://user:password@chatgpt.com/",
    ] {
        assert!(!allowed(&Url::parse(url).unwrap()));
    }
}

fn wire_summary(data: &Value) -> Value {
    let headers = data["http2"]["sent_frames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|frame| frame["frame_type"] == "HEADERS")
        .unwrap();
    json!({
        "ja4":data["tls"]["ja4"],
        "peetprint":data["tls"]["peetprint"],
        "record_version":data["tls"]["tls_version_record"],
        "akamai":data["http2"]["akamai_fingerprint"],
        "priority":headers["priority"],
    })
}

fn public_probe(client: &Client, outgoing: wreq::RequestBuilder) -> Value {
    let mut last_error = None;
    for _ in 0..3 {
        let request = outgoing
            .try_clone()
            .unwrap()
            .timeout(Duration::from_secs(25));
        let result = client
            .runtime
            .block_on(async { request.send().await?.error_for_status()?.text().await });
        match result {
            Ok(body) => return serde_json::from_str(&body).unwrap(),
            Err(error) => last_error = Some(error),
        }
    }
    panic!("public fingerprint endpoint unavailable: {last_error:?}");
}

/// 此测试只发送无凭据的指纹探测。固定结果取自 qq-code 的 curl_cffi 0.16.3。
#[test]
#[ignore = "requires network access to tls.peet.ws"]
fn live_transport_profiles_match_qq_code() {
    let expected: Value = serde_json::from_str(include_str!("qq-code-wire.json")).unwrap();
    for (profile, reference) in expected.as_object().unwrap() {
        let fingerprint = Fingerprint {
            impersonate: profile.clone(),
            ..Default::default()
        };
        let client = Client::new("", "probe-device", fingerprint, "").unwrap();
        let url = format!("https://tls.peet.ws/api/all?check={}", uuid::Uuid::new_v4());
        let data = public_probe(
            &client,
            client
                .http
                .get(url)
                .header("accept-encoding", "gzip, deflate, br"),
        );
        assert_eq!(&wire_summary(&data), reference, "{profile}");
        println!("{profile} TLS/HTTP2 matched");
    }
}

#[test]
#[ignore = "requires network access to tls.peet.ws"]
fn live_headers_match_qq_code() {
    let client = Client::new("", "probe-device", Fingerprint::default(), "").unwrap();
    for (name, value) in [("probe-a", "one"), ("probe-b", "two")] {
        client
            .cookies
            .add(format!("{name}={value}; Path=/"), "https://tls.peet.ws/");
    }
    let url = format!(
        "https://tls.peet.ws/api/all?headers={}",
        uuid::Uuid::new_v4()
    );
    let outgoing = client
        .outgoing(
            client
                .get(&url)
                .header("accept", "*/*")
                .header("accept-language", "en-US,en;q=0.9")
                .header("user-agent", "Probe/1")
                .header("sec-fetch-mode", "cors"),
        )
        .unwrap();
    let data = public_probe(&client, outgoing);
    let headers = data["http2"]["sent_frames"]
        .as_array()
        .unwrap()
        .iter()
        .find(|frame| frame["frame_type"] == "HEADERS")
        .unwrap()["headers"]
        .as_array()
        .unwrap();
    let regular: Vec<_> = headers
        .iter()
        .filter_map(Value::as_str)
        .filter(|line| !line.starts_with(':'))
        .collect();
    assert_eq!(
        regular,
        [
            "accept-encoding: gzip, deflate, br",
            "cookie: probe-b=two",
            "cookie: probe-a=one",
            "accept: */*",
            "accept-language: en-US,en;q=0.9",
            "user-agent: Probe/1",
            "sec-fetch-mode: cors"
        ]
    );
    println!("request headers and cookies matched");
}
