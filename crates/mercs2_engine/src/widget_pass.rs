//! Draws the in-game widget tree's Image and Sprite widgets: each a textured quad over its corrected rect
//! in the widget's colour, as the widget pass `FUN_00619760` draws them (`0x0061980B..0x00619B30`).
//!
//! Image and Sprite share one draw, vtable `+0x04` = `0x0061D070` (Image vtable `0x00BBC878`, Sprite
//! vtable `0x00BBCA68`, both entry 1): it reads the corrected rect (vtable `+0x20`) and the colour
//! (`+0x4C`), skips a degenerate rect, and hands `0x006179A0` the rect, the texture handle `+0x130`, the
//! texture coordinates `+0x140..+0x14C`, the rotation `+0x150` and the pixel aspect
//! `[[0x00DFC2F8]+0x2BD0]`. `0x006179A0` builds four vertices, in the order
//! `(x1,y1) (x1,y2) (x2,y1) (x2,y2)`, each with the colour in its vertex; a texture handle of 0 takes the
//! branch at `0x00617D26` with no texture bound.
//!
//! Text is the widget pass's third drawn class: vtable `0x00BBCE68` entry 1 is `0x006226B0`, which
//! returns when the segment list `+0x164` is empty and otherwise jumps to the draw `0x00625780`. That
//! draw reads the corrected rect through vtable `+0x20` (`0x00974BA0`: `lea eax,[ecx+0x40]`) and walks
//! the segments, handing each text run to `0x00617F60` (colour, string, x, y, font hash, x scale, y scale),
//! which queues it on the font object found by hash. See [`text_quads`] for what is ported, and what is
//! left loud.
//!
//! Not drawn here: Flash, Minimap (later parts of the HUD stream), and the Image forms that need
//! code the port has no data for: a tiled Image (`+0x1B8`, `0x0061E6B0`) and a filled one
//! (`+0x19C`/`+0x1A0`, `0x0061DB20`/`0x0061E0A0`). A tiled Image is a hard error.

use std::collections::{HashMap, HashSet};

use mercs2_formats::font::Font;
use wgpu::util::DeviceExt;

use crate::widgets::{DrawItem, TextData, WidgetKind, WidgetTree};

/// The texture a quad samples: an Image holds its texture's hash (`+0x130`, `SetImageTexture` `0x005B7110`), a font
/// page is known by its hash only (`Mtrl_Parse` builds `{hash, 0xF011157A}`,
/// `docs/reverse_engineer/eighth_language_wiring.md` §10.2); a Sprite names it (`SetSpriteTexture` `0x005BB850`
/// is not read: the port keeps the name it is given).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TextureKey {
    Name(String),
    Hash(u32),
}

/// Where the pass gets its textures.
pub trait WidgetImages {
    fn image(&mut self, key: &TextureKey) -> Result<mercs2_formats::texture::TextureData, String>;
}

/// Where the text layout gets its fonts (type `0x99E77ACE`), by the hash the widget holds at `+0x138`.
pub trait FontSource {
    fn font(&mut self, hash: u32) -> Result<&Font, String>;
    /// The text of the string key `key` (`pandemic_hash_m2` of it) in the language table; `None` when no
    /// table holds the key.
    fn string(&mut self, key: &str) -> Result<Option<String>, String>;
    /// The text of the string key whose hash is `hash` (a `[0x%08X]` token, `0x00626890`), as [`Self::string`].
    fn string_by_hash(&mut self, hash: u32) -> Result<Option<String>, String>;
    /// A text widget whose string needs code the port has not got: it is not drawn, and this says so.
    fn not_ported(&mut self, widget: u64, what: String);
}

const SHADER: &str = r#"
struct Out { @builtin(position) pos: vec4<f32>, @location(0) uv: vec2<f32>, @location(1) color: vec4<f32> }
@vertex fn vs(@location(0) pos: vec2<f32>, @location(1) uv: vec2<f32>, @location(2) color: vec4<f32>) -> Out {
    var o: Out;
    o.pos = vec4<f32>(pos, 0.0, 1.0);
    o.uv = uv;
    o.color = color;
    return o;
}
@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@fragment fn fs(i: Out) -> @location(0) vec4<f32> { return textureSample(tex, samp, i.uv) * i.color; }
"#;

/// One widget's quad: what `0x006179A0` is handed.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetQuad {
    /// The handle of the widget the quad draws (a Text widget draws one quad per glyph).
    pub widget: u64,
    /// The texture; `None` is the nil texture (handle 0).
    pub texture: Option<TextureKey>,
    /// The corrected rect `[x1, y1, x2, y2]`, in pixels of the target.
    pub rect: [f32; 4],
    /// `+0x140..+0x14C`, `(u0, v0, u1, v1)`.
    pub uv: [f32; 4],
    /// The widget's RGBA, 0..1.
    pub color: [f32; 4],
    /// `+0x150`, radians.
    pub rotation: f32,
    /// `[[0x00DFC2F8]+0x2BD0]`: the viewport table's pixel aspect.
    pub aspect: f32,
    /// Drawn after the Flash layers: the Minimap's owner sign (`0x0061FC90`) sits over its movie.
    pub over_flash: bool,
    /// `+0x1B0`/`+0x1B4` when `+0x1B8` is set: the pie slice's start and end angle, radians (`0x0061E6B0`).
    pub pie: Option<[f32; 2]>,
}

impl WidgetQuad {
    /// The vertices the quad draws, `(position, uv)` as a triangle strip. Without a pie slice they are
    /// [`Self::corners`] and [`Self::uvs`]. With one (`0x0061E6B0`, INFERRED from its listing and PROVEN against
    /// the original's reticle ring in `ws-hud13h`): both angles are taken off `[0x00DF6A90]` (a quarter turn),
    /// the end raised by a full turn (`[0x00DF6A8C]`) until it is not below the start, and each ray from the
    /// rect's centre is divided by `max(|cos|, |sin|)` so it ends on the rect's edge; the texture
    /// coordinates follow the same point. The fan is a convex polygon: centre, start, every corner the sweep
    /// passes, end. Zero is at the top and angles grow clockwise on the y-down screen (the original's ring
    /// `128..232` is the lower arc). The polygon goes out as a strip by taking its vertices alternately from
    /// both ends.
    pub fn vertices(&self) -> Vec<([f32; 2], [f32; 2])> {
        let Some([a0, a1]) = self.pie else {
            return self.corners().into_iter().zip(self.uvs()).collect();
        };
        let quarter = std::f32::consts::FRAC_PI_2;
        let (start, mut end) = (a0 - quarter, a1 - quarter);
        while end < start {
            end += std::f32::consts::TAU;
        }
        let [x1, y1, x2, y2] = self.rect;
        let (cx, cy, hw, hh) = ((x1 + x2) * 0.5, (y1 + y2) * 0.5, (x2 - x1) * 0.5, (y2 - y1) * 0.5);
        let [u0, v0, u1, v1] = self.uv;
        let (um, vm, uh, vh) = ((u0 + u1) * 0.5, (v0 + v1) * 0.5, (u1 - u0) * 0.5, (v1 - v0) * 0.5);
        let ray = |t: f32| {
            let (s, c) = t.sin_cos();
            let m = c.abs().max(s.abs());
            let (nx, ny) = (c / m, s / m);
            ([cx + hw * nx, cy + hh * ny], [um + uh * nx, vm + vh * ny])
        };
        let mut angles = vec![start];
        let mut k = ((start + 3.0 * std::f32::consts::FRAC_PI_4) / quarter).floor() + 1.0;
        loop {
            let t = -3.0 * std::f32::consts::FRAC_PI_4 + k * quarter;
            if t >= end {
                break;
            }
            angles.push(t);
            k += 1.0;
        }
        angles.push(end);
        let mut poly = vec![([cx, cy], [um, vm])];
        poly.extend(angles.into_iter().map(ray));
        if self.rotation != 0.0 {
            let (rs, rc) = self.rotation.sin_cos();
            for (p, _) in &mut poly {
                let dx = (p[0] - cx) / self.aspect;
                let dy = p[1] - cy;
                *p = [(dx * rc - dy * rs) * self.aspect + cx, dx * rs + dy * rc + cy];
            }
        }
        let centre = poly[0];
        let mut out = Vec::with_capacity(poly.len() * 2);
        let last = poly.len() - 1;
        for (n, p) in poly.iter().enumerate().skip(1) {
            out.push(*p);
            if n < last {
                out.push(centre);
            }
        }
        out
    }

    /// The four corners in vertex order `(x1,y1) (x1,y2) (x2,y1) (x2,y2)`. A rotation other than exactly 0
    /// (`0x00617B29`) turns each about the rect's centre (`x1 + (x2-x1)*0.5`, `0x00617AD7..0x00617B09`),
    /// the offset's x divided by the aspect before the turn and multiplied by it after (`0x00617B6B`,
    /// `0x00617BFE`). INFERRED: the turn is a rotation about +Z by `rotation` (the exe builds it from a
    /// sine table, `0x00823AE0`, 8192 steps to the turn; this uses the exact sine), so a positive angle
    /// runs clockwise on a y-down screen.
    pub fn corners(&self) -> [[f32; 2]; 4] {
        let [x1, y1, x2, y2] = self.rect;
        let mut c = [[x1, y1], [x1, y2], [x2, y1], [x2, y2]];
        if self.rotation != 0.0 {
            let cx = (x2 - x1) * 0.5 + x1;
            let cy = (y2 - y1) * 0.5 + y1;
            let (s, k) = self.rotation.sin_cos();
            for p in &mut c {
                let dx = (p[0] - cx) / self.aspect;
                let dy = p[1] - cy;
                p[0] = (dx * k - dy * s) * self.aspect + cx;
                p[1] = dx * s + dy * k + cy;
            }
        }
        c
    }

    /// The four texture coordinates in vertex order.
    pub fn uvs(&self) -> [[f32; 2]; 4] {
        let [u0, v0, u1, v1] = self.uv;
        [[u0, v0], [u0, v1], [u1, v0], [u1, v1]]
    }
}

/// The texture coordinates of a Sprite's frame (`0x006222A0`): the sheet is `floor(texture / frame)`
/// frames wide (`0x00622330` stores the counts at `+0x1D4`/`+0x1D8`), frame `n` is column `n - row*cols`
/// of row `n / cols`, and the rectangle is that cell over the sheet's size. INFERRED: the exe's sprite
/// step writes this to `+0x140` each frame the sprite shows; a sprite whose sizes were never set keeps
/// the Image constructor's `(0, 0, 1, 1)`.
pub fn sprite_uv(frame: u32, frame_size: [f32; 2], texture_size: [f32; 2]) -> [f32; 4] {
    if frame_size[0] <= 0.0 || frame_size[1] <= 0.0 || texture_size[0] <= 0.0 || texture_size[1] <= 0.0 {
        return [0.0, 0.0, 1.0, 1.0];
    }
    let cols = ((texture_size[0] / frame_size[0]) as i32).max(1) as u32;
    let row = frame / cols;
    let col = frame - row * cols;
    let (iw, ih) = (1.0 / texture_size[0], 1.0 / texture_size[1]);
    let (x, y) = (col as f32 * frame_size[0], row as f32 * frame_size[1]);
    [iw * x, ih * y, (frame_size[0] + x) * iw, (frame_size[1] + y) * ih]
}

/// The font hash a text widget holds when none was set (`0x00622397`'s constructor: `[+0x138] = 0x339761F4`).
pub const DEFAULT_FONT: u32 = 0x3397_61F4;

/// `[0x00BEAAC4]`: the 2/3 every text size is multiplied by (`0x00625822`; also `GetTextWidth`, `0x006226D0`).
const TEXT_SIZE_FACTOR: f32 = f32::from_bits(0x3F2A_AAAB);

/// The fonts a text widget's `+0x138` maps to another before the draw (`0x00626081..0x006260A8`, taken
/// when `[[0x00ED3B1C]+0x3B4] != -1`): their targets depend on state the port has not read.
const REMAPPED_FONTS: [u32; 3] = [0x9487_F0E7, 0x1C7E_3B7C, 0x6048_BB64];

/// The key of a string that is one `[Key]` token (`[Tutorial.Helicopter]` is `Tutorial.Helicopter`); `None`
/// for any other string, including one with a second bracket inside.
pub fn bracket_key(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    (!inner.is_empty() && !inner.contains(['[', ']'])).then_some(inner)
}

/// The classifier's result for a token's name: the code of its hash-tree leaf (`0x02F50200..0x02F52000`),
/// keyed by `pandemic_hash_m2(name)`. Each row is one leaf: `cmp eax,K` then a `je` to `mov eax,C`, or a `jne`
/// whose fall-through is `mov eax,C` (the leaf may follow a `jg` first). The 80 rows are every such leaf of the
/// range (`classifier_leaves.tsv` in the ws-icons3 evidence folder). The names of `move`, `jump`, `aim`, `PDA`,
/// `action` and the stick tokens are checked by hash (`tools/pandemic_hash.py --m2`); the others are not named.
const CONTROL_TOKENS: [(u32, u8); 80] = [
    (0x1825_9EE5, 0x0B),
    (0x1837_1579, 0x24),
    (0x2A6E_0FE5, 0x25),
    (0x3B43_A4CF, 0x14),
    (0x3DF3_5696, 0x4D),
    (0x3FE3_E716, 0x12),
    (0x0490_78E3, 0x3A),
    (0x4EE7_5DB5, 0x4A),
    (0x4F47_0893, 0x10),
    (0x511F_E123, 0x41),
    (0x548C_1668, 0x27),
    (0x581B_7022, 0x02),
    (0x63E1_2438, 0x2B),
    (0x6D30_B214, 0x4B),
    (0x6D79_4F60, 0x07),
    (0x6F6C_F61A, 0x49),
    (0x71E4_4114, 0x13),
    (0x7BE8_9060, 0x39),
    (0x7CBC_144C, 0x21),
    (0x7E1D_CB21, 0x42),
    (0x8190_EC52, 0x36),
    (0x82AE_4A15, 0x44),
    (0x84EF_3124, 0x11),
    (0x8DE3_A4ED, 0x2A),
    (0x9080_FF08, 0x43),
    (0x9668_F8AE, 0x26),
    (0x9E80_AD50, 0x47),
    (0x9F3F_3A14, 0x38),
    (0xA2CA_5842, 0x45),
    (0xA730_9ABE, 0x08),
    (0xB3D4_6573, 0x42),
    (0xB71D_D934, 0x1C),
    (0xBCE3_4AED, 0x37),
    (0x0C39_EBC8, 0x31),
    (0xC819_2FE5, 0x3D),
    (0xC90C_9D3B, 0x0E),
    (0xD052_D74E, 0x2E),
    (0xD94C_1329, 0x46),
    (0x0DA5_48FF, 0x40),
    (0xDB7B_568B, 0x28),
    (0xDE37_036F, 0x33),
    (0xE210_3285, 0x0F),
    (0xE454_F6CA, 0x05),
    (0xE817_2192, 0x19),
    (0xEA77_D5FB, 0x1D),
    (0x0F1E_629A, 0x15),
    (0xF1E9_9764, 0x1F),
    (0xF747_07AD, 0x22),
    (0xFC99_FA68, 0x1B),
    (0xFF79_F472, 0x20),
    (0x9B73_F6C1, 0x4C),
    (0x9F11_D989, 0x30),
    (0xA683_6F18, 0x09),
    (0xAC16_EF44, 0x45),
    (0xB76A_C2DF, 0x3B),
    (0xC532_AB43, 0x2C),
    (0xC931_7CA4, 0x03),
    (0xD068_75A7, 0x1A),
    (0xDE1B_1225, 0x06),
    (0xE0B9_1B35, 0x23),
    (0xE474_45BE, 0x16),
    (0xE861_BC73, 0x32),
    (0xF325_49FB, 0x44),
    (0xFA62_754E, 0x3C), // PDA
    (0xFC70_3E23, 0x34),
    (0xFEB5_B94F, 0x3F), // action
    (0x04C0_F966, 0x3E),
    (0x0EB1_2AD4, 0x0C),
    (0x15A5_0D8F, 0x0D),
    (0x1AB1_001A, 0x43),
    (0x36E7_0342, 0x01),
    (0x3F59_609B, 0x17),
    (0x4BF0_5DD1, 0x0A),
    (0x4FB0_B23C, 0x18),
    (0x5336_DD54, 0x2F), // aim
    (0x5E69_A8AD, 0x48),
    (0x6C26_6E39, 0x29),
    (0x6F4B_07D9, 0x04),
    (0x6FBE_1165, 0x35), // jump
    (0x7C11_619A, 0x2D), // move
];

/// The classifier code of a token whose name hashes to `hash`; `None` is the classifier's `0x50`, a name
/// the port does not look up (see [`token_piece`]).
pub fn control_code(hash: u32) -> Option<u8> {
    CONTROL_TOKENS.iter().find(|(h, _)| *h == hash).map(|(_, c)| *c)
}

/// The glyph a control code draws (`0x006265E0`, its switch over the codes `0x2D..=0x4D`). `0x40` and `0x41`
/// depend on `[0x00D1E50C]` and are refused; the other codes' drawing is not read.
pub fn control_glyph(code: u8) -> Result<u16, &'static str> {
    Ok(match code {
        0x2D | 0x2E => 0xE008,
        0x2F | 0x30 => 0xE009,
        0x31 => 0xE00B,
        0x32 => 0xE004,
        0x33 | 0x34 => 0xE001,
        0x35 => 0xE000,
        0x36 => 0xE002,
        0x37 => 0xE00A,
        0x38 => 0xE006,
        0x39 | 0x4A => 0xE01B,
        0x3A => 0xE005,
        0x3B => 0xE007,
        0x3C => 0xE00E,
        0x3D => 0xE00D,
        0x3E | 0x4C => 0xE018,
        0x3F => 0xE003,
        0x40 | 0x41 => return Err("reads [0x00D1E50C] in 0x006265E0 (not ported)"),
        0x42 => 0xE010,
        0x43 => 0xE011,
        0x44 => 0xE012,
        0x45 => 0xE013,
        0x46 => 0xE014,
        0x47 => 0xE015,
        0x48 => 0xE016,
        0x49 => 0xE017,
        0x4B => 0xE01A,
        0x4D => 0xE019,
        _ => return Err("its drawing is not read (the segment kinds 0x00625720 or the bar 0x4E)"),
    })
}

/// The token text of classifier codes `0x01..=0x4D`, in code order (`0x00BBCAFC..0x00BBCE48`, `0x624690`'s switch): the
/// text before the token's closing bracket, which the exe's strings do not carry.
const TOKEN_TEXT: [&str; 0x4D] = [
    "[red", "[green", "[white", "[yellow", "[ctrl", "[neut", "[objt", "[2ndobjt", "[blip", "[flagpmc", "[flagallies", "[flagchina", "[flagpirates",
    "[flagguerillas", "[flagoil", "[flagvz", "[flagcivilian", "[objaction", "[objdefend", "[objdeliver", "[objdestroy", "[objoutpost", "[objverify",
    "[objaction2", "[objdefend2", "[objdelivery2", "[objdestroy2", "[objoutpost2", "[objverify2", "[vehboat", "[vehmheavy", "[vehheli", "[supply",
    "[vehmlight", "[airstrike", "[vehcivilian", "[fuel", "[fuelsilo", "[cash", "[contract", "[shop", "[check0", "[check1", "[indent", "[move",
    "[left stick", "[aim", "[right stick", "[zoom", "[crouch", "[bash", "[honk", "[jump", "[reload", "[sprint", "[sfire", "[sswitch", "[pfire",
    "[pswitch", "[pda", "[pause", "[support", "[action", "[confirm", "[cancel", "[l-stick left", "[l-stick right", "[l-stick up", "[l-stick down",
    "[r-stick left", "[r-stick right", "[r-stick up", "[r-stick down", "[dpad left", "[dpad right", "[dpad up", "[dpad down",
];

/// `0x624690` (`eax` = the classifier code, `ecx` = the value, stack argument = the destination, which the port returns): the
/// text of a code's token. Codes `0x01..=0x4D` give their [`TOKEN_TEXT`] string; `0x4E` the bar with the value held to
/// 0..=100 (`"[bar%d"`); `0x50` the value as `"[0x%08x"`; code 0, `0x4F` and everything above `0x50` the empty string. The exe copies
/// the string out only when it is at most `0x40` characters (`0x624AEB`), which every one of these is.
pub fn token_text(code: u32, value: i32) -> String {
    match code {
        1..=0x4D => TOKEN_TEXT[code as usize - 1].to_string(),
        0x4E => format!("[bar{}", value.clamp(0, 100)),
        0x50 => format!("[0x{:08x}", value as u32),
        _ => String::new(),
    }
}

/// One piece of a text string, as the exe's classifier `0x02F50000` splits it (`0x00624C70` jumps there;
/// `map_classifier.md` in the ws-icons1 evidence folder has the reads).
#[derive(Clone, Debug, PartialEq)]
pub enum TextPiece {
    /// A character drawn as itself (classifier result 0).
    Char(u16),
    /// `\n`, or the token `[n]`: classifier result `0x4F`.
    Break,
    /// A control-icon token: the font glyph of its code (`0x006265E0`).
    Icon { code: u8, glyph: u16 },
    /// A colour token (classifier codes 1..=8): the colour value the run takes from here to the next colour token,
    /// or to the end of the string (`0x00623F00` at `0x006240CC`; the value's colour is [`text_colour`]).
    Colour(u8),
    /// A token `0x00623F00` draws no glyph for (classifier codes `0x0B..=0x2C` and `0x14`). Its default branch at
    /// `0x0062452E` skips the token and never emits the run of characters before it, so [`split_text`] drops them.
    Dropped,
    /// A token the port does not draw; the text names the exe path that would.
    Unported(String),
}

/// The colour value of each classifier code 1..=8 (`0x00625720`'s table at `0x0062575C`: code 1 to value 1, 2 to 2,
/// 3 to 4, 4 to 3, 5 to 4, 6 to 5, 7 to 6, 8 to 7).
const COLOUR_VALUE_OF_CODE: [u8; 8] = [1, 2, 4, 3, 4, 5, 6, 7];

/// The colour a run takes for its colour value (`0x00625903`'s switch, cases 1..=7). The floats are the exe's constant
/// bit patterns (PROVEN from the constants at `0x00B9B664`, `0x00B9854C`, `0x00BBB99C`, `0x00D2D840`, `0x00BEB62C`,
/// `0x00B9852C`). The alpha is the widget's own alpha, except value 5, which takes `min(alpha, 0.99)` (`0x004076A0`).
/// Value 0, and any other value, is the widget's own colour (`0x006259FB`, through vtable `+0x4C`).
pub fn text_colour(value: u8, base: [f32; 4]) -> [f32; 4] {
    let a = base[3];
    match value {
        1 => [1.0, 0.2, 0.2, a],
        2 => [0.5, 1.0, 0.5, a],
        3 => [1.0, 1.0, 0.0, a],
        4 => [1.0, 1.0, 1.0, a],
        5 => {
            let v = f32::from_bits(0x3F7D_70A4);
            [v, v, v, a.min(v)]
        }
        6 => [1.0, f32::from_bits(0x3F48_C8C9), 0.0, a],
        7 => [0.2, 0.8, 0.0, a],
        _ => base,
    }
}

/// The index of the `]` that closes the `[` at `open`, counting nested brackets (`0x02F50052..0x02F5007C`);
/// `None` when no `]` closes it, and then the `[` is a plain character (the classifier returns 0).
fn token_end(chars: &[char], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (k, &c) in chars.iter().enumerate().skip(open + 1) {
        match c {
            ']' if depth == 0 => return Some(k),
            ']' => depth -= 1,
            '[' => depth += 1,
            _ => {}
        }
    }
    None
}

/// What the classifier makes of one `[body]` token, in the order its bytes test: `bar…` (0x4E), `n` (0x4F),
/// `!…` (the `-1` flag), then the name's hash tree (`0x02F50250..`), and the name path (`0x50`).
fn token_piece(body: &str) -> TextPiece {
    let n = body.chars().count();
    if body.starts_with("bar") && n > 3 {
        return TextPiece::Unported(format!("[{body}]: the bar value (classifier 0x4E, digit loop at 0x02F50101) is not ported"));
    }
    if body == "n" {
        return TextPiece::Break;
    }
    if body.starts_with('!') && n > 1 {
        return TextPiece::Unported(format!("[{body}]: the '!' flag (classifier sets *out = -1, 0x02F501B6) is not ported"));
    }
    match control_code(mercs2_formats::hash::pandemic_hash_m2(body)) {
        Some(code @ 1..=8) => TextPiece::Colour(COLOUR_VALUE_OF_CODE[usize::from(code) - 1]),
        // `0x14` (`objdeliver`) lies in this range.
        Some(0x0B..=0x2C) => TextPiece::Dropped,
        Some(code) => match control_glyph(code) {
            Ok(glyph) => TextPiece::Icon { code, glyph },
            Err(why) => TextPiece::Unported(format!("[{body}]: classifier code 0x{code:02X}: {why}")),
        },
        None => TextPiece::Unported(format!(
            "[{body}]: a name token (classifier 0x50): the name is looked up through 0x00626890 and 0x0046423E (binding tables), not ported"
        )),
    }
}

/// Split a string the way the classifier does: `\n` and `[n]` break, a control-icon token is its glyph, every
/// other `[...]` is [`TextPiece::Unported`], and any other character is itself.
pub fn split_text(s: &str) -> Vec<TextPiece> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\n' {
            out.push(TextPiece::Break);
        } else if c == '[' {
            match token_end(&chars, i) {
                Some(close) if close > i + 1 => {
                    let body: String = chars[i + 1..close].iter().collect();
                    let piece = token_piece(&body);
                    if piece == TextPiece::Dropped {
                        // The run of characters since the last colour, icon, break or dropped token is never emitted
                        // (`0x0062452E` moves the run start past the token without writing it).
                        while matches!(out.last(), Some(TextPiece::Char(_))) {
                            out.pop();
                        }
                    }
                    out.push(piece);
                    i = close + 1;
                    continue;
                }
                _ => out.push(TextPiece::Char(c as u16)),
            }
        } else {
            let mut units = [0u16; 2];
            out.extend(c.encode_utf16(&mut units).iter().map(|u| TextPiece::Char(*u)));
        }
        i += 1;
    }
    out
}

/// The name tokens of a string resolved as the expander `0x00622DE0` resolves them: `[key]` becomes the text the
/// language table holds for `key`; a key the table does not hold stays as written (its `psVar8 == 0` branch copies the
/// token). Control tokens and the other classifier forms stay for [`split_text`]. A formatted name
/// (`[key:arg:arg]`, `0x00622EDD..0x00623083`) fills the `%s` and `%d` of the key's text with the arguments in order
/// (a `%s` takes its argument whole, brackets balanced, up to the next `:`; a `%d` the leading digits); a `%` with no
/// argument left stays as written. The key is the name before the first `:` outside brackets, or a `0x…` hash literal
/// (`0x00626890`). The filled text is expanded again (INFERRED: the exe's layout classifier meets the argument's own
/// `[0x…]` token after this pass and shows its string).
fn expand_names(s: &str, fonts: &mut dyn FontSource) -> Result<String, String> {
    expand_names_by(s, &mut |key| match key {
        NameKey::Name(name) => fonts.string(name),
        NameKey::Hash(hash) => fonts.string_by_hash(hash),
    })
}

/// A key of the language table: a name, or the hash a `[0x…]` token gives.
pub(crate) enum NameKey<'a> {
    Name(&'a str),
    Hash(u32),
}

/// [`expand_names`] with the language table given as a lookup.
pub(crate) fn expand_names_by(s: &str, string: &mut dyn FnMut(NameKey) -> Result<Option<String>, String>) -> Result<String, String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close) = token_end(&chars, i) {
                let body: String = chars[i + 1..close].iter().collect();
                if is_name_token(&body) {
                    let (name, args) = split_name_args(&body);
                    let found = match name.strip_prefix("0x").or_else(|| name.strip_prefix("0X")) {
                        Some(hex) => string(NameKey::Hash(u32::from_str_radix(hex, 16).unwrap_or(0)))?,
                        None => string(NameKey::Name(&name))?,
                    };
                    match found {
                        Some(v) if !args.is_empty() => out.push_str(&expand_names_by(&fill_template(&v, &args), string)?),
                        Some(v) if v.contains('%') => return Err(format!("[{body}]: its text {v:?} has a format (0x00622DE0 %d/%s) and no arguments")),
                        Some(v) => out.push_str(&v),
                        None => out.extend(&chars[i..=close]),
                    }
                    i = close + 1;
                    continue;
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    Ok(out)
}

/// A name token's body split at its `:`s outside nested brackets: the key and the arguments.
fn split_name_args(body: &str) -> (String, Vec<String>) {
    let mut parts: Vec<String> = vec![String::new()];
    let mut depth = 0i32;
    for c in body.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ':' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(p) = parts.last_mut() {
            p.push(c);
        }
    }
    let name = parts.remove(0);
    (name, parts)
}

/// The key's text with its `%s` and `%d` filled from `args` in order (`0x00622F36..0x00623083`).
fn fill_template(text: &str, args: &[String]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut next = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '%' && matches!(chars.get(i + 1), Some('s' | 'd')) && next < args.len() {
            if chars[i + 1] == 's' {
                out.push_str(&args[next]);
            } else {
                out.extend(args[next].chars().take_while(|c| c.is_ascii_digit() || *c == '.'));
            }
            next += 1;
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Whether the wrapper counts `c` as a space: the three characters its whitespace loops test (`0x20`, `0x0A`, `0x09`).
fn is_wrap_space(c: char) -> bool {
    c == ' ' || c == '\n' || c == '\t'
}

/// The advance `0x004ACE60` returns for a code on the font: the glyph's byte 8, or 0 when the font has no glyph for it
/// or its page byte is `0xFF`. In the captured state the font's current-page byte `F+0x4B` is `0xFF`, so the exe
/// measures a page-`0xFF` record as 0 (`0x004ACE60`'s compare of `[F+0x4B]` with `[rec+0x0B]`).
fn wrap_advance(font: &Font, c: u16) -> f32 {
    font.glyphs.iter().find(|g| g.code == c).filter(|g| g.page != 0xFF).map_or(0.0, |g| f32::from(g.advance))
}

/// Whether a `[body]` token is a name (classifier result `0x50`): not the bar (`0x4E`), the `n` break (`0x4F`), the `!`
/// flag, or a control code. The same order as [`token_piece`] tests them.
fn is_name_token(body: &str) -> bool {
    !(body.starts_with("bar") && body.chars().count() > 3) && body != "n" && !body.starts_with('!') && control_code(mercs2_formats::hash::pandemic_hash_m2(body)).is_none()
}

/// `0x00623C90`'s return for the unit at `i`, and the unit's length in characters. A `[...]` token that the
/// classifier splits runs to its `]`: a control icon is its glyph's advance (`0x00626B30`, classes `0x2D..=0x4D`),
/// `[n]` (class `0x4F`) has none, and a name (class `0x50`) falls to `0x00626B30`'s `{0, 0}` block. Every unit's width
/// is `(scale * advance) * 2/3` (`0x00623D0B`, `0x00623D3E`).
fn wrap_unit(chars: &[char], i: usize, scale: f32, font: &Font) -> Result<(f32, usize), String> {
    if chars[i] == '[' {
        if let Some(close) = token_end(chars, i) {
            let body: String = chars[i + 1..close].iter().collect();
            let len = close - i + 1;
            if is_name_token(&body) {
                return Ok((0.0, len));
            }
            // A colour and a dropped token take `0x00626B30`'s `{0, 0}` block (its classes are not `0x2D..=0x4D`).
            return match token_piece(&body) {
                TextPiece::Break | TextPiece::Colour(_) | TextPiece::Dropped => Ok(((scale * 0.0) * TEXT_SIZE_FACTOR, len)),
                TextPiece::Icon { glyph, .. } => Ok(((scale * wrap_advance(font, glyph)) * TEXT_SIZE_FACTOR, len)),
                TextPiece::Unported(why) => Err(why),
                TextPiece::Char(_) => Err(format!("[{body}]: a token split to a character")),
            };
        }
    }
    let code = u16::try_from(u32::from(chars[i])).map_err(|_| format!("U+{:X}: outside the font's 16-bit codes", u32::from(chars[i])))?;
    Ok(((scale * wrap_advance(font, code)) * TEXT_SIZE_FACTOR, 1))
}

/// `0x00623BD0`: the width of the word at `i`, its units' widths summed in order after the spaces before it.
fn wrap_word(chars: &[char], mut i: usize, scale: f32, font: &Font) -> Result<f32, String> {
    while i < chars.len() && is_wrap_space(chars[i]) {
        i += 1;
    }
    let mut acc = 0.0f32;
    while i < chars.len() && !is_wrap_space(chars[i]) {
        let (t, len) = wrap_unit(chars, i, scale, font)?;
        acc += t;
        i += len;
    }
    Ok(acc)
}

/// `AFTER` and `REPLACE` (`0x00623A99..0x00623ADA`): a break goes in front of the unit at `i`, unless `i` is the end or a
/// space.
fn push_break(out: &mut Vec<char>, chars: &[char], i: usize) {
    if i < chars.len() && !is_wrap_space(chars[i]) {
        out.push('\n');
    }
}

/// The exe's text wrapper `0x00623500`, pass 2 (`0x0062378F..0x00623A43`): the string with a `\n` where a line breaks.
/// `line_width` is the widget rect's width (`x2 - x1` from the vtable's rect, `0x00623577..0x006235AB`, unscaled);
/// `scale` is `+0x144`. A word unit is `(scale * advance) * 2/3`; a space is `scale * advance` (`0x00623957`, no 2/3).
/// Every other unit is kept as it is, so a `[...]` token stays for [`split_text`].
pub fn wrap_text(chars: &[char], line_width: f32, scale: f32, font: &Font) -> Result<Vec<char>, String> {
    let n = chars.len();
    let mut out: Vec<char> = Vec::with_capacity(n + 8);
    let mut i = 0usize;
    // `fStack_28`: the width of the line so far, spaces included.
    let mut pending = 0.0f32;
    // `FLAG`: the last unit written was not a space.
    let mut after_break = true;
    // The line counter, checked against 10000 at the top of each unit (`0x0062379D`).
    let mut lines = 1u32;
    while i < n && lines <= 9999 {
        if is_wrap_space(chars[i]) {
            let mut acc = pending;
            while i < n && is_wrap_space(chars[i]) {
                let c = chars[i];
                if c == '\n' {
                    lines += 1;
                    after_break = true;
                    acc = 0.0;
                } else {
                    after_break = false;
                    acc += scale * wrap_advance(font, u16::try_from(u32::from(c)).unwrap_or(0));
                }
                out.push(c);
                i += 1;
            }
            pending = acc;
            if i >= n {
                break;
            }
        }
        let w = wrap_word(chars, i, scale, font)?;
        if line_width < w + pending {
            if !after_break {
                // REPLACE (`0x00623ABC`): the space written last becomes the break.
                if i < n && !is_wrap_space(chars[i]) {
                    let last = out.len() - 1;
                    out[last] = '\n';
                }
            } else {
                let (t, len) = wrap_unit(chars, i, scale, font)?;
                if t > line_width {
                    // The first unit alone is wider than the line: it stays, and the break follows it (`0x00623A68`).
                    out.extend_from_slice(&chars[i..i + len]);
                    i += len;
                    push_break(&mut out, chars, i);
                } else if line_width < t + pending {
                    push_break(&mut out, chars, i);
                } else {
                    // The word fits no line whole: the line is filled unit by unit (`0x00623B50`).
                    loop {
                        let (t, len) = wrap_unit(chars, i, scale, font)?;
                        pending += t;
                        out.extend_from_slice(&chars[i..i + len]);
                        i += len;
                        if i >= n {
                            return Err("the fill loop (0x00623B50) reached the end of the text, which the exe would read past".into());
                        }
                        let (next, _) = wrap_unit(chars, i, scale, font)?;
                        // the unit that does not fit ends the fill (widths are finite, so this is `!(line_width >= ...)`)
                        if line_width < next + pending {
                            break;
                        }
                    }
                    push_break(&mut out, chars, i);
                }
            }
            // LINEEND (`0x00623B0B`): the line restarts after the break.
            if i >= n || !is_wrap_space(chars[i]) {
                lines += 1;
                after_break = true;
                pending = 0.0;
            }
        } else {
            after_break = false;
            pending += w;
            while i < n && !is_wrap_space(chars[i]) {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// A glyph the layout needs, copied out of the font so the font borrow ends before any report.
#[derive(Clone, Copy)]
struct LaidGlyph {
    advance: f32,
    height: f32,
    byte10: f32,
    uv: [f32; 4],
    page: u32,
    /// The colour value of the run the glyph is in (see [`text_colour`]).
    colour: u8,
}

/// The glyph quads of one Text widget, appended to `out` in the order the exe queues them.
///
/// Ported (PROVEN from `0x00625780`): the plain path, a string in the widget's own colour (segment kind 1,
/// colour case 0 = the widget colour through vtable `+0x4C`, reveal mode `+0x154 == 0`). Justification
/// (`+0x150`, `0x00625882`): right = `x1 + (width - run)`, centre = `x1 + (width - run) * 0.5`, where `run` is
/// the sum of the glyph advances (byte 8 of the font's glyph record, `0x004ACE60`) times the x scale. The
/// scales are `+0x144 * +0x148` (the second is the viewport's height over 480, [`TextData::screen_scale`]) times 2/3, the x one
/// also times the viewport table's pixel aspect (`0x006257FE..0x00625826`).
///
/// Control icons (PROVEN from `0x00624C70`'s split and `0x006265E0`): a `[token]` whose name is in
/// [`CONTROL_TOKENS`] is the font glyph of its code, measured and placed like one character. A `\n` or `[n]`
/// starts the next line; each line is justified on its own and sits one font line height below the last
/// (INFERRED: the pitch is the font's `line_height`, to check against retail).
///
/// INFERRED, not read: each glyph is a quad of `advance * x scale` by `height * y scale` whose top is
/// `byte10 * y scale` below the run's top. The exe hands the run to `0x00617F60`, which queues it on a font
/// object found by hash; that object's vtable `+4` places the glyphs and has not been read.
///
/// Not ported, so the widget is not drawn and [`FontSource::not_ported`] says why: a name token that is not an
/// icon (its binding lookup, see [`token_piece`]) and a font in [`REMAPPED_FONTS`]
/// (`0x00626081`). A control icon whose glyph the font lacks is also reported, not drawn.
pub fn text_quads(item: &DrawItem, t: &TextData, aspect: f32, fonts: &mut dyn FontSource, out: &mut Vec<WidgetQuad>) -> Result<(), String> {
    if t.text.is_empty() {
        return Ok(());
    }
    // A whole-string key `[Name]` is the string `Name` of the language table (the name path's lookup falls back
    // to the `english` table, `0x0046423E`). A key that is a control-icon token is an icon, not a string.
    let resolved: String;
    let text: &str = match bracket_key(&t.text) {
        Some(key) if control_code(mercs2_formats::hash::pandemic_hash_m2(key)).is_none() && !key.starts_with("0x") && !key.starts_with("0X") => match fonts.string(key)? {
            Some(s) => {
                resolved = s;
                &resolved
            }
            None => {
                fonts.not_ported(item.handle, format!("{:?}: key {key} is in no language table", t.text));
                return Ok(());
            }
        },
        _ => &t.text,
    };
    let hash = if t.font.is_empty() { DEFAULT_FONT } else { mercs2_formats::hash::pandemic_hash_m2(&t.font) };
    if REMAPPED_FONTS.contains(&hash) {
        fonts.not_ported(item.handle, format!("{:?}: font 0x{hash:08X} is remapped at 0x00626081 by state the port has not read", t.text));
        return Ok(());
    }
    // Mid-string name tokens resolve first (INFERRED order: the wrapper measures the text the layout will draw).
    let expanded = match expand_names(text, fonts) {
        Ok(v) => v,
        Err(why) => {
            fonts.not_ported(item.handle, format!("{:?}: {why}", t.text));
            return Ok(());
        }
    };
    let text: &str = &expanded;
    // The wrapper (`0x00623500`, `+0x13C` set) builds the line breaks from the string, the font's advances and the
    // widget rect's width, before the layout reads the string.
    let wrapped: String;
    let text: &str = if t.wrapping {
        let chars: Vec<char> = text.chars().collect();
        let line_width = item.rect[2] - item.rect[0];
        match fonts.font(hash).and_then(|font| wrap_text(&chars, line_width, t.scale, font)) {
            Ok(v) => {
                wrapped = v.into_iter().collect();
                &wrapped
            }
            Err(why) => {
                fonts.not_ported(item.handle, format!("{:?}: wrapping (0x00623500): {why}", t.text));
                return Ok(());
            }
        }
    } else {
        text
    };
    let pieces = split_text(text);
    if let Some(TextPiece::Unported(what)) = pieces.iter().find(|p| matches!(p, TextPiece::Unported(_))) {
        fonts.not_ported(item.handle, format!("{text:?}: {what}"));
        return Ok(());
    }
    // Lines of (code unit, is a control icon, colour value). A break starts the next line and keeps the colour
    // (`0x00623F00`'s `[n]` branch does not reset it). A colour token sets the value for what follows.
    let mut lines: Vec<Vec<(u16, bool, u8)>> = vec![Vec::new()];
    let mut colour = 0u8;
    for p in &pieces {
        match p {
            TextPiece::Char(c) => lines.last_mut().ok_or("no line")?.push((*c, false, colour)),
            TextPiece::Icon { glyph, .. } => lines.last_mut().ok_or("no line")?.push((*glyph, true, colour)),
            TextPiece::Break => lines.push(Vec::new()),
            TextPiece::Colour(v) => colour = *v,
            // The characters before a dropped token were removed by `split_text`; the token itself draws nothing.
            TextPiece::Dropped => {}
            TextPiece::Unported(_) => return Err(format!("{text:?}: an unported piece reached the layout")),
        }
    }
    let font = fonts.font(hash)?;
    let [x1, y1, x2, _] = item.rect;
    let s = t.scale * t.screen_scale;
    let y_scale = s * TEXT_SIZE_FACTOR;
    let x_scale = aspect * s * TEXT_SIZE_FACTOR;
    let pitch = font.line_height as f32 * y_scale;
    let mut missing_icon: Option<u16> = None;
    let mut laid: Vec<Vec<Option<LaidGlyph>>> = Vec::with_capacity(lines.len());
    for line in &lines {
        let mut row = Vec::with_capacity(line.len());
        for &(c, icon, colour) in line {
            let g = font.glyphs.iter().find(|g| g.code == c).filter(|g| g.page != 0xFF);
            match g {
                Some(g) => {
                    let page = *font.pages.get(g.page as usize).ok_or_else(|| format!("font 0x{hash:08X}: glyph U+{:04X} names page {} of {}", g.code, g.page, font.pages.len()))?;
                    let u = |v: u16| v as f32 / 65535.0;
                    row.push(Some(LaidGlyph { advance: g.advance as f32, height: g.height as f32, byte10: g.byte10 as f32, uv: [u(g.u0), u(g.v0), u(g.u1), u(g.v1)], page, colour }));
                }
                None if icon => {
                    missing_icon = Some(c);
                    row.push(None);
                }
                // A character the font lacks advances nothing (`0x004ACE60` returns 0).
                None => row.push(None),
            }
        }
        laid.push(row);
    }
    if let Some(c) = missing_icon {
        fonts.not_ported(item.handle, format!("{:?}: control icon glyph U+{c:04X} is not in font 0x{hash:08X}", t.text));
        return Ok(());
    }
    for (li, row) in laid.iter().enumerate() {
        let mut width = 0.0f32;
        for g in row.iter().flatten() {
            width += g.advance;
        }
        let run = width * x_scale;
        let mut pen = match t.justification {
            1 => (x2 - x1 - run) + x1,
            2 => (x2 - x1 - run) * 0.5 + x1,
            _ => x1,
        };
        let line_top = y1 + li as f32 * pitch;
        for g in row.iter().flatten() {
            let adv = g.advance * x_scale;
            let top = line_top + g.byte10 * y_scale;
            out.push(WidgetQuad {
                widget: item.handle,
                texture: Some(TextureKey::Hash(g.page)),
                rect: [pen, top, pen + adv, top + g.height * y_scale],
                uv: g.uv,
                color: text_colour(g.colour, item.color),
                rotation: 0.0,
                aspect,
                over_flash: false,
                pie: None,
            });
            pen += adv;
        }
    }
    Ok(())
}

use crate::widgets::MINIMAP_SIGN_SIZE;

/// `[0xBAC8BC]` = `0x3B808081`: a colour byte's scale in the objective draw (`0x0061F638`).
const BYTE_TO_COLOUR: f32 = f32::from_bits(0x3B80_8081);
/// `[0xBEA95C]` = `0x3B088889` (1/480): the sonar's scale per line of the screen's height `[ctx+8]` (`0x0061F269`).
const SONAR_PER_LINE: f32 = f32::from_bits(0x3B08_8889);
/// `[0x19C6990..]`: the black of the square under an objective with no texture (`0x0061F532`).
const OBJECTIVE_UNDER: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// The objectives of `0x0061FC90` (`0x0061FD10`): layer 7 down to 1, each node in list order. A node that is not
/// sticky is drawn only inside the radius (`0x00621600`: its screen point within `scale * radius` of the centre). The
/// node's draw `0x0061F510`: its animations' draws first (the sonar's `0x0061F230`; size and alpha draw nothing,
/// `0x00848E20`), then, without a texture, a black square one unit larger, then the node's quad in its colour, turned
/// by its heading (plus the map's turn when it turns with the map). Units are the viewport slot's scale (times the
/// pixel aspect across); the sonar's are the screen's height over 480.
fn objective_quads(handle: u64, m: &crate::widgets::MinimapData, f: &crate::widgets::MinimapFrame, screen_height: f32, out: &mut Vec<WidgetQuad>) {
    use crate::widgets::objectives::{flags, AnimKind};
    let (sx, sy) = (f.scale * f.aspect, f.scale);
    let reach = f.scale * f.radius;
    let quad = |texture: Option<TextureKey>, at: [f32; 2], half: [f32; 2], color: [f32; 4], rotation: f32| WidgetQuad {
        widget: handle,
        texture,
        rect: [at[0] - half[0], at[1] - half[1], at[0] + half[0], at[1] + half[1]],
        uv: [0.0, 0.0, 1.0, 1.0],
        color,
        rotation,
        aspect: f.aspect,
        over_flash: true,
        pie: None,
    };
    for node in m.objectives.draw_order() {
        let [x, y] = node.screen;
        if node.flags & flags::STICKY == 0 {
            let (dx, dy) = (x - f.centre[0], y - f.centre[1]);
            if (reach * reach).partial_cmp(&(dy * dy + dx * dx)) != Some(std::cmp::Ordering::Greater) {
                continue;
            }
        }
        let angle = if node.flags & flags::ROTATE != 0 { m.rotation + node.angle } else { node.angle };
        for anim in &node.anims {
            let AnimKind::Sonar(s) = &anim.kind else { continue };
            let lines = screen_height * SONAR_PER_LINE;
            for (r, alpha) in s.drawn() {
                let half = r * 0.5;
                let colour = [s.rgba[0], s.rgba[1], s.rgba[2], alpha];
                out.push(quad((s.texture != 0).then_some(TextureKey::Hash(s.texture)), [x, y], [half * (f.aspect * lines), lines * half], colour, 0.0));
            }
        }
        if node.flags & flags::TEXTURED == 0 {
            let half = [(node.size[0] + 1.0) * sx, (node.size[1] + 1.0) * sy];
            out.push(quad(None, [x, y], half, OBJECTIVE_UNDER, angle));
        }
        let colour = [0, 8, 16, 24].map(|s| ((node.colour >> s) & 0xFF) as f32 * BYTE_TO_COLOUR);
        let texture = (node.texture != 0).then_some(TextureKey::Hash(node.texture));
        out.push(quad(texture, [x, y], [node.size[0] * sx, node.size[1] * sy], colour, angle));
    }
}

/// The Minimap widget's own draws: the rim quad (`0x006201B0`: the border texture `SetMinimapBorder` named, `154`
/// by `154` units scaled by the viewport, centred on the widget's corrected rect, turned by the map's rotation
/// `+0x148`), then `0x0061FC90`, over the movie: the GPS route, the objectives ([`objective_quads`]) and, with an
/// owner, the owner's sign (`0x0061FE50`: a black square `size + 1` and a white one `size` at the owner's place). The
/// movie is the child Flash widget. What the exe also draws and this does not is named once through
/// [`FontSource::not_ported`].
fn minimap_quads(tree: &WidgetTree, item: &DrawItem, aspect: f32, fonts: &mut dyn FontSource, out: &mut Vec<WidgetQuad>) {
    let Some(w) = tree.get(item.handle) else { return };
    let Some(m) = w.minimap.as_ref() else { return };
    let Some(scale) = tree.viewport_scale(w.viewport) else {
        fonts.not_ported(item.handle, "Minimap in no viewport: the exe reads the slot scale [slot+0x34] (0x00620F5F)".into());
        return;
    };
    if !(w.location[2] > w.location[0]) {
        fonts.not_ported(
            item.handle,
            format!(
                "Minimap rect {:?} has no size: the layout gives the widget a point, and its size and place come from SetRect 0x0061FA70, SetMinimapRadius (0x0061FBD0) and the recentre 0x0061FB60 that the port does not run (MinimapSetRect/radius/recentre: HUD stream); the rim 0x006201B0 and the owner sign 0x0061FC90 are not drawn",
                w.location
            ),
        );
        return;
    }
    let c = [(item.rect[0] + item.rect[2]) * 0.5, (item.rect[1] + item.rect[3]) * 0.5];
    if let Some((name, bw, bh)) = &m.border {
        let (hw, hh) = (bw * aspect * scale * 0.5, bh * scale * 0.5);
        out.push(WidgetQuad {
            widget: item.handle,
            texture: Some(TextureKey::Name(name.clone())),
            rect: [c[0] - hw, c[1] - hh, c[0] + hw, c[1] + hh],
            uv: [0.0, 0.0, 1.0, 1.0],
            color: [1.0; 4],
            rotation: m.rotation,
            aspect,
            over_flash: false,
            pie: None,
        });
    }
    let frame = crate::widgets::MinimapFrame { centre: c, radius: (w.location[2] - w.location[0]) * 0.5, scale, aspect };
    let project = |x: f32, z: f32| m.project(&frame, x, z, true);
    route_quads(item.handle, m, aspect, &project, out);
    match tree.screen_size() {
        Some([_, height]) => objective_quads(item.handle, m, &frame, height, out),
        None => fonts.not_ported(item.handle, "Minimap objectives: no screen size [[mgr+0x60]+8] for the sonar's scale (0x0061F264); the host gives none until its viewports".into()),
    }
    if m.owner == 0 {
        return;
    }
    let ([px, py], _) = project(m.owner_position[0], m.owner_position[2]);
    for (size, color) in [(MINIMAP_SIGN_SIZE + 1.0, [0.0, 0.0, 0.0, 1.0]), (MINIMAP_SIGN_SIZE, [1.0; 4])] {
        out.push(WidgetQuad {
            widget: item.handle,
            texture: None,
            rect: [px - size * aspect * scale, py - size * scale, px + size * aspect * scale, py + size * scale],
            uv: [0.0, 0.0, 1.0, 1.0],
            color,
            rotation: 0.0,
            aspect,
            over_flash: true,
            pie: None,
        });
    }
}

/// The quads of the widget pass for the viewports `0..viewports`, in draw order: every Image, Sprite and
/// `global_radar_path` (`0x51C1774D`): the route's dotted texture (`0x6213C6`).
const RADAR_PATH: u32 = 0x51C1_774D;
/// `[0xBA8990]`: a leg drawn only when longer than this on screen.
const ROUTE_MIN_LEG: f64 = 3.0;
/// `[0xBEB490]`: the dots' `u` per pixel of leg.
const ROUTE_U_PER_PIXEL: f64 = 0.03125;
/// `[0xBAAFA4]`: the leg's thickness over the pixel aspect.
const ROUTE_THICKNESS: f32 = 8.0;

/// `0x00621060`, the first part of the owner's sign draw `0x0061FC90`: the GPS route from the focus, a quad of
/// [`RADAR_PATH`] per leg, `u` running on from the scroll `1 - [+0x1004]`, turned to the leg (`atan2`), a leg shorter
/// than 3 pixels merged into the next. The draw stops after the first point outside the radius (pinned to the rim).
/// Points within 30 of the focus are passed (`+0xFF0` moves on); passing the last sets `+0xFEC` for the update. Before
/// the walk the first point is passed when the focus is nearer the second than the first is.
fn route_quads(handle: u64, m: &crate::widgets::MinimapData, aspect: f32, project: &dyn Fn(f32, f32) -> ([f32; 2], bool), out: &mut Vec<WidgetQuad>) {
    use crate::widgets::{ROUTE_NEAR_SQ, ROUTE_POINTS};
    let start = m.route_start.get();
    if start >= ROUTE_POINTS {
        return;
    }
    let (fx, fz) = (m.focus[0], m.focus[2]);
    let (mut prev, _) = project(fx, fz);
    if start + 1 < ROUTE_POINTS {
        let ([ax, az], [bx, bz]) = (m.route[start], m.route[start + 1]);
        let leg = (bx - ax) * (bx - ax) + (bz - az) * (bz - az);
        let me = (bx - fx) * (bx - fx) + (bz - fz) * (bz - fz);
        if leg > me {
            m.route_start.set(start + 1);
        }
    }
    let mut scroll = 1.0 - m.route_scroll;
    let thick = 1.0 / aspect * ROUTE_THICKNESS;
    let mut drawing = true;
    for i in m.route_start.get()..ROUTE_POINTS {
        let [x, z] = m.route[i];
        let (dx, dz) = (x - fx, z - fz);
        if dx * dx + dz * dz < ROUTE_NEAR_SQ {
            m.route_start.set(i + 1);
            if i + 1 == ROUTE_POINTS {
                m.route_arrived.set(true);
            }
        }
        if !drawing {
            continue;
        }
        let (at, outside) = project(x, z);
        let (lx, ly) = (at[0] - prev[0], at[1] - prev[1]);
        let angle = if lx == 0.0 && ly == 0.0 { 0.0 } else { f64::from(ly).atan2(f64::from(lx)) as f32 };
        let len = f64::from(ly * ly + lx * lx).sqrt();
        if len > ROUTE_MIN_LEG {
            let u = (len * ROUTE_U_PER_PIXEL + f64::from(scroll)) as f32;
            let (mx, my) = ((prev[0] + at[0]) * 0.5, (prev[1] + at[1]) * 0.5);
            let (hl, ht) = (len as f32 * 0.5, thick * 0.5);
            out.push(WidgetQuad {
                widget: handle,
                texture: Some(TextureKey::Hash(RADAR_PATH)),
                rect: [mx - hl, my - ht, mx + hl, my + ht],
                uv: [scroll, 0.0, u, 1.0],
                color: [1.0; 4],
                rotation: angle,
                aspect,
                over_flash: true,
                pie: None,
            });
            scroll = u;
            prev = at;
        }
        if outside {
            drawing = false;
        }
    }
}

/// Text [`WidgetTree::draw_items`] lists, interleaved as the pass draws them. Flash, Minimap and Movie
/// widgets are other passes' (Movie is [`crate::movie_pass`]); they are not in the list.
pub fn quads(tree: &WidgetTree, viewports: i32, fonts: &mut dyn FontSource) -> Result<Vec<WidgetQuad>, String> {
    let aspect = tree.viewports().map_or(1.0, |t| t.aspect);
    let mut out = Vec::new();
    for viewport in 0..viewports {
        for item in tree.draw_items(viewport) {
            let w = tree.get(item.handle).ok_or_else(|| format!("widget {} left the tree under the pass", item.handle))?;
            if item.kind == WidgetKind::Text {
                let t = w.text.as_ref().ok_or_else(|| format!("Text widget {} has no text data", item.handle))?;
                text_quads(&item, t, aspect, fonts, &mut out)?;
                continue;
            }
            let mut pie = None;
            let (texture, uv, rotation) = match item.kind {
                WidgetKind::Image => {
                    let i = w.image.as_ref().ok_or_else(|| format!("Image widget {} has no image data", item.handle))?;
                    if i.tiling {
                        return Err(format!("Image widget {} is tiled: the tiled draw 0x0061E6B0 is not ported", item.handle));
                    }
                    pie = i.pie;
                    ((i.texture != 0).then_some(TextureKey::Hash(i.texture)), i.tex_coords, i.rotation)
                }
                WidgetKind::Sprite => {
                    let s = w.sprite.as_ref().ok_or_else(|| format!("Sprite widget {} has no sprite data", item.handle))?;
                    ((!s.texture.is_empty()).then(|| TextureKey::Name(s.texture.clone())), sprite_uv(s.frame, s.frame_size, s.texture_size), s.rotation)
                }
                WidgetKind::Minimap => {
                    minimap_quads(tree, &item, aspect, fonts, &mut out);
                    continue;
                }
                _ => continue,
            };
            out.push(WidgetQuad {
                widget: item.handle,
                texture,
                rect: item.rect,
                uv,
                color: item.color,
                rotation,
                aspect,
                over_flash: false,
                pie,
            });
        }
    }
    Ok(out)
}

/// The textures a widget names, found by `pandemic_hash_m2` of the name among the mounted WADs'
/// textures (type `0xF011157A`, `0x00872F40`'s request for the GUI texture table), the streamed
/// hi-res assembly when the stack holds one.
pub struct AssetImages<'a>(pub &'a mut crate::asset::AssetSource);

impl WidgetImages for AssetImages<'_> {
    fn image(&mut self, key: &TextureKey) -> Result<mercs2_formats::texture::TextureData, String> {
        let (hash, what) = match key {
            TextureKey::Name(n) => (mercs2_formats::hash::pandemic_hash_m2(n), n.clone()),
            TextureKey::Hash(h) => (*h, format!("0x{h:08X}")),
        };
        self.0.extract_texture_hires(hash).map_err(|e| format!("widget texture {what}: {e}"))
    }
}

/// The fonts the mounted WADs hold, parsed once each.
#[derive(Default)]
pub struct FontCache {
    fonts: HashMap<u32, Font>,
    /// The English language table, by key hash, read once.
    strings: Option<HashMap<u32, String>>,
    reported: HashSet<(u64, String)>,
}

/// [`FontSource`] over the mounted WADs; what it cannot draw it reports once on stderr.
pub struct AssetFonts<'a>(pub &'a mut crate::asset::AssetSource, pub &'a mut FontCache);

impl FontSource for AssetFonts<'_> {
    fn font(&mut self, hash: u32) -> Result<&Font, String> {
        if !self.1.fonts.contains_key(&hash) {
            let container = self.0.extract_container_typed(hash, mercs2_formats::types::TYPE_HASH_FONT).map_err(|e| format!("font 0x{hash:08X}: {e}"))?;
            let font = mercs2_formats::font::parse_font(&container).map_err(|e| format!("font 0x{hash:08X}: {e}"))?;
            self.1.fonts.insert(hash, font);
        }
        Ok(&self.1.fonts[&hash])
    }

    fn string(&mut self, key: &str) -> Result<Option<String>, String> {
        self.string_by_hash(mercs2_formats::hash::pandemic_hash_m2(key))
    }

    fn string_by_hash(&mut self, hash: u32) -> Result<Option<String>, String> {
        if self.1.strings.is_none() {
            let english = mercs2_formats::hash::pandemic_hash_m2("english");
            let container = self.0.extract_container_typed(english, mercs2_formats::types::TYPE_HASH_STRINGDB).map_err(|e| format!("language table english: {e}"))?;
            let keys = mercs2_formats::ucfx::extract_chunk_body(&container, b"KEYS").ok_or("the english language table has no KEYS")?;
            let text = mercs2_formats::ucfx::extract_chunk_body(&container, b"STRS").ok_or("the english language table has no STRS")?;
            let table = mercs2_formats::stringdb::parse(&keys, &text)?;
            self.1.strings = Some(table.entries.into_iter().map(|e| (e.key_hash, e.text)).collect());
        }
        let table = self.1.strings.as_ref().ok_or("the english language table was not read")?;
        Ok(table.get(&hash).cloned())
    }

    fn not_ported(&mut self, widget: u64, what: String) {
        if self.1.reported.insert((widget, what.clone())) {
            eprintln!("[widgets] text widget {widget} not drawn, {what}");
        }
    }
}

pub struct WidgetPass {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    /// For a quad whose texture coordinates leave 0..1 (the Minimap route's dots, `0x621342`): D3D9's default
    /// address mode, wrap.
    wrap_sampler: wgpu::Sampler,
    white: wgpu::TextureView,
    views: HashMap<TextureKey, wgpu::TextureView>,
    groups: HashMap<(Option<TextureKey>, bool), wgpu::BindGroup>,
    /// This frame's quads' textures and whether they wrap, in draw order.
    textures: Vec<(Option<TextureKey>, bool)>,
    /// Each prepared quad's vertex range (a pie slice has more than four).
    ranges: Vec<std::ops::Range<u32>>,
    vertices: Option<wgpu::Buffer>,
}

impl WidgetPass {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, stencil: wgpu::TextureFormat) -> WidgetPass {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("widget bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("widget pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some("widget"), source: wgpu::ShaderSource::Wgsl(SHADER.into()) });
        let over = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("widget pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 32,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4],
                })],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::SrcAlpha,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: over,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, cull_mode: None, ..Default::default() },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: stencil,
                depth_write_enabled: Some(false),
                depth_compare: Some(wgpu::CompareFunction::Always),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("widget sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let wrap_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("widget wrap sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let white = device
            .create_texture_with_data(
                queue,
                &wgpu::TextureDescriptor {
                    label: Some("widget white"),
                    size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                },
                wgpu::util::TextureDataOrder::LayerMajor,
                &[255; 4],
            )
            .create_view(&wgpu::TextureViewDescriptor::default());
        WidgetPass { pipeline, layout, sampler, wrap_sampler, white, views: HashMap::new(), groups: HashMap::new(), textures: Vec::new(), ranges: Vec::new(), vertices: None }
    }

    /// Lay out this frame's quads on a target of `target` pixels, loading each texture the first time a
    /// quad names it. A texture the images cannot give is an error naming it.
    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        quads: &[WidgetQuad],
        images: &mut dyn WidgetImages,
        target: [u32; 2],
    ) -> Result<(), String> {
        self.textures.clear();
        self.ranges.clear();
        let mut vertices: Vec<f32> = Vec::with_capacity(quads.len() * 32);
        let ndc = |p: [f32; 2]| [p[0] / target[0] as f32 * 2.0 - 1.0, 1.0 - p[1] / target[1] as f32 * 2.0];
        for q in quads {
            if let Some(name) = &q.texture {
                if !self.views.contains_key(name) {
                    let td = images.image(name)?;
                    let view = crate::render::make_bc_view(device, queue, &td, false).ok_or_else(|| format!("widget texture {name:?} did not upload"))?;
                    self.views.insert(name.clone(), view);
                }
            }
            let key = (q.texture.clone(), q.uv.iter().any(|c| !(0.0..=1.0).contains(c)));
            if !self.groups.contains_key(&key) {
                let view = q.texture.as_ref().map_or(&self.white, |n| &self.views[n]);
                let sampler = if key.1 { &self.wrap_sampler } else { &self.sampler };
                let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("widget bind"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(view) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(sampler) },
                    ],
                });
                self.groups.insert(key.clone(), group);
            }
            let first = (vertices.len() / 8) as u32;
            for (p, uv) in q.vertices() {
                let n = ndc(p);
                vertices.extend([n[0], n[1], uv[0], uv[1], q.color[0], q.color[1], q.color[2], q.color[3]]);
            }
            self.ranges.push(first..(vertices.len() / 8) as u32);
            self.textures.push(key);
        }
        self.vertices = (!vertices.is_empty()).then(|| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("widget quads"),
                contents: bytemuck::cast_slice(&vertices),
                usage: wgpu::BufferUsages::VERTEX,
            })
        });
        Ok(())
    }

    /// Record quad `index` of [`Self::prepare`]'s list.
    pub fn record<'p>(&'p self, pass: &mut wgpu::RenderPass<'p>, index: usize) {
        let vertices = self.vertices.as_ref().expect("a quad index names a prepared quad");
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.groups[&self.textures[index]], &[]);
        pass.set_vertex_buffer(0, vertices.slice(..));
        pass.draw(self.ranges[index].clone(), 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree on the display `set_display` gives a 1600x900 window: two full-screen slots.
    fn tree() -> WidgetTree {
        let mut t = WidgetTree::new();
        let slot = crate::widgets::ViewportSlot { left: 0, top: 0, right: 1600, bottom: 900 };
        t.set_viewports(crate::widgets::ViewportTable { slots: vec![slot, slot], primary: 0, aspect: 1.0, layout: 1 }).unwrap();
        t
    }

    fn quad(rect: [f32; 4], rotation: f32, aspect: f32) -> WidgetQuad {
        WidgetQuad { widget: 0, texture: None, rect, uv: [0.0, 0.0, 1.0, 1.0], color: [1.0; 4], rotation, aspect, over_flash: false, pie: None }
    }

    /// The reticle's health ring `SetPieSliceRender(128, 232)`: zero at the top, clockwise, so the slice is the
    /// lower arc; the rays end on the rect's edge and both bottom corners are in the fan.
    #[test]
    fn pie_slice_is_the_lower_arc() {
        let mut q = quad([0.0, 0.0, 100.0, 100.0], 0.0, 1.0);
        q.pie = Some([128.0f32.to_radians(), 232.0f32.to_radians()]);
        let pos: Vec<[f32; 2]> = q.vertices().iter().map(|p| p.0).collect();
        assert_eq!(pos.len(), 7);
        assert!((pos[0][0] - 100.0).abs() < 1e-3 && (pos[0][1] - 89.0).abs() < 1.0, "{:?}", pos[0]);
        assert!((pos[2][0] - 100.0).abs() < 1e-3 && (pos[2][1] - 100.0).abs() < 1e-3, "{:?}", pos[2]);
        assert!((pos[4][0]).abs() < 1e-3 && (pos[4][1] - 100.0).abs() < 1e-3, "{:?}", pos[4]);
        assert!(pos.iter().all(|p| p[1] >= 49.0));
    }

    #[test]
    fn an_unrotated_quad_is_the_rect_in_vertex_order() {
        let q = quad([10.0, 20.0, 50.0, 80.0], 0.0, 1.0);
        assert_eq!(q.corners(), [[10.0, 20.0], [10.0, 80.0], [50.0, 20.0], [50.0, 80.0]]);
        assert_eq!(q.uvs(), [[0.0, 0.0], [0.0, 1.0], [1.0, 0.0], [1.0, 1.0]]);
    }

    #[test]
    fn a_quarter_turn_pivots_on_the_rect_centre() {
        let q = quad([0.0, 0.0, 40.0, 20.0], std::f32::consts::FRAC_PI_2, 1.0);
        // The centre is (20, 10); (x1,y1) is (-20,-10) from it, which a quarter turn takes to (10,-20).
        let c = q.corners();
        let want = [[30.0, -10.0], [10.0, -10.0], [30.0, 30.0], [10.0, 30.0]];
        for (g, w) in c.iter().zip(want) {
            assert!((g[0] - w[0]).abs() < 1e-4 && (g[1] - w[1]).abs() < 1e-4, "{c:?}");
        }
    }

    #[test]
    fn the_aspect_scales_the_offset_x_around_the_turn() {
        // With aspect 2 a quarter turn takes the x offset (halved first) to y at its halved size, and the
        // y offset to x at twice its size.
        let q = quad([0.0, 0.0, 40.0, 20.0], std::f32::consts::FRAC_PI_2, 2.0);
        let c = q.corners();
        // (x1,y1): offset (-20,-10) -> (-10,-10) -> turn (10,-10) -> x*2 -> (20,-10) -> + (20,10) = (40, 0).
        assert!((c[0][0] - 40.0).abs() < 1e-4 && c[0][1].abs() < 1e-4, "{c:?}");
    }

    /// The layout's laser sprite: sheet 512x256, frame 58x58, frame 0, uv `(0, 0, 0.113281, 0.226563)`
    /// in `mrxguihudlayout2.lua`.
    #[test]
    fn a_sprite_frame_zero_is_the_layouts_uv() {
        let uv = sprite_uv(0, [58.0, 58.0], [512.0, 256.0]);
        let layout = [0.0, 0.0, 0.113281, 0.226563];
        for (g, w) in uv.iter().zip(layout) {
            assert!((g - w).abs() < 1e-6, "{uv:?}");
        }
    }

    #[test]
    fn a_sprite_frame_walks_the_sheet_row_by_row() {
        // 4 columns of 16 on a 64x32 sheet: frame 5 is column 1 of row 1.
        let uv = sprite_uv(5, [16.0, 16.0], [64.0, 32.0]);
        assert_eq!(uv, [0.25, 0.5, 0.5, 1.0]);
    }

    #[test]
    fn a_sprite_with_no_sizes_keeps_the_image_constructors_uv() {
        assert_eq!(sprite_uv(3, [0.0, 0.0], [0.0, 0.0]), [0.0, 0.0, 1.0, 1.0]);
    }

    #[test]
    fn quads_take_the_pass_list_and_each_widgets_own_texture_uv_and_colour() {
        let mut t = tree();
        let a = t.create(WidgetKind::Image);
        let b = t.create(WidgetKind::Sprite);
        let text = t.create(WidgetKind::Text);
        let none = t.create(WidgetKind::Image);
        for h in [a, b, text, none] {
            t.activate(h, true).unwrap();
        }
        t.update_pass_begin(crate::widgets::Clock { frame_dt: 0.1, sim_dt: 0.1, paused: false });
        t.update_pass_end();
        for (h, rect) in [(a, [0.0, 0.0, 10.0, 10.0]), (b, [20.0, 0.0, 30.0, 10.0]), (text, [0.0, 20.0, 10.0, 30.0]), (none, [40.0, 0.0, 50.0, 10.0])] {
            let w = t.get_mut(h).unwrap();
            w.corrected_location = rect;
            w.color = [0.5, 0.25, 1.0, 0.75];
            w.visible = true;
        }
        t.get_mut(a).unwrap().image.as_mut().unwrap().texture = 0x0E54_22C8;
        t.get_mut(a).unwrap().image.as_mut().unwrap().tex_coords = [0.1, 0.2, 0.3, 0.4];
        let s = t.get_mut(b).unwrap().sprite.as_mut().unwrap();
        s.texture = "global_gui_reticle_laser".into();
        s.frame_size = [58.0, 58.0];
        s.texture_size = [512.0, 256.0];
        let got = quads(&t, 2, &mut NoFonts).unwrap();
        assert_eq!(got.len(), 3, "an empty Text draws nothing: {got:?}");
        assert_eq!(got.iter().map(|q| q.widget).collect::<Vec<_>>(), [a, b, none], "each quad names its widget");
        assert_eq!(got[0].texture, Some(TextureKey::Hash(0x0E54_22C8)), "an Image's texture is the hash it holds");
        assert_eq!((got[0].rect, got[0].uv, got[0].color), ([0.0, 0.0, 10.0, 10.0], [0.1, 0.2, 0.3, 0.4], [0.5, 0.25, 1.0, 0.75]));
        assert_eq!(got[1].texture, Some(TextureKey::Name("global_gui_reticle_laser".into())));
        assert_eq!(got[2].texture, None, "an Image with no texture is the nil texture");
    }

    /// A font that is never asked for.
    struct NoFonts;
    impl FontSource for NoFonts {
        fn font(&mut self, hash: u32) -> Result<&Font, String> {
            Err(format!("no font 0x{hash:08X} in this test"))
        }
        fn string(&mut self, key: &str) -> Result<Option<String>, String> {
            Err(format!("no string table in this test (key {key})"))
        }
        fn string_by_hash(&mut self, hash: u32) -> Result<Option<String>, String> {
            Err(format!("no string table in this test (hash 0x{hash:08X})"))
        }
        fn not_ported(&mut self, widget: u64, what: String) {
            panic!("widget {widget} not ported: {what}");
        }
    }

    /// One font whose glyphs are `0`, `2` and `9` (advances 13, 12 and 14), and what it was told was not ported.
    struct OneFont(Font, Vec<(u64, String)>);
    impl FontSource for OneFont {
        fn font(&mut self, _: u32) -> Result<&Font, String> {
            Ok(&self.0)
        }
        /// One key, `Tutorial.Digits`, reads `029`; every other key is in no table.
        fn string(&mut self, key: &str) -> Result<Option<String>, String> {
            Ok((key == "Tutorial.Digits").then(|| "029".to_string()))
        }
        /// The one hash this test table holds, `0x1234`, reads `Raven`.
        fn string_by_hash(&mut self, hash: u32) -> Result<Option<String>, String> {
            Ok((hash == 0x1234).then(|| "Raven".to_string()))
        }
        fn not_ported(&mut self, widget: u64, what: String) {
            self.1.push((widget, what));
        }
    }
    fn one_font() -> OneFont {
        let g = |code: u16, advance: i8, byte10: u8| mercs2_formats::font::Glyph { code, u0: 0, u1: 32768, v0: 0, v1: 65535, advance, height: 20, byte10, page: 0 };
        OneFont(Font { info_u32_4: 0, line_height: 20, max_height: 20, glyphs: vec![g(b'0' as u16, 13, 4), g(b'2' as u16, 12, 4), g(b'9' as u16, 14, 5)], pages: vec![0xAABB_CCDD] }, Vec::new())
    }

    fn text_item(rect: [f32; 4], justification: u8, text: &str) -> (DrawItem, TextData) {
        let item = DrawItem { handle: 7, kind: WidgetKind::Text, rect, color: [0.5, 0.5, 0.5, 1.0] };
        (item, TextData { text: text.into(), font: "english_20".into(), wrapping: false, justification, scale: 1.0, screen_scale: 1.0 })
    }

    /// `0x00625882`: the run is `sum(advance) * x scale` wide, x scale = aspect * scale * 2/3; right
    /// justification starts it at `x1 + (width - run)`, centre at `x1 + (width - run) * 0.5`.
    #[test]
    fn a_text_run_is_justified_by_its_advances_times_the_x_scale() {
        let mut fonts = one_font();
        let xs = 1.5f32 * 1.0 * TEXT_SIZE_FACTOR;
        let run = (13.0 + 12.0 + 14.0) * xs;
        for (just, first) in [(0u8, 100.0f32), (1, (200.0 - 100.0 - run) + 100.0), (2, (200.0 - 100.0 - run) * 0.5 + 100.0)] {
            let (item, t) = text_item([100.0, 50.0, 200.0, 80.0], just, "029");
            let mut out = Vec::new();
            text_quads(&item, &t, 1.5, &mut fonts, &mut out).unwrap();
            assert_eq!(out.len(), 3);
            assert_eq!(out[0].rect[0], first, "justification {just}");
            assert_eq!(out[1].rect[0], out[0].rect[2], "the pen steps by the advance times the x scale");
            assert_eq!(out[0].rect[2] - out[0].rect[0], 13.0 * xs);
            assert_eq!(out[0].texture, Some(TextureKey::Hash(0xAABB_CCDD)));
            assert_eq!(out[0].color, [0.5, 0.5, 0.5, 1.0]);
        }
        assert!(fonts.1.is_empty());
    }

    /// A whole-string `[0x…]` is a hash literal for the table (`0x00626890`), the form `GuiVehicleNameUpdate` sends
    /// (`"[0x%08x]"`, `0x5F0E30`): it is looked up by that hash, not as the name "0x1234".
    #[test]
    fn a_whole_string_hash_literal_is_looked_up_by_its_hash() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "[0x1234]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert!(fonts.1.is_empty(), "the hash 0x1234 is in the table: {:?}", fonts.1);
    }

    #[test]
    fn a_glyph_the_font_lacks_advances_nothing() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "0?2");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].rect[0], out[0].rect[2], "the missing glyph takes no pen step (0x004ACE60 returns 0)");
    }

    /// A whole-string key lays out the text its language-table entry holds, as the same run.
    #[test]
    fn a_bracket_key_lays_out_the_text_of_its_string() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "[Tutorial.Digits]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 3, "the key reads `029`");
        assert!(fonts.1.is_empty());
    }

    #[test]
    fn what_the_port_cannot_lay_out_is_reported_not_drawn() {
        let mut fonts = one_font();
        // A key no table holds is not drawn and says why; so does a name token that is not an icon.
        for text in ["[Tutorial.Helicopter]", "[foo] Steer"] {
            let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, text);
            let mut out = Vec::new();
            text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
            assert!(out.is_empty());
        }
        assert_eq!(fonts.1.len(), 2);
        assert!(fonts.1[0].1.contains("language table"), "{:?}", fonts.1);
        assert!(fonts.1[1].1.contains("0x00626890") && fonts.1[1].1.contains("0x0046423E"), "{:?}", fonts.1);
        // The wrapper (0x00623500) is ported, so a wrapped string is no longer refused: "029" fits its rect whole.
        let (item, mut t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "029");
        t.wrapping = true;
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(fonts.1.len(), 2, "a wrapped string is drawn, not refused");
    }

    /// The tokens of the boat hint, split as the classifier does: `[move]` and the two stick icons, and the
    /// `[n]` break. The names' hashes are the table's rows.
    #[test]
    fn the_classifier_splits_the_boat_hint_into_icons_and_a_break() {
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("left stick up")), Some(0x44));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("left stick down")), Some(0x45));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("left stick left")), Some(0x42));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("left stick right")), Some(0x43));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("move")), Some(0x2D), "`move` is the stick icon");
        let pieces = split_text("[left stick up] Up[n][left stick down]");
        let ch = |c: char| TextPiece::Char(c as u16);
        assert_eq!(
            pieces,
            vec![
                TextPiece::Icon { code: 0x44, glyph: 0xE012 },
                ch(' '),
                ch('U'),
                ch('p'),
                TextPiece::Break,
                TextPiece::Icon { code: 0x45, glyph: 0xE013 },
            ]
        );
        let hint = split_text("[move] Steer [left stick up] Accelerate[n][left stick down] Brake/Reverse");
        assert_eq!(hint[0], TextPiece::Icon { code: 0x2D, glyph: 0xE008 });
        assert!(hint.iter().all(|p| !matches!(p, TextPiece::Unported(_))), "{hint:?}");
    }

    /// The rows the first extraction missed: their leaves are `jne` fall-throughs to `mov eax,C` (`[jump]` at
    /// `0x02F50AC0`, `[move]` at `0x02F50AFB`, `[aim]` at `0x02F509BB`, `[PDA]` at `0x02F506C4`, `[action]` at
    /// `0x02F50736`). The codes are read from the exe bytes.
    #[test]
    fn the_leaves_the_first_extraction_missed_are_rows() {
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("jump")), Some(0x35));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("aim")), Some(0x2F));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("PDA")), Some(0x3C));
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("action")), Some(0x3F));
        assert_eq!(control_glyph(0x2D), Ok(0xE008));
        assert_eq!(control_glyph(0x35), Ok(0xE000));
    }

    /// An unknown token is the classifier's name path, not an icon: reported with that path, never guessed.
    /// A `[` with no `]` is a plain character (the classifier returns 0); the empty `[]` is plain too.
    #[test]
    fn an_unknown_token_is_reported_and_an_unclosed_bracket_is_text() {
        assert!(matches!(&split_text("[foo]")[0], TextPiece::Unported(w) if w.contains("[foo]") && w.contains("0x50")));
        assert_eq!(split_text("a[b"), vec![TextPiece::Char(97), TextPiece::Char(91), TextPiece::Char(98)]);
        assert_eq!(split_text("[]"), vec![TextPiece::Char(91), TextPiece::Char(93)]);
        assert!(matches!(&split_text("[bar 50]")[0], TextPiece::Unported(w) if w.contains("0x4E")));
    }

    /// Two lines: the break starts the second line one font line height lower, each justified on its own.
    #[test]
    fn a_break_lays_the_next_line_one_line_height_down() {
        let mut fonts = icon_font();
        let (item, t) = text_item([100.0, 50.0, 300.0, 120.0], 1, "29\n0");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 3);
        let xs = 1.0 * TEXT_SIZE_FACTOR;
        // Line 1 "29" is right-justified: its run is (12 + 14) * xs wide; line 2 "0" is 13 * xs wide.
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(out[0].rect[0], 300.0 - (12.0 + 14.0) * xs), "{:?}", out[0].rect);
        assert!(near(out[2].rect[0], 300.0 - 13.0 * xs), "{:?}", out[2].rect);
        assert!(near(out[2].rect[1] - out[0].rect[1], 20.0 * TEXT_SIZE_FACTOR), "one font line height (20) lower: {:?} {:?}", out[0].rect, out[2].rect);
        assert!(fonts.1.is_empty());
    }

    /// A control icon is the font glyph of its code, measured and placed like a character.
    #[test]
    fn a_stick_icon_is_its_font_glyph_in_the_run() {
        let mut fonts = icon_font();
        let (item, t) = text_item([0.0, 0.0, 200.0, 30.0], 0, "[left stick up]0");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].rect[2] - out[0].rect[0], 15.0 * TEXT_SIZE_FACTOR, "the icon's advance");
        assert_eq!(out[1].rect[0], out[0].rect[2], "the next character follows it");
        assert!(fonts.1.is_empty());
    }

    /// A control icon whose glyph the font lacks is reported, and nothing of that widget is drawn.
    #[test]
    fn a_control_icon_missing_from_the_font_is_reported() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 200.0, 30.0], 0, "0[left stick up]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert!(out.is_empty());
        assert!(fonts.1.len() == 1 && fonts.1[0].1.contains("U+E012"), "{:?}", fonts.1);
    }

    /// A font with the digits and the two stick glyphs the boat hint's icons use.
    fn icon_font() -> OneFont {
        let g = |code: u16, advance: i8| mercs2_formats::font::Glyph { code, u0: 0, u1: 32768, v0: 0, v1: 65535, advance, height: 20, byte10: 4, page: 0 };
        OneFont(
            Font { info_u32_4: 0, line_height: 20, max_height: 20, glyphs: vec![g(b'0' as u16, 13), g(b'2' as u16, 12), g(b'9' as u16, 14), g(0xE012, 15), g(0xE013, 15)], pages: vec![0xAABB_CCDD] },
            Vec::new(),
        )
    }

    #[test]
    fn bracket_key_takes_one_whole_token_only() {
        assert_eq!(bracket_key("[Tutorial.Helicopter]"), Some("Tutorial.Helicopter"));
        assert_eq!(bracket_key("Steer [Tutorial.Boat]"), None);
        assert_eq!(bracket_key("[a][b]"), None);
        assert_eq!(bracket_key("[]"), None);
        assert_eq!(bracket_key("plain"), None);
    }

    #[test]
    fn a_tiled_image_is_a_hard_error() {
        let mut t = tree();
        let a = t.create(WidgetKind::Image);
        t.activate(a, true).unwrap();
        t.update_pass_begin(crate::widgets::Clock { frame_dt: 0.1, sim_dt: 0.1, paused: false });
        t.update_pass_end();
        let w = t.get_mut(a).unwrap();
        w.corrected_location = [0.0, 0.0, 10.0, 10.0];
        w.color = [1.0; 4];
        w.visible = true;
        w.image.as_mut().unwrap().tiling = true;
        assert!(quads(&t, 2, &mut NoFonts).unwrap_err().contains("0x0061E6B0"));
    }

    /// Exe-measured fixtures (`handoff/parity/ws-toast1/gen_fixtures.py`): the glyph advances `0x004ACE60` returns on
    /// the captured font `093F42E5`, the rect width and scale, and the string the exe's `0x00623500` wrapped in the emulator.
    struct WrapFixture { name: &'static str, width: f32, scale: f32, advances: &'static [(u16, i8)], text: &'static str, expect: &'static str }
    const WRAP_FIXTURES: &[WrapFixture] = &[
        WrapFixture { name: "truck_w300", width: 300.0, scale: 1.0, advances: &[(32, 8), (33, 7), (73, 7), (84, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (102, 11), (104, 14), (105, 7), (106, 9), (107, 14), (108, 7), (109, 21), (110, 14), (111, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13), (121, 14)], text: "The truck is heavily armored on all sides! It can only be hijacked from the rear!", expect: "The truck is heavily armored on all\nsides! It can only be hijacked from\nthe rear!" },
        WrapFixture { name: "truck_w299", width: 299.0, scale: 1.0, advances: &[(32, 8), (33, 7), (73, 7), (84, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (102, 11), (104, 14), (105, 7), (106, 9), (107, 14), (108, 7), (109, 21), (110, 14), (111, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13), (121, 14)], text: "The truck is heavily armored on all sides! It can only be hijacked from the rear!", expect: "The truck is heavily armored on all\nsides! It can only be hijacked from\nthe rear!" },
        WrapFixture { name: "truck_w250", width: 250.0, scale: 1.0, advances: &[(32, 8), (33, 7), (73, 7), (84, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (102, 11), (104, 14), (105, 7), (106, 9), (107, 14), (108, 7), (109, 21), (110, 14), (111, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13), (121, 14)], text: "The truck is heavily armored on all sides! It can only be hijacked from the rear!", expect: "The truck is heavily armored\non all sides! It can only be\nhijacked from the rear!" },
        WrapFixture { name: "truck_w200", width: 200.0, scale: 1.0, advances: &[(32, 8), (33, 7), (73, 7), (84, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (102, 11), (104, 14), (105, 7), (106, 9), (107, 14), (108, 7), (109, 21), (110, 14), (111, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13), (121, 14)], text: "The truck is heavily armored on all sides! It can only be hijacked from the rear!", expect: "The truck is heavily\narmored on all sides! It\ncan only be hijacked\nfrom the rear!" },
        WrapFixture { name: "truck_w150", width: 150.0, scale: 1.0, advances: &[(32, 8), (33, 7), (73, 7), (84, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (102, 11), (104, 14), (105, 7), (106, 9), (107, 14), (108, 7), (109, 21), (110, 14), (111, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13), (121, 14)], text: "The truck is heavily armored on all sides! It can only be hijacked from the rear!", expect: "The truck is\nheavily armored\non all sides! It\ncan only be\nhijacked from the\nrear!" },
        WrapFixture { name: "boat_w300", width: 300.0, scale: 1.0, advances: &[(10, 0), (32, 8), (47, 17), (65, 17), (66, 15), (82, 15), (83, 15), (97, 14), (99, 14), (101, 14), (107, 14), (108, 7), (114, 11), (115, 13), (116, 12), (118, 13), (57352, 30), (57362, 30), (57363, 30)], text: "\u{e008} Steer \u{e012} Accelerate\n\u{e013} Brake/Reverse", expect: "\u{e008} Steer \u{e012} Accelerate\n\u{e013} Brake/Reverse" },
        WrapFixture { name: "carmona_w150", width: 150.0, scale: 1.0, advances: &[(32, 8), (39, 7), (46, 7), (67, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (103, 13), (104, 14), (105, 7), (108, 7), (109, 21), (110, 14), (111, 14), (112, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13)], text: "Carmona's being held captive on that island up ahead.", expect: "Carmona's being\nheld captive on\nthat island up\nahead." },
        WrapFixture { name: "long_word_w120", width: 120.0, scale: 1.0, advances: &[(32, 8), (83, 15), (97, 14), (99, 14), (100, 14), (101, 14), (102, 11), (103, 13), (105, 7), (108, 7), (109, 21), (110, 14), (111, 14), (112, 14), (114, 11), (115, 13), (116, 12), (117, 14), (119, 19), (120, 14)], text: "Supercalifragilisticexpialidocious and a few more words", expect: "Supercalifragili\nsticexpialidoci\nous and a few\nmore words" },
        WrapFixture { name: "long_word_w119", width: 119.0, scale: 1.0, advances: &[(32, 8), (83, 15), (97, 14), (99, 14), (100, 14), (101, 14), (102, 11), (103, 13), (105, 7), (108, 7), (109, 21), (110, 14), (111, 14), (112, 14), (114, 11), (115, 13), (116, 12), (117, 14), (119, 19), (120, 14)], text: "Supercalifragilisticexpialidocious and a few more words", expect: "Supercalifragil\nisticexpialidoc\nious and a\nfew more\nwords" },
        WrapFixture { name: "carmona_w149", width: 149.0, scale: 1.0, advances: &[(32, 8), (39, 7), (46, 7), (67, 15), (97, 14), (98, 14), (99, 14), (100, 14), (101, 14), (103, 13), (104, 14), (105, 7), (108, 7), (109, 21), (110, 14), (111, 14), (112, 14), (114, 11), (115, 13), (116, 12), (117, 14), (118, 13)], text: "Carmona's being held captive on that island up ahead.", expect: "Carmona's being\nheld captive on\nthat island up\nahead." },
    ];

    fn fixture_font(f: &WrapFixture) -> Font {
        let glyphs = f
            .advances
            .iter()
            .map(|&(code, advance)| mercs2_formats::font::Glyph { code, u0: 0, u1: 0, v0: 0, v1: 0, advance, height: 20, byte10: 0, page: 0 })
            .collect();
        Font { info_u32_4: 0, line_height: 20, max_height: 20, glyphs, pages: vec![0] }
    }

    /// The port's wrap reproduces every exe-measured row: the same breaks, at the same rect width.
    #[test]
    fn the_wrapper_breaks_each_string_where_the_exe_does() {
        for f in WRAP_FIXTURES {
            let chars: Vec<char> = f.text.chars().collect();
            let got: String = wrap_text(&chars, f.width, f.scale, &fixture_font(f)).unwrap().into_iter().collect();
            assert_eq!(got, f.expect, "fixture {}", f.name);
        }
    }

    /// Negative control: the exe's width-120 row, one unit narrower, breaks as the exe's width-119 row does, and not
    /// as the width-120 row does.
    #[test]
    fn one_unit_narrower_changes_the_breaks_the_exe_changes() {
        let row = |n: &str| WRAP_FIXTURES.iter().find(|f| f.name == n).unwrap();
        let wide = row("long_word_w120");
        let narrow = row("long_word_w119");
        let chars: Vec<char> = wide.text.chars().collect();
        let got: String = wrap_text(&chars, 119.0, wide.scale, &fixture_font(wide)).unwrap().into_iter().collect();
        assert_eq!(got, narrow.expect);
        assert_ne!(got, wide.expect, "one unit narrower must change the breaks");
    }

    /// A mid-string name resolves through the table as the expander does; a key the table lacks stays as written,
    /// and the classifier's name path then reports it.
    #[test]
    fn a_mid_string_name_resolves_through_the_table() {
        let mut fonts = one_font();
        assert_eq!(expand_names("x[Tutorial.Digits]y", &mut fonts).unwrap(), "x029y");
        assert_eq!(expand_names("[move] x[foo]", &mut fonts).unwrap(), "[move] x[foo]");
        assert_eq!(expand_names("[Tutorial.Digits:3]", &mut fonts).unwrap(), "029", "an argument the text has no % for is dropped");
        assert_eq!(fill_template("Drive %s", &["[0x1234]".to_string()]), "Drive [0x1234]");
        assert_eq!(fill_template("Drive %s", &[]), "Drive %s");
        assert_eq!(split_name_args("Key:[0x1234]:7"), ("Key".to_string(), vec!["[0x1234]".to_string(), "7".to_string()]));
        assert_eq!(expand_names("[0x1234]", &mut fonts).unwrap(), "Raven");
        let (item, t) = text_item([0.0, 0.0, 100.0, 30.0], 0, "x[Tutorial.Digits]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert_eq!(out.len(), 3, "the font has no `x`, so only 0, 2, 9 draw");
        assert!(fonts.1.is_empty());
    }

    /// A font with a glyph for each character of `text` (advance 10), for the strings of the tests below.
    fn font_of(text: &str) -> Font {
        let mut seen: Vec<char> = Vec::new();
        for c in text.chars() {
            if !seen.contains(&c) {
                seen.push(c);
            }
        }
        let glyphs = seen.into_iter().map(|c| mercs2_formats::font::Glyph { code: c as u16, u0: 0, u1: 32768, v0: 0, v1: 65535, advance: 10, height: 20, byte10: 4, page: 0 }).collect();
        Font { info_u32_4: 0, line_height: 20, max_height: 20, glyphs, pages: vec![0xAABB_CCDD] }
    }

    /// A language table holding the two keys of the objective box. The strings are test fixtures, not game text.
    struct LangFont(Font, Vec<(u64, String)>);
    impl FontSource for LangFont {
        fn font(&mut self, _: u32) -> Result<&Font, String> {
            Ok(&self.0)
        }
        fn string_by_hash(&mut self, _: u32) -> Result<Option<String>, String> {
            Ok(None)
        }
        fn string(&mut self, key: &str) -> Result<Option<String>, String> {
            Ok(match key {
                "objective.Objectiveadded" => Some("Objective added".to_string()),
                "VzaCon001.Objectives.001" => Some("Find the crate".to_string()),
                _ => None,
            })
        }
        fn not_ported(&mut self, widget: u64, what: String) {
            self.1.push((widget, what));
        }
    }

    /// The objective box of the opening mission, `[objt][objdeliver] [objective.Objectiveadded] [VzaCon001.Objectives.001]`:
    /// `[objt]` (code 7, colour value 6) makes the run gold; `[objdeliver]` (code 0x14) draws nothing and there is no
    /// pending run before it, so the box is the space after it and the two keys' text, every glyph gold, nothing refused.
    #[test]
    fn the_objective_box_string_is_drawn_in_gold() {
        let text = "Objective added Find the crate";
        let mut fonts = LangFont(font_of(text), Vec::new());
        let (item, t) = text_item([0.0, 0.0, 400.0, 30.0], 0, "[objt][objdeliver] [objective.Objectiveadded] [VzaCon001.Objectives.001]");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert!(fonts.1.is_empty(), "{:?}", fonts.1);
        assert_eq!(out.len(), format!(" {text}").chars().count());
        let gold = [1.0, f32::from_bits(0x3F48_C8C9), 0.0, 1.0];
        assert!(out.iter().all(|q| q.color == gold), "{:?}", out.iter().map(|q| q.color).collect::<Vec<_>>());
    }

    /// `[green]+9999[n][white]` (the money text): the run after `[green]` is green (value 2), the run after the `[n]`
    /// break is white (value 4, code 3), and the break keeps the colour of its line.
    #[test]
    fn the_money_text_is_green_then_white_across_a_break() {
        let mut fonts = one_font();
        let (item, t) = text_item([0.0, 0.0, 400.0, 60.0], 0, "[green]99[n][white]0");
        let mut out = Vec::new();
        text_quads(&item, &t, 1.0, &mut fonts, &mut out).unwrap();
        assert!(fonts.1.is_empty(), "{:?}", fonts.1);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].color, [0.5, 1.0, 0.5, 1.0]);
        assert_eq!(out[1].color, [0.5, 1.0, 0.5, 1.0]);
        assert_eq!(out[2].color, [1.0, 1.0, 1.0, 1.0]);
        assert!(out[2].rect[1] > out[0].rect[1], "the `[n]` break starts the next line lower");
    }

    /// `0x00623F00`'s default branch drops the characters before a dropped token; a colour token ends a run, so
    /// only the characters after it are dropped with a later token.
    #[test]
    fn a_dropped_token_drops_the_pending_run_before_it() {
        let ch = |c: char| TextPiece::Char(c as u16);
        assert_eq!(split_text("ab[objdeliver] cd"), vec![TextPiece::Dropped, ch(' '), ch('c'), ch('d')]);
        assert_eq!(split_text("x[green]ab[objdeliver]"), vec![ch('x'), TextPiece::Colour(2), TextPiece::Dropped]);
        assert_eq!(split_text("[objdeliver]"), vec![TextPiece::Dropped]);
    }

    /// Codes 1..=8 are the colour values of `0x00625720`'s table; the codes `0x0B..=0x2C` and `0x14` are dropped.
    #[test]
    fn the_colour_codes_and_the_dropped_codes_are_read_from_the_tables() {
        assert_eq!(split_text("[red]")[0], TextPiece::Colour(1));
        assert_eq!(split_text("[green]")[0], TextPiece::Colour(2));
        assert_eq!(split_text("[yellow]")[0], TextPiece::Colour(3));
        assert_eq!(split_text("[white]")[0], TextPiece::Colour(4));
        assert_eq!(split_text("[objt]")[0], TextPiece::Colour(6));
        assert_eq!(split_text("[objdeliver]")[0], TextPiece::Dropped);
        assert_eq!(control_code(mercs2_formats::hash::pandemic_hash_m2("objdeliver")), Some(0x14));
    }

    /// The colour floats are the exe's bit patterns: 0.2, 0.8 and 0.99 are the literals' own bits, and value 6's green
    /// is 0x3F48C8C9. Value 5 takes `min(alpha, 0.99)`; value 0 is the widget's own colour.
    #[test]
    fn the_colour_values_are_the_exe_bit_patterns() {
        assert_eq!(0.2f32.to_bits(), 0x3E4C_CCCD);
        assert_eq!(0.8f32.to_bits(), 0x3F4C_CCCD);
        assert_eq!(0.99f32.to_bits(), 0x3F7D_70A4);
        let a = 0.25f32;
        let base = [0.1, 0.2, 0.3, a];
        assert_eq!(text_colour(6, base), [1.0, f32::from_bits(0x3F48_C8C9), 0.0, a]);
        assert_eq!(text_colour(2, base), [0.5, 1.0, 0.5, a]);
        assert_eq!(text_colour(1, base), [1.0, 0.2, 0.2, a]);
        assert_eq!(text_colour(7, base), [0.2, 0.8, 0.0, a]);
        assert_eq!(text_colour(5, [0.0, 0.0, 0.0, 1.0])[3], 0.99);
        assert_eq!(text_colour(5, base)[3], a);
        assert_eq!(text_colour(0, base), base);
    }

    /// `0x00626B30` gives a colour token and a dropped token the `{0, 0}` block: they take no width in the wrapper.
    #[test]
    fn colour_and_dropped_tokens_take_no_width_in_the_wrapper() {
        let font = one_font();
        let chars: Vec<char> = "[green][objdeliver]".chars().collect();
        assert_eq!(wrap_unit(&chars, 0, 1.0, &font.0).unwrap(), (0.0, 7));
        assert_eq!(wrap_unit(&chars, 7, 1.0, &font.0).unwrap(), (0.0, 12));
    }
}
