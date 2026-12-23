//! Stream files (`.pws`): the table `Sound.OpenStreamFile` fills, the one read worker, and the
//! streamed wave's reader.
//!
//! **The table** (`[0x011763F4]`, soundsys `+0x40`): six entries at `+0x100`, stride 12, `{path hash,
//! handle, alias hash}`, and a count byte at `+0xFC`. `Sound.OpenStreamFile(path, alias)` (binding
//! `0x5E4020` → `0x606B40` → `0x035F0000`, the SecuROM-relocated body read from the unpacked exe)
//! hashes both strings with `Hash_String` (`0x824270`); a count of 6 or more returns −1
//! (`cmp byte [edi+0xFC], 6` at `0x035F003E`); an entry whose path hash and alias hash both match
//! returns its handle (`0x035F0067`..`0x035F006E`, `0x035F014D`); otherwise the first entry whose path
//! hash is 0 takes both hashes, `FUN_00827340(path)` opens the file, and its result is the entry's
//! handle (`0x035F010E`..`0x035F0134`); the count goes up by one. `Sound.CloseStreamFile` takes one
//! string and clears the entry whose path hash or alias hash equals it, closes its file and counts
//! down: read from the Xbox 360 twin (`FUN_8235D998`; the PC body `0x024EE950` is virtualized), so
//! INFERRED for PC.
//!
//! **The wave's open** (`FUN_00837830` → table vtable slot 0, `0x606CB0` → `0x02D70000`) hashes the
//! name the wavebank carries at `+0x18` and returns the handle of the first entry whose path hash or
//! alias hash equals it; on a miss it opens the name as both path and alias (`0x0606B40`).
//!
//! **Opening** (`FUN_00827340`): `FUN_00827520` takes the path as given when it holds a `\`, `/` or
//! `:`, otherwise behind the base folder `.\Data\` (the string at `0x01176358`, capture
//! `20261103_new-game-first-mission-start.dmp`), turns `/` into `\` and drops a `\` that follows a
//! `\` (`FUN_008274A0`); the result is a path in a 0x400-byte buffer, relative to the process's
//! working directory, which is the game folder. A failed open stores `INVALID_HANDLE_VALUE`, calls the
//! error hook (`[0x01176350]`, an empty function) and the worker then retries its reads forever. Here
//! a file that does not open is an error naming the file and the alias ([`StreamError`]).
//!
//! **The worker** (`FUN_008271C0`): one thread, a queue of 0x38-byte request nodes kept in ascending
//! order of priority byte (`+0x28`) and then of file handle (`FUN_00826F90`, [`insert_index`]),
//! serving the head first. A request reads `min(size − done, 0x100000)` bytes; a read not on a
//! `0x800` boundary is widened to whole `0x800` sectors (`0x008270F7`..`0x00827100`, [`read_plan`]).
//!
//! **The order of wave reads** ([`RegionReads`]): priority and handle do not reorder them, because the
//! table gives the worker one wave read at a time, in the order they were asked for. The table's read
//! (slot `+0x08`, `FUN_0082D370`) appends the request's region node at the tail of the pending list
//! `+0x30` (`FUN_008332B0`) and runs the pump (slot `+0x2C`, `FUN_0082D3B0`). The pump returns while a
//! node is in flight (`+0x50`, `0x0082D3C3`); otherwise it takes the head of the list and queues it
//! with priority 0 (slot `+0x04`, `FUN_00606D70`). The completion (`FUN_0082D500`, reached from the
//! table's poll, slot `+0x18`, once per sound update `FUN_0082EE60`) clears `+0x50` and pumps again.
//! Cancelling every request (`FUN_0082D210`) also clears `+0x50`, without taking the cancelled read
//! off the worker's queue. The worker's other callers (`FUN_00874FB0`, `FUN_00875B00`) go to it
//! directly.
//!
//! [`StreamWorker`] holds only the wave reads, so it serves them in the order they were queued. The
//! exe's worker runs beside the 45 ms mixer; here [`StreamWorker::run`] serves every queued request
//! when the engine ticks, and a source that needs bytes not yet read runs the queue itself, head
//! first, until they arrive: a mix never finds an unread block, which retail's miss path
//! (`FUN_0083AA10`: no samples, clock advances) leaves to timing.
//!
//! **The wave's reads** (`FUN_0083E060`, `FUN_0083AB00`): `min(size − position, 0x10000)` bytes rounded
//! down to whole IMA blocks, 65,520 bytes for mono (36-byte blocks) and stereo (72-byte blocks); the
//! wave holds three requests (`+0x20/+0x24/+0x28`): in the capture the clip's head and the two chunks
//! around the play position (clip offsets 0, 982,800 and 1,048,320: chunks 0, 15, 16). [`StreamedPcm`]
//! keeps chunk 0, the chunk in play and the next, which is INFERRED for the chunks before the first
//! wrap. Decoding is per block with [`mercs2_formats::ima`].

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use mercs2_formats::hash::pandemic_hash_m2;
use mercs2_formats::ima;

use crate::voice::InstanceAllocator;

/// Entries of the stream file table (`0x035F0000`: the scan stops at 6).
pub const TABLE_ENTRIES: usize = 6;

/// What `Sound.GetAudioDir` returns (the string at `[0x01176018] + 0x8D` in the capture).
pub const AUDIO_DIR: &str = ".\\Data\\Audios";

/// The folder a path without a separator is placed in (`0x01176358` in the capture).
pub const BASE_DIR: &str = ".\\Data\\";

/// The sector a read not on a boundary is widened to (`0x008270F7`..`0x00827100`).
pub const READ_SECTOR: u64 = 0x800;

/// The size of a wave's read before it is rounded down to whole blocks (`0x0083E0B7`).
pub const WAVE_READ: u64 = 0x10000;

/// The bits a handle returned by `FUN_00827340` carries above its slot.
pub const HANDLE_FLAG: u32 = 0x8000_0000;

/// Why a stream file was not opened, or could not be used. Each names the path and the alias the
/// script gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamError {
    /// No game folder is set, so the relative path has nothing to resolve against.
    NoGameDir { path: String, alias: String },
    /// The path names a drive, which the engine's resolver has no folder for.
    Drive { path: String, alias: String },
    /// The normalised path does not fit the exe's 0x400-byte buffer.
    TooLong { path: String, alias: String },
    /// `CreateFileA` fails: nothing is at the path.
    Missing { path: String, alias: String, resolved: String },
    /// The file exists and cannot be read.
    Io { path: String, alias: String, resolved: String, error: String },
    /// Six entries are in use (`0x035F003E`): the exe returns −1 and opens nothing.
    TableFull { path: String, alias: String },
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::NoGameDir { path, alias } => write!(
                f,
                "stream file \"{path}\" (alias \"{alias}\"): no game folder is set, so the path has nothing to resolve against"
            ),
            StreamError::Drive { path, alias } => {
                write!(f, "stream file \"{path}\" (alias \"{alias}\"): a path on a drive is not resolved")
            }
            StreamError::TooLong { path, alias } => write!(
                f,
                "stream file \"{path}\" (alias \"{alias}\"): the path is longer than the exe's 0x400-byte buffer"
            ),
            StreamError::Missing { path, alias, resolved } => write!(
                f,
                "stream file \"{path}\" (alias \"{alias}\") does not exist: {resolved} (retail opens it with CreateFileA, stores the failed handle and its stream worker then retries the read forever)"
            ),
            StreamError::Io { path, alias, resolved, error } => {
                write!(f, "stream file \"{path}\" (alias \"{alias}\") at {resolved}: {error}")
            }
            StreamError::TableFull { path, alias } => write!(
                f,
                "stream file \"{path}\" (alias \"{alias}\"): the stream file table holds {TABLE_ENTRIES} files already (retail returns -1 and opens nothing)"
            ),
        }
    }
}

impl std::error::Error for StreamError {}

/// `FUN_00827520` and `FUN_008274A0`: the path `FUN_00827340` opens. A path with a `\`, `/` or `:` is
/// used as it is, one without goes behind [`BASE_DIR`]; `/` becomes `\` and a `\` after a `\` is
/// dropped.
pub fn normalize(path: &str) -> String {
    let separated = path.bytes().any(|b| matches!(b, b'\\' | b'/' | b':'));
    let full = if separated { path.to_string() } else { format!("{BASE_DIR}{path}") };
    let mut out = String::with_capacity(full.len());
    for c in full.chars() {
        let c = if c == '/' { '\\' } else { c };
        if c == '\\' && out.ends_with('\\') {
            continue;
        }
        out.push(c);
    }
    out
}

/// The longest normalised path the exe's buffer holds (`0x827520`'s loop stops at `0x400 − 2`).
const PATH_LIMIT: usize = 0x400 - 2;

/// The bytes the worker reads for a request of `len` bytes at `offset`: the start rounded down to a
/// sector and the end rounded up to one, as `FUN_008270C0` issues it for a read not on a boundary.
/// The capture's music wave: exact starts `0x1262DAF0`, `0x1271DA00`, `0x1272D9F0`, 65,520 bytes each,
/// read as `0x10800` bytes from `0x1262D800`, `0x1271D800`, `0x1272D800`.
pub fn read_plan(offset: u64, len: u64) -> (u64, u64) {
    let start = offset / READ_SECTOR * READ_SECTOR;
    let end = (offset + len).div_ceil(READ_SECTOR) * READ_SECTOR;
    (start, end - start)
}

/// A file the table opened.
#[derive(Debug)]
pub struct StreamFile {
    path: PathBuf,
    file: Mutex<File>,
}

impl StreamFile {
    /// Where the file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Up to `len` bytes from `offset`; fewer when the file ends first.
    fn read(&self, offset: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let mut f = self.file.lock().expect("a stream file's lock is never held across a panic");
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; len];
        let mut got = 0;
        while got < len {
            let n = f.read(&mut buf[got..])?;
            if n == 0 {
                break;
            }
            got += n;
        }
        buf.truncate(got);
        Ok(buf)
    }
}

/// The bytes of one request, once the worker has read them (or what went wrong).
type Slot = Arc<Mutex<Option<Result<Vec<u8>, String>>>>;

/// A queued read: `len` bytes of `file` from `offset`.
struct Request {
    file: Arc<StreamFile>,
    offset: u64,
    len: usize,
    out: Slot,
}

/// The one read worker (`FUN_008271C0`).
#[derive(Default)]
pub struct StreamWorker {
    queue: VecDeque<Request>,
}

impl std::fmt::Debug for StreamWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StreamWorker {{ queued: {} }}", self.queue.len())
    }
}

impl StreamWorker {
    fn submit(&mut self, req: Request) {
        self.queue.push_back(req);
    }

    /// Requests waiting.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }

    /// Serve the head request: read the sectors [`read_plan`] names and keep the bytes asked for.
    /// False when nothing is queued.
    fn serve_head(&mut self) -> bool {
        let Some(req) = self.queue.pop_front() else { return false };
        let (start, len) = read_plan(req.offset, req.len as u64);
        let result = match req.file.read(start, len as usize) {
            Err(e) => Err(format!("read of {len} bytes at {start} from {}: {e}", req.file.path.display())),
            Ok(bytes) => {
                let from = (req.offset - start) as usize;
                if bytes.len() < from + req.len {
                    Err(format!(
                        "read of {len} bytes at {start} from {} returned {} bytes; {} are needed",
                        req.file.path.display(),
                        bytes.len(),
                        from + req.len
                    ))
                } else {
                    Ok(bytes[from..from + req.len].to_vec())
                }
            }
        };
        *req.out.lock().expect("a request slot's lock is never held across a panic") = Some(result);
        true
    }

    /// Serve every queued request, head first.
    pub fn run(&mut self) {
        while self.serve_head() {}
    }

    /// Serve the queue, head first, until `slot` holds its result.
    fn run_until(&mut self, slot: &Slot) {
        while slot.lock().expect("a request slot's lock is never held across a panic").is_none() {
            assert!(self.serve_head(), "a request the worker was never given");
        }
    }
}

/// Bytes of a stream read node: the request record `FUN_008273F0` allocates and `FUN_00826E60` fills.
pub const NODE_SIZE: usize = 0x38;

/// Node `+0x00` buffer start, `+0x04` allocation, `+0x08` / `+0x0C` the file offset's low and high words, `+0x10` the file
/// handle, `+0x14` size, `+0x18` and `+0x1C` progress words, `+0x20` byte 1 until a buffer is allocated, `+0x21` flag byte
/// (bit 0 from the caller), `+0x24` clock word, `+0x28` priority byte, `+0x2C` queue link `{next, prev, owner}`.
const NODE_BUFFER: usize = 0x00;
const NODE_ALLOCATION: usize = 0x04;
const NODE_OFFSET_LO: usize = 0x08;
const NODE_OFFSET_HI: usize = 0x0C;
const NODE_HANDLE: usize = 0x10;
const NODE_SIZE_WORD: usize = 0x14;
const NODE_UNBUFFERED: usize = 0x20;
const NODE_FLAGS: usize = 0x21;
const NODE_PRIORITY: usize = 0x28;

/// The mask `FUN_008273F0` applies to the handle it is given: the splice at `0x004E5B00` is `and edi,[0x0245D76C]`, and
/// those image bytes are `0x7FFFFFFF` (the handle flag [`HANDLE_FLAG`] is dropped).
pub const REQUEST_HANDLE_MASK: u32 = 0x7FFF_FFFF;

/// What a caller gives `FUN_008273F0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadArgs {
    /// The file handle (stack argument 1 of `FUN_00826E60`).
    pub handle: u32,
    /// The file offset's low and high words.
    pub offset_lo: u32,
    pub offset_hi: u32,
    /// Bytes to read.
    pub size: u32,
    /// The queue priority: lower is served first.
    pub priority: u8,
    /// Bit 0 goes to the node's flag byte.
    pub flag: u8,
}

/// A stream read node, the 0x38 bytes the exe's queue holds (`FUN_00826E60`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadNode([u8; NODE_SIZE]);

impl ReadNode {
    /// A node of zero bytes, as the allocator hands it out (`FUN_0084AC20` with its second argument 1).
    pub fn zeroed() -> ReadNode {
        ReadNode([0; NODE_SIZE])
    }

    /// The node held by `bytes`, which must be [`NODE_SIZE`] long.
    pub fn from_bytes(bytes: &[u8]) -> Option<ReadNode> {
        <[u8; NODE_SIZE]>::try_from(bytes).ok().map(ReadNode)
    }

    /// The node's bytes.
    pub fn as_bytes(&self) -> &[u8; NODE_SIZE] {
        &self.0
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn set_word(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The node's file handle (`+0x10`).
    pub fn handle(&self) -> u32 {
        self.word(NODE_HANDLE)
    }

    /// The node's priority byte (`+0x28`).
    pub fn priority(&self) -> u8 {
        self.0[NODE_PRIORITY]
    }

    /// `FUN_00826E60` (`ESI` = the node, `EAX` = `buffer`): fill the node from `args`; with `buffer` 0 the offset's low 11
    /// bits are cut off the offset word and added to the size, the size is rounded up to whole `0x800` sectors, and
    /// `alloc(size)` (the exe calls `[0x00FC3024]`, `FUN_008445B0`) gives the allocation, whose start plus those low bits
    /// is the buffer start. The link words `+0x2C..+0x34` are cleared.
    pub fn init(&mut self, buffer: u32, args: &ReadArgs, alloc: impl FnOnce(u32) -> u32) {
        self.set_word(NODE_OFFSET_HI, args.offset_hi);
        self.set_word(NODE_BUFFER, buffer);
        self.set_word(NODE_OFFSET_LO, args.offset_lo);
        self.set_word(NODE_HANDLE, args.handle);
        self.set_word(NODE_SIZE_WORD, args.size);
        self.0[NODE_FLAGS] = (self.0[NODE_FLAGS] & !1) | (args.flag & 1);
        self.set_word(0x18, 0);
        self.set_word(0x1C, 0);
        self.0[NODE_UNBUFFERED] = 1;
        self.set_word(0x24, 0);
        self.0[NODE_PRIORITY] = args.priority;
        self.set_word(0x2C, 0);
        self.set_word(0x30, 0);
        self.set_word(0x34, 0);
        if buffer == 0 {
            let low = self.word(NODE_OFFSET_LO) & 0x7FF;
            self.set_word(NODE_OFFSET_LO, self.word(NODE_OFFSET_LO) & 0xFFFF_F800);
            let rounded = args.size.wrapping_add(low).wrapping_add(0x7FF) & 0xFFFF_F800;
            self.set_word(NODE_SIZE_WORD, rounded);
            let allocation = alloc(rounded);
            self.set_word(NODE_ALLOCATION, allocation);
            self.set_word(NODE_BUFFER, allocation.wrapping_add(low));
            self.0[NODE_UNBUFFERED] = 0;
        }
    }
}

/// `FUN_00826F90`: where a new node goes in the request queue, which is kept in ascending order of priority byte and,
/// among equal priorities, of file handle (unsigned). The walk from the head stops at the first node the new one is below;
/// a new node that is below none goes last.
pub fn insert_index(queue: &VecDeque<ReadNode>, new: &ReadNode) -> usize {
    queue
        .iter()
        .position(|n| new.priority() < n.priority() || (new.priority() == n.priority() && new.handle() < n.handle()))
        .unwrap_or(queue.len())
}

/// `FUN_00826F90`: put `node` in `queue` at [`insert_index`]; returns the index. The exe also counts the node in the
/// system object's `+0x14` and signals the worker's event.
pub fn insert_by_priority(queue: &mut VecDeque<ReadNode>, node: ReadNode) -> usize {
    let at = insert_index(queue, &node);
    queue.insert(at, node);
    at
}

/// `FUN_008273F0` (with its tail `0x0082742D`): make a read node from `args` (the handle's top bit dropped by
/// [`REQUEST_HANDLE_MASK`]), fill it as `FUN_00826E60` does and queue it by priority; returns its index. `buffer` is the
/// buffer the caller supplies, 0 to have `alloc` make one. The exe's failure path for an allocation that answers 0 calls
/// `FUN_00826F90` with a null node, which faults; a Rust allocation does not fail.
pub fn create_request(queue: &mut VecDeque<ReadNode>, args: &ReadArgs, buffer: u32, alloc: impl FnOnce(u32) -> u32) -> usize {
    let mut node = ReadNode::zeroed();
    let masked = ReadArgs { handle: args.handle & REQUEST_HANDLE_MASK, ..*args };
    node.init(buffer, &masked, alloc);
    insert_by_priority(queue, node)
}

/// What `FUN_00606D70` (the stream table's read, slot `+0x04`, the slot after the wave open `FUN_00606CB0`) reads of the
/// region node it is given ([`RegionNode::descriptor`]): `+0x2C` points at the file record whose `+0x08` is the handle
/// (held here as `handle`), `+0x38` / `+0x3C` the file offset's low and high words, `+0x44` the size, `+0x48` the buffer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadDescriptor {
    pub handle: u32,
    pub offset_lo: u32,
    pub offset_hi: u32,
    pub size: u32,
    pub buffer: u32,
}

impl ReadDescriptor {
    /// What `FUN_00606D70` passes `FUN_008273F0`: the read's arguments (priority 0, flag byte 0) and the buffer.
    pub fn args(&self) -> (ReadArgs, u32) {
        (
            ReadArgs { handle: self.handle, offset_lo: self.offset_lo, offset_hi: self.offset_hi, size: self.size, priority: 0, flag: 0 },
            self.buffer,
        )
    }

    /// `FUN_00606D70`: queue the read ([`create_request`]); returns the node's index, which the exe keeps in the table
    /// object's `+0xF8` as the node's address.
    pub fn request(&self, queue: &mut VecDeque<ReadNode>, alloc: impl FnOnce(u32) -> u32) -> usize {
        let (args, buffer) = self.args();
        create_request(queue, &args, buffer, alloc)
    }
}

/// Bytes of a stream region node (`0xA0`, the size `FUN_00834850` asks its allocator for).
pub const REGION_NODE_SIZE: usize = 0xA0;

/// A region node's vtable.
pub const REGION_NODE_VTABLE: u32 = 0x00BE_1DC8;

/// The bytes of the pool's one block each region node owns (`0x00833251`, `0x008348EC`).
pub const REGION_SLICE: u32 = 0x10000;

/// Region nodes in the game's pool: the descriptor `FUN_006067B0` builds gives `0x19`, which `+0x106` of the allocator holds.
pub const REGION_NODES: u16 = 0x19;

/// Entries of each of a region node's two tag histories.
const HISTORY: i32 = 8;

/// Node `+0x08..+0x14` live-list link `{next, prev, node}`, `+0x14..+0x20` pending-list link `{next, prev, node}` (the
/// port holds node ids in `next` / `prev`, 0 for the list's sentinel), `+0x2C` the file record, `+0x30` / `+0x34` the sector-aligned offset, `+0x38` / `+0x3C` the offset asked for, `+0x40`
/// the sector-aligned length, `+0x44` the length asked for, `+0x48` the node's slice of the pool's block, `+0x4C` read
/// done, `+0x4D` set by `FUN_0082D530`, `+0x50` count and `+0x54` tags of the holds, `+0x74` count and `+0x78` tags of
/// the releases, `+0x98` the reference count (`u16`).
const REGION_LIVE_LINK: usize = 0x08;
const REGION_PENDING_LINK: usize = 0x14;
const REGION_PARENT: usize = 0x2C;
const REGION_START: usize = 0x30;
const REGION_OFFSET: usize = 0x38;
const REGION_ALIGNED_LEN: usize = 0x40;
const REGION_LEN: usize = 0x44;
const REGION_BUFFER: usize = 0x48;
const REGION_DONE: usize = 0x4C;
const REGION_DROPPED: usize = 0x4D;
const REGION_HELD: usize = 0x50;
const REGION_RELEASED: usize = 0x74;
const REGION_REFS: usize = 0x98;

/// A stream region node: one wave read, its slice of the pool's block and who holds it. The bytes are the exe's object,
/// with node ids in the two list links ([`RegionList`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionNode([u8; REGION_NODE_SIZE]);

impl RegionNode {
    /// The node held by `bytes`, which must be [`REGION_NODE_SIZE`] long.
    pub fn from_bytes(bytes: &[u8]) -> Option<RegionNode> {
        <[u8; REGION_NODE_SIZE]>::try_from(bytes).ok().map(RegionNode)
    }

    /// The node's bytes.
    pub fn as_bytes(&self) -> &[u8; REGION_NODE_SIZE] {
        &self.0
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_le_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    fn set_word(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The file record the read belongs to (`+0x2C`).
    pub fn parent(&self) -> u32 {
        self.word(REGION_PARENT)
    }

    /// The reference count (`+0x98`).
    pub fn refs(&self) -> u16 {
        u16::from_le_bytes([self.0[REGION_REFS], self.0[REGION_REFS + 1]])
    }

    fn set_refs(&mut self, v: u16) {
        self.0[REGION_REFS..REGION_REFS + 2].copy_from_slice(&v.to_le_bytes());
    }

    /// Put `tag` in the history whose count is at `at`, when the count (signed) is below [`HISTORY`].
    fn record(&mut self, at: usize, tag: u32) {
        let count = self.word(at) as i32;
        if count < HISTORY {
            if let Ok(i) = usize::try_from(count) {
                self.set_word(at + 4 + 4 * i, tag);
                self.set_word(at, (count + 1) as u32);
            }
        }
    }

    /// Take a reference under `tag` (`0x008332B0`..`0x008332C5`, `0x0082D43C`..`0x0082D450`).
    fn hold(&mut self, tag: u32) {
        self.record(REGION_HELD, tag);
        self.set_refs(self.refs().wrapping_add(1));
    }

    /// `FUN_00833210` (node in `eax`, slice in `edx`): the constructor. Words and bytes it does not name keep what the
    /// allocation held.
    pub fn construct(&mut self, slice: u32) {
        self.set_word(0, REGION_NODE_VTABLE);
        for at in [0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x28, 0x2C, 0x38, 0x3C, 0x44] {
            self.set_word(at, 0);
        }
        self.0[REGION_DONE] = 0;
        self.0[REGION_DROPPED] = 0;
        self.set_refs(1);
        self.set_word(REGION_BUFFER, slice);
        self.set_word(REGION_ALIGNED_LEN, REGION_SLICE);
        self.set_word(REGION_HELD, 0);
        self.set_word(REGION_RELEASED, 0);
    }

    /// What `FUN_00606D70` reads of this node, `handle` being the file record's `+0x08`.
    pub fn descriptor(&self, handle: u32) -> ReadDescriptor {
        ReadDescriptor {
            handle,
            offset_lo: self.word(REGION_OFFSET),
            offset_hi: self.word(REGION_OFFSET + 4),
            size: self.word(REGION_LEN),
            buffer: self.word(REGION_BUFFER),
        }
    }
}

/// One of the table's two intrusive lists: the node ids from head to tail (the sentinel's two words) and the count word
/// beside the sentinel. Each node's link holds its neighbours. The exe unlinks a node only while the count is not 0.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegionList {
    pub nodes: VecDeque<u32>,
    pub count: u32,
}

impl RegionList {
    /// Link `id` in at the tail through its link at `link`: `{next = sentinel, prev = old tail, node = id}`.
    fn append(&mut self, nodes: &mut BTreeMap<u32, RegionNode>, link: usize, id: u32) {
        self.count = self.count.wrapping_add(1);
        let tail = self.nodes.back().copied().unwrap_or(0);
        if let Some(node) = nodes.get_mut(&id) {
            node.set_word(link, 0);
            node.set_word(link + 4, tail);
            node.set_word(link + 8, id);
        }
        if let Some(node) = nodes.get_mut(&tail) {
            node.set_word(link, id);
        }
        self.nodes.push_back(id);
    }

    /// When the count allows it, take `id` out: its neighbours are joined and its link's node word is cleared. Its own
    /// `next` / `prev` keep their values. True when it was done.
    fn unlink(&mut self, nodes: &mut BTreeMap<u32, RegionNode>, link: usize, id: u32) -> bool {
        if self.count == 0 {
            return false;
        }
        let Some(node) = nodes.get_mut(&id) else { return false };
        self.count -= 1;
        let (next, prev) = (node.word(link), node.word(link + 4));
        node.set_word(link + 8, 0);
        if let Some(n) = nodes.get_mut(&next) {
            n.set_word(link + 4, prev);
        }
        if let Some(p) = nodes.get_mut(&prev) {
            p.set_word(link, next);
        }
        self.nodes.retain(|&n| n != id);
        true
    }
}

/// What the region node functions call outside themselves.
pub trait RegionIo {
    /// The table's slot `+0x04` (`FUN_00606D70`): queue the node's read. `in_flight` is the table's `+0x50`, which the
    /// pump reads again after the call.
    fn read(&mut self, id: u32, node: &RegionNode, in_flight: &mut u32);
    /// `FUN_00606A80`: drop the released node's reference on its file record.
    fn release_parent(&mut self, parent: u32);
    /// The node's destructor (vtable slot 0 with 1); the node leaves [`RegionReads::nodes`] with it.
    fn destroy(&mut self, id: u32, node: RegionNode);
    /// The pool's one block of `bytes` (`[0x00CF1320]`); 0 when there is none.
    fn alloc_block(&mut self, bytes: u32) -> u32;
    /// One node of `bytes` (`[0x00CF1318]`): its id and what the allocation holds.
    fn alloc_node(&mut self, bytes: u32) -> Option<(u32, RegionNode)>;
    /// Free the pool's block (`[0x00CF1324]`).
    fn free_block(&mut self, block: u32);
    /// The function `FUN_00834770` was given, called with its context once the pool is empty.
    fn pool_destroyed(&mut self, done: u32, context: u32);
}

/// The region nodes and what works them: the nodes, the table's live list (`+0x20`, count `+0x2C`), pending list
/// (`+0x30`, count `+0x3C`) and node in flight (`+0x50`), and the allocator (`[0x01176400]`) whose `+0x7C` ring holds the
/// free ones, with the pool's size (`+0x106`), block (`+0x12C`) and destroy callback (`+0x134`, `+0x138`). Node ids are
/// the non-zero words the ring carries. A list or ring id with no node is left alone.
#[derive(Debug)]
pub struct RegionReads {
    pub nodes: BTreeMap<u32, RegionNode>,
    pub live: RegionList,
    pub pending: RegionList,
    pub in_flight: u32,
    /// `None` while `[0x01176400]` is null.
    pub alloc: Option<InstanceAllocator>,
    pub pool_size: u16,
    pub pool_block: u32,
    pub pool_done: u32,
    pub pool_context: u32,
}

impl RegionReads {
    /// `FUN_00834850` (allocator in `esi`): make the pool: one block of [`REGION_SLICE`] bytes per node and the nodes,
    /// each pushed on the free ring. False when the pool already has its block or the block cannot be had. A node that
    /// cannot be had takes no slice.
    pub fn create_pool(&mut self, io: &mut dyn RegionIo) -> bool {
        let Some(alloc) = self.alloc.as_mut() else { return false };
        if self.pool_block != 0 {
            return false;
        }
        alloc.destroy_on_release = 0;
        self.pool_block = io.alloc_block(u32::from(self.pool_size) << 16);
        if self.pool_block == 0 {
            return false;
        }
        let mut slice = self.pool_block;
        for _ in 0..self.pool_size {
            let Some((id, mut node)) = io.alloc_node(REGION_NODE_SIZE as u32) else { continue };
            node.construct(slice);
            self.nodes.insert(id, node);
            alloc.free.push(id);
            slice = slice.wrapping_add(REGION_SLICE);
            alloc.live = alloc.live.wrapping_add(1);
        }
        true
    }

    /// `FUN_00834770` (allocator in `esi`): destroy the free nodes; once none is alive, free the block and call `done`
    /// with `context`. While some are still out, `+0x128` stays 1, so each is destroyed when it is released.
    pub fn destroy_pool(&mut self, done: u32, context: u32, io: &mut dyn RegionIo) {
        let Some(alloc) = self.alloc.as_mut() else { return };
        self.pool_done = done;
        self.pool_context = context;
        alloc.destroy_on_release = 1;
        loop {
            let id = alloc.free.pop();
            if id == 0 {
                break;
            }
            if let Some(node) = self.nodes.remove(&id) {
                io.destroy(id, node);
            }
            alloc.live = alloc.live.wrapping_sub(1);
        }
        if alloc.live == 0 {
            io.free_block(self.pool_block);
            self.pool_block = 0;
            alloc.destroy_on_release = 0;
            if done != 0 {
                io.pool_destroyed(done, context);
            }
        }
    }

    /// `FUN_008332F0` (node in `eax`, size in `edi`, file record in `esi`, offset on the stack): set the node's range,
    /// asked for and widened to whole [`READ_SECTOR`] sectors (32-bit arithmetic on the low word), give it one
    /// reference, take one on the file record (`parent_refs`, its `+0x04`: the count above the two low bits) and append
    /// the node to the live list.
    pub fn set_range(&mut self, id: u32, parent: u32, parent_refs: Option<&mut u16>, offset_lo: u32, offset_hi: u32, size: u32) {
        let Some(node) = self.nodes.get_mut(&id) else { return };
        let sector = READ_SECTOR as u32;
        let start = offset_lo & !(sector - 1);
        let end = offset_lo.wrapping_add(size).wrapping_add(sector - 1) & !(sector - 1);
        node.set_word(REGION_OFFSET, offset_lo);
        node.set_refs(1);
        node.set_word(REGION_HELD, 0);
        node.set_word(REGION_RELEASED, 0);
        node.set_word(REGION_PARENT, parent);
        node.set_word(REGION_OFFSET + 4, offset_hi);
        node.set_word(REGION_LEN, size);
        node.set_word(REGION_START, start);
        node.set_word(REGION_START + 4, offset_hi);
        node.set_word(REGION_ALIGNED_LEN, end.wrapping_sub(start));
        if let Some(refs) = parent_refs {
            *refs = (*refs & 0xFFFC).wrapping_add(4) ^ (*refs & 3);
        }
        self.live.append(&mut self.nodes, REGION_LIVE_LINK, id);
    }

    /// `FUN_0082D4B0` (the table's slot `+0x30`): a free node ([`InstanceAllocator::pop_free`]) set to the range; 0 when
    /// none is free.
    pub fn create(&mut self, parent: u32, parent_refs: Option<&mut u16>, offset_lo: u32, offset_hi: u32, size: u32) -> u32 {
        let id = self.alloc.as_mut().map_or(0, InstanceAllocator::pop_free);
        if id != 0 {
            self.set_range(id, parent, parent_refs, offset_lo, offset_hi, size);
        }
        id
    }

    /// `FUN_008332B0` (node in `eax`, list in `edx`): hold the node under tag 1 and append it to the tail of the pending
    /// list.
    pub fn append_pending(&mut self, id: u32) {
        let Some(node) = self.nodes.get_mut(&id) else { return };
        node.hold(1);
        self.pending.append(&mut self.nodes, REGION_PENDING_LINK, id);
    }

    /// `FUN_0082D370` (the table's slot `+0x08`): a node for the range, appended to the pending list, and the pump.
    /// Returns the node, 0 when none is free: nothing is then queued.
    pub fn request(
        &mut self,
        parent: u32,
        parent_refs: Option<&mut u16>,
        offset_lo: u32,
        offset_hi: u32,
        size: u32,
        io: &mut dyn RegionIo,
    ) -> u32 {
        let id = self.create(parent, parent_refs, offset_lo, offset_hi, size);
        if id != 0 {
            self.append_pending(id);
            self.pump(io);
        }
        id
    }

    /// `FUN_00833380` (node in `edi`, tag in `ecx`): drop a reference. At 0 the file record's reference is dropped, the
    /// node leaves the live list, its range is cleared and it goes back to the allocator
    /// ([`InstanceAllocator::release`]). Returns the references left.
    pub fn release(&mut self, id: u32, tag: u32, io: &mut dyn RegionIo) -> u16 {
        let Some(node) = self.nodes.get_mut(&id) else { return 0 };
        node.set_refs(node.refs().wrapping_sub(1));
        node.record(REGION_RELEASED, tag);
        if node.refs() != 0 {
            return node.refs();
        }
        if node.parent() != 0 {
            io.release_parent(node.parent());
        }
        node.set_word(REGION_PARENT, 0);
        self.live.unlink(&mut self.nodes, REGION_LIVE_LINK, id);
        let Some(node) = self.nodes.get_mut(&id) else { return 0 };
        node.0[REGION_DONE] = 0;
        node.0[REGION_DROPPED] = 0;
        for at in [REGION_OFFSET, REGION_OFFSET + 4, REGION_LEN, REGION_START, REGION_START + 4, REGION_ALIGNED_LEN] {
            node.set_word(at, 0);
        }
        if let Some(alloc) = self.alloc.as_mut() {
            let nodes = &mut self.nodes;
            alloc.release(id, &mut |i| {
                if let Some(node) = nodes.remove(&i) {
                    io.destroy(i, node);
                }
            });
        }
        0
    }

    /// Unlink `id` from the pending list, when its count allows it, and release it under tag 1.
    fn leave_pending(&mut self, id: u32, io: &mut dyn RegionIo) -> bool {
        let unlinked = self.pending.unlink(&mut self.nodes, REGION_PENDING_LINK, id);
        self.release(id, 1, io);
        unlinked
    }

    /// `FUN_0082D3B0` (the table's slot `+0x2C`): while nothing is in flight, take the pending list's head. A node with
    /// `+0x4C` or `+0x4D` set is dropped and the next one looked at; the first other one goes in flight, is held under
    /// tag 7, its read is queued, and it leaves the pending list.
    pub fn pump(&mut self, io: &mut dyn RegionIo) {
        if self.in_flight != 0 {
            return;
        }
        let mut at = 0;
        while let Some(&id) = self.pending.nodes.get(at) {
            let Some(node) = self.nodes.get_mut(&id) else { return };
            if node.0[REGION_DONE] == 0 && node.0[REGION_DROPPED] == 0 {
                self.in_flight = id;
                node.hold(7);
                io.read(id, node, &mut self.in_flight);
                if self.in_flight != 0 {
                    self.leave_pending(self.in_flight, io);
                }
                return;
            }
            if !self.leave_pending(id, io) {
                at += 1;
            }
        }
    }

    /// `FUN_0082D500` (the table's slot `+0x0C`): the read in flight is done: set its `+0x4C`, release it under tag
    /// `0x10`, clear `+0x50` and pump. With nothing in flight the exe faults; nothing is done here.
    pub fn complete(&mut self, io: &mut dyn RegionIo) {
        let id = self.in_flight;
        let Some(node) = self.nodes.get_mut(&id) else { return };
        node.0[REGION_DONE] = 1;
        self.release(id, 0x10, io);
        self.in_flight = 0;
        self.pump(io);
    }
}

/// One entry of the table.
#[derive(Clone, Copy, Debug, Default)]
struct Entry {
    path_hash: u32,
    handle: u32,
    alias_hash: u32,
}

/// The stream file table (`[0x011763F4]`) with the files its handles name.
#[derive(Debug, Default)]
pub struct StreamTable {
    entries: [Entry; TABLE_ENTRIES],
    count: u8,
    files: Vec<Option<Arc<StreamFile>>>,
    free: Vec<u32>,
    game_dir: Option<PathBuf>,
    worker: Arc<Mutex<StreamWorker>>,
}

impl StreamTable {
    /// The game folder relative paths resolve against (the process's working directory in retail).
    pub fn set_game_dir(&mut self, dir: PathBuf) {
        self.game_dir = Some(dir);
    }

    /// Entries in use.
    pub fn count(&self) -> usize {
        usize::from(self.count)
    }

    /// The shared worker, for the engine's tick.
    pub fn worker(&self) -> &Arc<Mutex<StreamWorker>> {
        &self.worker
    }

    /// `0x035F0000`: open `path` under `alias`, or return the handle of the entry that has both.
    pub fn open(&mut self, path: &str, alias: &str) -> Result<u32, StreamError> {
        let (ph, ah) = (pandemic_hash_m2(path), pandemic_hash_m2(alias));
        if self.count >= TABLE_ENTRIES as u8 {
            return Err(StreamError::TableFull { path: path.to_string(), alias: alias.to_string() });
        }
        if let Some(e) = self.entries.iter().find(|e| e.path_hash == ph && e.alias_hash == ah) {
            return Ok(e.handle);
        }
        let slot = self
            .entries
            .iter()
            .position(|e| e.path_hash == 0)
            .expect("fewer than six entries are in use, so one is empty");
        let handle = self.open_file(path, alias)?;
        self.entries[slot] = Entry { path_hash: ph, handle, alias_hash: ah };
        self.count += 1;
        Ok(handle)
    }

    /// `0x02D70000`: the handle of the entry whose path hash or alias hash is `m2(name)`; a name no
    /// entry has is opened as its own path and alias. `None` when the table is full (the exe returns
    /// −1 and the wave is not created).
    pub fn wave_open(&mut self, name: &str) -> Result<Option<Arc<StreamFile>>, StreamError> {
        let h = pandemic_hash_m2(name);
        let handle = match self.entries.iter().find(|e| e.alias_hash == h || e.path_hash == h) {
            Some(e) => e.handle,
            None => match self.open(name, name) {
                Ok(handle) => handle,
                Err(StreamError::TableFull { .. }) => return Ok(None),
                Err(e) => return Err(e),
            },
        };
        Ok(Some(self.file(handle)))
    }

    /// `Sound.CloseStreamFile(name)`: the entry whose path or alias hash is `m2(name)` is cleared and
    /// its file closed. False when no entry matches.
    pub fn close(&mut self, name: &str) -> bool {
        let h = pandemic_hash_m2(name);
        let Some(i) = self.entries.iter().position(|e| e.path_hash == h || e.alias_hash == h) else { return false };
        self.release_slot(self.entries[i].handle);
        self.entries[i] = Entry::default();
        self.count -= 1;
        true
    }

    /// `FUN_00827460`: the slot of `handle` (its [`HANDLE_FLAG`] bit dropped) is closed and goes on top of the free-slot
    /// stack, which the next opened file takes first. The exe closes the slot's two OS handles with `CloseHandle`; here
    /// dropping the table's reference to the file closes it.
    pub fn release_slot(&mut self, handle: u32) {
        let slot = handle & !HANDLE_FLAG;
        if let Some(file) = self.files.get_mut(slot as usize) {
            *file = None;
        }
        self.free.push(slot);
    }

    /// The file a handle names.
    pub fn file(&self, handle: u32) -> Arc<StreamFile> {
        self.files
            .get((handle & !HANDLE_FLAG) as usize)
            .and_then(Clone::clone)
            .unwrap_or_else(|| panic!("stream handle 0x{handle:08X} names no open file"))
    }

    /// `FUN_00827340`: open the file and hand out its slot as `slot | 0x80000000`.
    fn open_file(&mut self, path: &str, alias: &str) -> Result<u32, StreamError> {
        let normalized = normalize(path);
        if normalized.len() > PATH_LIMIT {
            return Err(StreamError::TooLong { path: path.to_string(), alias: alias.to_string() });
        }
        let Some(dir) = self.game_dir.as_deref() else {
            return Err(StreamError::NoGameDir { path: path.to_string(), alias: alias.to_string() });
        };
        let resolved = resolve(dir, &normalized)
            .map_err(|r| match r {
                Resolve::Drive => StreamError::Drive { path: path.to_string(), alias: alias.to_string() },
                Resolve::Missing(at) => {
                    StreamError::Missing { path: path.to_string(), alias: alias.to_string(), resolved: at.display().to_string() }
                }
            })?;
        let file = File::open(&resolved).map_err(|e| StreamError::Io {
            path: path.to_string(),
            alias: alias.to_string(),
            resolved: resolved.display().to_string(),
            error: e.to_string(),
        })?;
        let slot = match self.free.pop() {
            Some(s) => s,
            None => {
                self.files.push(None);
                (self.files.len() - 1) as u32
            }
        };
        self.files[slot as usize] = Some(Arc::new(StreamFile { path: resolved, file: Mutex::new(file) }));
        Ok(slot | HANDLE_FLAG)
    }
}

enum Resolve {
    Drive,
    Missing(PathBuf),
}

/// Windows resolves a relative path component by component without regard to case, skipping `.` and
/// stepping out at `..`; a leading `\` is the root of the current drive.
fn resolve(game_dir: &Path, normalized: &str) -> Result<PathBuf, Resolve> {
    let mut cur = if normalized.starts_with('\\') { PathBuf::from("/") } else { game_dir.to_path_buf() };
    let floor = cur.components().count();
    let mut parts = normalized.split('\\').filter(|c| !c.is_empty()).peekable();
    if parts.peek().is_some_and(|c| c.as_bytes().get(1) == Some(&b':')) {
        return Err(Resolve::Drive);
    }
    for part in parts {
        match part {
            "." => {}
            ".." => {
                if cur.components().count() > floor {
                    cur.pop();
                }
            }
            name => {
                let exact = cur.join(name);
                if exact.exists() {
                    cur = exact;
                    continue;
                }
                let found = std::fs::read_dir(&cur).ok().and_then(|d| {
                    d.filter_map(Result::ok).map(|e| e.file_name()).find(|n| n.to_string_lossy().eq_ignore_ascii_case(name))
                });
                match found {
                    Some(n) => cur.push(n),
                    None => {
                        cur.push(name);
                        return Err(Resolve::Missing(cur));
                    }
                }
            }
        }
    }
    if cur.is_file() {
        Ok(cur)
    } else {
        Err(Resolve::Missing(cur))
    }
}

/// One read-ahead chunk of a streamed wave.
struct Chunk {
    slot: Slot,
    samples: Option<Vec<i16>>,
}

/// A streamed wave's samples, read from its `.pws` in chunks and decoded block by block.
pub struct StreamedPcm {
    worker: Arc<Mutex<StreamWorker>>,
    file: Arc<StreamFile>,
    /// The clip's first byte in the file (record `+0x20`).
    base: u64,
    /// The clip's bytes in the file (record `+0x0C`).
    size: u64,
    channels: usize,
    /// The clip's frames: its decoded PCM16 byte count (record `+0x10`) over `2 × channels`.
    frames: u64,
    chunks: BTreeMap<u64, Chunk>,
    /// The chunk in play.
    current: u64,
}

impl std::fmt::Debug for StreamedPcm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "StreamedPcm {{ {} at {} + {}, {} frames }}", self.file.path.display(), self.base, self.size, self.frames)
    }
}

impl StreamedPcm {
    /// The wave of the clip at `base`..`base + size` in `file`, `length` decoded PCM16 bytes long. The
    /// head chunk and the one after it are requested now, as the wave's creation asks for its first
    /// data.
    pub fn new(
        table: &StreamTable,
        file: Arc<StreamFile>,
        base: u64,
        size: u64,
        channels: usize,
        length: u64,
    ) -> Result<StreamedPcm, String> {
        let block = block_bytes(channels)?;
        if size % block != 0 {
            return Err(format!("{}: {size} bytes at {base} are not whole {block}-byte blocks", file.path.display()));
        }
        let decoded = size / block * ima::BLOCK_FRAMES as u64;
        let frames = (length / (2 * channels as u64)).min(decoded);
        let mut s = StreamedPcm { worker: table.worker.clone(), file, base, size, channels, frames, chunks: BTreeMap::new(), current: 0 };
        s.request(0);
        s.request(1);
        Ok(s)
    }

    /// The clip's frames.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn block(&self) -> u64 {
        block_bytes(self.channels).expect("the channel count was checked at construction")
    }

    /// Bytes in a full chunk: [`WAVE_READ`] rounded down to whole blocks (`FUN_0083AB00`).
    fn chunk_bytes(&self) -> u64 {
        WAVE_READ / self.block() * self.block()
    }

    fn frames_per_chunk(&self) -> u64 {
        self.chunk_bytes() / self.block() * ima::BLOCK_FRAMES as u64
    }

    fn chunk_count(&self) -> u64 {
        self.size.div_ceil(self.chunk_bytes())
    }

    /// The chunks held, as clip byte offsets: the head, the chunk in play, the one after.
    pub fn held(&self) -> Vec<u64> {
        self.chunks.keys().map(|c| c * self.chunk_bytes()).collect()
    }

    fn request(&mut self, c: u64) {
        if c >= self.chunk_count() || self.chunks.contains_key(&c) {
            return;
        }
        let offset = c * self.chunk_bytes();
        let len = self.chunk_bytes().min(self.size - offset);
        let slot: Slot = Arc::new(Mutex::new(None));
        self.worker
            .lock()
            .expect("the worker's lock is never held across a panic")
            .submit(Request { file: self.file.clone(), offset: self.base + offset, len: len as usize, out: slot.clone() });
        self.chunks.insert(c, Chunk { slot, samples: None });
    }

    /// Hold chunk 0, `c` and `c + 1`, with `c` read and decoded.
    fn load(&mut self, c: u64) {
        self.request(c);
        self.request(c + 1);
        self.chunks.retain(|&k, _| k == 0 || k == c || k == c + 1);
        let chunk = self.chunks.get_mut(&c).unwrap_or_else(|| panic!("chunk {c} is past the clip"));
        if chunk.samples.is_some() {
            return;
        }
        self.worker.lock().expect("the worker's lock is never held across a panic").run_until(&chunk.slot);
        let bytes = chunk
            .slot
            .lock()
            .expect("a request slot's lock is never held across a panic")
            .take()
            .expect("the worker filled the slot")
            .unwrap_or_else(|e| panic!("stream read failed: {e}"));
        let decoded = if self.channels == 1 { ima::decode_mono(&bytes) } else { ima::decode_stereo(&bytes) };
        chunk.samples = Some(decoded.unwrap_or_else(|e| panic!("{}: {e}", self.file.path.display())));
    }

    /// The sample of `frame`'s `channel`; 0 past the data.
    pub fn sample(&mut self, frame: u64, channel: usize) -> i16 {
        let per = self.frames_per_chunk();
        let c = frame / per;
        if c >= self.chunk_count() {
            return 0;
        }
        if c != self.current || self.chunks.get(&c).is_none_or(|k| k.samples.is_none()) {
            self.load(c);
            self.current = c;
        }
        let within = (frame % per) as usize * self.channels + channel;
        self.chunks[&c].samples.as_ref().and_then(|s| s.get(within)).copied().unwrap_or(0)
    }
}

/// The IMA block size of a channel count.
fn block_bytes(channels: usize) -> Result<u64, String> {
    match channels {
        1 => Ok(ima::MONO_BLOCK_SIZE as u64),
        2 => Ok(ima::STEREO_BLOCK_SIZE as u64),
        n => Err(format!("a streamed wave has 1 or 2 channels, not {n}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("mercs2_audio_stream_{tag}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create the scratch folder");
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn table_in(dir: &Path) -> StreamTable {
        let mut t = StreamTable::default();
        t.set_game_dir(dir.to_path_buf());
        t
    }

    fn write(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// Whole IMA blocks of pseudo-random nibbles whose header indices stay inside the step table.
    fn blocks(channels: usize, n: usize, seed: u32) -> Vec<u8> {
        let size = ima::MONO_BLOCK_SIZE * channels;
        let mut x = seed;
        let mut out: Vec<u8> = (0..n * size)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (x >> 24) as u8
            })
            .collect();
        for b in out.chunks_mut(size) {
            b[2] %= 89;
            if channels == 2 {
                b[6] %= 89;
            }
        }
        out
    }

    #[test]
    fn a_path_without_a_separator_goes_behind_the_base_folder() {
        assert_eq!(normalize("music.pws"), ".\\Data\\music.pws");
        assert_eq!(normalize(".\\Data\\Audios\\music.pws"), ".\\Data\\Audios\\music.pws");
        assert_eq!(normalize("DLC/dlc01//.\\Data\\\\Audios/X.PWS"), "DLC\\dlc01\\.\\Data\\Audios\\X.PWS");
    }

    /// The capture's music wave: three reads of 65,520 bytes, each widened to `0x10800` bytes from a
    /// sector boundary (gate G3).
    #[test]
    fn the_capture_reads_widen_to_sectors() {
        let clip = 0x1262_DAF0u64;
        assert_eq!(read_plan(clip, 65_520), (0x1262_D800, 0x10800));
        assert_eq!(read_plan(clip + 982_800, 65_520), (0x1271_D800, 0x10800));
        assert_eq!(read_plan(clip + 1_048_320, 65_520), (0x1272_D800, 0x10800));
        assert_eq!(read_plan(0x800, 0x800), (0x800, 0x800));
    }

    #[test]
    fn the_table_hits_on_both_hashes_fills_the_first_empty_entry_and_stops_at_six() {
        let s = Scratch::new("table");
        for i in 0..8 {
            write(&s.0, &format!("Data/Audios/f{i}.pws"), &[i as u8]);
        }
        let mut t = table_in(&s.0);
        let h0 = t.open(".\\Data\\Audios\\f0.pws", "a0").unwrap();
        assert_eq!(h0, HANDLE_FLAG);
        assert_eq!(t.open(".\\Data\\Audios\\f0.pws", "a0").unwrap(), h0, "both hashes match");
        let h1 = t.open(".\\Data\\Audios\\f0.pws", "other").unwrap();
        assert_ne!(h1, h0, "the same path under another alias is another entry");
        assert_eq!(t.count(), 2);
        for i in 1..5 {
            t.open(&format!(".\\Data\\Audios\\f{i}.pws"), &format!("a{i}")).unwrap();
        }
        assert_eq!(t.count(), 6);
        let full = t.open(".\\Data\\Audios\\f6.pws", "a6").unwrap_err();
        assert!(matches!(full, StreamError::TableFull { .. }), "{full}");
        let full_hit = t.open(".\\Data\\Audios\\f0.pws", "a0").unwrap_err();
        assert!(matches!(full_hit, StreamError::TableFull { .. }), "the count is tested before the scan (0x035F003D)");
    }

    #[test]
    fn closing_frees_the_entry_and_its_slot() {
        let s = Scratch::new("close");
        write(&s.0, "Data/Audios/a.pws", b"a");
        write(&s.0, "Data/Audios/b.pws", b"b");
        let mut t = table_in(&s.0);
        let a = t.open(".\\Data\\Audios\\a.pws", "alias_a").unwrap();
        assert!(t.close("alias_a"), "closed by alias");
        assert!(!t.close("alias_a"));
        assert_eq!(t.count(), 0);
        let b = t.open(".\\Data\\Audios\\b.pws", "alias_b").unwrap();
        assert_eq!(a, b, "the closed file's slot is the next one handed out");
        assert!(t.close(".\\Data\\Audios\\b.pws"), "closed by path");
    }

    #[test]
    fn a_wave_finds_its_stream_by_path_or_alias_and_opens_a_name_no_entry_has_as_its_own() {
        let s = Scratch::new("wave");
        write(&s.0, "Data/Audios/vo_stream.english.pws", b"vo");
        write(&s.0, "Data/vo_other.pws", b"x");
        let mut t = table_in(&s.0);
        let h = t.open(".\\Data\\Audios\\vo_stream.english.pws", "vo_stream.pws").unwrap();
        let by_alias = t.wave_open("vo_stream.pws").unwrap().unwrap();
        assert!(Arc::ptr_eq(&by_alias, &t.file(h)));
        let by_path = t.wave_open(".\\Data\\Audios\\vo_stream.english.pws").unwrap().unwrap();
        assert!(Arc::ptr_eq(&by_path, &by_alias));
        // A name with no entry is opened as path and alias: no separator, so behind `.\Data\`.
        let own = t.wave_open("vo_other.pws").unwrap().unwrap();
        assert_eq!(own.path().file_name().unwrap(), "vo_other.pws");
        assert_eq!(t.count(), 2);
    }

    #[test]
    fn a_missing_file_is_an_error_naming_the_file_and_the_alias() {
        let s = Scratch::new("missing");
        let mut t = table_in(&s.0);
        let e = t.open(".\\Data\\Audios\\vo_stream.french.pws", "vo_stream.pws").unwrap_err();
        let text = e.to_string();
        assert!(matches!(e, StreamError::Missing { .. }));
        assert!(text.contains("vo_stream.french.pws") && text.contains("alias \"vo_stream.pws\""), "{text}");
        assert_eq!(t.count(), 0, "no entry is made for a file that did not open");
        let mut bare = StreamTable::default();
        assert!(matches!(bare.open("x.pws", "x").unwrap_err(), StreamError::NoGameDir { .. }));
    }

    #[test]
    fn paths_resolve_without_regard_to_case() {
        let s = Scratch::new("case");
        write(&s.0, "DATA/audios/Music.PWS", b"m");
        let mut t = table_in(&s.0);
        t.open(".\\Data\\Audios\\music.pws", "music.pws").expect("a case-insensitive match");
    }

    #[test]
    fn the_worker_serves_the_head_first() {
        let s = Scratch::new("order");
        write(&s.0, "Data/f.pws", &(0..=255u8).cycle().take(10_000).collect::<Vec<_>>());
        let mut t = table_in(&s.0);
        let handle = t.open("f.pws", "f").unwrap();
        let file = t.file(handle);
        let (a, b): (Slot, Slot) = (Arc::default(), Arc::default());
        let mut w = t.worker.lock().unwrap();
        w.submit(Request { file: file.clone(), offset: 5000, len: 4, out: a.clone() });
        w.submit(Request { file: file.clone(), offset: 3, len: 2, out: b.clone() });
        assert_eq!(w.queued(), 2);
        assert!(w.serve_head());
        assert!(a.lock().unwrap().is_some() && b.lock().unwrap().is_none(), "the first request first");
        w.run_until(&b);
        assert_eq!(a.lock().unwrap().as_ref().unwrap().as_ref().unwrap(), &[136, 137, 138, 139]);
        assert_eq!(b.lock().unwrap().as_ref().unwrap().as_ref().unwrap(), &[3, 4]);
        assert_eq!(w.queued(), 0);
    }

    /// A streamed clip decodes to what the block decoder makes of its bytes, across chunk boundaries,
    /// and holds the head, the chunk in play and the next.
    #[test]
    fn a_streamed_clip_decodes_like_its_blocks_and_holds_three_chunks() {
        for channels in [1usize, 2] {
            let s = Scratch::new(&format!("pcm{channels}"));
            let blk = ima::MONO_BLOCK_SIZE * channels;
            let per_chunk = 65_520 / blk;
            let n = per_chunk * 17 + 5;
            let clip = blocks(channels, n, 7 + channels as u32);
            let lead = 0x2F0usize;
            let mut file = vec![0xEEu8; lead];
            file.extend_from_slice(&clip);
            file.extend_from_slice(&[0xEE; 100]);
            write(&s.0, "Data/Audios/c.pws", &file);
            let mut t = table_in(&s.0);
            let handle = t.open(".\\Data\\Audios\\c.pws", "c").unwrap();
            let f = t.file(handle);
            let want = if channels == 1 { ima::decode_mono(&clip) } else { ima::decode_stereo(&clip) }.unwrap();
            let length = (want.len() * 2 - 100) as u64;
            let mut p = StreamedPcm::new(&t, f, lead as u64, clip.len() as u64, channels, length).unwrap();
            assert_eq!(p.frames(), length / (2 * channels as u64));
            assert_eq!(p.held(), [0, 65_520], "the wave asks for its head and the chunk after it");
            let per = per_chunk * ima::BLOCK_FRAMES;
            for frame in [0usize, 1, per - 1, per, per * 3 + 17, per * 15] {
                for c in 0..channels {
                    assert_eq!(p.sample(frame as u64, c), want[frame * channels + c], "frame {frame} channel {c}");
                }
            }
            assert_eq!(p.held(), [0, 982_800, 1_048_320], "chunks 0, 15 and 16 of the capture's wave");
            let frame = per * 16 + 63;
            for c in 0..channels {
                assert_eq!(p.sample(frame as u64, c), want[frame * channels + c]);
            }
            let last = (n * ima::BLOCK_FRAMES - 1) as u64;
            assert_eq!(p.sample(last, 0), want[last as usize * channels]);
            assert_eq!(p.held(), [0, 1_113_840], "the last chunk has none after it");
            assert_eq!(p.sample(last + 1, 0), 0, "past the data");
            assert_eq!(p.sample(0, 0), want[0], "back at the head after a wrap");
        }
    }
}

/// `FUN_00827460` against the exe's bytes (`tests/fn_vectors/00827460.vec`): the slot goes back on the free stack.
#[cfg(test)]
mod fn_vectors_r2_stream {
    use super::*;
    use mercs2_formats::fn_vectors::{End, Vectors};

    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The exe's free-slot stack is an array filled downwards: its top is the word at the count, and a slot freed goes to
    /// the word below it. The port's free list is a `Vec` whose last element is the top.
    #[test]
    fn fn_00827460_release_slot() {
        let v = Vectors::parse(include_str!("../tests/fn_vectors/00827460.vec")).expect("vectors file parses");
        assert_eq!(v.header("function"), Some("0x00827460"));
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every row returned");
        let scratch = std::env::temp_dir().join(format!("mercs2_audio_release_{}", std::process::id()));
        std::fs::write(&scratch, b"x").expect("write the scratch file");
        let (mut flagged, mut plain) = (0, 0);
        for c in &v.cases {
            let handle = c.input_u32(0);
            let (table, count, stack) = (&c.inputs[1], word(&c.inputs[2], 0) as usize, &c.inputs[3]);
            let mut t = StreamTable::default();
            for _ in 0..8 {
                let file = File::open(&scratch).expect("open the scratch file");
                t.files.push(Some(Arc::new(StreamFile { path: scratch.clone(), file: Mutex::new(file) })));
            }
            t.free = (count..8).rev().map(|i| word(stack, 4 * i)).collect();
            t.release_slot(handle);
            let slot = (handle & !HANDLE_FLAG) as usize;
            assert!(t.files[slot].is_none(), "case {} the slot's file is closed", c.index);
            assert_eq!(t.files.iter().filter(|f| f.is_none()).count(), 1, "case {} only that slot", c.index);
            // The exe's stack after the call, read from its top.
            let (count_out, stack_out) = (word(&c.outputs[0], 0) as usize, &c.outputs[1]);
            assert_eq!(count_out, count - 1, "case {} count", c.index);
            let exe_free: Vec<u32> = (count_out..8).rev().map(|i| word(stack_out, 4 * i)).collect();
            assert_eq!(t.free, exe_free, "case {} free stack", c.index);
            // The two handles the exe closes are the slot's two table words, the first one first.
            let b = &c.outputs[2];
            assert_eq!(word(b, 0), 2, "case {} closes two handles", c.index);
            let first = (word(b, 12), word(b, 12 + 12));
            assert_eq!(first, (word(table, 8 * slot), word(table, 8 * slot + 4)), "case {} handles closed", c.index);
            if handle & HANDLE_FLAG != 0 {
                flagged += 1;
            } else {
                plain += 1;
            }
        }
        let _ = std::fs::remove_file(&scratch);
        assert!(flagged > 0 && plain > 0, "{flagged} with the handle flag, {plain} without");
    }
}
