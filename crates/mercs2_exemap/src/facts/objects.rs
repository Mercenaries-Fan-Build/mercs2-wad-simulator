//! Which object a pointer points to, as far as it is proven; see the parent module.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::value::{Base, Param, Place, REGISTER_NAMES};
use super::Program;
use super::walk::Target;
use crate::reachscan::CodeMap;
use crate::{commented_table_rows, field_value, Error};

const SEEDS: &str = include_str!("../../data/object_seeds.tsv");
const FIELDS: &str = include_str!("../../data/object_fields.tsv");
const SITES: &str = include_str!("../../data/call_sites.tsv");
pub const SEEDS_HEADER: &str = "image_id\tfunction\targument\tobject\tevidence";
pub const FIELDS_HEADER: &str = "object\toffset\tname\tholds\tsource\tknown_how";

pub const SITES_HEADER: &str = "image_id\tsite\ttable\tslot\tcallee\tgoes_on\tnote\tevidence";

/// What is proven about one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub image_id: String,
    pub site: u32,
    /// The table and the slot it goes through; `None` for a direct call.
    pub table: Option<(u32, i32)>,
    pub callee: u32,
    /// Whether the callee, called from here, reaches what it reaches from elsewhere.
    pub goes_on: bool,
    pub note: String,
    pub evidence: String,
}

/// An argument whose object is proven.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seed {
    pub image_id: String,
    pub function: u32,
    pub param: Param,
    pub object: String,
    pub evidence: String,
}

/// What a field is, beyond a plain value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Holds {
    Value,
    /// An array of plain values.
    Each,
    Pointer(String),
    /// An array of pointers to one kind of object.
    Pointers(String),
    /// Another object lies here, this many bytes long.
    Part(String, i32),
}

impl Holds {
    fn parse(text: &str) -> Option<Holds> {
        let mut words = text.split(':');
        let holds = match (words.next()?, words.next(), words.next()) {
            ("-", None, None) => Holds::Value,
            ("each", None, None) => Holds::Each,
            ("pointer", Some(o), None) => Holds::Pointer(o.into()),
            ("pointers", Some(o), None) => Holds::Pointers(o.into()),
            ("part", Some(o), Some(size)) => Holds::Part(o.into(), i32::from_str_radix(size.strip_prefix("0x")?, 16).ok()?),
            _ => return None,
        };
        words.next().is_none().then_some(holds)
    }
}

/// One named field of an object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Field {
    pub name: String,
    pub holds: Holds,
    pub source: String,
    /// `observed`, `derived`, `claimed` or `decided`, in exops' sense: how the name is known.
    pub known_how: String,
}

/// The reviewed names: seeds, and fields by object and offset.
#[derive(Clone, Debug, Default)]
pub struct Names {
    pub seeds: Vec<Seed>,
    pub sites: Vec<Site>,
    pub fields: BTreeMap<(String, i32), Vec<Field>>,
}

pub(crate) fn number(table: &str, line: usize, text: &str) -> Result<u32, Error> {
    let digits = text.strip_prefix("0x").ok_or_else(|| Error::new(format!("{table} line {line}: {text:?} is not a 0x number")))?;
    u32::from_str_radix(digits, 16).map_err(|e| Error::new(format!("{table} line {line}: {text:?}: {e}")))
}

impl Param {
    /// The parameter written as `EAX`, `XMM0`, `ST0` or `stack+4`.
    pub fn parse(text: &str) -> Option<Param> {
        if let Some(n) = REGISTER_NAMES.iter().position(|r| *r == text) {
            return Some(Param::Reg(n as u8));
        }
        let after = |p: &str| text.strip_prefix(p).and_then(|n| n.parse::<u32>().ok());
        after("stack+").map(Param::Stack).or_else(|| after("XMM").map(|n| Param::Xmm(n as u8))).or_else(|| after("ST").map(|n| Param::Float(n as u8)))
    }
}

impl Names {
    pub fn embedded() -> Result<Names, Error> {
        Names::parse(SEEDS, FIELDS, SITES)
    }

    pub fn parse(seeds: &str, fields: &str, sites: &str) -> Result<Names, Error> {
        let mut out = Names::default();
        for (n, f) in commented_table_rows("object_seeds.tsv", SEEDS_HEADER, seeds)? {
            let param = Param::parse(f[2]).ok_or_else(|| Error::new(format!("object_seeds.tsv line {n}: {:?} is no argument", f[2])))?;
            out.seeds.push(Seed { image_id: f[0].into(), function: number("object_seeds.tsv", n, f[1])?, param, object: f[3].into(), evidence: f[4].into() });
        }
        for (n, f) in commented_table_rows("object_fields.tsv", FIELDS_HEADER, fields)? {
            if !matches!(f[5], "observed" | "derived" | "claimed" | "decided") {
                return Err(Error::new(format!("object_fields.tsv line {n}: known_how is {:?}, not observed, derived, claimed or decided", f[5])));
            }
            let holds = Holds::parse(f[3]).ok_or_else(|| Error::new(format!("object_fields.tsv line {n}: holds is {:?}", f[3])))?;
            let at = (f[0].to_string(), number("object_fields.tsv", n, f[1])? as i32);
            let field = Field { name: f[2].into(), holds, source: f[4].into(), known_how: f[5].into() };
            out.fields.entry(at).or_default().push(field);
        }
        for (n, f) in commented_table_rows("call_sites.tsv", SITES_HEADER, sites)? {
            let at = |text: &str| number("call_sites.tsv", n, text);
            let table = match (field_value(f[2]), field_value(f[3])) {
                (Some(t), Some(slot)) => Some((at(t)?, at(slot)? as i32)),
                (None, None) => None,
                _ => return Err(Error::new(format!("call_sites.tsv line {n}: a table and a slot go together"))),
            };
            let goes_on = match f[5] {
                "yes" => true,
                "no" => false,
                other => return Err(Error::new(format!("call_sites.tsv line {n}: goes_on is {other:?}, not yes or no"))),
            };
            out.sites.push(Site { image_id: f[0].into(), site: at(f[1])?, table, callee: at(f[4])?, goes_on, note: f[6].into(), evidence: f[7].into() });
        }
        Ok(out)
    }

    /// Hold every row of `image_id` in `call_sites.tsv` against the bytes: the call stands there, and the table's slot
    /// holds the callee.
    pub fn check_sites(&self, image_id: &str, program: &Program, code: &CodeMap) -> Result<(), Error> {
        let calls: HashMap<u32, &Target> = program.facts.values().flat_map(|f| &f.calls).map(|c| (c.site, &c.target)).collect();
        for s in self.sites.iter().filter(|s| s.image_id == image_id) {
            let wrong = |what: String| Err(Error::new(format!("call_sites.tsv: the call at 0x{:08x} {what}", s.site)));
            let Some(target) = calls.get(&s.site) else { return wrong("is not there".into()) };
            match (s.table, target) {
                (None, Target::Function(t)) if *t == s.callee => {}
                (Some((table, slot)), Target::Table { slot: read, .. }) if *read == slot => {
                    let held = code.u32_at(table.wrapping_add(slot as u32));
                    if held != Some(s.callee) {
                        return wrong(format!("goes to 0x{:08x} by the row, and the slot holds {held:x?}", s.callee));
                    }
                }
                _ => return wrong(format!("goes through {target:?}, not what the row says")),
            }
        }
        Ok(())
    }

    fn holds(&self, object: &str, off: i32) -> impl Iterator<Item = &Holds> {
        self.fields.get(&(object.to_string(), off)).into_iter().flatten().map(|f| &f.holds)
    }

    /// The object a pointer read at this place points to.
    fn points_to(&self, object: &str, off: i32, varies: bool) -> Option<&str> {
        if let Some((part, start)) = self.part_around(object, off) {
            return self.points_to(part, off - start, varies);
        }
        self.holds(object, off).find_map(|h| match h {
            Holds::Pointer(o) if !varies => Some(o.as_str()),
            Holds::Pointers(o) => Some(o.as_str()),
            _ => None,
        })
    }

    /// The object that lies inside `object` with its start at `off`.
    fn part_at(&self, object: &str, off: i32) -> Option<&str> {
        self.holds(object, off).find_map(|h| match h {
            Holds::Part(o, _) => Some(o.as_str()),
            _ => None,
        })
    }

    /// The object inside `object` that `off` falls in, and where it starts.
    fn part_around(&self, object: &str, off: i32) -> Option<(&str, i32)> {
        self.fields.range((object.to_string(), i32::MIN)..=(object.to_string(), off)).find_map(|((_, start), f)| {
            f.iter().find_map(|f| match &f.holds {
                Holds::Part(o, size) if off < start + size => Some((o.as_str(), *start)),
                _ => None,
            })
        })
    }

    /// The names of the field at this place. When it lies in a part of `object`, that part and the offset in it, so
    /// the field is the same one for a function that is handed only the part. A place that varies is named only after an
    /// array.
    pub fn at(&self, object: &str, off: i32, varies: bool) -> (Option<(&str, i32)>, Vec<&Field>) {
        if let Some((part, start)) = self.part_around(object, off) {
            let (inner, fields) = self.at(part, off - start, varies);
            return (inner.or(Some((part, off - start))), fields);
        }
        let fields = self.fields.get(&(object.to_string(), off)).into_iter().flatten();
        (None, fields.filter(|f| !varies || matches!(f.holds, Holds::Each | Holds::Pointers(_))).collect())
    }
}

/// What may stand behind a pointer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct May {
    pub objects: BTreeSet<String>,
    /// Something hands it over whose object is not known.
    pub other: bool,
}

impl May {
    fn unknown() -> May {
        May { other: true, ..May::default() }
    }

    /// What `to` leads to from each of these; unknown where one of them is, or leads nowhere.
    fn each<'n>(&self, to: impl Fn(&str) -> Option<&'n str>) -> May {
        let led: Vec<Option<&str>> = self.objects.iter().map(|o| to(o)).collect();
        May { other: self.other || led.contains(&None), objects: led.into_iter().flatten().map(String::from).collect() }
    }

    /// The one object it can be.
    pub fn only(&self) -> Option<&str> {
        (!self.other && self.objects.len() == 1).then(|| self.objects.iter().next().map(String::as_str)).flatten()
    }
}

/// The objects behind every argument of every function.
#[derive(Debug, Default)]
pub struct Objects {
    of: HashMap<(u32, Param), May>,
}

impl Objects {
    /// Follow the seeds of `image_id` from caller to callee. `called_unseen` are the functions that something other than a
    /// call read here can reach: a stored address, or code that belongs to no function.
    pub fn follow(program: &Program, names: &Names, image_id: &str, called_unseen: &HashSet<u32>) -> Objects {
        let callers = program.callers();
        let mut of: HashMap<(u32, Param), May> = HashMap::new();
        let mut seeded = HashSet::new();
        for s in names.seeds.iter().filter(|s| s.image_id == image_id) {
            of.insert((s.function, s.param), May { objects: BTreeSet::from([s.object.clone()]), other: false });
            seeded.insert((s.function, s.param));
        }
        // An object only ever gains possibilities, so going round until nothing changes ends.
        loop {
            let mut changed = false;
            for (va, f) in &program.facts {
                for q in f.summary.params.keys().filter(|q| !seeded.contains(&(*va, **q))) {
                    let from = callers.get(va).map_or(&[][..], Vec::as_slice);
                    let mut may = May { other: from.is_empty() || called_unseen.contains(va), ..May::default() };
                    for (caller, n) in from {
                        let given = program.facts[caller].calls[*n].passes.iter().find(|(p, _)| p == q).and_then(|(_, v)| v.place());
                        let known = given.map_or(May::unknown(), |p| Objects::pointed_at(&of, names, *caller, &p));
                        may.objects.extend(known.objects);
                        may.other |= known.other;
                    }
                    let slot = of.entry((*va, *q)).or_default();
                    if *slot != may {
                        *slot = may;
                        changed = true;
                    }
                }
            }
            if !changed {
                return Objects { of };
            }
        }
    }

    /// What the address `p` is the start of.
    fn pointed_at(of: &HashMap<(u32, Param), May>, names: &Names, function: u32, p: &Place) -> May {
        let holder = Objects::behind(of, names, function, &p.base);
        match (p.off, p.varies) {
            (_, true) => May::unknown(),
            (0, _) => holder,
            _ => holder.each(|o| names.part_at(o, p.off)),
        }
    }

    fn behind(of: &HashMap<(u32, Param), May>, names: &Names, function: u32, base: &Base) -> May {
        match base {
            Base::Param(q) => of.get(&(function, *q)).cloned().unwrap_or(May::default()),
            Base::Load(p) => Objects::behind(of, names, function, &p.base).each(|o| names.points_to(o, p.off, p.varies)),
            _ => May::unknown(),
        }
    }

    /// What `base` may point to in `function`.
    pub fn at(&self, names: &Names, function: u32, base: &Base) -> May {
        Objects::behind(&self.of, names, function, base)
    }
}

#[cfg(test)]
mod tests {
    use super::super::walk::{Call, Facts, Type};
    use super::*;

    const FIELD_ROWS: &str = "object\toffset\tname\tholds\tsource\tknown_how\n\
        Car\t0x02c\tthrottle\t-\there\tclaimed\n\
        Car\t0x054\twheels\tpointers:Wheel\there\tclaimed\n\
        Car\t0x094\tgearbox\tpart:Gearbox:0x10\there\tclaimed\n\
        Gearbox\t0x004\tgear\t-\there\tclaimed\n\
        Wheel\t0x108\tradius\t-\there\tclaimed\n";

    fn names(seeds: &[u32]) -> Names {
        let rows: String = seeds.iter().map(|va| format!("pc\t0x{va:x}\tECX\tCar\there\n")).collect();
        Names::parse(&format!("{SEEDS_HEADER}\n{rows}"), FIELD_ROWS, &format!("{SITES_HEADER}\n")).unwrap()
    }

    /// Function `va`, which takes a pointer in `ECX` and hands `given` on in `ECX` to each of `to`.
    fn passes(va: u32, given: Place, to: &[u32]) -> (u32, Facts) {
        let mut f = Facts::default();
        f.summary.params.insert(Param::Reg(1), BTreeSet::from([Type::Pointer]));
        f.calls = to.iter().map(|t| Call { site: va + 1, target: Target::Function(*t), tail: false, passes: vec![(Param::Reg(1), super::super::value::Val::At(given.clone()))] }).collect();
        (va, f)
    }

    fn ecx(off: i32) -> Place {
        Place::new(Base::Param(Param::Reg(1)), off)
    }

    fn object(o: &Objects, n: &Names, va: u32) -> Option<String> {
        o.at(n, va, &Base::Param(Param::Reg(1))).only().map(String::from)
    }

    #[test]
    fn an_argument_is_the_object_only_when_every_caller_hands_it_over() {
        let program = |other: &[u32]| Program { facts: BTreeMap::from([passes(0x10, ecx(0), &[0x30]), passes(0x20, ecx(0), other), passes(0x30, ecx(0), &[])]), rounds: 1 };
        let n = names(&[0x10]);
        let only_the_car = Objects::follow(&program(&[]), &n, "pc", &HashSet::new());
        assert_eq!(object(&only_the_car, &n, 0x30).as_deref(), Some("Car"));
        // 0x20 hands over a pointer nobody knows: the same offsets are no evidence that it is a car.
        let and_another = Objects::follow(&program(&[0x30]), &n, "pc", &HashSet::new());
        assert_eq!(object(&and_another, &n, 0x30), None);
        assert_eq!(object(&and_another, &n, 0x20), None);
        let from_elsewhere_too = Objects::follow(&program(&[]), &n, "pc", &HashSet::from([0x30]));
        assert_eq!(object(&from_elsewhere_too, &n, 0x30), None);
    }

    #[test]
    fn a_wheel_from_the_cars_list_and_the_gearbox_inside_it_are_followed() {
        let wheel = Place { varies: true, ..ecx(0x54) }.loaded().place().unwrap();
        let program = Program { facts: BTreeMap::from([passes(0x10, wheel, &[0x30]), passes(0x20, ecx(0x94), &[0x40]), passes(0x30, ecx(0), &[]), passes(0x40, ecx(0), &[])]), rounds: 1 };
        let n = names(&[0x10, 0x20]);
        let o = Objects::follow(&program, &n, "pc", &HashSet::new());
        assert_eq!((object(&o, &n, 0x30).as_deref(), object(&o, &n, 0x40).as_deref()), (Some("Wheel"), Some("Gearbox")));
    }

    #[test]
    fn a_field_inside_a_part_is_the_parts_own_field() {
        let n = names(&[]);
        let name = |off, varies| {
            let (part, f) = n.at("Car", off, varies);
            (part.map(|(o, at)| (o.to_string(), at)), f.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(name(0x98, false), (Some(("Gearbox".into(), 4)), vec!["gear".into()]));
        assert_eq!(name(0xa4, false), (None, vec![]), "past its end");
        assert_eq!(name(0x54, true), (None, vec!["wheels".into()]));
        assert_eq!(name(0x2c, true), (None, vec![]), "a place that varies is no single field");
    }

    #[test]
    fn a_call_row_that_the_bytes_do_not_bear_out_is_refused() {
        let program = Program { facts: BTreeMap::from([passes(0x10, ecx(0), &[0x30])]), rounds: 1 };
        let check = |callee: &str| {
            let rows = format!("{SITES_HEADER}\npc\t0x11\t-\t-\t{callee}\tno\tat the end\there\n");
            let n = Names::parse(&format!("{SEEDS_HEADER}\n"), FIELD_ROWS, &rows).unwrap();
            n.check_sites("pc", &program, &CodeMap { secs: Vec::new() })
        };
        assert!(check("0x30").is_ok());
        assert!(check("0x40").is_err());
    }

    #[test]
    fn the_tracked_tables_are_read() {
        let n = Names::embedded().unwrap();
        assert!(!n.seeds.is_empty() && !n.fields.is_empty() && !n.sites.is_empty());
    }
}
