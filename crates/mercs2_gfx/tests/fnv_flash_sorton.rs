//! `Array.prototype.sortOn` of `mercs2_gfx::natives` against the exe's own bytes (the vectors beside
//! this file), and on a real [`Player`] with the argument shapes the shipped movies pass.

use std::rc::Rc;

use mercs2_formats::fn_vectors::{Case, End, Vectors};
use mercs2_formats::gfx_def::MovieDef;
use mercs2_gfx::avm::{Kind, Player, Value};
use mercs2_gfx::natives;
use mercs2_gfx::stage::Movie;

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

mod support {
    use super::*;

    /// A vectors file of `function`, of which every row returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("the vectors file parses");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        for c in &v.cases {
            assert!(c.end == End::Returned, "{function} case {} must return: {}", c.index, c.detail);
        }
        v
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("a word is 4 bytes"))
    }

    pub fn double(b: &[u8], at: usize) -> f64 {
        f64::from_le_bytes(b[at..at + 8].try_into().expect("a double is 8 bytes"))
    }

    /// One recorded call: the stub's position in the spec and its argument bytes.
    pub struct Call<'a> {
        pub stub: u32,
        pub args: &'a [u8],
    }

    /// The `calls` output of a case: `u32 count`, then per call the stub, the return address and
    /// the arguments, `sizes[stub]` bytes of them.
    pub fn calls<'a>(c: &'a Case, output: usize, sizes: &[usize]) -> Vec<Call<'a>> {
        let b = &c.outputs[output];
        let count = word(b, 0);
        assert!(count <= 64, "case {}: {count} calls", c.index);
        let mut at = 4;
        let found = (0..count)
            .map(|_| {
                let stub = word(b, at);
                let size = *sizes.get(stub as usize).unwrap_or_else(|| panic!("case {}: stub {stub}", c.index));
                let args = &b[at + 8..at + 8 + size];
                at += 8 + size;
                Call { stub, args }
            })
            .collect();
        assert_eq!(at, b.len(), "case {}: the calls fill the output", c.index);
        found
    }

    pub fn player() -> Player {
        let mut p = Player::new(Movie::new(Rc::new(MovieDef::default())).expect("movie")).expect("player");
        natives::install(&mut p);
        p
    }

    pub fn number_array(p: &Player, numbers: &[f64]) -> Value {
        p.new_array(numbers.iter().map(|n| Value::Number(*n)).collect())
    }

    pub fn items(v: &Value) -> Vec<Value> {
        let Value::Object(o) = v else { panic!("an array, not {v:?}") };
        let Kind::Array(items) = &o.0.borrow().kind else { panic!("an array") };
        items.clone()
    }

    pub fn same_object(a: &Value, b: &Value) -> bool {
        matches!((a, b), (Value::Object(a), Value::Object(b)) if Rc::ptr_eq(&a.0, &b.0))
    }
}

use support::{calls, double, items, load, number_array, player, same_object, word};

/// The whole native. The exe's compare is a stub that answers "equal" and records the field's
/// comparator, so each row shows the options every field got and what the call answered.
#[test]
fn fn_0078cde0_reads_the_names_and_options_and_answers() {
    const CALL: usize = 0;
    const STACK: usize = 4;
    const NAMES: usize = 15;
    const OPTS: usize = 26;
    const V0: usize = 28;
    let v = load(include_str!("fn_vectors/0078cde0.vec"), "0x0078cde0");
    let mut p = player();
    let mut returned_this = None;
    let mut seen = [0; 4];
    for c in &v.cases {
        let nargs = word(&c.inputs[CALL], 0x1C);
        let stack = &c.inputs[STACK];
        let count = word(&c.inputs[NAMES], 0x38) as usize;
        assert!((1..=3).contains(&count), "case {}: {count} names", c.index);
        let held = word(&c.inputs[OPTS], 0x38) as usize;
        assert!(held <= 4, "case {}: {held} options", c.index);

        let names: Vec<Value> = ["0", "1", "2"].iter().take(count).map(|n| Value::Str((*n).into())).collect();
        let first = match stack[16] {
            4 => Value::Str("0".into()),
            5 => p.new_array(names),
            t => panic!("case {}: names of type {t}", c.index),
        };
        let second = match stack[0] {
            3 => Value::Number(double(stack, 8)),
            5 => {
                let each: Vec<f64> = (0..held).map(|i| double(&c.inputs[V0 + i], 8)).collect();
                number_array(&p, &each)
            }
            t => panic!("case {}: options of type {t}", c.index),
        };
        let args: Vec<Value> = [first, second].into_iter().take(nargs as usize).collect();

        let elements = [number_array(&p, &[1.0, 1.0, 1.0]), number_array(&p, &[1.0, 1.0, 1.0])];
        let this = p.new_array(elements.to_vec());
        let answer = natives::array_sort_on(&mut p, &this, &args).expect("sortOn");

        // What the exe recorded: the options word (+4) of the comparator of each call.
        let exe: Vec<u32> = calls(c, 0, &[28 + 12]).iter().map(|call| word(call.args, 4 + 4)).collect();
        let result = &c.outputs[1];
        let Some(first) = args.first() else {
            assert!(exe.is_empty() && result[0] == 0, "case {}: no argument compares nothing", c.index);
            assert!(matches!(answer, Value::Undefined), "case {}: {answer:?}", c.index);
            seen[0] += 1;
            continue;
        };
        let (fields, whole) = natives::sort_on_arguments(&mut p, first, args.get(1)).expect("arguments");
        let unique = whole & natives::UNIQUE_SORT != 0;
        // The sort of two elements compares once; the unique test compares them again.
        let comparisons = if unique { 2 } else { 1 };
        let port: Vec<u32> = (0..comparisons).flat_map(|_| fields.iter().map(|f| f.1 as u32)).collect();
        assert_eq!(exe, port, "case {}: the options of each field", c.index);

        match result[0] {
            3 => {
                assert_eq!(double(result, 8), 0.0, "case {}", c.index);
                assert!(matches!(answer, Value::Number(n) if n == 0.0), "case {}: {answer:?}", c.index);
                seen[1] += 1;
            }
            5 => {
                // The exe's array sorted is at one address in every row; the copy is elsewhere.
                let exe_this = *returned_this.get_or_insert(word(result, 4)) == word(result, 4);
                assert_eq!(exe_this, same_object(&answer, &this), "case {}: {answer:?}", c.index);
                assert_eq!(items(&answer).len(), 2, "case {}", c.index);
                seen[if exe_this { 2 } else { 3 }] += 1;
            }
            t => panic!("case {}: a result of type {t}", c.index),
        }
    }
    assert!(seen.iter().all(|n| *n > 0), "no argument, unique, itself and a copy all occur: {seen:?}");
}

/// What the native leaves in the array when the sort moves its elements. The exe's compare is a stub
/// that puts the second element first and then, for the unique test, tells the two apart; the port
/// gets two elements its own compare orders the same way.
#[test]
fn fn_0078cde0_order_writes_the_sorted_copy_back() {
    const STACK: usize = 4;
    const V0: usize = 28;
    let v = load(include_str!("fn_vectors/0078cde0_order.vec"), "0x0078cde0");
    let mut p = player();
    let indexed = |c: &Case| {
        let stack = &c.inputs[STACK];
        stack[0] == 3 && double(stack, 8) as i32 & natives::RETURN_INDEXED_ARRAY != 0
    };
    let pointers = |c: &Case| [word(&c.outputs[2], 0), word(&c.outputs[2], 4)];
    // With RETURNINDEXEDARRAY the array keeps the element pointers it came with.
    let untouched = pointers(v.cases.iter().find(|c| indexed(c)).expect("an indexed row"));
    assert_ne!(untouched[0], untouched[1]);
    let mut returned_this = None;
    let mut seen = [0; 2];
    for c in &v.cases {
        let stack = &c.inputs[STACK];
        let second = match stack[0] {
            3 => Value::Number(double(stack, 8)),
            5 => {
                let each: Vec<f64> = (0..3).map(|i| double(&c.inputs[V0 + i], 8)).collect();
                number_array(&p, &each)
            }
            t => panic!("case {}: options of type {t}", c.index),
        };
        let first = p.new_array(["0", "1", "2"].iter().map(|n| Value::Str((*n).into())).collect());
        let elements = [number_array(&p, &[2.0, 2.0, 2.0]), number_array(&p, &[1.0, 1.0, 1.0])];
        let this = p.new_array(elements.to_vec());
        let answer = natives::array_sort_on(&mut p, &this, &[first, second]).expect("sortOn");

        let unique = stack[0] == 3 && double(stack, 8) as i32 & natives::UNIQUE_SORT != 0;
        assert_eq!(calls(c, 0, &[28 + 12]).len(), 1 + usize::from(unique), "case {}: comparisons", c.index);
        let swapped = [untouched[1], untouched[0]];
        let expected = if indexed(c) { untouched } else { swapped };
        assert_eq!(pointers(c), expected, "case {}: the exe's array", c.index);
        let port = items(&this);
        let order = if indexed(c) { [0, 1] } else { [1, 0] };
        assert!(order.iter().zip(&port).all(|(from, item)| same_object(item, &elements[*from])), "case {}: the port's array", c.index);

        let result = &c.outputs[1];
        assert_eq!(result[0], 5, "case {}: an array answers", c.index);
        let exe_this = *returned_this.get_or_insert(word(result, 4)) == word(result, 4);
        assert_eq!(exe_this, !indexed(c), "case {}", c.index);
        assert_eq!(same_object(&answer, &this), exe_this, "case {}: {answer:?}", c.index);
        let answered = items(&answer);
        assert!(
            answered.len() == 2 && same_object(&answered[0], &elements[1]) && same_object(&answered[1], &elements[0]),
            "case {}: the answer is sorted",
            c.index
        );
        seen[usize::from(indexed(c))] += 1;
    }
    assert!(seen.iter().all(|n| *n > 0), "written back and left alone both occur: {seen:?}");
}

/// The comparison with the exe's own member lookup and number compare.
#[test]
fn fn_0078bba0_compares_field_by_field() {
    const CTX: usize = 0;
    const X: usize = 1;
    const Y: usize = 2;
    const FIELDS: usize = 11;
    const X0: usize = 16;
    const Y0: usize = 19;
    let v = load(include_str!("fn_vectors/0078bba0.vec"), "0x0078bba0");
    let mut p = player();
    let mut answers = [0; 3];
    for c in &v.cases {
        let count = word(&c.inputs[CTX], 0x14) as usize;
        assert!(count <= 3, "case {}: {count} fields", c.index);
        let fields: Vec<(Rc<str>, i32)> = ["0", "1", "2"]
            .iter()
            .enumerate()
            .take(count)
            .map(|(i, name)| ((*name).into(), word(&c.inputs[FIELDS], 4 + i * 0x1C) as i32))
            .collect();
        let element =|pointer: usize, first: usize| match c.inputs[pointer].first() {
            None => Value::Undefined,
            Some(3) => Value::Number(0.0),
            Some(5) => {
                let numbers: Vec<f64> = (0..3).map(|i| double(&c.inputs[first + i], 8)).collect();
                number_array(&p, &numbers)
            }
            Some(t) => panic!("case {}: an element of type {t}", c.index),
        };
        let (x, y) = (element(X, X0), element(Y, Y0));
        let port = natives::compare_on(&mut p, &x, &y, &fields).expect("compare");
        assert_eq!(c.output_u32(0) as i32, port, "case {}: {fields:?}", c.index);
        answers[(port.signum() + 1) as usize] += 1;
    }
    assert!(answers.iter().all(|n| *n > 0), "every answer occurs: {answers:?}");
}

/// The comparison when members are missing: which element is asked for which field, and which
/// fields are compared, under which options.
#[test]
fn fn_0078bba0_passes_over_a_missing_member() {
    const CTX: usize = 0;
    const FIELDS: usize = 5;
    /// The spec's answers of `GetMember` and of the compare, in the order of the calls.
    const FOUND: [bool; 9] = [false, true, false, true, true, true, true, true, true];
    const ORDER: [i32; 3] = [0, -1, 1];
    let v = load(include_str!("fn_vectors/0078bba0_missing.vec"), "0x0078bba0");
    for c in &v.cases {
        let count = word(&c.inputs[CTX], 0x14) as usize;
        assert!(count <= 5, "case {}: {count} fields", c.index);
        let names = ["0", "1", "2", "3", "4"];
        let fields: Vec<(Rc<str>, i32)> =
            (0..count).map(|i| (names[i].into(), word(&c.inputs[FIELDS], 4 + i * 0x1C) as i32)).collect();

        // The exe's calls as (element asked, field) and as the options of each compare.
        let exe = calls(c, 1, &[16, 28 + 12]);
        let gets: Vec<&[u8]> = exe.iter().filter(|call| call.stub == 0).map(|call| call.args).collect();
        let exe_asked: Vec<(usize, usize)> = gets
            .iter()
            .map(|args| (usize::from(word(args, 0) != word(gets[0], 0)), (word(args, 8) - word(gets[0], 8)) as usize / 4))
            .collect();
        let exe_compared: Vec<i32> = exe.iter().filter(|call| call.stub == 1).map(|call| word(call.args, 4 + 4) as i32).collect();

        let mut asked = Vec::new();
        let mut compared = Vec::new();
        let answer = natives::first_difference(
            &fields,
            |side, name| {
                let found = FOUND[asked.len()];
                asked.push((side, names.iter().position(|n| *n == name).expect("a field")));
                found.then_some(())
            },
            |(), (), options| {
                compared.push(options);
                Ok(ORDER[compared.len() - 1])
            },
        )
        .expect("compare");
        assert_eq!((exe_asked, exe_compared), (asked, compared), "case {}: {count} fields", c.index);
        assert_eq!(c.output_u32(0) as i32, answer, "case {}", c.index);
    }
}

/// The sort of `sortOn` with its own comparison, against `quick_sort` with `compare_on`: the same
/// permutation, so the same order of equal elements.
#[test]
fn fn_0078f130_sorts_in_the_exes_order() {
    const SLOTS: usize = 12;
    const ARR: usize = 7;
    const FIELDS: usize = 12;
    const NUMS: usize = 17;
    let v = load(include_str!("fn_vectors/0078f130.vec"), "0x0078f130");
    let mut p = player();
    for c in &v.cases {
        let count = word(&c.inputs[ARR], 4) as usize;
        assert!(count <= SLOTS, "case {}: {count} elements", c.index);
        let fields: Vec<(Rc<str>, i32)> = vec![("0".into(), word(&c.inputs[FIELDS], 4) as i32)];
        let values: Vec<Value> = (0..SLOTS).map(|i| number_array(&p, &[double(&c.inputs[NUMS], i * 16 + 8)])).collect();
        let pointers: Vec<u32> = c.outputs[0].chunks(4).map(|b| word(b, 0)).collect();
        // The sort permutes the pointers to the elements, which are 16 bytes apart.
        let first = *pointers.iter().min().expect("pointers");
        let exe: Vec<usize> = pointers.iter().map(|at| ((at - first) / 16) as usize).collect();
        let mut port: Vec<usize> = (0..SLOTS).collect();
        let done = natives::quick_sort(&mut port[..count], |a, b| Ok(natives::compare_on(&mut p, &values[*a], &values[*b], &fields)? < 0))
            .expect("sort");
        assert!(done, "case {}: the sort stays in the array", c.index);
        assert_eq!(exe, port, "case {}: {count} elements", c.index);
    }
}

/// An object with the members given.
fn object(p: &Player, members: &[(&str, Value)]) -> Value {
    let o = p.new_object();
    for (name, value) in members {
        o.set(name, value.clone());
    }
    Value::Object(o)
}

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

/// The member `name` of each element of `array`, as text.
fn column(p: &mut Player, array: &Value, name: &str) -> Vec<String> {
    items(array)
        .iter()
        .map(|item| {
            let value = p.get_member(item, name).expect("a member");
            p.to_text(&value).expect("text").to_string()
        })
        .collect()
}

/// `array.sortOn(names, options)` through the prototype, as a script's call finds it.
fn sort_on(p: &mut Player, array: &Value, names: &[Value], options: &[i32]) -> Value {
    let names = p.new_array(names.to_vec());
    let options = p.new_array(options.iter().map(|n| Value::Number(*n as f64)).collect());
    let method = p.get_member(array, "sortOn").expect("sortOn");
    p.call(&method, array, &[names, options]).expect("the call")
}

/// The six argument shapes of the shipped movies' calls, on made-up entries. `InitArray` pops, so
/// an array's first element is the last one the movie pushes.
#[test]
fn the_shipped_movies_calls() {
    use natives::{CASE_INSENSITIVE as CI, DESCENDING as DESC, NUMERIC};
    let mut p = player();

    // shell: DLC by date, `["year","month","day"]`, `[DESCENDING | NUMERIC]`.
    let dates = [("a", "2008", "10", "9"), ("b", "2009", "1", "2"), ("c", "2008", "9", "1"), ("d", "2008", "10", "10")];
    let entries: Vec<Value> = dates
        .iter()
        .map(|(id, y, m, d)| object(&p, &[("id", text(id)), ("year", text(y)), ("month", text(m)), ("day", text(d))]))
        .collect();
    let dlc = p.new_array(entries);
    sort_on(&mut p, &dlc, &[text("year"), text("month"), text("day")], &[DESC | NUMERIC]);
    // The year descends as a number; month and day have no options, so they ascend as text.
    assert_eq!(column(&mut p, &dlc, "id"), ["b", "d", "a", "c"]);

    // shell: DLC by name, `["mapName","missionName"]`, two `CASEINSENSITIVE`.
    let maps = [("a", "zulia", "beta"), ("b", "Maracaibo", "alpha"), ("c", "Zulia", "Alpha")];
    let entries: Vec<Value> = maps
        .iter()
        .map(|(id, map, mission)| object(&p, &[("id", text(id)), ("mapName", text(map)), ("missionName", text(mission))]))
        .collect();
    let dlc = p.new_array(entries);
    sort_on(&mut p, &dlc, &[text("mapName"), text("missionName")], &[CI, CI]);
    assert_eq!(column(&mut p, &dlc, "id"), ["b", "c", "a"]);

    // shell: the lobbies, `["status","server"]`, `[NUMERIC, CASEINSENSITIVE]`.
    let lobbies = [("10", "alpha"), ("9", "beta"), ("9", "Alpha")];
    let entries: Vec<Value> =
        lobbies.iter().map(|(status, server)| object(&p, &[("status", text(status)), ("server", text(server))])).collect();
    let lobby = p.new_array(entries);
    sort_on(&mut p, &lobby, &[text("status"), text("server")], &[NUMERIC, CI]);
    assert_eq!(column(&mut p, &lobby, "server"), ["Alpha", "beta", "alpha"]);

    // shell: the leaderboards, `["rank"]`, `[NUMERIC]`.
    let entries: Vec<Value> = ["10", "9", "1"].iter().map(|rank| object(&p, &[("rank", text(rank))])).collect();
    let board = p.new_array(entries);
    sort_on(&mut p, &board, &[text("rank")], &[NUMERIC]);
    assert_eq!(column(&mut p, &board, "rank"), ["1", "9", "10"]);

    // pause_menu: the friends, `["Online","Name"]`, `[NUMERIC | DESCENDING | CASEINSENSITIVE]`.
    let friends = [("cleo", 0.0), ("bo", 1.0), ("Abe", 1.0), ("di", 0.0)];
    let entries: Vec<Value> =
        friends.iter().map(|(name, on)| object(&p, &[("Name", text(name)), ("Online", Value::Number(*on))])).collect();
    let list = p.new_array(entries);
    sort_on(&mut p, &list, &[text("Online"), text("Name")], &[NUMERIC | DESC | CI]);
    // Online first; the names have no options: byte order, capitals before small letters.
    assert_eq!(column(&mut p, &list, "Name"), ["Abe", "bo", "cleo", "di"]);

    // SUPPORT: the boats, each an array, `[2]`, `[CASEINSENSITIVE]`.
    let entries: Vec<Value> =
        ["patrol", "Gunboat", "dinghy"].iter().map(|name| p.new_array(vec![text("id"), text("x"), text(name)])).collect();
    let boats = p.new_array(entries);
    sort_on(&mut p, &boats, &[Value::Number(2.0)], &[CI]);
    assert_eq!(column(&mut p, &boats, "2"), ["dinghy", "Gunboat", "patrol"]);

    assert!(p.missing.is_empty(), "missing: {:?}", p.missing);
}

#[test]
fn a_missing_member_is_not_an_undefined_one() {
    let mut p = player();
    let with = |p: &Player, rank: Option<Value>| {
        object(p, &rank.map(|r| vec![("rank", r)]).unwrap_or_default())
    };
    let fields: Vec<(Rc<str>, i32)> = vec![("rank".into(), 0)];
    let (none, undefined, one) = (with(&p, None), with(&p, Some(Value::Undefined)), with(&p, Some(text("1"))));
    assert_eq!(natives::compare_on(&mut p, &none, &one, &fields), Ok(0), "no member: passed over");
    assert_eq!(natives::compare_on(&mut p, &undefined, &one, &fields), Ok(1), "\"undefined\" sorts after \"1\"");
    assert_eq!(natives::compare_on(&mut p, &text("abc"), &one, &fields), Ok(0), "a string is no object");
    let inherits = p.new_object();
    let Value::Object(one_object) = &one else { panic!("an object") };
    inherits.0.borrow_mut().proto = Some(one_object.clone());
    assert_eq!(natives::compare_on(&mut p, &Value::Object(inherits), &undefined, &fields), Ok(-1), "the prototype's member");
}
