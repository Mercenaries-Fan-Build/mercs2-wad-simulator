//! The exe's statically linked Lua 5.1 parser (lparser.c, 0x86DDC0..0x86FE80) against the vendored C Lua of this crate.
//!
//! The vendored parser's functions are `static`: the only entry to them is `luaL_loadbuffer` / `lua_load`. A test therefore
//! feeds the vendored parser a source text that makes the lexer hand over exactly the token the exe function was given, and
//! compares what Lua can observe: whether the chunk compiles, the error message, and what the compiled function returns when
//! it runs on chosen inputs. The vectors file is the exe's machine code run in the emulator
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`, `mercs2_probe fn-vectors <spec> --image <mercs2_unpacked.exe> --out <vec>`).

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and for the image above, and that every case returned.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        let other = v.cases.iter().filter(|c| c.end != End::Returned).count();
        assert_eq!(other, 0, "every case must return");
        v
    }
}

/// The vendored parser, driven through `luaL_loadbuffer`.
mod port {
    use mercs2_luac::sys::*;
    use std::os::raw::c_char;

    pub struct State(pub *mut lua_State);

    impl State {
        pub fn new() -> State {
            // SAFETY: a fresh state; no library is opened.
            State(unsafe { luaL_newstate() })
        }
    }

    impl Drop for State {
        fn drop(&mut self) {
            // SAFETY: the state is ours and nothing refers to it any more.
            unsafe { lua_close(self.0) }
        }
    }

    /// Compile `src` as the chunk `=c`: `Ok` with the function on the stack, or the error message.
    pub fn compile(l: *mut lua_State, src: &[u8]) -> Result<(), String> {
        // SAFETY: `l` is a live state and `src` outlives the call.
        unsafe {
            let st = luaL_loadbuffer(l, src.as_ptr().cast::<c_char>(), src.len(), c"=c".as_ptr());
            if st == 0 {
                return Ok(());
            }
            let mut n = 0usize;
            let p = lua_tolstring(l, -1, &mut n);
            let m = String::from_utf8_lossy(std::slice::from_raw_parts(p.cast::<u8>(), n)).into_owned();
            lua_settop(l, 0);
            Err(m)
        }
    }

    /// One input of the probe: the globals `a` and `b`.
    #[derive(Clone, Copy)]
    pub enum V {
        Nil,
        Bool(bool),
        Num(f32),
    }

    unsafe fn push(l: *mut lua_State, v: V) {
        match v {
            V::Nil => lua_pushnil(l),
            V::Bool(b) => lua_pushboolean(l, b as i32),
            V::Num(n) => lua_pushnumber(l, n),
        }
    }

    /// Run the compiled function on top of the stack with `a`, `b` set and describe the single result (or the failure).
    pub fn run(l: *mut lua_State, a: V, b: V) -> String {
        // SAFETY: the function is on top of `l`'s stack; every push is popped again.
        unsafe {
            push(l, a);
            lua_setglobal(l, c"a".as_ptr());
            push(l, b);
            lua_setglobal(l, c"b".as_ptr());
            lua_pushvalue(l, -1);
            if lua_pcall(l, 0, 1, 0) != 0 {
                lua_settop(l, -2);
                return "ERR".into();
            }
            let t = lua_type(l, -1);
            let s = match t {
                LUA_TNIL => "nil".to_string(),
                LUA_TBOOLEAN => format!("b{}", lua_toboolean(l, -1)),
                LUA_TNUMBER => format!("n{:08x}", lua_tonumber(l, -1).to_bits()),
                LUA_TSTRING => {
                    let mut n = 0usize;
                    let p = lua_tolstring(l, -1, &mut n);
                    format!("s{}", String::from_utf8_lossy(std::slice::from_raw_parts(p.cast::<u8>(), n)))
                }
                _ => format!("t{t}"),
            };
            lua_settop(l, -2);
            s
        }
    }
}

use mercs2_luac::sys::lua_settop;
use port::{State, V};

/// The exe's token values (llex.h `RESERVED`): 257 `and` .. 277 `while`, 278 `..`, 279 `...`, 280 `==`, 281 `>=`, 282 `<=`,
/// 283 `~=`, 284 number, 285 name, 286 string, 287 end of stream. The exe's own tests (0x86E0.. `0x107` false, `0x109` function,
/// `0x10D` nil, `0x113` true, `0x116` concat, `0x11F` eos) use the same numbers.
const RESERVED: [&str; 27] = [
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local", "nil", "not", "or", "repeat",
    "return", "then", "true", "until", "while", "..", "...", "==", ">=", "<=", "~=",
];
const TK_NUMBER: i64 = 0x11c;
const TK_NAME: i64 = 0x11d;
const TK_STRING: i64 = 0x11e;
const TK_EOS: i64 = 0x11f;
const TK_END: i64 = 0x106;

/// The source text that makes the vendored lexer return token `tok`; `None` for a value the lexer never returns (letters,
/// digits, `_`, white space and quotes start names, numbers, strings or are skipped; 256 and everything past 287 or negative
/// is no token).
fn text(tok: i64) -> Option<Vec<u8>> {
    match tok {
        0x101..=0x11b => Some(RESERVED[(tok - 0x101) as usize].as_bytes().to_vec()),
        TK_NUMBER => Some(b"1".to_vec()),
        TK_NAME => Some(b"n".to_vec()),
        TK_STRING => Some(b"'s'".to_vec()),
        TK_EOS => Some(Vec::new()),
        0..=255 => {
            let c = tok as u8;
            let skipped = c.is_ascii_alphanumeric() || c == b'_' || (9..=13).contains(&c) || c == b' ' || c == b'"' || c == b'\'';
            if skipped {
                None
            } else {
                Some(vec![c])
            }
        }
        _ => None,
    }
}

/// What the vendored lexer calls the token in a syntax error (`luaX_token2str`, llex.c).
fn display(tok: i64) -> String {
    match tok {
        TK_EOS => "<eof>".into(),
        0..=255 => {
            let c = tok as u8;
            if c.is_ascii_control() {
                format!("char({c})")
            } else {
                // SAFETY of the lossy conversion: a byte >= 128 is shown as the byte; the message compares as lossy text.
                String::from_utf8_lossy(&[c]).into_owned()
            }
        }
        _ => String::from_utf8_lossy(&text(tok).unwrap_or_default()).into_owned(),
    }
}

/// The inputs the operator probe runs on: they separate every operator of the language from every other (arithmetic, order,
/// equality, concatenation, `and`, `or`) and make the arithmetic ones fail on `nil`.
fn pairs() -> Vec<(V, V)> {
    vec![
        (V::Num(7.0), V::Num(3.0)),
        (V::Num(3.0), V::Num(7.0)),
        (V::Num(5.0), V::Num(5.0)),
        (V::Num(2.0), V::Num(10.0)),
        (V::Nil, V::Num(3.0)),
        (V::Bool(false), V::Num(3.0)),
        (V::Bool(true), V::Num(3.0)),
        (V::Num(0.0), V::Num(3.0)),
    ]
}

/// What the vendored C does with `return a <src> b` over `pairs()`: the compile error, or the result per pair.
fn signature(src: &[u8]) -> String {
    let st = State::new();
    let l = st.0;
    let mut full = b"return a ".to_vec();
    full.extend_from_slice(src);
    if !src.is_empty() {
        full.extend_from_slice(b" b");
    }
    let sig = match port::compile(l, &full) {
        Err(_) => "COMPILE-ERR".to_string(),
        Ok(()) => pairs().iter().map(|(a, b)| port::run(l, *a, *b)).collect::<Vec<_>>().join("|"),
    };
    // SAFETY: `l` is live.
    unsafe { lua_settop(l, 0) };
    sig
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86EF80 getbinopr

/// The binary operators in the order of lcode.h `BinOpr` (`OPR_ADD`..`OPR_OR`); the exe's value `e` < 15 names the operator
/// at this index, 15 is `OPR_NOBINOPR`.
const BINOPS: [&str; 15] = ["+", "-", "*", "/", "%", "^", "..", "~=", "==", "<", "<=", ">", ">=", "and", "or"];
/// The enumerator of each entry of `BINOPS`, then the "not an operator" value.
const BINOPR_NAMES: [&str; 16] = [
    "OPR_ADD", "OPR_SUB", "OPR_MUL", "OPR_DIV", "OPR_MOD", "OPR_POW", "OPR_CONCAT", "OPR_NE", "OPR_EQ", "OPR_LT", "OPR_LE",
    "OPR_GT", "OPR_GE", "OPR_AND", "OPR_OR", "OPR_NOBINOPR",
];

/// What `a <op> b` gives for (a, b) = (7, 3), (3, 7), (5, 5), the first three of `pairs()`, per entry of `BINOPS`: the
/// results `port::run` describes. No two operators give the same three.
fn expected_results() -> [[String; 3]; 15] {
    let n = |x: [f32; 3]| x.map(|v| format!("n{:08x}", v.to_bits()));
    let b = |x: [u8; 3]| x.map(|v| format!("b{v}"));
    [
        n([10.0, 10.0, 10.0]),
        n([4.0, -4.0, 0.0]),
        n([21.0, 21.0, 25.0]),
        n([7.0 / 3.0, 3.0 / 7.0, 1.0]),
        n([1.0, 3.0, 0.0]),
        n([343.0, 2187.0, 3125.0]),
        ["73", "37", "55"].map(|s| format!("s{s}")),
        b([1, 1, 0]),
        b([0, 0, 1]),
        b([0, 1, 0]),
        b([0, 1, 1]),
        b([1, 0, 0]),
        b([1, 0, 1]),
        n([3.0, 7.0, 5.0]),
        n([7.0, 3.0, 5.0]),
    ]
}

/// The enumerators of `enum BinOpr` in the vendored lcode.h, in order (so their values).
fn vendored_binopr_order() -> Vec<String> {
    let header = include_str!("../vendor/lcode.h");
    let body = header.split("typedef enum BinOpr {").nth(1).and_then(|t| t.split('}').next()).expect("lcode.h declares BinOpr");
    body.split(',').map(|n| n.trim().to_string()).collect()
}

/// The vendored getbinopr answered `OPR_NOBINOPR` for the token `t`: after `return 1` (a literal takes no suffix, so the
/// token is the one getbinopr is given) the expression ends and the parser stops at the token itself. `,` and `;` are
/// taken by the `return` statement, and the end of the stream leaves a complete chunk.
fn vendored_not_binop(tok: i64, t: &[u8]) -> bool {
    let st = State::new();
    let l = st.0;
    let compile = |tail: &[u8]| {
        let mut src = b"return 1 ".to_vec();
        src.extend_from_slice(tail);
        let r = port::compile(l, &src);
        // SAFETY: `l` is live.
        unsafe { lua_settop(l, 0) };
        r
    };
    let stops_at = |tail: &[u8], at: i64| {
        // `luaX_lexerror` adds no `near` part for the token of value 0 (the NUL byte).
        let near = if at == 0 { String::new() } else { format!(" near '{}'", display(at)) };
        compile(tail) == Err(format!("c:1: '<eof>' expected{near}"))
    };
    if tok == TK_EOS {
        compile(t).is_ok()
    } else if tok == ',' as i64 {
        // `1 , 1 1`: the list goes on after the comma, and stops at the second literal.
        stops_at(b", 1 1", TK_NUMBER)
    } else if tok == ';' as i64 {
        // `;` ends the statement; what follows it is where the parser stops.
        compile(t).is_ok() && stops_at(b"; )", ')' as i64)
    } else {
        stops_at(t, tok)
    }
}

#[test]
fn fn_0086ef80_getbinopr() {
    let v = support::load(include_str!("fn_vectors/0086ef80.vec"), "0x0086ef80");
    assert_eq!(vendored_binopr_order(), BINOPR_NAMES, "BINOPS is in the vendored enum's order");
    let canon: Vec<String> = BINOPS.iter().map(|o| signature(o.as_bytes())).collect();
    for (i, s) in canon.iter().enumerate() {
        assert_ne!(s, "COMPILE-ERR", "the vendored parser compiles `a {} b`", BINOPS[i]);
        assert_eq!(canon.iter().filter(|t| *t == s).count(), 1, "the probe separates operator {} from every other", BINOPS[i]);
        let first: Vec<&str> = s.split('|').take(3).collect();
        assert_eq!(first, expected_results()[i], "the vendored parser reads `{}` as that operator", BINOPS[i]);
    }
    let (mut driven, mut undriven) = (0, 0);
    let mut bad = Vec::new();
    for c in &v.cases {
        let tok = c.input_u32(0) as i32 as i64;
        let e = c.output_u32(0);
        match text(tok) {
            None => {
                // The lexer never returns this value: Lua cannot reach the exe's answer, which must still be "not an operator".
                undriven += 1;
                if e != 15 {
                    bad.push(format!("token {tok:#x}: no source makes the lexer return it, exe gives {e}"));
                }
            }
            Some(t) => {
                driven += 1;
                let s = signature(&t);
                let ok = if e < 15 { s == canon[e as usize] } else { e == 15 && vendored_not_binop(tok, &t) };
                if !ok {
                    bad.push(format!("token {tok:#x} ({:?}): exe {e}, vendored signature {s}", String::from_utf8_lossy(&t)));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} rows differ:\n{}", bad.len(), bad.join("\n"));
    assert_eq!(driven + undriven, v.cases.len());
    // Every one of the fifteen operator tokens is among the driven rows.
    let ops_seen = v.cases.iter().filter(|c| c.output_u32(0) < 15).count();
    assert_eq!(ops_seen, 15, "the vectors reach every operator");
    assert!(driven > 200, "driven rows: {driven}");
}

// ---------------------------------------------------------------------------------------------------------------------
// 0x86F2A0 block_follow

/// `do <token>`: the vendored parser parses a block after `do`; a token that follows a block ends it at once, so the parser
/// then wants `end` and stops at that token (`'end' expected near '<token>'`, or no error when the token is `end`); any other
/// token starts a statement, which fails or goes on in another way.
fn vendored_follows(tok: i64, t: &[u8]) -> bool {
    let st = State::new();
    let l = st.0;
    let mut src = b"do ".to_vec();
    src.extend_from_slice(t);
    let r = port::compile(l, &src);
    // SAFETY: `l` is live.
    unsafe { lua_settop(l, 0) };
    match r {
        Ok(()) => tok == TK_END,
        Err(m) => {
            // No `near` part for the token of value 0, as in `vendored_not_binop`.
            let near = if tok == 0 { String::new() } else { format!(" near '{}'", display(tok)) };
            m == format!("c:1: 'end' expected{near}")
        }
    }
}

#[test]
fn fn_0086f2a0_block_follow() {
    let v = support::load(include_str!("fn_vectors/0086f2a0.vec"), "0x0086f2a0");
    let (mut driven, mut undriven, mut follow) = (0, 0, 0);
    let mut bad = Vec::new();
    for c in &v.cases {
        let tok = c.input_u32(0) as i32 as i64;
        let e = c.output_u32(0);
        match text(tok) {
            None => {
                undriven += 1;
                if e != 0 {
                    bad.push(format!("token {tok:#x}: no source makes the lexer return it, exe gives {e}"));
                }
            }
            Some(t) => {
                driven += 1;
                let want = vendored_follows(tok, &t);
                follow += want as u32;
                if e != want as u32 {
                    bad.push(format!("token {tok:#x} ({:?}): exe {e}, vendored follows {want}", String::from_utf8_lossy(&t)));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{} rows differ:\n{}", bad.len(), bad.join("\n"));
    assert_eq!(driven + undriven, v.cases.len());
    assert_eq!(follow, 5, "else, elseif, end, until, eos");
    assert_eq!(v.cases.iter().filter(|c| c.output_u32(0) == 1).count(), 5);
    assert!(driven > 200, "driven rows: {driven}");
}
