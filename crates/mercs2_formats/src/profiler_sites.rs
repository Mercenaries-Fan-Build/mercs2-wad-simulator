//! The code sites the profiler ASI (`shipments/mercs2-profiler`) detours or reads, found in the game image
//! without per-build addresses. Every site resolves exactly once or resolution fails, naming each site's
//! match count. Byte signatures over `.text`, in the form of [`crate::lua_sites::Pattern`]: `call rel32`
//! targets and absolute addresses are `??`. Roles, from the disassembly of `mercs2_unpacked.exe`:
//!
//! | site | VA (unpacked) | what it is |
//! |---|---|---|
//! | [`Site::RunFrame`] | `0x00630EF0` | `void __cdecl (void)`: one frame. `WinMain` (`FUN_00631670`) calls it once per loop; it brackets the frame with `QueryPerformanceCounter`, runs the master tick (`FUN_004C14F0`), RenderFrame (view vtable `+0x14`), the frame cap (`FUN_004F59A0`) and Submit/Present (view vtable `+0x10`) |
//! | [`Site::BindDevice`] | `0x00749060` | the renderer's device bind (`FUN_00749060`, `this` in `EDI`): `[this+0x2D24] = IDirect3D9 global`; `[this+0x2D28] = RenderSystem ? [RenderSystem + 0x5BC] : 0`. Read, not detoured: its operands name the RenderSystem global ([`ProfilerSites::render_system`]) and the device's offset in it |
//! | [`Site::JobRegister`] | `0x0084B230` | the Pimp job system registering the jobtype `0xEC7AA7F0` (handler `0x0084B200`): `i = count; cpu0.handlers[i] = {fn, hash}; cpu1.handlers[i] = {fn, hash}; count = i + 1`. Read, not detoured: its operands name the jobtype count global and the two per-CPU handler tables ([`ProfilerSites::jobs`]) |
//! | [`Site::JobWait`] | `0x008765C0` | `void __cdecl (int fence[2])`: wait until `fence[0] == fence[1]`, running jobs from the calling thread's CPU queues meanwhile (`cpu = TLS+8`, control block `cpu*300`). Its prologue jumps through a SecuROM island back into the body at `0x008765CF`; every caller enters at the prologue. Its control-block operand must be [`JobTables::handlers`]`[0] - JOB_HANDLERS_AT` |
//! | [`Site::CellsChangeRing`] | `0x00735AEF` | The jobtype-`0xECAED415` change-list append (inside `FUN_00735640`): `ring[counter++] = (entity_id, old_new, extra[0], extra[1])`. Read, not detoured: its operands name the ring counter global and the ring base ([`ProfilerSites::cells_change`]), which the profiler reads before and after each `0xECAED415` invocation to count the changes it produced |
//! | [`Site::PacketProducer`] | `0x008546A0` | The render packet producer (`FUN_008546A0`): `if (count == 0x2000) return;`, then fills packet `count` of the frame's buffer (stride `0x58`) and adds to `count` at `+0x236`. A frame's packets past the cap are dropped. Read, not detoured: its operands name the packet count global and the cap ([`ProfilerSites::frame_stores`]) |
//! | [`Site::PacketFrameEnd`] | `0x00854B38` | The frame's packet hand-off (`FUN_00854B38`, which hashes `"PgPrimitive::Sort()"`): sorts and submits the frame's packets, then tail-jumps to the begin-frame at `+0x8D9`. Read, not detoured: it must read the producer's count, and its jump names the begin-frame |
//! | [`Site::FrameBegin`] | `0x00853FBD` | Inside the begin-frame `FUN_00853E00` (`+0x1BD`), `void __cdecl (void)`: flips the frame's buffers and zeroes the packet count, the display-list cursor (dwords) and the constant sidecar's cursor (bytes); `+0x64C` resets the world-matrix counter to 2. Its function is detoured: at its entry every counter still holds the finished frame's total ([`FrameStores::begin`]) |
//! | [`Site::StoreAlloc`] | `0x00853CEE` | The frame stores' allocator (`FUN_00853C70`), per buffer parity: the display list (`0x50000` bytes) and the constant sidecar (`0x20000` bytes). Read, not detoured: its immediates are the two capacities |
//! | [`Site::MatrixIndex`] | `0x00477E20` | A world-matrix push (`FUN_00477E20`): `i = counter++`, the entry at `(parity · 0x1400 + i) · 0x40`. Read, not detoured: it must use the counter the begin-frame resets, and its multiplier is the table's capacity per parity |
//! | [`Site::SqrtF32`] | `0x00401740` | `float __cdecl (float)` returning in `ST0` (`FUN_00401740`): `push ebp; mov ebp,esp; and esp,-8; fld dword [ebp+8]; fsqrt; mov esp,ebp; pop ebp; ret`. `fsqrt` rounds to the calling thread's x87 precision control. It writes no general-purpose or XMM register |
//! | [`Site::CopyVec3`] | `0x00401780` | three floats from `[ECX]` to `[EAX]` (`FUN_00401780`), each `fld dword [ecx+k]; fstp dword [eax+k]` in order `k = 0, 4, 8`, then `ret`. Through the x87 stack, so a signaling NaN arrives quieted. It writes no general-purpose or XMM register |
//! | [`Site::FxStep`] | `0x00876840` | the FX physics per-particle step (`FUN_00876840`), called once per live particle by `FUN_00877F10` with `ECX` = the per-CPU scratch and five stack arguments (particle, instance, emitter definition, `dt`, curve table) that the caller pops. Its prologue is matched |
//! | [`Site::FxManagerInit`] | `0x00489CD0` | the FX manager's initialiser: it zeroes the manager's fields, stores its vtable at the manager, and returns the manager's address (`mov eax, imm32; ret`). Read, not detoured: its operands name the manager and its live-particle count at `+0x2C` ([`ProfilerSites::fx_live_count`]) |
//! | [`Site::ThreadAttach`] | `0x004132A0` | `void __cdecl (void)`: gives the calling thread its own Havok thread memory. It allocates and constructs an `hkThreadMemory` on the memory manager, attaches it (`0x00891080`: `TlsSetValue` of the arena index, then `0x0088DE80`: a monitor buffer from the arena, `TlsSetValue` of the monitor index), and gives the arena a 256 KB stack area. The game calls it on the main thread only. Called by the profiler on each of its job workers; the arena and monitor TLS-index globals are read out of it and its two callees ([`ProfilerSites::thread_memory`]) |
//! | [`Site::RayJobsArm`] | `0x00408C11` | Inside the ray-cast submit (`FUN_00408AD0`, manager in `EDI`): prepares the two per-ray hit tables (`+0x32060`, then `+0x54060`), then sets the ray jobs' completion counter (`+0x5C8B0`) to 0 and its expected count (`+0x5C8B4`) to the ray count (`+0x20008`). Read, not detoured: its operands name those offsets ([`ProfilerSites::ray_jobs`]) |
//! | [`Site::PoseJob`] | `0x0046A320` | A jobtype handler, `void __cdecl (int i)`: calls `objects[i]->vtbl[+0x24](&records[i], &outputs[i])` with 16-byte records and 32-byte outputs. Read, not detoured: its operands name the three arrays ([`ProfilerSites::pose_job`]) |
//!
//! Nothing that writes the display list, the sidecar or the matrix table checks its capacity
//! (`docs/reverse_engineer/render_frame_stores.md`).
//!
//! The Pimp per-CPU control block (`0x019F9040` in `mercs2_unpacked.exe`, stride 300) is `+0x00` busy flag,
//! `+0x04` high-priority queue, `+0x08` low-priority queue, `+0x0C` the handler table: [`JOB_SLOTS`] entries of
//! `{handler, jobtype hash}`. The job loops call `handler(job arg)` as `cdecl` with one argument
//! (`push arg; call [cpu*300 + 0x19F904C + type*8]`, `add esp, 4` after).

use crate::exe_image::Image;
use crate::lua_sites::Pattern;

/// The resolved sites, in table order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Site {
    RunFrame,
    BindDevice,
    JobRegister,
    JobWait,
    CellsChangeRing,
    PacketProducer,
    PacketFrameEnd,
    FrameBegin,
    StoreAlloc,
    MatrixIndex,
    SqrtF32,
    CopyVec3,
    FxStep,
    FxManagerInit,
    ThreadAttach,
    RayJobsArm,
    PoseJob,
}

/// The Pimp per-CPU control block's size.
pub const JOB_BLOCK_STRIDE: u32 = 300;
/// The handler table's offset in a control block.
pub const JOB_HANDLERS_AT: u32 = 0x0c;
/// Entries in a handler table: what is left of a control block after its three header words.
pub const JOB_SLOTS: u32 = (JOB_BLOCK_STRIDE - JOB_HANDLERS_AT) / 8;
/// The jobtype [`Site::JobRegister`] registers.
const JOB_REGISTER_HASH: u32 = 0xec7a_a7f0;
/// Offsets in the [`Site::JobRegister`] pattern of the count global (read, then written back), of each
/// handler table's `{handler, hash}` stores, and of the hash immediate.
const JOB_COUNT_AT: usize = 2;
const JOB_CPU0_HANDLER_AT: usize = 14;
const JOB_HASH_AT: usize = 19;
const JOB_CPU0_HASH_AT: usize = 26;
const JOB_CPU1_HANDLER_AT: usize = 33;
const JOB_CPU1_HASH_AT: usize = 40;
const JOB_COUNT_STORE_AT: usize = 58;
/// Offset in the [`Site::JobWait`] pattern of the control block's busy-flag `disp32`
/// (`mov dword [eax + disp32], 1` after `imul eax, eax, 300`).
const JOB_WAIT_BLOCK_AT: usize = 31;
/// Offsets in the [`Site::CellsChangeRing`] pattern of the counter global (read, then written back) and of
/// the ring base (`add eax, ring`).
const CELLS_COUNTER_AT: usize = 1;
const CELLS_RING_AT: usize = 23;
const CELLS_COUNTER_STORE_AT: usize = 54;
/// Offsets in the [`Site::PacketProducer`] pattern of the count global (`mov ecx, [count]`) and of the cap
/// (`cmp ecx, imm32`), and the offset from the site of its `add [count], ebx` (`01 1d disp32`).
const PACKET_COUNT_AT: usize = 2;
const PACKET_CAP_AT: usize = 8;
const PACKET_COUNT_ADD_AT: usize = 0x236;
/// Offset in the [`Site::PacketFrameEnd`] pattern of the count global (`mov ebx, [count]`), and the
/// offset from the site of its transfer to the begin-frame (`e9 rel32` or `e8 rel32`).
const FRAME_END_COUNT_AT: usize = 3;
const FRAME_END_BEGIN_CALL_AT: usize = 0x8D9;
/// The [`Site::FrameBegin`] site's offset in its function, and offsets in its pattern of the packet count,
/// the display-list cursor and the sidecar cursor (each `mov [global], esi`). The matrix counter's reset
/// (`66 c7 05 disp32 02 00`) sits at `+0x64C` in the function.
const BEGIN_SITE_IN_FUNCTION: u32 = 0x1BD;
const BEGIN_PACKETS_AT: usize = 2;
const BEGIN_LIST_AT: usize = 15;
const BEGIN_SIDECAR_AT: usize = 21;
/// Offsets in the [`Site::FrameBegin`] pattern of the parity global (`mov [parity], ebx`) and the
/// display-list base pointer (`mov [list base], ecx`), both written after the counters are zeroed.
const BEGIN_PARITY_AT: usize = 36;
const BEGIN_LIST_BASE_AT: usize = 42;
const BEGIN_MATRIX_RESET_IN_FUNCTION: u32 = 0x64C;
/// The begin-frame's `mov [sidecar base], eax` (`a3 moffs32`), from the function's start.
const BEGIN_SIDECAR_BASE_IN_FUNCTION: u32 = 0x10D;
/// From the [`Site::PacketProducer`] site: its `mov ebp, [parity]` (`8b 2d disp32`), its
/// `imul eax, eax, stride` (`6b c0 imm8`) and its `add eax, packet array` (`05 imm32`). A packet's address is
/// `array + (parity · cap + index) · stride`.
const PACKET_PARITY_AT: usize = 0x4D;
const PACKET_STRIDE_AT: usize = 0x5E;
const PACKET_ARRAY_AT: usize = 0x61;
/// Offsets in the [`Site::PacketProducer`] pattern of the class global (`cmp byte [class], 0`), and from the site
/// of the producer's reads of the program global (`movzx edx, word [program]`, `0f b7 15 disp32`, stored at packet
/// `+0x40`) and of the class global again (`mov dl, [class]`, `8a 15 disp32`, stored at `+0x44`).
const PACKET_CLASS_AT: usize = 26;
const PACKET_PROGRAM_READ_AT: usize = 0xEF;
const PACKET_CLASS_READ_AT: usize = 0x104;
/// Offsets in the [`Site::StoreAlloc`] pattern of the display list's size (`mov eax, imm32`, then
/// `push imm32` on the second allocation path) and of the sidecar's.
const ALLOC_LIST_AT: [usize; 2] = [1, 24];
const ALLOC_SIDECAR_AT: [usize; 2] = [113, 136];
/// Offsets in the [`Site::MatrixIndex`] pattern of the counter (read `mov ax, [moffs]`, then written back
/// `mov [moffs], ax`) and of the per-parity capacity (`imul eax, eax, imm32`).
const MATRIX_COUNTER_AT: usize = 21;
const MATRIX_COUNTER_STORE_AT: usize = 35;
const MATRIX_PARITY_AT: usize = 40;
const MATRIX_CAP_AT: usize = 46;
/// Offset in the [`Site::MatrixIndex`] pattern of the table's base (`add eax, imm32`); an entry is
/// `base + (parity · cap + index) · 0x40`.
const MATRIX_BASE_AT: usize = 69;

/// The frame's render stores, from [`Site::PacketProducer`], [`Site::PacketFrameEnd`], [`Site::FrameBegin`],
/// [`Site::StoreAlloc`] and [`Site::MatrixIndex`]: each counter's address and its capacity. At the entry of
/// [`FrameStores::begin`] every counter holds the finished frame's total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameStores {
    /// The begin-frame function (`void __cdecl (void)`).
    pub begin: u32,
    /// The packet count; the producer drops every packet once it reaches `packet_cap`.
    pub packets: u32,
    pub packet_cap: u32,
    /// The display-list cursor, in dwords, and the list's size in bytes.
    pub list_dwords: u32,
    pub list_bytes: u32,
    /// The constant sidecar's cursor and size, in bytes.
    pub sidecar_bytes_used: u32,
    pub sidecar_bytes: u32,
    /// The world-matrix counter (`u16`, reset to 2) and the table's entries per parity.
    pub matrices: u32,
    pub matrix_cap: u32,
    /// The buffer parity global (0 or 1): which half of the packet array and matrix table the frame fills.
    pub parity: u32,
    /// The packet array (`packet_cap` per parity) and a packet's size.
    pub packet_array: u32,
    pub packet_bytes: u32,
    /// The world-matrix table (`matrix_cap` 4×4 `f32` entries per parity).
    pub matrix_table: u32,
    /// The globals holding the frame's display-list and constant-sidecar base pointers.
    pub list_base: u32,
    pub sidecar_base: u32,
    /// The globals the producer copies into each packet: the draw's program (`u16`, packet `+0x40`) and its class
    /// (`u8`, packet `+0x44`; the producer then rewrites some classes, so a packet can show another).
    pub draw_program: u32,
    pub draw_class: u32,
}

/// Jobtype `0xECAED415`'s change-list ring, from [`Site::CellsChangeRing`]: a `u32` counter and the ring base.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellsChangeRing {
    /// The address of the counter global (how many entries the ring currently holds).
    pub counter: u32,
    /// The address of the ring: `[counter]` entries of 16 bytes each at the base.
    pub ring: u32,
}

impl CellsChangeRing {
    /// A ring entry's size in bytes (`shl eax, 4` before indexing).
    pub const ENTRY_BYTES: usize = 16;

    /// The `CRITICAL_SECTION` every writer of the ring enters around its push: the counter is the lock
    /// object's `+0x18` and the entries start at `+0x20` (the consumer `FUN_00518890` reads the counter as
    /// `[obj + 0x18]` with `obj = &DAT_00DD4770`, the object `FUN_00735840` and `FUN_00518830` push
    /// before `EnterCriticalSection`).
    pub fn critical_section(&self) -> u32 {
        self.counter - 0x18
    }
}

/// The Pimp job system's registry, from [`Site::JobRegister`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JobTables {
    /// The address of the jobtype count global: jobtypes `0..[count]` are registered.
    pub count: u32,
    /// The address of each CPU's handler table (`{handler, hash}` × [`JOB_SLOTS`]).
    pub handlers: [u32; 2],
}

/// The `IDirect3DDevice9*` field of the RenderSystem object (`mov eax, [eax+0x5bc]` in [`Site::BindDevice`]).
pub const RENDER_SYSTEM_DEVICE: u32 = 0x5bc;
/// Offset in the [`Site::BindDevice`] pattern of the `IDirect3D9` global's address (`mov eax, [moffs32]`).
const BIND_D3D_GLOBAL_AT: usize = 24;
/// Offset in the [`Site::BindDevice`] pattern of the RenderSystem global's address (`mov eax, [moffs32]`).
const BIND_RENDER_SYSTEM_AT: usize = 35;
/// Offset in the [`Site::BindDevice`] pattern of the device field's `disp32` (`mov eax, [eax+disp32]`).
const BIND_DEVICE_FIELD_AT: usize = 45;

impl Site {
    pub const ALL: [Site; 17] = [
        Site::RunFrame,
        Site::BindDevice,
        Site::JobRegister,
        Site::JobWait,
        Site::CellsChangeRing,
        Site::PacketProducer,
        Site::PacketFrameEnd,
        Site::FrameBegin,
        Site::StoreAlloc,
        Site::MatrixIndex,
        Site::SqrtF32,
        Site::CopyVec3,
        Site::FxStep,
        Site::FxManagerInit,
        Site::ThreadAttach,
        Site::RayJobsArm,
        Site::PoseJob,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Site::RunFrame => "RunFrame",
            Site::BindDevice => "BindDevice",
            Site::JobRegister => "JobRegister",
            Site::JobWait => "JobWait",
            Site::CellsChangeRing => "CellsChangeRing",
            Site::PacketProducer => "PacketProducer",
            Site::PacketFrameEnd => "PacketFrameEnd",
            Site::FrameBegin => "FrameBegin",
            Site::StoreAlloc => "StoreAlloc",
            Site::MatrixIndex => "MatrixIndex",
            Site::SqrtF32 => "SqrtF32",
            Site::CopyVec3 => "CopyVec3",
            Site::FxStep => "FxStep",
            Site::FxManagerInit => "FxManagerInit",
            Site::ThreadAttach => "ThreadAttach",
            Site::RayJobsArm => "RayJobsArm",
            Site::PoseJob => "PoseJob",
        }
    }

    /// The byte signature, as space-separated hex with `??` wildcards.
    fn pattern(self) -> &'static str {
        match self {
            // sub esp,0x14; push ebp; mov ebp,[QueryPerformanceCounter]; push edi; lea eax,[esp+0x10];
            // push eax; call ebp; cmp [first-frame state],1; jne +0x25; call <start-up>; mov eax,[settings];
            // movss xmm0,[1.0]; and [eax+0x40],~4; movss [eax+0x3c],xmm0; mov [first-frame state],2;
            // call <dt>; movss xmm1,[dt]
            Site::RunFrame => {
                "83 ec 14 55 8b 2d ?? ?? ?? ?? 57 8d 44 24 10 50 ff d5 83 3d ?? ?? ?? ?? 01 75 25 e8 ?? ?? ?? ?? \
                 a1 ?? ?? ?? ?? f3 0f 10 05 ?? ?? ?? ?? 83 60 40 fb f3 0f 11 40 3c c7 05 ?? ?? ?? ?? 02 00 00 00 \
                 e8 ?? ?? ?? ?? f3 0f 10 0d"
            }
            // push esi; push <critical section>; call [InitializeCriticalSection]; mov esi,[edi+0x2d20];
            // call <...>; mov eax,[IDirect3D9 global]; mov [edi+0x2d24],eax; mov eax,[RenderSystem global];
            // test eax,eax; je +0x0e; mov eax,[eax+0x5bc]; mov [edi+0x2d28],eax; pop esi; ret
            Site::BindDevice => {
                "56 68 ?? ?? ?? ?? ff 15 ?? ?? ?? ?? 8b b7 20 2d 00 00 e8 ?? ?? ?? ?? a1 ?? ?? ?? ?? 89 87 24 2d \
                 00 00 a1 ?? ?? ?? ?? 85 c0 74 0e 8b 80 bc 05 00 00 89 87 28 2d 00 00 5e c3"
            }
            // push ecx; mov eax,[count]; mov ecx,<handler>; mov [eax*8+cpu0 handlers],ecx; mov edx,0xec7aa7f0;
            // mov [eax*8+cpu0 handlers+4],edx; mov [eax*8+cpu1 handlers],ecx; mov [eax*8+cpu1 handlers+4],edx;
            // mov [jobtype id],eax; add eax,1; push <critical section>; mov [count],eax
            Site::JobRegister => {
                "51 a1 ?? ?? ?? ?? b9 ?? ?? ?? ?? 89 0c c5 ?? ?? ?? ?? ba f0 a7 7a ec 89 14 c5 ?? ?? ?? ?? \
                 89 0c c5 ?? ?? ?? ?? 89 14 c5 ?? ?? ?? ?? a3 ?? ?? ?? ?? 83 c0 01 68 ?? ?? ?? ?? a3 ?? ?? ?? ??"
            }
            // push ebp; mov ebp,esp; and esp,-8; sub esp,0x1c; jmp [SecuROM island]; mov ecx,[eax];
            // mov eax,[ecx+8]; mov ecx,[ebp+8]; imul eax,eax,300; mov dword [eax+busy flags],1;
            // mov edx,[ecx]; mov ecx,[ecx+4]
            Site::JobWait => {
                "55 8b ec 83 e4 f8 83 ec 1c ff 25 ?? ?? ?? ?? 8b 08 8b 41 08 8b 4d 08 69 c0 2c 01 00 00 \
                 c7 80 ?? ?? ?? ?? 01 00 00 00 8b 11 8b 49 04"
            }
            // mov eax,[counter]; mov ecx,[esp+0x80]; mov edx,[esp+0x84]; shl eax,4; add eax,ring; mov [eax],ecx;
            // mov ecx,[esp+0x88]; mov [eax+4],edx; mov edx,[esp+0x8c]; mov [eax+8],ecx; mov [eax+0xc],edx;
            // add dword [counter], 1
            Site::CellsChangeRing => {
                "a1 ?? ?? ?? ?? 8b 8c 24 80 00 00 00 8b 94 24 84 00 00 00 c1 e0 04 05 ?? ?? ?? ?? \
                 89 08 8b 8c 24 88 00 00 00 89 50 04 8b 94 24 8c 00 00 00 89 48 08 89 50 0c \
                 83 05 ?? ?? ?? ?? 01"
            }
            // mov ecx,[count]; cmp ecx,0x2000; push esi; mov esi,eax; je <return>; push edi; xor edi,edi;
            // cmp byte [state],0; jne +0x20
            Site::PacketProducer => "8b 0d ?? ?? ?? ?? 81 f9 00 20 00 00 56 8b f0 0f 84 ?? ?? ?? ?? 57 33 ff 80 3d ?? ?? ?? ?? 00 75 20",
            // push ebx; mov ebx,[count]; sete al; xor ecx,ecx; cmp [a],ecx; push esi; sete cl; xor edx,edx;
            // cmp [b],edx; mov [c],eax; sete dl; xor eax,eax; cmp [d],eax; push edi; mov edi,[buffer index];
            // sete al; test ebx,ebx; mov [a],ecx; mov [b],edx; mov [last frame],ebx; mov [d],eax; jg +9
            Site::PacketFrameEnd => {
                "53 8b 1d ?? ?? ?? ?? 0f 94 c0 33 c9 39 0d ?? ?? ?? ?? 56 0f 94 c1 33 d2 39 15 ?? ?? ?? ?? \
                 a3 ?? ?? ?? ?? 0f 94 c2 33 c0 39 05 ?? ?? ?? ?? 57 8b 3d ?? ?? ?? ?? 0f 94 c0 85 db \
                 89 0d ?? ?? ?? ?? 89 15 ?? ?? ?? ?? 89 1d ?? ?? ?? ?? a3 ?? ?? ?? ?? 7f 09"
            }
            // mov [packets],esi; mov word [a],si; mov [list cursor],esi; mov [sidecar cursor],esi;
            // mov word [b],0xc00
            // mov word [b],0xc00; mov [parity],ebx; mov [list base],ecx
            Site::FrameBegin => {
                "89 35 ?? ?? ?? ?? 66 89 35 ?? ?? ?? ?? 89 35 ?? ?? ?? ?? 89 35 ?? ?? ?? ?? 66 c7 05 ?? ?? ?? ?? 00 0c \
                 89 1d ?? ?? ?? ?? 89 0d ?? ?? ?? ??"
            }
            // mov eax,<list size>; call <pool alloc>; mov edi,eax; test edi,edi; jne +0x1a; mov ecx,[heap];
            // push esi; push <list size>; push <heap>; mov al,1; call <heap alloc>; mov edi,eax; push <cs>;
            // call ebx; mov esi,[n]; cmp esi,1; mov [ebp+list slots],edi; jle +0xf; cmp esi,0x20000; jle +7;
            // sar esi,1; cmp esi,1; jg -0xf; push <cs>; call [LeaveCriticalSection]; cmp byte [a],0; je +0x1b;
            // cmp byte [b],0; je +0x12; mov ecx,esi; mov eax,<sidecar size>; call <pool alloc>; mov edi,eax;
            // test edi,edi; jne +0x1a; mov ecx,[heap]; push esi; push <sidecar size>
            Site::StoreAlloc => {
                "b8 ?? ?? ?? ?? e8 ?? ?? ?? ?? 8b f8 85 ff 75 1a 8b 0d ?? ?? ?? ?? 56 68 ?? ?? ?? ?? 68 ?? ?? ?? ?? \
                 b0 01 e8 ?? ?? ?? ?? 8b f8 68 ?? ?? ?? ?? ff d3 8b 35 ?? ?? ?? ?? 83 fe 01 89 bd ?? ?? ?? ?? \
                 7e 0f 81 fe 00 00 02 00 7e 07 d1 fe 83 fe 01 7f f1 68 ?? ?? ?? ?? ff 15 ?? ?? ?? ?? \
                 80 3d ?? ?? ?? ?? 00 74 1b 80 3d ?? ?? ?? ?? 00 74 12 8b ce b8 ?? ?? ?? ?? e8 ?? ?? ?? ?? \
                 8b f8 85 ff 75 1a 8b 0d ?? ?? ?? ?? 56 68 ?? ?? ?? ??"
            }
            // push ebx; push esi; mov esi,ecx; movzx eax,word [esi+0x1c2]; mov cx,[esi+eax*4+0x1c4];
            // mov ax,[counter]; push edi; movzx edi,ax; add ax,1; mov [counter],ax; mov eax,[parity];
            // imul eax,eax,<per parity>; movzx edx,di; add eax,edx; shl eax,6; mov [a],cx; lea ecx,[esi+0x40]
            // (a twin push, `FUN_004A8B70`, has `lea ebx,[esi+0x40]` there)
            Site::MatrixIndex => {
                "53 56 8b f1 0f b7 86 c2 01 00 00 66 8b 8c 86 c4 01 00 00 66 a1 ?? ?? ?? ?? 57 0f b7 f8 \
                 66 05 01 00 66 a3 ?? ?? ?? ?? a1 ?? ?? ?? ?? 69 c0 ?? ?? ?? ?? 0f b7 d7 03 c2 c1 e0 06 \
                 66 89 0d ?? ?? ?? ?? 8d 4e 40 05 ?? ?? ?? ??"
            }
            // push ebp; mov ebp,esp; and esp,-8; fld dword [ebp+8]; fsqrt; mov esp,ebp; pop ebp; ret
            Site::SqrtF32 => "55 8b ec 83 e4 f8 d9 45 08 d9 fa 8b e5 5d c3",
            // fld dword [ecx]; fstp dword [eax]; fld dword [ecx+4]; fstp dword [eax+4]; fld dword [ecx+8];
            // fstp dword [eax+8]; ret
            Site::CopyVec3 => "d9 01 d9 18 d9 41 04 d9 58 04 d9 41 08 d9 58 08 c3",
            // sub esp,0x1d0; fldz; push ebx; fcom [esp+0x1e4]; mov ebx,[esp+0x1d8]; push ebp;
            // mov ebp,[esp+0x1e4]; push esi; mov esi,[esp+0x1f0]; fnstsw ax; push edi; mov [esp+0x68],1;
            // test ah,5; jnp +8; mov [esp+0x68],0; movzx eax,word [ebx+0x28]; shl eax,5; add eax,ecx;
            // mov byte [eax+0x18],1
            Site::FxStep => {
                "81 ec d0 01 00 00 d9 ee 53 d8 94 24 e4 01 00 00 8b 9c 24 d8 01 00 00 55 8b ac 24 e4 01 00 00 \
                 56 8b b4 24 f0 01 00 00 df e0 57 c7 44 24 68 01 00 00 00 f6 c4 05 7b 08 c7 44 24 68 00 00 00 00 \
                 0f b7 43 28 c1 e0 05 03 c1 c6 40 18 01"
            }
            // mov al,[a]; xorps xmm0,xmm0; and al,-4; mov [a],al; or eax,-1; mov [b..],eax x8; xor eax,eax;
            // mov [mgr+0x28],eax; mov [count],eax; mov [mgr],vtable; movss [c],xmm0; movss [d],xmm0;
            // mov [e],mgr; mov eax,mgr; ret
            Site::FxManagerInit => {
                "a0 ?? ?? ?? ?? 0f 57 c0 24 fc a2 ?? ?? ?? ?? 83 c8 ff a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? \
                 a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? a3 ?? ?? ?? ?? 33 c0 a3 ?? ?? ?? ?? \
                 a3 ?? ?? ?? ?? c7 05 ?? ?? ?? ?? ?? ?? ?? ?? f3 0f 11 05 ?? ?? ?? ?? f3 0f 11 05 ?? ?? ?? ?? \
                 c7 05 ?? ?? ?? ?? ?? ?? ?? ?? b8 ?? ?? ?? ?? c3"
            }
            // cmp byte [a],0; push esi; mov esi,0x10; jne +2; xor esi,esi; push 0x10; push 0x330;
            // call [aligned alloc]; add esp,8; test eax,eax; je +0x13; mov ecx,[memory manager]; push esi;
            // push ecx; mov ecx,eax; call <ctor>; mov esi,eax; jmp +2; xor esi,esi; push esi; call <attach>;
            // mov edx,[arena index]; add esp,4; push edx; call [TlsGetValue]; push 1; push 0x40000; mov ecx,eax;
            // call <chunk>; mov edx,[esi]; push 0x40000; push eax; mov eax,[edx+8]; mov ecx,esi; call eax;
            // pop esi; ret
            Site::ThreadAttach => {
                "80 3d ?? ?? ?? ?? 00 56 be 10 00 00 00 75 02 33 f6 6a 10 68 30 03 00 00 ff 15 ?? ?? ?? ?? \
                 83 c4 08 85 c0 74 13 8b 0d ?? ?? ?? ?? 56 51 8b c8 e8 ?? ?? ?? ?? 8b f0 eb 02 33 f6 \
                 56 e8 ?? ?? ?? ?? 8b 15 ?? ?? ?? ?? 83 c4 04 52 ff 15 ?? ?? ?? ?? 6a 01 68 00 00 04 00 8b c8 \
                 e8 ?? ?? ?? ?? 8b 16 68 00 00 04 00 50 8b 42 08 8b ce ff d0 5e c3"
            }
            // push ebx; lea eax,[edi+table]; push eax; push edi; mov [edi+a],ebp; call <prepare>; push 1;
            // lea ecx,[edi+second table]; push ecx; push edi; call <prepare>; mov edx,[world];
            // mov eax,[edx+0x23c]; add dword [eax+0x84],1; mov eax,[edi+ray count]; push 0x60;
            // mov [edi+counter],ebx; mov [edi+expected],eax
            Site::RayJobsArm => {
                "53 8d 87 ?? ?? ?? ?? 50 57 89 af ?? ?? ?? ?? e8 ?? ?? ?? ?? 6a 01 8d 8f ?? ?? ?? ?? 51 57 \
                 e8 ?? ?? ?? ?? 8b 15 ?? ?? ?? ?? 8b 82 3c 02 00 00 83 80 84 00 00 00 01 8b 87 ?? ?? ?? ?? \
                 6a 60 89 9f ?? ?? ?? ?? 89 87 ?? ?? ?? ??"
            }
            // mov eax,[esp+4]; mov ecx,[eax*4+objects]; mov edx,[ecx]; push esi; mov esi,eax; shl esi,5;
            // shl eax,4; add esi,outputs; add eax,records; push esi; push eax; mov eax,[edx+0x24]; call eax;
            // pop esi; ret
            Site::PoseJob => {
                "8b 44 24 04 8b 0c 85 ?? ?? ?? ?? 8b 11 56 8b f0 c1 e6 05 c1 e0 04 81 c6 ?? ?? ?? ?? \
                 05 ?? ?? ?? ?? 56 50 8b 42 24 ff d0 5e c3"
            }
        }
    }
}

/// [`Site::ThreadAttach`]'s callee `0x00891080`: `mov eax,[esp+4]; push eax; call <set thread memory>;
/// add esp,4; call <monitor attach>; xor eax,eax; ret`.
const ATTACH_BODY: &str = "8b 44 24 04 50 e8 ?? ?? ?? ?? 83 c4 04 e8 ?? ?? ?? ?? 33 c0 c3";
/// The attach's callee `0x0088DE80`, up to its `TlsSetValue`: `mov eax,[arena index]; push ebx; push esi;
/// push eax; call [TlsGetValue]; mov esi,[eax+0x50]; xor ebx,ebx; cmp esi,ebx; je +0xb; add dword
/// [eax+0x54],-1; mov ecx,[esi]; mov [eax+0x50],ecx; jmp +0xb; push 3; mov ecx,eax; call <new buffer>;
/// mov esi,eax; mov edx,[monitor index]; push esi; push edx; call [TlsSetValue]`.
const MONITOR_ATTACH: &str = "a1 ?? ?? ?? ?? 53 56 50 ff 15 ?? ?? ?? ?? 8b 70 50 33 db 3b f3 74 0b 83 40 54 ff 8b 0e 89 48 50 \
                              eb 0b 6a 03 8b c8 e8 ?? ?? ?? ?? 8b f0 8b 15 ?? ?? ?? ?? 56 52 ff 15";
/// Offsets in [`Site::ThreadAttach`] of the memory manager global (`mov ecx, [manager]`), the attach's
/// `call rel32` and the arena index global (`mov edx, [index]`).
const THREAD_MEMORY_MANAGER_AT: usize = 39;
const THREAD_ATTACH_CALL_AT: usize = 59;
const THREAD_ARENA_INDEX_AT: usize = 66;
/// Offset in [`ATTACH_BODY`] of the monitor attach's `call rel32`.
const ATTACH_MONITOR_CALL_AT: usize = 13;
/// Offsets in [`MONITOR_ATTACH`] of the arena index global (`mov eax, [index]`) and the monitor index
/// global (`mov edx, [index]`).
const MONITOR_ARENA_INDEX_AT: usize = 1;
const MONITOR_INDEX_AT: usize = 47;
/// Offsets in [`Site::RayJobsArm`] of the first hit table (`lea eax, [edi+table]`), the second
/// (`lea ecx, [edi+table]`), the ray count read (`mov eax, [edi+count]`), the counter store
/// (`mov [edi+counter], ebx`) and the expected-count store (`mov [edi+expected], eax`).
const RAY_TABLE_AT: usize = 3;
const RAY_NEXT_TABLE_AT: usize = 24;
const RAY_COUNT_AT: usize = 56;
const RAY_COUNTER_AT: usize = 64;
const RAY_EXPECTED_AT: usize = 70;
/// Offsets in [`Site::PoseJob`] of the object array (`mov ecx, [eax*4+objects]`), the outputs
/// (`add esi, outputs`) and the records (`add eax, records`).
const POSE_OBJECTS_AT: usize = 7;
const POSE_OUTPUTS_AT: usize = 24;
const POSE_RECORDS_AT: usize = 29;

/// The per-thread Havok memory: the function that attaches it to the calling thread, and the globals
/// holding the TLS indices it sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadMemory {
    /// [`Site::ThreadAttach`].
    pub attach: u32,
    /// The memory manager the arena is built on: the attach needs it non-null (set once by Havok's init).
    pub memory_manager: u32,
    /// The global holding the arena's (`hkThreadMemory`) TLS index.
    pub arena_index: u32,
    /// The global holding the monitor buffer's TLS index.
    pub monitor_index: u32,
}

/// The ray jobs' fields in their manager, as offsets from the manager (the submit's `EDI`). The ray jobs'
/// completion counter is the fence every ray job carries, so a job names its manager:
/// `manager = fence - counter`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RayJobs {
    /// The ray count (`i32`): each ray takes the next index, and an index at the tables' capacity is refused.
    pub count: u32,
    /// The ray jobs' completion counter; the expected count follows it.
    pub counter: u32,
    /// The per-ray hit table each ray job points at, one record per ray index.
    pub table: u32,
    /// Where that table ends: the second hit table, which the submit prepares next.
    pub table_end: u32,
}

/// The pose job's arrays, indexed by the job's argument.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoseJob {
    /// The objects, 4 bytes each.
    pub objects: u32,
    /// The 16-byte input records.
    pub records: u32,
    /// The 32-byte outputs.
    pub outputs: u32,
}

/// Where every site was found, and the globals read out of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfilerSites {
    va: [u32; Site::ALL.len()],
    render_system: u32,
    jobs: JobTables,
    cells_change: CellsChangeRing,
    frame_stores: FrameStores,
    fx_live_count: u32,
    thread_memory: ThreadMemory,
    ray_jobs: RayJobs,
    pose_job: PoseJob,
}

/// The FX manager's live-particle count field (`i32`), from its base.
pub const FX_LIVE_COUNT_FIELD: u32 = 0x2c;
/// Offsets in the [`Site::FxManagerInit`] pattern of the count store's address (`mov [count], eax`), the
/// vtable store's address (`mov [mgr], imm32`), the published address's value (`mov [global], mgr`) and
/// the returned address (`mov eax, mgr`).
const FX_COUNT_AT: usize = 66;
const FX_VTABLE_STORE_AT: usize = 72;
const FX_PUBLISHED_AT: usize = 102;
const FX_RETURNED_AT: usize = 107;

impl ProfilerSites {
    pub fn va(&self, s: Site) -> u32 {
        self.va[s as usize]
    }

    /// The address of the RenderSystem pointer global: the device is `[[render_system] + RENDER_SYSTEM_DEVICE]`
    /// once the global is non-null.
    pub fn render_system(&self) -> u32 {
        self.render_system
    }

    pub fn jobs(&self) -> JobTables {
        self.jobs
    }

    pub fn cells_change(&self) -> CellsChangeRing {
        self.cells_change
    }

    pub fn frame_stores(&self) -> FrameStores {
        self.frame_stores
    }

    /// The address of the FX manager's live-particle count (`i32`).
    pub fn fx_live_count(&self) -> u32 {
        self.fx_live_count
    }

    pub fn thread_memory(&self) -> ThreadMemory {
        self.thread_memory
    }

    pub fn ray_jobs(&self) -> RayJobs {
        self.ray_jobs
    }

    pub fn pose_job(&self) -> PoseJob {
        self.pose_job
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfilerSitesError {
    NoSection(&'static str),
    /// Each site's match count, when any is not exactly one.
    Matches(Vec<(Site, usize)>),
    /// [`Site::BindDevice`]'s operands are not the two adjacent globals it should read.
    BindDevice { site: u32, why: String },
    /// [`Site::JobRegister`]'s operands are not one count and two handler tables a control block apart.
    JobRegister { site: u32, why: String },
    /// [`Site::JobWait`]'s control blocks are not the ones [`Site::JobRegister`]'s handler tables sit in.
    JobWait { site: u32, why: String },
    /// [`Site::CellsChangeRing`]'s operands are not a counter and a ring 8 bytes apart.
    CellsChangeRing { site: u32, why: String },
    /// The frame-store sites do not name one set of counters.
    FrameStores { site: u32, why: String },
    /// [`Site::FxManagerInit`]'s operands do not name one manager and its count.
    FxManager { site: u32, why: String },
    /// [`Site::ThreadAttach`]'s callees or operands do not name one arena index and one monitor index.
    ThreadAttach { site: u32, why: String },
    /// [`Site::RayJobsArm`]'s operands do not name a counter, its expected count and a table before the next.
    RayJobs { site: u32, why: String },
    /// [`Site::PoseJob`]'s arrays are not in the image.
    PoseJob { site: u32, why: String },
}

impl std::fmt::Display for ProfilerSitesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProfilerSitesError::NoSection(s) => write!(f, "the image has no {s} section"),
            ProfilerSitesError::Matches(m) => write!(
                f,
                "profiler sites did not resolve to exactly one match each: {}",
                m.iter().map(|(s, n)| format!("{}={n} match(es)", s.name())).collect::<Vec<_>>().join(", ")
            ),
            ProfilerSitesError::BindDevice { site, why } => write!(f, "BindDevice at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::JobRegister { site, why } => write!(f, "JobRegister at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::JobWait { site, why } => write!(f, "JobWait at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::CellsChangeRing { site, why } => write!(f, "CellsChangeRing at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::FrameStores { site, why } => write!(f, "the frame-store sites at {site:#x} are inconsistent: {why}"),
            ProfilerSitesError::FxManager { site, why } => write!(f, "FxManagerInit at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::ThreadAttach { site, why } => write!(f, "ThreadAttach at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::RayJobs { site, why } => write!(f, "RayJobsArm at {site:#x} is inconsistent: {why}"),
            ProfilerSitesError::PoseJob { site, why } => write!(f, "PoseJob at {site:#x} is inconsistent: {why}"),
        }
    }
}

impl std::error::Error for ProfilerSitesError {}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// The count global and the two handler tables out of [`Site::JobRegister`] at `site` (`b` is its bytes).
fn job_tables(img: &Image, site: u32, b: &[u8]) -> Result<JobTables, ProfilerSitesError> {
    let bad = |why: String| ProfilerSitesError::JobRegister { site, why };
    let count = u32_at(b, JOB_COUNT_AT);
    let handlers = [u32_at(b, JOB_CPU0_HANDLER_AT), u32_at(b, JOB_CPU1_HANDLER_AT)];
    if u32_at(b, JOB_HASH_AT) != JOB_REGISTER_HASH {
        return Err(bad(format!("registers jobtype {:#x}, not {JOB_REGISTER_HASH:#x}", u32_at(b, JOB_HASH_AT))));
    }
    if u32_at(b, JOB_COUNT_STORE_AT) != count {
        return Err(bad(format!("reads the count at {count:#x} but writes it to {:#x}", u32_at(b, JOB_COUNT_STORE_AT))));
    }
    for (cpu, (handler, hash)) in [(JOB_CPU0_HANDLER_AT, JOB_CPU0_HASH_AT), (JOB_CPU1_HANDLER_AT, JOB_CPU1_HASH_AT)].into_iter().enumerate() {
        if u32_at(b, hash) != u32_at(b, handler).wrapping_add(4) {
            return Err(bad(format!("cpu {cpu}'s hash store {:#x} is not 4 bytes after its handler store {:#x}", u32_at(b, hash), u32_at(b, handler))));
        }
    }
    if handlers[1].wrapping_sub(handlers[0]) != JOB_BLOCK_STRIDE {
        return Err(bad(format!("the handler tables {:#x} and {:#x} are not one {JOB_BLOCK_STRIDE}-byte control block apart", handlers[0], handlers[1])));
    }
    for (what, va) in [("the count global", count), ("cpu 0's handler table", handlers[0]), ("cpu 1's last handler", handlers[1] + 8 * (JOB_SLOTS - 1) + 4)] {
        if img.u32_at(va).is_none() {
            return Err(bad(format!("{what} {va:#x} is not in the image")));
        }
    }
    Ok(JobTables { count, handlers })
}

/// Resolve every site in `img` and read the RenderSystem global out of [`Site::BindDevice`] and the job
/// tables out of [`Site::JobRegister`].
pub fn resolve(img: &Image) -> Result<ProfilerSites, ProfilerSitesError> {
    let text = img.section(".text").ok_or(ProfilerSitesError::NoSection(".text"))?;
    let found: Vec<(Site, Vec<u32>)> = Site::ALL
        .iter()
        .map(|&s| {
            let hits = Pattern::parse(s.pattern()).expect("built-in pattern parses").find_all(text.bytes);
            (s, hits.iter().map(|&o| text.va + o as u32).collect())
        })
        .collect();
    if !found.iter().all(|(_, v)| v.len() == 1) {
        return Err(ProfilerSitesError::Matches(found.iter().map(|(s, v)| (*s, v.len())).collect()));
    }
    let mut va = [0u32; Site::ALL.len()];
    for (s, v) in &found {
        va[*s as usize] = v[0];
    }

    let bind = va[Site::BindDevice as usize];
    let at = (bind - text.va) as usize;
    let d3d = u32_at(text.bytes, at + BIND_D3D_GLOBAL_AT);
    let render_system = u32_at(text.bytes, at + BIND_RENDER_SYSTEM_AT);
    let field = u32_at(text.bytes, at + BIND_DEVICE_FIELD_AT);
    if field != RENDER_SYSTEM_DEVICE {
        return Err(ProfilerSitesError::BindDevice { site: bind, why: format!("reads the device at +{field:#x}, not +{RENDER_SYSTEM_DEVICE:#x}") });
    }
    if render_system != d3d.wrapping_add(4) {
        return Err(ProfilerSitesError::BindDevice {
            site: bind,
            why: format!("the RenderSystem global {render_system:#x} does not follow the IDirect3D9 global {d3d:#x}"),
        });
    }
    if img.u32_at(render_system).is_none() {
        return Err(ProfilerSitesError::BindDevice { site: bind, why: format!("the RenderSystem global {render_system:#x} is not in the image") });
    }
    let reg = va[Site::JobRegister as usize];
    let jobs = job_tables(img, reg, &text.bytes[(reg - text.va) as usize..])?;
    let wait = va[Site::JobWait as usize];
    let blocks = u32_at(text.bytes, (wait - text.va) as usize + JOB_WAIT_BLOCK_AT);
    if blocks != jobs.handlers[0].wrapping_sub(JOB_HANDLERS_AT) {
        return Err(ProfilerSitesError::JobWait {
            site: wait,
            why: format!(
                "its control blocks are at {blocks:#x}, but cpu 0's handler table {:#x} puts them at {:#x}",
                jobs.handlers[0],
                jobs.handlers[0].wrapping_sub(JOB_HANDLERS_AT)
            ),
        });
    }
    let ring = va[Site::CellsChangeRing as usize];
    let cells_change = cells_change_ring(img, ring, &text.bytes[(ring - text.va) as usize..])?;
    let frame_stores = frame_stores(img, text.va, text.bytes, &va)?;
    let init = va[Site::FxManagerInit as usize];
    let fx_live_count = fx_live_count(img, init, &text.bytes[(init - text.va) as usize..])?;
    let thread_memory = thread_memory(img, text.va, text.bytes, va[Site::ThreadAttach as usize])?;
    let arm = va[Site::RayJobsArm as usize];
    let ray_jobs = ray_jobs(arm, &text.bytes[(arm - text.va) as usize..])?;
    let pose = va[Site::PoseJob as usize];
    let pose_job = pose_job(img, pose, &text.bytes[(pose - text.va) as usize..])?;
    Ok(ProfilerSites { va, render_system, jobs, cells_change, frame_stores, fx_live_count, thread_memory, ray_jobs, pose_job })
}

/// The target of the `call rel32` at `at` in `.text` (`text` starts at `text_va`).
fn call_target(text_va: u32, text: &[u8], at: u32) -> Option<u32> {
    let off = at.checked_sub(text_va)? as usize;
    if *text.get(off)? != 0xe8 {
        return None;
    }
    let rel = i32::from_le_bytes(text.get(off + 1..off + 5)?.try_into().ok()?);
    Some(at.wrapping_add(5).wrapping_add(rel as u32))
}

/// The TLS-index globals out of [`Site::ThreadAttach`] at `site` and the two callees it reaches: the attach
/// ([`ATTACH_BODY`]) and its monitor attach ([`MONITOR_ATTACH`]). The site and the monitor attach must read
/// the same arena index.
fn thread_memory(img: &Image, text_va: u32, text: &[u8], site: u32) -> Result<ThreadMemory, ProfilerSitesError> {
    let bad = |why: String| ProfilerSitesError::ThreadAttach { site, why };
    let follow = |call_at: u32, body: &str, what: &str| -> Result<u32, ProfilerSitesError> {
        let to = call_target(text_va, text, call_at).ok_or_else(|| bad(format!("no call rel32 at {call_at:#x}")))?;
        let p = Pattern::parse(body).expect("built-in pattern parses");
        let at = to.checked_sub(text_va).map(|o| o as usize);
        if !at.is_some_and(|o| p.matches_at(text, o)) {
            return Err(bad(format!("calls {to:#x} at {call_at:#x}, which is not {what}")));
        }
        Ok(to)
    };
    let attach = follow(site + THREAD_ATTACH_CALL_AT as u32, ATTACH_BODY, "the thread-memory attach")?;
    let monitor = follow(attach + ATTACH_MONITOR_CALL_AT as u32, MONITOR_ATTACH, "the monitor attach")?;
    let b = |at: u32| u32_at(text, (at - text_va) as usize);
    let arena_index = b(site + THREAD_ARENA_INDEX_AT as u32);
    let monitor_arena = b(monitor + MONITOR_ARENA_INDEX_AT as u32);
    if monitor_arena != arena_index {
        return Err(bad(format!("reads the arena index at {arena_index:#x}, but its monitor attach {monitor:#x} reads it at {monitor_arena:#x}")));
    }
    let monitor_index = b(monitor + MONITOR_INDEX_AT as u32);
    if monitor_index == arena_index {
        return Err(bad(format!("the monitor index and the arena index are both at {arena_index:#x}")));
    }
    let memory_manager = b(site + THREAD_MEMORY_MANAGER_AT as u32);
    for (what, va) in [("the arena index", arena_index), ("the monitor index", monitor_index), ("the memory manager", memory_manager)] {
        if img.u32_at(va).is_none() {
            return Err(bad(format!("{what} {va:#x} is not in the image")));
        }
    }
    Ok(ThreadMemory { attach: site, memory_manager, arena_index, monitor_index })
}

/// The ray jobs' offsets out of [`Site::RayJobsArm`] at `site` (`b` is its bytes): the expected count is
/// stored right after the counter, and the ray jobs' hit table ends where the second one starts.
fn ray_jobs(site: u32, b: &[u8]) -> Result<RayJobs, ProfilerSitesError> {
    let bad = |why: String| ProfilerSitesError::RayJobs { site, why };
    let (table, table_end) = (u32_at(b, RAY_TABLE_AT), u32_at(b, RAY_NEXT_TABLE_AT));
    let (count, counter, expected) = (u32_at(b, RAY_COUNT_AT), u32_at(b, RAY_COUNTER_AT), u32_at(b, RAY_EXPECTED_AT));
    if expected != counter.wrapping_add(4) {
        return Err(bad(format!("stores the expected count at +{expected:#x}, not right after the counter at +{counter:#x}")));
    }
    if table_end <= table {
        return Err(bad(format!("the second hit table +{table_end:#x} does not follow the first +{table:#x}")));
    }
    Ok(RayJobs { count, counter, table, table_end })
}

/// The pose job's arrays out of [`Site::PoseJob`] at `site` (`b` is its bytes).
fn pose_job(img: &Image, site: u32, b: &[u8]) -> Result<PoseJob, ProfilerSitesError> {
    let j = PoseJob { objects: u32_at(b, POSE_OBJECTS_AT), records: u32_at(b, POSE_RECORDS_AT), outputs: u32_at(b, POSE_OUTPUTS_AT) };
    for (what, va) in [("objects", j.objects), ("records", j.records), ("outputs", j.outputs)] {
        if img.u32_at(va).is_none() {
            return Err(ProfilerSitesError::PoseJob { site, why: format!("the {what} {va:#x} are not in the image") });
        }
    }
    Ok(j)
}

/// The live-particle count's address out of [`Site::FxManagerInit`] at `site` (`b` is its bytes): the
/// function returns the manager, stores its vtable there and publishes it, and zeroes the count at
/// [`FX_LIVE_COUNT_FIELD`].
fn fx_live_count(img: &Image, site: u32, b: &[u8]) -> Result<u32, ProfilerSitesError> {
    let bad = |why: String| ProfilerSitesError::FxManager { site, why };
    let mgr = u32_at(b, FX_RETURNED_AT);
    for (what, at) in [("stores its vtable at", FX_VTABLE_STORE_AT), ("publishes", FX_PUBLISHED_AT)] {
        if u32_at(b, at) != mgr {
            return Err(bad(format!("returns the manager {mgr:#x} but {what} {:#x}", u32_at(b, at))));
        }
    }
    let count = u32_at(b, FX_COUNT_AT);
    if count != mgr.wrapping_add(FX_LIVE_COUNT_FIELD) {
        return Err(bad(format!("zeroes {count:#x}, not the count at manager {mgr:#x} + {FX_LIVE_COUNT_FIELD:#x}")));
    }
    if img.u32_at(count).is_none() {
        return Err(bad(format!("the count {count:#x} is not in the image")));
    }
    Ok(count)
}

/// The frame stores' counters and capacities out of the five frame-store sites, each checked against the
/// others: the producer adds to the count it compares, the hand-off reads it and calls the function the
/// begin-frame site sits in, that function zeroes it and resets the matrix counter the matrix push uses,
/// and each allocation path of the allocator names one size.
fn frame_stores(img: &Image, text_va: u32, text: &[u8], va: &[u32; Site::ALL.len()]) -> Result<FrameStores, ProfilerSitesError> {
    let at = |s: Site| va[s as usize];
    let bytes = |v: u32, n: usize| text.get((v.wrapping_sub(text_va)) as usize..).and_then(|b| b.get(..n));
    let producer = at(Site::PacketProducer);
    let bad = |why: String| ProfilerSitesError::FrameStores { site: producer, why };
    let b = bytes(producer, PACKET_COUNT_ADD_AT + 6).ok_or_else(|| bad("the producer runs past .text".into()))?;
    let packets = u32_at(b, PACKET_COUNT_AT);
    let packet_cap = u32_at(b, PACKET_CAP_AT);
    match &b[PACKET_COUNT_ADD_AT..] {
        [0x01, 0x1d, d @ ..] if u32::from_le_bytes([d[0], d[1], d[2], d[3]]) == packets => {}
        other => {
            return Err(bad(format!("the producer reads the count at {packets:#x}, but +{PACKET_COUNT_ADD_AT:#x} is {other:02x?}, not add [{packets:#x}], ebx")));
        }
    }

    let end = at(Site::PacketFrameEnd);
    let e = bytes(end, FRAME_END_BEGIN_CALL_AT + 5).ok_or_else(|| bad(format!("the hand-off at {end:#x} runs past .text")))?;
    if u32_at(e, FRAME_END_COUNT_AT) != packets {
        return Err(bad(format!("the producer counts at {packets:#x}, the frame hand-off reads {:#x}", u32_at(e, FRAME_END_COUNT_AT))));
    }
    // The begin-frame is the hand-off's last act: a tail `jmp rel32` in the retail builds, `call rel32` in
    // others; both transfer through the same rel32.
    if !matches!(e[FRAME_END_BEGIN_CALL_AT], 0xe8 | 0xe9) {
        return Err(bad(format!("the hand-off's +{FRAME_END_BEGIN_CALL_AT:#x} is {:#04x}, not call or jmp rel32", e[FRAME_END_BEGIN_CALL_AT])));
    }
    let call_end = end + FRAME_END_BEGIN_CALL_AT as u32 + 5;
    let called = call_end.wrapping_add(u32_at(e, FRAME_END_BEGIN_CALL_AT + 1));

    let site = at(Site::FrameBegin);
    let begin = site.wrapping_sub(BEGIN_SITE_IN_FUNCTION);
    if called != begin {
        return Err(bad(format!("the hand-off calls {called:#x}, but the begin-frame site {site:#x} puts its function at {begin:#x}")));
    }
    let r = bytes(site, BEGIN_LIST_BASE_AT + 4).ok_or_else(|| bad(format!("the begin-frame site {site:#x} runs past .text")))?;
    if u32_at(r, BEGIN_PACKETS_AT) != packets {
        return Err(bad(format!("the begin-frame zeroes {:#x}, not the packet count {packets:#x}", u32_at(r, BEGIN_PACKETS_AT))));
    }
    let list_dwords = u32_at(r, BEGIN_LIST_AT);
    let sidecar_bytes_used = u32_at(r, BEGIN_SIDECAR_AT);
    let parity = u32_at(r, BEGIN_PARITY_AT);
    let list_base = u32_at(r, BEGIN_LIST_BASE_AT);
    let side = begin + BEGIN_SIDECAR_BASE_IN_FUNCTION;
    let sb = bytes(side, 5).ok_or_else(|| bad(format!("the sidecar base store {side:#x} runs past .text")))?;
    if sb[0] != 0xa3 {
        return Err(bad(format!("the begin-frame's +{BEGIN_SIDECAR_BASE_IN_FUNCTION:#x} is {:#04x}, not mov [moffs32], eax", sb[0])));
    }
    let sidecar_base = u32_at(sb, 1);

    let (pp, ps, pa) = (&b[PACKET_PARITY_AT..], &b[PACKET_STRIDE_AT..], &b[PACKET_ARRAY_AT..]);
    if pp[..2] != [0x8b, 0x2d] || u32_at(pp, 2) != parity {
        return Err(bad(format!("the producer's +{PACKET_PARITY_AT:#x} is {:02x?}, not mov ebp, [{parity:#x}]", &pp[..6])));
    }
    if ps[..2] != [0x6b, 0xc0] {
        return Err(bad(format!("the producer's +{PACKET_STRIDE_AT:#x} is {:02x?}, not imul eax, eax, imm8", &ps[..3])));
    }
    let packet_bytes = u32::from(ps[2]);
    if pa[0] != 0x05 {
        return Err(bad(format!("the producer's +{PACKET_ARRAY_AT:#x} is {:#04x}, not add eax, imm32", pa[0])));
    }
    let packet_array = u32_at(pa, 1);
    let draw_class = u32_at(b, PACKET_CLASS_AT);
    let (pr, cr) = (&b[PACKET_PROGRAM_READ_AT..], &b[PACKET_CLASS_READ_AT..]);
    if pr[..3] != [0x0f, 0xb7, 0x15] {
        return Err(bad(format!("the producer's +{PACKET_PROGRAM_READ_AT:#x} is {:02x?}, not movzx edx, word [moffs32]", &pr[..7])));
    }
    let draw_program = u32_at(pr, 3);
    if cr[..2] != [0x8a, 0x15] || u32_at(cr, 2) != draw_class {
        return Err(bad(format!("the producer's +{PACKET_CLASS_READ_AT:#x} is {:02x?}, not mov dl, [{draw_class:#x}]", &cr[..6])));
    }
    let reset = begin + BEGIN_MATRIX_RESET_IN_FUNCTION;
    let m = bytes(reset, 9).ok_or_else(|| bad(format!("the matrix reset {reset:#x} runs past .text")))?;
    if m[..3] != [0x66, 0xc7, 0x05] || m[7..] != [0x02, 0x00] {
        return Err(bad(format!("the begin-frame's +{BEGIN_MATRIX_RESET_IN_FUNCTION:#x} is {m:02x?}, not mov word [counter], 2")));
    }
    let matrices = u32_at(m, 3);

    let push = at(Site::MatrixIndex);
    let p = bytes(push, MATRIX_BASE_AT + 4).ok_or_else(|| bad(format!("the matrix push {push:#x} runs past .text")))?;
    for o in [MATRIX_COUNTER_AT, MATRIX_COUNTER_STORE_AT] {
        if u32_at(p, o) != matrices {
            return Err(bad(format!("the matrix push uses {:#x}, the begin-frame resets {matrices:#x}", u32_at(p, o))));
        }
    }
    if u32_at(p, MATRIX_PARITY_AT) != parity {
        return Err(bad(format!("the matrix push reads the parity at {:#x}, the begin-frame writes {parity:#x}", u32_at(p, MATRIX_PARITY_AT))));
    }
    let matrix_cap = u32_at(p, MATRIX_CAP_AT);
    let matrix_table = u32_at(p, MATRIX_BASE_AT);

    let alloc = at(Site::StoreAlloc);
    let a = bytes(alloc, ALLOC_SIDECAR_AT[1] + 4).ok_or_else(|| bad(format!("the allocator {alloc:#x} runs past .text")))?;
    let size = |offsets: [usize; 2], what: &str| {
        let (x, y) = (u32_at(a, offsets[0]), u32_at(a, offsets[1]));
        if x == y { Ok(x) } else { Err(bad(format!("the allocator's two {what} paths take {x:#x} and {y:#x}"))) }
    };
    let list_bytes = size(ALLOC_LIST_AT, "display-list")?;
    let sidecar_bytes = size(ALLOC_SIDECAR_AT, "sidecar")?;

    let packet_end = packet_array as u64 + 2 * u64::from(packet_cap) * u64::from(packet_bytes) - 4;
    let matrix_end = matrix_table as u64 + 2 * u64::from(matrix_cap) * 0x40 - 4;
    for (what, v) in [
        ("the packet count", packets as u64),
        ("the list cursor", list_dwords as u64),
        ("the sidecar cursor", sidecar_bytes_used as u64),
        ("the matrix counter", matrices as u64),
        ("the parity", parity as u64),
        ("the list base pointer", list_base as u64),
        ("the sidecar base pointer", sidecar_base as u64),
        ("the draw program", draw_program as u64),
        ("the draw class", draw_class as u64),
        ("the packet array", packet_array as u64),
        ("the packet array's end", packet_end),
        ("the matrix table", matrix_table as u64),
        ("the matrix table's end", matrix_end),
    ] {
        if u32::try_from(v).ok().and_then(|v| img.u32_at(v)).is_none() {
            return Err(bad(format!("{what} {v:#x} is not in the image")));
        }
    }
    Ok(FrameStores {
        begin,
        packets,
        packet_cap,
        list_dwords,
        list_bytes,
        sidecar_bytes_used,
        sidecar_bytes,
        matrices,
        matrix_cap,
        parity,
        packet_array,
        packet_bytes,
        matrix_table,
        list_base,
        sidecar_base,
        draw_program,
        draw_class,
    })
}

/// The counter and ring addresses out of [`Site::CellsChangeRing`] at `site` (`b` is its bytes).
fn cells_change_ring(img: &Image, site: u32, b: &[u8]) -> Result<CellsChangeRing, ProfilerSitesError> {
    let bad = |why: String| ProfilerSitesError::CellsChangeRing { site, why };
    let counter = u32_at(b, CELLS_COUNTER_AT);
    let ring = u32_at(b, CELLS_RING_AT);
    if u32_at(b, CELLS_COUNTER_STORE_AT) != counter {
        return Err(bad(format!(
            "reads the counter at {counter:#x} but writes it at {:#x}",
            u32_at(b, CELLS_COUNTER_STORE_AT)
        )));
    }
    if ring != counter.wrapping_add(8) {
        return Err(bad(format!("ring {ring:#x} is not 8 bytes after the counter {counter:#x}")));
    }
    for (what, va) in [("the counter global", counter), ("the ring base", ring)] {
        if img.u32_at(va).is_none() {
            return Err(bad(format!("{what} {va:#x} is not in the image")));
        }
    }
    Ok(CellsChangeRing { counter, ring })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exe_image::synth;

    #[test]
    fn every_built_in_pattern_parses() {
        for s in Site::ALL {
            Pattern::parse(s.pattern()).unwrap_or_else(|e| panic!("{}: {e:?}", s.name()));
        }
        let bind: Vec<&str> = Site::BindDevice.pattern().split_whitespace().collect();
        assert_eq!(bind[BIND_D3D_GLOBAL_AT - 1], "a1");
        assert_eq!(bind[BIND_RENDER_SYSTEM_AT - 1], "a1");
        assert_eq!(bind[BIND_DEVICE_FIELD_AT..BIND_DEVICE_FIELD_AT + 4], ["bc", "05", "00", "00"]);
        let reg: Vec<&str> = Site::JobRegister.pattern().split_whitespace().collect();
        assert_eq!(reg.len(), JOB_COUNT_STORE_AT + 4);
        assert_eq!(reg[JOB_COUNT_AT - 1], "a1");
        assert_eq!(reg[JOB_COUNT_STORE_AT - 1], "a3");
        assert_eq!(reg[JOB_HASH_AT..JOB_HASH_AT + 4], ["f0", "a7", "7a", "ec"]);
        for at in [JOB_CPU0_HANDLER_AT, JOB_CPU0_HASH_AT, JOB_CPU1_HANDLER_AT, JOB_CPU1_HASH_AT] {
            assert_eq!(reg[at - 1], "c5", "the SIB byte before the disp32 at {at}");
        }
        assert_eq!(JOB_SLOTS, 36);
        let wait: Vec<&str> = Site::JobWait.pattern().split_whitespace().collect();
        assert_eq!(wait[JOB_WAIT_BLOCK_AT - 2..JOB_WAIT_BLOCK_AT], ["c7", "80"]);
        assert_eq!(wait[JOB_WAIT_BLOCK_AT + 4], "01");
        let ring: Vec<&str> = Site::CellsChangeRing.pattern().split_whitespace().collect();
        assert_eq!(ring[CELLS_COUNTER_AT - 1], "a1");
        assert_eq!(ring[CELLS_RING_AT - 1], "05");
        assert_eq!(ring[CELLS_COUNTER_STORE_AT - 2..CELLS_COUNTER_STORE_AT], ["83", "05"]);
        let producer: Vec<&str> = Site::PacketProducer.pattern().split_whitespace().collect();
        assert_eq!(producer[PACKET_COUNT_AT - 2..PACKET_COUNT_AT], ["8b", "0d"]);
        assert_eq!(producer[PACKET_CAP_AT - 2..PACKET_CAP_AT + 4], ["81", "f9", "00", "20", "00", "00"]);
        let end: Vec<&str> = Site::PacketFrameEnd.pattern().split_whitespace().collect();
        assert_eq!(end[FRAME_END_COUNT_AT - 2..FRAME_END_COUNT_AT], ["8b", "1d"]);
        let begin: Vec<&str> = Site::FrameBegin.pattern().split_whitespace().collect();
        for at in [BEGIN_PACKETS_AT, BEGIN_LIST_AT, BEGIN_SIDECAR_AT] {
            assert_eq!(begin[at - 2..at], ["89", "35"], "mov [global], esi before {at}");
        }
        let alloc: Vec<&str> = Site::StoreAlloc.pattern().split_whitespace().collect();
        for (at, op) in [(ALLOC_LIST_AT[0], "b8"), (ALLOC_LIST_AT[1], "68"), (ALLOC_SIDECAR_AT[0], "b8"), (ALLOC_SIDECAR_AT[1], "68")] {
            assert_eq!(alloc[at - 1], op, "the size operand at {at}");
            assert_eq!(alloc[at], "??", "the size at {at} is read, not matched");
        }
        assert_eq!(alloc.len(), ALLOC_SIDECAR_AT[1] + 4);
        let push: Vec<&str> = Site::MatrixIndex.pattern().split_whitespace().collect();
        assert_eq!(push[MATRIX_COUNTER_AT - 2..MATRIX_COUNTER_AT], ["66", "a1"]);
        assert_eq!(push[MATRIX_COUNTER_STORE_AT - 2..MATRIX_COUNTER_STORE_AT], ["66", "a3"]);
        assert_eq!(push[MATRIX_CAP_AT - 2..MATRIX_CAP_AT], ["69", "c0"]);
        let init: Vec<&str> = Site::FxManagerInit.pattern().split_whitespace().collect();
        assert_eq!(init.len(), FX_RETURNED_AT + 5);
        assert_eq!(init[FX_COUNT_AT - 1], "a3");
        assert_eq!(init[FX_COUNT_AT - 8..FX_COUNT_AT - 6], ["33", "c0"]);
        assert_eq!(init[FX_VTABLE_STORE_AT - 2..FX_VTABLE_STORE_AT], ["c7", "05"]);
        assert_eq!(init[FX_PUBLISHED_AT - 6..FX_PUBLISHED_AT - 4], ["c7", "05"]);
        assert_eq!(init[FX_RETURNED_AT - 1], "b8");
        assert_eq!(init[FX_RETURNED_AT + 4], "c3");
        let attach: Vec<&str> = Site::ThreadAttach.pattern().split_whitespace().collect();
        assert_eq!(attach[THREAD_MEMORY_MANAGER_AT - 2..THREAD_MEMORY_MANAGER_AT], ["8b", "0d"]);
        assert_eq!(attach[THREAD_ATTACH_CALL_AT], "e8");
        assert_eq!(attach[THREAD_ARENA_INDEX_AT - 2..THREAD_ARENA_INDEX_AT], ["8b", "15"]);
        assert_eq!(attach.last(), Some(&"c3"));
        let body: Vec<&str> = ATTACH_BODY.split_whitespace().collect();
        assert_eq!(body[ATTACH_MONITOR_CALL_AT], "e8");
        let monitor: Vec<&str> = MONITOR_ATTACH.split_whitespace().collect();
        assert_eq!(monitor[MONITOR_ARENA_INDEX_AT - 1], "a1");
        assert_eq!(monitor[MONITOR_INDEX_AT - 2..MONITOR_INDEX_AT], ["8b", "15"]);
        let arm: Vec<&str> = Site::RayJobsArm.pattern().split_whitespace().collect();
        assert_eq!(arm.len(), RAY_EXPECTED_AT + 4);
        assert_eq!(arm[RAY_TABLE_AT - 2..RAY_TABLE_AT], ["8d", "87"]);
        assert_eq!(arm[RAY_NEXT_TABLE_AT - 2..RAY_NEXT_TABLE_AT], ["8d", "8f"]);
        assert_eq!(arm[RAY_COUNT_AT - 2..RAY_COUNT_AT], ["8b", "87"]);
        assert_eq!(arm[RAY_COUNTER_AT - 2..RAY_COUNTER_AT], ["89", "9f"]);
        assert_eq!(arm[RAY_EXPECTED_AT - 2..RAY_EXPECTED_AT], ["89", "87"]);
        let pose: Vec<&str> = Site::PoseJob.pattern().split_whitespace().collect();
        assert_eq!(pose[POSE_OBJECTS_AT - 3..POSE_OBJECTS_AT], ["8b", "0c", "85"]);
        assert_eq!(pose[POSE_OUTPUTS_AT - 2..POSE_OUTPUTS_AT], ["81", "c6"]);
        assert_eq!(pose[POSE_RECORDS_AT - 1], "05");
    }

    /// Where the frame-store sites sit in the synthetic `.text`.
    const PRODUCER_AT: usize = 0x500;
    const END_AT: usize = 0x800;
    const BEGIN_FN_AT: usize = 0x1200;
    const ALLOC_AT: usize = 0x1900;
    const PUSH_AT: usize = 0x1A00;

    /// What the five frame-store sites name: each counter's address in `.data`, the sizes, and the
    /// hand-off's call target (an offset in `.text`).
    #[derive(Clone)]
    struct Stores {
        producer_count: u32,
        producer_add: u32,
        end_count: u32,
        /// The hand-off's transfer opcode (`e9` tail jump, as retail, or `e8` call) and its target.
        transfer: u8,
        call_to: usize,
        begin_packets: u32,
        list: u32,
        sidecar: u32,
        reset_matrices: u32,
        push_matrices: u32,
        list_sizes: [u32; 2],
        sidecar_sizes: [u32; 2],
        matrix_cap: u32,
        /// The parity the begin-frame writes, the producer reads and the matrix push reads.
        begin_parity: u32,
        producer_parity: u32,
        push_parity: u32,
        packet_array: u32,
        matrix_table: u32,
        list_base: u32,
        sidecar_base: u32,
        /// The class global as the producer's first read (the pattern) and its second read name it.
        draw_class: u32,
        draw_class_read: u32,
        draw_program: u32,
        /// The [`Site::FxManagerInit`] bytes ([`fx_init`]).
        fx_init: Vec<u8>,
        /// The thread attach, its attach callee and that one's monitor attach ([`ATTACH_AT`]).
        attach: Vec<u8>,
        attach_body: Vec<u8>,
        monitor: Vec<u8>,
        /// The [`Site::RayJobsArm`] bytes ([`ray_arm`]).
        ray_arm: Vec<u8>,
        /// The [`Site::PoseJob`] bytes ([`pose_job_bytes`]).
        pose: Vec<u8>,
    }

    /// Where the thread attach, its callee and the monitor attach sit in the synthetic `.text`, and the ray
    /// arm and the pose job.
    const ATTACH_AT: usize = 0x1D00;
    const ATTACH_BODY_AT: usize = 0x1D80;
    const MONITOR_AT: usize = 0x1DA0;
    const RAY_ARM_AT: usize = 0x1E00;
    const POSE_AT: usize = 0x1E80;

    /// A `call rel32` operand at `at` in `b`, whose bytes sit at `b_at` in `.text`, reaching `to`.
    fn put_call(b: &mut [u8], b_at: usize, at: usize, to: usize) {
        let rel = (to as i64 - (b_at + at + 5) as i64) as i32;
        b[at + 1..at + 5].copy_from_slice(&rel.to_le_bytes());
    }

    /// The [`Site::ThreadAttach`] bytes: reads the arena index at `arena`, calls `attach_to`.
    fn thread_attach(arena: u32, attach_to: usize) -> Vec<u8> {
        let mut b = concrete(Site::ThreadAttach, 0x21);
        put(&mut b, THREAD_MEMORY_MANAGER_AT, 0x403208);
        put(&mut b, THREAD_ARENA_INDEX_AT, arena);
        put_call(&mut b, ATTACH_AT, THREAD_ATTACH_CALL_AT, attach_to);
        b
    }

    /// The [`ATTACH_BODY`] bytes, calling `monitor_to`.
    fn attach_body(monitor_to: usize) -> Vec<u8> {
        let mut b: Vec<u8> = ATTACH_BODY.split_whitespace().map(|t| if t == "??" { 0x31 } else { u8::from_str_radix(t, 16).unwrap() }).collect();
        put_call(&mut b, ATTACH_BODY_AT, ATTACH_MONITOR_CALL_AT, monitor_to);
        b
    }

    /// The [`MONITOR_ATTACH`] bytes reading the arena index at `arena` and the monitor index at `monitor`.
    fn monitor_attach(arena: u32, monitor: u32) -> Vec<u8> {
        let mut b: Vec<u8> = MONITOR_ATTACH.split_whitespace().map(|t| if t == "??" { 0x32 } else { u8::from_str_radix(t, 16).unwrap() }).collect();
        put(&mut b, MONITOR_ARENA_INDEX_AT, arena);
        put(&mut b, MONITOR_INDEX_AT, monitor);
        b
    }

    /// The [`Site::RayJobsArm`] bytes: hit tables at `table` and `next`, counter at `counter`, expected
    /// count at `expected`.
    fn ray_arm(table: u32, next: u32, counter: u32, expected: u32) -> Vec<u8> {
        let mut b = concrete(Site::RayJobsArm, 0x23);
        put(&mut b, RAY_TABLE_AT, table);
        put(&mut b, RAY_NEXT_TABLE_AT, next);
        put(&mut b, RAY_COUNT_AT, 0x20008);
        put(&mut b, RAY_COUNTER_AT, counter);
        put(&mut b, RAY_EXPECTED_AT, expected);
        b
    }

    /// The [`Site::PoseJob`] bytes naming `objects`, `records` and `outputs`.
    fn pose_job_bytes(objects: u32, records: u32, outputs: u32) -> Vec<u8> {
        let mut b = concrete(Site::PoseJob, 0x24);
        put(&mut b, POSE_OBJECTS_AT, objects);
        put(&mut b, POSE_RECORDS_AT, records);
        put(&mut b, POSE_OUTPUTS_AT, outputs);
        b
    }

    /// The [`Site::FxManagerInit`] bytes: returns `mgr`, stores the vtable at `vtable_at`, publishes
    /// `published`, zeroes `count`.
    fn fx_init(mgr: u32, count: u32, vtable_at: u32, published: u32) -> Vec<u8> {
        let mut b = concrete(Site::FxManagerInit, 0x44);
        put(&mut b, FX_RETURNED_AT, mgr);
        put(&mut b, FX_VTABLE_STORE_AT, vtable_at);
        put(&mut b, FX_PUBLISHED_AT, published);
        put(&mut b, FX_COUNT_AT, count);
        b
    }

    fn stores() -> Stores {
        Stores {
            producer_count: 0x403030,
            producer_add: 0x403030,
            end_count: 0x403030,
            transfer: 0xe9,
            call_to: BEGIN_FN_AT,
            begin_packets: 0x403030,
            list: 0x403034,
            sidecar: 0x403038,
            reset_matrices: 0x40303c,
            push_matrices: 0x40303c,
            list_sizes: [0x50000; 2],
            sidecar_sizes: [0x20000; 2],
            matrix_cap: 0x1400,
            begin_parity: 0x403050,
            producer_parity: 0x403050,
            push_parity: 0x403050,
            packet_array: 0x1400000,
            matrix_table: 0x1570000,
            list_base: 0x403054,
            sidecar_base: 0x403058,
            draw_class: 0x403060,
            draw_class_read: 0x403060,
            draw_program: 0x40305c,
            fx_init: fx_init(0x403100, 0x40312c, 0x403100, 0x403100),
            attach: thread_attach(0x403200, ATTACH_BODY_AT),
            attach_body: attach_body(MONITOR_AT),
            monitor: monitor_attach(0x403200, 0x403204),
            ray_arm: ray_arm(0x32060, 0x54060, 0x5c8b0, 0x5c8b4),
            pose: pose_job_bytes(0x403300, 0x403340, 0x403380),
        }
    }

    fn put(b: &mut [u8], at: usize, v: u32) {
        b[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The frame-store sites written into `text` (already at least `PUSH_AT` long).
    fn place_stores(text: &mut Vec<u8>, s: &Stores) {
        let mut producer = concrete(Site::PacketProducer, 0x66);
        put(&mut producer, PACKET_COUNT_AT, s.producer_count);
        producer.resize(PACKET_COUNT_ADD_AT, 0x90);
        producer[PACKET_PARITY_AT..PACKET_PARITY_AT + 2].copy_from_slice(&[0x8b, 0x2d]);
        put(&mut producer, PACKET_PARITY_AT + 2, s.producer_parity);
        producer[PACKET_STRIDE_AT..PACKET_STRIDE_AT + 3].copy_from_slice(&[0x6b, 0xc0, 0x58]);
        producer[PACKET_ARRAY_AT] = 0x05;
        put(&mut producer, PACKET_ARRAY_AT + 1, s.packet_array);
        put(&mut producer, PACKET_CLASS_AT, s.draw_class);
        producer[PACKET_PROGRAM_READ_AT..PACKET_PROGRAM_READ_AT + 3].copy_from_slice(&[0x0f, 0xb7, 0x15]);
        put(&mut producer, PACKET_PROGRAM_READ_AT + 3, s.draw_program);
        producer[PACKET_CLASS_READ_AT..PACKET_CLASS_READ_AT + 2].copy_from_slice(&[0x8a, 0x15]);
        put(&mut producer, PACKET_CLASS_READ_AT + 2, s.draw_class_read);
        producer.extend([0x01, 0x1d]);
        producer.extend(s.producer_add.to_le_bytes());
        let mut end = concrete(Site::PacketFrameEnd, 0x88);
        put(&mut end, FRAME_END_COUNT_AT, s.end_count);
        end.resize(FRAME_END_BEGIN_CALL_AT, 0x90);
        end.push(s.transfer);
        let rel = (s.call_to as i64 - (END_AT + FRAME_END_BEGIN_CALL_AT + 5) as i64) as i32;
        end.extend(rel.to_le_bytes());
        let mut begin = concrete(Site::FrameBegin, 0x99);
        put(&mut begin, BEGIN_PACKETS_AT, s.begin_packets);
        put(&mut begin, BEGIN_LIST_AT, s.list);
        put(&mut begin, BEGIN_SIDECAR_AT, s.sidecar);
        put(&mut begin, BEGIN_PARITY_AT, s.begin_parity);
        put(&mut begin, BEGIN_LIST_BASE_AT, s.list_base);
        let mut side = vec![0xa3];
        side.extend(s.sidecar_base.to_le_bytes());
        let mut reset = vec![0x66, 0xc7, 0x05];
        reset.extend(s.reset_matrices.to_le_bytes());
        reset.extend([0x02, 0x00]);
        let mut alloc = concrete(Site::StoreAlloc, 0x11);
        for (at, v) in ALLOC_LIST_AT.into_iter().zip(s.list_sizes).chain(ALLOC_SIDECAR_AT.into_iter().zip(s.sidecar_sizes)) {
            put(&mut alloc, at, v);
        }
        let mut push = concrete(Site::MatrixIndex, 0x22);
        put(&mut push, MATRIX_COUNTER_AT, s.push_matrices);
        put(&mut push, MATRIX_COUNTER_STORE_AT, s.push_matrices);
        put(&mut push, MATRIX_CAP_AT, s.matrix_cap);
        put(&mut push, MATRIX_PARITY_AT, s.push_parity);
        put(&mut push, MATRIX_BASE_AT, s.matrix_table);
        let site = BEGIN_FN_AT + BEGIN_SITE_IN_FUNCTION as usize;
        let reset_at = BEGIN_FN_AT + BEGIN_MATRIX_RESET_IN_FUNCTION as usize;
        let side_at = BEGIN_FN_AT + BEGIN_SIDECAR_BASE_IN_FUNCTION as usize;
        for (at, bytes) in [(PRODUCER_AT, producer), (END_AT, end), (side_at, side), (site, begin), (reset_at, reset), (ALLOC_AT, alloc), (PUSH_AT, push)] {
            text[at..at + bytes.len()].copy_from_slice(&bytes);
        }
    }

    /// The [`Site::CellsChangeRing`] bytes with counter at `counter` and ring at `counter + 8`.
    fn cells_ring(counter: u32) -> Vec<u8> {
        let mut b = concrete(Site::CellsChangeRing, 0x55);
        b[CELLS_COUNTER_AT..CELLS_COUNTER_AT + 4].copy_from_slice(&counter.to_le_bytes());
        b[CELLS_RING_AT..CELLS_RING_AT + 4].copy_from_slice(&(counter + 8).to_le_bytes());
        b[CELLS_COUNTER_STORE_AT..CELLS_COUNTER_STORE_AT + 4].copy_from_slice(&counter.to_le_bytes());
        b
    }

    /// The [`Site::JobWait`] bytes with control blocks at `blocks`.
    fn job_wait(blocks: u32) -> Vec<u8> {
        let mut b = concrete(Site::JobWait, 0x44);
        b[JOB_WAIT_BLOCK_AT..JOB_WAIT_BLOCK_AT + 4].copy_from_slice(&blocks.to_le_bytes());
        b
    }

    /// The pattern's fixed bytes, with every wildcard filled by `fill`.
    fn concrete(s: Site, fill: u8) -> Vec<u8> {
        s.pattern().split_ascii_whitespace().map(|t| if t == "??" { fill } else { u8::from_str_radix(t, 16).unwrap() }).collect()
    }

    /// The [`Site::JobRegister`] bytes: count global `count`, handler tables `cpu0` and `cpu1`.
    fn job_register(count: u32, cpu0: u32, cpu1: u32) -> Vec<u8> {
        let mut b = concrete(Site::JobRegister, 0x33);
        for (at, v) in [
            (JOB_COUNT_AT, count),
            (JOB_CPU0_HANDLER_AT, cpu0),
            (JOB_CPU0_HASH_AT, cpu0 + 4),
            (JOB_CPU1_HANDLER_AT, cpu1),
            (JOB_CPU1_HASH_AT, cpu1 + 4),
            (JOB_COUNT_STORE_AT, count),
        ] {
            b[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// `.text` holding RunFrame at +0x40, BindDevice at +0x100 reading the globals `d3d` and `rs`,
    /// JobRegister at +0x200 (`reg`), JobWait at +0x300 (`wait`), CellsChangeRing at +0x400 (`ring`),
    /// the frame-store sites of [`stores`], SqrtF32 at +0x1B00 and CopyVec3 at +0x1B20; a `.data` at
    /// 0x403000 of 0x400 bytes.
    fn image_with(d3d: u32, rs: u32, reg: Vec<u8>, wait: Vec<u8>, ring: Vec<u8>) -> Vec<u8> {
        image_with_stores(d3d, rs, reg, wait, ring, &stores())
    }

    fn image_with_stores(d3d: u32, rs: u32, reg: Vec<u8>, wait: Vec<u8>, ring: Vec<u8>, s: &Stores) -> Vec<u8> {
        let mut text = vec![0xcc; 0x40];
        text.extend(concrete(Site::RunFrame, 0x5a));
        text.resize(0x100, 0xcc);
        let mut bind = concrete(Site::BindDevice, 0x77);
        bind[BIND_D3D_GLOBAL_AT..BIND_D3D_GLOBAL_AT + 4].copy_from_slice(&d3d.to_le_bytes());
        bind[BIND_RENDER_SYSTEM_AT..BIND_RENDER_SYSTEM_AT + 4].copy_from_slice(&rs.to_le_bytes());
        text.extend(bind);
        text.resize(0x200, 0xcc);
        text.extend(reg);
        text.resize(0x300, 0xcc);
        text.extend(wait);
        text.resize(0x400, 0xcc);
        text.extend(ring);
        text.resize(0x1B00, 0xcc);
        place_stores(&mut text, s);
        text.extend(concrete(Site::SqrtF32, 0));
        text.resize(0x1B20, 0xcc);
        text.extend(concrete(Site::CopyVec3, 0));
        text.resize(0x1B40, 0xcc);
        text.extend(concrete(Site::FxStep, 0));
        text.resize(0x1C00, 0xcc);
        text.extend(s.fx_init.clone());
        for (at, bytes) in [(ATTACH_AT, &s.attach), (ATTACH_BODY_AT, &s.attach_body), (MONITOR_AT, &s.monitor), (RAY_ARM_AT, &s.ray_arm), (POSE_AT, &s.pose)] {
            text.resize(at, 0xcc);
            text.extend(bytes.iter().copied());
        }
        // `.frame` holds both parities of the packet array (0x1400000) and of the matrix table (0x1570000), clear
        // of the addresses the other tests use as outside the image.
        synth::pe(0x400000, &[(".text", 0x1000, text), (".data", 0x3000, vec![0; 0x400]), (".frame", 0x1000000, vec![0; 0x300000])])
    }

    fn image(d3d: u32, rs: u32) -> Vec<u8> {
        image_with(
            d3d,
            rs,
            job_register(0x403010, 0x40304c, 0x40304c + JOB_BLOCK_STRIDE),
            job_wait(0x403040),
            cells_ring(0x403020),
        )
    }

    #[test]
    fn the_sites_resolve_and_name_the_render_system_global_and_the_job_tables() {
        let file = image(0x403004, 0x403008);
        let s = resolve(&Image::from_file(&file).unwrap()).unwrap();
        assert_eq!(s.va(Site::RunFrame), 0x401040);
        assert_eq!(s.va(Site::BindDevice), 0x401100);
        assert_eq!(s.va(Site::JobRegister), 0x401200);
        assert_eq!(s.va(Site::JobWait), 0x401300);
        assert_eq!(s.va(Site::CellsChangeRing), 0x401400);
        assert_eq!(s.render_system(), 0x403008);
        assert_eq!(s.jobs(), JobTables { count: 0x403010, handlers: [0x40304c, 0x403178] });
        assert_eq!(s.cells_change(), CellsChangeRing { counter: 0x403020, ring: 0x403028 });
        assert_eq!(s.cells_change().critical_section(), 0x403008);
        assert_eq!(s.va(Site::PacketProducer), 0x401500);
        assert_eq!(s.va(Site::PacketFrameEnd), 0x401800);
        assert_eq!(s.va(Site::FrameBegin), 0x402200 + BEGIN_SITE_IN_FUNCTION);
        assert_eq!(s.va(Site::StoreAlloc), 0x402900);
        assert_eq!(s.va(Site::MatrixIndex), 0x402a00);
        assert_eq!(s.va(Site::SqrtF32), 0x402b00);
        assert_eq!(s.va(Site::CopyVec3), 0x402b20);
        assert_eq!(s.va(Site::FxStep), 0x402b40);
        assert_eq!(s.va(Site::FxManagerInit), 0x402c00);
        assert_eq!(s.fx_live_count(), 0x40312c);
        assert_eq!(s.va(Site::ThreadAttach), 0x402d00);
        assert_eq!(s.thread_memory(), ThreadMemory { attach: 0x402d00, memory_manager: 0x403208, arena_index: 0x403200, monitor_index: 0x403204 });
        assert_eq!(s.va(Site::RayJobsArm), 0x402e00);
        assert_eq!(s.ray_jobs(), RayJobs { count: 0x20008, counter: 0x5c8b0, table: 0x32060, table_end: 0x54060 });
        assert_eq!(s.va(Site::PoseJob), 0x402e80);
        assert_eq!(s.pose_job(), PoseJob { objects: 0x403300, records: 0x403340, outputs: 0x403380 });
        assert_eq!(
            s.frame_stores(),
            FrameStores {
                begin: 0x402200,
                packets: 0x403030,
                packet_cap: 0x2000,
                list_dwords: 0x403034,
                list_bytes: 0x50000,
                sidecar_bytes_used: 0x403038,
                sidecar_bytes: 0x20000,
                matrices: 0x40303c,
                matrix_cap: 0x1400,
                parity: 0x403050,
                packet_array: 0x1400000,
                packet_bytes: 0x58,
                matrix_table: 0x1570000,
                list_base: 0x403054,
                sidecar_base: 0x403058,
                draw_program: 0x40305c,
                draw_class: 0x403060,
            }
        );
    }

    #[test]
    fn the_frame_store_sites_must_name_one_set_of_counters() {
        let check = |s: Stores| {
            let file = image_with_stores(0x403004, 0x403008, job_register(0x403010, 0x40304c, 0x403178), job_wait(0x403040), cells_ring(0x403020), &s);
            resolve(&Image::from_file(&file).unwrap()).unwrap_err().to_string()
        };
        let e = check(Stores { producer_add: 0x403038, ..stores() });
        assert!(e.contains("not add [0x403030], ebx"), "{e}");
        let e = check(Stores { end_count: 0x40303c, ..stores() });
        assert!(e.contains("the frame hand-off reads 0x40303c"), "{e}");
        let e = check(Stores { call_to: BEGIN_FN_AT + 0x10, ..stores() });
        assert!(e.contains("the hand-off calls 0x402210"), "{e}");
        let e = check(Stores { transfer: 0x90, ..stores() });
        assert!(e.contains("is 0x90, not call or jmp rel32"), "{e}");
        let as_call = image_with_stores(
            0x403004,
            0x403008,
            job_register(0x403010, 0x40304c, 0x403178),
            job_wait(0x403040),
            cells_ring(0x403020),
            &Stores { transfer: 0xe8, ..stores() },
        );
        assert_eq!(resolve(&Image::from_file(&as_call).unwrap()).unwrap().frame_stores().begin, 0x402200, "a call reaches the begin-frame too");
        let e = check(Stores { begin_packets: 0x403034, ..stores() });
        assert!(e.contains("the begin-frame zeroes 0x403034"), "{e}");
        let e = check(Stores { push_matrices: 0x403038, ..stores() });
        assert!(e.contains("the matrix push uses 0x403038"), "{e}");
        let e = check(Stores { sidecar_sizes: [0x20000, 0x40000], ..stores() });
        assert!(e.contains("two sidecar paths take 0x20000 and 0x40000"), "{e}");
        let e = check(Stores { list: 0xc00000, ..stores() });
        assert!(e.contains("the list cursor 0xc00000 is not in the image"), "{e}");
        let e = check(Stores { producer_parity: 0x403054, ..stores() });
        assert!(e.contains("not mov ebp, [0x403050]"), "{e}");
        let e = check(Stores { push_parity: 0x403054, ..stores() });
        assert!(e.contains("the matrix push reads the parity at 0x403054"), "{e}");
        let e = check(Stores { matrix_table: 0x1670000, ..stores() });
        assert!(e.contains("the matrix table's end"), "{e}");
        let e = check(Stores { draw_class_read: 0x403064, ..stores() });
        assert!(e.contains("not mov dl, [0x403060]"), "{e}");
        let e = check(Stores { draw_program: 0x900000, ..stores() });
        assert!(e.contains("the draw program 0x900000 is not in the image"), "{e}");
    }

    #[test]
    fn the_fx_manager_init_must_name_one_manager_and_its_count() {
        let check = |init: Vec<u8>| {
            let s = Stores { fx_init: init, ..stores() };
            let file = image_with_stores(0x403004, 0x403008, job_register(0x403010, 0x40304c, 0x403178), job_wait(0x403040), cells_ring(0x403020), &s);
            resolve(&Image::from_file(&file).unwrap()).unwrap_err().to_string()
        };
        let e = check(fx_init(0x403100, 0x40312c, 0x403104, 0x403100));
        assert!(e.contains("returns the manager 0x403100 but stores its vtable at 0x403104"), "{e}");
        let e = check(fx_init(0x403100, 0x40312c, 0x403100, 0x403108));
        assert!(e.contains("but publishes 0x403108"), "{e}");
        let e = check(fx_init(0x403100, 0x403128, 0x403100, 0x403100));
        assert!(e.contains("zeroes 0x403128, not the count"), "{e}");
        let e = check(fx_init(0x900000, 0x90002c, 0x900000, 0x900000));
        assert!(e.contains("the count 0x90002c is not in the image"), "{e}");
    }

    #[test]
    fn the_routing_sites_must_name_consistent_operands() {
        let check = |s: Stores| {
            let file = image_with_stores(0x403004, 0x403008, job_register(0x403010, 0x40304c, 0x403178), job_wait(0x403040), cells_ring(0x403020), &s);
            resolve(&Image::from_file(&file).unwrap()).unwrap_err().to_string()
        };
        let e = check(Stores { attach: thread_attach(0x403200, ATTACH_BODY_AT + 4), ..stores() });
        assert!(e.contains("calls 0x402d84 at 0x402d3b, which is not the thread-memory attach"), "{e}");
        let e = check(Stores { attach_body: attach_body(MONITOR_AT + 1), ..stores() });
        assert!(e.contains("which is not the monitor attach"), "{e}");
        let e = check(Stores { monitor: monitor_attach(0x403208, 0x403204), ..stores() });
        assert!(e.contains("reads the arena index at 0x403200, but its monitor attach 0x402da0 reads it at 0x403208"), "{e}");
        let e = check(Stores { monitor: monitor_attach(0x403200, 0x403200), ..stores() });
        assert!(e.contains("both at 0x403200"), "{e}");
        let e = check(Stores { attach: thread_attach(0x900000, ATTACH_BODY_AT), monitor: monitor_attach(0x900000, 0x403204), ..stores() });
        assert!(e.contains("the arena index 0x900000 is not in the image"), "{e}");
        let e = check(Stores { ray_arm: ray_arm(0x32060, 0x54060, 0x5c8b0, 0x5c8b8), ..stores() });
        assert!(e.contains("stores the expected count at +0x5c8b8, not right after the counter at +0x5c8b0"), "{e}");
        let e = check(Stores { ray_arm: ray_arm(0x54060, 0x32060, 0x5c8b0, 0x5c8b4), ..stores() });
        assert!(e.contains("does not follow the first"), "{e}");
        let e = check(Stores { pose: pose_job_bytes(0x403300, 0x900000, 0x403380), ..stores() });
        assert!(e.contains("the records 0x900000 are not in the image"), "{e}");
    }

    #[test]
    fn job_wait_must_use_the_control_blocks_of_the_handler_tables() {
        let file = image_with(
            0x403004,
            0x403008,
            job_register(0x403010, 0x40304c, 0x403178),
            job_wait(0x403044),
            cells_ring(0x403020),
        );
        let e = resolve(&Image::from_file(&file).unwrap()).unwrap_err().to_string();
        assert!(e.contains("control blocks are at 0x403044") && e.contains("puts them at 0x403040"), "{e}");
    }

    #[test]
    fn cells_change_ring_names_a_counter_and_a_ring_8_bytes_apart() {
        let check = |ring: Vec<u8>| {
            resolve(
                &Image::from_file(&image_with(0x403004, 0x403008, job_register(0x403010, 0x40304c, 0x403178), job_wait(0x403040), ring))
                    .unwrap(),
            )
            .unwrap_err()
            .to_string()
        };
        // Reads counter at one address, writes it to another.
        let mut mismatched = cells_ring(0x403020);
        mismatched[CELLS_COUNTER_STORE_AT..CELLS_COUNTER_STORE_AT + 4].copy_from_slice(&0x403024u32.to_le_bytes());
        assert!(check(mismatched).contains("writes it at 0x403024"));
        // Ring is not 8 bytes after the counter.
        let mut split = cells_ring(0x403020);
        split[CELLS_RING_AT..CELLS_RING_AT + 4].copy_from_slice(&0x403030u32.to_le_bytes());
        assert!(check(split).contains("is not 8 bytes after"));
        // Counter is outside the image.
        assert!(check(cells_ring(0x900000)).contains("not in the image"));
    }

    #[test]
    fn job_register_must_name_one_count_and_two_tables_a_block_apart() {
        let check = |reg: Vec<u8>| {
            resolve(
                &Image::from_file(&image_with(0x403004, 0x403008, reg, job_wait(0x403040), cells_ring(0x403020))).unwrap(),
            )
            .unwrap_err()
            .to_string()
        };
        let e = check(job_register(0x403010, 0x40304c, 0x40304c + 0x100));
        assert!(e.contains("not one 300-byte control block apart"), "{e}");
        let mut other_count = job_register(0x403010, 0x40304c, 0x403178);
        other_count[JOB_COUNT_STORE_AT..JOB_COUNT_STORE_AT + 4].copy_from_slice(&0x403014u32.to_le_bytes());
        assert!(check(other_count).contains("writes it to 0x403014"));
        let mut skewed = job_register(0x403010, 0x40304c, 0x403178);
        skewed[JOB_CPU1_HASH_AT..JOB_CPU1_HASH_AT + 4].copy_from_slice(&0x403180u32.to_le_bytes());
        assert!(check(skewed).contains("cpu 1's hash store"));
        let e = check(job_register(0x403010, 0x40334c, 0x40334c + JOB_BLOCK_STRIDE));
        assert!(e.contains("cpu 1's last handler") && e.contains("is not in the image"), "{e}");
    }

    #[test]
    fn bind_device_must_read_adjacent_globals_inside_the_image() {
        let e = resolve(&Image::from_file(&image(0x403004, 0x40300c)).unwrap()).unwrap_err();
        assert!(e.to_string().contains("does not follow the IDirect3D9 global"), "{e}");
        let e = resolve(&Image::from_file(&image(0x500000, 0x500004)).unwrap()).unwrap_err();
        assert!(e.to_string().contains("is not in the image"), "{e}");
    }

    #[test]
    fn a_missing_or_doubled_site_reports_its_count() {
        let empty = synth::pe(0x400000, &[(".text", 0x1000, vec![0xcc; 64])]);
        let e = resolve(&Image::from_file(&empty).unwrap()).unwrap_err();
        assert_eq!(
            e,
            ProfilerSitesError::Matches(vec![
                (Site::RunFrame, 0),
                (Site::BindDevice, 0),
                (Site::JobRegister, 0),
                (Site::JobWait, 0),
                (Site::CellsChangeRing, 0),
                (Site::PacketProducer, 0),
                (Site::PacketFrameEnd, 0),
                (Site::FrameBegin, 0),
                (Site::StoreAlloc, 0),
                (Site::MatrixIndex, 0),
                (Site::SqrtF32, 0),
                (Site::CopyVec3, 0),
                (Site::FxStep, 0),
                (Site::FxManagerInit, 0),
                (Site::ThreadAttach, 0),
                (Site::RayJobsArm, 0),
                (Site::PoseJob, 0)
            ])
        );
        assert!(e.to_string().contains("RunFrame=0 match(es)"), "{e}");

        let mut text = concrete(Site::RunFrame, 0);
        text.extend(concrete(Site::RunFrame, 0xff));
        for s in &Site::ALL[1..] {
            text.extend(concrete(*s, 0));
        }
        let doubled = synth::pe(0x400000, &[(".text", 0x1000, text)]);
        let e = resolve(&Image::from_file(&doubled).unwrap()).unwrap_err();
        assert_eq!(
            e,
            ProfilerSitesError::Matches(vec![
                (Site::RunFrame, 2),
                (Site::BindDevice, 1),
                (Site::JobRegister, 1),
                (Site::JobWait, 1),
                (Site::CellsChangeRing, 1),
                (Site::PacketProducer, 1),
                (Site::PacketFrameEnd, 1),
                (Site::FrameBegin, 1),
                (Site::StoreAlloc, 1),
                (Site::MatrixIndex, 1),
                (Site::SqrtF32, 1),
                (Site::CopyVec3, 1),
                (Site::FxStep, 1),
                (Site::FxManagerInit, 1),
                (Site::ThreadAttach, 1),
                (Site::RayJobsArm, 1),
                (Site::PoseJob, 1)
            ])
        );
    }
}
