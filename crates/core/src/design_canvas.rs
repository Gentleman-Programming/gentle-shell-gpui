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
    /// An element was clicked with the select tool.
    Pick(Pick),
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

/// An element of an artboard, as the page names it. Its words come from the
/// design, so they are bounded and escaped wherever they go.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Pick {
    pub slug: String,
    pub file: String,
    /// The artboard's title.
    pub title: String,
    pub selector: String,
    /// What the element says.
    pub excerpt: String,
    /// The preview size it was picked at; `None` at the artboard's own.
    pub viewport: Option<Viewport>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Viewport {
    pub width: u32,
    pub height: u32,
}

const ELEMENT: &str = "<design-element file=\"design/";
const ELEMENT_END: &str = "/>";

impl Pick {
    /// The element as the agent reads it in the user's message: one line, in
    /// the words' place.
    pub fn text(&self) -> String {
        let file = attribute(&format!("{}/{}", self.slug, self.file), 300);
        let mut text = format!("{ELEMENT}{file}\" ");
        for (name, value, longest) in [
            ("artboard", &self.title, 120),
            ("selector", &self.selector, 500),
            ("text", &self.excerpt, 300),
        ] {
            if !value.trim().is_empty() {
                text.push_str(&format!("{name}=\"{}\" ", attribute(value, longest)));
            }
        }
        if let Some(Viewport { width, height }) = self.viewport {
            text.push_str(&format!("size=\"{width}x{height}\" "));
        }
        text.trim_end().to_string() + ELEMENT_END
    }
}

/// `value` on one line, cut to `longest` characters, inside quotes.
fn attribute(value: &str, longest: usize) -> String {
    let words: Vec<&str> = value
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|word| !word.is_empty())
        .collect();
    let line: String = words.join(" ").chars().take(longest).collect();
    line.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// How the app names the element `text` stands for ([`Pick::text`]): its
/// artboard, and what it says or else what it is. `None` for any other text, which the escaped
/// values of a [`Pick::text`] tell apart.
pub fn element_label(text: &str) -> Option<String> {
    const LONGEST: usize = 28;
    const LONGEST_ARTBOARD: usize = 16;
    let cut = |text: &str, longest: usize| {
        let short: String = text.chars().take(longest).collect();
        match text.chars().nth(longest) {
            Some(_) => format!("{}…", short.trim_end()),
            None => short,
        }
    };
    let attributes = text.strip_prefix(ELEMENT)?.strip_suffix(ELEMENT_END)?;
    if attributes.contains(['<', '>', '\n']) {
        return None;
    }
    let value = |name: &str| {
        let (_, rest) = attributes.split_once(&format!("{name}=\""))?;
        let (value, _) = rest.split_once('"')?;
        Some(
            value
                .replace("&gt;", ">")
                .replace("&lt;", "<")
                .replace("&quot;", "\"")
                .replace("&amp;", "&"),
        )
    };
    let selector = value("selector")?;
    let what = value("text").unwrap_or_else(|| {
        let last = selector.rsplit(" > ").next().unwrap_or_default();
        last.to_string()
    });
    let what = cut(&what, LONGEST);
    Some(match value("artboard") {
        Some(artboard) => format!("{} · {what}", cut(&artboard, LONGEST_ARTBOARD)),
        None => what,
    })
}

/// `text` with every element in it under its name ([`element_label`]).
pub fn name_elements(text: &str) -> String {
    replace_elements(text, |_, label| label)
}

/// `text` with what `with` gives in place of every element in it, from its
/// text and its name.
pub fn replace_elements(text: &str, mut with: impl FnMut(&str, String) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(ELEMENT) {
        let end = rest[start..]
            .find(ELEMENT_END)
            .map(|end| start + end + ELEMENT_END.len());
        let named = end.and_then(|end| Some((end, element_label(&rest[start..end])?)));
        let Some((end, label)) = named else {
            let past = start + ELEMENT.len();
            out.push_str(&rest[..past]);
            rest = &rest[past..];
            continue;
        };
        out.push_str(&rest[..start]);
        out.push_str(&with(&rest[start..end], label));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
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

    fn pick() -> Pick {
        let sent = r#"{"type":"pick","slug":"shop","file":"02-b.html","title":"B · Tray","selector":"main > h1","excerpt":"1.250 \"bookings\"\n & <b>more</b>","viewport":{"width":390,"height":844}}"#;
        let Some(Message::Pick(pick)) = message(sent) else {
            panic!("the page's pick was refused");
        };
        pick
    }

    #[test]
    fn a_picked_element_reads_as_one_line() {
        assert_eq!(
            pick().text(),
            r#"<design-element file="design/shop/02-b.html" artboard="B · Tray" selector="main &gt; h1" text="1.250 &quot;bookings&quot; &amp; &lt;b&gt;more&lt;/b&gt;" size="390x844"/>"#
        );
        let long = Pick {
            excerpt: "é".repeat(900),
            viewport: None,
            ..pick()
        };
        assert_eq!(long.text().matches('é').count(), 300);
        assert!(!long.text().contains("size="));
    }

    /// The name is read back from the text: a draft is saved as text.
    #[test]
    fn a_picked_element_has_a_name() {
        let named = |pick: Pick| element_label(&pick.text()).unwrap();
        // With its artboard: two can have the same button.
        assert_eq!(named(pick()), "B · Tray · 1.250 \"bookings\" & <b>more</…");
        let silent = Pick {
            excerpt: " ".into(),
            ..pick()
        };
        assert_eq!(named(silent), "B · Tray · h1");
        for other in [
            "hello",
            "<design-element />",
            "<design-element selector=\"a\"/> b />",
            // Code someone pastes, not a line of the app's.
            "<design-element selector=\"a\"/>",
            "<design-element file=\"design/a/b.html\" selector=\"a\">\n<br/>",
            "<design-element file=\"design/a/b.html\"\n selector=\"a\"/>",
        ] {
            assert_eq!(element_label(other), None, "{other}");
            assert_eq!(name_elements(other), other);
        }
    }

    #[test]
    fn a_message_names_its_elements() {
        let silent = Pick {
            excerpt: String::new(),
            ..pick()
        };
        let text = format!("Make {0} like {0}. <design-element x", silent.text());
        assert_eq!(
            name_elements(&text),
            "Make B · Tray · h1 like B · Tray · h1. <design-element x"
        );
        assert_eq!(name_elements("plain"), "plain");
    }
}
