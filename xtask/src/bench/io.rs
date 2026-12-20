use std::{
    borrow::Cow,
    fs::File,
    io::{BufRead as _, BufReader, BufWriter, Read, Write},
    path::Path,
};

use flate2::{Compression, read::MultiGzDecoder, write::GzEncoder};
use serde_json::Value;
use snafu::{OptionExt as _, ensure};

use super::{DataError, InvalidSnafu};

pub(super) fn trim(text: &str) -> &str {
    text.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}')
}

pub(super) fn numeric_text(text: &str) -> f64 {
    let text = trim(text);
    if text.is_empty() {
        0.0
    } else {
        text.parse().unwrap_or(f64::NAN)
    }
}

pub(super) fn numeric_value(value: &Value) -> f64 {
    match value {
        Value::Null => 0.0,
        Value::Bool(flag) => f64::from(*flag),
        Value::String(text) => numeric_text(text),
        Value::Array(items) if items.is_empty() => 0.0,
        Value::Array(items) if items.len() == 1 => numeric_value(&items[0]),
        _ => value.as_f64().unwrap_or(f64::NAN),
    }
}

pub(super) fn decode_bytes(values: &[Value]) -> String {
    // Uint8Array truncates to an integer and keeps the low byte before UTF-8 decoding.
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "Modulo 256 is a byte, NaN converts to zero"
    )]
    let bytes: Vec<_> = values
        .iter()
        .map(|v| numeric_value(v).trunc().rem_euclid(256.0) as u8)
        .collect();
    String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes)).into_owned()
}

pub(super) fn gzip(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b".gz")
}

pub(super) fn lines(
    path: &Path,
    gzip: bool,
    mut visit: impl FnMut(&str) -> Result<(), DataError>,
) -> Result<(), DataError> {
    let file = File::open(path)?;
    let input: Box<dyn Read> = if gzip {
        Box::new(MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut reader = BufReader::with_capacity(65_536, input);
    let mut buffer = String::new();
    let mut first = true;
    while reader.read_line(&mut buffer)? != 0 {
        let mut line = buffer.as_str();
        if first {
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
            first = false;
            if line.is_empty() {
                break;
            }
        }
        if let Some(body) = line.strip_suffix('\n') {
            line = body.strip_suffix('\r').unwrap_or(body);
        }
        visit(line)?;
        buffer.clear();
    }
    Ok(())
}

pub(super) enum Csv {
    Plain(BufWriter<File>),
    // Boxed: the zlib-rs encoder state dwarfs a plain buffered file.
    Gzip(Box<BufWriter<GzEncoder<File>>>),
}

impl Csv {
    pub(super) fn open(path: &Path, header: &[&str]) -> Result<Self, DataError> {
        let file = File::create(path)?;
        let mut csv = if gzip(path) {
            Self::Gzip(Box::new(BufWriter::with_capacity(
                65_536,
                GzEncoder::new(file, Compression::default()),
            )))
        } else {
            Self::Plain(BufWriter::new(file))
        };
        csv.row(header)?;
        Ok(csv)
    }

    pub(super) fn row(&mut self, cells: &[&str]) -> Result<(), DataError> {
        let writer: &mut dyn Write = match self {
            Self::Plain(writer) => writer,
            Self::Gzip(writer) => &mut **writer,
        };
        for (index, cell) in cells.iter().enumerate() {
            if index != 0 {
                writer.write_all(b",")?;
            }
            if cell.contains([',', '"', '\r', '\n']) {
                write!(writer, "\"{}\"", cell.replace('"', "\"\""))?;
            } else {
                writer.write_all(cell.as_bytes())?;
            }
        }
        writer.write_all(b"\r\n")?;
        Ok(())
    }

    pub(super) fn finish(self) -> Result<(), DataError> {
        match self {
            Self::Plain(mut writer) => writer.flush()?,
            Self::Gzip(writer) => {
                (*writer)
                    .into_inner()
                    .map_err(std::io::IntoInnerError::into_error)?
                    .finish()?;
            }
        }
        Ok(())
    }
}

fn cells(line: &str) -> Result<Vec<Cow<'_, str>>, DataError> {
    if !line.contains('"') {
        return Ok(line.split(',').map(Cow::Borrowed).collect());
    }
    let mut result = Vec::new();
    let mut value = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.next_if_eq(&'"').is_some() => value.push('"'),
            '"' => quoted = !quoted,
            ',' if !quoted => result.push(Cow::Owned(std::mem::take(&mut value))),
            _ => value.push(ch),
        }
    }
    ensure!(
        !quoted,
        InvalidSnafu {
            reason: "Unexpected multiline CSV field"
        }
    );
    result.push(Cow::Owned(value));
    Ok(result)
}

pub(super) struct Row<'a> {
    names: &'a [String],
    values: &'a [Cow<'a, str>],
}

impl Row<'_> {
    pub(super) fn get(&self, name: &str) -> Result<&str, DataError> {
        let index = self
            .names
            .iter()
            .rposition(|key| key == name)
            .context(InvalidSnafu {
                reason: "Missing dataset CSV column",
            })?;
        Ok(&self.values[index])
    }

    pub(super) fn entries(&self) -> impl Iterator<Item = (&str, &str)> {
        self.names
            .iter()
            .zip(self.values)
            .map(|(name, value)| (name.as_str(), value.as_ref()))
    }
}

pub(super) fn rows(
    path: &Path,
    mut visit: impl FnMut(Row<'_>) -> Result<(), DataError>,
) -> Result<(), DataError> {
    let mut header: Option<Vec<String>> = None;
    lines(path, gzip(path), |line| {
        let values = cells(line)?;
        if let Some(names) = &header {
            ensure!(
                values.len() == names.len(),
                InvalidSnafu {
                    reason: "Invalid dataset CSV row"
                }
            );
            visit(Row {
                names,
                values: &values,
            })
        } else {
            header = Some(values.into_iter().map(Cow::into_owned).collect());
            Ok(())
        }
    })
}
