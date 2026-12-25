use std::{borrow::Cow, collections::HashSet};

use base64::{engine::general_purpose::STANDARD, Engine};
use mail_parser::{
    decoders::{
        base64::base64_decode, html::html_to_text, quoted_printable::quoted_printable_decode,
    },
    Encoding, HeaderForm, Message, MessageParser, MessagePart, MimeHeaders, PartType,
};
use serde_json::{json, Value};

use super::{Fetched, MAX_BYTES};

// Keep the server-side header selection and local allowlist identical. Only the
// structured "for" address in Received counts, never its relay or sender.
pub(super) const RECIPIENT_FIELDS: &str = "TO CC BCC DELIVERED-TO X-ORIGINAL-TO ENVELOPE-TO \
    ORIGINAL-RECIPIENT X-FORWARDED-TO X-ENVELOPE-TO RESENT-TO RESENT-CC RESENT-BCC RECEIVED";

pub(crate) fn metadata(header: &[u8], date: Option<i64>, size: u32) -> Fetched {
    let message = MessageParser::default().parse_headers(header);
    let mut mail = Fetched {
        recipients: Vec::new(),
        duck_relay: false,
        subject: String::new(),
        sender: String::new(),
        received_at: date.unwrap_or_default(),
        internal_date: date,
        qq_received: None,
        sent_date: None,
        size: u64::from(size),
        has_attachment: false,
        content_state: if size as usize > MAX_BYTES {
            "TOO_LARGE"
        } else {
            "UNREADABLE"
        }
        .into(),
    };
    let Some(message) = message else { return mail };
    // 只认最上方 QQ 接收节点。忽略发件人的 Date 和更早中继写入的时间。
    mail.qq_received = message.header_values("Received").next()
        .and_then(|v| v.as_received())
        .filter(|r| matches!(r.by(), Some(mail_parser::Host::Name(host)) if host.to_ascii_lowercase().ends_with(".qq.com")))
        .and_then(|r| r.date()).filter(|d| d.is_valid()).map(|d| d.to_timestamp() * 1000);
    let mut recipients = HashSet::new();
    for field in RECIPIENT_FIELDS.split_ascii_whitespace() {
        if field == "RECEIVED" {
            for value in message.header_values(field) {
                let Some(received) = value.as_received() else {
                    continue;
                };
                if !mail.duck_relay {
                    mail.duck_relay =
                        [received.from(), received.by()]
                            .into_iter()
                            .flatten()
                            .any(|host| {
                                let mail_parser::Host::Name(name) = host else {
                                    return false;
                                };
                                let host = name.trim_end_matches('.').to_ascii_lowercase();
                                matches!(host.as_str(), "duck.com" | "duckduckgo.com")
                                    || host.ends_with(".duck.com")
                                    || host.ends_with(".duckduckgo.com")
                            });
                }
                if let Some(address) = received.for_() {
                    recipients.insert(address.trim().to_lowercase());
                }
            }
            continue;
        }
        for value in message.header_as(field, HeaderForm::Addresses) {
            if let Some(list) = value.as_address() {
                for address in list.iter().filter_map(|addr| addr.address()) {
                    if address.contains('@') {
                        recipients.insert(address.trim().to_lowercase());
                    }
                }
            }
        }
    }
    mail.recipients = recipients.into_iter().collect();
    mail.recipients.sort_unstable();
    mail.subject = message.subject().unwrap_or_default().to_owned();
    mail.sender = addresses(message.from());
    mail.sent_date = message.date().filter(|d| d.is_valid()).copied();
    if date.is_none() {
        if let Some(sent) = mail.sent_date {
            mail.received_at = sent.to_timestamp() * 1000;
        }
    }
    mail
}

fn addresses(list: Option<&mail_parser::Address<'_>>) -> String {
    list.into_iter()
        .flat_map(|list| list.iter())
        .filter_map(|addr| match (addr.name(), addr.address()) {
            (Some(name), Some(email)) => Some(format!("{name} <{email}>")),
            (Some(text), None) | (None, Some(text)) => Some(text.to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn parse(raw: &[u8]) -> Result<Message<'_>, String> {
    if raw.len() > MAX_BYTES {
        return Err("邮件超过 25 MiB，无法读取正文和附件。".into());
    }
    MessageParser::default()
        .parse(raw)
        .filter(|message| {
            !message.headers().is_empty()
                && message.parts.iter().all(|part| {
                    !part.is_encoding_problem
                        && (part.is_multipart()
                            || !part
                                .content_type()
                                .is_some_and(|ct| ct.ctype() == "multipart"))
                })
        })
        .ok_or_else(|| "邮件内容不完整或编码异常，无法解析。".into())
}

pub fn detail(raw: &[u8]) -> Result<Value, String> {
    let message = parse(raw)?;
    // mail-parser prefers text/plain alternatives and converts HTML-only
    // messages to text, without loading links, scripts or remote resources.
    let mut body = String::new();
    for index in 0..message.text_body_count() {
        if let Some(text) = message.body_text(index) {
            if !body.is_empty() && !body.ends_with('\n') {
                body.push('\n');
            }
            body.push_str(&text);
        }
    }
    let mut html = String::new();
    for part in message.html_bodies().filter(|part| part.is_text_html()) {
        if let Some(text) = part.text_contents() {
            html.push_str(text);
        }
    }
    if body.trim().is_empty() && !html.is_empty() {
        body = html_to_text(&html);
    }
    body.retain(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'));
    let mut attachments = Vec::with_capacity(message.attachment_count());
    let mut images = Vec::new();
    for (index, part) in message.attachments().enumerate() {
        let size = if part.is_binary() {
            part.contents().len()
        } else {
            transfer_bytes(raw, part)?.len()
        };
        attachments.push(json!({
            "id": index.to_string(),
            "name": filename(part, index),
            "size": size,
        }));
        // 原件与附件仍按原字节保存。仅为可预览的位图生成本地资源，不执行 SVG 等主动内容。
        if let Some(mime) = image_type(part) {
            let mut src = format!("data:image/{mime};base64,");
            STANDARD.encode_string(part.contents(), &mut src);
            let mut image = json!({"id": index.to_string(), "cid": part.content_id(),
                "location": part.content_location()});
            image["src"] = Value::String(src);
            images.push(image);
        }
    }
    let mut details = Value::Object(Default::default());
    details["body"] = Value::String(body);
    details["html"] = Value::String(html);
    details["headers"] = json!({
        "from": addresses(message.from()),
        "to": addresses(message.to()), "cc": addresses(message.cc()),
        "replyTo": addresses(message.reply_to()),
        "date": message.date().filter(|d| d.is_valid()).map(|d| d.to_rfc822())
    });
    details["images"] = Value::Array(images);
    details["attachments"] = Value::Array(attachments);
    Ok(details)
}

fn image_type(part: &MessagePart<'_>) -> Option<&'static str> {
    // 部分客户端把带 CID 的图片声明为通用二进制，优先按已知文件头恢复类型。
    let bytes = part.contents();
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some("png");
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return Some("jpeg");
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Some("gif");
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return Some("webp");
    }
    let kind = part.content_type()?;
    if !kind.ctype().eq_ignore_ascii_case("image") {
        return None;
    }
    let subtype = kind.subtype()?;
    if subtype.eq_ignore_ascii_case("jpg") || subtype.eq_ignore_ascii_case("pjpeg") {
        return Some("jpeg");
    }
    [
        "png", "jpeg", "gif", "webp", "bmp", "avif", "apng", "x-icon",
    ]
    .into_iter()
    .find(|s| subtype.eq_ignore_ascii_case(s))
}

pub fn attachment<'a>(raw: &'a [u8], id: &str) -> Result<(String, Cow<'a, [u8]>), String> {
    const MISSING: &str = "找不到指定附件。";
    let index = id.parse::<u32>().map_err(|_| MISSING)?;
    if id != index.to_string() {
        return Err(MISSING.into());
    }
    let mut message = parse(raw)?;
    let part_id = *message.attachments.get(index as usize).ok_or(MISSING)? as usize;
    let part = message
        .parts
        .get_mut(part_id)
        .map(std::mem::take)
        .ok_or(MISSING)?;
    drop(message);
    let name = filename(&part, index as usize);
    // Move a decoded buffer, or borrow unencoded bytes directly from the EML.
    let data = match part.body {
        PartType::Binary(data) | PartType::InlineBinary(data) => data,
        _ => transfer_bytes(raw, &part)?,
    };
    Ok((name, data))
}

fn filename(part: &MessagePart<'_>, index: usize) -> String {
    let name = part
        .attachment_name()
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    if name.is_empty() || name == "." || name == ".." {
        format!(
            "附件-{}.{}",
            index + 1,
            if part.is_message() {
                "eml"
            } else {
                image_type(part).unwrap_or("bin")
            }
        )
    } else {
        name.replace(char::is_control, "_")
    }
}

fn transfer_bytes<'a>(raw: &'a [u8], part: &MessagePart<'_>) -> Result<Cow<'a, [u8]>, String> {
    // A text attachment's parsed contents are UTF-8. To preserve the original
    // file bytes (GBK, UTF-16, etc.) undo only the MIME transfer encoding.
    let bytes = raw
        .get(part.offset_body as usize..part.offset_end as usize)
        .ok_or("附件内容不完整。")?;
    match part.encoding {
        Encoding::None => return Ok(Cow::Borrowed(bytes)),
        Encoding::Base64 => base64_decode(bytes),
        Encoding::QuotedPrintable => quoted_printable_decode(bytes),
    }
    .map(Cow::Owned)
    .ok_or_else(|| "无法解码附件。".into())
}
