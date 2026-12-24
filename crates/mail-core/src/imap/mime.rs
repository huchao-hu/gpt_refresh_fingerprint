use std::{borrow::Cow, collections::HashSet};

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

pub(super) fn metadata(header: &[u8], date: Option<i64>, size: u32) -> Fetched {
    let message = MessageParser::default().parse_headers(header);
    let mut mail = Fetched {
        recipients: Vec::new(),
        subject: String::new(),
        sender: String::new(),
        received_at: date.unwrap_or_default(),
        internal_date: date,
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
    let mut recipients = HashSet::new();
    for field in RECIPIENT_FIELDS.split_ascii_whitespace() {
        if field == "RECEIVED" {
            for value in message.header_values(field) {
                if let Some(address) = value.as_received().and_then(|v| v.for_()) {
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
    if let Some(from) = message.from() {
        mail.sender = from
            .iter()
            .filter_map(|addr| match (addr.name(), addr.address()) {
                (Some(name), Some(email)) => Some(format!("{name} <{email}>")),
                (Some(text), None) | (None, Some(text)) => Some(text.to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(", ");
    }
    if date.is_none() {
        if let Some(sent) = message.date().filter(|d| d.is_valid()) {
            mail.received_at = sent.to_timestamp() * 1000;
        }
    }
    mail
}

pub(super) fn parse(raw: &[u8]) -> Result<Message<'_>, String> {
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
    if body.trim().is_empty() {
        // Some senders include an empty text/plain alternative.
        body.clear();
        for part in message.html_bodies().filter(|part| part.is_text_html()) {
            if let Some(html) = part.text_contents() {
                body.push_str(&html_to_text(html));
            }
        }
    }
    body.retain(|ch| !ch.is_control() || matches!(ch, '\r' | '\n' | '\t'));
    let mut attachments = Vec::with_capacity(message.attachment_count());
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
    }
    let mut details = Value::Object(Default::default());
    details["body"] = Value::String(body);
    details["attachments"] = Value::Array(attachments);
    Ok(details)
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
            if part.is_message() { "eml" } else { "bin" }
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
