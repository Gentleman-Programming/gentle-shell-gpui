//! Adapter from validated bridge rows into the native transcript model.
//! Remote content is display-only and does not resolve host files or images.
use std::collections::HashSet;
use gpui_kit::component::v_flex;
use gpui_kit::*;
use gentle_core::transcript::{Block as NativeBlock, Item, NoticeLevel, ToolStatus};
use serde_json::Value;

use super::chat_stream::{Row, RowPhase};
use crate::features::session::{ChatFoldAction, remote_chat_row, render_remote_chat_item};

#[derive(Debug, PartialEq, Eq)]
struct Block {
    label: &'static str,
    text: String,
    markdown: bool,
}

fn block(label: &'static str, text: &str, markdown: bool) -> Block {
    Block { label, text: text.to_owned(), markdown }
}

fn text(value: &Value) -> Option<&str> {
    value.get("text").and_then(Value::as_str)
}

fn row_blocks(row: &Row) -> Vec<Block> {
    match row {
        Row::Message { message, .. } => {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("");
            let markdown = matches!(role, "user" | "assistant");
            let mut blocks = Vec::new();
            match message.get("content") {
                Some(Value::String(value)) => blocks.push(block("", value, markdown)),
                Some(Value::Array(parts)) => {
                    for part in parts {
                        match part.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = text(part) { blocks.push(block("", text, markdown)); }
                            }
                            Some("thinking") => {
                                if let Some(text) = part.get("thinking").and_then(Value::as_str) {
                                    blocks.push(block("Thinking", text, false));
                                }
                            }
                            Some("toolCall") => {
                                let name = part.get("name").and_then(Value::as_str).unwrap_or("Tool");
                                let arguments = part.get("arguments").map_or_else(String::new, |value| {
                                    serde_json::to_string_pretty(value).unwrap_or_default()
                                });
                                blocks.push(block("Tool call", &format!("{name}\n{arguments}"), false));
                            }
                            Some("image") => blocks.push(block("", "[Image on agent host — not loaded]", false)),
                            _ => blocks.push(block("", "[Unsupported content]", false)),
                        }
                    }
                }
                _ => {
                    if let Some(preview) = message.get("preview").and_then(Value::as_str) {
                        blocks.push(block("", preview, false));
                    }
                }
            }
            if message.get("truncated").and_then(Value::as_bool) == Some(true) {
                blocks.push(block("", "[Content truncated by bridge]", false));
            }
            blocks
        }
        Row::Tool { event, .. } => {
            let name = event.get("toolName").and_then(Value::as_str).unwrap_or("Tool");
            let detail = event.get("partialResult").or_else(|| event.get("result"));
            let mut blocks = vec![block("", name, false)];
            if let Some(detail) = detail {
                let serialized = serde_json::to_string_pretty(detail).unwrap_or_default();
                blocks.push(block("Output", &serialized, false));
            }
            blocks
        }
    }
}

fn notice(text: String) -> Item {
    Item::Notice { level: NoticeLevel::Info, text }
}

fn output_text(value: &Value) -> String {
    if let Some(text) = value.as_str() { return text.to_owned(); }
    if let Some(parts) = value.as_array() {
        return parts.iter().map(|part| match part.get("type").and_then(Value::as_str) {
            Some("text") => text(part).unwrap_or_default().to_owned(),
            Some("image") => "[Image on agent host — not loaded]".into(),
            _ => "[Unsupported tool content]".into(),
        }).collect::<Vec<_>>().join("\n");
    }
    if value.is_null() { String::new() } else { "[Unsupported tool content]".into() }
}

/// Only validated facts become native items. Unknown completion/error states
/// remain notices rather than fabricating a successful tool result.
fn native_items(row: &Row) -> Vec<Item> {
    match row {
        Row::Message { message, phase, .. } => {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("");
            let blocks = row_blocks(row);
            match role {
                "user" => vec![Item::User {
                    text: blocks.into_iter().map(|b| b.text).collect::<Vec<_>>().join("\n\n"),
                    images: Vec::new(),
                }],
                "assistant" => {
                    let mut native = Vec::new();
                    let mut notices = Vec::new();
                    for b in blocks {
                        match b.label {
                            "Thinking" => native.push(NativeBlock::Thinking(b.text)),
                            "Tool call" => {
                                native.push(NativeBlock::ToolCall);
                                notices.push(notice(format!("Tool call: {}", b.text)));
                            }
                            _ if b.markdown => native.push(NativeBlock::Text(b.text)),
                            _ => notices.push(notice(b.text)),
                        }
                    }
                    let mut items = vec![Item::Assistant {
                        blocks: native,
                        streaming: *phase == RowPhase::Streaming,
                        error: message.get("errorMessage").and_then(Value::as_str).map(str::to_owned),
                    }];
                    items.extend(notices);
                    items
                }
                "toolResult" => {
                    let output = output_text(&message["content"]);
                    match message.get("isError").and_then(Value::as_bool) {
                        Some(failed) => vec![Item::Tool {
                            call_id: message["toolCallId"].as_str().unwrap_or_default().to_owned(),
                            name: message["toolName"].as_str().unwrap_or("Tool").to_owned(),
                            args: Value::Null,
                            status: if failed { ToolStatus::Failed } else { ToolStatus::Done },
                            output, images: Vec::new(), details: Value::Null, duration_ms: None,
                        }],
                        None => vec![notice(format!("Tool result (status unknown)\n{output}"))],
                    }
                }
                _ => blocks.into_iter().map(|b| notice(b.text)).collect(),
            }
        }
        Row::Tool { id, event, phase } => {
            let result = event.get("partialResult").or_else(|| event.get("result"));
            let output = result.map_or_else(String::new, |result| output_text(result.get("content").unwrap_or(result)));
            let status = match phase {
                RowPhase::Streaming => ToolStatus::Running,
                RowPhase::Complete => match event.get("isError").and_then(Value::as_bool) {
                    Some(true) => ToolStatus::Failed,
                    Some(false) => ToolStatus::Done,
                    None => return vec![notice(format!("Tool result (status unknown)\n{output}"))],
                },
            };
            vec![Item::Tool {
                call_id: id.clone(),
                name: event["toolName"].as_str().unwrap_or("Tool").to_owned(),
                args: event.get("args").cloned().unwrap_or(Value::Null),
                status, output, images: Vec::new(), details: Value::Null,
                duration_ms: event.get("durationMs").and_then(Value::as_u64),
            }]
        }
    }
}

/// Native estimates for one transport row, with a user-only mark.
pub(super) fn navigation_row(row: &Row) -> (f32, Option<SharedString>) {
    let items = native_items(row);
    let weight = items.iter().map(gentle_core::scroll::item_weight).sum::<f32>();
    let mark = items.iter().find_map(|item| match item {
        Item::User { text, .. } if !text.trim().is_empty() => Some(SharedString::from(text.clone())),
        _ => None,
    });
    (weight, mark)
}

/// Search only displayable content, not hidden image payloads or raw JSON.
pub(super) fn matches_query(row: &Row, query: &str) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(query);
    native_items(row).iter().any(|item| match item {
        Item::User { text, .. } | Item::Notice { text, .. } => contains(text),
        Item::Assistant { blocks, error, .. } => blocks.iter().any(|block| match block {
            NativeBlock::Text(text) | NativeBlock::Thinking(text) => contains(text),
            _ => false,
        }) || error.as_ref().is_some_and(|e| contains(e)),
        Item::Tool { name, output, args, .. } => contains(name) || contains(output) || contains(&args.to_string()),
        _ => false,
    })
}

pub(super) fn render_row(row: &Row, live: bool, narrow: bool, toggled: &HashSet<String>, on_toggle: &ChatFoldAction, cx: &App) -> Div {
    let (kind, id) = match row {
        Row::Message { id, .. } => ("message", id),
        Row::Tool { id, .. } => ("tool", id),
    };
    let mut items = native_items(row);
    if !live {
        let mut partial = false;
        for item in &mut items {
            if let Item::Assistant { streaming, .. } = item && *streaming {
                *streaming = false;
                partial = true;
            }
        }
        if partial {
            items.push(Item::Notice { level: NoticeLevel::Warning,
                text: "Partial message · waiting for a live connection".into() });
        }
    }
    v_flex().w_full().children(items.iter().enumerate()
        .filter(|(_, item)| gentle_core::transcript::assistant_visible(item))
        .map(|(index, item)| remote_chat_row(render_remote_chat_item(
            SharedString::from(format!("external-{kind}-{id}-{index}")), item, toggled, on_toggle, cx), narrow)))
}

#[cfg(test)]
mod tests {
    use super::{Row, RowPhase, row_blocks, native_items};
    use gentle_core::transcript::{Item, Block, ToolStatus};

    #[test]
    fn external_content_keeps_markdown_and_tool_arguments_separate() {
        let row = Row::Message { id: "id".into(), phase: RowPhase::Complete,
            message: serde_json::json!({"role":"assistant","content":[
                {"type":"text","text":"**answer**\n```rs\nfn main() {}\n```"},
                {"type":"toolCall","name":"read","arguments":{"path":"/remote/path"}},
                {"type":"image","data":"not a local image"}
            ]}) };
        let blocks = row_blocks(&row);
        assert!(blocks[0].markdown);
        assert!(blocks[0].text.contains("fn main()"));
        assert!(!blocks[1].markdown);
        assert_eq!(blocks[1].label, "Tool call");
        assert!(blocks[2].text.contains("not loaded"));
    }

    #[test]
    fn native_adapter_preserves_streaming_thoughts_and_never_loads_images() {
        let row = Row::Message { id: "id".into(), phase: RowPhase::Streaming,
            message: serde_json::json!({"role":"assistant","content":[
                {"type":"thinking","thinking":"thinking"},
                {"type":"text","text":"answer"},
                {"type":"image","data":"secret"}
            ]}) };
        let items = native_items(&row);
        let Item::Assistant { blocks, streaming, .. } = &items[0] else { panic!("assistant expected"); };
        assert!(*streaming);
        assert!(matches!(&blocks[0], Block::Thinking(t) if t == "thinking"));
        assert!(matches!(&blocks[1], Block::Text(t) if t == "answer"));
        assert!(matches!(&items[1], Item::Notice { text, .. } if text.contains("not loaded")));
        let tool = Row::Message { id: "result".into(), phase: RowPhase::Complete,
            message: serde_json::json!({"role":"toolResult","toolName":"read","isError":true,
                "content":[{"type":"text","text":"missing"},{"type":"image","data":"secret"}]}) };
        assert!(matches!(&native_items(&tool)[0], Item::Tool { status: ToolStatus::Failed, images, output, .. }
            if images.is_empty() && output.contains("missing") && !output.contains("secret")));
    }

    #[test]
    fn truncation_is_explicit() {
        let row = Row::Message { id: "id".into(), phase: RowPhase::Complete,
            message: serde_json::json!({"truncated":true,"role":"assistant","preview":"partial"}) };
        let blocks = row_blocks(&row);
        assert_eq!(blocks[0].text,"partial");
        assert!(blocks[1].text.contains("truncated"));
    }
}
