//! An outgoing message POSTed to `/send` → an XMTP send.
//!
//! Body shapes:
//! - text:        `{conversationId, content: "...", tool_calls?}` (no contentType)
//! - attachment:  `{conversationId, contentType: "attachment", filename, mimeType, content}`
//!   where content is base64, a `data:` URL, or an array of byte values
//! - read receipt `{conversationId, contentType: "readReceipt", content: ""}`
//! - menu:        `{conversationId, contentType: "actions",
//!                  actions: {id, description, actions: [{id, label, style?}]}}`
//! - interface:   `{conversationId, contentType: "a2ui",
//!                  a2ui: {messages: [<A2UI message>, ...]}, fallback?}`
//! - reaction:    `{conversationId, contentType: "reaction", reference, content: "👍",
//!                  action?: "added" | "removed"}`
//! - reply:       `{conversationId, contentType: "reply", reference, content: "..."}`
//! - receipt:     `{conversationId, contentType: "transactionReference",
//!                  transactionReference: {networkId, reference, namespace?, metadata?}}`
//! - request:     `{conversationId, contentType: "walletSendCalls",
//!                  walletSendCalls: {version?, chainId, from?, calls: [{to?, data?, value?,
//!                  gas?, metadata?}], capabilities?}}`
//!
//! `reference` is the id of the earlier message (the `id` of an incoming envelope).
//!
//! `description` on an attachment is sent as the file's caption.

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use serde_json::Value;

use crate::api::messaging::send_to_topic;
use crate::codec::{self, FileItem};

fn bytes_of(v: &Value) -> Result<Vec<u8>> {
    match v {
        Value::String(s) => {
            let b64 = match s.strip_prefix("data:") {
                Some(rest) => rest
                    .split_once(',')
                    .map(|(_, data)| data)
                    .ok_or_else(|| anyhow!("malformed data: URL"))?,
                None => s.as_str(),
            };
            base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .context("attachment content is not base64")
        }
        Value::Array(items) => items
            .iter()
            .map(|n| {
                n.as_u64()
                    .filter(|n| *n <= 255)
                    .map(|n| n as u8)
                    .ok_or_else(|| anyhow!("byte array holds a non-byte"))
            })
            .collect(),
        _ => Err(anyhow!("unsupported attachment content")),
    }
}

/// Encode one outgoing message. Returns (conversation topic, bytes, push?).
pub fn encode(msg: &Value) -> Result<(String, Vec<u8>, bool)> {
    let topic = msg
        .get("conversationId")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("outgoing_message without conversationId"))?
        .to_string();
    let kind = msg.get("contentType").and_then(Value::as_str).unwrap_or("text");
    match kind {
        // A receipt must not ring the other side's phone.
        "readReceipt" => Ok((topic, codec::encode_read_receipt(), false)),
        // A menu of buttons: `actions` is `{id, description, actions:[...]}`.
        "actions" => {
            let menu = msg
                .get("actions")
                .ok_or_else(|| anyhow!("actions message without `actions`"))?;
            Ok((topic, codec::encode_actions(menu)?, true))
        }
        // An interface the app draws: `a2ui` is `{messages: [...]}`.
        "a2ui" => {
            let payload = msg
                .get("a2ui")
                .ok_or_else(|| anyhow!("a2ui message without `a2ui`"))?;
            let fallback = msg.get("fallback").and_then(Value::as_str);
            Ok((topic, codec::encode_a2ui(payload, fallback)?, true))
        }
        // A reaction to an earlier message: `{reference, content: emoji, action?}`.
        "reaction" => {
            let s = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or("");
            let action = if s("action").is_empty() { "added" } else { s("action") };
            Ok((topic, codec::encode_reaction(s("reference"), s("content"), action)?, true))
        }
        // A text reply to an earlier message: `{reference, content}`.
        "reply" => {
            let s = |k: &str| msg.get(k).and_then(Value::as_str).unwrap_or("");
            Ok((topic, codec::encode_reply_text(s("reference"), s("content"))?, true))
        }
        // A transaction receipt: `transactionReference` is `{networkId, reference, ...}`.
        "transactionReference" => {
            let receipt = msg
                .get("transactionReference")
                .ok_or_else(|| anyhow!("transactionReference message without `transactionReference`"))?;
            Ok((topic, codec::encode_transaction_reference(receipt)?, true))
        }
        // A request to sign and send calls: `walletSendCalls` is `{chainId, from, calls, ...}`.
        "walletSendCalls" => {
            let request = msg
                .get("walletSendCalls")
                .ok_or_else(|| anyhow!("walletSendCalls message without `walletSendCalls`"))?;
            Ok((topic, codec::encode_wallet_send_calls(request)?, true))
        }
        "attachment" => {
            let file = FileItem {
                filename: msg
                    .get("filename")
                    .and_then(Value::as_str)
                    .unwrap_or("file")
                    .to_string(),
                mime_type: msg
                    .get("mimeType")
                    .and_then(Value::as_str)
                    .unwrap_or("application/octet-stream")
                    .to_string(),
                data: bytes_of(msg.get("content").unwrap_or(&Value::Null))?,
            };
            let desc = msg.get("description").and_then(Value::as_str);
            Ok((topic, codec::encode_attachment(&file, desc), true))
        }
        _ => {
            let text = msg
                .get("content")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .ok_or_else(|| anyhow!("text message without content"))?;
            Ok((topic, codec::encode_text(text), true))
        }
    }
}

/// Encode and send. Returns the new message id (hex).
pub async fn send(msg: &Value) -> Result<String> {
    let (topic, bytes, push) = encode(msg)?;
    send_to_topic(topic, bytes, push).await
}
