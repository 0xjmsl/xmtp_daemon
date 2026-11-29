//! Our codecs: raw `EncodedContent` bytes → what the bot needs.
//!
//! The point of this daemon: we decode the raw
//! bytes ourselves, so our non-standard `description` caption parameter
//! survives on every attachment kind. Uploaded files (remote / multi-remote)
//! are downloaded and decrypted here; the bot only ever sees plaintext files,
//! never the keys.

use std::collections::HashMap;

use anyhow::{anyhow, Context, Result};
use prost::Message as _;
use xmtp_proto::xmtp::message_contents::EncodedContent;
use xmtp_proto::xmtp::mls::message_contents::content_types::MultiRemoteAttachment;

use crate::api::messaging::load_remote_attachment;

/// A file ready for the bot: plaintext bytes plus what it is.
#[derive(Debug, Clone)]
pub struct FileItem {
    pub filename: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// A decoded message, by what the bot does with it.
#[derive(Debug, Clone)]
pub enum Content {
    Text(String),
    /// Inline photo, uploaded file, or gallery: always a list, with the
    /// caption (our `description` parameter) once for the whole message.
    Files {
        items: Vec<FileItem>,
        description: Option<String>,
    },
    ReadReceipt,
    /// A button press on a menu we sent (`coinbase.com/intent`): `id` is the
    /// menu's id, `action_id` the button's.
    Intent {
        id: String,
        action_id: String,
        metadata: Option<serde_json::Value>,
    },
    /// An A2UI payload (`publicos.dev/a2ui`): `{messages: [...]}`, the A2UI
    /// messages as they are, plus any transport metadata keys beside them.
    /// From a person's app these are `action` messages (a button press on a
    /// surface the bot sent) and renderer `error`s.
    A2ui(serde_json::Value),
    /// A reaction (`xmtp.org/reaction` 1.0, JSON): `reference` is the id of the
    /// message reacted to, `action` "added" or "removed", `emoji` the content.
    Reaction {
        reference: String,
        action: String,
        emoji: String,
        schema: String,
    },
    /// A reply (`xmtp.org/reply` 1.0): `reference` is the id of the message
    /// replied to; `inner` is the reply itself, decoded like any message.
    Reply {
        reference: String,
        inner: Box<Content>,
    },
    /// A transaction receipt (`xmtp.org/transactionReference` 1.0, JSON):
    /// `{namespace?, networkId, reference, metadata?}`; `reference` is the
    /// transaction hash. The metadata is what the sender says about it.
    TransactionReference(serde_json::Value),
    /// A request to sign and send calls (`xmtp.org/walletSendCalls` 1.0,
    /// JSON, the EIP-5792 shape): `{version, chainId, from, calls: [{to?,
    /// data?, value?, gas?, metadata?}], capabilities?}`.
    WalletSendCalls(serde_json::Value),
    /// Anything we don't handle yet: type + fallback.
    Unsupported {
        type_id: String,
        fallback: Option<String>,
    },
}

/// Largest single download we accept (bytes). `XMTP_MAX_DOWNLOAD`, default 100 MB.
fn max_download() -> u64 {
    std::env::var("XMTP_MAX_DOWNLOAD")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100 * 1024 * 1024)
}

fn caption(params: &HashMap<String, String>) -> Option<String> {
    params
        .get("description")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn hex_param(params: &HashMap<String, String>, key: &str) -> Result<Vec<u8>> {
    let v = params
        .get(key)
        .ok_or_else(|| anyhow!("remote attachment missing `{key}`"))?;
    hex::decode(v).with_context(|| format!("`{key}` is not hex"))
}

// ---------------------------------------------------------------------------
// Encoding (what the bot sends)
// ---------------------------------------------------------------------------

fn encoded(
    type_id: &str,
    content: Vec<u8>,
    parameters: HashMap<String, String>,
    fallback: Option<String>,
) -> Vec<u8> {
    encoded_as("xmtp.org", type_id, content, parameters, fallback)
}

fn encoded_as(
    authority: &str,
    type_id: &str,
    content: Vec<u8>,
    parameters: HashMap<String, String>,
    fallback: Option<String>,
) -> Vec<u8> {
    use xmtp_proto::xmtp::message_contents::ContentTypeId;
    EncodedContent {
        r#type: Some(ContentTypeId {
            authority_id: authority.into(),
            type_id: type_id.into(),
            version_major: 1,
            version_minor: 0,
        }),
        parameters,
        fallback,
        compression: None,
        content,
    }
    .encode_to_vec()
}

pub fn encode_text(text: &str) -> Vec<u8> {
    let mut p = HashMap::new();
    p.insert("encoding".into(), "UTF-8".into());
    encoded("text", text.as_bytes().to_vec(), p, None)
}

/// Inline attachment, with our `description` caption when given. It sets a
/// `fallback`, so other XMTP apps
/// show a line instead of a blank bubble.
pub fn encode_attachment(file: &FileItem, description: Option<&str>) -> Vec<u8> {
    let mut p = HashMap::new();
    p.insert("filename".into(), file.filename.clone());
    p.insert("mimeType".into(), file.mime_type.clone());
    let caption = description.map(str::trim).filter(|d| !d.is_empty());
    if let Some(d) = caption {
        p.insert("description".into(), d.to_string());
    }
    let fallback = match caption {
        Some(d) => format!("[Attachment: {}] {d}", file.filename),
        None => format!("[Attachment: {}]", file.filename),
    };
    encoded("attachment", file.data.clone(), p, Some(fallback))
}

/// A reaction to message `reference` (`xmtp.org/reaction` 1.0, JSON
/// `{reference, action, content, schema}`), the shape the PublicOS apps read.
/// `action` is "added" or "removed".
pub fn encode_reaction(reference: &str, emoji: &str, action: &str) -> Result<Vec<u8>> {
    if reference.trim().is_empty() {
        return Err(anyhow!("reaction without reference"));
    }
    if emoji.trim().is_empty() {
        return Err(anyhow!("reaction without emoji"));
    }
    if action != "added" && action != "removed" {
        return Err(anyhow!("reaction action must be added or removed"));
    }
    let body = serde_json::json!({
        "reference": reference.trim(),
        "action": action,
        "content": emoji.trim(),
        "schema": "unicode",
    });
    let verb = if action == "added" { "Reacted" } else { "Removed" };
    Ok(encoded(
        "reaction",
        serde_json::to_vec(&body)?,
        HashMap::new(),
        Some(format!("{verb} {} to an earlier message", emoji.trim())),
    ))
}

/// A text reply to message `reference` (`xmtp.org/reply` 1.0): the content is
/// the reply's own EncodedContent (a text message), as protobuf bytes.
pub fn encode_reply_text(reference: &str, text: &str) -> Result<Vec<u8>> {
    if reference.trim().is_empty() {
        return Err(anyhow!("reply without reference"));
    }
    if text.is_empty() {
        return Err(anyhow!("reply without content"));
    }
    let mut p = HashMap::new();
    p.insert("reference".into(), reference.trim().to_string());
    p.insert("contentType".into(), "xmtp.org/text".into());
    Ok(encoded("reply", encode_text(text), p, Some(format!("Replied: {text}"))))
}

pub fn encode_read_receipt() -> Vec<u8> {
    encoded("readReceipt", Vec::new(), HashMap::new(), None)
}

/// A transaction receipt in its one shape: `{namespace?, networkId,
/// reference, metadata?}`, `networkId` a string. Some senders wrap the object
/// under a `transactionReference` key or write `networkId` as a number; both
/// are accepted and straightened here. The metadata is kept as it came.
pub fn transaction_reference(v: &serde_json::Value) -> Result<serde_json::Value> {
    use serde_json::Value;
    let v = match v.get("transactionReference") {
        Some(inner) if inner.is_object() => inner,
        _ => v,
    };
    let reference = v
        .get("reference")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .ok_or_else(|| anyhow!("transaction receipt without reference"))?;
    let network = match v.get("networkId") {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    };
    let mut out = serde_json::Map::new();
    if let Some(ns) = v.get("namespace").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        out.insert("namespace".into(), ns.into());
    }
    out.insert("networkId".into(), network.into());
    out.insert("reference".into(), reference.into());
    if let Some(meta) = v.get("metadata").filter(|m| m.is_object()) {
        out.insert("metadata".into(), meta.clone());
    }
    Ok(Value::Object(out))
}

/// A request to send calls in its one shape: `{version, chainId, from,
/// calls: [...], capabilities?}`. At least one call, each an object. What a
/// call does is not checked here: the wallet that is asked decides.
pub fn wallet_send_calls(v: &serde_json::Value) -> Result<serde_json::Value> {
    use serde_json::Value;
    let v = match v.get("walletSendCalls") {
        Some(inner) if inner.is_object() => inner,
        _ => v,
    };
    let calls = v
        .get("calls")
        .and_then(Value::as_array)
        .filter(|c| !c.is_empty())
        .ok_or_else(|| anyhow!("transaction request without calls"))?;
    if calls.iter().any(|c| !c.is_object()) {
        return Err(anyhow!("a call of the transaction request is not an object"));
    }
    let chain = match v.get("chainId") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return Err(anyhow!("transaction request without chainId")),
    };
    let s = |k: &str, default: &str| {
        v.get(k).and_then(Value::as_str).unwrap_or(default).trim().to_string()
    };
    let mut out = serde_json::Map::new();
    out.insert("version".into(), s("version", "1.0").into());
    out.insert("chainId".into(), chain.into());
    out.insert("from".into(), s("from", "").into());
    out.insert("calls".into(), Value::Array(calls.clone()));
    if let Some(c) = v.get("capabilities").filter(|c| c.is_object()) {
        out.insert("capabilities".into(), c.clone());
    }
    Ok(Value::Object(out))
}

/// An amount in a token's smallest unit, written the way a person reads it.
/// The value may be a JSON number or a decimal string. For display only.
fn human_amount(raw: Option<&serde_json::Value>, decimals: Option<&serde_json::Value>) -> Option<String> {
    let raw = match raw? {
        serde_json::Value::Number(n) => n.as_f64()?,
        serde_json::Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    let decimals = decimals.and_then(serde_json::Value::as_u64).unwrap_or(0).min(36) as i32;
    let value = raw / 10f64.powi(decimals);
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    let text = format!("{value:.6}");
    Some(text.trim_end_matches('0').trim_end_matches('.').to_string())
}

/// One line about a receipt, for a bot that reads text: the hash, the
/// network, and the amount when the sender gave one.
pub fn describe_transaction_reference(v: &serde_json::Value) -> String {
    let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or("");
    let mut line = format!("Transaction {}", s("reference"));
    if !s("networkId").is_empty() {
        line.push_str(&format!(" on network {}", s("networkId")));
    }
    if let Some(meta) = v.get("metadata") {
        if let Some(amount) = human_amount(meta.get("amount"), meta.get("decimals")) {
            let currency = meta.get("currency").and_then(serde_json::Value::as_str).unwrap_or("");
            line.push_str(&format!(": {amount} {currency}"));
        }
    }
    line.trim_end().to_string()
}

/// One line about a request: how many calls, on which chain, and the amount
/// of the first call when its metadata gives one.
pub fn describe_wallet_send_calls(v: &serde_json::Value) -> String {
    let calls = v.get("calls").and_then(serde_json::Value::as_array);
    let n = calls.map(Vec::len).unwrap_or(0);
    let chain = v.get("chainId").and_then(serde_json::Value::as_str).unwrap_or("");
    let mut line = format!(
        "Transaction request: {n} call{} on chain {chain}",
        if n == 1 { "" } else { "s" }
    );
    if let Some(meta) = calls.and_then(|c| c.first()).and_then(|c| c.get("metadata")) {
        if let Some(amount) = human_amount(meta.get("amount"), meta.get("decimals")) {
            let currency = meta.get("currency").and_then(serde_json::Value::as_str).unwrap_or("");
            line.push_str(&format!(": {amount} {currency}"));
        }
    }
    line.trim_end().to_string()
}

/// A transaction receipt (`xmtp.org/transactionReference` 1.0): flat JSON,
/// only the fields that are set. Apps that do not know the type show the
/// fallback, which names the hash.
pub fn encode_transaction_reference(v: &serde_json::Value) -> Result<Vec<u8>> {
    let body = transaction_reference(v)?;
    let reference = body["reference"].as_str().unwrap_or_default().to_string();
    Ok(encoded(
        "transactionReference",
        serde_json::to_vec(&body)?,
        HashMap::new(),
        Some(format!(
            "[Crypto transaction] Use a blockchain explorer to learn more using the transaction hash: {reference}"
        )),
    ))
}

/// A request to sign and send calls (`xmtp.org/walletSendCalls` 1.0): flat
/// JSON. The fallback carries the request itself, as other XMTP clients do.
pub fn encode_wallet_send_calls(v: &serde_json::Value) -> Result<Vec<u8>> {
    let body = wallet_send_calls(v)?;
    let json = serde_json::to_string(&body)?;
    Ok(encoded(
        "walletSendCalls",
        json.clone().into_bytes(),
        HashMap::new(),
        Some(format!("[Transaction request generated]: {json}")),
    ))
}

/// A menu of buttons (`coinbase.com/actions` 1.0, JSON):
/// `{id, description, actions: [{id, label, style?, imageUrl?}]}`.
/// Apps that render it show buttons and answer with an intent; the fallback
/// is a numbered list, so any other app shows text the user can answer with
/// a number.
pub fn encode_actions(menu: &serde_json::Value) -> Result<Vec<u8>> {
    let id = menu
        .get("id")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("actions without id"))?;
    let actions = menu
        .get("actions")
        .and_then(serde_json::Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| anyhow!("actions without buttons"))?;
    let description = menu
        .get("description")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let mut buttons = Vec::with_capacity(actions.len());
    let mut fallback = format!("{description}\n");
    for (i, a) in actions.iter().enumerate() {
        let aid = a.get("id").and_then(serde_json::Value::as_str);
        let label = a.get("label").and_then(serde_json::Value::as_str);
        let (Some(aid), Some(label)) = (aid, label) else {
            return Err(anyhow!("action {i} needs id and label"));
        };
        let mut b = serde_json::json!({
            "id": aid,
            "label": label,
            "style": a.get("style").and_then(serde_json::Value::as_str).unwrap_or("secondary"),
        });
        if let Some(url) = a.get("imageUrl").and_then(serde_json::Value::as_str) {
            b["imageUrl"] = url.into();
        }
        buttons.push(b);
        fallback.push_str(&format!("[{}] {label}\n", i + 1));
    }
    fallback.push_str("\nReply with the number to select");
    let body = serde_json::json!({"id": id, "description": description, "actions": buttons});
    Ok(encoded_as(
        "coinbase.com",
        "actions",
        serde_json::to_vec(&body)?,
        HashMap::new(),
        Some(fallback),
    ))
}

/// The authority and type of the A2UI content type.
pub const A2UI_AUTHORITY: &str = "publicos.dev";
pub const A2UI_TYPE: &str = "a2ui";
const A2UI_FALLBACK: &str = "[An interactive message. This app cannot show it.]";

/// The A2UI payload is `{messages: [<A2UI message>, ...]}`: at least one
/// message, each a JSON object. What a message says is not checked here; the
/// bot checks what it sends, and the app checks what it draws.
fn a2ui_payload(v: &serde_json::Value) -> Result<()> {
    let messages = v
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| anyhow!("a2ui without messages"))?;
    if messages.iter().any(|m| !m.is_object()) {
        return Err(anyhow!("an a2ui message is not an object"));
    }
    Ok(())
}

/// An interface drawn by the receiving app (`publicos.dev/a2ui` 1.0, JSON):
/// `{messages: [...]}`, A2UI messages (https://a2ui.org) in order. Apps that
/// do not know the type show `fallback`, or a fixed line when none is given.
pub fn encode_a2ui(payload: &serde_json::Value, fallback: Option<&str>) -> Result<Vec<u8>> {
    a2ui_payload(payload)?;
    let fallback = fallback
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .unwrap_or(A2UI_FALLBACK);
    Ok(encoded_as(
        A2UI_AUTHORITY,
        A2UI_TYPE,
        serde_json::to_vec(payload)?,
        HashMap::new(),
        Some(fallback.to_string()),
    ))
}

/// A button press (`coinbase.com/intent` 1.0). Bots don't send these; it is
/// here for tests and for a bot that drives another bot.
pub fn encode_intent(id: &str, action_id: &str) -> Vec<u8> {
    let body = serde_json::json!({"id": id, "actionId": action_id});
    encoded_as(
        "coinbase.com",
        "intent",
        serde_json::to_vec(&body).unwrap_or_default(),
        HashMap::new(),
        Some(format!("User selected action: {action_id}")),
    )
}

/// The content type id (`authority/type`) of raw bytes, without decoding further.
pub fn type_of(bytes: &[u8]) -> Option<String> {
    let ec = EncodedContent::decode(bytes).ok()?;
    ec.r#type.map(|t| format!("{}/{}", t.authority_id, t.type_id))
}

pub async fn decode(bytes: &[u8]) -> Result<Content> {
    let ec = EncodedContent::decode(bytes).context("not an EncodedContent")?;
    if ec.r#type.as_ref().map(|t| (t.authority_id.as_str(), t.type_id.as_str()))
        == Some(("xmtp.org", "reply"))
    {
        let reference = ec
            .parameters
            .get("reference")
            .filter(|r| !r.is_empty())
            .cloned()
            .ok_or_else(|| anyhow!("reply without reference"))?;
        // The reply's content is a whole EncodedContent; a reply inside a
        // reply is not followed.
        if type_of(&ec.content).as_deref() == Some("xmtp.org/reply") {
            return Err(anyhow!("nested reply"));
        }
        let inner = Box::pin(decode(&ec.content)).await?;
        return Ok(Content::Reply { reference, inner: Box::new(inner) });
    }
    let type_id = ec
        .r#type
        .as_ref()
        .map(|t| t.type_id.clone())
        .unwrap_or_default();
    let authority = ec
        .r#type
        .as_ref()
        .map(|t| t.authority_id.as_str())
        .unwrap_or_default();
    let params = &ec.parameters;

    if authority == "coinbase.com" && type_id == "intent" {
        let v: serde_json::Value =
            serde_json::from_slice(&ec.content).context("intent is not JSON")?;
        let field = |k: &str| {
            v.get(k)
                .and_then(serde_json::Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| anyhow!("intent missing `{k}`"))
        };
        return Ok(Content::Intent {
            id: field("id")?,
            action_id: field("actionId")?,
            metadata: v.get("metadata").filter(|m| m.is_object()).cloned(),
        });
    }

    if authority == A2UI_AUTHORITY && type_id == A2UI_TYPE {
        let v: serde_json::Value =
            serde_json::from_slice(&ec.content).context("a2ui is not JSON")?;
        a2ui_payload(&v)?;
        return Ok(Content::A2ui(v));
    }

    match type_id.as_str() {
        "text" => Ok(Content::Text(String::from_utf8_lossy(&ec.content).into_owned())),

        "readReceipt" => Ok(Content::ReadReceipt),

        "reaction" if authority == "xmtp.org" => {
            let v: serde_json::Value =
                serde_json::from_slice(&ec.content).context("reaction is not JSON")?;
            let s = |k: &str| v.get(k).and_then(serde_json::Value::as_str).unwrap_or("").to_string();
            let reference = s("reference");
            if reference.is_empty() {
                return Err(anyhow!("reaction without reference"));
            }
            Ok(Content::Reaction {
                reference,
                action: if s("action").is_empty() { "added".into() } else { s("action") },
                emoji: s("content"),
                schema: s("schema"),
            })
        }

        "transactionReference" if authority == "xmtp.org" => {
            let v: serde_json::Value =
                serde_json::from_slice(&ec.content).context("transaction receipt is not JSON")?;
            Ok(Content::TransactionReference(transaction_reference(&v)?))
        }

        "walletSendCalls" if authority == "xmtp.org" => {
            let v: serde_json::Value =
                serde_json::from_slice(&ec.content).context("transaction request is not JSON")?;
            Ok(Content::WalletSendCalls(wallet_send_calls(&v)?))
        }

        // Inline: the file bytes ARE the content.
        "attachment" => Ok(Content::Files {
            items: vec![FileItem {
                filename: params.get("filename").cloned().unwrap_or_default(),
                mime_type: params
                    .get("mimeType")
                    .cloned()
                    .unwrap_or_else(|| "application/octet-stream".into()),
                data: ec.content.clone(),
            }],
            description: caption(params),
        }),

        // Uploaded: the content is the URL; the decrypt keys ride in params.
        "remoteStaticAttachment" => {
            let url = String::from_utf8(ec.content.clone()).context("URL is not UTF-8")?;
            let length: Option<i64> = params.get("contentLength").and_then(|v| v.parse().ok());
            if let Some(n) = length {
                if n as u64 > max_download() {
                    return Err(anyhow!("remote attachment too large: {n} bytes"));
                }
            }
            let file = load_remote_attachment(
                url,
                params.get("contentDigest").cloned().unwrap_or_default(),
                hex_param(params, "secret")?,
                hex_param(params, "salt")?,
                hex_param(params, "nonce")?,
                params.get("scheme").cloned().unwrap_or_else(|| "https".into()),
                length,
                params.get("filename").cloned(),
            )
            .await?;
            Ok(Content::Files {
                items: vec![FileItem {
                    filename: file.filename,
                    mime_type: file.mime_type,
                    data: file.data,
                }],
                description: caption(params),
            })
        }

        // Gallery: a list of uploaded files, one caption for the message.
        "multiRemoteStaticAttachment" => {
            let multi = MultiRemoteAttachment::decode(ec.content.as_slice())
                .context("bad MultiRemoteAttachment")?;
            let mut items = Vec::with_capacity(multi.attachments.len());
            for a in multi.attachments {
                if let Some(n) = a.content_length {
                    if n as u64 > max_download() {
                        return Err(anyhow!("gallery item too large: {n} bytes"));
                    }
                }
                let file = load_remote_attachment(
                    a.url,
                    a.content_digest,
                    a.secret,
                    a.salt,
                    a.nonce,
                    a.scheme,
                    a.content_length.map(i64::from),
                    a.filename,
                )
                .await?;
                items.push(FileItem {
                    filename: file.filename,
                    mime_type: file.mime_type,
                    data: file.data,
                });
            }
            Ok(Content::Files {
                items,
                description: caption(params),
            })
        }

        _ => Ok(Content::Unsupported {
            type_id,
            fallback: ec.fallback.filter(|f| !f.is_empty()),
        }),
    }
}
