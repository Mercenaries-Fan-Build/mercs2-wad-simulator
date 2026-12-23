//! The game's Direct3D precache files, `Precache\<kind><n>.precache`, read and written byte for byte.
//!
//! There are eight kinds. Each file is a 16-byte header (magic, kind, record count, record header size), a table of
//! 32-byte entries (id, flags, header offset, data offset, data size), then one header per record and, for each record
//! whose flags have [`NO_DATA`] clear, its data. `PrecacheManager::Save` (`0x759020`) writes a file and
//! `PrecacheManager::Load` (`0x759350`) reads it. Both pad to 16 bytes before every header, before every data block
//! and at the end, with [`PAD_MARK`] followed by whatever bytes lay on the exe's stack (`0x759740`); [`Precache`]
//! keeps those bytes so that a file writes back as it was.
//!
//! `Save` writes a record's table entry from the resource's `+0xC`/`+0x10` and its header from `+0x18`/`+0x1C`, which
//! need not be equal: whether the file holds a data block follows the table's flags, and whether `Load` reads it
//! follows the flags of the resource `AddResource` returns, for a new id the header's. A data size that is not the one
//! the header describes (a resource that had nothing to write, a file cut short inside a data block) is reported by
//! [`Precache::size_mismatches`]; the file is read all the same.
//!
//! [`read`] takes only what `Save` lays out. `Load`, which checks the magic alone, also takes a file whose kind word
//! or record header size is another's, whose offsets are elsewhere, whose padding does not start with [`PAD_MARK`],
//! which has bytes after its last record or a table data entry on a record with [`NO_DATA`]; `read` refuses these.

/// The first word of every file (`CERP` as bytes), which `Load` compares at `0x75940E`.
pub const MAGIC: u32 = 0x5052_4543;
/// The flags bit of a record that has no data: `Save` writes none and `Load` reads none.
pub const NO_DATA: u32 = 2;
/// The first byte of every run of padding (`0x759762`).
pub const PAD_MARK: u8 = b'X';

const FILE_HEADER: usize = 16;
const TABLE_ENTRY: usize = 32;

/// The eight resource kinds, numbered as word 1 of the file header numbers them. Each kind's name and record header
/// size are what its manager's initialiser stores (`0x7570A0`, `0x7575F0`, `0x7578E0`, `0x757CC0`, `0x758170`,
/// `0x7584C0`, `0x7589A0`, `0x758E10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Texture,
    Surface,
    IndexBuffer,
    VertexBuffer,
    VertexDecl,
    VertexShader,
    PixelShader,
    DisplayList,
}

impl Kind {
    pub const ALL: [Kind; 8] = [
        Kind::Texture,
        Kind::Surface,
        Kind::IndexBuffer,
        Kind::VertexBuffer,
        Kind::VertexDecl,
        Kind::VertexShader,
        Kind::PixelShader,
        Kind::DisplayList,
    ];

    pub fn number(self) -> u32 {
        match self {
            Kind::Texture => 0,
            Kind::Surface => 1,
            Kind::IndexBuffer => 2,
            Kind::VertexBuffer => 3,
            Kind::VertexDecl => 4,
            Kind::VertexShader => 5,
            Kind::PixelShader => 6,
            Kind::DisplayList => 7,
        }
    }

    pub fn from_number(number: u32) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.number() == number)
    }

    /// The name in the file name.
    pub fn stem(self) -> &'static str {
        match self {
            Kind::Texture => "texture",
            Kind::Surface => "surface",
            Kind::IndexBuffer => "index",
            Kind::VertexBuffer => "vertex",
            Kind::VertexDecl => "vertdecl",
            Kind::VertexShader => "vshader",
            Kind::PixelShader => "pshader",
            Kind::DisplayList => "display",
        }
    }

    /// The bytes of one record header.
    pub fn header_size(self) -> usize {
        match self {
            Kind::Texture => 0x34,
            Kind::Surface => 0x28,
            Kind::IndexBuffer | Kind::VertexBuffer => 0x1c,
            Kind::VertexDecl | Kind::DisplayList => 0x10,
            Kind::VertexShader | Kind::PixelShader => 0xc,
        }
    }

    /// The name of file number `n` of this kind: the exe's format `precache\%s%i.precache` (`0xBD7448`) without the
    /// directory.
    pub fn file_name(self, n: u32) -> String {
        format!("{}{n}.precache", self.stem())
    }
}

/// What a record header holds after its id, flags and stale pointer. A name is given where the exe passes the word to
/// a Direct3D call, sizes a buffer with it, or fills it from a Direct3D description (the `RegisterResource`s).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// `IDirect3DDevice9::CreateTexture` / `CreateVolumeTexture` / `CreateCubeTexture` (`0x758660`).
    Texture {
        format: u32,
        /// `D3DRESOURCETYPE`: 3 a texture, 4 a volume texture, 5 a cube texture.
        resource_type: u32,
        usage: u32,
        pool: u32,
        /// `0x758AC0` fills these two from the level's `D3DSURFACE_DESC`.
        multisample_type: u32,
        multisample_quality: u32,
        width: u32,
        height: u32,
        depth: u32,
        levels: u32,
    },
    /// `CreateRenderTarget`, `CreateDepthStencilSurface` or `CreateOffscreenPlainSurface` (`0x757EB0`).
    Surface {
        format: u32,
        /// Bit 0: a render target. Bit 1: a depth stencil surface. Neither: an offscreen plain surface.
        usage: u32,
        pool: u32,
        multisample_type: u32,
        multisample_quality: u32,
        width: u32,
        height: u32,
    },
    /// `CreateIndexBuffer` (`0x756DD0`). The data is `length` bytes of indices.
    IndexBuffer { format: u32, usage: u32, pool: u32, length: u32 },
    /// `CreateVertexBuffer` (`0x757300`). The data is `length` bytes of vertices.
    VertexBuffer { format: u32, usage: u32, pool: u32, length: u32 },
    /// The data is `elements` `D3DVERTEXELEMENT9` records of 8 bytes (`0x757B10`, `0x757BF0`).
    VertexDecl { elements: u32 },
    /// No more words: the record's id looks the shader up in the game's shader table (`0x757800`, `0x7583E0`).
    VertexShader,
    PixelShader,
    /// The data is `words` 32-bit words of recorded commands (`0x758D00`, `0x758DD0`).
    DisplayList { words: u32 },
}

impl Body {
    pub fn kind(&self) -> Kind {
        match self {
            Body::Texture { .. } => Kind::Texture,
            Body::Surface { .. } => Kind::Surface,
            Body::IndexBuffer { .. } => Kind::IndexBuffer,
            Body::VertexBuffer { .. } => Kind::VertexBuffer,
            Body::VertexDecl { .. } => Kind::VertexDecl,
            Body::VertexShader => Kind::VertexShader,
            Body::PixelShader => Kind::PixelShader,
            Body::DisplayList { .. } => Kind::DisplayList,
        }
    }

    /// The body of a record of `kind`, from the header words after the third. `w` holds the kind's header size less
    /// those three words; a word the slice does not have reads as an error.
    fn from_words(kind: Kind, w: &[u32]) -> Result<Body, String> {
        let at = |i: usize| w.get(i).copied().ok_or_else(|| format!("{} header: word {} is missing", kind.stem(), i + 3));
        Ok(match kind {
            Kind::Texture => Body::Texture {
                format: at(0)?,
                resource_type: at(1)?,
                usage: at(2)?,
                pool: at(3)?,
                multisample_type: at(4)?,
                multisample_quality: at(5)?,
                width: at(6)?,
                height: at(7)?,
                depth: at(8)?,
                levels: at(9)?,
            },
            Kind::Surface => Body::Surface {
                format: at(0)?,
                usage: at(1)?,
                pool: at(2)?,
                multisample_type: at(3)?,
                multisample_quality: at(4)?,
                width: at(5)?,
                height: at(6)?,
            },
            Kind::IndexBuffer => Body::IndexBuffer { format: at(0)?, usage: at(1)?, pool: at(2)?, length: at(3)? },
            Kind::VertexBuffer => Body::VertexBuffer { format: at(0)?, usage: at(1)?, pool: at(2)?, length: at(3)? },
            Kind::VertexDecl => Body::VertexDecl { elements: at(0)? },
            Kind::VertexShader => Body::VertexShader,
            Kind::PixelShader => Body::PixelShader,
            Kind::DisplayList => Body::DisplayList { words: at(0)? },
        })
    }

    fn words(&self) -> Vec<u32> {
        match *self {
            Body::Texture {
                format,
                resource_type,
                usage,
                pool,
                multisample_type,
                multisample_quality,
                width,
                height,
                depth,
                levels,
            } => vec![
                format,
                resource_type,
                usage,
                pool,
                multisample_type,
                multisample_quality,
                width,
                height,
                depth,
                levels,
            ],
            Body::Surface { format, usage, pool, multisample_type, multisample_quality, width, height } => {
                vec![format, usage, pool, multisample_type, multisample_quality, width, height]
            }
            Body::IndexBuffer { format, usage, pool, length } => vec![format, usage, pool, length],
            Body::VertexBuffer { format, usage, pool, length } => vec![format, usage, pool, length],
            Body::VertexDecl { elements } => vec![elements],
            Body::VertexShader | Body::PixelShader => Vec::new(),
            Body::DisplayList { words } => vec![words],
        }
    }

    /// The data size this header describes, `None` where it describes none.
    pub fn data_len(&self) -> Option<u64> {
        match *self {
            // `0x756ED0` and `0x757410` read the table's size and copy the header's length.
            Body::IndexBuffer { length, .. } | Body::VertexBuffer { length, .. } => Some(u64::from(length)),
            Body::VertexDecl { elements } => Some(u64::from(elements) * 8),
            Body::DisplayList { words } => Some(u64::from(words) * 4),
            // The texture kind's `WriteData` writes nothing and its `ReadData` (`0x7587F0`) takes nothing.
            Body::Texture { .. } | Body::VertexShader | Body::PixelShader => Some(0),
            // `0x758050` reads however many bytes the table gives.
            Body::Surface { .. } => None,
        }
    }
}

/// A run of padding and the data after it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Payload {
    pub pad: Vec<u8>,
    pub bytes: Vec<u8>,
    /// The bytes the table counts past the end of a file cut short.
    pub missing: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The table entry's id and flags.
    pub table_id: u32,
    pub table_flags: u32,
    /// The record header's id and flags.
    pub id: u32,
    pub flags: u32,
    /// Header word 2: the address the writing process had for the resource. `Load` zeroes it (`0x7595A4`).
    pub stale_pointer: u32,
    pub body: Body,
    /// The padding before the record header.
    pub header_pad: Vec<u8>,
    /// Present exactly when `table_flags` has [`NO_DATA`] clear; it may be empty.
    pub data: Option<Payload>,
}

impl Record {
    /// The data block `Load` hands `ReadData` when the record's id is new to the manager (`0x7595C0`): the header's
    /// flags decide. With no block in the file the table gives offset and size 0, and `ReadData` takes nothing.
    pub fn loaded_data(&self) -> Option<&Payload> {
        if self.flags & NO_DATA != 0 {
            None
        } else {
            self.data.as_ref()
        }
    }
}

/// A record whose data is not the size its header describes, or is partly past the end of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeMismatch {
    pub record: usize,
    /// [`Body::data_len`].
    pub described: Option<u64>,
    /// The table's data size.
    pub table: u64,
    /// The bytes the file holds.
    pub present: u64,
}

/// One precache file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Precache {
    pub kind: Kind,
    pub records: Vec<Record>,
    /// The padding at the end of the file.
    pub tail_pad: Vec<u8>,
}

impl Precache {
    /// The records whose data is not the size their header describes.
    pub fn size_mismatches(&self) -> Vec<SizeMismatch> {
        let mut out = Vec::new();
        for (record, r) in self.records.iter().enumerate() {
            let Some(data) = &r.data else { continue };
            let present = data.bytes.len() as u64;
            let table = present.saturating_add(data.missing);
            let described = r.body.data_len();
            if data.missing != 0 || described.is_some_and(|d| d != table) {
                out.push(SizeMismatch { record, described, table, present });
            }
        }
        out
    }

    /// Whether the file ends inside its data.
    fn cut_short(&self) -> bool {
        self.records.iter().any(|r| r.data.as_ref().is_some_and(|d| d.missing != 0))
    }
}

/// The bytes of padding `0x759740` writes at file position `pos`.
pub fn pad_len(pos: usize) -> usize {
    pos.wrapping_neg() & 15
}

struct Reader<'a> {
    bytes: &'a [u8],
    /// The position in `Save`'s layout, which in a file cut short runs past the last byte.
    pos: u64,
}

impl<'a> Reader<'a> {
    /// Passes over `len` bytes of the layout and returns those the file holds.
    fn run(&mut self, len: u64, what: &str) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(len).ok_or_else(|| format!("{what} at {:#x}: {len} bytes", self.pos))?;
        let in_file = |at: u64| at.min(self.bytes.len() as u64) as usize;
        let present = &self.bytes[in_file(self.pos)..in_file(end)];
        self.pos = end;
        Ok(present)
    }

    fn take(&mut self, len: u64, what: &str) -> Result<&'a [u8], String> {
        let at = self.pos;
        let present = self.run(len, what)?;
        if present.len() as u64 != len {
            return Err(format!("{what} at {at:#x}: {len} bytes wanted, {} left", present.len()));
        }
        Ok(present)
    }

    fn u32(&mut self, what: &str) -> Result<u32, String> {
        let b = self.take(4, what)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self, what: &str) -> Result<u64, String> {
        let lo = self.u32(what)?;
        let hi = self.u32(what)?;
        Ok(u64::from(hi) << 32 | u64::from(lo))
    }

    fn pad(&mut self) -> Result<Vec<u8>, String> {
        let pad = self.run(pad_len(self.pos as usize) as u64, "padding")?;
        if pad.first().is_some_and(|&b| b != PAD_MARK) {
            return Err(format!("padding before {:#x} does not start with {:?}", self.pos, PAD_MARK as char));
        }
        Ok(pad.to_vec())
    }

    fn at(&self, offset: u64, what: &str) -> Result<(), String> {
        if offset == self.pos {
            Ok(())
        } else {
            Err(format!("{what}: the table says {offset:#x}, the layout puts it at {:#x}", self.pos))
        }
    }
}

struct Entry {
    id: u32,
    flags: u32,
    header_at: u64,
    data_at: u64,
    data_len: u64,
}

/// Reads a whole file.
pub fn read(bytes: &[u8]) -> Result<Precache, String> {
    let mut r = Reader { bytes, pos: 0 };
    let magic = r.u32("file header")?;
    if magic != MAGIC {
        return Err(format!("not a precache file: the first word is {magic:#010x}"));
    }
    let number = r.u32("file header")?;
    let kind = Kind::from_number(number).ok_or_else(|| format!("unknown kind {number}"))?;
    let count = r.u32("file header")?;
    let header_size = r.u32("file header")?;
    if header_size as usize != kind.header_size() {
        return Err(format!("{} file with record headers of {header_size} bytes", kind.stem()));
    }
    if u64::from(count) > ((bytes.len() - FILE_HEADER) / TABLE_ENTRY) as u64 {
        return Err(format!("{count} records do not fit in {} bytes", bytes.len()));
    }
    let mut table = Vec::with_capacity(count as usize);
    for _ in 0..count {
        table.push(Entry {
            id: r.u32("table")?,
            flags: r.u32("table")?,
            header_at: r.u64("table")?,
            data_at: r.u64("table")?,
            data_len: r.u64("table")?,
        });
    }

    let mut records = Vec::with_capacity(table.len());
    for e in &table {
        let header_pad = r.pad()?;
        r.at(e.header_at, "record header")?;
        let mut words = Vec::with_capacity(kind.header_size() / 4);
        for _ in 0..kind.header_size() / 4 {
            words.push(r.u32("record header")?);
        }
        let [id, flags, stale_pointer, rest @ ..] = words.as_slice() else {
            return Err(format!("{} record headers are shorter than three words", kind.stem()));
        };
        records.push(Record {
            table_id: e.id,
            table_flags: e.flags,
            id: *id,
            flags: *flags,
            stale_pointer: *stale_pointer,
            body: Body::from_words(kind, rest)?,
            header_pad,
            data: None,
        });
    }

    // Every record header is whole; from here the file may end inside a data block.
    let mut short_pad = false;
    for (record, e) in records.iter_mut().zip(&table) {
        if e.flags & NO_DATA != 0 {
            if (e.data_at, e.data_len) != (0, 0) {
                return Err(format!("record {:#010x} has flags {:#x} and a data entry", e.id, e.flags));
            }
            continue;
        }
        let want = pad_len(r.pos as usize);
        let pad = r.pad()?;
        short_pad |= pad.len() != want;
        r.at(e.data_at, "record data")?;
        let data = r.run(e.data_len, "record data")?;
        let missing = e.data_len - data.len() as u64;
        record.data = Some(Payload { pad, bytes: data.to_vec(), missing });
    }

    // `Save` closes a file with no records straight after its header.
    let mut tail_pad = Vec::new();
    if !records.is_empty() {
        let want = pad_len(r.pos as usize);
        tail_pad = r.pad()?;
        short_pad |= tail_pad.len() != want;
    }
    if r.pos < bytes.len() as u64 {
        return Err(format!("{} bytes follow the end of the last record", bytes.len() as u64 - r.pos));
    }
    let file = Precache { kind, records, tail_pad };
    if short_pad && !file.cut_short() {
        return Err("the file ends inside its padding".to_string());
    }
    Ok(file)
}

/// The output of [`write`] and the position in `Save`'s layout, which in a file cut short runs past the output.
struct Writer {
    out: Vec<u8>,
    pos: u64,
}

impl Writer {
    /// Passes over `len` bytes of the layout, of which the file holds `present`. Nothing can follow a run that the
    /// file holds only in part.
    fn run(&mut self, present: &[u8], len: u64) -> Result<(), String> {
        if !present.is_empty() && self.out.len() as u64 != self.pos {
            return Err(format!("bytes at {:#x}, past the end of a file cut short", self.pos));
        }
        self.out.extend_from_slice(present);
        self.pos = self.pos.checked_add(len).ok_or_else(|| format!("{len} data bytes at {:#x}", self.pos))?;
        Ok(())
    }

    fn pad(&mut self, pad: &[u8], cut_short: bool) -> Result<(), String> {
        let want = pad_len(self.pos as usize);
        let whole = pad.len() == want || (cut_short && pad.len() < want);
        if !whole || pad.first().is_some_and(|&b| b != PAD_MARK) {
            return Err(format!("padding at {:#x}: want {want} bytes starting with 'X', have {pad:02x?}", self.pos));
        }
        self.run(pad, want as u64)
    }
}

/// Writes a whole file, in the order `Save` does: header, table, every record header, then every record's data.
pub fn write(file: &Precache) -> Result<Vec<u8>, String> {
    let kind = file.kind;
    let count = u32::try_from(file.records.len()).map_err(|_| "more records than the header can count".to_string())?;
    let mut out = Vec::new();
    for word in [MAGIC, kind.number(), count, kind.header_size() as u32] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.resize(FILE_HEADER + file.records.len() * TABLE_ENTRY, 0);
    let pos = out.len() as u64;
    let mut w = Writer { out, pos };

    let mut header_at = Vec::with_capacity(file.records.len());
    for record in &file.records {
        if record.body.kind() != kind {
            return Err(format!("a {} record in a {} file", record.body.kind().stem(), kind.stem()));
        }
        w.pad(&record.header_pad, false)?;
        header_at.push(w.pos);
        for word in [record.id, record.flags, record.stale_pointer].into_iter().chain(record.body.words()) {
            w.run(&word.to_le_bytes(), 4)?;
        }
    }

    let cut_short = file.cut_short();
    for (i, (record, header_at)) in file.records.iter().zip(header_at).enumerate() {
        let (mut data_at, mut data_len) = (0u64, 0u64);
        match (&record.data, record.table_flags & NO_DATA != 0) {
            (None, true) => {}
            (Some(data), false) => {
                w.pad(&data.pad, cut_short)?;
                data_at = w.pos;
                data_len = (data.bytes.len() as u64)
                    .checked_add(data.missing)
                    .ok_or_else(|| format!("record {i}: {} bytes missing", data.missing))?;
                w.run(&data.bytes, data_len)?;
            }
            _ => return Err(format!("record {i}: table flags {:#x} disagree with its data", record.table_flags)),
        }
        let entry = FILE_HEADER + i * TABLE_ENTRY;
        w.out[entry..entry + 4].copy_from_slice(&record.table_id.to_le_bytes());
        w.out[entry + 4..entry + 8].copy_from_slice(&record.table_flags.to_le_bytes());
        for (j, v) in [header_at, data_at, data_len].into_iter().enumerate() {
            let at = entry + 8 + j * 8;
            w.out[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
    }

    if !file.records.is_empty() {
        w.pad(&file.tail_pad, cut_short)?;
    } else if !file.tail_pad.is_empty() {
        return Err("a file with no records has no padding".to_string());
    }
    Ok(w.out)
}

#[cfg(test)]
mod fn_vectors_precache_formats {
    use super::*;
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// The fake Direct3D data every buffer's `Lock` returns in the `Save` spec: bytes 1, 2, 3, ...
    fn source_data(len: usize) -> Vec<u8> {
        assert!(len <= 0x100, "the Save spec pokes 0x100 bytes of data");
        (1..=len).map(|i| i as u8).collect()
    }

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file");
        assert_eq!(v.header("function"), Some(function));
        assert_eq!(v.header("image_sha256"), Some("8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba"));
        assert!(!v.cases.is_empty(), "{function}: no cases");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "{function} case {}", c.index);
        }
        v
    }

    fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    /// The record the exe's `Save` is given for the resource object `object`: the table's id and flags at `+0xC`, the
    /// header at `+0x18`. A buffer, declaration or list whose `+0x20` is null writes no data bytes.
    fn record_of(kind: Kind, object: &[u8]) -> Record {
        let words: Vec<u32> = (3..kind.header_size() / 4).map(|i| word(object, 0x18 + 4 * i)).collect();
        let body = Body::from_words(kind, &words).expect("body");
        let table_flags = word(object, 0x10);
        let stale_pointer = word(object, 0x20);
        let data_len = match body {
            _ if stale_pointer == 0 => 0,
            Body::IndexBuffer { length, .. } | Body::VertexBuffer { length, .. } => length as usize,
            Body::VertexDecl { elements } => {
                assert!(elements <= 8, "{elements} elements");
                elements as usize * 8
            }
            Body::DisplayList { words } => {
                assert!(words <= 16, "{words} words");
                words as usize * 4
            }
            Body::Texture { .. } | Body::Surface { .. } | Body::VertexShader | Body::PixelShader => 0,
        };
        let data = || Payload { pad: Vec::new(), bytes: source_data(data_len), missing: 0 };
        Record {
            table_id: word(object, 0xc),
            table_flags,
            id: word(object, 0x18),
            flags: word(object, 0x1c),
            stale_pointer,
            body,
            header_pad: Vec::new(),
            data: (table_flags & NO_DATA == 0).then(data),
        }
    }

    /// `file` with every run of padding emptied, to compare it with a model that has none.
    fn without_pads(mut file: Precache) -> Precache {
        file.tail_pad.clear();
        for r in &mut file.records {
            r.header_pad.clear();
            if let Some(d) = &mut r.data {
                d.pad.clear();
            }
        }
        file
    }

    #[test]
    fn fn_00759020_save_writes_every_kind() {
        let v = load(include_str!("../tests/fn_vectors/00759020.vec"), "0x00759020");
        let mut kinds_seen = Vec::new();
        let (mut flags_apart, mut mismatched) = (0, 0);
        for c in &v.cases {
            let manager = &c.inputs[0];
            let n = c.input_u32(1);
            let kind = Kind::from_number(word(manager, 0xc)).expect("kind");
            let count = word(manager, 0x10);
            assert!(count <= 3, "case {}: {count} records", c.index);
            assert_eq!(c.output_u32(0) & 0xff, 1, "case {}: Save's result", c.index);

            let end = word(&c.outputs[2], 4) as usize;
            assert!(end <= c.outputs[1].len(), "case {}: the file ends at {end:#x}", c.index);
            let (exe, rest) = c.outputs[1].split_at(end);
            assert!(rest.iter().all(|&b| b == 0), "case {}: written past the end", c.index);

            let records = (0..count as usize).map(|i| record_of(kind, &c.inputs[2 + i])).collect();
            let model = Precache { kind, records, tail_pad: Vec::new() };
            let read_back = read(exe).unwrap_or_else(|e| panic!("case {}: {e}", c.index));
            assert_eq!(without_pads(read_back.clone()), model, "case {}", c.index);
            assert_eq!(write(&read_back).expect("write"), exe, "case {}", c.index);
            kinds_seen.push(kind);
            flags_apart += read_back.records.iter().filter(|r| r.table_flags != r.flags).count();
            for m in read_back.size_mismatches() {
                assert_eq!((m.table, m.present), (0, 0), "case {}", c.index);
                assert_eq!(read_back.records[m.record].stale_pointer, 0, "case {}", c.index);
                mismatched += 1;
            }

            // The path: `sprintf(path, "precache\%s%i.precache", stem, n)`, the first call recorded.
            let calls = &c.outputs[3];
            assert_eq!(word(calls, 4), 0, "case {}: the first call is sprintf", c.index);
            let format = &calls[20..43];
            assert_eq!(format, b"precache\\%s%i.precache\0", "case {}", c.index);
            let stem = &calls[47..56];
            let number = word(calls, 56);
            assert_eq!(number, n, "case {}", c.index);
            let stem = stem.split(|&b| b == 0).next().expect("a stem");
            let path = format!("{}{number}.precache", String::from_utf8_lossy(stem));
            assert_eq!(kind.file_name(n), path, "case {}", c.index);
        }
        assert!(Kind::ALL.iter().all(|k| kinds_seen.contains(k)), "every kind is saved: {kinds_seen:?}");
        // One surface whose table and header flags differ; the index, vertex, declaration and list with no object.
        assert_eq!((flags_apart, mismatched), (1, 4));
    }

    /// What `Load` hands the manager's `AddResource` and each record's `ReadData`, against what `read` returns.
    #[test]
    fn fn_00759350_load_delivers_headers_and_data() {
        let v = load(include_str!("../tests/fn_vectors/00759350.vec"), "0x00759350");
        let mut mismatched = Vec::new();
        for c in &v.cases {
            let case = c.index;
            let vars = &c.inputs[3];
            let end = word(vars, 4) as usize;
            assert!(end <= c.inputs[2].len(), "case {case}: a file of {end:#x} bytes");
            let bytes = &c.inputs[2][..end];
            // Where this case's allocator starts.
            let arena_at = word(vars, 0x20);
            let accepted = c.output_u32(0) & 0xff == 1;
            let objects = &c.outputs[1];
            let sinks = &c.outputs[2];
            let arena = &c.outputs[3];
            let delivered = word(&c.outputs[4], 0);

            // The one message the exe logs here: an index buffer's `ReadData` found the file short (`0xBD64B8`).
            let logged = word(&c.outputs[5], 0);
            let file = match read(bytes) {
                Ok(file) => file,
                Err(e) => {
                    assert!(!accepted, "case {case}: the port says {e}");
                    continue;
                }
            };
            assert!(accepted, "case {case}: the exe refuses a file the port reads");
            let cut = file.cut_short();
            assert_eq!(logged == 0x00BD_64B8, cut, "case {case}: logged {logged:#x}");
            assert!(cut || logged == 0, "case {case}: logged {logged:#x}");
            assert_eq!(delivered as usize, file.records.len(), "case {case}: records delivered");
            assert!(file.records.len() <= 3, "case {case}: the spec has room for three objects");
            let mut sink = 0;
            for (i, r) in file.records.iter().enumerate() {
                let object = &objects[0x100 * i..0x100 * (i + 1)];
                // The header `Load` passes on: the file's bytes with word 2 zeroed.
                let mut header = Vec::new();
                for w in [r.id, r.flags, 0].into_iter().chain(r.body.words()) {
                    header.extend_from_slice(&w.to_le_bytes());
                }
                assert_eq!(&object[0x80..0x80 + header.len()], header.as_slice(), "case {case} record {i}");
                let Some(data) = r.loaded_data() else { continue };
                // A short `fread` and a size of 0 both leave `ReadData` before it takes a sink.
                if data.missing != 0 || data.bytes.is_empty() {
                    continue;
                }
                let got = match r.body {
                    // `Lock` hands out one 0x40-byte sink per call; the elements go to one the same way.
                    Body::IndexBuffer { .. }
                    | Body::VertexBuffer { .. }
                    | Body::VertexDecl { .. }
                    | Body::Surface { .. } => {
                        sink += 0x40;
                        &sinks[sink - 0x40..]
                    }
                    Body::DisplayList { .. } => {
                        let at = word(object, 0x20).checked_sub(arena_at).expect("a buffer in the arena") as usize;
                        assert_eq!(word(object, 0x14), word(object, 0x20), "case {case} record {i}");
                        &arena[at..]
                    }
                    Body::Texture { .. } | Body::VertexShader | Body::PixelShader => {
                        assert!(data.bytes.is_empty(), "case {case} record {i}");
                        continue;
                    }
                };
                assert!(data.bytes.len() <= 0x40, "case {case}: {} bytes", data.bytes.len());
                // A buffer takes its header's length of the table's bytes (`0x756F85`).
                let copied = match r.body {
                    Body::IndexBuffer { length, .. } | Body::VertexBuffer { length, .. } => {
                        data.bytes.len().min(length as usize)
                    }
                    _ => data.bytes.len(),
                };
                assert_eq!(&got[..copied], &data.bytes[..copied], "case {case} record {i} data");
                if copied < data.bytes.len() {
                    assert!(got[copied..data.bytes.len()].iter().all(|&b| b == 0), "case {case} record {i}");
                }
            }
            // Nothing else reached a sink: in particular not the file cut short.
            assert!(sinks[sink..].iter().all(|&b| b == 0), "case {case}: a sink was written");
            assert_eq!(write(&file).expect("write"), bytes, "case {case}");
            mismatched.extend(file.size_mismatches().iter().map(|m| (case, m.described, m.table, m.present)));
        }
        assert_eq!(
            mismatched,
            [(10, Some(16), 16, 8), (12, Some(20), 0, 0), (13, Some(8), 16, 16)],
            "the cut file, the record with no bytes and the longer block"
        );
    }

    #[test]
    fn fn_00759740_align_pads_to_16() {
        let v = load(include_str!("../tests/fn_vectors/00759740.vec"), "0x00759740");
        for c in &v.cases {
            let pos = c.input_u32(2) as usize;
            assert!(pos < 0xF0, "case {}: position {pos:#x}", c.index);
            assert_eq!(c.output_u32(0) & 0xff, 1, "case {}: AL", c.index);
            let after = word(&c.outputs[2], 0) as usize;
            let len = pad_len(pos);
            assert_eq!(after, pos + len, "case {}", c.index);
            for (i, &b) in c.outputs[1].iter().enumerate() {
                if len > 0 && i == pos {
                    assert_eq!(b, PAD_MARK, "case {}", c.index);
                } else if i < pos || i >= pos + len {
                    assert_eq!(b, 0, "case {}: byte {i:#x} written", c.index);
                }
            }
        }
    }

    /// The words a manager initialiser stores: name, magic, kind, record count and record header size.
    fn check_manager(c: &Case, kind: Kind, name_at: u32) {
        let m = &c.outputs[1];
        assert_eq!(word(m, 4), name_at, "case {}", c.index);
        let name = c.outputs[2].split(|&b| b == 0).next().expect("a name");
        assert_eq!(name, kind.stem().as_bytes(), "case {}", c.index);
        let empty = write(&Precache { kind, records: Vec::new(), tail_pad: Vec::new() }).expect("write");
        assert_eq!(&m[8..24], empty.as_slice(), "case {}: an empty file is these four words", c.index);
    }

    macro_rules! manager_init {
        ($test:ident, $file:literal, $function:literal, $kind:expr, $name_at:literal) => {
            #[test]
            fn $test() {
                let v = load(include_str!($file), $function);
                for c in &v.cases {
                    check_manager(c, $kind, $name_at);
                }
            }
        };
    }

    manager_init!(fn_007570a0_index_manager, "../tests/fn_vectors/007570a0.vec", "0x007570a0", Kind::IndexBuffer, 0x00BD_65A4);
    manager_init!(fn_007575f0_vertex_manager, "../tests/fn_vectors/007575f0.vec", "0x007575f0", Kind::VertexBuffer, 0x00BD_231C);
    manager_init!(fn_007578e0_pshader_manager, "../tests/fn_vectors/007578e0.vec", "0x007578e0", Kind::PixelShader, 0x00BD_69E8);
    manager_init!(fn_00757cc0_vertdecl_manager, "../tests/fn_vectors/00757cc0.vec", "0x00757cc0", Kind::VertexDecl, 0x00BD_6C30);
    manager_init!(fn_00758170_surface_manager, "../tests/fn_vectors/00758170.vec", "0x00758170", Kind::Surface, 0x00BD_6E88);
    manager_init!(fn_007584c0_vshader_manager, "../tests/fn_vectors/007584c0.vec", "0x007584c0", Kind::VertexShader, 0x00BD_6FEC);
    manager_init!(fn_007589a0_texture_manager, "../tests/fn_vectors/007589a0.vec", "0x007589a0", Kind::Texture, 0x00BA_FFA8);
    manager_init!(fn_00758e10_display_manager, "../tests/fn_vectors/00758e10.vec", "0x00758e10", Kind::DisplayList, 0x00BD_7350);

    /// A run of padding for file position `pos`, with its stack bytes numbered from 0x80 so that a moved byte shows.
    fn numbered_pad(pos: usize) -> Vec<u8> {
        (0..pos.next_multiple_of(16) - pos).map(|i| if i == 0 { PAD_MARK } else { 0x80 + i as u8 }).collect()
    }

    /// The offsets at which two files of one length differ.
    fn differing(a: &[u8], b: &[u8]) -> Vec<usize> {
        assert_eq!(a.len(), b.len());
        (0..a.len()).filter(|&i| a[i] != b[i]).collect()
    }

    /// Changing one parsed field changes that field's bytes and no others: the table's id and flags apart from the
    /// header's. A changed length word writes, and is reported as a size mismatch.
    #[test]
    fn write_changes_only_the_bytes_of_the_field_changed() {
        const FLIP: u32 = 0xA5A5_A5A4; // every byte changes, the NO_DATA bit does not
        for kind in Kind::ALL {
            // Words after the third, sized so that each record's data block is 8 bytes.
            let (words, data_len, length_word): (Vec<u32>, usize, Option<usize>) = match kind {
                Kind::Texture => ((0x100..0x10A).collect(), 0, None),
                Kind::Surface => ((0x200..0x207).collect(), 8, None),
                Kind::IndexBuffer | Kind::VertexBuffer => (vec![0x300, 0x301, 0x302, 8], 8, Some(3)),
                Kind::VertexDecl => (vec![1], 8, Some(0)),
                Kind::DisplayList => (vec![2], 8, Some(0)),
                Kind::VertexShader | Kind::PixelShader => (Vec::new(), 0, None),
            };
            let header = kind.header_size();
            let mut pos = FILE_HEADER + 2 * TABLE_ENTRY;
            let (mut records, mut header_at, mut data_at) = (Vec::new(), Vec::new(), Vec::new());
            for i in 0..2u32 {
                let header_pad = numbered_pad(pos);
                pos += header_pad.len();
                header_at.push(pos);
                pos += header;
                let body = Body::from_words(kind, &words).expect("body");
                records.push(Record {
                    table_id: 0x1000 + i,
                    table_flags: 1,
                    id: 0x1000 + i,
                    flags: 1,
                    stale_pointer: 0x2000 + i,
                    body,
                    header_pad,
                    data: None,
                });
            }
            for r in &mut records {
                let pad = numbered_pad(pos);
                pos += pad.len();
                data_at.push(pos);
                pos += data_len;
                r.data = Some(Payload { pad, bytes: (1..=data_len as u8).collect(), missing: 0 });
            }
            let file = Precache { kind, records, tail_pad: numbered_pad(pos) };
            let bytes = write(&file).expect("write");
            assert_eq!(read(&bytes).expect("read"), file, "{}", kind.stem());

            let word_at = |at: usize| at..at + 4;
            for i in 0..2 {
                let (entry, at) = (FILE_HEADER + i * TABLE_ENTRY, header_at[i]);
                let changed = |edit: &dyn Fn(&mut Record)| {
                    let mut other = file.clone();
                    edit(&mut other.records[i]);
                    write(&other).map(|out| differing(&bytes, &out))
                };
                let only = |from: usize| Ok::<Vec<usize>, String>(word_at(from).collect());
                assert_eq!(changed(&|r| r.table_id ^= FLIP), only(entry), "{} table id {i}", kind.stem());
                assert_eq!(changed(&|r| r.table_flags ^= FLIP), only(entry + 4), "{} table flags {i}", kind.stem());
                assert_eq!(changed(&|r| r.id ^= FLIP), only(at), "{} id {i}", kind.stem());
                assert_eq!(changed(&|r| r.flags ^= FLIP), only(at + 4), "{} flags {i}", kind.stem());
                let pointer: Vec<usize> = word_at(at + 8).collect();
                assert_eq!(changed(&|r| r.stale_pointer ^= FLIP), Ok(pointer), "{} pointer {i}", kind.stem());
                for k in 0..words.len() {
                    let edit = |r: &mut Record| {
                        let mut other = words.clone();
                        other[k] ^= FLIP;
                        r.body = Body::from_words(kind, &other).expect("body");
                    };
                    assert_eq!(changed(&edit), only(at + 12 + 4 * k), "{} word {k} of record {i}", kind.stem());
                    let mut other = file.clone();
                    edit(&mut other.records[i]);
                    let reported: Vec<usize> = other.size_mismatches().iter().map(|m| m.record).collect();
                    let want = if length_word == Some(k) { vec![i] } else { Vec::new() };
                    assert_eq!(reported, want, "{} word {k} of record {i}", kind.stem());
                }
                for j in 0..data_len {
                    let got = changed(&|r| r.data.as_mut().expect("data").bytes[j] ^= 0xFF);
                    assert_eq!(got, Ok(vec![data_at[i] + j]), "{} data byte {j} of record {i}", kind.stem());
                }
            }
        }
    }

    /// Every precache file of the installed game reads whole and writes back the same bytes.
    #[cfg(feature = "retail")]
    #[test]
    fn retail_files_read_and_write_back() {
        let wad = mercs2_formats::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let game = wad.parent().and_then(|data| data.parent()).expect("vz.wad is in <game>/data");
        let dir = game.join("Precache");
        let listing = std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display()));
        let mut names: Vec<String> = listing
            .map(|f| f.expect("directory entry").file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".precache"))
            .collect();
        names.sort();
        let mut want: Vec<String> = Kind::ALL.iter().flat_map(|k| (0..34).map(|n| k.file_name(n))).collect();
        want.sort();
        assert_eq!(names, want, "{}: the game has 34 files of each kind", dir.display());

        for kind in Kind::ALL {
            let mut records = 0;
            for n in 0..34 {
                let path = dir.join(kind.file_name(n));
                let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                let file = read(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert_eq!(file.kind, kind, "{}", path.display());
                let written = write(&file).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(written == bytes, "{}: written back differs", path.display());
                records += file.records.len();
            }
            println!("{}: 34 files, {records} records", kind.stem());
        }
    }
}
