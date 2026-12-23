//! `ObjectFilter` — the script-side object query predicate (`ObjectFilter.*` Lua namespace).
//!
//! A filter is a **label boolean-expression** (`"Hero||(China&&Vehicle)"`, `"human"`) combined with an
//! explicit **include / exclude** object set and an optional `UsePlayers` flag. Mission Lua creates
//! filters, configures them, then evaluates them against candidate objects (targeting, triggers,
//! "everyone in this faction driving a vehicle").
//!
//! A filter's expression is compiled and walked as the exe does it ([`compile_labels`],
//! [`eval_label_tokens`]): a label is any text between operators, spaces and punctuation included.
//! [`eval_label_expr`], which the event filters and the host's area queries use, is the stricter grammar below:
//!
//! ```text
//! expr    := or
//! or      := and ( "||" and )*
//! and     := unary ( "&&" unary )*
//! unary   := "!" unary | primary
//! primary := "(" expr ")" | label
//! label   := [A-Za-z0-9_]+        (case-insensitive; tested via the caller's has_label predicate)
//! ```
//!
//!
//! The engine owns the mechanism (the set + the evaluator); the label vocabulary is authored content.

use std::cell::Cell;
use std::collections::HashMap;

/// The player sentinels an object set can hold: any character and all characters.
const PLAYER_SENTINELS: [u64; 2] = [0xF000_0000, 0xF000_0001];

/// A single object-query filter: a label predicate + explicit include/exclude sets + a players flag.
#[derive(Clone, Debug, Default)]
pub struct ObjectFilter {
    /// The label boolean-expression (`SetFilter`); empty = match nothing by predicate (only the
    /// explicit include set matches).
    pub expr: String,
    /// The exe's object set: one list in the order `+0x00` holds it, each entry with its include bit (`+0x04`).
    set: Vec<(u64, bool)>,
    /// Explicitly included object GUIDs — `AddObject(f, guid, false)`, i.e. `bExclude = false` — in the set's order.
    /// A view of the set, rebuilt by every change to it.
    pub include: Vec<u64>,
    /// Explicitly excluded object GUIDs — `AddObject(f, guid, true)`, i.e. `bExclude = true` — in the set's order.
    /// Excluded even if the predicate or include set would otherwise match. A view of the set, like `include`.
    pub exclude: Vec<u64>,
    /// `UsePlayers` — player-controlled characters count as matches.
    pub use_players: bool,
}

impl ObjectFilter {
    pub fn new() -> Self {
        Self::default()
    }

    /// `AddObject(f, guid, bExclude)` — add to the exclude set when `exclude`, else the include set.
    ///
    /// **The third argument is `bExclude`, not `bInclude`** — this was inverted here until
    /// 2026-07-26. Proven at instruction level in the SecuROM-free Xbox build: the add primitive at
    /// `0x8247D5AC` does `cmplwi flag,0` and selects `andc` (clear the include bit → exclude) versus
    /// `or` (set it → include), and the iterator at `0x8247D920` computes its out-flag as
    /// `!includeBit`. Corroborated on PC — the omitted-arg default is `0` (`0x005F6FCA`),
    /// `UsePlayers(f,true)` calls the same primitive with `0`, and `mrxtaskobjective.lua` names the
    /// parameter `bExclude` and passes `true` from `RemoveTarget`.
    ///
    /// The default happens to agree (`false` = include either way), so only *explicit* arguments were
    /// affected — but every shipped `AddObject` call passes one, so the old behaviour was inverted at
    /// all 7 call sites.
    ///
    /// The add primitive `0x02462FA0`: a guid already in the set keeps its position and gets the new include bit; a new
    /// one is appended. The exe's count is five bits, so its 32nd distinct guid wraps the set to empty; the port's set
    /// keeps growing.
    pub fn add(&mut self, guid: u64, exclude: bool) {
        match self.set.iter_mut().find(|e| e.0 == guid) {
            Some(entry) => entry.1 = !exclude,
            None => self.set.push((guid, !exclude)),
        }
        self.rebuild();
    }

    /// `RemoveObject(f, guid)`, the remove primitive `0x006024F0`: the last entry, with its include bit, moves into the
    /// removed one's place. A guid the set does not hold changes nothing.
    pub fn remove(&mut self, guid: u64) {
        if let Some(i) = self.set.iter().position(|e| e.0 == guid) {
            self.set.swap_remove(i);
            self.rebuild();
        }
    }

    /// `ClearObjects(f)` — empty both explicit sets (the predicate is kept).
    pub fn clear_objects(&mut self) {
        self.set.clear();
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.include = self.set.iter().filter(|e| e.1).map(|e| e.0).collect();
        self.exclude = self.set.iter().filter(|e| !e.1).map(|e| e.0).collect();
    }

    /// The set iterator `0x02474020`: entry `index` and its exclude flag. Past the last entry, a set that holds a player
    /// sentinel goes on with the players' characters ([`player_entries`]), flagged included.
    pub fn entry(&self, index: usize, max_players: usize, player: impl Fn(usize) -> Option<u64>) -> Option<(u64, bool)> {
        if let Some(&(guid, include)) = self.set.get(index) {
            return Some((guid, !include));
        }
        self.coop_player_guid()?;
        player_entries(max_players, player).get(index - self.set.len()).map(|&g| (g, false))
    }

    /// `GetCoopPlayerGuid(f)` (`0x005F77D0` → `FUN_005F8790`): the first entry of the object set that is a player
    /// sentinel, `0xF0000000` (any character) or `0xF0000001` (all characters); `None` when neither is in the set. The
    /// exe's set holds both kinds of entry with the flag as data, so the whole set is walked, in its order
    /// (`object_filter_code_map.md` §6.3). `mrxtaskobjective._SetupTargets` reads a non-nil answer as a quota of 1.
    pub fn coop_player_guid(&self) -> Option<u64> {
        self.set.iter().map(|e| e.0).find(|g| PLAYER_SENTINELS.contains(g))
    }

    /// Whether `guid` passes this filter given a label lookup, as the evaluator `0x005F8390` orders it: a guid in the
    /// object set answers its include bit; otherwise the label expression decides, compiled and walked as the exe does
    /// ([`compile_labels`], [`eval_label_tokens`]). No expression matches nothing.
    ///
    /// The exe answers false for an object with no label at all, also under a `!`. A label lookup cannot tell that, so a
    /// match that no label took part in logs one `[unported]` line.
    pub fn matches(&self, guid: u64, has_label: impl Fn(&str) -> bool) -> bool {
        if let Some(&(_, include)) = self.set.iter().find(|e| e.0 == guid) {
            return include;
        }
        if self.expr.is_empty() {
            return false;
        }
        let tokens = label_tokens(&self.expr);
        let hit = Cell::new(false);
        let answer = eval_label_tokens(&tokens, &|label: &str| {
            let has = has_label(label);
            if has {
                hit.set(true);
            }
            has
        });
        if answer && !hit.get() {
            static NO_LABEL: std::sync::Once = std::sync::Once::new();
            NO_LABEL.call_once(|| {
                eprintln!("[unported] 0x005F8E50 an ObjectFilter label expression matched by negation alone: whether the object has any label is not asked")
            });
        }
        answer
    }
}

/// The characters the set iterator `0x02474020` yields for a player sentinel: player `0`'s, then `1`'s, up to
/// `max_players`, ending at the first player without one. `player(i)` is player `i`'s attached character.
pub fn player_entries(max_players: usize, player: impl Fn(usize) -> Option<u64>) -> Vec<u64> {
    (0..max_players).map_while(|i| player(i).filter(|&g| g != 0)).collect()
}

/// `0x005F78D0`: the end of `bytes[begin..end]` with trailing C-locale white space (`isspace`: `0x09..=0x0D`, `0x20`)
/// taken off. The scan reads `bytes[end - 1]` downwards and stops at index `begin`, whose byte it never reads; with
/// `end - 1 <= begin` nothing is read and `end` comes back.
pub fn trim_end(bytes: &[u8], begin: usize, end: usize) -> usize {
    let mut end = end;
    let mut i = end.wrapping_sub(1);
    if i <= begin {
        return end;
    }
    while i > begin && matches!(bytes.get(i), Some(0x09..=0x0D | 0x20)) {
        i -= 1;
        end -= 1;
    }
    end
}

/// `0x005F78A0`: the first index at or after `begin` and before `end` that is not C-locale white space; `end` when all
/// are.
fn trim_start(bytes: &[u8], begin: usize, end: usize) -> usize {
    let mut i = begin;
    while i < end && matches!(bytes.get(i), Some(0x09..=0x0D | 0x20)) {
        i += 1;
    }
    i
}

/// The byte at `i`, with the string's terminating NUL past its end.
fn byte_at(bytes: &[u8], i: usize) -> u8 {
    bytes.get(i).copied().unwrap_or(0)
}

/// The label-expression compiler `0x005F8B00`: the spans `(start, length)` of `expr` it hands to the token emitter, in
/// emission order. The stream is prefix: all of one level's `&&` / `||`, then the operands left to right, each `!` before
/// the operand it stands in front of. There is no precedence: the first operator of a level is its root, so
/// `A && B || C` is `(A || B) && C`. One outer `( … )` pair is stripped when the text starts and ends with one, matched
/// or not, and only operators outside every parenthesis split a level: `!(A&&B)` compiles to `!` and the one label
/// `(A&&B)`.
pub fn compile_labels(expr: &[u8]) -> Vec<(usize, isize)> {
    let mut spans = Vec::new();
    compile_level(expr, 0, expr.len() as isize, &mut spans);
    spans
}

fn compile_level(b: &[u8], mut begin: usize, mut len: isize, spans: &mut Vec<(usize, isize)>) {
    let is_operator = |c: u8, d: u8| (c == b'&' && d == b'&') || (c == b'|' && d == b'|');
    let step = |c: u8, depth: i32| match c {
        b'(' => depth + 1,
        b')' => depth - 1,
        _ => depth,
    };
    loop {
        let limit = begin.saturating_add_signed(len);
        let mut start = trim_start(b, begin, limit);
        let mut end = trim_end(b, start, limit);
        if byte_at(b, start) == b'(' && byte_at(b, end.wrapping_sub(1)) == b')' {
            start = trim_start(b, start + 1, end);
            end = trim_end(b, start, end.wrapping_sub(1));
        }
        let (mut i, mut depth, mut operators) = (start, 0, 0);
        while i < end {
            let c = byte_at(b, i);
            depth = step(c, depth);
            if depth == 0 && is_operator(c, byte_at(b, i + 1)) {
                spans.push((i, 2));
                i += 2;
                operators += 1;
            } else {
                i += 1;
            }
        }
        if operators == 0 {
            if byte_at(b, start) == b'!' {
                spans.push((start, 1));
                start = trim_start(b, start + 1, end);
            }
            spans.push((start, end as isize - start as isize));
            return;
        }
        let (mut i, mut from, mut depth) = (start, start, 0);
        loop {
            let c = byte_at(b, i);
            depth = step(c, depth);
            if depth != 0 {
                i += 1;
            } else if is_operator(c, byte_at(b, i + 1)) {
                compile_level(b, from, i as isize - from as isize, spans);
                i += 2;
                from = i;
            } else if c == b'!' {
                spans.push((i, 1));
                i += 1;
                from = i;
            } else {
                i += 1;
            }
            if i >= end {
                break;
            }
        }
        begin = from;
        len = i as isize - from as isize;
    }
}

/// The text the hash of one emitted span covers, as the one-label hash `0x005A10E0` cuts it: both ends trimmed, at
/// most 255 bytes, and nothing from the first NUL on (the copy is a `strncpy`).
pub fn label_text(expr: &[u8], start: usize, len: isize) -> &[u8] {
    let limit = start.saturating_add_signed(len);
    let from = trim_start(expr, start, limit);
    let to = trim_end(expr, from, limit);
    let to = to.min(from.saturating_add(255)).min(expr.len());
    let text = expr.get(from..to).unwrap_or(&[]);
    text.split(|&c| c == 0).next().unwrap_or(&[])
}

/// One token of a compiled label expression. The exe stores `pandemic_hash_m2` of the token's text, so an operator is
/// the token whose text is that operator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LabelToken {
    And,
    Or,
    Not,
    Label(String),
}

/// `expr` compiled: the tokens of [`compile_labels`]' spans. The exe's token count is five bits, so its 32nd token
/// wraps the count to zero; the port keeps every token.
pub fn label_tokens(expr: &str) -> Vec<LabelToken> {
    // The exe takes the text's length with `strlen` (`0x032D0000`).
    let bytes = expr.as_bytes().split(|&c| c == 0).next().unwrap_or(&[]);
    compile_labels(bytes)
        .into_iter()
        .map(|(start, len)| match label_text(bytes, start, len) {
            b"&&" => LabelToken::And,
            b"||" => LabelToken::Or,
            b"!" => LabelToken::Not,
            text => LabelToken::Label(String::from_utf8_lossy(text).into_owned()),
        })
        .collect()
}

/// The token walk `0x005F8E50` on an object with at least one label. A `!` flips the sense for everything below it,
/// the operator it stands before included; both operands of an operator are always read. The exe collects at most 15 of
/// the object's labels for this walk; a lookup has no such limit.
pub fn eval_label_tokens(tokens: &[LabelToken], has_label: &impl Fn(&str) -> bool) -> bool {
    walk_labels(tokens, &mut 0, false, has_label)
}

fn walk_labels(tokens: &[LabelToken], pos: &mut usize, mut negate: bool, has_label: &impl Fn(&str) -> bool) -> bool {
    if tokens.get(*pos) == Some(&LabelToken::Not) {
        negate = !negate;
        *pos += 1;
    }
    let token = tokens.get(*pos);
    *pos += 1;
    let value = match token {
        Some(op @ (LabelToken::And | LabelToken::Or)) => {
            let left = walk_labels(tokens, pos, negate, has_label);
            let right = walk_labels(tokens, pos, negate, has_label);
            if *op == LabelToken::And {
                left && right
            } else {
                left || right
            }
        }
        Some(LabelToken::Label(name)) => has_label(name),
        _ => false,
    };
    value != negate
}

/// Evaluate a label boolean-expression against a `has_label` predicate. Returns `None` on a malformed
/// expression (the engine is tolerant — callers treat `None` as "no match").
pub fn eval_label_expr(expr: &str, has_label: &impl Fn(&str) -> bool) -> Option<bool> {
    let tokens = tokenize(expr)?;
    let mut p = Parser { tokens: &tokens, pos: 0, has_label };
    let v = p.parse_or()?;
    if p.pos != p.tokens.len() {
        return None; // trailing garbage
    }
    Some(v)
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Or,
    And,
    Not,
    LParen,
    RParen,
    Label(String),
}

fn tokenize(s: &str) -> Option<Vec<Tok>> {
    let mut out = Vec::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match c {
            b' ' | b'\t' => i += 1,
            b'(' => {
                out.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                out.push(Tok::RParen);
                i += 1;
            }
            b'!' => {
                out.push(Tok::Not);
                i += 1;
            }
            b'|' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    out.push(Tok::Or);
                    i += 2;
                } else {
                    return None;
                }
            }
            b'&' => {
                if i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                    out.push(Tok::And);
                    i += 2;
                } else {
                    return None;
                }
            }
            _ if c.is_ascii_alphanumeric() || c == b'_' => {
                let start = i;
                while i < bytes.len()
                    && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_')
                {
                    i += 1;
                }
                out.push(Tok::Label(s[start..i].to_string()));
            }
            _ => return None,
        }
    }
    Some(out)
}

struct Parser<'a, F: Fn(&str) -> bool> {
    tokens: &'a [Tok],
    pos: usize,
    has_label: &'a F,
}

impl<F: Fn(&str) -> bool> Parser<'_, F> {
    fn peek(&self) -> Option<&Tok> {
        self.tokens.get(self.pos)
    }

    fn parse_or(&mut self) -> Option<bool> {
        let mut v = self.parse_and()?;
        while self.peek() == Some(&Tok::Or) {
            self.pos += 1;
            let rhs = self.parse_and()?;
            v = v || rhs;
        }
        Some(v)
    }

    fn parse_and(&mut self) -> Option<bool> {
        let mut v = self.parse_unary()?;
        while self.peek() == Some(&Tok::And) {
            self.pos += 1;
            let rhs = self.parse_unary()?;
            v = v && rhs;
        }
        Some(v)
    }

    fn parse_unary(&mut self) -> Option<bool> {
        if self.peek() == Some(&Tok::Not) {
            self.pos += 1;
            return Some(!self.parse_unary()?);
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Option<bool> {
        match self.peek()? {
            Tok::LParen => {
                self.pos += 1;
                let v = self.parse_or()?;
                if self.peek() != Some(&Tok::RParen) {
                    return None;
                }
                self.pos += 1;
                Some(v)
            }
            Tok::Label(name) => {
                let name = name.clone();
                self.pos += 1;
                Some((self.has_label)(&name))
            }
            _ => None,
        }
    }
}

/// The script host's registry of live filters (`ObjectFilter.Create`/`Copy`/`_GC` mint/free handles).
#[derive(Default)]
pub struct ObjectFilterRegistry {
    filters: HashMap<u64, ObjectFilter>,
    next: u64,
}

impl ObjectFilterRegistry {
    pub fn new() -> Self {
        ObjectFilterRegistry { filters: HashMap::new(), next: 1 }
    }

    /// `ObjectFilter.Create()` — mint a fresh empty filter, returning its handle.
    pub fn create(&mut self) -> u64 {
        let id = self.next;
        self.next += 1;
        self.filters.insert(id, ObjectFilter::new());
        id
    }

    /// `ObjectFilter.Copy(src)` — duplicate an existing filter; `0` (no filter) when `src` is not one.
    pub fn copy(&mut self, src: u64) -> u64 {
        let Some(clone) = self.filters.get(&src).cloned() else { return 0 };
        let id = self.next;
        self.next += 1;
        self.filters.insert(id, clone);
        id
    }

    pub fn get(&self, handle: u64) -> Option<&ObjectFilter> {
        self.filters.get(&handle)
    }

    pub fn get_mut(&mut self, handle: u64) -> Option<&mut ObjectFilter> {
        self.filters.get_mut(&handle)
    }

    /// `ObjectFilter._GC(f)` — free a filter handle.
    pub fn remove(&mut self, handle: u64) {
        self.filters.remove(&handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn labels(set: &[&str]) -> impl Fn(&str) -> bool {
        let owned: HashSet<String> = set.iter().map(|s| s.to_string()).collect();
        move |l: &str| owned.contains(l)
    }

    #[test]
    fn evaluates_the_recovered_grammar() {
        let hero_china_veh = labels(&["Hero", "China", "Vehicle"]);
        // "Hero||(China&&Vehicle)" — hero present ⇒ true.
        assert_eq!(eval_label_expr("Hero||(China&&Vehicle)", &hero_china_veh), Some(true));

        let china_veh = labels(&["China", "Vehicle"]);
        assert_eq!(eval_label_expr("Hero||(China&&Vehicle)", &china_veh), Some(true));

        let china_only = labels(&["China"]);
        assert_eq!(eval_label_expr("Hero||(China&&Vehicle)", &china_only), Some(false));

        // simple single-label
        assert_eq!(eval_label_expr("human", &labels(&["human"])), Some(true));
        assert_eq!(eval_label_expr("human", &labels(&["vehicle"])), Some(false));

        // negation + precedence: !A && B
        assert_eq!(eval_label_expr("!Hero&&China", &china_only), Some(true));
        assert_eq!(eval_label_expr("!Hero&&China", &hero_china_veh), Some(false));

        // malformed ⇒ None
        assert_eq!(eval_label_expr("Hero||", &china_only), None);
        assert_eq!(eval_label_expr("Hero &", &china_only), None);
    }

    #[test]
    fn filter_include_exclude_and_predicate() {
        let mut f = ObjectFilter::new();
        f.expr = "Vehicle".to_string();
        let is_vehicle = labels(&["Vehicle"]);
        let not_vehicle = labels(&["human"]);

        // predicate match
        assert!(f.matches(10, &is_vehicle));
        assert!(!f.matches(10, &not_vehicle));

        // explicit include beats a failing predicate — arg 3 is bExclude, so `false` INCLUDES
        f.add(20, false);
        assert!(f.matches(20, &not_vehicle));

        // explicit exclude beats a passing predicate — `true` EXCLUDES
        f.add(10, true);
        assert!(!f.matches(10, &is_vehicle));

        // remove clears both; adding include then exclude moves it
        f.remove(10);
        assert!(f.matches(10, &is_vehicle));
    }

    /// **Polarity guard.** `AddObject`'s third argument is `bExclude`, not `bInclude` — retail's add
    /// primitive clears the include bit when the flag is set (Xbox `0x8247D5AC`), and
    /// `mrxtaskobjective.lua`'s `RemoveTarget` passes `true` to *un*-target. This was inverted until
    /// 2026-07-26; the coincidentally-correct default hid it from the other tests.
    #[test]
    fn add_objects_third_arg_is_exclude_not_include() {
        let none = labels(&[]);
        let mut f = ObjectFilter::new();

        f.add(1, true); // bExclude = true
        assert!(f.exclude.contains(&1), "true must EXCLUDE");
        assert!(!f.include.contains(&1));
        assert!(!f.matches(1, &none));

        f.add(2, false); // bExclude = false
        assert!(f.include.contains(&2), "false must INCLUDE");
        assert!(!f.exclude.contains(&2));
        assert!(f.matches(2, &none), "an explicitly included guid matches with no predicate");

        // Re-adding with the opposite flag moves it between the sets rather than duplicating.
        f.add(1, false);
        assert!(f.include.contains(&1) && !f.exclude.contains(&1));
        assert_eq!(f.include.iter().filter(|&&g| g == 1).count(), 1);
    }

    /// `GetCoopPlayerGuid` answers the player sentinel that is in the set, whichever set holds it, and nothing for an
    /// ordinary guid. The mission objective's quota (`mrxtaskobjective.lua:262`) hangs on the answer being non-nil.
    #[test]
    fn coop_player_guid_is_the_player_sentinel_in_the_set() {
        let mut f = ObjectFilter::new();
        assert_eq!(f.coop_player_guid(), None, "an empty set has no player sentinel");
        f.add(7, false);
        assert_eq!(f.coop_player_guid(), None, "an ordinary guid is not a player sentinel");
        f.add(0xF000_0000, false);
        assert_eq!(f.coop_player_guid(), Some(0xF000_0000), "the any-character sentinel in the include set");
        f.add(0xF000_0000, true);
        assert_eq!(f.coop_player_guid(), Some(0xF000_0000), "the same entry after it moved to the exclude set");
        f.remove(0xF000_0000);
        assert_eq!(f.coop_player_guid(), None, "removed from the set, no longer found");
        f.add(0xF000_0001, true);
        assert_eq!(f.coop_player_guid(), Some(0xF000_0001), "the all-characters sentinel");
    }

    #[test]
    fn registry_mints_and_copies() {
        let mut reg = ObjectFilterRegistry::new();
        let a = reg.create();
        reg.get_mut(a).unwrap().expr = "human".into();
        reg.get_mut(a).unwrap().add(5, false); // bExclude = false ⇒ include
        let b = reg.copy(a);
        assert_ne!(a, b);
        assert_eq!(reg.get(b).unwrap().expr, "human");
        assert_eq!(reg.get(b).unwrap().include, vec![5]);
        reg.remove(a);
        assert!(reg.get(a).is_none());
        assert!(reg.get(b).is_some()); // copy is independent
    }
}
