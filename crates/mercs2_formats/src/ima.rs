//! IMA ADPCM block decode as the PC exe runs it on `.pws` stream data: `FUN_0083EFD0` (mono, 36-byte
//! blocks) and `FUN_0083F110` (stereo, 72-byte blocks), the decoders the mix kernels `FUN_0083A510` /
//! `FUN_0083A790` call per block.
//!
//! Both are leaf functions over the block and two tables in the image, [`STEP`] (`0xB928A0`) and
//! [`INDEX`] (`0xB9287C`). A channel's header is four bytes: its first sample (`i16`, written as the
//! first output) and its step index (byte 2; byte 3 is not read). Then 63 nibbles, each one sample, so
//! a block holds [`BLOCK_FRAMES`] frames.
//!
//! One nibble `n` with `step = STEP[index]` (`0x0083F017`..`0x0083F069`):
//! `diff = (((n & 7) · step) >> 2) + (step >> 3)`; subtracted when bit 3 is set, otherwise added; the
//! result clamped to `-0x8000..=0x7FFF`; then `index += INDEX[n]`, below 0 → 0, `0x59` or above → `0x58`.
//!
//! Mono: nibbles from the 32 bytes after the header, low nibble first; the 64th (the last byte's high
//! nibble) is not decoded. Stereo (`0x0083F157`..`0x0083F291`): the left header, the right header, then
//! per 8 frames a 32-bit left word and a 32-bit right word, each read four bits at a time from its low
//! end, frames written left then right; the last group is read whole and 7 of its frames decoded.
//!
//! The header's step index is used as a table index with no clamp (`0x0083EFEE movzx ebp, al`, read at
//! `0x0083F017`): an index above 88 reads past the step table in the exe. Gate G1 (2,614 blocks of the
//! shipped `vo_stream.english.pws` and `music.pws` run through the exe's own bytes) has no such block.
//! A block with one is refused here ([`ImaError::HeaderIndex`]), naming it.

/// `0xB928A0`: the step table.
pub const STEP: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442,
    11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

/// `0xB9287C`: the step-index change per nibble.
pub const INDEX: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

/// Bytes of a mono block: the 4-byte header and 32 bytes of nibbles.
pub const MONO_BLOCK_SIZE: usize = 36;
/// Bytes of a stereo block: two 4-byte headers and 64 bytes of nibbles.
pub const STEREO_BLOCK_SIZE: usize = 72;
/// Frames a block decodes to (`0x3F` nibbles after the header frame).
pub const BLOCK_FRAMES: usize = 64;

/// Why a block was not decoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImaError {
    /// The block's header step index is past [`STEP`]; the exe would read past its table.
    HeaderIndex {
        /// The block's index in the data.
        block: usize,
        /// The channel (0 left or mono, 1 right).
        channel: usize,
        /// The header byte.
        index: u8,
    },
}

impl std::fmt::Display for ImaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ImaError::HeaderIndex { block, channel, index } => write!(
                f,
                "IMA block {block} channel {channel}: header step index {index} is past the 89-entry step table \
                 (FUN_0083EFD0 / FUN_0083F110 index it unclamped)"
            ),
        }
    }
}

impl std::error::Error for ImaError {}

/// One channel's decoder state.
#[derive(Clone, Copy)]
struct Channel {
    sample: i32,
    index: i32,
}

impl Channel {
    fn header(h: &[u8], block: usize, channel: usize) -> Result<Channel, ImaError> {
        let index = h[2];
        if usize::from(index) >= STEP.len() {
            return Err(ImaError::HeaderIndex { block, channel, index });
        }
        Ok(Channel { sample: i32::from(i16::from_le_bytes([h[0], h[1]])), index: i32::from(index) })
    }

    fn nibble(&mut self, n: u32) -> i16 {
        (self.sample, self.index) = step_nibble(self.sample, self.index, n);
        self.sample as i16
    }
}

/// One nibble `n` applied to a channel at `sample` and step index `index` (`0 ..= 88`): the new sample
/// and index, as `0x0083F017`..`0x0083F069` compute them. The one copy of the arithmetic: the block
/// decoders and an encoder that must choose nibbles against what the exe will decode both call it.
pub fn step_nibble(sample: i32, index: i32, n: u32) -> (i32, i32) {
    let step = STEP[index as usize];
    let diff = (((n & 7) as i32 * step) >> 2) + (step >> 3);
    let sample = if n & 8 != 0 { (sample - diff).max(-0x8000) } else { (sample + diff).min(0x7FFF) };
    (sample, (index + INDEX[n as usize]).clamp(0, 0x58))
}

/// `FUN_0083EFD0`: one mono block's [`BLOCK_FRAMES`] samples. `block` names it in an error.
pub fn decode_mono_block(b: &[u8; MONO_BLOCK_SIZE], block: usize) -> Result<[i16; BLOCK_FRAMES], ImaError> {
    let mut c = Channel::header(&b[..4], block, 0)?;
    let mut out = [0i16; BLOCK_FRAMES];
    out[0] = c.sample as i16;
    for (k, s) in out.iter_mut().enumerate().skip(1) {
        let byte = u32::from(b[4 + (k - 1) / 2]);
        *s = c.nibble(if k % 2 == 1 { byte & 0xF } else { byte >> 4 });
    }
    Ok(out)
}

/// `FUN_0083F110`: one stereo block's [`BLOCK_FRAMES`] frames, interleaved left, right.
pub fn decode_stereo_block(b: &[u8; STEREO_BLOCK_SIZE], block: usize) -> Result<[i16; 2 * BLOCK_FRAMES], ImaError> {
    let mut l = Channel::header(&b[..4], block, 0)?;
    let mut r = Channel::header(&b[4..8], block, 1)?;
    let mut out = [0i16; 2 * BLOCK_FRAMES];
    out[0] = l.sample as i16;
    out[1] = r.sample as i16;
    let word = |at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
    for f in 1..BLOCK_FRAMES {
        let (group, shift) = ((f - 1) / 8, 4 * ((f - 1) % 8));
        out[2 * f] = l.nibble((word(8 + group * 8) >> shift) & 0xF);
        out[2 * f + 1] = r.nibble((word(12 + group * 8) >> shift) & 0xF);
    }
    Ok(out)
}

/// Every whole mono block of `data`, decoded in order. Bytes after the last whole block are not decoded
/// (the stream reads are whole blocks, `0x0083AB00`).
pub fn decode_mono(data: &[u8]) -> Result<Vec<i16>, ImaError> {
    let mut out = Vec::with_capacity(data.len() / MONO_BLOCK_SIZE * BLOCK_FRAMES);
    for (i, b) in data.chunks_exact(MONO_BLOCK_SIZE).enumerate() {
        out.extend_from_slice(&decode_mono_block(b.try_into().expect("a whole block"), i)?);
    }
    Ok(out)
}

/// Every whole stereo block of `data`, decoded in order, interleaved left, right.
pub fn decode_stereo(data: &[u8]) -> Result<Vec<i16>, ImaError> {
    let mut out = Vec::with_capacity(data.len() / STEREO_BLOCK_SIZE * 2 * BLOCK_FRAMES);
    for (i, b) in data.chunks_exact(STEREO_BLOCK_SIZE).enumerate() {
        out.extend_from_slice(&decode_stereo_block(b.try_into().expect("a whole block"), i)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All-zero nibbles from step index 0 add `7 >> 3` = 0 each and keep the index at 0: the block
    /// holds its header sample.
    #[test]
    fn zero_nibbles_at_index_zero_hold_the_header_sample() {
        let mut b = [0u8; MONO_BLOCK_SIZE];
        b[..2].copy_from_slice(&1000i16.to_le_bytes());
        assert_eq!(decode_mono_block(&b, 0).unwrap(), [1000i16; BLOCK_FRAMES]);
    }

    /// The step is scaled before it is shifted: step 7, nibble 7 adds `(7·7 >> 2) + (7 >> 3)` = 12
    /// (`0x0083F024`..`0x0083F02D`), where adding the shifted steps bit by bit gives `7 + 3 + 1 + 0` = 11.
    #[test]
    fn a_nibble_scales_the_step_before_it_shifts() {
        let mut b = [0u8; MONO_BLOCK_SIZE];
        b[4] = 0x07;
        assert_eq!(decode_mono_block(&b, 0).unwrap()[1], 12);
    }

    /// A header step index past the table is refused, naming the block and channel; 88 is the table's
    /// last entry.
    #[test]
    fn a_header_index_past_the_table_is_refused() {
        let mut b = [0u8; STEREO_BLOCK_SIZE];
        b[6] = 89;
        assert_eq!(decode_stereo_block(&b, 7), Err(ImaError::HeaderIndex { block: 7, channel: 1, index: 89 }));
        let mut m = [0u8; MONO_BLOCK_SIZE];
        m[2] = 88;
        assert!(decode_mono_block(&m, 0).is_ok());
    }

    /// Stereo frames take one nibble from each channel's word in turn, low nibble first: a left word
    /// `0x00000007` and a right word `0x00000070` give left 12 / right 0 at frame 1; at frame 2 the left
    /// adds `STEP[8] >> 3` = 2 (its index rose by 8) and the right takes its 7: 14 / 12.
    #[test]
    fn stereo_frames_read_each_channels_word_from_its_low_end() {
        let mut b = [0u8; STEREO_BLOCK_SIZE];
        b[8] = 0x07;
        b[12] = 0x70;
        let s = decode_stereo_block(&b, 0).unwrap();
        assert_eq!(&s[2..6], &[12, 0, 14, 12]);
    }

    /// Gate G1: the shipped streams' blocks decode here as the exe's own bytes decode them.
    #[cfg(feature = "retail")]
    mod retail {
        use super::*;
        use std::io::{Read, Seek, SeekFrom};

        /// `data/g1_ima.tsv`: per block, the FNV-1a-64 of the 64 samples (mono) or frames (stereo) as
        /// `FUN_0083EFD0` / `FUN_0083F110` wrote them, executed from the exe's bytes by the generator
        /// `audio_runtime/gates/g1_ima.py` in the notes repository
        /// (<https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/audio_runtime/gates/g1_ima.py>),
        /// and the second sample of each block.
        const G1: &str = include_str!("../data/g1_ima.tsv");

        fn fnv64(samples: &[i16]) -> u64 {
            samples
                .iter()
                .flat_map(|s| s.to_le_bytes())
                .fold(0xCBF2_9CE4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3))
        }

        #[test]
        fn shipped_blocks_decode_as_the_exe_decodes_them() {
            let vz = crate::game_paths::local_config_vz_wad(std::path::Path::new(env!("CARGO_MANIFEST_DIR")))
                .unwrap_or_else(|e| panic!("{e}"));
            let audios = vz.parent().expect("vz.wad's folder").join("Audios");
            // The generator's clips, `(tag, file, offset, channels)`: wavebank record 3737 of `vo_stream`
            // (the boot's Fiona line, 2,102 blocks) and record 70 of `music`
            // (`mu_nomission_water_threat_01`, its first 512 blocks).
            let clips = [
                ("vo_stream_3737", "vo_stream.english.pws", 234_154_352u64, 1usize),
                ("music_70_first512", "music.pws", 0x1262_DAF0, 2),
            ];
            let mut rows = 0;
            for (tag, file, offset, channels) in clips {
                let want: Vec<(usize, u64, i16)> = G1
                    .lines()
                    .filter(|l| l.split('\t').next() == Some(tag))
                    .map(|l| {
                        let f: Vec<&str> = l.split('\t').collect();
                        let hash = f[4].strip_prefix("0x").expect("hex hash");
                        (f[1].parse().unwrap(), u64::from_str_radix(hash, 16).unwrap(), f[5].parse().unwrap())
                    })
                    .collect();
                let block = if channels == 1 { MONO_BLOCK_SIZE } else { STEREO_BLOCK_SIZE };
                let mut data = vec![0u8; want.len() * block];
                let path = audios.join(file);
                let mut f = std::fs::File::open(&path).unwrap_or_else(|e| panic!("open {}: {e}", path.display()));
                f.seek(SeekFrom::Start(offset)).unwrap();
                f.read_exact(&mut data).unwrap();
                for (i, &(b, hash, sample1)) in want.iter().enumerate() {
                    assert_eq!(b, i, "{tag}: rows in block order");
                    let bytes = &data[i * block..(i + 1) * block];
                    let out: Vec<i16> = if channels == 1 {
                        decode_mono_block(bytes.try_into().unwrap(), i).unwrap().to_vec()
                    } else {
                        decode_stereo_block(bytes.try_into().unwrap(), i).unwrap().to_vec()
                    };
                    assert_eq!((fnv64(&out), out[1]), (hash, sample1), "{tag} block {i}");
                }
                rows += want.len();
            }
            assert_eq!(rows, 2_614, "G1's rows");
        }
    }
}
