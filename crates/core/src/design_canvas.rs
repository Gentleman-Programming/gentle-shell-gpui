//! What Gentle Design's canvas tells the app when the app draws its controls
//! (gentle-shell, `docs/desktop-rpc.md`, "Design canvas page"). The page only
//! draws the artboards: everything here is what the bar and the comments
//! panel show. The text comes from the design's own files, so it is only ever
//! shown as text.

use serde::Deserialize;

/// The version of the contract this app speaks.
pub const HOST_VERSION: u32 = 1;

/// A message of the page.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Message {
    /// Everything the app draws, whenever any of it changes.
    State(Box<Canvas>),
    /// The page is a canvas that doesn't know the contract: it shows its own
    /// controls.
    Unsupported,
}

/// The canvas as its bar and its comments panel show it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Canvas {
    pub designs: Vec<Design>,
    /// The design shown; `None` when only the design system's board is.
    pub slug: Option<String>,
    pub title: Option<String>,
    pub artboards: Vec<Artboard>,
    /// The file of the artboard open at full size.
    pub focus: Option<String>,
    pub tool: Tool,
    /// In percent.
    pub zoom: u32,
    /// The preview size of the open artboard (`custom` for a typed width).
    pub size: String,
    pub arrangement: Option<String>,
    pub comments: Vec<Comment>,
    /// The comment chosen, here or by its pin.
    pub active_comment: Option<String>,
    /// New comments are saved without sending them.
    pub collect: bool,
    /// The comments list shows.
    pub panel: bool,
    pub status: Status,
}

/// A comment on an element of an artboard.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Comment {
    pub id: String,
    /// The number on its pin.
    pub number: usize,
    /// The artboard's file.
    pub file: String,
    pub text: String,
    /// Not resolved yet.
    pub open: bool,
    /// The chat got it.
    pub sent: bool,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Design {
    pub slug: String,
    pub title: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Artboard {
    pub file: String,
    pub title: String,
}

/// What a click on an artboard does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Tool {
    #[default]
    Move,
    Select,
    Comment,
}

impl Tool {
    /// Its name in a command to the page.
    pub fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Select => "select",
            Self::Comment => "comment",
        }
    }
}

/// The last thing the canvas did, or why it couldn't.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Status {
    pub text: String,
    pub error: bool,
}

/// The page's message in `text`; `None` for anything else, including one of a
/// later version this app has no use for.
pub fn message(text: &str) -> Option<Message> {
    serde_json::from_str(text).ok()
}

/// The root of a canvas URL (`<origin>/<token>/`, then maybe `d/<slug>/`).
pub fn root(url: &str) -> String {
    let root = url.split_once("/d/").map_or(url, |(root, _)| root);
    format!("{}/", root.trim_end_matches('/'))
}

/// The URL of design `slug` in the canvas at `root`. `None` for a slug the
/// canvas itself would refuse, which no URL should be built from.
pub fn design_url(root: &str, slug: &str) -> Option<String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
    (!slug.is_empty() && slug.chars().all(plain)).then(|| format!("{root}d/{slug}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A state as the page sends it, with the fields this app doesn't read.
    const STATE: &str = r#"{"type":"state","designs":[{"slug":"alpha","title":"Alpha"}],"slug":"alpha","title":"Alpha","artboards":[{"file":"01-a.html","title":"First"}],"focus":null,"tool":"comment","zoom":64,"size":"desktop","arrangement":"row","comments":[{"id":"c1","number":1,"file":"01-a.html","text":"Hi","open":true,"sent":false}],"activeComment":"c1","collect":true,"panel":false,"status":{"text":"Sent","error":false},"later":1}"#;

    #[test]
    fn a_state_of_the_page_is_read() {
        let Some(Message::State(canvas)) = message(STATE) else {
            panic!("the page's state was refused");
        };
        assert_eq!(canvas.designs[0].title, "Alpha");
        assert_eq!(canvas.artboards[0].file, "01-a.html");
        assert_eq!((canvas.tool, canvas.zoom), (Tool::Comment, 64));
        assert_eq!(canvas.focus, None);
        assert_eq!(canvas.status.text, "Sent");
        assert_eq!(canvas.active_comment.as_deref(), Some("c1"));
        assert_eq!((canvas.comments[0].number, canvas.collect), (1, true));
        assert_eq!(
            message(r#"{"type":"unsupported"}"#),
            Some(Message::Unsupported)
        );
    }

    #[test]
    fn anything_else_is_no_message() {
        for text in ["", "null", "[]", "{}", r#"{"type":"later"}"#] {
            assert_eq!(message(text), None, "{text}");
        }
        let broken = STATE.replace("\"zoom\":64", "\"zoom\":-1");
        assert_eq!(message(&broken), None);
    }

    #[test]
    fn a_design_has_its_own_address_in_the_same_canvas() {
        let canvas = "http://127.0.0.1:1/tok/";
        for url in [
            "http://127.0.0.1:1/tok",
            canvas,
            "http://127.0.0.1:1/tok/d/a/",
        ] {
            assert_eq!(root(url), canvas);
        }
        assert_eq!(
            design_url(canvas, "login-2").as_deref(),
            Some("http://127.0.0.1:1/tok/d/login-2/")
        );
        for slug in ["", "..", "A", "a/b", "a?b", "a#b"] {
            assert_eq!(design_url(canvas, slug), None, "{slug}");
        }
    }
}
