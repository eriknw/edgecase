//! Reading the entries of Matrix Market coordinate files

use pyo3::prelude::*;
use std::io::BufRead;

/// The entries of a Matrix Market coordinate file: the row and the column of each, counted
/// from 0 (as in SciPy), and its value if asked for (1.0 for an entry without one)
pub(crate) struct Entries {
    pub rows: Vec<i64>,
    pub cols: Vec<i64>,
    pub values: Option<Vec<f64>>,
}

/// A field of `path`'s line `line` as a number
fn parse<T: std::str::FromStr>(field: &[u8], line: usize, path: &str) -> PyResult<T> {
    std::str::from_utf8(field)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| {
            pyo3::exceptions::PyValueError::new_err(format!(
                "{} has an entry that isn't a number on line {}: {:?}",
                path,
                line,
                String::from_utf8_lossy(field)
            ))
        })
}

/// Read the entries of the Matrix Market file at `path`, with their values if `values`. After
/// the comments (lines starting with `%`) and blank lines, the first line is the size line
/// (rows, columns and entries), which is skipped; an integer-valued entry looks the same, so it
/// can't be told apart by its shape. Every later line with at least two fields is an entry, and
/// the value of a complex one is its real part.
pub(crate) fn read_entries(path: &str, values: bool) -> PyResult<Entries> {
    let file = std::fs::File::open(path)?;
    // Each entry takes at least 4 bytes ("1 1\n"), which bounds what a size line can reserve
    let most = file.metadata()?.len() as usize / 4;
    let mut reader = std::io::BufReader::with_capacity(1 << 20, file);
    let mut entries = Entries {
        rows: Vec::new(),
        cols: Vec::new(),
        values: values.then(Vec::new),
    };
    let mut buffer = Vec::new();
    let mut line = 0;
    let mut seen_size_line = false;
    loop {
        buffer.clear();
        if reader.read_until(b'\n', &mut buffer)? == 0 {
            break;
        }
        line += 1;
        let text = buffer.trim_ascii();
        if text.is_empty() || text[0] == b'%' {
            continue;
        }
        let mut fields = text
            .split(|b| b.is_ascii_whitespace())
            .filter(|field| !field.is_empty());
        if !seen_size_line {
            seen_size_line = true;
            if let Some(count) = fields
                .nth(2)
                .and_then(|f| parse::<usize>(f, line, path).ok())
            {
                let count = count.min(most);
                entries.rows.reserve_exact(count);
                entries.cols.reserve_exact(count);
                if let Some(values) = &mut entries.values {
                    values.reserve_exact(count);
                }
            }
            continue;
        }
        let (Some(row), Some(col)) = (fields.next(), fields.next()) else {
            continue;
        };
        for (field, list) in [(row, &mut entries.rows), (col, &mut entries.cols)] {
            let number: i64 = parse(field, line, path)?;
            list.push(number.saturating_sub(1));
        }
        if let Some(values) = &mut entries.values {
            values.push(match fields.next() {
                Some(field) => parse(field, line, path)?,
                None => 1.0,
            });
        }
    }
    Ok(entries)
}
