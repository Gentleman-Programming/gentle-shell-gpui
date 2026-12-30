//! What a phone's snapshot holds of a long conversation ([`keep_latest`]), and
//! what was said before the messages the agent holds, for a reader scrolling
//! up: read from the session's own file, a page at a time, without asking the
//! agent. A phone's page needs only the entry it ends before, so it is the
//! same for every attachment, and a compaction moves nothing; a desktop's go
//! on from [`Before`] in its [`crate::history`].

use std::fs::File;

use gentle_core::sessions::branch::earlier::Earlier;
use gentle_core::transcript::is_agent_wake;
use pi_rpc::remote::images::by_reference;
use pi_rpc::remote::relay;
use serde_json::{Value, json};

use crate::history::{BYTES, COUNT};

/// The longest cursor sent, or taken, in bytes.
pub const CURSOR_LIMIT: usize = 256;

/// Whether a compaction summarized what came before `messages`.
pub fn compacted(messages: &[Value]) -> bool {
    messages
        .iter()
        .any(|message| message["role"] == "compactionSummary")
}

/// What was said before the messages an agent holds, in its conversation file.
pub struct Before {
    pub file: Earlier<File>,
    /// The entry they start at.
    pub at: usize,
    /// How many messages are before it.
    pub count: usize,
}

impl Before {
    /// What the conversation in `file` said before `held`. `None` when that
    /// is nothing, or `file` isn't their conversation.
    pub fn open(file: &str, held: &[Value]) -> std::io::Result<Option<Self>> {
        let Some(mut file) = Earlier::open(File::open(file)?)? else {
            return Ok(None);
        };
        let start = file.start_of(held).map(str::to_string);
        let Some(at) = start.and_then(|start| file.position(&start)) else {
            return Ok(None);
        };
        let count = file.count(at);
        Ok((count > 0).then_some(Self { file, at, count }))
    }
}

/// Where to read what came before `shown`, what a snapshot sends of the
/// conversation in `file`. `None` when nothing did, or it can't be told.
pub fn cursor(file: &str, shown: &[Value]) -> Option<String> {
    let mut earlier = Earlier::open(File::open(file).ok()?).ok()??;
    // Quoted too: it takes the place kept for it in the snapshot.
    let cursor = earlier.start_of(shown)?;
    relay::compact_len(cursor, CURSOR_LIMIT + 2)?;
    Some(cursor.to_string())
}

/// The most bytes the messages of a snapshot of the latest turns take, unless
/// the last turn alone takes more.
const LATEST: usize = 256 * 1024;

/// The most bytes of a plan carried apart from the messages.
const PLAN: usize = 16 * 1024;

/// Leave in `snapshot` only its latest whole turns, and the plan when what
/// is left out had it: where to read the rest. `None`, with the snapshot as
/// it was, when it is short, or the rest couldn't be read.
pub fn keep_latest(snapshot: &mut Value) -> Option<String> {
    let messages = snapshot["messages"].as_array()?;
    let (left, kept) = messages.split_at(latest_turns(messages));
    if left.is_empty() {
        return None;
    }
    let before = cursor(snapshot["state"]["sessionFile"].as_str()?, kept)?;
    let plan = plan(left)
        .filter(|left| plan(kept).is_none() && relay::compact_len(left, PLAN).is_some())
        .cloned();
    let start = left.len();
    snapshot["messages"].as_array_mut()?.drain(..start);
    if let Some(plan) = plan {
        snapshot["gentleTodo"] = plan;
    }
    Some(before)
}

/// Where the latest whole turns of `messages` that fit in [`LATEST`] start,
/// the last one at least.
fn latest_turns(messages: &[Value]) -> usize {
    let mut start = messages.len();
    let mut remaining = Some(LATEST - 2); // []
    for (at, message) in messages.iter().enumerate().rev() {
        remaining = remaining.and_then(|remaining| {
            let size = relay::compact_len(message, remaining)?;
            Some((remaining - size).saturating_sub(1)) // comma
        });
        if remaining.is_none() && start < messages.len() {
            return start;
        }
        if at == 0 || starts_turn(message) {
            start = at;
        }
    }
    start
}

/// Whether `message` is one of the person's, not a wake-up the agent got on
/// its own, so no call before it waits for a result after it.
fn starts_turn(message: &Value) -> bool {
    let content = &message["content"];
    let text = match content.as_array() {
        Some(parts) => parts
            .iter()
            .find(|part| part["type"] == "text")
            .and_then(|part| part["text"].as_str()),
        None => content.as_str(),
    };
    message["role"] == "user" && !text.is_some_and(is_agent_wake)
}

/// The latest plan in `messages`, as the phone reads it (`todoTasks` in
/// `web/app.js`).
fn plan(messages: &[Value]) -> Option<&Value> {
    messages
        .iter()
        .rev()
        .filter(|message| message["toolName"] == "todo" && message["isError"] != true)
        .map(|message| &message["details"]["gentleTodo"])
        .find(|plan| plan["tasks"].is_array())
}

/// The messages said before the entry `before` of the conversation in
/// `file`, oldest first, and where to go on from: at most [`COUNT`] of them
/// and [`BYTES`], their large images by reference (`get_image` finds them in
/// the same file).
pub fn page(file: &str, before: &str) -> Result<Value, String> {
    let unreadable = |error| format!("could not read the conversation: {error}");
    let mut earlier = File::open(file)
        .and_then(Earlier::open)
        .map_err(unreadable)?
        .ok_or("the conversation file is not one this server reads")?;
    let mut at = Some(before)
        .filter(|before| before.len() <= CURSOR_LIMIT)
        .and_then(|before| earlier.position(before))
        .ok_or("that place is not in this conversation")?;
    let mut messages = Vec::new();
    let mut remaining = BYTES - 2; // []
    let mut ended = false;
    while messages.len() < COUNT {
        let Some((entry, mut message)) = earlier.previous(at).map_err(unreadable)? else {
            // What is left was deleted: a cursor there would never move.
            ended = true;
            break;
        };
        by_reference(&mut message, &mut |_, _, _| {});
        let size = match relay::compact_len(&message, remaining) {
            Some(size) => size,
            None if messages.is_empty() => {
                message = shortened(message, remaining);
                remaining
            }
            None => break,
        };
        remaining = (remaining - size).saturating_sub(1); // comma
        messages.push(message);
        at = entry;
    }
    messages.reverse();
    let before = earlier.cursor(at).filter(|_| !ended);
    Ok(json!({"messages": messages, "historyBefore": before}))
}

/// `message`, larger than a whole page, with its long texts cut (each cut
/// ends in "…") and its inline images left out until it takes `limit` bytes.
fn shortened(mut message: Value, limit: usize) -> Value {
    fn cut(value: &mut Value, longest: usize) {
        match value {
            Value::String(text) if text.len() > longest => {
                text.truncate(text.floor_char_boundary(longest));
                text.push('…');
            }
            Value::Array(items) => items.iter_mut().for_each(|item| cut(item, longest)),
            Value::Object(fields) => {
                if fields.get("type").is_some_and(|kind| kind == "image") {
                    fields.remove("data");
                }
                fields.values_mut().for_each(|field| cut(field, longest));
            }
            _ => {}
        }
    }
    let mut longest = limit / 2;
    while longest >= CURSOR_LIMIT {
        cut(&mut message, longest);
        if relay::compact_len(&message, limit).is_some() {
            return message;
        }
        longest /= 2;
    }
    // Too many parts, not long ones: only what it was.
    json!({"role": message["role"], "toolCallId": message["toolCallId"],
        "toolName": message["toolName"], "isError": message["isError"], "content": "…"})
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// The first message was deleted: nothing said is left before the next.
    #[test]
    fn a_conversation_whose_first_message_was_deleted_ends() {
        let said = |id: &str, parent: Value| {
            json!({"type": "message", "id": id, "parentId": parent,
                "message": {"role": "user", "content": id, "timestamp": 1}})
        };
        let lines = [
            json!({"type": "session", "version": 3, "id": "s1"}),
            said("e1", Value::Null),
            said("e2", json!("e1")),
            said("e3", json!("e2")),
            json!({"type": "context_edit", "id": "e4", "parentId": "e3", "targetId": "e1",
                "replacement": null}),
        ]
        .map(|line| format!("{line}\n"));
        let path =
            std::env::temp_dir().join(format!("gss-earlier-{}", crate::local::token().unwrap()));
        std::fs::write(&path, lines.concat()).unwrap();
        let read = page(path.to_str().unwrap(), "e3");
        std::fs::remove_file(&path).unwrap();
        let read = read.unwrap();
        assert_eq!(read["messages"].as_array().unwrap().len(), 1);
        assert_eq!(read["messages"][0]["content"], "e2");
        assert_eq!(read["historyBefore"], Value::Null);
    }

    const WAKE: &str = "[System-generated Gentle Agents notification, not written by the user] Subagent output was delivered to this session above. Review it and continue.";

    /// A turn: the person's message, a call with its result of 6 KiB, a
    /// wake-up the agent got on its own, and its answer.
    fn turn(n: usize) -> Vec<Value> {
        vec![
            json!({"role": "user", "content": [{"type": "text", "text": format!("ask {n}")}]}),
            json!({"role": "assistant", "content": [{"type": "toolCall", "id": format!("c{n}"),
                "name": "read", "arguments": {"path": "a.rs"}}]}),
            json!({"role": "toolResult", "toolCallId": format!("c{n}"), "toolName": "read",
                "content": [{"type": "text", "text": "x".repeat(6 * 1024)}]}),
            json!({"role": "user", "content": [{"type": "text", "text": WAKE}]}),
            json!({"role": "assistant", "content": [{"type": "text", "text": format!("done {n}")}]}),
        ]
    }

    /// 200 turns, 1.3 MB of messages.
    fn long() -> Vec<Value> {
        (0..200).flat_map(turn).collect()
    }

    /// A turn whose `todo` call left a plan of one task, `title`.
    fn planned(title: &str) -> Vec<Value> {
        vec![
            json!({"role": "user", "content": "plan it"}),
            json!({"role": "toolResult", "toolCallId": title, "toolName": "todo", "content": [],
                "details": plan_of(title)}),
        ]
    }

    fn plan_of(title: &str) -> Value {
        json!({"gentleTodo": {"tasks": [{"title": title, "status": "in_progress"}]}})
    }

    /// The snapshot of a conversation of `messages`, each stamped with its
    /// place, and its file. The agent compacted it once `compacted` of them
    /// were said, keeping the last ten.
    fn conversation(messages: &[Value], compacted: Option<usize>) -> (Value, PathBuf, Vec<Value>) {
        let mut text = format!("{}\n", json!({"type": "session", "version": 3, "id": "s1"}));
        let (mut parent, mut said) = (Value::Null, messages.to_vec());
        for (n, message) in said.iter_mut().enumerate() {
            if compacted == Some(n) {
                let kept = format!("m{}", n - 10);
                text += &format!(
                    "{}\n",
                    json!({"type": "compaction", "id": "k", "parentId": parent, "summary": "so far",
                        "firstKeptEntryId": kept, "timestamp": "2026-01-01T00:00:00.000Z"})
                );
                parent = json!("k");
            }
            message["timestamp"] = json!(n);
            let id = json!(format!("m{n}"));
            text += &format!(
                "{}\n",
                json!({"type": "message", "id": id, "parentId": parent, "message": message})
            );
            parent = id;
        }
        let path =
            std::env::temp_dir().join(format!("gss-latest-{}", crate::local::token().unwrap()));
        std::fs::write(&path, &text).unwrap();
        let held = gentle_core::sessions::branch::messages(&text).unwrap();
        let state = json!({"sessionFile": path.to_str().unwrap()});
        (relay::snapshot("s", json!(held), state, vec![]), path, said)
    }

    fn size(messages: &[Value]) -> usize {
        json!(messages).to_string().len()
    }

    #[test]
    fn the_latest_turns_and_the_pages_before_them_are_the_whole_conversation() {
        for compacted in [None, Some(500)] {
            let (mut snapshot, path, said) = conversation(&long(), compacted);
            let mut before = keep_latest(&mut snapshot);
            let kept = snapshot["messages"].as_array().unwrap().clone();
            // Whole turns, as many as fit.
            assert_eq!(kept.len() % 5, 0, "{} kept", kept.len());
            assert_eq!(
                kept[0]["content"][0]["text"],
                format!("ask {}", 200 - kept.len() / 5)
            );
            assert!(size(&kept) <= LATEST, "{} bytes", size(&kept));
            assert!(size(&said[said.len() - kept.len() - 5..]) > LATEST);
            assert!(snapshot.get("gentleTodo").is_none(), "there is no plan");
            let mut read = kept;
            while let Some(at) = before {
                let page = page(path.to_str().unwrap(), &at).unwrap();
                read.splice(0..0, page["messages"].as_array().unwrap().clone());
                before = page["historyBefore"].as_str().map(str::to_string);
            }
            std::fs::remove_file(&path).unwrap();
            assert!(read == said, "{} of {} read", read.len(), said.len());
        }
    }

    #[test]
    fn a_short_conversation_and_a_last_turn_over_the_budget_stay_whole() {
        let (mut short, path, _) = conversation(&turn(0), None);
        let whole = short.clone();
        assert_eq!(keep_latest(&mut short), None);
        assert_eq!(short, whole);
        std::fs::remove_file(path).unwrap();

        let mut last = turn(1);
        last[2]["content"][0]["text"] = json!("x".repeat(LATEST));
        let (mut one, path, _) = conversation(&last, None);
        let whole = one.clone();
        assert_eq!(keep_latest(&mut one), None, "nothing else to leave out");
        assert_eq!(one, whole);
        std::fs::remove_file(path).unwrap();

        // One that starts inside a turn, as after a compaction, too.
        let (mut inside, path, _) = conversation(&[&turn(0)[1..], &turn(1)].concat(), None);
        let whole = inside.clone();
        assert_eq!(keep_latest(&mut inside), None);
        assert_eq!(inside, whole);
        std::fs::remove_file(path).unwrap();

        let (mut two, path, said) = conversation(&[turn(0), last].concat(), None);
        assert_eq!(keep_latest(&mut two).as_deref(), Some("m5"));
        assert_eq!(two["messages"], json!(said[5..]));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_turn_starts_at_what_the_person_wrote_even_quoting_a_wake() {
        let said = |text: String| json!({"role": "user", "content": text});
        assert!(starts_turn(&said(format!("{WAKE} why did this show up?"))));
        assert!(!starts_turn(&said(WAKE.into())));
        assert!(!starts_turn(&said(format!(
            "{WAKE} [gentle-agents wake: 44edcc0e-0c33-4c24-92ee-0bd7363ce726]"
        ))));
        assert!(!starts_turn(&json!({"role": "assistant", "content": "hi"})));
    }

    #[test]
    fn a_long_conversation_that_could_not_be_read_back_stays_whole() {
        let (mut snapshot, path, _) = conversation(&long(), None);
        let (_, other, _) = conversation(&[], None);
        let gone = path.with_extension("gone");
        for file in [json!(null), json!(gone), json!(other)] {
            snapshot["state"]["sessionFile"] = file;
            let whole = snapshot.clone();
            assert_eq!(keep_latest(&mut snapshot), None);
            assert!(snapshot == whole, "{}", snapshot["state"]);
        }
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(other).unwrap();
    }

    #[test]
    fn the_latest_plan_left_out_goes_with_the_latest_turns() {
        let huge = "x".repeat(PLAN);
        for (messages, expected) in [
            (
                [planned("First"), planned("Second"), long()],
                plan_of("Second"),
            ),
            ([planned("Old"), long(), planned("New")], json!({})),
            // Never an older one in place of one too large.
            ([planned("Small"), planned(&huge), long()], json!({})),
        ] {
            let (mut snapshot, path, _) = conversation(&messages.concat(), None);
            assert!(keep_latest(&mut snapshot).is_some());
            std::fs::remove_file(path).unwrap();
            assert_eq!(snapshot.get("gentleTodo"), expected.get("gentleTodo"));
        }
    }

    #[test]
    fn a_message_over_a_page_is_cut_to_fit_keeping_what_it_is() {
        let call = json!({"type": "toolCall", "id": "c1", "name": "write",
            "arguments": {"path": "a.txt", "content": "\u{1}".repeat(BYTES)}});
        let image = json!({"type": "image", "mimeType": "image/png", "data": "A".repeat(200_000)});
        let message = json!({"role": "assistant", "content": [call, image]});
        let cut = shortened(message, BYTES);
        assert!(relay::compact_len(&cut, BYTES).is_some());
        assert_eq!(cut["content"][0]["id"], "c1");
        assert_eq!(cut["content"][0]["arguments"]["path"], "a.txt");
        let text = cut["content"][0]["arguments"]["content"].as_str().unwrap();
        assert!(text.ends_with('…'));
        assert_eq!(
            cut["content"][1],
            json!({"type": "image", "mimeType": "image/png"})
        );

        let parts = vec![json!({"type": "text", "text": "x"}); BYTES / 8];
        let message = json!({"role": "toolResult", "toolCallId": "c1", "content": parts});
        let cut = shortened(message, BYTES);
        assert_eq!(
            (&cut["toolCallId"], &cut["content"]),
            (&json!("c1"), &json!("…"))
        );
    }
}
