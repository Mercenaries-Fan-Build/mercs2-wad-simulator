//! The reviewed tables of function pointers (`data/function_tables.tsv`): a data range of an image that code is proven to
//! walk as a list of functions, so every non-null entry is a function start whatever its shape.
//!
//! Columns: `image` (an `images.tsv` id), `start` and `end` (`0x` addresses, a range of 4-byte slots, `end` exclusive), `label`,
//! `what` and `evidence` (the code that walks it). [`crate::reach`] makes each non-null entry a start and holds the range as one
//! data object (an address inside it that something else names does not split it); [`crate::slots`] lists every slot of it.

use crate::Error;

const HEADER: &str = "image\tstart\tend\tlabel\twhat\tevidence";

/// One row of `data/function_tables.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FunctionTable {
    pub image: String,
    pub start: u32,
    pub end: u32,
    pub label: String,
    pub what: String,
    pub evidence: String,
}

/// The tables compiled into this crate.
pub fn embedded() -> Result<Vec<FunctionTable>, Error> {
    parse(include_str!("../data/function_tables.tsv"))
}

/// The rows of `text`: the header must match; a row has six non-empty fields, a range of whole 4-byte slots, and no row of
/// the same image overlaps another.
pub fn parse(text: &str) -> Result<Vec<FunctionTable>, Error> {
    let mut lines = text.lines();
    if lines.next() != Some(HEADER) {
        return Err(Error::new(format!("function_tables.tsv: header is not {HEADER:?}")));
    }
    let mut out: Vec<FunctionTable> = Vec::new();
    for (i, l) in lines.enumerate() {
        let n = i + 2;
        let f = crate::table_row("function_tables.tsv", HEADER, n, l)?;
        let addr = |s: &str| {
            s.strip_prefix("0x").and_then(|h| u32::from_str_radix(h, 16).ok()).ok_or_else(|| Error::new(format!("function_tables.tsv line {n}: {s:?} is not a 0x address")))
        };
        let (start, end) = (addr(f[1])?, addr(f[2])?);
        if start >= end || !start.is_multiple_of(4) || !end.is_multiple_of(4) {
            return Err(Error::new(format!("function_tables.tsv line {n}: {start:#x}..{end:#x} is not a range of 4-byte slots")));
        }
        if let Some(o) = out.iter().find(|o| o.image == f[0] && start < o.end && o.start < end) {
            return Err(Error::new(format!("function_tables.tsv line {n}: overlaps the table {:#x}..{:#x} of {}", o.start, o.end, o.image)));
        }
        out.push(FunctionTable { image: f[0].to_string(), start, end, label: f[3].to_string(), what: f[4].to_string(), evidence: f[5].to_string() });
    }
    Ok(out)
}

/// The tables of image `id`, as `(start, end, label)`.
pub fn for_image(tables: &[FunctionTable], id: &str) -> Vec<(u32, u32, String)> {
    tables.iter().filter(|t| t.image == id).map(|t| (t.start, t.end, t.label.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_table_parses_and_names_the_initializer_list_of_each_pc_image() {
        let t = embedded().unwrap();
        for id in ["pc-v10", "pc-v11", "pc-v10-drmfree"] {
            assert_eq!(for_image(&t, id), vec![(0x00b0569c, 0x00b11aac, "static_init".to_string())], "{id}");
        }
        assert!(for_image(&t, "x360-retail").is_empty());
    }

    #[test]
    fn a_malformed_row_is_an_error() {
        let row = |s: &str, e: &str| format!("{HEADER}\npc-v10\t{s}\t{e}\tl\tw\te\n");
        assert!(parse(&row("0x1000", "0x2000")).is_ok());
        assert!(parse(&row("0x1002", "0x2000")).unwrap_err().to_string().contains("4-byte slots"));
        assert!(parse(&row("0x2000", "0x1000")).is_err());
        assert!(parse(&format!("{}pc-v10\t0x1800\t0x3000\tl\tw\te\n", row("0x1000", "0x2000"))).unwrap_err().to_string().contains("overlaps"));
        assert!(parse("image\n").is_err());
    }
}
