//! Adapter from validated bridge rows into the native transcript model.
//! Remote content is display-only and does not resolve host files or images.
use std::{collections::{HashMap, HashSet}, ops::Range, time::Duration};
use gpui_kit::component::v_flex;
use gpui_kit::*;
use gentle_core::transcript::{Block as NativeBlock, Item, NoticeLevel, ToolStatus, steps::StepKind};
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
                    let output = if message["truncated"] == true {
                        format!("{}\n[Content truncated by bridge]", message["preview"].as_str().unwrap_or_default())
                    } else { output_text(&message["content"]) };
                    match message.get("isError").and_then(Value::as_bool).filter(|_| *phase == RowPhase::Complete) {
                        Some(failed) => vec![Item::Tool {
                            call_id: message["toolCallId"].as_str().unwrap_or_default().to_owned(),
                            name: message["toolName"].as_str().unwrap_or("Tool").to_owned(),
                            args: Value::Null,
                            status: if failed { ToolStatus::Failed } else { ToolStatus::Done },
                            output, images: Vec::new(), details: Value::Null,
                            duration_ms: message.get("durationMs").and_then(Value::as_u64),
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

/// Pair calls with results by their protocol identity, never by tool name
/// alone. The index stores offsets, not another copy of the transcript.
#[derive(Default, PartialEq, Eq)]
pub(super) struct ToolIndex {
    calls: HashMap<String, Option<(usize, usize)>>,
    results: HashMap<String, Option<usize>>,
}

impl ToolIndex {
    pub(super) fn new(rows: &[Row]) -> Self {
        let mut index = Self::default();
        for (ix, row) in rows.iter().enumerate() {
            if let Row::Message { message, phase, .. } = row {
                match message["role"].as_str() {
                    Some("assistant") => {
                        if let Some(parts) = message["content"].as_array() {
                            for (part_ix, part) in parts.iter().enumerate() {
                                if part["type"] != "toolCall" { continue; }
                                if let Some(id) = part["id"].as_str().filter(|id| !id.is_empty()) {
                                    index.calls.entry(id.to_owned()).and_modify(|entry| *entry = None)
                                        .or_insert(Some((ix, part_ix)));
                                }
                            }
                        }
                    }
                    Some("toolResult") if *phase == RowPhase::Complete && message["isError"].is_boolean() => {
                        if let Some(id) = message["toolCallId"].as_str().filter(|id| !id.is_empty()) {
                            index.results.entry(id.to_owned()).and_modify(|entry| *entry = None).or_insert(Some(ix));
                        }
                    }
                    _ => {}
                }
            }
        }
        index
    }

    fn matched_result(&self, rows: &[Row], id: &str, name: &str) -> Option<usize> {
        let result_ix = self.results.get(id).copied().flatten()?;
        let Row::Message { message, .. } = rows.get(result_ix)? else { return None; };
        (message["toolName"].as_str() == Some(name)).then_some(result_ix)
    }

    fn call_args<'a>(&self, rows: &'a [Row], result_ix: usize, id: &str, name: &str) -> Option<&'a Value> {
        let (call_ix, part_ix) = self.calls.get(id).copied().flatten()?;
        if call_ix >= result_ix { return None; }
        let Row::Message { message, .. } = rows.get(call_ix)? else { return None; };
        let part = message["content"].as_array()?.get(part_ix)?;
        (part["name"].as_str() == Some(name)).then(|| &part["arguments"])
    }
}

/// A completed tool result has one card, with the original call arguments
/// restored when the bridge supplied them. Unmatched calls remain notices.
fn projected_items(rows: &[Row], ix: usize, index: &ToolIndex) -> Vec<Item> {
    let row = &rows[ix];
    if let Row::Message { message, phase, .. } = row {
        if message["role"] == "assistant" {
            // Suppress only tool calls that have an unambiguous persisted
            // result after this row; other call metadata remains visible.
            if let Some(parts) = message["content"].as_array() {
                let matched = |part: &Value| {
                    let Some(id) = part["id"].as_str() else { return false; };
                    let Some(name) = part["name"].as_str() else { return false; };
                    part["type"] == "toolCall"
                        && index.calls.get(id).copied().flatten().is_some_and(|(call_ix, _)| call_ix == ix)
                        && index.matched_result(rows, id, name).is_some_and(|result_ix| result_ix > ix)
                };
                if parts.iter().any(matched) {
                    let mut message = message.clone();
                    message["content"] = Value::Array(parts.iter().filter(|part| !matched(part)).cloned().collect());
                    let projected = Row::Message { id: row.key().1.to_owned(), phase: *phase, message };
                    return native_items(&projected);
                }
            }
        }
    } else if let Row::Tool { id, event, .. } = row {
        if event["toolName"].as_str().is_some_and(|name| index.matched_result(rows, id, name).is_some()) {
            return Vec::new();
        }
    }
    let mut items = native_items(row);
    if let Row::Message { message, .. } = row {
        for item in &mut items {
            if let Item::Tool { call_id, name, args, details, .. } = item {
                if let Some(original) = index.call_args(rows, ix, call_id, name) {
                    *args = original.clone();
                }
                if let Some(result_details) = message.get("details") { *details = result_details.clone(); }
            }
        }
    }
    items
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ToolRun {
    pub range: Range<usize>,
    pub key: String,
    pub summary: Vec<(StepKind, usize)>,
    pub took: Duration,
}

/// Group completed, display-only tools. Unknown status, images, truncated
/// data and visible messages break runs. A matched call-only row may be
/// transparent just as in the native transcript.
pub(super) fn tool_runs(rows: &[Row], index: &ToolIndex) -> Vec<ToolRun> {
    let mut runs = Vec::new();
    let mut start = None;
    let mut end = 0;
    let mut count = 0;
    let mut summary = Vec::<(StepKind, usize)>::new();
    let mut took = Duration::ZERO;
    let flush = |runs: &mut Vec<ToolRun>, start: &mut Option<usize>, end: usize, count: &mut usize,
                 summary: &mut Vec<(StepKind, usize)>, took: &mut Duration| {
        if let Some(first) = start.take() && *count >= 2 {
            let (tool, id) = rows[first].key();
            runs.push(ToolRun { range: first..end, key: format!("external-run-{tool}-{id}"),
                summary: std::mem::take(summary), took: *took });
        }
        *count = 0; summary.clear(); *took = Duration::ZERO;
    };
    for (ix, row) in rows.iter().enumerate() {
        let (tool, transparent) = match row {
            Row::Message { message, phase: RowPhase::Complete, .. }
                if message["role"] == "toolResult" && message["isError"] == false
                    && message["truncated"] != true
                    && message["toolName"].as_str().is_some_and(|name| name != gentle_core::genui::TOOL)
                    && (message["content"].is_string() || message["content"].as_array()
                        .is_some_and(|parts| parts.iter().all(|p| p["type"] == "text"))) => {
                (message["toolName"].as_str().map(|name| (StepKind::of(name), message["durationMs"].as_u64().unwrap_or(0))), false)
            }
            Row::Message { message, phase: RowPhase::Complete, .. } if message["role"] == "assistant" => {
                let invisible = message["truncated"] != true && message["errorMessage"].as_str().is_none()
                    && message["content"].as_array().is_some_and(|parts| parts.iter().all(|part| match part["type"].as_str() {
                        Some("text") => part["text"].as_str().is_some_and(|t| t.trim().is_empty()),
                        Some("thinking") => part["thinking"].as_str().is_some_and(|t| t.trim().is_empty()),
                        Some("toolCall") => part["id"].as_str().zip(part["name"].as_str()).is_some_and(|(id, name)| {
                            index.calls.get(id).copied().flatten().is_some_and(|(call_ix, _)| call_ix == ix)
                                && index.matched_result(rows, id, name).is_some_and(|result_ix| result_ix > ix)
                        }),
                        _ => false,
                    }));
                (None, invisible)
            }
            Row::Tool { id, event, .. } if event["toolName"].as_str().is_some_and(|name| index.matched_result(rows, id, name).is_some()) => (None, true),
            _ => (None, false),
        };
        if let Some((kind, duration)) = tool {
            start.get_or_insert(ix);
            end = ix + 1;
            count += 1;
            if let Some((_, n)) = summary.iter_mut().find(|(k, _)| *k == kind) { *n += 1; }
            else { summary.push((kind, 1)); }
            took = took.saturating_add(Duration::from_millis(duration));
        } else if !transparent {
            flush(&mut runs, &mut start, end, &mut count, &mut summary, &mut took);
        }
    }
    flush(&mut runs, &mut start, end, &mut count, &mut summary, &mut took);
    runs
}

/// Native estimates for one transport row, with a user-only mark.
pub(super) fn navigation_row(rows: &[Row], ix: usize, index: &ToolIndex) -> (f32, Option<SharedString>) {
    let items = projected_items(rows, ix, index);
    let weight = items.iter().map(gentle_core::scroll::item_weight).sum::<f32>();
    let mark = items.iter().find_map(|item| match item {
        Item::User { text, .. } if !text.trim().is_empty() => Some(SharedString::from(text.clone())),
        _ => None,
    });
    (weight, mark)
}

/// Search only displayable content, not hidden image payloads or raw JSON.
pub(super) fn matches_query(rows: &[Row], ix: usize, index: &ToolIndex, query: &str) -> bool {
    let contains = |text: &str| text.to_lowercase().contains(query);
    projected_items(rows, ix, index).iter().any(|item| match item {
        Item::User { text, .. } | Item::Notice { text, .. } => contains(text),
        Item::Assistant { blocks, error, .. } => blocks.iter().any(|block| match block {
            NativeBlock::Text(text) | NativeBlock::Thinking(text) => contains(text),
            _ => false,
        }) || error.as_ref().is_some_and(|e| contains(e)),
        Item::Tool { name, output, args, .. } => contains(name) || contains(output) || contains(&args.to_string()),
        _ => false,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_row(rows: &[Row], ix: usize, index: &ToolIndex, live: bool, narrow: bool, toggled: &HashSet<String>, on_toggle: &ChatFoldAction, cx: &App, slots: &crate::shared::overlay::LiveSlots) -> Div {
    let row = &rows[ix];
    let (kind, id) = match row {
        Row::Message { id, .. } => ("message", id),
        Row::Tool { id, .. } => ("tool", id),
    };
    let mut items = projected_items(rows, ix, index);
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
            SharedString::from(format!("external-{kind}-{id}-{index}")), item, toggled, on_toggle, cx, slots, narrow), narrow)))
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
    fn matched_tool_calls_become_single_result_cards_and_group_across_calls() {
        let message = |id: &str, value: serde_json::Value| Row::Message {
            id: id.into(), phase: RowPhase::Complete, message: value,
        };
        let rows = vec![
            message("a", serde_json::json!({"role":"assistant","content":[{"type":"toolCall","id":"call-1","name":"bash","arguments":{"command":"pwd"}}]})),
            message("b", serde_json::json!({"role":"toolResult","toolCallId":"call-1","toolName":"bash","isError":false,"content":"ok"})),
            message("c", serde_json::json!({"role":"assistant","content":[{"type":"toolCall","id":"call-2","name":"read","arguments":{"path":"file.rs"}}]})),
            message("d", serde_json::json!({"role":"toolResult","toolCallId":"call-2","toolName":"read","isError":false,"content":"text"})),
            message("e", serde_json::json!({"role":"toolResult","toolName":"read","isError":true,"content":"failed"})),
        ];
        let index = super::ToolIndex::new(&rows);
        assert!(!super::projected_items(&rows, 0, &index).iter().any(gentle_core::transcript::assistant_visible));
        assert!(matches!(&super::projected_items(&rows, 1, &index)[0], Item::Tool { args, .. } if args["command"] == "pwd"));
        let runs = super::tool_runs(&rows, &index);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].range, 1..4);
        assert!(super::matches_query(&rows, 1, &index, "pwd"));
        assert!(!super::matches_query(&rows, 1, &index, "absent"));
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
