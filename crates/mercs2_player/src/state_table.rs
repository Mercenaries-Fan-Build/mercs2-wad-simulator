//! The `HumanStateTable` (asset type `0xECE70371`) as the game holds it, and the HumanStateMachine's pointers into it:
//! the stance and action records the AINF handler builds from the shipped chunks, and the human's `+0x0C` / `+0x18` /
//! `+0x1C` (the table, the current stance record, the current action record).
//!
//! **The container** is a UCFX tree: each 20-byte row is `[tag, offset, size, next, descendants]`; a row's first child
//! is the next row when `descendants` is not 0, and its next sibling is `descendants + 1` rows on when `next` is not 0
//! (the AINF handler's walk, `0x0068C79C` / `0x0068CB30`); a group row has no body (offset `0xFFFFFFFF`, size 0). The
//! top level: `INFO` (`[u16][u16 stance count]`), then one `stns` group per stance, holding its `SINF`
//! (`[name\0][u16 action count]`) and one `actn` group per action, holding its `AINF` and its `TRNS` rows: `0x0068C770`
//! runs on an `actn` row.
//!
//! **An action record** (`0x28` bytes, built by `0x0068C770`, `ret 8`, from the `cmp eax, 'AINF'` at `0x0068C7DE`):
//! `+0x08` the transition count (the chunk's u16, `0x0068C86E`), `+0x18` the name's hash, and the six flag strings
//! (`0x00825DC0` reads each, up to `0x100` bytes; `0x0068C840`.. hash them as `FUN_00824270` does, an empty string
//! hashing to 0): `+0x1C` flag 1 is `TRUE` (`0x1E5208DD`), `+0x1D` / `+0x1E` / `+0x1F` / `+0x20` flags 2..5 are `TRUE`,
//! `+0x21` flag 1 is `TRUE` or `MOVEONLY` (`0xD955094C`), `+0x24` flag 6's hash (the ragdoll mode). Any other string
//! (`FALSE`, the shipped typo `FASLE`) is 0.
//!
//! **A TRNS record** (`0x10` bytes, one per TRNS chunk after the AINF, built through `0x0068CB80`, a SecuROM slot, into
//! the action record's `+0x14` array in the chunks' order, with `+0x00` the pointer array sorted ascending by event; gate
//! G32): `+0x00` the hash of the chunk's first string (the event), `+0x04` its second (the stance), `+0x08` its third
//! (the action), `+0x0C` 0 in every record of both captures. Each shipped TRNS chunk holds seven strings, the last four
//! empty; a chunk whose last four are not empty is refused, their reading in the moved builder not being read. The
//! event lookup `0x0068D1E0` (`jmp [0x02458AD0]`, `ecx` the action record, the event the argument, `ret 4`) answers the
//! record whose event is the argument's ([`ActionRecord::transition`]); a table where one action names an event twice
//! would make the moved search's order matter, and is refused.
//!
//! **A stance record** (`0x1C` bytes): `+0x08` its action count, `+0x10` its action records in the chunks' order,
//! `+0x18` the name's hash. The table holds its stance records in the chunks' order (`+0x28`, count `+0x20`), and
//! each holder a pointer array sorted ascending by name hash (gate G32: both captures).
//!
//! **The lookup** the HumanStateMachine setter `0x0068CC00` makes (`0x0068D270`, a SecuROM slot) answers the
//! records named `(stance, action)`. Its search runs in moved code; a table whose names repeat within one level
//! would make the order it takes matter, and such a table is refused ([`HumanStateTable::parse`]): the shipped one
//! has none.
//!
//! Gate G32 (`mercs2_engine/tests/state_records_retail.rs`): every record parsed from the shipped table equals, field
//! for field, the record the game built, read from the hero's table in both captures.

use std::sync::Arc;

use mercs2_formats::hash::pandemic_hash_m2_bytes;

/// `pandemic_hash_m2("TRUE")`, the flag value `0x0068C8C5` and its four neighbours compare against.
pub const FLAG_TRUE: u32 = 0x1E52_08DD;
/// `pandemic_hash_m2("MOVEONLY")`, the second value flag 1 sets `+0x21` for (`0x0068C8D4`).
pub const FLAG_MOVEONLY: u32 = 0xD955_094C;
/// The asset type of the table (`0x00667D26`).
pub const TYPE_HUMAN_STATE_TABLE: u32 = 0xECE7_0371;
/// `0x00825DC0`'s buffer (`push 0x100` at each call).
const STRING_BUFFER: usize = 0x100;

/// One TRNS record (`0x10` bytes): where an event takes a human in this action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    /// `+0x00`: the event's name hash.
    pub event: u32,
    /// `+0x04`: the stance it goes to.
    pub stance: u32,
    /// `+0x08`: the action it goes to.
    pub action: u32,
}

/// One action record (`0x28` bytes) as `0x0068C770` builds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRecord {
    /// `+0x18`: the action's name hash.
    pub name: u32,
    /// `+0x08`: the number of TRNS records.
    pub transitions: u16,
    /// `+0x14`: the TRNS records, in the chunks' order.
    pub trns: Vec<Transition>,
    /// `+0x1C`..`+0x20`: flags 1..5 equal `TRUE`.
    pub flags: [bool; 5],
    /// `+0x21`: flag 1 equals `TRUE` or `MOVEONLY`.
    pub flag_21: bool,
    /// `+0x24`: flag 6's hash.
    pub ragdoll: u32,
}

impl ActionRecord {
    /// The byte at `+0x1C + k` for `k` in `0..6` (`+0x21` at 5), as the game's readers take it.
    pub fn byte(&self, offset: u32) -> Result<u8, String> {
        match offset {
            0x1C..=0x20 => Ok(u8::from(self.flags[(offset - 0x1C) as usize])),
            0x21 => Ok(u8::from(self.flag_21)),
            o => Err(format!("action record +0x{o:X} is not a flag byte")),
        }
    }

    /// The event lookup `0x0068D1E0` on this record: the TRNS record whose event is `event`, `None` when there is none.
    pub fn transition(&self, event: u32) -> Option<&Transition> {
        self.trns.iter().find(|t| t.event == event)
    }
}

/// One stance record (`0x1C` bytes).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StanceRecord {
    /// `+0x18`: the stance's name hash.
    pub name: u32,
    /// `+0x10`, count `+0x08`: the action records, in the chunks' order.
    pub actions: Vec<ActionRecord>,
}

/// The HumanStateTable: its stance records in the chunks' order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HumanStateTable {
    pub stances: Vec<StanceRecord>,
}

/// Where a record sits: the stance's index in [`HumanStateTable::stances`] and the action's in its
/// [`StanceRecord::actions`]. Stands for the game's pointers `+0x18` / `+0x1C`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecordAt {
    pub stance: usize,
    pub action: usize,
}

struct Row<'a> {
    tag: [u8; 4],
    body: &'a [u8],
    next: u32,
    descendants: u32,
}

fn u32_at(b: &[u8], o: usize) -> Result<u32, String> {
    b.get(o..o + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or_else(|| format!("HumanStateTable: a word at +0x{o:X} runs past the container"))
}

fn rows(c: &[u8]) -> Result<Vec<Row<'_>>, String> {
    if c.get(0..4) != Some(b"UCFX") {
        return Err("HumanStateTable: not a UCFX container".into());
    }
    let data = u32_at(c, 4)? as usize;
    let n = u32_at(c, 16)? as usize;
    (0..n)
        .map(|k| {
            let r = 20 + 20 * k;
            let tag: [u8; 4] = c.get(r..r + 4).ok_or("HumanStateTable: the rows run past the container")?.try_into().expect("4 bytes");
            let (off, size) = (u32_at(c, r + 4)?, u32_at(c, r + 8)? as usize);
            // A group row (`stns`, `actn`) has no body: offset 0xFFFFFFFF, size 0.
            let body = if off == u32::MAX && size == 0 {
                &c[0..0]
            } else {
                c.get(data + off as usize..data + off as usize + size)
                    .ok_or_else(|| format!("HumanStateTable: row {k} ({}) runs past the container", String::from_utf8_lossy(&tag)))?
            };
            Ok(Row { tag, body, next: u32_at(c, r + 12)?, descendants: u32_at(c, r + 16)? })
        })
        .collect()
}

/// The children of row `i` (`0x0068C79C`..`0x0068C7A2` and `0x0068CB25`..`0x0068CB3C`): a first child when its
/// descendant count is not 0, then each next sibling while the row's `next` is not 0.
fn children(rows: &[Row<'_>], i: usize) -> Result<Vec<usize>, String> {
    let mut out = Vec::new();
    if rows[i].descendants == 0 {
        return Ok(out);
    }
    let end = i + rows[i].descendants as usize;
    let mut k = i + 1;
    loop {
        if k > end || k >= rows.len() {
            return Err(format!("HumanStateTable: row {i}'s children run past its {} descendants", rows[i].descendants));
        }
        out.push(k);
        if rows[k].next == 0 {
            return Ok(out);
        }
        k += rows[k].descendants as usize + 1;
    }
}

/// `0x00825DC0(buf, 0x100)` then the inline hash: the string at `p` and the position past its terminator. A string
/// with no terminator in the body, or one the buffer could not hold, is an error.
fn string(body: &[u8], p: usize) -> Result<(u32, usize), String> {
    let rest = body.get(p..).ok_or("HumanStateTable: a string starts past its chunk")?;
    let len = rest.iter().position(|&b| b == 0).ok_or("HumanStateTable: a string runs past its chunk")?;
    if len >= STRING_BUFFER {
        return Err(format!("HumanStateTable: a string of {len} bytes, which 0x00825DC0's buffer of 0x100 does not hold"));
    }
    Ok((pandemic_hash_m2_bytes(&rest[..len]), p + len + 1))
}

/// `0x0068C770`'s AINF arm on one AINF body.
fn action(body: &[u8]) -> Result<ActionRecord, String> {
    let (name, p) = string(body, 0)?;
    let transitions = body.get(p..p + 2).map(|s| u16::from_le_bytes([s[0], s[1]])).ok_or("HumanStateTable: an AINF has no transition count")?;
    let mut p = p + 2;
    let mut h = [0u32; 6];
    for v in &mut h {
        (*v, p) = string(body, p)?;
    }
    if p != body.len() {
        return Err(format!("HumanStateTable: AINF 0x{name:08X} has {} bytes past its six flags", body.len() - p));
    }
    Ok(ActionRecord {
        name,
        transitions,
        trns: Vec::new(),
        flags: [h[0] == FLAG_TRUE, h[1] == FLAG_TRUE, h[2] == FLAG_TRUE, h[3] == FLAG_TRUE, h[4] == FLAG_TRUE],
        flag_21: h[0] == FLAG_TRUE || h[0] == FLAG_MOVEONLY,
        ragdoll: h[5],
    })
}

/// One TRNS body: seven strings, the event, the stance and the action, then four that must be empty.
fn transition(body: &[u8]) -> Result<Transition, String> {
    let mut h = [0u32; 7];
    let mut p = 0;
    for v in &mut h {
        (*v, p) = string(body, p)?;
    }
    if p != body.len() {
        return Err(format!("HumanStateTable: TRNS 0x{:08X} has {} bytes past its seven strings", h[0], body.len() - p));
    }
    if h[3..].iter().any(|&w| w != 0) {
        return Err(format!("HumanStateTable: TRNS 0x{:08X}'s strings 4..7 are not empty; the builder's reading of them (0x0068CB80, moved code) is not read", h[0]));
    }
    Ok(Transition { event: h[0], stance: h[1], action: h[2] })
}

impl HumanStateTable {
    /// Read the container. Errors: a row shape other than the module docs', a declared count other than the rows', or a
    /// name repeated among the stances or among one stance's actions.
    pub fn parse(c: &[u8]) -> Result<HumanStateTable, String> {
        let rows = rows(c)?;
        if rows.is_empty() {
            return Err("HumanStateTable: no rows".into());
        }
        let mut top = vec![0usize];
        while rows[*top.last().expect("one")].next != 0 {
            let k = top.last().expect("one") + rows[*top.last().expect("one")].descendants as usize + 1;
            if k >= rows.len() {
                return Err("HumanStateTable: the top level runs past the rows".into());
            }
            top.push(k);
        }
        let info = &rows[top[0]];
        if &info.tag != b"INFO" || info.body.len() != 4 {
            return Err("HumanStateTable: the first row is not a 4-byte INFO".into());
        }
        let declared = u16::from_le_bytes([info.body[2], info.body[3]]) as usize;
        let tag = |i: usize| String::from_utf8_lossy(&rows[i].tag).into_owned();
        let mut stances = Vec::new();
        for &g in &top[1..] {
            if &rows[g].tag != b"stns" {
                return Err(format!("HumanStateTable: top-level row {g} is {}, not stns", tag(g)));
            }
            let kids = children(&rows, g)?;
            let Some((&s, acts)) = kids.split_first().filter(|(&s, _)| &rows[s].tag == b"SINF") else {
                return Err(format!("HumanStateTable: stns row {g} does not open with a SINF"));
            };
            let (name, p) = string(rows[s].body, 0)?;
            let count = rows[s].body.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as usize).ok_or("HumanStateTable: a SINF has no action count")?;
            let mut actions = Vec::new();
            for &a in acts {
                if &rows[a].tag != b"actn" {
                    return Err(format!("HumanStateTable: stance 0x{name:08X}'s row {a} is {}, not actn", tag(a)));
                }
                // 0x0068C770 on the actn row: its AINF builds the record, each TRNS after it one transition.
                let kids = children(&rows, a)?;
                let Some((&f, trns)) = kids.split_first().filter(|(&f, _)| &rows[f].tag == b"AINF") else {
                    return Err(format!("HumanStateTable: actn row {a} does not open with an AINF"));
                };
                let mut rec = action(rows[f].body)?;
                if trns.len() != usize::from(rec.transitions) || trns.iter().any(|&t| &rows[t].tag != b"TRNS") {
                    return Err(format!("HumanStateTable: action 0x{:08X} declares {} TRNS and its actn has {} more rows", rec.name, rec.transitions, trns.len()));
                }
                for &t in trns {
                    let t = transition(rows[t].body)?;
                    if rec.trns.iter().any(|x| x.event == t.event) {
                        return Err(format!("HumanStateTable: action 0x{:08X} names event 0x{:08X} twice", rec.name, t.event));
                    }
                    rec.trns.push(t);
                }
                if actions.iter().any(|x: &ActionRecord| x.name == rec.name) {
                    return Err(format!("HumanStateTable: stance 0x{name:08X} names action 0x{:08X} twice", rec.name));
                }
                actions.push(rec);
            }
            if actions.len() != count {
                return Err(format!("HumanStateTable: stance 0x{name:08X} declares {count} actions and has {}", actions.len()));
            }
            if stances.iter().any(|x: &StanceRecord| x.name == name) {
                return Err(format!("HumanStateTable: stance 0x{name:08X} twice"));
            }
            stances.push(StanceRecord { name, actions });
        }
        if stances.len() != declared {
            return Err(format!("HumanStateTable: INFO declares {declared} stances and the table has {}", stances.len()));
        }
        Ok(HumanStateTable { stances })
    }

    /// The lookup `0x0068D270` the setter makes: the records named `stance` and `action`, `None` when either is absent.
    pub fn find(&self, stance: u32, action: u32) -> Option<RecordAt> {
        let s = self.stances.iter().position(|r| r.name == stance)?;
        let a = self.stances[s].actions.iter().position(|r| r.name == action)?;
        Some(RecordAt { stance: s, action: a })
    }

    /// The action record at `at`.
    pub fn action(&self, at: RecordAt) -> Option<&ActionRecord> {
        self.stances.get(at.stance)?.actions.get(at.action)
    }
}

/// The HumanStateMachine human's table and record pointers: `+0x0C` the table, `+0x18` / `+0x1C` the current stance
/// and action records (null: `None`). Its stance and action hashes (`+0x04` / `+0x08`) are [`mercs2_core::HumanState`]'s.
///
/// Shared seam with the animation stream: the setter `0x0068CC00` writes `+0x18` / `+0x1C` on its success path
/// (`0x031C00D3` / `0x031C00D6`) through [`HsmRecords::set_records`], and the event handler `0x02475180` from a TRNS
/// record (`mercs2_engine::spawn::hsm_event`).
#[derive(Clone, Debug, Default)]
pub struct HsmRecords {
    /// `+0x0C`: the table the HumanAnimationSystem complete installed (`0x00667DF7`); `None`: the acquire answered 0.
    pub table: Option<Arc<HumanStateTable>>,
    /// `+0x18` / `+0x1C`.
    pub current: Option<RecordAt>,
}

impl HsmRecords {
    /// The records the HumanAnimationSystem complete leaves (`0x00667DE6`..`0x00667E14`): `+0x0C` = `table`; with a table
    /// the setter's record part for the human's own `(stance, action)` ([`Self::set_records`]: a pair the table lacks
    /// leaves the records as they were, taken here as null); without one both records are null (`0x00667E0D`). The game
    /// installs through the engine's idx42 complete, which also runs the setter's post (`mercs2_engine::spawn`).
    pub fn install(table: Option<Arc<HumanStateTable>>, stance: u32, action: u32) -> HsmRecords {
        let mut h = HsmRecords { table, current: None };
        if h.table.is_some() {
            h.set_records(stance, action);
        }
        h
    }

    /// The setter `0x0068CC00`'s record part: the lookup ([`HumanStateTable::find`]); found, `+0x18` / `+0x1C` take its
    /// records and the answer is true; not found (or no table), nothing is written and the answer is false.
    pub fn set_records(&mut self, stance: u32, action: u32) -> bool {
        match self.table.as_deref().and_then(|t| t.find(stance, action)) {
            Some(at) => {
                self.current = Some(at);
                true
            }
            None => false,
        }
    }

    /// `[human + 0x1C]`: the current action record, `None` when null.
    pub fn current_action(&self) -> Option<&ActionRecord> {
        self.table.as_deref()?.action(self.current?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cstr(b: &mut Vec<u8>, s: &str) {
        b.extend_from_slice(s.as_bytes());
        b.push(0);
    }

    /// A container of `rows` (`tag`, body, next, descendants).
    fn container(rows: &[(&[u8; 4], Vec<u8>, u32, u32)]) -> Vec<u8> {
        let mut c = b"UCFX".to_vec();
        let data = 20 + 20 * rows.len();
        c.extend_from_slice(&(data as u32).to_le_bytes());
        c.extend_from_slice(&[0; 8]);
        c.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        let mut off = 0u32;
        for (tag, body, next, desc) in rows {
            c.extend_from_slice(*tag);
            for w in [off, body.len() as u32, *next, *desc] {
                c.extend_from_slice(&w.to_le_bytes());
            }
            off += body.len() as u32;
        }
        for (_, body, _, _) in rows {
            c.extend_from_slice(body);
        }
        c
    }

    fn sinf(name: &str, n: u16) -> Vec<u8> {
        let mut b = Vec::new();
        cstr(&mut b, name);
        b.extend_from_slice(&n.to_le_bytes());
        b
    }

    fn ainf(name: &str, trns: u16, flags: [&str; 6]) -> Vec<u8> {
        let mut b = Vec::new();
        cstr(&mut b, name);
        b.extend_from_slice(&trns.to_le_bytes());
        for f in flags {
            cstr(&mut b, f);
        }
        b
    }

    fn table() -> Vec<u8> {
        let info = vec![5, 0, 2, 0];
        container(&[
            (b"INFO", info, 2, 0),
            (b"stns", vec![], 1, 6),
            (b"SINF", sinf("Upright", 2), 2, 0),
            (b"actn", vec![], 1, 2),
            (b"AINF", ainf("Idle", 1, ["TRUE", "TRUE", "TRUE", "TRUE", "FALSE", "NONE"]), 1, 0),
            (b"TRNS", b"Complete\0Upright\0Idle\0\0\0\0\0".to_vec(), 0, 0),
            (b"actn", vec![], 0, 1),
            (b"AINF", ainf("Grapple", 0, ["MOVEONLY", "TRUE", "FASLE", "TRUE", "TRUE", "FULL"]), 0, 0),
            (b"stns", vec![], 0, 3),
            (b"SINF", sinf("InVehicle", 1), 1, 0),
            (b"actn", vec![], 0, 1),
            (b"AINF", ainf("VerifyCamera", 0, ["", "", "", "", "", ""]), 0, 0),
        ])
    }

    /// One stance group holding `actions` (each an AINF with no TRNS).
    fn one_stance(declared: u16, actions: Vec<Vec<u8>>) -> Vec<u8> {
        let mut rows: Vec<(&[u8; 4], Vec<u8>, u32, u32)> = vec![(b"INFO", vec![5, 0, 1, 0], 1, 0), (b"stns", vec![], 0, 1 + 2 * actions.len() as u32)];
        let n = actions.len() as u32;
        rows.push((b"SINF", sinf("Upright", declared), n, 0));
        for (k, a) in actions.into_iter().enumerate() {
            rows.push((b"actn", vec![], n - 1 - k as u32, 1));
            rows.push((b"AINF", a, 0, 0));
        }
        container(&rows)
    }

    #[test]
    fn the_ainf_arm_sets_the_flag_bytes() {
        let t = HumanStateTable::parse(&table()).unwrap_or_else(|e| panic!("{e}"));
        let h = pandemic_hash_m2_bytes;
        let idle = t.action(t.find(h(b"Upright"), h(b"Idle")).unwrap()).unwrap();
        assert_eq!((idle.name, idle.transitions, idle.flags, idle.flag_21, idle.ragdoll), (0xB4DA_003B, 1, [true, true, true, true, false], true, h(b"NONE")));
        let g = t.action(t.find(h(b"Upright"), h(b"Grapple")).unwrap()).unwrap();
        // MOVEONLY sets +0x21 only; the shipped typo FASLE is not TRUE.
        assert_eq!((g.flags, g.flag_21, g.ragdoll), ([false, true, false, true, true], true, h(b"FULL")));
        let v = t.action(t.find(h(b"InVehicle"), h(b"VerifyCamera")).unwrap()).unwrap();
        assert_eq!((v.flags, v.flag_21, v.ragdoll), ([false; 5], false, 0), "an empty string hashes to 0");
        assert_eq!([0x1C, 0x1D, 0x1E, 0x1F, 0x20, 0x21].map(|o| idle.byte(o).unwrap()), [1, 1, 1, 1, 0, 1]);
        assert!(t.find(h(b"InVehicle"), h(b"Idle")).is_none());
        // Idle's one TRNS: Complete -> Upright / Idle; the lookup 0x0068D1E0 answers it, and nothing for another event.
        let complete = Transition { event: h(b"Complete"), stance: h(b"Upright"), action: h(b"Idle") };
        assert_eq!(idle.trns, vec![complete]);
        assert_eq!(idle.transition(h(b"Complete")), Some(&complete));
        assert_eq!(idle.transition(h(b"Crouch")), None);
        assert!(g.trns.is_empty() && g.transition(h(b"Complete")).is_none());
    }

    /// A TRNS chunk: seven strings, the last four empty, and one event once per action.
    #[test]
    fn a_trns_chunk_is_read_or_refused() {
        let one = |trns: Vec<&[u8]>| {
            let mut rows: Vec<(&[u8; 4], Vec<u8>, u32, u32)> = vec![(b"INFO", vec![5, 0, 1, 0], 1, 0), (b"stns", vec![], 0, 3 + trns.len() as u32)];
            rows.push((b"SINF", sinf("Upright", 1), 1, 0));
            rows.push((b"actn", vec![], 0, 1 + trns.len() as u32));
            rows.push((b"AINF", ainf("Idle", trns.len() as u16, ["TRUE"; 6]), u32::from(!trns.is_empty()), 0));
            let n = trns.len();
            for (k, b) in trns.into_iter().enumerate() {
                rows.push((b"TRNS", b.to_vec(), u32::from(k + 1 < n), 0));
            }
            HumanStateTable::parse(&container(&rows))
        };
        let h = pandemic_hash_m2_bytes;
        let t = one(vec![b"Crouch\0Crouched\0Idle\0\0\0\0\0", b"Die\0Upright\0Die\0\0\0\0\0"]).unwrap_or_else(|e| panic!("{e}"));
        let idle = &t.stances[0].actions[0];
        assert_eq!(idle.transition(h(b"Die")), Some(&Transition { event: h(b"Die"), stance: h(b"Upright"), action: h(b"Die") }));
        assert_eq!(idle.transition(h(b"Crouch")).map(|x| x.stance), Some(h(b"Crouched")));
        assert!(one(vec![b"Die\0Upright\0Die\0\0\0\0\0", b"die\0Upright\0Idle\0\0\0\0\0"]).unwrap_err().contains("twice"));
        assert!(one(vec![b"Die\0Upright\0Die\0x\0\0\0\0"]).unwrap_err().contains("strings 4..7"));
        assert!(one(vec![b"Die\0Upright\0Die\0\0\0\0"]).unwrap_err().contains("runs past its chunk"));
        assert!(one(vec![b"Die\0Upright\0Die\0\0\0\0\0\0"]).unwrap_err().contains("past its seven strings"));
    }

    #[test]
    fn the_install_and_the_setter_move_the_records() {
        let t = Arc::new(HumanStateTable::parse(&table()).unwrap());
        let h = pandemic_hash_m2_bytes;
        let mut r = HsmRecords::install(Some(Arc::clone(&t)), h(b"Upright"), h(b"Idle"));
        assert_eq!(r.current, Some(RecordAt { stance: 0, action: 0 }));
        assert!(!r.set_records(h(b"InVehicle"), h(b"Idle")), "a pair the table lacks answers false");
        assert_eq!(r.current, Some(RecordAt { stance: 0, action: 0 }), "and writes nothing");
        assert!(r.set_records(h(b"InVehicle"), h(b"VerifyCamera")));
        assert_eq!(r.current_action().map(|a| a.name), Some(h(b"VerifyCamera")));
        let none = HsmRecords::install(None, h(b"Upright"), h(b"Idle"));
        assert!(none.current_action().is_none(), "no table: both records null");
        assert!(HsmRecords::install(Some(t), h(b"Swim"), h(b"Idle")).current_action().is_none());
    }

    #[test]
    fn a_repeated_name_or_a_count_mismatch_is_refused() {
        let ok = one_stance(1, vec![ainf("Idle", 0, ["TRUE"; 6])]);
        assert!(HumanStateTable::parse(&ok).is_ok());
        let twice = one_stance(2, vec![ainf("Idle", 0, ["TRUE"; 6]), ainf("idle", 0, ["TRUE"; 6])]);
        assert!(HumanStateTable::parse(&twice).unwrap_err().contains("twice"));
        let short = one_stance(2, vec![ainf("Idle", 0, ["TRUE"; 6])]);
        assert!(HumanStateTable::parse(&short).unwrap_err().contains("declares 2 actions"));
        let mut cut = ainf("Idle", 0, ["TRUE"; 6]);
        cut.pop();
        assert!(HumanStateTable::parse(&one_stance(1, vec![cut])).unwrap_err().contains("runs past its chunk"));
        let no_trns = one_stance(1, vec![ainf("Idle", 1, ["TRUE"; 6])]);
        assert!(HumanStateTable::parse(&no_trns).unwrap_err().contains("declares 1 TRNS"));
    }
}
