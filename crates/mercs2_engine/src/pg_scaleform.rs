//! `PgScaleform`: Pandemic's implementation of Scaleform's renderer interface (constructor `0x4ADFF0`, vtable
//! `0xBAD188`, interface vtable `0xBAD0F4`, object size `0x6D0C0`, one instance in `[0x01175A58]`). Its methods take
//! Scaleform's draw calls and turn them into calls on the game's render core (`0x8544D0`, `0x854570`, `0x8546A0`,
//! `0x84EC60`, `0x854620`, the LTI buffers `0x7520xx`).
//!
//! The object is modelled from its constructor: only the fields the ported methods touch, each with its offset in the
//! object. Elements are `0x1B0` bytes each, `0x400` of them from object offset `0x30` (`lea eax,[esi+0x30]` in `0x4AD540`); the block from `+0x6C000` holds the
//! per-frame state. Where a method reaches the render core, the port function does the work up to the call, prints one
//! `[unported] 0x<callee>` line and leaves out what depends on the call.

/// Size of one element of the element array (`imul ecx,ecx,0x1b0` in `0x4AE6C0`).
pub const ELEMENT_SIZE: usize = 0x1B0;
/// Number of elements built by the base-class constructor `0x4AD540`.
pub const ELEMENT_COUNT: usize = 0x400;
/// Object offset of element 0.
pub const ELEMENT_BASE: usize = 0x30;

use std::sync::atomic::{AtomicBool, Ordering};

/// The single-precision `1.0` at `[0x00B9B664]` (bytes `0000803F`).
pub const ONE_BITS: u32 = 0x3F80_0000;

/// What the x87 does to a 32-bit value loaded with `fld m32` and stored with `fstp m32`: the bits come back unchanged
/// except a signalling NaN, which leaves as the quiet NaN with the same payload.
pub fn fld_fstp_f32(bits: u32) -> u32 {
    let is_nan = (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0;
    if is_nan {
        bits | 0x0040_0000
    } else {
        bits
    }
}

/// A 2x3 matrix block (`0x4ADB90`): six floats from offset `+4` of its owner.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mat2x3Block {
    /// `+0x04..+0x1B`: `m[0]` at `+4`, `m[1]` at `+8`, `m[2]` at `+0xC`, `m[3]` at `+0x10`, `m[4]` at `+0x14`, `m[5]` at `+0x18`.
    pub m: [f32; 6],
}

impl Mat2x3Block {
    /// `0x004ADB90`: writes the identity, `1.0` at `+4` and `+0x14` and `0.0` at `+8`, `+0xC`, `+0x10`, `+0x18`.
    pub fn init_identity(&mut self) {
        self.m = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    }
}

/// A render-command record of `0x74` bytes (the element of the array built by the constructor `0x4ADFF0`, and the
/// destination of `0x4ADE10` and `0x4ADE90`), as 29 little-endian words: word `n` is at offset `4n`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawCommand {
    /// The record's words.
    pub words: [u32; 0x1D],
}

impl DrawCommand {
    /// `0x004ADD90` (the element constructor of `0x4ADFF0`'s array): `1.0` at `+0xC`, `+0x14`, `+0x1C`, `+0x24`, `+0x30`,
    /// `+0x40`, `+0x54`, `+0x64`; `0.0` at `+0x10`, `+0x18`, `+0x20`, `+0x28`, `+0x34`, `+0x38`, `+0x3C`, `+0x44`,
    /// `+0x58`, `+0x5C`, `+0x60`, `+0x68`; zero words at `+0`, `+4`, `+0x2C`, `+0x50`. The words at `+8`, `+0x48`,
    /// `+0x4C`, `+0x6C`, `+0x70` are not written.
    pub fn construct(&mut self) {
        for i in [3, 5, 7, 9, 12, 16, 21, 25] {
            self.words[i] = ONE_BITS;
        }
        for i in [4, 6, 8, 10, 13, 14, 15, 17, 22, 23, 24, 26, 0, 1, 11, 20] {
            self.words[i] = 0;
        }
    }
}

/// A texture binding of nine words, the source `0x4ADE10` and `0x4ADE90` copy into a command record: word 0 a flag,
/// words 1..=6 floats, words 7 and 8 integers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureBind {
    /// The nine words.
    pub words: [u32; 9],
}

/// `0x004ADE10` (`ecx` = a texture binding, `edx` = eight matrix words, stack = the record): writes a type-2 command.
/// `record[0] = 2`, `record[0x2C] = bind[0]`, `record[0x30..0x44]` = the floats `bind[1..=6]` (x87 load and store),
/// `record[0x48] = bind[7]`, `record[0x4C] = bind[8]`, `record[8] = -1`, `record[0xC..0x2C]` = the eight matrix words.
pub fn write_command_type2(bind: &TextureBind, matrix: &[u32; 8], record: &mut DrawCommand) {
    record.words[0] = 2;
    record.words[0x2C / 4] = bind.words[0];
    for i in 0..6 {
        record.words[0x30 / 4 + i] = fld_fstp_f32(bind.words[1 + i]);
    }
    record.words[0x48 / 4] = bind.words[7];
    record.words[0x4C / 4] = bind.words[8];
    record.words[2] = 0xFFFF_FFFF;
    record.words[3..11].copy_from_slice(matrix);
}

/// `0x004ADE90` (`esi` = the record, `edx` = eight matrix words, `eax` = `use_first`, `edi` = the second binding,
/// stack = `tag` and `extra`): writes a type-3 command. With `use_first` zero, no second binding and `extra` zero the
/// matrix goes to `+0xC..+0x2C`, `tag` to `+4`, zero to `+0x2C` and `3` to `+0`. Otherwise `0x4ADE10` is run on the
/// first binding when there is one (else on the second), the second binding's nine words go to `+0x50..+0x70`, `tag` to
/// `+4` and `3` to `+0`.
///
/// `first` is the binding `eax` points to (`None` for zero), `second` the one `edi` points to.
pub fn write_command_type3(
    first: Option<&TextureBind>,
    second: Option<&TextureBind>,
    matrix: &[u32; 8],
    tag: u32,
    extra: u32,
    record: &mut DrawCommand,
) {
    if first.is_none() && second.is_none() && extra == 0 {
        record.words[3..11].copy_from_slice(matrix);
        record.words[1] = tag;
        record.words[0x2C / 4] = 0;
        record.words[0] = 3;
        return;
    }
    if let Some(bind) = first.or(second) {
        write_command_type2(bind, matrix, record);
    } else {
        println!("[pg_scaleform] 0x004ADE90: no binding for 0x004ADE10 (the exe passes ecx = 0)");
    }
    if let Some(s) = second {
        record.words[0x50 / 4] = s.words[0];
        for i in 1..7 {
            record.words[0x50 / 4 + i] = fld_fstp_f32(s.words[i]);
        }
        record.words[0x6C / 4] = s.words[7];
        record.words[0x70 / 4] = s.words[8];
    }
    record.words[1] = tag;
    record.words[0] = 3;
}

/// One element of the array at object offset `+0x30` (`0x1B0` bytes); only the fields the ported methods touch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Element {
    /// Element `+0x1A0` (object `+0x1D0` for element 0): `0xFFFF` after `0x4AD650`.
    pub mask: u16,
    /// Element `+0x1A2` (object `+0x1D2` for element 0): the blend word `0x4AE6C0` selects.
    pub blend: u16,
}

static ELEMENT_RECORD_LOGGED: AtomicBool = AtomicBool::new(false);

impl Element {
    /// `0x004AD650` (`ecx` = the element): the record at element `+0x20` is initialised by `0x84E180` (not ported: one
    /// `[unported]` line is printed for the whole run and its writes are left out), then the word at element `+0x1A0` is
    /// set to `0xFFFF` and the word at `+0x1A2` to `default_blend`, the word at `[0x0196DCA8]`.
    pub fn construct(&mut self, default_blend: u16) {
        if !ELEMENT_RECORD_LOGGED.swap(true, Ordering::Relaxed) {
            println!("[unported] 0x0084E180 element record initialiser (element +0x20..+0x1A0)");
        }
        self.mask = 0xFFFF;
        self.blend = default_blend;
    }
}

/// The four blend words the render core keeps for modes 1..=4 (`[0x0144ED08]`, `[0x0144E9E0]`, `[0x0144EBF8]`,
/// `[0x0144EAF0]`, 16-bit each).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlendWords {
    /// Mode 1 at `0x144ED08`, mode 2 at `0x144E9E0`, mode 3 at `0x144EBF8`, mode 4 at `0x144EAF0`.
    pub by_mode: [u16; 4],
}

/// Counters `0x4B04F0` reads and resets (object `+0x6C224`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// `+0x6C224`.
    pub a: u32,
    /// `+0x6C228`.
    pub b: u32,
    /// `+0x6C22C`.
    pub c: u32,
}

/// The PgScaleform object (see the module doc), the fields the ported methods touch.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PgScaleform {
    /// `+0`: the vtable pointer.
    pub vtable: u32,
    /// `+4`, `+8`, `+0xC`: the interface identity words and the word the header constructor `0x46AB30` zeroes, the
    /// pointer to the object's [`WeakProxy`].
    pub ident: [u32; 3],
    /// `+0x10`: the double-buffer index, 0 or 1.
    pub buffer_index: u32,
    /// `+0x14`, two words: the element count of each half of the double buffer.
    pub element_counts: [u32; 2],
    /// `+0x1C`, `+0x20`, `+0x24`, `+0x28`.
    pub tail_words: [u32; 4],
    /// Elements from `+0x30`, `0x1B0` bytes each.
    pub elements: Vec<Element>,
    /// `+0x6C030..+0x6C050`: eight words, the last four of which are an empty circular list (`+0x6C040` and `+0x6C044` hold
    /// the address of `+0x6C040`).
    pub list_block: [u32; 8],
    /// The entries of the list at `+0x6C030` (count word `list_block[0]`, tail, head; nodes `{entry, next, previous}`),
    /// as texture object addresses from the head.
    pub held_textures: Vec<u32>,
    /// The entries of the circular list at `+0x6C040`, as texture object addresses from the head's next (each object
    /// is linked through its own words `+0x10` and `+0x14`).
    pub textures: Vec<u32>,
    /// The circle of nodes linked through their words `+4` and `+8`, in order from the one `+0x6D098` points at (the
    /// next of the renderer's own node at `+0x6D090`, vtable `0xBAD0F4`, which `0x4ADFF0` links to itself). The
    /// renderer's node is one of them; alone in the circle it is element 0.
    pub cache: Vec<CacheEntry>,
    /// `+0x6C050`, `+0x6C054`: the viewport width and height.
    pub viewport: [u32; 2],
    /// `+0x6C0A4`: the dynamic vertex buffer, 16-byte vertices.
    pub vertex_buf: Vec<[u32; 4]>,
    /// `+0x6C0B0`: the number of vertices in `vertex_buf`.
    pub vertex_count: u32,
    /// `+0x6C0B8`: the vertex count when the last append began.
    pub vertex_mark: u32,
    /// `+0x6C0BC`: the fill command record (`0x74` bytes, built by `0x4ADD90`).
    pub fill_cmd: DrawCommand,
    /// `+0x6C130`: the second command record.
    pub second_cmd: DrawCommand,
    /// `+0x6C1BC`: the user matrix, six floats.
    pub user_matrix: [u32; 6],
    /// `+0x6C1EC`: matrix A, six floats.
    pub matrix_a: [u32; 6],
    /// `+0x6C204`: matrix B, eight words.
    pub matrix_b: [u32; 8],
    /// `+0x6C224`: the render counters.
    pub stats: RenderStats,
}

/// `0x004AE760`'s answer: `[0x00FF46C0] + 4 * [0x00FF46D4]` is stored to `[0x01175A54]`; the port returns the sum.
pub fn command_cursor(buffer_base: u32, count: u32) -> u32 {
    buffer_base.wrapping_add(count.wrapping_mul(4))
}

/// The capability words `0x4AEFB0` writes.
pub const CAPS: [u32; 4] = [0x330D, 0x1B, 0x36B, 0x1000];

impl PgScaleform {
    /// `0x0046AB30` (the native body behind the SecuROM slot `0x4AD600`, `eax` = the object): `+0` is set to `0xBD7BA4` and
    /// `+0xC` to zero; when `+4` is `0x56471E89` and `+8` is `0x9FE1234A` the words become `1` and `0xCFB254`, otherwise
    /// `0` and `0xCFB24C`; `+0` ends as `0xBACE48`. The probe counter the exe decrements at `0x24F4065` is not modelled.
    pub fn construct_header(&mut self) {
        let known = self.ident[0] == 0x5647_1E89 && self.ident[1] == 0x9FE1_234A;
        self.ident[2] = 0;
        if known {
            self.ident[0] = 1;
            self.ident[1] = 0x00CF_B254;
        } else {
            self.ident[0] = 0;
            self.ident[1] = 0x00CF_B24C;
        }
        self.vtable = 0x00BA_CE48;
    }

    /// `0x004AD540` (`esi` = the object, at address `object_address`): the header constructor, then `+0` = `0xBACEC8`,
    /// `+0x10` = 0, the `0x400` elements (the array constructor `0x401860` over `+0x30` with `0x4AD650`, run here as
    /// `Element::construct` with `default_blend`), the words `+0x6C030..+0x6C03C` zero, the circular list at `+0x6C040`
    /// pointing at itself, `+0x6C048` and `+0x6C04C` zero, the viewport `0x500` by `0x2D0`, and `+0x14..+0x28` zero.
    pub fn construct_base(&mut self, object_address: u32, default_blend: u16) {
        self.construct_header();
        self.vtable = 0x00BA_CEC8;
        self.buffer_index = 0;
        self.elements = vec![Element::default(); ELEMENT_COUNT];
        for e in &mut self.elements {
            e.construct(default_blend);
        }
        let list = object_address.wrapping_add(0x6C040);
        self.list_block = [0, 0, 0, 0, list, list, 0, 0];
        self.held_textures.clear();
        self.textures.clear();
        self.viewport = [0x500, 0x2D0];
        self.element_counts = [0, 0];
        self.tail_words = [0; 4];
    }

    /// `0x004AE660` (`edx` = the vertices, stack = their count): remembers the current vertex count in `+0x6C0B8`, then
    /// copies each 16-byte vertex to `vertex_buf[vertex_count]` and bumps `+0x6C0B0`. A count of zero or less copies
    /// nothing.
    pub fn append_vertices(&mut self, vertices: &[[u32; 4]]) {
        self.vertex_mark = self.vertex_count;
        for v in vertices {
            let at = self.vertex_count as usize;
            if self.vertex_buf.len() <= at {
                self.vertex_buf.resize(at + 1, [0; 4]);
            }
            self.vertex_buf[at] = *v;
            self.vertex_count = self.vertex_count.wrapping_add(1);
        }
    }

    /// `0x004AE6C0` (`eax` = the object, stack = the mode): sets the blend word of element
    /// `buffer_index + 2 * element_counts[buffer_index]` to the word of mode 1..=4 and leaves every other mode alone.
    pub fn select_blend(&mut self, mode: u32, words: &BlendWords) {
        let m = mode.wrapping_sub(1);
        if m > 3 {
            return;
        }
        let cur = self.buffer_index as usize;
        let count = self.element_counts.get(cur).copied().unwrap_or(0) as usize;
        let idx = cur + count * 2;
        match self.elements.get_mut(idx) {
            Some(e) => e.blend = words.by_mode[m as usize],
            None => println!("[pg_scaleform] 0x004AE6C0: element {idx} is not in the array"),
        }
    }

    /// `0x004AF5A0` (`ecx` = the object, stack = six floats): copies them to `+0x6C1EC`.
    pub fn set_matrix_a(&mut self, src: &[u32; 6]) {
        for (d, s) in self.matrix_a.iter_mut().zip(src) {
            *d = fld_fstp_f32(*s);
        }
    }

    /// `0x004AF5E0`: copies six floats to `+0x6C1BC`.
    pub fn set_user_matrix(&mut self, src: &[u32; 6]) {
        for (d, s) in self.user_matrix.iter_mut().zip(src) {
            *d = fld_fstp_f32(*s);
        }
    }

    /// `0x004AF620`: copies eight words to `+0x6C204`.
    pub fn set_matrix_b(&mut self, src: &[u32; 8]) {
        self.matrix_b = *src;
    }

    /// `0x004B04F0` (`ecx` = the object, stack = `out` and `reset`): the counters at `+0x6C224` are copied to `out` when
    /// there is one, and zeroed when `reset` is non-zero in its low byte.
    pub fn read_stats(&mut self, out: Option<&mut RenderStats>, reset: u8) {
        if let Some(o) = out {
            *o = self.stats;
        }
        if reset != 0 {
            self.stats = RenderStats::default();
        }
    }

    /// `0x004AFAF0` (stack = a texture binding): `0x4ADE10` with that binding, matrix B (`+0x6C204`) and the fill
    /// record (`+0x6C0BC`) as the destination.
    pub fn forward_type2(&mut self, bind: &TextureBind) {
        write_command_type2(bind, &self.matrix_b, &mut self.fill_cmd);
    }

    /// `0x004AFB10` (stack = `tag`, `first`, `second`, `extra`, `ret 0x10`): `0x4ADE90` with matrix B and the fill record
    /// (`+0x6C0BC`) as the destination.
    pub fn forward_type3(&mut self, first: Option<&TextureBind>, second: Option<&TextureBind>, tag: u32, extra: u32) {
        write_command_type3(first, second, &self.matrix_b, tag, extra, &mut self.fill_cmd);
    }

    /// `0x004AFA70` (stack = a packed colour): `0x75F540` transforms the colour through matrix B (`ecx = +0x6C204`),
    /// then word 0 of the fill record is set to 1 and word 2 to the transformed colour. The colour transform is not
    /// ported: its line is printed and word 2 is not written.
    pub fn set_fill_texture(&mut self, _colour: u32) {
        println!("[unported] 0x0075F540 colour transform of the fill texture colour through the matrix at +0x6C204");
        self.fill_cmd.words[0] = 1;
    }

    /// `0x004AFAB0`: the same as `0x4AFA70` on the second record (`+0x6C130`, word 2 at `+0x6C138`).
    pub fn set_second_texture(&mut self, _colour: u32) {
        println!("[unported] 0x0075F540 colour transform of the second texture colour through the matrix at +0x6C204");
        self.second_cmd.words[0] = 1;
    }
}

/// `0x004AEFB0` (stack = four words): writes the renderer's capability words `0x330D`, `0x1B`, `0x36B`, `0x1000` to
/// offsets `+0`, `+4`, `+8`, `+0xC` and answers 1.
pub fn query_caps(out: &mut [u32; 4]) -> bool {
    *out = CAPS;
    true
}

/// The single-precision `1/255` at `[0x00BAC8BC]` (bytes `8180803B`).
pub const ONE_OVER_255_BITS: u32 = 0x3B80_8081;

/// The render core's command-stream globals `0x4AEE50` reads and advances.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CommandStream {
    /// `[0x00FF46D0]`: address of the data block memory.
    pub data_ptr: u32,
    /// `[0x00FF46C8]`: byte offset of the next free data block.
    pub data_offset: u32,
    /// `[0x00FF46D4]`: the number of command words written to the command buffer `[0x00FF46C0]`.
    pub command_words: u32,
    /// `[0x0144EAD8]`: the first command's count word.
    pub first_count: u32,
    /// `[0x0144EAD4]`: the first command's tag word.
    pub first_tag: u32,
    /// `[0x0144EAE0]`: the second command's count word.
    pub second_count: u32,
    /// `[0x0144EADC]`: the second command's tag word.
    pub second_tag: u32,
}

impl CommandStream {
    /// One command, four words `{3, tag, pointer, min(count, 1)}` (signed minimum) at the next free command words.
    fn push_command(&mut self, cmds: &mut [u32], tag: u32, pointer: u32, count: u32) {
        let at = self.command_words as usize;
        let kept = if (count as i32) < 1 { count } else { 1 };
        match cmds.get_mut(at..at + 4) {
            Some(w) => w.copy_from_slice(&[3, tag, pointer, kept]),
            None => println!("[pg_scaleform] 0x004AEE50: command words {at}..{} are not in the buffer", at + 4),
        }
        self.command_words = self.command_words.wrapping_add(4);
    }

    /// `0x004AEE50` (`eax` = eight floats `s0..s7`): writes the data block at `data_ptr + data_offset` as
    /// `s0, s2, s4, s6, s1/255, s3/255, s5/255, s7/255` (the last four by `mulss` with `0x3B808081`), advances
    /// `data_offset` by `0x20`, then pushes a type-3 command for the block when `first_count` is non-zero and one for its
    /// second half (`+0x10`) when `second_count` is non-zero. `data` is the memory at `data_ptr`.
    pub fn push_scaled_pair(&mut self, src: &[u32; 8], data: &mut [u32], cmds: &mut [u32]) {
        let block = self.data_ptr.wrapping_add(self.data_offset);
        let k = f32::from_bits(ONE_OVER_255_BITS);
        let scaled = |i: usize| (f32::from_bits(src[i]) * k).to_bits();
        let words = [src[0], src[2], src[4], src[6], scaled(1), scaled(3), scaled(5), scaled(7)];
        let at = (self.data_offset / 4) as usize;
        match data.get_mut(at..at + 8) {
            Some(w) => w.copy_from_slice(&words),
            None => println!("[pg_scaleform] 0x004AEE50: data words {at}..{} are not in the block", at + 8),
        }
        self.data_offset = self.data_offset.wrapping_add(0x20);
        if self.first_count != 0 {
            self.push_command(cmds, self.first_tag, block, self.first_count);
        }
        if self.second_count != 0 {
            self.push_command(cmds, self.second_tag, block.wrapping_add(0x10), self.second_count);
        }
    }
}

/// The first `0x60` bytes of the `0x180`-byte state record `0x4B0B60` allocates, as 24 little-endian words.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateRecord {
    /// Word `n` is at offset `4n`.
    pub words: [u32; 0x18],
}

static STATE_ELEMENT_LOGGED: AtomicBool = AtomicBool::new(false);

impl StateRecord {
    /// `0x004B0B60` (after the allocation, which is Rust's here): `1.0` at `+8`, `+0xC`, `+0x20`, `+0x34`, `+0x48`, `+0x5C`;
    /// `0.0` at `+0`, `+4`, `+0x10`, `+0x24..+0x30`, `+0x38..+0x44`, `+0x4C..+0x58`; the words at `+0x14..+0x1C` are not
    /// written. The ten `0x1C`-byte elements the array constructor `0x401860` builds at `+0x60` with `0x40B500` are not
    /// ported: its line is printed once for the whole run and the elements are left out.
    pub fn construct(&mut self) {
        for i in [0, 1, 4, 9, 10, 11, 12, 14, 15, 16, 17, 19, 20, 21, 22] {
            self.words[i] = 0;
        }
        for i in [2, 3, 8, 13, 18, 23] {
            self.words[i] = ONE_BITS;
        }
        if !STATE_ELEMENT_LOGGED.swap(true, Ordering::Relaxed) {
            println!("[unported] 0x0040B500 element constructor of the ten 0x1C-byte elements at +0x60");
        }
    }
}

/// A two-word slot that holds an object (`0x4AFC60`'s first argument): `+0` is not touched, `+4` holds the object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HeldSlot {
    /// `+0`.
    pub word0: u32,
    /// `+4`: the held object, zero for none.
    pub held: u32,
}

/// `0x004AFC60` (stack = the slot and one word the function ignores): when the slot holds an object, its first vtable
/// entry (the scalar-deleting destructor) runs on it with the flag `1`, here `destroy(object, 1)`, and the slot is
/// cleared; an empty slot is left alone.
pub fn release_held(slot: &mut HeldSlot, destroy: &mut dyn FnMut(u32, u32)) {
    if slot.held != 0 {
        destroy(slot.held, 1);
        slot.held = 0;
    }
}

/// A buffer cache: a hash table of `0x1400` slots (`0x4B0750`'s `ecx`): `+0` the number of entries, values from `+8`,
/// keys from `+0x5008`, a zero key marking a free slot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BufferCache {
    /// `+0`: the number of entries.
    pub count: u32,
    /// `+8`, `0x1400` words.
    pub values: Vec<u32>,
    /// `+0x5008`, `0x1400` words.
    pub keys: Vec<u32>,
}

impl Default for BufferCache {
    fn default() -> Self {
        BufferCache { count: 0, values: vec![0; 0x1400], keys: vec![0; 0x1400] }
    }
}

impl BufferCache {
    /// `0x004B0750` (`esi` = the key, stack = a pointer to the value): linear probing from `key % 0x1400` to the first
    /// slot whose key is zero; the key and the value go there and the count goes up. The exe loops forever on a full
    /// table; the port prints a line and stops after one turn of the table. The probe counters the exe keeps in
    /// SecuROM's data at `0x24F4315` and `0x24F431C` are not modelled.
    pub fn insert(&mut self, key: u32, value: u32) {
        let mut slot = (key % 0x1400) as usize;
        let mut steps = 0;
        while self.keys[slot] != 0 {
            slot = (slot + 1) % 0x1400;
            steps += 1;
            if steps >= 0x1400 {
                println!("[pg_scaleform] 0x004B0750: the cache table is full");
                return;
            }
        }
        self.keys[slot] = key;
        self.values[slot] = value;
        self.count = self.count.wrapping_add(1);
    }
}

/// One node of the cache circle at `+0x6D098`; only the words `0x4B07D0` reads or writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheEntry {
    /// The two words at `[entry + 0xC]`, `None` when `+0xC` is zero.
    pub holder: Option<HeldSlot>,
    /// `+0x10`: the word passed with the holder to the release.
    pub key: u32,
    /// `+0x1C`: the number of passes the entry has been through.
    pub age: u32,
    /// The word at `+0xC` of the object `[[entry + 0x24]]` points at: `None` when `+0x24` is zero, `Some(0)` when
    /// `[+0x24]` is zero.
    pub bytes: Option<u32>,
}

/// The cache is trimmed when its entries' sizes add up to more than this (`cmp [..], 0x4E20` at `0x4B0858`).
pub const CACHE_LIMIT: u32 = 0x4E20;
/// An entry is a candidate for release only when its age is above this (`cmp esi, 5` at `0x4B082D`).
pub const CACHE_MIN_AGE: u32 = 5;
/// Address of the two-word release slot `0x4B07D0` empties on every call (`[0x0144EE04]`, `[0x0144EE08]`).
pub const PENDING_RELEASE_ADDRESS: u32 = 0x0144_EE04;

/// A Scaleform weak-pointer proxy, the object `+0xC` of a renderer points at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WeakProxy {
    /// `+0`: the number of references.
    pub refs: u32,
    /// `+4`: non-zero while the object it stands for lives.
    pub alive: u8,
}

static ELEMENT_RELEASE_LOGGED: AtomicBool = AtomicBool::new(false);

impl PgScaleform {
    /// `0x004AD720` (vtable slot `+0x84`; stack = a texture object): appends the texture to the list at `+0x6C030`
    /// (`0x4ADAE0`, SecuROM slot `[0x0245DF24]` to `0x4BEDE0`), then calls the function `[[texture + 8]]` on it, here
    /// `hook`. The exe's branches for a failed node allocation have no counterpart.
    pub fn hold_texture(&mut self, texture: u32, hook: &mut dyn FnMut(u32)) {
        self.held_textures.push(texture);
        self.list_block[0] = self.list_block[0].wrapping_add(1);
        hook(texture);
    }

    /// `0x004AD750` (vtable slot `+0x80`): calls vtable slot `+0x30` (`release`) on every entry of the list at
    /// `+0x6C030` from its head, then empties the list (`0x4079D0`, SecuROM slot `[0x0245DEC0]` to `0x47B2D0`).
    pub fn release_held_textures(&mut self, release: &mut dyn FnMut(u32)) {
        for &t in &self.held_textures {
            release(t);
        }
        self.clear_held_textures();
    }

    /// `0x0047B2D0` (`edi` = the list): frees every node, taking one off the count for each.
    fn clear_held_textures(&mut self) {
        self.list_block[0] = self.list_block[0].wrapping_sub(self.held_textures.len() as u32);
        self.held_textures.clear();
    }

    /// `0x004B07D0` (stack = the renderer): one pass over the circle of [`PgScaleform::cache`], from element 1 to the
    /// last: element 0, the node `+0x6D098` points at, only ends the walk and is not visited. Every visited node's age
    /// goes up by one; the sizes of those that have a holder and a buffer are added up. When the sum is above
    /// [`CACHE_LIMIT`], the entry of those with the greatest age above [`CACHE_MIN_AGE`] (compared as signed, the first
    /// of equals) is released through vtable slot `+0x38` (`0x4AFC60`, [`release_held`]) and its holder's two words are
    /// zeroed. Then, whatever the sum, the slot `pending` at [`PENDING_RELEASE_ADDRESS`] is emptied: when its first word
    /// is non-zero, that object's vtable slot `+0x38` (`release_pending`: the object, the slot's address, `1`) runs on it.
    pub fn trim_cache(
        &mut self,
        pending: &mut [u32; 2],
        destroy: &mut dyn FnMut(u32, u32),
        release_pending: &mut dyn FnMut(u32, u32, u32),
    ) {
        let mut total = 0u32;
        let mut best = 0i32;
        let mut victim = None;
        for (i, e) in self.cache.iter_mut().enumerate().skip(1) {
            e.age = e.age.wrapping_add(1);
            let mut old = 0u32;
            if let (Some(bytes), Some(_)) = (e.bytes, e.holder) {
                if e.age > CACHE_MIN_AGE {
                    old = e.age;
                }
                total = total.wrapping_add(bytes);
            }
            if old as i32 > best {
                best = old as i32;
                victim = Some(i);
            }
        }
        if total > CACHE_LIMIT {
            if let Some(holder) = victim.and_then(|i| self.cache[i].holder.as_mut()) {
                release_held(holder, destroy);
                *holder = HeldSlot::default();
            }
        }
        if pending[0] != 0 {
            release_pending(pending[0], PENDING_RELEASE_ADDRESS, 1);
        }
        *pending = [0, 0];
    }

    /// `0x004AD680`, the destructor's body: `+0` = `0xBACEC8`; while the list at `+0x6C040` has an entry, vtable
    /// slot `+0x2C` (`detach`) runs on the first one (the loop ends only when `detach` takes entries off the list; it
    /// does not do so itself); the list at `+0x6C030` is emptied (`0x4079D0`);
    /// `0x84E620` releases the record at `+0x20` of each element from the last to the first (not ported, as the records
    /// `0x84E180` builds are not: one `[unported]` line is printed for the whole run); `+0` = `0xBD7BA4`; the weak
    /// proxy at `+0xC` is marked dead and loses one reference. Returns whether that was the last, on which the exe
    /// frees the proxy.
    pub fn destroy(&mut self, detach: &mut dyn FnMut(&mut PgScaleform, u32), proxy: Option<&mut WeakProxy>) -> bool {
        self.vtable = 0x00BA_CEC8;
        while let Some(&t) = self.textures.first() {
            detach(self, t);
        }
        self.clear_held_textures();
        if !ELEMENT_RELEASE_LOGGED.swap(true, Ordering::Relaxed) {
            println!("[unported] 0x0084E620 release of the element records (element +0x20)");
        }
        self.vtable = 0x00BD_7BA4;
        match proxy {
            Some(p) => {
                p.alive = 0;
                p.refs = p.refs.wrapping_sub(1);
                p.refs == 0
            }
            None => false,
        }
    }
}

/// The type word of a texture asset, `pandemic_hash_m2("texture")`, as `0x4AD8E0` passes it to `0x874150`.
pub const TEXTURE_ASSET_TYPE: u32 = 0xF011_157A;

/// The renderer's texture object (vtable `0xBACF50`); only the words the ported methods touch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PgTexture {
    /// The object's address, by which the renderer's lists know it.
    pub address: u32,
    /// `+0x30`: the texture asset's name hash.
    pub name: u32,
}

impl PgTexture {
    /// `0x004AD8E0` (vtable slot `+0x18`): looks the asset up with `0x874150` on `{name, TEXTURE_ASSET_TYPE}` (under the
    /// critical section at `0x1174FFC`) and returns whether there is one whose 16-bit word at `+0x14` is 2 or 4. `find`
    /// is the lookup: that word of the asset found, `None` when there is none.
    pub fn asset_is_kind_2_or_4(&self, find: &mut dyn FnMut([u32; 2]) -> Option<u16>) -> bool {
        matches!(find([self.name, TEXTURE_ASSET_TYPE]), Some(2 | 4))
    }

    /// `0x004AD940` (vtable slot `+0x2C`; `renderer` is the object `+0x24` points at): takes the first node of the
    /// renderer's list at `+0x6C030` that holds this texture off it (`0x416B80`, SecuROM slot `[0x02459198]` to
    /// `0x656930`), if there is one, then runs vtable slot `+0x30` (`release`) on the texture in every case.
    pub fn detach(&self, renderer: Option<&mut PgScaleform>, release: &mut dyn FnMut(u32)) {
        if let Some(r) = renderer {
            if let Some(i) = r.held_textures.iter().position(|&t| t == self.address) {
                r.held_textures.remove(i);
                r.list_block[0] = r.list_block[0].wrapping_sub(1);
            }
        }
        release(self.address);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_nan_helper() {
        assert_eq!(fld_fstp_f32(0xFF80_0001), 0xFFC0_0001);
        assert_eq!(fld_fstp_f32(0x3F80_0000), 0x3F80_0000);
    }
}
