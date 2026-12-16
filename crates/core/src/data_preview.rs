//! Read-only previews with bounded output, even when the file is many GB.
use crate::{platform, progress::Progress, Code, Error, Result};
use parquet::file::reader::{FileReader, SerializedFileReader};
use serde::Serialize;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const SAMPLE_BYTES: u64 = 4 << 20;
const TAIL_BYTES: u64 = 256 << 10;
const SAMPLE_ROWS: usize = 50;
const MAX_COLUMNS: usize = 128;
const CELL_CHARS: usize = 200;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Sample {
    columns: Vec<String>,
    types: Vec<String>,
    rows: Vec<Vec<String>>,
    total_rows: Option<i64>,
    limited: bool,
    /// What the text was read as, by WHATWG name, or `system` for the
    /// Windows code page. Empty for Parquet.
    encoding: String,
}

fn format_error(err: impl std::fmt::Display) -> Error {
    Error::new(Code::Io, err.to_string())
}

fn cell(value: &str) -> String {
    match value.char_indices().nth(CELL_CHARS) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}

/// The first rows, read in an `encoding` the user chose by a WHATWG label, or
/// else in the one the text looks to be in.
pub fn sample(path: &Path, encoding: Option<&str>, progress: &Progress) -> Result<Sample> {
    let mut file = platform::open_present(path)?;
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if extension == "parquet" {
        return parquet(file, progress);
    }
    let mut raw = Vec::new();
    file.by_ref().take(SAMPLE_BYTES + 1).read_to_end(&mut raw)?;
    progress.check()?;
    let limited = raw.len() as u64 > SAMPLE_BYTES;
    raw.truncate(SAMPLE_BYTES as usize);
    let (decoded, label) = match encoding {
        Some(label) => crate::text::decode_as(&raw, limited, label),
        None => crate::text::detect(&raw, limited),
    }
    .ok_or(Code::Unsupported)?;
    let sample = match extension.as_str() {
        "csv" => delimited(&decoded, b',', limited, progress),
        "tsv" => delimited(&decoded, b'\t', limited, progress),
        "jsonl" | "ndjson" => json_lines(&decoded, limited, progress),
        _ => Err(Code::Unsupported.into()),
    }?;
    Ok(Sample { encoding: label.to_owned(), ..sample })
}

/// Count records through fixed-size buffers. A quoted CSV field may span
/// both multiple physical lines and multiple read buffers.
pub fn count_rows(path: &Path, progress: &Progress) -> Result<u64> {
    use csv_core::ReadRecordResult::{End, Record};
    let input = platform::open_present(path)?;
    let len = input.metadata()?.len();
    let decoded = encoding_rs_io::DecodeReaderBytesBuilder::new()
        .utf8_passthru(true)
        .build(input.take(len));
    let mut reader = BufReader::with_capacity(64 << 10, decoded);
    let mut rows = 0;
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match extension.as_str() {
        "csv" | "tsv" => {
            let delimiter = if extension == "tsv" { b'\t' } else { b',' };
            let mut csv = csv_core::ReaderBuilder::new().delimiter(delimiter).build();
            let mut values = [0; 8192];
            let mut fields = [0; 128];
            loop {
                progress.check()?;
                let (result, read, _, _) =
                    csv.read_record(reader.fill_buf()?, &mut values, &mut fields);
                reader.consume(read);
                if result == End {
                    break;
                }
                rows += u64::from(result == Record);
            }
            // The preview uses the first record for column headers.
            Ok(rows.saturating_sub(1))
        }
        "jsonl" | "ndjson" => {
            let mut record = false;
            loop {
                progress.check()?;
                let chunk = reader.fill_buf()?;
                if chunk.is_empty() {
                    break;
                }
                for &byte in chunk {
                    if byte == b'\n' {
                        rows += u64::from(record);
                        record = false;
                    } else if !byte.is_ascii_whitespace() {
                        record = true;
                    }
                }
                let read = chunk.len();
                reader.consume(read);
            }
            Ok(rows + u64::from(record))
        }
        _ => Err(Code::Unsupported.into()),
    }
}

fn delimited(text: &str, separator: u8, limited: bool, progress: &Progress) -> Result<Sample> {
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(separator)
        .has_headers(false)
        .flexible(true)
        .from_reader(text.as_bytes());
    let mut record = csv::StringRecord::new();
    let have_header = reader.read_record(&mut record).map_err(format_error)?;
    let complete_header = have_header && (!limited || reader.position().byte() < text.len() as u64);
    let mut columns = if complete_header {
        record
            .iter()
            .take(MAX_COLUMNS)
            .map(cell)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut rows = Vec::new();
    let mut clipped = !complete_header && have_header || record.len() > MAX_COLUMNS;
    while complete_header && reader.read_record(&mut record).map_err(format_error)? {
        progress.check()?;
        if rows.len() == SAMPLE_ROWS || (limited && reader.position().byte() >= text.len() as u64) {
            clipped = true;
            break;
        }
        clipped |= record.len() > MAX_COLUMNS;
        while columns.len() < record.len().min(MAX_COLUMNS) {
            columns.push((columns.len() + 1).to_string());
        }
        rows.push(record.iter().take(MAX_COLUMNS).map(cell).collect());
    }
    Ok(Sample {
        columns,
        types: Vec::new(),
        rows,
        total_rows: None,
        limited: limited || clipped,
        encoding: String::new(),
    })
}

fn json_lines(text: &str, limited: bool, progress: &Progress) -> Result<Sample> {
    let text = if limited {
        text.rsplit_once('\n').map_or("", |(complete, _)| complete)
    } else {
        text
    };
    let mut columns = Vec::new();
    let mut records = Vec::new();
    let mut clipped = limited;
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        progress.check()?;
        if records.len() == SAMPLE_ROWS {
            clipped = true;
            break;
        }
        let value: serde_json::Value = serde_json::from_str(line).map_err(format_error)?;
        let object = match value {
            serde_json::Value::Object(object) => object,
            value => [("$".into(), value)].into_iter().collect(),
        };
        for key in object.keys() {
            if !columns.contains(key) {
                if columns.len() == MAX_COLUMNS {
                    clipped = true;
                    break;
                }
                columns.push(key.clone());
            }
        }
        records.push(object);
    }
    let rows = records
        .iter()
        .map(|object| {
            columns
                .iter()
                .map(|key| {
                    object
                        .get(key)
                        .map_or_else(String::new, |value| match value.as_str() {
                            Some(text) => cell(text),
                            None => cell(&value.to_string()),
                        })
                })
                .collect()
        })
        .collect();
    Ok(Sample {
        columns: columns.iter().map(|name| cell(name)).collect(),
        types: Vec::new(),
        rows,
        total_rows: None,
        limited: clipped,
        encoding: String::new(),
    })
}

fn parquet(mut file: File, progress: &Progress) -> Result<Sample> {
    let mut footer = [0; 8];
    let len = file.seek(SeekFrom::End(0))?;
    if len < 12 {
        return Err(Code::Unsupported.into());
    }
    file.seek(SeekFrom::End(-8))?;
    file.read_exact(&mut footer)?;
    if &footer[4..] != b"PAR1" {
        return Err(Code::Unsupported.into());
    }
    let metadata_bytes = u32::from_le_bytes(footer[..4].try_into().unwrap());
    if metadata_bytes > 16 << 20 {
        return Err(Code::TooLarge.into());
    }
    let reader = SerializedFileReader::new(file).map_err(format_error)?;
    let metadata = reader.metadata().file_metadata();
    let schema = metadata.schema_descr();
    let fields = schema.root_schema().get_fields();
    let columns = fields
        .iter()
        .take(MAX_COLUMNS)
        .map(|field| cell(field.name()))
        .collect();
    let types = fields
        .iter()
        .take(MAX_COLUMNS)
        .map(|field| {
            if field.is_primitive() {
                format!("{:?}", field.get_basic_info().logical_type_ref())
                    .strip_prefix("Some(")
                    .and_then(|value| value.strip_suffix(')'))
                    .map_or_else(|| format!("{:?}", field.get_physical_type()), str::to_owned)
            } else {
                field
                    .get_basic_info()
                    .logical_type_ref()
                    .map_or_else(|| "group".to_owned(), |value| format!("{value:?}"))
            }
        })
        .collect();
    let mut rows = Vec::new();
    // Extremely wide schemas still get a schema preview without opening every column.
    if schema.num_columns() <= MAX_COLUMNS {
        for row in reader
            .get_row_iter(None)
            .map_err(format_error)?
            .take(SAMPLE_ROWS)
        {
            progress.check()?;
            rows.push(
                row.map_err(format_error)?
                    .get_column_iter()
                    .map(|(_, value)| cell(&value.to_string()))
                    .collect(),
            );
        }
    }
    Ok(Sample {
        columns,
        types,
        total_rows: Some(metadata.num_rows()),
        limited: metadata.num_rows() > rows.len() as i64 || fields.len() > MAX_COLUMNS,
        rows,
        encoding: String::new(),
    })
}

pub fn tail(path: &Path) -> Result<String> {
    let mut file = platform::open_present(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(TAIL_BYTES);
    if start > 0 {
        let mut bom = [0; 2];
        file.read_exact(&mut bom)?;
        let utf16 = match bom {
            [0xff, 0xfe] => Some(encoding_rs::UTF_16LE),
            [0xfe, 0xff] => Some(encoding_rs::UTF_16BE),
            _ => None,
        };
        if let Some(encoding) = utf16 {
            file.seek(SeekFrom::Start((start & !1).saturating_sub(2).max(2)))?;
            let mut raw = Vec::new();
            file.take(TAIL_BYTES + 4).read_to_end(&mut raw)?;
            let (text, _) = encoding.decode_without_bom_handling(&raw);
            return Ok(text
                .split_once('\n')
                .map(|(_, rest)| rest)
                .filter(|rest| !rest.is_empty())
                .map_or_else(|| text.clone().into_owned(), str::to_owned));
        }
    }
    file.seek(SeekFrom::Start(start.saturating_sub(u64::from(start > 0))))?;
    let mut raw = Vec::new();
    file.take(TAIL_BYTES + 1).read_to_end(&mut raw)?;
    let bytes = if start > 0 {
        raw.iter()
            .position(|&byte| byte == b'\n')
            .filter(|&index| index + 1 < raw.len())
            .map_or_else(
                || raw.get(1..).unwrap_or_default(),
                |index| &raw[index + 1..],
            )
    } else {
        &raw
    };
    Ok(crate::text::decode(bytes, false)
        .unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogMatches {
    lines: Vec<(u64, String)>,
    limited: bool,
}

pub fn search_log(path: &Path, query: &str, progress: &Progress) -> Result<LogMatches> {
    if query.is_empty() || query.len() > 1024 {
        return Err(Code::InvalidName.into());
    }
    let file = platform::open_present(path)?;
    let len = file.metadata()?.len();
    progress.expect(len);
    let decoded = encoding_rs_io::DecodeReaderBytesBuilder::new()
        .utf8_passthru(true)
        .build(file.take(len));
    let mut reader = BufReader::new(decoded);
    let mut raw = Vec::new();
    let mut overlap = Vec::new();
    let mut number = 1;
    let mut matched_line = false;
    let mut lines = Vec::new();
    loop {
        progress.check()?;
        raw.clear();
        let read = (&mut reader).take(TAIL_BYTES).read_until(b'\n', &mut raw)?;
        if read == 0 {
            break;
        }
        progress.copied(read as u64);
        overlap.extend_from_slice(&raw);
        let text = crate::text::decode(&overlap, false)
            .unwrap_or_else(|| String::from_utf8_lossy(&overlap).into_owned());
        if let Some(index) = (!matched_line).then(|| text.find(query)).flatten() {
            if lines.len() == 200 {
                return Ok(LogMatches {
                    lines,
                    limited: true,
                });
            }
            let start = text[..index]
                .char_indices()
                .rev()
                .nth(60)
                .map_or(0, |(i, _)| i);
            lines.push((number, cell(text[start..].trim_end_matches(['\r', '\n']))));
            matched_line = true;
        }
        if raw.ends_with(b"\n") {
            number += 1;
            matched_line = false;
            overlap.clear();
        } else {
            overlap.drain(..overlap.len().saturating_sub(query.len().saturating_mul(4)));
        }
    }
    Ok(LogMatches {
        lines,
        limited: false,
    })
}
