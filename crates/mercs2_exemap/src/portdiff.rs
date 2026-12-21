//! What a branch changes in the port index, for the merge check: the `stand-in` and `unported` sites
//! its tip has and its base has not, and the ones it removes. A site is its address, kind, file and
//! item (line numbers move), counted: a second site of the same four is an added one. A stand-in the
//! user accepted is a row of the accepted table (`va`, `file`, `why`).

use std::collections::{BTreeMap, BTreeSet};

use crate::portindex::Kind;
use crate::Error;

const INDEX_HEADER: &str = "va\tfunction\tclass\tkind\tcrate\tsite\titem";
const ACCEPTED_HEADER: &str = "va\tfile\twhy";

/// One row of a port index, its site split into file and line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub va: u32,
    /// The function column as written (`-` for a `data` row).
    pub function: String,
    pub class: String,
    pub kind: Kind,
    pub krate: String,
    pub file: String,
    pub line: usize,
    pub item: String,
}

fn va_of(table: &str, n: usize, field: &str) -> Result<u32, Error> {
    field
        .strip_prefix("0x")
        .and_then(|h| u32::from_str_radix(h, 16).ok())
        .ok_or_else(|| Error::new(format!("{table} line {n}: {field:?} is not a 0x address")))
}

/// A port index as `exemap port-index` writes it (`table` names it in errors).
pub fn parse(text: &str, table: &str) -> Result<Vec<Row>, Error> {
    let mut lines = text.lines().enumerate().skip_while(|(_, l)| l.starts_with('#'));
    match lines.next() {
        Some((_, l)) if l == INDEX_HEADER => {}
        other => {
            return Err(Error::new(format!(
                "{table}: the first line after the # lines is {:?}, not the port-index header",
                other.map(|(_, l)| l)
            )))
        }
    }
    let mut rows = Vec::new();
    for (i, line) in lines {
        let n = i + 1;
        let cells: Vec<&str> = line.split('\t').collect();
        let [va, function, class, kind, krate, site, item] = cells[..] else {
            return Err(Error::new(format!("{table} line {n}: {} fields, expected 7", cells.len())));
        };
        let kind = match kind {
            "cites" => Kind::Cites,
            "code" => Kind::Code,
            "stand-in" => Kind::StandIn,
            "unported" => Kind::Unported,
            other => return Err(Error::new(format!("{table} line {n}: kind {other:?} is not a port-index kind"))),
        };
        let (file, line_no) = site
            .rsplit_once(':')
            .and_then(|(f, l)| l.parse::<usize>().ok().map(|l| (f, l)))
            .ok_or_else(|| Error::new(format!("{table} line {n}: site {site:?} is not <file>:<line>")))?;
        rows.push(Row {
            va: va_of(table, n, va)?,
            function: function.to_string(),
            class: class.to_string(),
            kind,
            krate: krate.to_string(),
            file: file.to_string(),
            line: line_no,
            item: item.to_string(),
        });
    }
    Ok(rows)
}

/// The stand-ins the user accepted: (address, file).
pub fn parse_accepted(text: &str, table: &str) -> Result<BTreeSet<(u32, String)>, Error> {
    let mut out = BTreeSet::new();
    for (n, f) in crate::commented_table_rows(table, ACCEPTED_HEADER, text)? {
        if !out.insert((va_of(table, n, f[0])?, f[1].to_string())) {
            return Err(Error::new(format!("{table} line {n}: {} in {} is listed twice", f[0], f[1])));
        }
    }
    Ok(out)
}

/// One site the tip adds or removes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub added: bool,
    pub row: Row,
}

/// The `stand-in` and `unported` sites that differ: per (address, kind, file, item), as many of the
/// tip's rows as it has more than the base (added), or of the base's as the tip has fewer (removed).
pub fn diff(base: &[Row], tip: &[Row]) -> Vec<Change> {
    type Key<'r> = (u32, Kind, &'r str, &'r str);
    fn group(rows: &[Row]) -> BTreeMap<Key<'_>, Vec<&Row>> {
        let mut m: BTreeMap<Key<'_>, Vec<&Row>> = BTreeMap::new();
        for r in rows.iter().filter(|r| matches!(r.kind, Kind::StandIn | Kind::Unported)) {
            m.entry((r.va, r.kind, r.file.as_str(), r.item.as_str())).or_default().push(r);
        }
        m
    }
    let (b, t) = (group(base), group(tip));
    let mut out = Vec::new();
    for (key, rows) in &t {
        let had = b.get(key).map_or(0, Vec::len);
        out.extend(rows.iter().skip(had).map(|r| Change { added: true, row: (*r).clone() }));
    }
    for (key, rows) in &b {
        let has = t.get(key).map_or(0, Vec::len);
        out.extend(rows.iter().skip(has).map(|r| Change { added: false, row: (*r).clone() }));
    }
    out.sort_by(|x, y| (!x.added, x.row.kind, x.row.va, &x.row.file, x.row.line).cmp(&(!y.added, y.row.kind, y.row.va, &y.row.file, y.row.line)));
    out
}

/// Whether a change is a stand-in the tip adds that the user has not accepted.
pub fn refused(c: &Change, accepted: &BTreeSet<(u32, String)>) -> bool {
    c.added && c.row.kind == Kind::StandIn && !accepted.contains(&(c.row.va, c.row.file.clone()))
}

/// The TSV: one row per change; `verdict` is `refused`, `accepted` or `listed`.
pub fn to_tsv(changes: &[Change], accepted: &BTreeSet<(u32, String)>, base: &str, tip: &str) -> String {
    let mut s = format!("# port-diff base={base} tip={tip}\n");
    s.push_str("change\tverdict\tkind\tva\tfunction\tclass\tcrate\tsite\titem\n");
    for c in changes {
        let verdict = if refused(c, accepted) {
            "refused"
        } else if c.added && c.row.kind == Kind::StandIn {
            "accepted"
        } else {
            "listed"
        };
        let r = &c.row;
        s.push_str(&format!(
            "{}\t{verdict}\t{}\t0x{:08x}\t{}\t{}\t{}\t{}:{}\t{}\n",
            if c.added { "added" } else { "removed" },
            r.kind.as_str(),
            r.va,
            r.function,
            r.class,
            r.krate,
            r.file,
            r.line,
            if r.item.is_empty() { crate::NO_VALUE } else { &r.item }
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "# port-index image=pc-v10 crates=/a game_crates=1 files=2\n\
va\tfunction\tclass\tkind\tcrate\tsite\titem\n\
0x00538c00\t0x00538c00\tfunction\tcites\tmercs2_engine\tmercs2_engine/src/gameplay.rs:852\tpost_controls\n\
0x00538c10\t0x00538c00\tinside\tunported\tmercs2_engine\tmercs2_engine/src/gameplay.rs:900\tpost_controls\n\
0x00548fc0\t0x00548fc0\tfunction\tstand-in\tmercs2_ai\tmercs2_ai/src/actions.rs:10\tFight::run\n\
0x00548f70\t-\tdata\tcode\tmercs2_ai\tmercs2_ai/src/actions.rs:101\t\n";

    // The same sites twelve lines lower, the old stand-in gone, one more unported site of an
    // address already unported there, and two new stand-ins.
    const TIP: &str = "# port-index image=pc-v10 crates=/b game_crates=1 files=2\n\
va\tfunction\tclass\tkind\tcrate\tsite\titem\n\
0x00538c00\t0x00538c00\tfunction\tcites\tmercs2_engine\tmercs2_engine/src/gameplay.rs:864\tpost_controls\n\
0x00538c10\t0x00538c00\tinside\tunported\tmercs2_engine\tmercs2_engine/src/gameplay.rs:912\tpost_controls\n\
0x00538c10\t0x00538c00\tinside\tunported\tmercs2_engine\tmercs2_engine/src/gameplay.rs:930\tpost_controls\n\
0x005a41a8\t0x005a41a0\tinside\tstand-in\tmercs2_engine\tmercs2_engine/src/script_host.rs:40\t\n\
0x00535cc0\t0x00535cc0\tfunction\tstand-in\tmercs2_engine\tmercs2_engine/src/riding.rs:7\tseat\n\
0x00548f70\t-\tdata\tcode\tmercs2_ai\tmercs2_ai/src/actions.rs:101\t\n";

    #[test]
    fn a_moved_line_is_no_change_and_each_new_site_is_one() {
        let (base, tip) = (parse(BASE, "base").unwrap(), parse(TIP, "tip").unwrap());
        assert_eq!(base[3].item, "");
        assert_eq!((base[1].file.as_str(), base[1].line), ("mercs2_engine/src/gameplay.rs", 900));
        let got: Vec<(bool, Kind, u32, usize)> = diff(&base, &tip).into_iter().map(|c| (c.added, c.row.kind, c.row.va, c.row.line)).collect();
        assert_eq!(
            got,
            vec![
                (true, Kind::StandIn, 0x535CC0, 7),
                (true, Kind::StandIn, 0x5A41A8, 40),
                (true, Kind::Unported, 0x538C10, 930),
                (false, Kind::StandIn, 0x548FC0, 10),
            ]
        );
        assert!(diff(&base, &base).is_empty());
    }

    #[test]
    fn only_an_added_stand_in_the_user_did_not_accept_is_refused() {
        let (base, tip) = (parse(BASE, "base").unwrap(), parse(TIP, "tip").unwrap());
        let changes = diff(&base, &tip);
        let accepted = parse_accepted(
            "# the user's words, with the date\nva\tfile\twhy\n0x00535cc0\tmercs2_engine/src/riding.rs\tuser 2026-12-18: the cable need not be drawn\n",
            "accepted",
        )
        .unwrap();
        let refused_vas: Vec<u32> = changes.iter().filter(|c| refused(c, &accepted)).map(|c| c.row.va).collect();
        assert_eq!(refused_vas, [0x5A41A8]);
        let none = BTreeSet::new();
        assert_eq!(changes.iter().filter(|c| refused(c, &none)).count(), 2);
        let tsv = to_tsv(&changes, &accepted, "b.tsv", "t.tsv");
        let lines: Vec<&str> = tsv.lines().collect();
        assert_eq!(lines[0], "# port-diff base=b.tsv tip=t.tsv");
        assert_eq!(lines[2], "added\taccepted\tstand-in\t0x00535cc0\t0x00535cc0\tfunction\tmercs2_engine\tmercs2_engine/src/riding.rs:7\tseat");
        assert_eq!(lines[3], "added\trefused\tstand-in\t0x005a41a8\t0x005a41a0\tinside\tmercs2_engine\tmercs2_engine/src/script_host.rs:40\t-");
        assert_eq!(lines[4], "added\tlisted\tunported\t0x00538c10\t0x00538c00\tinside\tmercs2_engine\tmercs2_engine/src/gameplay.rs:930\tpost_controls");
        assert_eq!(lines[5], "removed\tlisted\tstand-in\t0x00548fc0\t0x00548fc0\tfunction\tmercs2_ai\tmercs2_ai/src/actions.rs:10\tFight::run");
        assert_eq!(lines.len(), 6);
    }

    #[test]
    fn a_table_that_is_not_one_is_an_error() {
        assert!(parse("va\tfunction\n", "x").is_err());
        assert!(parse(&BASE.replace("stand-in", "standin"), "x").is_err());
        assert!(parse(&BASE.replace("actions.rs:10", "actions.rs"), "x").is_err());
        assert!(parse_accepted("va\tfile\twhy\n0x00535cc0\ta.rs\t\n", "x").is_err());
        assert!(parse_accepted("va\tfile\twhy\n0x00535cc0\ta.rs\tw\n0x00535cc0\ta.rs\tw\n", "x").is_err());
    }
}
