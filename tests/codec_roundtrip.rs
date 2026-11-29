//! Our encoders read back by our own decoder, and every `outgoing_message`
//! shape a bot can POST to `/send`. No network: nothing is sent.

use serde_json::json;
use xmtp_daemon::codec::{self, Content, FileItem};
use xmtp_daemon::outgoing;

fn png() -> FileItem {
    FileItem {
        filename: "pic.png".into(),
        mime_type: "image/png".into(),
        data: vec![0x89, b'P', b'N', b'G', 1, 2, 3],
    }
}

#[tokio::test]
async fn text_roundtrip() {
    let c = codec::decode(&codec::encode_text("hola 👋")).await.unwrap();
    assert!(matches!(c, Content::Text(t) if t == "hola 👋"));
}

#[tokio::test]
async fn attachment_keeps_caption() {
    let bytes = codec::encode_attachment(&png(), Some("  beach day "));
    match codec::decode(&bytes).await.unwrap() {
        Content::Files { items, description } => {
            assert_eq!(description.as_deref(), Some("beach day"));
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].filename, "pic.png");
            assert_eq!(items[0].mime_type, "image/png");
            assert_eq!(items[0].data, png().data);
        }
        other => panic!("expected Files, got {other:?}"),
    }
}

#[tokio::test]
async fn attachment_without_caption_has_none() {
    match codec::decode(&codec::encode_attachment(&png(), None)).await.unwrap() {
        Content::Files { description, .. } => assert_eq!(description, None),
        other => panic!("expected Files, got {other:?}"),
    }
}

#[tokio::test]
async fn read_receipt_roundtrip() {
    let c = codec::decode(&codec::encode_read_receipt()).await.unwrap();
    assert!(matches!(c, Content::ReadReceipt));
}

#[test]
fn outgoing_text_is_pushed() {
    let (topic, bytes, push) =
        outgoing::encode(&json!({"conversationId": "ab12", "content": "hi", "tool_calls": null}))
            .unwrap();
    assert_eq!(topic, "ab12");
    assert!(push);
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/text"));
}

#[test]
fn outgoing_read_receipt_is_silent() {
    let (_, bytes, push) =
        outgoing::encode(&json!({"conversationId": "ab12", "contentType": "readReceipt", "content": ""}))
            .unwrap();
    assert!(!push, "a read receipt must not ring the phone");
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/readReceipt"));
}

#[tokio::test]
async fn outgoing_attachment_accepts_all_three_encodings() {
    let raw = png().data;
    let b64 = "iVBORwECAw=="; // base64 of the 7 bytes above
    for content in [
        json!(b64),
        json!(format!("data:image/png;base64,{b64}")),
        json!(raw.clone()),
    ] {
        let (_, bytes, push) = outgoing::encode(&json!({
            "conversationId": "ab12",
            "contentType": "attachment",
            "filename": "pic.png",
            "mimeType": "image/png",
            "content": content,
        }))
        .unwrap();
        assert!(push);
        match codec::decode(&bytes).await.unwrap() {
            Content::Files { items, .. } => assert_eq!(items[0].data, raw),
            other => panic!("expected Files, got {other:?}"),
        }
    }
}

#[test]
fn outgoing_rejects_bad_input() {
    assert!(outgoing::encode(&json!({"content": "no conversation"})).is_err());
    assert!(outgoing::encode(&json!({"conversationId": "ab12", "content": ""})).is_err());
    assert!(outgoing::encode(&json!({
        "conversationId": "ab12", "contentType": "attachment", "content": [1, 999]
    }))
    .is_err());
}

fn surface() -> serde_json::Value {
    json!({"messages": [{"version": "1.0", "createSurface": {"surfaceId": "menu", "components": [
        {"id": "root", "component": "Text", "text": "hi"}
    ]}}]})
}

#[tokio::test]
async fn outgoing_a2ui_round_trips_with_a_fallback() {
    use prost::Message as _;
    let (topic, bytes, push) = outgoing::encode(
        &json!({"conversationId": "ab12", "contentType": "a2ui", "a2ui": surface(), "fallback": "A menu"}),
    )
    .unwrap();
    assert_eq!((topic.as_str(), push), ("ab12", true));
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("publicos.dev/a2ui"));
    let ec = xmtp_proto::xmtp::message_contents::EncodedContent::decode(bytes.as_slice()).unwrap();
    assert_eq!(ec.fallback.as_deref(), Some("A menu"));
    match codec::decode(&bytes).await.unwrap() {
        Content::A2ui(v) => assert_eq!(v, surface()),
        other => panic!("expected a2ui, got {other:?}"),
    }
    // No fallback given: the fixed line, never an empty one.
    let (_, bytes, _) = outgoing::encode(
        &json!({"conversationId": "ab12", "contentType": "a2ui", "a2ui": surface()}),
    )
    .unwrap();
    let ec = xmtp_proto::xmtp::message_contents::EncodedContent::decode(bytes.as_slice()).unwrap();
    assert!(ec.fallback.unwrap().contains("interactive message"));
}

#[test]
fn outgoing_a2ui_rejects_a_payload_without_messages() {
    for bad in [json!({}), json!({"messages": []}), json!({"messages": ["x"]}), json!([1])] {
        assert!(outgoing::encode(&json!({"conversationId": "ab12", "contentType": "a2ui", "a2ui": bad})).is_err());
    }
    assert!(outgoing::encode(&json!({"conversationId": "ab12", "contentType": "a2ui"})).is_err());
}

fn menu() -> serde_json::Value {
    json!({"id": "menu-1", "description": "Pick one", "actions": [
        {"id": "status", "label": "Status", "style": "primary"},
        {"id": "model", "label": "Model"}
    ]})
}

#[test]
fn outgoing_actions_is_a_coinbase_menu_with_a_numbered_fallback() {
    use prost::Message as _;
    let (_, bytes, push) =
        outgoing::encode(&json!({"conversationId": "ab12", "contentType": "actions", "actions": menu()}))
            .unwrap();
    assert!(push);
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("coinbase.com/actions"));
    let ec = xmtp_proto::xmtp::message_contents::EncodedContent::decode(bytes.as_slice()).unwrap();
    let body: serde_json::Value = serde_json::from_slice(&ec.content).unwrap();
    assert_eq!(body["id"], "menu-1");
    assert_eq!(body["actions"][1]["style"], "secondary", "style defaults like the Dart codec");
    let fb = ec.fallback.unwrap();
    assert!(fb.contains("[1] Status") && fb.contains("[2] Model"), "{fb}");
}

#[test]
fn outgoing_actions_rejects_a_menu_without_buttons() {
    for bad in [
        json!({"id": "m", "actions": []}),
        json!({"actions": [{"id": "a", "label": "A"}]}),
        json!({"id": "m", "actions": [{"id": "a"}]}),
    ] {
        assert!(outgoing::encode(&json!({"conversationId": "ab12", "contentType": "actions", "actions": bad})).is_err());
    }
}

#[tokio::test]
async fn intent_decodes_to_the_pressed_button() {
    match codec::decode(&codec::encode_intent("menu-1", "model")).await.unwrap() {
        Content::Intent { id, action_id, metadata } => {
            assert_eq!(id, "menu-1");
            assert_eq!(action_id, "model");
            assert!(metadata.is_none());
        }
        other => panic!("expected an intent, got {other:?}"),
    }
}

#[tokio::test]
async fn reaction_roundtrip() {
    let bytes = codec::encode_reaction("msg123", "🫡", "added").unwrap();
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/reaction"));
    match codec::decode(&bytes).await.unwrap() {
        Content::Reaction { reference, action, emoji, schema } => {
            assert_eq!((reference.as_str(), action.as_str(), emoji.as_str(), schema.as_str()),
                       ("msg123", "added", "🫡", "unicode"));
        }
        other => panic!("expected Reaction, got {other:?}"),
    }
}

#[test]
fn reaction_needs_reference_and_emoji() {
    assert!(codec::encode_reaction("", "👍", "added").is_err());
    assert!(codec::encode_reaction("m", " ", "added").is_err());
    assert!(codec::encode_reaction("m", "👍", "liked").is_err());
}

#[tokio::test]
async fn reply_roundtrip_is_text_inside() {
    let bytes = codec::encode_reply_text("msg9", "on it").unwrap();
    match codec::decode(&bytes).await.unwrap() {
        Content::Reply { reference, inner } => {
            assert_eq!(reference, "msg9");
            assert!(matches!(*inner, Content::Text(ref t) if t == "on it"));
        }
        other => panic!("expected Reply, got {other:?}"),
    }
}

/// The JSON shape the PublicOS apps' ReactionV2Codec writes.
#[tokio::test]
async fn reaction_from_the_app_shape() {
    use prost::Message as _;
    use xmtp_proto::xmtp::message_contents::{ContentTypeId, EncodedContent};
    let body = json!({"reference": "abc", "action": "removed", "content": "👍", "schema": "unicode"});
    let ec = EncodedContent {
        r#type: Some(ContentTypeId { authority_id: "xmtp.org".into(), type_id: "reaction".into(), version_major: 1, version_minor: 0 }),
        parameters: Default::default(),
        fallback: None,
        compression: None,
        content: serde_json::to_vec(&body).unwrap(),
    };
    match codec::decode(&ec.encode_to_vec()).await.unwrap() {
        Content::Reaction { reference, action, .. } => assert_eq!((reference.as_str(), action.as_str()), ("abc", "removed")),
        other => panic!("expected Reaction, got {other:?}"),
    }
}

#[test]
fn outgoing_reaction_and_reply_shapes() {
    let (_, b, push) = outgoing::encode(&json!({"conversationId": "c", "contentType": "reaction", "reference": "m1", "content": "🥲"})).unwrap();
    assert!(push);
    assert_eq!(codec::type_of(&b).as_deref(), Some("xmtp.org/reaction"));
    let (_, b, _) = outgoing::encode(&json!({"conversationId": "c", "contentType": "reply", "reference": "m1", "content": "yes"})).unwrap();
    assert_eq!(codec::type_of(&b).as_deref(), Some("xmtp.org/reply"));
    assert!(outgoing::encode(&json!({"conversationId": "c", "contentType": "reply", "content": "yes"})).is_err());
}

#[tokio::test]
async fn transaction_reference_roundtrip() {
    let receipt = serde_json::json!({
        "networkId": "4489",
        "reference": "0xabc123",
        "metadata": {
            "transactionType": "transfer",
            "currency": "OX",
            "amount": 100000000000000000000u128 as f64,
            "decimals": 18,
            "fromAddress": "0x1111111111111111111111111111111111111111",
            "toAddress": "0x2222222222222222222222222222222222222222",
        },
    });
    let bytes = codec::encode_transaction_reference(&receipt).unwrap();
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/transactionReference"));
    match codec::decode(&bytes).await.unwrap() {
        Content::TransactionReference(v) => {
            assert_eq!(v["reference"], "0xabc123");
            assert_eq!(v["networkId"], "4489");
            assert_eq!(v["metadata"]["currency"], "OX");
            assert_eq!(
                codec::describe_transaction_reference(&v),
                "Transaction 0xabc123 on network 4489: 100 OX"
            );
        }
        other => panic!("expected TransactionReference, got {other:?}"),
    }
}

#[test]
fn transaction_reference_takes_the_shapes_seen_in_the_wild() {
    // Wrapped under its own name, the network as a number, partial metadata.
    let wrapped = serde_json::json!({
        "transactionReference": {
            "networkId": 8453,
            "reference": "0xdef",
            "metadata": {"transactionType": "transfer", "fromAddress": "0x1"},
        }
    });
    let v = codec::transaction_reference(&wrapped).unwrap();
    assert_eq!(v["networkId"], "8453");
    assert_eq!(v["reference"], "0xdef");
    assert_eq!(codec::describe_transaction_reference(&v), "Transaction 0xdef on network 8453");
    // No hash is not a receipt.
    assert!(codec::transaction_reference(&serde_json::json!({"networkId": "1"})).is_err());
    assert!(codec::encode_transaction_reference(&serde_json::json!({"reference": " "})).is_err());
}

#[tokio::test]
async fn wallet_send_calls_roundtrip() {
    let request = serde_json::json!({
        "version": "1.0",
        "chainId": "0x1189",
        "from": "",
        "calls": [{
            "to": "0x3333333333333333333333333333333333333333",
            "data": "0xa9059cbb",
            "value": "0x0",
            "metadata": {
                "description": "Coffee",
                "transactionType": "transfer",
                "currency": "OX",
                "amount": "2500000000000000000",
                "decimals": 18,
            },
        }],
    });
    let bytes = codec::encode_wallet_send_calls(&request).unwrap();
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/walletSendCalls"));
    match codec::decode(&bytes).await.unwrap() {
        Content::WalletSendCalls(v) => {
            assert_eq!(v["chainId"], "0x1189");
            assert_eq!(v["calls"][0]["metadata"]["amount"], "2500000000000000000");
            assert_eq!(
                codec::describe_wallet_send_calls(&v),
                "Transaction request: 1 call on chain 0x1189: 2.5 OX"
            );
        }
        other => panic!("expected WalletSendCalls, got {other:?}"),
    }
}

#[test]
fn wallet_send_calls_needs_a_chain_and_calls() {
    assert!(codec::wallet_send_calls(&serde_json::json!({"chainId": "0x1", "calls": []})).is_err());
    assert!(codec::wallet_send_calls(&serde_json::json!({"calls": [{"to": "0x1"}]})).is_err());
    assert!(codec::wallet_send_calls(&serde_json::json!({"chainId": "0x1", "calls": ["x"]})).is_err());
    let v = codec::wallet_send_calls(&serde_json::json!({"chainId": "0x1", "calls": [{"to": "0x1"}]})).unwrap();
    assert_eq!(v["version"], "1.0");
    assert_eq!(v["from"], "");
}

#[test]
fn outgoing_receipt_and_request_are_encoded() {
    let receipt = serde_json::json!({
        "conversationId": "abc",
        "contentType": "transactionReference",
        "transactionReference": {"networkId": "4489", "reference": "0xabc"},
    });
    let (topic, bytes, push) = xmtp_daemon::outgoing::encode(&receipt).unwrap();
    assert_eq!(topic, "abc");
    assert!(push);
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/transactionReference"));
    let request = serde_json::json!({
        "conversationId": "abc",
        "contentType": "walletSendCalls",
        "walletSendCalls": {"chainId": "0x1189", "calls": [{"to": "0x1", "value": "0x0"}]},
    });
    let (_, bytes, _) = xmtp_daemon::outgoing::encode(&request).unwrap();
    assert_eq!(codec::type_of(&bytes).as_deref(), Some("xmtp.org/walletSendCalls"));
    // The payload is required.
    let bare = serde_json::json!({"conversationId": "abc", "contentType": "transactionReference"});
    assert!(xmtp_daemon::outgoing::encode(&bare).is_err());
}
