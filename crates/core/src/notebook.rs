//! Source-only preview of local Jupyter notebooks. Ignore output payloads.
use std::{fmt, marker::PhantomData};

use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor, value::MapAccessDeserializer},
};

/// Check before copying the editor buffer, including unsaved changes.
pub const MAX_BYTES: usize = 2 * 1024 * 1024;
// Bound native text layout separately from JSON (including long single lines).
const MAX_CELLS: usize = 500;
const MAX_SOURCE_BYTES: usize = 128 * 1024;
const MAX_SOURCE_LINES: usize = 5_000;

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

/// A record that must be a JSON object: derived structs also accept arrays.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Fields<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Fields<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Self::Value, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        input.deserialize_map(Fields(PhantomData))
    }
}

pub fn parse(input: &str) -> Result<Vec<Cell>, Error> {
    #[derive(Deserialize)]
    struct Notebook {
        nbformat: u32,
        cells: Vec<Object<Cell>>,
    }

    if input.len() > MAX_BYTES {
        return Err(Error::TooLarge);
    }
    let Object(book): Object<Notebook> = serde_json::from_str(input).map_err(|_| Error::Invalid)?;
    if book.nbformat != 4 {
        return Err(Error::Invalid);
    }
    if book.cells.len() > MAX_CELLS {
        return Err(Error::TooLarge);
    }
    let cells: Vec<Cell> = book.cells.into_iter().map(|Object(cell)| cell).collect();
    let mut bytes = 0;
    let mut lines = 0;
    for cell in &cells {
        bytes += cell.source.len();
        // An empty cell still takes a line; a final break doesn't add one.
        lines += cell.source.lines().count().max(1);
        if bytes > MAX_SOURCE_BYTES || lines > MAX_SOURCE_LINES {
            return Err(Error::TooLarge);
        }
    }
    Ok(cells)
}
