//! Passive preview of local Jupyter notebooks and their saved text.
use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use std::fmt;

/// Check before copying the editor buffer, including unsaved changes.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Debug, PartialEq)]
pub enum Error {
    Invalid,
    TooLarge,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Code,
    Markdown,
    Raw,
}

#[derive(Debug, Deserialize)]
pub struct Cell {
    #[serde(rename = "cell_type")]
    pub kind: Kind,
    #[serde(deserialize_with = "multiline")]
    pub source: String,
    pub execution_count: Option<u64>,
    #[serde(default, deserialize_with = "outputs")]
    pub outputs: Vec<Output>,
    #[serde(skip)]
    pub omitted: bool,
}

impl Cell {
    pub fn has_outputs(&self) -> bool {
        self.omitted || !self.outputs.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum OutputKind {
    Stdout,
    Stderr,
    Failure,
    Plain,
    Unsupported,
}

#[derive(Debug)]
pub struct Output {
    pub kind: OutputKind,
    pub text: String,
    pub rich: bool,
    pub truncated: bool,
}

// Stream parts into one string: even a short file can contain many empty parts.
struct Join(&'static str);

impl<'de> Visitor<'de> for Join {
    type Value = String;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a string or array of strings")
    }

    fn visit_str<E>(self, text: &str) -> Result<String, E> {
        Ok(text.to_owned())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut parts: A) -> Result<String, A::Error> {
        let mut text = String::new();
        let mut separator = "";
        while let Some(part) = parts.next_element::<String>()? {
            text.push_str(separator);
            text.push_str(&part);
            separator = self.0;
        }
        Ok(text)
    }
}

fn multiline<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    input.deserialize_any(Join(""))
}

fn traceback<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    input.deserialize_any(Join("\n"))
}

#[derive(Default)]
struct Bundle {
    plain: Option<String>,
    rich: bool,
}

impl<'de> Visitor<'de> for Bundle {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a MIME bundle")
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut data: A) -> Result<Self, A::Error> {
        #[derive(Deserialize)]
        struct Plain(#[serde(deserialize_with = "multiline")] String);

        while let Some(key) = data.next_key::<String>()? {
            if key == "text/plain" {
                self.plain = Some(data.next_value::<Plain>()?.0);
            } else {
                self.rich = true;
                data.next_value::<IgnoredAny>()?;
            }
        }
        Ok(self)
    }
}

fn bundle<'de, D: Deserializer<'de>>(input: D) -> Result<Bundle, D::Error> {
    input.deserialize_map(Bundle::default())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Record {
    output_type: String,
    name: String,
    #[serde(deserialize_with = "multiline")]
    text: String,
    #[serde(deserialize_with = "bundle")]
    data: Bundle,
    ename: String,
    evalue: String,
    #[serde(deserialize_with = "traceback")]
    traceback: String,
}

impl Record {
    // Inspect the tag before interpreting fields owned by an extension.
    fn decode(raw: &str) -> Option<Self> {
        #[derive(Deserialize)]
        struct Header {
            output_type: String,
        }
        if !raw.starts_with('{') {
            return None;
        }
        let header: Header = serde_json::from_str(raw).ok()?;
        match header.output_type.as_str() {
            "stream" | "error" | "display_data" | "execute_result" => {
                serde_json::from_str(raw).ok()
            }
            _ => None,
        }
    }

    fn output(self) -> Output {
        use OutputKind::*;
        let (kind, text) = match (self.output_type.as_str(), self.name.as_str()) {
            ("stream", "stdout") => (Stdout, self.text),
            ("stream", "stderr") => (Stderr, self.text),
            ("error", _) => (Failure, self.traceback),
            ("display_data" | "execute_result", _) if self.data.plain.is_some() => {
                (Plain, self.data.plain.unwrap_or_default())
            }
            _ => (Unsupported, String::new()),
        };
        let mut text = clean_output(&text);
        if kind == Failure && text.trim().is_empty() {
            text = clean_output(&format!("{}: {}", self.ename, self.evalue));
        }
        Output {
            kind,
            text,
            rich: self.data.rich,
            truncated: false,
        }
    }
}

fn clean_output(text: &str) -> String {
    // Strip ANSI styling (common in tracebacks) and all other terminal controls.
    let mut chars = text.chars().peekable();
    let mut clean = String::new();
    while let Some(ch) = chars.next() {
        if ch == '\u{9b}' || (ch == '\x1b' && chars.next_if_eq(&'[').is_some()) {
            while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
            chars.next_if(|c| ('@'..='~').contains(c));
        } else if !ch.is_control() || matches!(ch, '\n' | '\t') {
            clean.push(ch);
        }
    }
    clean
}

const PER_CELL: usize = 50;

fn outputs<'de, D: Deserializer<'de>>(input: D) -> Result<Vec<Output>, D::Error> {
    struct Records;
    impl<'de> Visitor<'de> for Records {
        type Value = Vec<Output>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("an array of saved outputs")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<Output>, A::Error> {
            let mut records = Vec::new();
            while records.len() < PER_CELL {
                let Some(raw) = seq.next_element::<&serde_json::value::RawValue>()? else {
                    return Ok(records);
                };
                records.push(Record::decode(raw.get()).unwrap_or_default().output());
            }
            // One sentinel tells limit_outputs that there are omitted records.
            if seq.next_element::<IgnoredAny>()?.is_some() {
                records.push(Record::default().output());
                while seq.next_element::<IgnoredAny>()?.is_some() {}
            }
            Ok(records)
        }
    }
    input.deserialize_seq(Records)
}

fn limit_outputs(cells: &mut [Cell]) {
    let (mut records, mut bytes, mut lines) = (200, 128 * 1024, 5_000);
    for cell in cells {
        // A cell type edit can leave stale outputs in the JSON buffer.
        if cell.kind != Kind::Code {
            cell.outputs.clear();
            continue;
        }
        let mut shown = 0;
        for output in cell.outputs.iter_mut().take(PER_CELL) {
            if records == 0 || bytes == 0 || lines == 0 {
                break;
            }
            let end = output.text.len().min(bytes).min(16 * 1024);
            let prefix = &output.text[..output.text.floor_char_boundary(end)];
            if prefix.is_empty() && !output.text.is_empty() {
                // No complete character fits. Omit the remaining records in this cell.
                break;
            }
            let cut = prefix.match_indices('\n').nth(lines.min(500) - 1);
            let keep = cut.map_or(prefix.len(), |(index, _)| index);
            bytes -= keep;
            if keep < output.text.len() {
                output.text.truncate(keep);
                output.text.shrink_to_fit();
                output.truncated = true;
            }
            lines -= output.text.matches('\n').count() + 1;
            records -= 1;
            shown += 1;
        }
        cell.omitted = shown < cell.outputs.len();
        cell.outputs.truncate(shown);
    }
}

pub fn parse(input: &str) -> Result<Vec<Cell>, Error> {
    #[derive(Deserialize)]
    struct Notebook {
        nbformat: u32,
        cells: Vec<Cell>,
    }

    if input.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let mut book: Notebook = serde_json::from_str(input).map_err(|_| Error::Invalid)?;
    if book.nbformat != 4 {
        return Err(Error::Invalid);
    }
    // Bound native text layout separately from JSON (including long single lines).
    let mut bytes = 0;
    let mut lines = 0;
    for cell in &book.cells {
        bytes += cell.source.len();
        lines += cell.source.matches('\n').count() + 1;
        if bytes > 128 * 1024 || lines > 5_000 || book.cells.len() > 500 {
            return Err(Error::TooLarge);
        }
    }
    limit_outputs(&mut book.cells);
    Ok(book.cells)
}
