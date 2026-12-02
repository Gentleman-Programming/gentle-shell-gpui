//! External transcript presentation uses the same native Markdown component
//! and prose theme as local chat. Remote content never loads local/HTTP images.
use std::sync::Arc;

use gpui_kit::component::text::TextView;
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde_json::Value;

use super::chat_stream::{Row, RowPhase};
use crate::shared::ui;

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

fn role(row: &Row) -> (&str, bool, RowPhase, &str) {
    match row {
        Row::Message { id, phase, message } => {
            let name = message.get("role").and_then(Value::as_str).unwrap_or("Message");
            (name, name == "user", *phase, id)
        }
        Row::Tool { id, phase, .. } => ("Tool", false, *phase, id),
    }
}

pub(super) fn render_row(row: &Row) -> Div {
    let (role, user, phase, id) = role(row);
    let label = match role {
        "user" => "You",
        "assistant" => "Assistant",
        "toolResult" => "Tool result",
        other => other,
    };
    let tool = matches!(row, Row::Tool { .. });
    let blocks = row_blocks(row);
    let mut content = v_flex().min_w_0().gap_2()
        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(ui::muted())
            .child(if phase == RowPhase::Streaming { format!("{label} · streaming") } else { label.to_owned() }));
    for (index, block) in blocks.into_iter().enumerate() {
        let mut section = v_flex().min_w_0().gap_1();
        if !block.label.is_empty() {
            section = section.child(div().text_xs().text_color(ui::muted()).child(block.label));
        }
        if block.markdown {
            section = section.child(TextView::markdown(SharedString::from(format!("external-{tool}-{id}-{index}")), block.text)
                .selectable(true).style(ui::prose_style()).list_style(ui::prose_list_style())
                .image_source(|_| ImageSource::Custom(Arc::new(|_, _| {
                    Some(Err(ImageCacheError::Asset("External images are not loaded".into())))
                }))));
        } else {
            section = section.child(div().text_sm().text_color(ui::fg()).child(block.text));
        }
        content = content.child(section);
    }
    content.p_3().rounded_md().when(user, |d| d.bg(ui::well()))
        .when(tool || role == "toolResult", |d| d.border_1().border_color(ui::border()))
}

#[cfg(test)]
mod tests {
    use super::{Row, RowPhase, row_blocks};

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
    fn truncation_is_explicit() {
        let row = Row::Message { id: "id".into(), phase: RowPhase::Complete,
            message: serde_json::json!({"truncated":true,"role":"assistant","preview":"partial"}) };
        let blocks = row_blocks(&row);
        assert_eq!(blocks[0].text,"partial");
        assert!(blocks[1].text.contains("truncated"));
    }
}
