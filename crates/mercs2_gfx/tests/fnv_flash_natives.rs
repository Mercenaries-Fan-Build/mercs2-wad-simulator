//! `mercs2_gfx::natives` against the exe's own bytes (the vectors beside this file), and through
//! script code on a real [`Player`].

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

    pub fn double(b: &[u8], at: usize) -> f64 {
        f64::from_le_bytes(b[at..at + 8].try_into().expect("a double is 8 bytes"))
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, its top bit clear.
    fn is_signalling(x: f64) -> bool {
        x.is_nan() && x.to_bits() & (1 << 51) == 0
    }

    /// The exe's result value `block` (type byte 3, the double at +8) against the port's number.
    ///
    /// Two allowances for what this machine or the emulator does otherwise than an x86: an invalid
    /// operation gives `0x7FF8…` here and `0xFFF8…` there; and the emulator keeps a signalling
    /// NaN through `fld`, where the processor quiets it, so on a row with a signalling input the
    /// quiet bit of a NaN is not compared.
    pub fn same_number(c: &Case, inputs: &[f64], port: Value) {
        let block = &c.outputs[0];
        assert_eq!(block[0], 3, "case {}: the exe writes a number", c.index);
        let Value::Number(port) = port else { panic!("case {}: the port answers {port:?}", c.index) };
        let (mut exe, mut got) = (double(block, 8).to_bits(), port.to_bits());
        if exe == 0xFFF8_0000_0000_0000 && got == 0x7FF8_0000_0000_0000 {
            return;
        }
        if inputs.iter().any(|x| is_signalling(*x)) && double(block, 8).is_nan() && port.is_nan() {
            exe |= 1 << 51;
            got |= 1 << 51;
        }
        assert_eq!(exe, got, "case {}: inputs {inputs:?}", c.index);
    }

    pub fn player() -> Player {
        let mut p = Player::new(Movie::new(Rc::new(MovieDef::default())).expect("movie")).expect("player");
        natives::install(&mut p);
        p
    }
}

use support::{double, load, player, same_number};

#[test]
fn fn_007644f0_64_sqrt_inside_a_movies_advance() {
    let v = load(include_str!("fn_vectors/007644f0_64.vec"), "0x007644f0");
    let mut p = player();
    let mut twice_rounded = 0;
    for c in &v.cases {
        let x = double(&c.inputs[4], 8);
        let port = natives::math_sqrt(&mut p, &Value::Undefined, &[Value::Number(x)]).expect("sqrt");
        if let Value::Number(n) = port {
            twice_rounded += usize::from(!n.is_nan() && n.to_bits() != x.sqrt().to_bits());
        }
        same_number(c, &[x], port);
    }
    assert!(twice_rounded > 0, "no row tells the 64-bit root from the 53-bit one");
}

/// The squares, the exponent the shipped movies pass. One row is not the port's: the runtime's
/// table algorithm lands one unit in the last place from the correctly rounded square. The row is
/// held to both values exactly, so the native is only part ported.
#[test]
fn fn_00764850_sq64_pow_of_two_but_for_the_runtimes_last_bit_on_one_row() {
    /// The base, what the exe answers, what the port answers.
    const APART: (u64, u64, u64) = (0xC09D_3DD5_4387_69A8, 0x414A_B88A_0504_2F4C, 0x414A_B88A_0504_2F4D);
    let v = load(include_str!("fn_vectors/00764850_sq64.vec"), "0x00764850");
    let mut p = player();
    let mut apart = 0;
    for c in &v.cases {
        let (y, x) = (double(&c.inputs[4], 8), double(&c.inputs[4], 24));
        let port = natives::math_pow(&mut p, &Value::Undefined, &[Value::Number(x), Value::Number(y)]).expect("pow");
        match port {
            Value::Number(n) if x.to_bits() == APART.0 => {
                assert_eq!((double(&c.outputs[0], 8).to_bits(), n.to_bits()), (APART.1, APART.2), "case {}", c.index);
                apart += 1;
            }
            port => same_number(c, &[x, y], port),
        }
    }
    assert_eq!(apart, 1);
}

#[test]
fn fn_00764850_gen64_pow_general() {
    let v = load(include_str!("fn_vectors/00764850_gen64.vec"), "0x00764850");
    let mut p = player();
    for c in &v.cases {
        let (y, x) = (double(&c.inputs[4], 8), double(&c.inputs[4], 24));
        let port = natives::math_pow(&mut p, &Value::Undefined, &[Value::Number(x), Value::Number(y)]).expect("pow");
        same_number(c, &[x, y], port);
    }
}

#[test]
fn fn_006c8210_update_after_event_writes_nothing() {
    let v = load(include_str!("fn_vectors/006c8210.vec"), "0x006c8210");
    let mut p = player();
    for c in &v.cases {
        assert_eq!(c.outputs[0], c.inputs[1], "case {}: the exe leaves the result value alone", c.index);
        let port = natives::update_after_event(&mut p, &Value::Undefined, &[]).expect("updateAfterEvent");
        assert!(matches!(port, Value::Undefined), "case {}: {port:?}", c.index);
    }
}

#[test]
fn fn_0078b760_compares_two_numbers() {
    let v = load(include_str!("fn_vectors/0078b760.vec"), "0x0078b760");
    let mut p = player();
    for c in &v.cases {
        let options = i32::from(c.inputs[0][4]);
        let (x, y) = (double(&c.inputs[1], 8), double(&c.inputs[2], 8));
        let port = natives::compare(&mut p, &Value::Number(x), &Value::Number(y), options).expect("compare");
        assert_eq!(c.output_u32(0) as i32, port, "case {}: {x:?} against {y:?}, options {options}", c.index);
    }
}

#[test]
fn fn_0078b710_reads_a_whole_number() {
    let v = load(include_str!("fn_vectors/0078b710.vec"), "0x0078b710");
    for c in &v.cases {
        let bytes = &c.inputs[0];
        let end = bytes.iter().position(|b| *b == 0).expect("a terminated string");
        let text = std::str::from_utf8(&bytes[..end]).expect("ascii");
        let exe = (c.output_u32(0) & 0xFF != 0).then(|| double(&c.outputs[1], 0).to_bits());
        assert_eq!(exe, natives::whole_number(text).map(f64::to_bits), "case {}: {text:?}", c.index);
    }
}

#[test]
fn fn_0078ee90_sorts_in_the_exes_order() {
    const SLOTS: usize = 24;
    let v = load(include_str!("fn_vectors/0078ee90.vec"), "0x0078ee90");
    let mut p = player();
    for c in &v.cases {
        let options = c.input_u32(1) as i32;
        let n = u32::from_le_bytes(c.inputs[7][4..8].try_into().expect("a count")) as usize;
        assert!(n <= SLOTS, "case {}: {n} elements", c.index);
        let values: Vec<Value> = (0..SLOTS).map(|i| Value::Number(double(&c.inputs[9], i * 16 + 8))).collect();
        let pointers: Vec<u32> = c.outputs[0].chunks(4).map(|w| u32::from_le_bytes(w.try_into().expect("a pointer"))).collect();
        // The sort permutes the pointers to the values, which are 16 bytes apart.
        let first = *pointers.iter().min().expect("pointers");
        let exe: Vec<usize> = pointers.iter().map(|at| ((at - first) / 16) as usize).collect();
        let mut port: Vec<usize> = (0..SLOTS).collect();
        let done = natives::quick_sort(&mut port[..n], |a, b| Ok(natives::compare(&mut p, &values[*a], &values[*b], options)? < 0)).expect("sort");
        assert!(done, "case {}: the sort stays in the array", c.index);
        assert_eq!(exe, port, "case {}: {n} elements", c.index);
    }
}

/// AVM1 code written by hand.
#[derive(Default)]
struct Code(Vec<u8>);

impl Code {
    fn action(&mut self, op: u8) -> &mut Code {
        self.0.push(op);
        self
    }

    fn push(&mut self, data: Vec<u8>) -> &mut Code {
        self.0.push(0x96);
        self.0.extend((data.len() as u16).to_le_bytes());
        self.0.extend(data);
        self
    }

    fn string(&mut self, s: &str) -> &mut Code {
        self.push([&[0u8], s.as_bytes(), &[0]].concat())
    }

    fn int(&mut self, n: i32) -> &mut Code {
        self.push([&[7u8], &n.to_le_bytes()[..]].concat())
    }

    /// The variable `name`, on the stack.
    fn get(&mut self, name: &str) -> &mut Code {
        self.string(name).action(0x1C)
    }
}

#[test]
fn scripts_reach_the_four_built_ins() {
    let mut p = player();
    let mut c = Code::default();
    // root = Math.sqrt(16); square = Math.pow(3, 2);
    c.string("root").int(16).int(1).get("Math").string("sqrt").action(0x52).action(0x1D);
    c.string("square").int(2).int(3).int(2).get("Math").string("pow").action(0x52).action(0x1D);
    // list = [10, 9, 1]; list.sort(); asText = list.join(); list.sort(Array.NUMERIC); asNumbers = list.join();
    c.string("list").int(1).int(9).int(10).int(3).action(0x42).action(0x1D);
    c.int(0).get("list").string("sort").action(0x52).action(0x17);
    c.string("asText").int(0).get("list").string("join").action(0x52).action(0x1D);
    c.get("Array").string("NUMERIC").action(0x4E).int(1).get("list").string("sort").action(0x52).action(0x17);
    c.string("asNumbers").int(0).get("list").string("join").action(0x52).action(0x1D);
    // after = updateAfterEvent();
    c.string("after").int(0).string("updateAfterEvent").action(0x3D).action(0x1D);
    c.action(0);
    p.run_action(0, Rc::new(c.0)).expect("the script runs");

    let number = |p: &mut Player, name: &str| match p.get_variable(name).expect("a variable") {
        Value::Number(n) => n,
        other => panic!("{name} is {other:?}"),
    };
    let text = |p: &mut Player, name: &str| match p.get_variable(name).expect("a variable") {
        Value::Str(s) => s.to_string(),
        other => panic!("{name} is {other:?}"),
    };
    assert_eq!(number(&mut p, "root"), 4.0);
    assert_eq!(number(&mut p, "square"), 9.0);
    assert_eq!(text(&mut p, "asText"), "1,10,9", "without options the elements sort as text");
    assert_eq!(text(&mut p, "asNumbers"), "1,9,10");
    assert!(matches!(p.get_variable("after").expect("after"), Value::Undefined));
    assert!(p.missing.is_empty(), "missing: {:?}", p.missing);
}

#[test]
fn an_elements_failing_to_string_stops_the_sort() {
    fn fails(_: &mut Player, _: &Value, _: &[Value]) -> Result<Value, String> {
        Err("toString failed".into())
    }
    let mut p = player();
    let element = p.new_object();
    element.set("toString", p.native(fails));
    let array = p.new_array(vec![Value::Object(element.clone()), Value::Object(element)]);
    assert_eq!(natives::array_sort(&mut p, &array, &[]).expect_err("the script's error"), "toString failed");
}

#[test]
fn array_sort_options_and_answers() {
    let mut p = player();
    let numbers = |p: &Player, n: &[f64]| p.new_array(n.iter().map(|n| Value::Number(*n)).collect());
    let items = |v: &Value| -> Vec<f64> {
        let Value::Object(o) = v else { panic!("an array, not {v:?}") };
        let Kind::Array(items) = &o.0.borrow().kind else { panic!("an array") };
        items.iter().map(|v| if let Value::Number(n) = v { *n } else { panic!("a number, not {v:?}") }).collect()
    };
    let sort = |p: &mut Player, a: &Value, options: i32| natives::array_sort(p, a, &[Value::Number(options as f64)]).expect("sort");

    let a = numbers(&p, &[2.0, 10.0, 1.0]);
    let answer = sort(&mut p, &a, natives::NUMERIC | natives::DESCENDING);
    assert_eq!((items(&answer), items(&a)), (vec![10.0, 2.0, 1.0], vec![10.0, 2.0, 1.0]));

    let a = numbers(&p, &[2.0, 10.0, 1.0]);
    let answer = sort(&mut p, &a, natives::NUMERIC | natives::RETURN_INDEXED_ARRAY);
    assert_eq!((items(&answer), items(&a)), (vec![1.0, 2.0, 10.0], vec![2.0, 10.0, 1.0]), "the sorted values; the array keeps its order");

    let a = numbers(&p, &[2.0, 1.0, 2.0]);
    let answer = sort(&mut p, &a, natives::NUMERIC | natives::UNIQUE_SORT);
    assert!(matches!(answer, Value::Number(n) if n == 0.0), "two equal elements: {answer:?}");
    assert_eq!(items(&a), [2.0, 1.0, 2.0]);
}
