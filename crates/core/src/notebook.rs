//! Source-only preview of local Jupyter notebooks. Ignore output payloads.
use serde::{Deserialize, Deserializer, de::IgnoredAny};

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
    #[serde(deserialize_with = "source")]
    pub source: String,
    pub execution_count: Option<u64>,
    #[serde(default)]
    outputs: Vec<IgnoredAny>,
}

impl Cell {
    pub fn has_outputs(&self) -> bool {
        !self.outputs.is_empty()
    }
}

fn source<'de, D: Deserializer<'de>>(input: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Source {
        Text(String),
        Parts(Vec<String>),
    }
    Ok(match Source::deserialize(input)? {
        Source::Text(text) => text,
        Source::Parts(parts) => parts.concat(),
    })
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
    let book: Notebook = serde_json::from_str(input).map_err(|_| Error::Invalid)?;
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
    Ok(book.cells)
}
