//! Reading the gate tables of `gate_data/n12_distance/`: tab-separated, `#` comment lines, a header
//! row, f32 values as eight hex digits of their bits, integers in decimal.

use std::collections::HashMap;

/// One table row, by column name.
pub struct Row {
    pub line: usize,
    fields: HashMap<String, String>,
}

impl Row {
    pub fn s(&self, col: &str) -> &str {
        self.fields.get(col).unwrap_or_else(|| panic!("line {}: no column {col}", self.line))
    }
    pub fn f(&self, col: &str) -> f32 {
        f32::from_bits(self.bits(col))
    }
    pub fn bits(&self, col: &str) -> u32 {
        let s = self.s(col);
        u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("line {}: {col} {s:?}: {e}", self.line))
    }
    pub fn i(&self, col: &str) -> i64 {
        let s = self.s(col);
        s.parse().unwrap_or_else(|e| panic!("line {}: {col} {s:?}: {e}", self.line))
    }
}

/// Every row of `gate_data/n12_distance/<name>`.
pub fn rows(name: &str) -> Vec<Row> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/n12_distance").join(name);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut lines = text.lines().enumerate().filter(|(_, l)| !l.starts_with('#') && !l.is_empty());
    let (_, header) = lines.next().unwrap_or_else(|| panic!("{}: no header", path.display()));
    let cols: Vec<&str> = header.split('\t').collect();
    let rows: Vec<Row> = lines
        .map(|(n, l)| {
            let vals: Vec<&str> = l.split('\t').collect();
            assert_eq!(vals.len(), cols.len(), "{} line {}: {} fields for {} columns", path.display(), n + 1, vals.len(), cols.len());
            Row { line: n + 1, fields: cols.iter().zip(vals).map(|(c, v)| (c.to_string(), v.to_string())).collect() }
        })
        .collect();
    assert!(!rows.is_empty(), "{}: no rows", path.display());
    rows
}
