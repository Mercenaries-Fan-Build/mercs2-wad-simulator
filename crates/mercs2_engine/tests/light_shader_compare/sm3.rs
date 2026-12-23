//! A CPU interpreter for the `ps_3_0` instructions the shipped light shaders use.
//!
//! The program is read from the text [`mercs2_formats::sm3asm::disassemble`] gives for a blob (that codec
//! assembles back to the same bytes, so the text is the whole program). Everything is decoded before a
//! pixel runs: an opcode, modifier or register this file does not know is an error that names it, in a
//! branch that is taken or not. Reading a constant, input or temporary component nothing wrote is an error,
//! and so is a NaN written to any register.
//!
//! Arithmetic is `f32`. Instruction rules, as Direct3D 9 defines them for Shader Model 3:
//! `rcp(0)` is infinity, `rsq(x)` is `1/sqrt(|x|)`, `nrm` divides all four components by the length of
//! `xyz` (a zero vector gives zero), `pow(x, y)` is `|x|^y`, `cmp` picks its second source where the first
//! is `>= 0`, `lrp(s, a, b)` is `s*(a-b)+b`, `_sat` clamps the result to `0..1`, `_pp` is ignored.

use std::collections::BTreeMap;

use mercs2_formats::sm3asm;

#[derive(Clone, Copy, Debug, PartialEq)]
enum File {
    Temp,
    Input,
    Const,
    Sampler,
    Bool,
    Colour,
}

#[derive(Clone, Copy, Debug)]
struct Src {
    file: File,
    num: usize,
    swizzle: [usize; 4],
    negate: bool,
    absolute: bool,
}

#[derive(Clone, Copy, Debug)]
struct Dst {
    file: File,
    num: usize,
    mask: [bool; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Mov,
    Add,
    Mul,
    Mad,
    Min,
    Max,
    Frc,
    Lrp,
    Cmp,
    Rcp,
    Rsq,
    Pow,
    Dp3,
    Dp4,
    Nrm,
    Texld,
    Texldp,
}

#[derive(Debug)]
enum Node {
    Op { op: Op, sat: bool, dst: Dst, src: Vec<Src>, text: String },
    If { boolean: usize, then: Vec<Node>, other: Vec<Node> },
}

/// A pixel shader ready to run.
#[derive(Debug)]
pub struct Program {
    body: Vec<Node>,
    /// `def` constants, which win over anything uploaded to the same register.
    defs: BTreeMap<usize, [f32; 4]>,
    /// Input register -> the semantic it declares (`texcoord5`, `color1`).
    inputs: BTreeMap<usize, String>,
    /// The constant table: name -> (register set, first register, count).
    pub constants: BTreeMap<String, (u16, usize, usize)>,
}

/// What a run reads besides the program.
pub struct Uniforms {
    /// `c#`.
    pub constants: [Option<[f32; 4]>; 224],
    /// `b#`.
    pub booleans: [Option<bool>; 16],
    /// Sampler name (the constant table's) -> the one texel every fetch returns.
    pub textures: BTreeMap<String, [f32; 4]>,
}

impl Default for Uniforms {
    fn default() -> Self {
        Uniforms { constants: [None; 224], booleans: [None; 16], textures: BTreeMap::new() }
    }
}

struct Machine<'a> {
    temps: [[Option<f32>; 4]; 32],
    colour: [Option<f32>; 4],
    program: &'a Program,
    uniforms: &'a Uniforms,
    inputs: [Option<[f32; 4]>; 12],
    samplers: BTreeMap<usize, &'a str>,
}

const LANES: [char; 4] = ['x', 'y', 'z', 'w'];

fn lane(c: char) -> Result<usize, String> {
    LANES.iter().position(|&l| l == c).ok_or_else(|| format!("unknown component `{c}`"))
}

fn register(text: &str) -> Result<(File, usize), String> {
    let (file, digits) = if let Some(d) = text.strip_prefix("oC") {
        (File::Colour, d)
    } else {
        let file = match text.chars().next() {
            Some('r') => File::Temp,
            Some('v') => File::Input,
            Some('c') => File::Const,
            Some('s') => File::Sampler,
            Some('b') => File::Bool,
            _ => return Err(format!("unknown register `{text}`")),
        };
        (file, &text[1..])
    };
    let num: usize = digits.parse().map_err(|_| format!("unknown register `{text}`"))?;
    let limit = match file {
        File::Temp => 32,
        File::Input => 12,
        File::Const => 224,
        File::Sampler | File::Bool => 16,
        File::Colour => 1,
    };
    if num >= limit {
        return Err(format!("register `{text}` is out of range"));
    }
    Ok((file, num))
}

fn source(text: &str) -> Result<Src, String> {
    let (negate, body) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let (body, swz) = match body.split_once('.') {
        Some((b, s)) => (b, s),
        None => (body, "xyzw"),
    };
    let (body, absolute) = match body.strip_suffix("_abs") {
        Some(b) => (b, true),
        None => (body, false),
    };
    let (file, num) = register(body).map_err(|e| format!("source `{text}`: {e}"))?;
    let picked: Vec<usize> = swz.chars().map(lane).collect::<Result<_, _>>()?;
    let last = *picked.last().ok_or_else(|| format!("source `{text}`: empty swizzle"))?;
    let swizzle = std::array::from_fn(|i| picked.get(i).copied().unwrap_or(last));
    Ok(Src { file, num, swizzle, negate, absolute })
}

fn destination(text: &str) -> Result<Dst, String> {
    let (body, mask_text) = match text.split_once('.') {
        Some((b, m)) => (b, m),
        None => (text, "xyzw"),
    };
    let (file, num) = register(body).map_err(|e| format!("destination `{text}`: {e}"))?;
    if !matches!(file, File::Temp | File::Colour) {
        return Err(format!("destination `{text}`: not a register a pixel shader writes"));
    }
    let mut mask = [false; 4];
    for c in mask_text.chars() {
        mask[lane(c)?] = true;
    }
    Ok(Dst { file, num, mask })
}

fn opcode(mnemonic: &str) -> Result<(Op, bool), String> {
    let mut parts = mnemonic.split('_');
    let base = parts.next().unwrap_or("");
    let op = match base {
        "mov" => Op::Mov,
        "add" => Op::Add,
        "mul" => Op::Mul,
        "mad" => Op::Mad,
        "min" => Op::Min,
        "max" => Op::Max,
        "frc" => Op::Frc,
        "lrp" => Op::Lrp,
        "cmp" => Op::Cmp,
        "rcp" => Op::Rcp,
        "rsq" => Op::Rsq,
        "pow" => Op::Pow,
        "dp3" => Op::Dp3,
        "dp4" => Op::Dp4,
        "nrm" => Op::Nrm,
        "texld" => Op::Texld,
        "texldp" => Op::Texldp,
        _ => return Err(format!("instruction `{mnemonic}` is not known to this interpreter")),
    };
    let mut sat = false;
    for suffix in parts {
        match suffix {
            "sat" => sat = true,
            "pp" | "centroid" => {}
            _ => return Err(format!("instruction `{mnemonic}`: modifier `_{suffix}` is not known to this interpreter")),
        }
    }
    Ok((op, sat))
}

fn arity(op: Op) -> usize {
    match op {
        Op::Mov | Op::Frc | Op::Rcp | Op::Rsq | Op::Nrm => 1,
        Op::Add | Op::Mul | Op::Min | Op::Max | Op::Pow | Op::Dp3 | Op::Dp4 | Op::Texld | Op::Texldp => 2,
        Op::Mad | Op::Lrp | Op::Cmp => 3,
    }
}

impl Program {
    /// Decode a `ps_3_0` blob.
    pub fn decode(blob: &[u8]) -> Result<Program, String> {
        let text = sm3asm::disassemble(blob).map_err(|e| e.to_string())?;
        let ctab = sm3asm::find_ctab(blob).map_err(|e| e.to_string())?.ok_or("the blob has no constant table")?;
        let constants = ctab
            .constants
            .iter()
            .map(|c| (c.name.clone(), (c.register_set, c.register_index as usize, c.register_count as usize)))
            .collect();
        let mut program = Program { body: Vec::new(), defs: BTreeMap::new(), inputs: BTreeMap::new(), constants };
        // The open `if` blocks: (boolean, the then-list once `else` was seen, the list being filled).
        let mut open: Vec<(usize, Option<Vec<Node>>, Vec<Node>)> = Vec::new();
        let mut top: Vec<Node> = Vec::new();
        let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('.'));
        if lines.next() != Some("ps_3_0") {
            return Err("not a ps_3_0 shader".into());
        }
        for line in lines {
            let (mnemonic, rest) = line.split_once(' ').unwrap_or((line, ""));
            let operands: Vec<&str> = rest.split(',').map(str::trim).filter(|o| !o.is_empty()).collect();
            if mnemonic == "def" {
                let (file, num) = register(operands.first().ok_or("def without a register")?)?;
                if file != File::Const || operands.len() != 5 {
                    return Err(format!("`{line}`: not a float def"));
                }
                let mut v = [0.0f32; 4];
                for (slot, o) in v.iter_mut().zip(&operands[1..]) {
                    *slot = o.parse().map_err(|_| format!("`{line}`: bad number"))?;
                }
                program.defs.insert(num, v);
            } else if let Some(decl) = mnemonic.strip_prefix("dcl_") {
                let decl = decl.trim_end_matches("_pp").trim_end_matches("_centroid");
                let operand = operands.first().ok_or("dcl without a register")?;
                if decl == "2d" {
                    if register(operand)?.0 != File::Sampler {
                        return Err(format!("`{line}`: not a sampler"));
                    }
                    continue;
                }
                if !(decl.starts_with("texcoord") || decl.starts_with("color")) {
                    return Err(format!("`{line}`: declaration is not known to this interpreter"));
                }
                let dst = operand.split('.').next().unwrap_or(operand);
                let (file, num) = register(dst)?;
                if file != File::Input {
                    return Err(format!("`{line}`: not an input register"));
                }
                program.inputs.insert(num, decl.to_string());
            } else if mnemonic == "if" {
                let (file, num) = register(operands.first().ok_or("if without a register")?)?;
                if file != File::Bool || operands.len() != 1 {
                    return Err(format!("`{line}`: only `if b#` is known to this interpreter"));
                }
                open.push((num, None, Vec::new()));
            } else if mnemonic == "else" {
                let block = open.last_mut().ok_or("else without if")?;
                if block.1.is_some() {
                    return Err("two else in one if".into());
                }
                block.1 = Some(std::mem::take(&mut block.2));
            } else if mnemonic == "endif" {
                let (boolean, then, last) = open.pop().ok_or("endif without if")?;
                let (then, other) = match then {
                    Some(then) => (then, last),
                    None => (last, Vec::new()),
                };
                let node = Node::If { boolean, then, other };
                match open.last_mut() {
                    Some(block) => block.2.push(node),
                    None => top.push(node),
                }
            } else {
                let (op, sat) = opcode(mnemonic)?;
                if operands.len() != 1 + arity(op) {
                    return Err(format!("`{line}`: {} operands expected", 1 + arity(op)));
                }
                let dst = destination(operands[0])?;
                let src = operands[1..].iter().map(|o| source(o)).collect::<Result<Vec<_>, _>>()?;
                let node = Node::Op { op, sat, dst, src, text: line.to_string() };
                match open.last_mut() {
                    Some(block) => block.2.push(node),
                    None => top.push(node),
                }
            }
        }
        if !open.is_empty() {
            return Err("if without endif".into());
        }
        program.body = top;
        Ok(program)
    }

    /// Run one pixel. `inputs` maps a declared semantic (`texcoord6`) to its value; every declared input
    /// must be there. Returns `oC0`.
    pub fn run(&self, uniforms: &Uniforms, inputs: &BTreeMap<&str, [f32; 4]>) -> Result<[f32; 4], String> {
        let mut machine = Machine {
            temps: [[None; 4]; 32],
            colour: [None; 4],
            program: self,
            uniforms,
            inputs: [None; 12],
            samplers: self.constants.iter().filter(|(_, c)| c.0 == 3).map(|(n, c)| (c.1, n.as_str())).collect(),
        };
        for (&num, semantic) in &self.inputs {
            let value = inputs.get(semantic.as_str()).ok_or_else(|| format!("no value for input `{semantic}`"))?;
            machine.inputs[num] = Some(*value);
        }
        machine.block(&self.body)?;
        let mut out = [0.0f32; 4];
        for (slot, v) in out.iter_mut().zip(machine.colour) {
            *slot = v.ok_or("oC0 was not wholly written")?;
        }
        Ok(out)
    }
}

impl Machine<'_> {
    fn block(&mut self, nodes: &[Node]) -> Result<(), String> {
        for node in nodes {
            match node {
                Node::If { boolean, then, other } => {
                    let b = self.uniforms.booleans[*boolean].ok_or_else(|| format!("b{boolean} was not set"))?;
                    self.block(if b { then } else { other })?;
                }
                Node::Op { op, sat, dst, src, text } => self.step(*op, *sat, *dst, src).map_err(|e| format!("`{text}`: {e}"))?,
            }
        }
        Ok(())
    }

    /// The source's value in lane `l` of the instruction, after swizzle and modifiers.
    fn read(&self, s: &Src, l: usize) -> Result<f32, String> {
        let c = s.swizzle[l];
        let v = match s.file {
            File::Temp => self.temps[s.num][c],
            File::Input => self.inputs[s.num].map(|v| v[c]),
            File::Const => self.program.defs.get(&s.num).copied().or(self.uniforms.constants[s.num]).map(|v| v[c]),
            _ => None,
        }
        .ok_or_else(|| format!("reads {:?} {} component {}, which nothing set", s.file, s.num, LANES[c]))?;
        let v = if s.absolute { v.abs() } else { v };
        Ok(if s.negate { -v } else { v })
    }

    fn dot(&self, a: &Src, b: &Src, n: usize) -> Result<f32, String> {
        let mut sum = 0.0f32;
        for l in 0..n {
            sum += self.read(a, l)? * self.read(b, l)?;
        }
        Ok(sum)
    }

    fn step(&mut self, op: Op, sat: bool, dst: Dst, src: &[Src]) -> Result<(), String> {
        // Every source is read before the destination is written.
        let mut out = [0.0f32; 4];
        match op {
            Op::Dp3 | Op::Dp4 => out = [self.dot(&src[0], &src[1], if op == Op::Dp3 { 3 } else { 4 })?; 4],
            Op::Nrm => {
                let square = self.dot(&src[0], &src[0], 3)?;
                let scale = if square == 0.0 { 0.0 } else { 1.0 / square.sqrt() };
                for (l, slot) in out.iter_mut().enumerate() {
                    if dst.mask[l] {
                        *slot = self.read(&src[0], l)? * scale;
                    }
                }
            }
            Op::Texld | Op::Texldp => {
                // The fetch reads its coordinates (a projected one `w` too); the texel is one per sampler.
                self.read(&src[0], 0)?;
                self.read(&src[0], 1)?;
                if op == Op::Texldp {
                    self.read(&src[0], 3)?;
                }
                if src[1].file != File::Sampler {
                    return Err("the second source is not a sampler".into());
                }
                let name = self.samplers.get(&src[1].num).ok_or("the constant table names no such sampler")?;
                let texel = self.uniforms.textures.get(*name).ok_or_else(|| format!("no texel for sampler `{name}`"))?;
                out = std::array::from_fn(|l| texel[src[1].swizzle[l]]);
            }
            // The scalar instructions read one replicated component.
            Op::Rcp => {
                let x = self.read(&src[0], 0)?;
                out = [if x == 0.0 { f32::INFINITY } else { 1.0 / x }; 4];
            }
            Op::Rsq => {
                let x = self.read(&src[0], 0)?.abs();
                out = [if x == 0.0 { f32::INFINITY } else { 1.0 / x.sqrt() }; 4];
            }
            Op::Pow => out = [self.read(&src[0], 0)?.abs().powf(self.read(&src[1], 0)?); 4],
            _ => {
                for (l, slot) in out.iter_mut().enumerate() {
                    if !dst.mask[l] {
                        continue;
                    }
                    let a = self.read(&src[0], l)?;
                    *slot = match op {
                        Op::Mov => a,
                        Op::Frc => a - a.floor(),
                        Op::Add => a + self.read(&src[1], l)?,
                        Op::Mul => a * self.read(&src[1], l)?,
                        Op::Min => a.min(self.read(&src[1], l)?),
                        Op::Max => a.max(self.read(&src[1], l)?),
                        Op::Mad => a * self.read(&src[1], l)? + self.read(&src[2], l)?,
                        Op::Lrp => {
                            let (x, y) = (self.read(&src[1], l)?, self.read(&src[2], l)?);
                            a * (x - y) + y
                        }
                        Op::Cmp => {
                            let (x, y) = (self.read(&src[1], l)?, self.read(&src[2], l)?);
                            if a >= 0.0 { x } else { y }
                        }
                        _ => return Err(format!("{op:?} is not a component-wise instruction")),
                    };
                }
            }
        }
        for l in 0..4 {
            if !dst.mask[l] {
                continue;
            }
            let v = if sat { out[l].clamp(0.0, 1.0) } else { out[l] };
            if v.is_nan() {
                return Err(format!("writes a NaN to component {}", LANES[l]));
            }
            match dst.file {
                File::Colour => self.colour[l] = Some(v),
                _ => self.temps[dst.num][l] = Some(v),
            }
        }
        Ok(())
    }
}
