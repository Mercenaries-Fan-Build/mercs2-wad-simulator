//! Built-ins of the exe's ActionScript library that sit beside [`crate::builtins`]: `Math.sqrt`,
//! `Math.pow`, `Array.sort` and `Array.sortOn` with their option constants, and `updateAfterEvent`.
//!
//! [`install`] adds them to the `Math` object, the `Array` constructor, the array prototype and the
//! global object that [`crate::builtins::install`] made, so it runs after that.

use std::sync::Once;

use crate::avm::{to_number, Kind, Native, Player, Text, Value};

/// `Array.CASEINSENSITIVE` (the exe's table of option constants at `0xB93A18`).
pub const CASE_INSENSITIVE: i32 = 1;
/// `Array.DESCENDING` (`0xB93A20`).
pub const DESCENDING: i32 = 2;
/// `Array.UNIQUESORT` (`0xB93A38`).
pub const UNIQUE_SORT: i32 = 4;
/// `Array.RETURNINDEXEDARRAY` (`0xB93A30`).
pub const RETURN_INDEXED_ARRAY: i32 = 8;
/// `Array.NUMERIC` (`0xB93A28`).
pub const NUMERIC: i32 = 16;

/// The square root as `0x7644F0` computes it inside a movie's advance: `fsqrt` under the 64-bit
/// precision `GFxMovieRoot::Advance` sets (`_controlfp_s(.., 0, 0x30000)` at `0x7C946A`), then
/// the store to a double at `0x764540`. The root is rounded twice, to 64 bits and then to 53.
fn sqrt_extended(x: f64) -> f64 {
    if !(x > 0.0 && x.is_finite()) {
        return x.sqrt();
    }
    let bits = x.to_bits();
    let (mut mantissa, mut exponent) = match (bits >> 52) as i32 {
        0 => (bits, -1074),
        e => (bits & ((1 << 52) - 1) | (1 << 52), e - 1075),
    };
    let shift = mantissa.leading_zeros() - 11;
    mantissa <<= shift;
    exponent -= shift as i32;
    if exponent & 1 != 0 {
        mantissa <<= 1;
        exponent -= 1;
    }
    // A 64-bit root, to nearest (a square root is never a tie).
    let wide = (mantissa as u128) << 74;
    let mut root = wide.isqrt();
    if wide - root * root > root {
        root += 1;
    }
    // Then to 53 bits, ties to even.
    let dropped = 128 - root.leading_zeros() - 53;
    let rest = root & ((1 << dropped) - 1);
    let half = 1 << (dropped - 1);
    let mut kept = (root >> dropped) as u64;
    if rest > half || (rest == half && kept & 1 != 0) {
        kept += 1;
    }
    let scale = exponent / 2 - 37 + dropped as i32;
    kept as f64 * f64::from_bits(((scale + 1023) as u64) << 52)
}

/// `Math.sqrt` (`0x7644F0`): ToNumber of the first argument, then its square root.
///
/// With no argument the exe reads whatever the script stack holds below the call, which a native
/// here is not given: it logs and answers undefined.
pub fn math_sqrt(_: &mut Player, _: &Value, args: &[Value]) -> Result<Value, String> {
    let [x, ..] = args else {
        static SHORT: Once = Once::new();
        SHORT.call_once(|| println!("[unported] 0x007644f0 Math.sqrt with no argument reads the script stack below the call"));
        return Ok(Value::Undefined);
    };
    Ok(Value::Number(sqrt_extended(to_number(x))))
}

/// The C runtime's `pow` as `_CIpow` answers it: a NaN operand comes back quieted, the base's
/// before the exponent's, also for `pow(1, NaN)` and `pow(NaN, 0)`, where the C standard says 1.
/// Every other pair takes the host's `pow`, which is not the runtime's table algorithm and can
/// differ from it in the last bit.
fn runtime_pow(x: f64, y: f64) -> f64 {
    for operand in [x, y] {
        if operand.is_nan() {
            return f64::from_bits(operand.to_bits() | 1 << 51);
        }
    }
    x.powf(y)
}

/// `Math.pow` (`0x764850`): ToNumber of both arguments, then the C runtime's `_CIpow` (`0xA73A6E`),
/// the first to the power of the second.
///
/// With fewer than two arguments the exe reads whatever the script stack holds below the call,
/// which a native here is not given: it logs and answers undefined.
pub fn math_pow(_: &mut Player, _: &Value, args: &[Value]) -> Result<Value, String> {
    let [x, y, ..] = args else {
        static SHORT: Once = Once::new();
        SHORT.call_once(|| println!("[unported] 0x00764850 Math.pow with fewer than two arguments reads the script stack below the call"));
        return Ok(Value::Undefined);
    };
    Ok(Value::Number(runtime_pow(to_number(x), to_number(y))))
}

/// `updateAfterEvent` (`0x6C8210`, the single byte `ret`): does nothing.
pub fn update_after_event(_: &mut Player, _: &Value, _: &[Value]) -> Result<Value, String> {
    Ok(Value::Undefined)
}

/// The exe's double to int (`0x9EE780` with `[0x19F9000]` set: `cvttsd2si`): towards zero, and
/// `i32::MIN` for NaN and for what does not fit.
fn truncate(n: f64) -> i32 {
    if n > -2_147_483_649.0 && n < 2_147_483_648.0 {
        n as i32
    } else {
        i32::MIN
    }
}

/// `0x78B710`: a string that is a number from its first character to its last, as the C runtime's
/// `strtod` reads one. It must start with a digit, a sign or a point; `d` marks an exponent too.
#[doc(hidden)]
pub fn whole_number(text: &str) -> Option<f64> {
    let b = text.as_bytes();
    let digits = |from: usize| b[from.min(b.len())..].iter().take_while(|c| c.is_ascii_digit()).count();
    let mut at = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if b.get(at) == Some(&b'.') {
        fraction = digits(at + 1);
        at += 1 + fraction;
    }
    if whole + fraction == 0 {
        return None;
    }
    if matches!(b.get(at), Some(b'e' | b'E' | b'd' | b'D')) {
        let sign = usize::from(matches!(b.get(at + 1), Some(b'+' | b'-')));
        let power = digits(at + 1 + sign);
        if power == 0 {
            return None;
        }
        at += 1 + sign + power;
    }
    if at != b.len() {
        return None;
    }
    text.replace(['d', 'D'], "e").parse().ok()
}

/// The exe's comparison of two elements when `Array.sort` has no compare function (`0x78B760`):
/// negative, zero or positive as `x` sorts before, with or after `y`.
///
/// With [`NUMERIC`], two elements that are numbers, or strings that are numbers throughout, compare
/// as doubles, NaN equal to everything. Every other pair compares as strings, byte by byte, with
/// ASCII case folded under [`CASE_INSENSITIVE`]. [`DESCENDING`] negates the answer.
pub fn compare(p: &mut Player, x: &Value, y: &Value, options: i32) -> Result<i32, String> {
    let order = 'order: {
        if options & NUMERIC != 0 {
            let mut number = |v: &Value| -> Result<Option<f64>, String> {
                Ok(match v {
                    Value::Number(n) => Some(*n),
                    other => whole_number(&p.to_text(other)?),
                })
            };
            let (a, b) = (number(x)?, number(y)?);
            if let (Some(a), Some(b)) = (a, b) {
                break 'order i32::from(a > b) - i32::from(a < b);
            }
        }
        let (a, b) = (p.to_text(x)?, p.to_text(y)?);
        if options & CASE_INSENSITIVE != 0 {
            a.bytes().map(|c| c.to_ascii_lowercase()).cmp(b.bytes().map(|c| c.to_ascii_lowercase())) as i32
        } else {
            a.as_bytes().cmp(b.as_bytes()) as i32
        }
    };
    Ok(if options & DESCENDING != 0 { -order } else { order })
}

/// The exe's sort (`0x78EE90`): a quicksort that takes the middle element as its pivot and keeps
/// the ranges still to do on a stack, the larger side of each split there and the smaller done
/// first; ranges of nine or fewer are insertion sorted. It is not stable.
///
/// `less` answers whether its first argument sorts before its second; its error is handed back. The
/// exe's scans have no bounds, so a `less` that contradicts itself walks off the array there; here
/// the sort stops and answers `false`, with `items` partly sorted.
pub fn quick_sort<T>(items: &mut [T], mut less: impl FnMut(&T, &T) -> Result<bool, String>) -> Result<bool, String> {
    let mut stack = Vec::new();
    let (mut base, mut limit) = (0, items.len());
    loop {
        if limit - base > 9 {
            items.swap(base, base + (limit - base) / 2);
            let (mut i, mut j) = (base + 1, limit - 1);
            if less(&items[j], &items[i])? {
                items.swap(j, i);
            }
            if less(&items[base], &items[i])? {
                items.swap(base, i);
            }
            if less(&items[j], &items[base])? {
                items.swap(base, j);
            }
            loop {
                loop {
                    i += 1;
                    let Some(item) = items.get(i) else { return Ok(false) };
                    if !less(item, &items[base])? {
                        break;
                    }
                }
                loop {
                    let Some(below) = j.checked_sub(1) else { return Ok(false) };
                    j = below;
                    if !less(&items[base], &items[j])? {
                        break;
                    }
                }
                if i > j {
                    break;
                }
                items.swap(i, j);
            }
            // The scans stop inside the range for a `less` that is consistent.
            if j < base || i > limit {
                return Ok(false);
            }
            items.swap(base, j);
            if j - base > limit - i {
                stack.push((base, j));
                base = i;
            } else {
                stack.push((i, limit));
                limit = j;
            }
        } else {
            let (mut j, mut i) = (base, base + 1);
            while i < limit {
                while less(&items[j + 1], &items[j])? {
                    items.swap(j + 1, j);
                    if j == base {
                        break;
                    }
                    j -= 1;
                }
                j = i;
                i += 1;
            }
            match stack.pop() {
                Some(range) => (base, limit) = range,
                None => return Ok(true),
            }
        }
    }
}

/// The elements of `v`, when it is an array.
fn elements(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::Object(o) => match &o.0.borrow().kind {
            Kind::Array(items) => Some(items.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// How `sort` and `sortOn` end (`0x78CAA0` and `0x78CDE0` alike). A copy of the array is sorted by
/// `order` with [`quick_sort`]; then
///
/// * with [`UNIQUE_SORT`], two equal neighbours answer 0 and the array stays as it was;
/// * with [`RETURN_INDEXED_ARRAY`], the sorted copy is the answer (values, not indices) and the
///   array stays as it was;
/// * otherwise the array takes the sorted order and is the answer.
fn sort_and_answer(
    p: &mut Player,
    this: &Value,
    mut sorted: Vec<Value>,
    options: i32,
    mut order: impl FnMut(&mut Player, &Value, &Value) -> Result<i32, String>,
) -> Result<Value, String> {
    if !quick_sort(&mut sorted, |a, b| Ok(order(p, a, b)? < 0))? {
        static CONTRADICTION: Once = Once::new();
        CONTRADICTION.call_once(|| println!("[unported] 0x0078ee90/0x0078f130 a sort left the array as it was: the comparison contradicts itself, and the exe's sort would leave the array"));
        return Ok(Value::Undefined);
    }
    if options & UNIQUE_SORT != 0 {
        for pair in sorted.windows(2) {
            if order(p, &pair[0], &pair[1])? == 0 {
                return Ok(Value::Number(0.0));
            }
        }
    }
    if options & RETURN_INDEXED_ARRAY != 0 {
        return Ok(p.new_array(sorted));
    }
    if let Value::Object(o) = this {
        o.0.borrow_mut().kind = Kind::Array(sorted);
    }
    Ok(this.clone())
}

/// `Array.sort` (`0x78CAA0`). The options are the first argument, a number. The elements are sorted
/// with [`compare`]; [`UNIQUE_SORT`] and [`RETURN_INDEXED_ARRAY`] act as in [`array_sort_on`].
///
/// The form whose first argument is a compare function is not built: it logs, leaves the array and
/// answers undefined.
pub fn array_sort(p: &mut Player, this: &Value, args: &[Value]) -> Result<Value, String> {
    let Some(items) = elements(this) else { return Err("an Array method on something else".into()) };
    let options = match args.first() {
        None => 0,
        Some(Value::Object(o)) if matches!(o.0.borrow().kind, Kind::Script(_) | Kind::Native(_)) => {
            static FUNCTION: Once = Once::new();
            FUNCTION.call_once(|| println!("[unported] 0x0078b760 Array.sort with a compare function"));
            return Ok(Value::Undefined);
        }
        Some(v) => truncate(to_number(v)),
    };
    sort_and_answer(p, this, items, options, |p, a, b| compare(p, a, b, options))
}

/// The member `name` of an array element, as `sortOn`'s comparison asks an object for it: `None`
/// when the element has no such member, and when it is not an object at all.
///
/// An array answers every name made of digits (`0x78DB90`, `atoi` through `0x78DA40`), past its end
/// with undefined, and `length` with its size. Any other object answers what it or its prototype
/// chain holds (`0x7862C0`).
fn member(element: &Value, name: &str) -> Option<Value> {
    let Value::Object(o) = element else { return None };
    if let Kind::Array(items) = &o.0.borrow().kind {
        if name.bytes().all(|c| c.is_ascii_digit()) {
            // `atoi` of no characters is 0; more digits than fit are past any end.
            let index = if name.is_empty() { Some(0) } else { name.parse::<usize>().ok() };
            return Some(index.and_then(|i| items.get(i).cloned()).unwrap_or(Value::Undefined));
        }
        if name == "length" {
            return Some(Value::Number(items.len() as f64));
        }
    }
    if name == "__proto__" {
        return Some(o.0.borrow().proto.clone().map_or(Value::Undefined, Value::Object));
    }
    o.get(name)
}

/// The loop of `sortOn`'s comparison (`0x78BBA0`): the fields in the order given, until one tells
/// the two elements apart. `ask(0, name)` asks the first element for a member and `ask(1, name)`
/// the second; a field the first lacks is not asked of the second, and a field either lacks is
/// passed over, so elements that differ in no field both have are equal. `order` compares the two
/// members under the field's options.
#[doc(hidden)]
pub fn first_difference<T>(
    fields: &[(Text, i32)],
    mut ask: impl FnMut(usize, &str) -> Option<T>,
    mut order: impl FnMut(&T, &T, i32) -> Result<i32, String>,
) -> Result<i32, String> {
    for (name, options) in fields {
        let Some(a) = ask(0, name) else { continue };
        let Some(b) = ask(1, name) else { continue };
        let answer = order(&a, &b, *options)?;
        if answer != 0 {
            return Ok(answer);
        }
    }
    Ok(0)
}

/// The comparison of `sortOn` (`0x78BBA0`): [`first_difference`] of the two elements' members, each
/// compared by [`compare`]. An element that is not an object has no member, so every field is passed
/// over.
#[doc(hidden)]
pub fn compare_on(p: &mut Player, x: &Value, y: &Value, fields: &[(Text, i32)]) -> Result<i32, String> {
    first_difference(fields, |side, name| member([x, y][side], name), |a, b, options| compare(p, a, b, options))
}

/// What `sortOn`'s arguments ask for: each field name with its options, and the one options number
/// for the whole call (0 when the second argument is an array or absent).
///
/// The first argument is one field name, or an array of names. The second is one options number for
/// every field, or an array that gives the options of the field at the same place: a field past its
/// end has none, and what it holds past the last name is not read.
#[doc(hidden)]
pub fn sort_on_arguments(p: &mut Player, first: &Value, second: Option<&Value>) -> Result<(Vec<(Text, i32)>, i32), String> {
    let names = elements(first).unwrap_or_else(|| vec![first.clone()]);
    let mut fields = Vec::with_capacity(names.len());
    for name in &names {
        fields.push((p.to_text(name)?, 0));
    }
    let mut whole = 0;
    if let Some(second) = second {
        match elements(second) {
            Some(each) => {
                for (field, options) in fields.iter_mut().zip(&each) {
                    field.1 = truncate(to_number(options));
                }
            }
            None => {
                whole = truncate(to_number(second));
                for field in &mut fields {
                    field.1 = whole;
                }
            }
        }
    }
    Ok((fields, whole))
}

/// `Array.prototype.sortOn` (`0x78CDE0`), its arguments read by [`sort_on_arguments`].
///
/// [`UNIQUE_SORT`] and [`RETURN_INDEXED_ARRAY`] count only in the one number for the whole call
/// (`0x78D0E1` is the only write of the word `0x78D1E4` and `0x78D218` test), never inside an array
/// of options. With no argument the answer is undefined and the array stays as it was.
///
/// The elements are sorted with [`compare_on`]. The exe's sort (`0x78F130`) is the algorithm of
/// [`quick_sort`].
///
/// An element that is a movie clip or a text field is not built: it logs, leaves the array and
/// answers undefined.
pub fn array_sort_on(p: &mut Player, this: &Value, args: &[Value]) -> Result<Value, String> {
    let Some(items) = elements(this) else { return Err("an Array method on something else".into()) };
    let Some(first) = args.first() else { return Ok(Value::Undefined) };
    let (fields, whole) = sort_on_arguments(p, first, args.get(1))?;
    if items.iter().any(|v| matches!(v, Value::Clip(_) | Value::Field(..))) {
        static CHARACTER: Once = Once::new();
        CHARACTER.call_once(|| println!("[unported] 0x0078bba0 Array.sortOn of movie clips or text fields"));
        return Ok(Value::Undefined);
    }
    sort_and_answer(p, this, items, whole, |p, a, b| compare_on(p, a, b, &fields))
}

/// Add this module's built-ins to what [`crate::builtins::install`] made: `Math.sqrt` and
/// `Math.pow` (the table `0x7649F0` installs), `Array.prototype.sort` and `sortOn` (`0x78E310`) with
/// the option constants on `Array` (`0x78E260`), and `updateAfterEvent` (`0x7677F0`). `sortOn`
/// takes the place of the one [`crate::builtins::install`] put on the array prototype.
pub fn install(p: &mut Player) {
    let array_proto = p.protos()[2].clone();
    let sort = p.native(array_sort);
    array_proto.set("sort", sort);
    let sort_on = p.native(array_sort_on);
    array_proto.set("sortOn", sort_on);
    let after = p.native(update_after_event);
    p.global.set("updateAfterEvent", after);
    let (Some(Value::Object(math)), Some(Value::Object(array))) = (p.global.get("Math"), p.global.get("Array")) else {
        println!("natives::install: Math and Array are not made yet; it runs after builtins::install");
        return;
    };
    for (name, f) in [("sqrt", math_sqrt as Native), ("pow", math_pow)] {
        let native = p.native(f);
        math.set(name, native);
    }
    for (name, value) in [
        ("CASEINSENSITIVE", CASE_INSENSITIVE),
        ("DESCENDING", DESCENDING),
        ("UNIQUESORT", UNIQUE_SORT),
        ("RETURNINDEXEDARRAY", RETURN_INDEXED_ARRAY),
        ("NUMERIC", NUMERIC),
    ] {
        array.set(name, Value::Number(value as f64));
    }
}
