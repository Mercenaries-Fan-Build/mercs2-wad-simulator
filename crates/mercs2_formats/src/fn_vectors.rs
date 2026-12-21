//! Reader of a vectors file: what `mercs2_probe fn-vectors` wrote after running one function of the
//! original exe on a list of input cases in an emulator, so a port test can run the same cases through
//! the Rust and compare.
//!
//! Text, one case per line, fields separated by TAB. Header lines start with `# ` and hold `key: value`
//! (`image_sha256`, `function`, `spec_sha256`, `convention`, `fpu_cw`, `args`, `captures`, `tool`).
//! A row is `index  end  detail  inputs  outputs`:
//!
//! * `end` is `returned`, `badstack` (it returned with a stack pointer the declared convention does not
//!   leave), `fault`, `left` (control went to an address outside the image) or `limit`;
//! * `inputs` is one hex byte string per argument slot of the header's `args`, joined by `,`, each
//!   little-endian as the emulator held it (an `int` is 4 bytes, an `f32` 4, an `f64` 8, a buffer its
//!   bytes); a buffer argument the case passed as NULL is `null` (read as no bytes), an `out` buffer is
//!   empty;
//! * `outputs` is one hex byte string per entry of the header's `captures`, joined by `,`, and `-` for a
//!   case that neither returned nor came back with a bad stack.
//!
//! Only `std`; the file is meant to be read by a test with `Vectors::parse(include_str!(…))`.

/// How a case ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    Returned,
    BadStack,
    Fault,
    Left,
    Limit,
}

impl End {
    pub fn parse(s: &str) -> Result<End, String> {
        Ok(match s {
            "returned" => End::Returned,
            "badstack" => End::BadStack,
            "fault" => End::Fault,
            "left" => End::Left,
            "limit" => End::Limit,
            other => return Err(format!("no case end {other:?}")),
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            End::Returned => "returned",
            End::BadStack => "badstack",
            End::Fault => "fault",
            End::Left => "left",
            End::Limit => "limit",
        }
    }
}

/// One case of a vectors file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub index: u32,
    pub end: End,
    pub detail: String,
    pub inputs: Vec<Vec<u8>>,
    pub outputs: Vec<Vec<u8>>,
}

impl Case {
    /// Input `i` as a 32-bit word.
    pub fn input_u32(&self, i: usize) -> u32 {
        word(&self.inputs[i])
    }
    pub fn input_f32(&self, i: usize) -> f32 {
        f32::from_bits(self.input_u32(i))
    }
    pub fn input_f64(&self, i: usize) -> f64 {
        f64::from_bits(u64::from_le_bytes(self.inputs[i][..8].try_into().expect("an f64 input is 8 bytes")))
    }
    /// Output `i` as a 32-bit word (`eax`, `ecx`, `edx` captures).
    pub fn output_u32(&self, i: usize) -> u32 {
        word(&self.outputs[i])
    }
    pub fn output_f32(&self, i: usize) -> f32 {
        f32::from_bits(self.output_u32(i))
    }
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().expect("a word is 4 bytes"))
}

/// A parsed vectors file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vectors {
    pub header: Vec<(String, String)>,
    pub cases: Vec<Case>,
}

pub fn encode_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err(format!("odd-length hex {s:?}"));
    }
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(|e| format!("{s:?}: {e}"))).collect()
}

fn list(s: &str) -> Result<Vec<Vec<u8>>, String> {
    if s == "-" || s.is_empty() {
        return Ok(Vec::new());
    }
    s.split(',').map(|f| if f == "null" { Ok(Vec::new()) } else { decode_hex(f) }).collect()
}

impl Vectors {
    pub fn parse(text: &str) -> Result<Vectors, String> {
        let mut header = Vec::new();
        let mut cases = Vec::new();
        for (n, line) in text.lines().enumerate() {
            if let Some(h) = line.strip_prefix("# ") {
                if let Some((k, v)) = h.split_once(": ") {
                    header.push((k.to_string(), v.to_string()));
                }
                continue;
            }
            if line.is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 5 {
                return Err(format!("line {}: {} fields, want 5", n + 1, f.len()));
            }
            cases.push(Case {
                index: f[0].parse().map_err(|e| format!("line {}: index {:?}: {e}", n + 1, f[0]))?,
                end: End::parse(f[1])?,
                detail: f[2].to_string(),
                inputs: list(f[3])?,
                outputs: list(f[4])?,
            });
        }
        Ok(Vectors { header, cases })
    }

    pub fn header(&self, key: &str) -> Option<&str> {
        self.header.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_parses_into_cases() {
        let text = "# fn-vectors: 1\n# function: 0x00407bc0\n0\treturned\t-\t0100000000\t05000000,00\n1\tfault\tread 0x10 at 0x401000: mov eax, [ecx]\t0200\t-\n";
        let v = Vectors::parse(text).unwrap();
        assert_eq!(v.header("function"), Some("0x00407bc0"));
        assert_eq!(v.cases.len(), 2);
        assert_eq!(v.cases[0].end, End::Returned);
        assert_eq!(v.cases[0].outputs, vec![vec![5, 0, 0, 0], vec![0]]);
        assert_eq!(v.cases[0].input_u32(0), 1);
        assert_eq!(v.cases[1].end, End::Fault);
        assert!(v.cases[1].outputs.is_empty());
    }

    #[test]
    fn a_null_pointer_input_reads_as_no_bytes() {
        let v = Vectors::parse("0\treturned\t-\t01000000,null,,0a\t00\n").unwrap();
        assert_eq!(v.cases[0].inputs, vec![vec![1, 0, 0, 0], vec![], vec![], vec![10]]);
    }

    #[test]
    fn a_short_row_is_an_error() {
        assert!(Vectors::parse("0\treturned\t-\n").is_err());
        assert!(Vectors::parse("0\tmaybe\t-\t-\t-\n").is_err());
    }
}
