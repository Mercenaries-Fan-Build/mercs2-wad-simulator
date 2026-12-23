//! The game's own co-op replication of faction relations, carried weapons, script layers and the 512 records of 64
//! bytes, exe `0x6F8BB0..0x6FA880`.
//!
//! Three static objects take part. The layer records are the 902 slots of [`NetStateTable`] (vtable `0xBB0A34`): slots
//! 900 and 901 open and close a layer event group. The faction block is the static `0xF77C98` with the masks of players
//! still owed a send. The 64-byte records are entries of the event queue (vtable `0xBB0A74`).
//!
//! Callees that no port has are methods of the host traits, each documented with its address. Critical sections are not
//! modelled. Where the exe indexes past an array, the port prints a line and leaves that element alone.

use crate::event_queue::{EventEntry, PAYLOAD_BYTES};
use crate::net_state::{resolve_word, ChannelHost, ChannelSlot, NetStateTable, SlotMessage, InventoryHost};

/// Pairs the faction block holds (`+4..+0x204` of `0xF77C98`, eight bytes each).
pub const FACTION_PAIRS: usize = 64;
/// Bytes at `0xF78008` the host's relation messages tick off (`0x6F8E52`: `mov ecx,9`).
pub const RELATION_PARTS: usize = 9;
/// Bytes of a faction message on the sender's stack: the type word and `0x44` payload bytes (`0x6F8E07`).
pub const FACTION_MESSAGE: usize = 0x48;
/// The slot `0x6F9BF0` writes, and the id it gives it (`0x6F9C6C`: `0x384`).
pub const BEGIN_SLOT: u16 = 0x384;
/// The slot `0x6F9C90` writes, and the id it gives it (`0x6F9CDB`: `0x385`).
pub const END_SLOT: u16 = 0x385;
/// The state hash at `[[0x1175C7C]+4]` under which a client's `0x6F9BF0` posts no event (`0x6F9C0A`).
pub const QUIET_STATE: u32 = 0x96FB_0F27;
/// The event a client's `0x6F9BF0` posts (`0x6F9C1E`).
pub const GROUP_BEGUN_EVENT: u32 = 0x7E28_9119;
/// The name hash of the script function the three layer handlers call (`0x6F982A`).
pub const LAYER_CALL: u32 = 0xE6B8_1A54;
/// `[0xB9C174]`: the squared distance within which `0x6F9670` takes an existing object.
pub const NEAR_SQUARED: f32 = 10.0;
/// `edi` at `0x6F9D70`'s call of `0x6BA070` (`0x6F9DA8`), which `0x6BA070` hands on to `0x6BB730` in `eax`.
pub const LAYER_SEND_EDI: u32 = 1;
/// The two words `0x6FA5E0` asks `0x8732D0` for (`0x6FA851`, `0x6FA859`); the second is the hash of the mesh chunk.
pub const RESOURCE: [u32; 2] = [0x5B9D_E759, 0x5B72_4250];

/// The reference of a handle word without the player form, as `0x6B4FA0` resolves it: with bit 30 set, element
/// `w & 0x3FFFFFFF` of the table behind `[0x1176140]` (`0` with no table or past `0x1FF`); otherwise the low 30 bits.
pub fn resolve_ref(w: u32, table: Option<&[u32]>) -> u32 {
    let low = w & 0x3FFF_FFFF;
    if w & 0x4000_0000 == 0 {
        return low;
    }
    match table {
        Some(t) if low <= 0x1FF => t.get(low as usize).copied().unwrap_or(0),
        _ => 0,
    }
}

/// The faction block `0xF77C98` (`0x244` bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactionRecords {
    /// `+0`: pairs in use.
    pub count: u8,
    /// `+4`: a handle word and a value each.
    pub pairs: [[u32; 2]; FACTION_PAIRS],
    /// `+0x204`: one byte per pair, set when a message has carried it.
    pub sent: [u8; FACTION_PAIRS],
}

impl Default for FactionRecords {
    fn default() -> FactionRecords {
        FactionRecords { count: 0, pairs: [[0; 2]; FACTION_PAIRS], sent: [0; FACTION_PAIRS] }
    }
}

/// The faction replication globals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactionSync {
    /// `0xF77C98`.
    pub records: FactionRecords,
    /// `0xF77A48`: a second block of the same size, cleared with the first.
    pub second: [u8; 0x244],
    /// `0xF77EE8` (`0x12C` bytes); the last twelve start at `0xF78008`.
    pub relations: [u8; 0x12C],
    /// `0xEDAD25`: players still owed the relation messages, one bit each.
    pub owed_relations: u8,
    /// `0xEDAD26`: players still owed the record messages.
    pub owed_records: u8,
    /// `0xED27FF`: a mask set and cleared with `0xEDAD25`.
    pub owed_27ff: u8,
    /// `0xEDAD27`: the same.
    pub owed_ad27: u8,
    /// `0x117618A`: cleared when a client has applied the records.
    pub flag_118a: u8,
}

impl Default for FactionSync {
    fn default() -> FactionSync {
        FactionSync {
            records: FactionRecords::default(),
            second: [0; 0x244],
            relations: [0; 0x12C],
            owed_relations: 0,
            owed_records: 0,
            owed_27ff: 0,
            owed_ad27: 0,
            flag_118a: 0,
        }
    }
}

/// The offset of `0xF78008` in [`FactionSync::relations`].
const PARTS_AT: usize = 0x120;

/// What `0x6F8D90` and `0x6F9C90` read of a player object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncPlayer {
    /// `+0x20`: the character.
    pub character: u32,
    /// `+0x30`: `0xFFFFFFFF` skips the player.
    pub word_30: u32,
    /// `+0x58`: `0` marks the player of this machine.
    pub byte_58: u8,
}

/// The player objects.
pub trait PlayerTable {
    /// `0x6CDAC0`: the number of player slots in use.
    fn player_count(&mut self) -> i32;
    /// `0x6CDAF0(i)`: the player object, `None` when it returns 0.
    fn player(&mut self, i: i32) -> Option<SyncPlayer>;
}

/// What the faction functions call outside this file. [`InventoryHost::object_key`] is the player lookup
/// [`resolve_word`] makes for a handle word with bit 31 set.
pub trait FactionHost: PlayerTable + InventoryHost {
    /// `0x6CDC90` (a jump through a SecuROM slot): `0x6F8BB0` goes on only when `AL` is not 0.
    fn may_apply(&mut self) -> bool;
    /// `0x432740` (`edi` = the value a handle word stands for): not 0.
    fn is_present(&mut self, value: u32) -> bool;
    /// `0x423D10` (`esi` = the record): posts the three words into the message ring.
    fn post_message(&mut self, record: [u32; 3]);
    /// `0x6F8410` (`ecx` = the message): writes the next relation message. It reads the part bytes `0xF78008` of
    /// `sync`'s relations.
    fn fill_relations(&mut self, sync: &FactionSync, message: &mut [u8; FACTION_MESSAGE]);
    /// `0x6F8650` (`eax` = the message): writes the next record message from the records and their sent bytes.
    fn fill_records(&mut self, sync: &FactionSync, message: &mut [u8; FACTION_MESSAGE]);
    /// `0x6F86E0` (`eax` = the message): sets the sent byte of every pair the message carries (it resolves handle words
    /// through `table`, the one behind `[0x1176140]`); true when every pair in use is then sent.
    fn records_done(
        &mut self,
        sync: &mut FactionSync,
        table: Option<&[u32]>,
        message: &[u8; FACTION_MESSAGE],
    ) -> bool;
    /// `0x6BA0F0(message)` with `edi` = the player the message is for: the net object accepts the message.
    fn send_faction(&mut self, player: i32, message: &[u8; FACTION_MESSAGE]) -> bool;
}

impl FactionSync {
    /// `0x6F8CC0` (the vtable slot at `0xBD18B4`): clears the two blocks, the relation bytes and the four masks.
    pub fn reset(&mut self) {
        self.records = FactionRecords::default();
        self.second = [0; 0x244];
        self.relations = [0; 0x12C];
        self.clear_owed();
    }

    /// `0x6F8D10`: clears the four masks of players owed a send.
    pub fn clear_owed(&mut self) {
        self.owed_records = 0;
        self.owed_relations = 0;
        self.owed_27ff = 0;
        self.owed_ad27 = 0;
    }

    /// `0x6F8D30` (`cl` = the player, one stack byte): marks the player owed the records, and with `all` the relations and
    /// the other two masks; then clears the nine bytes at `0xF78008` and the sent byte of every pair in use. The mask is
    /// `1 << player` in a byte (`shl al,cl`).
    pub fn owe(&mut self, player: u8, all: bool) {
        let mask = (1u32 << (player & 31)) as u8;
        self.owed_records |= mask;
        if all {
            self.owed_relations |= mask;
            self.owed_27ff |= mask;
            self.owed_ad27 |= mask;
        }
        self.relations[PARTS_AT..PARTS_AT + RELATION_PARTS].fill(0);
        let count = usize::from(self.records.count);
        if count > FACTION_PAIRS {
            println!("layer sync: 0x6F8D30 count {count} is past the {FACTION_PAIRS} pairs: the exe writes beyond the block");
        }
        for byte in self.records.sent.iter_mut().take(count) {
            *byte = 0;
        }
    }

    /// `0x6F8BB0`: on a client (`[0xDFBD77]`), when `0x6CDC90` allows it: if every pair's handle word is known to
    /// `0x6C6170` and present for `0x432740`, posts `{entity, value, 0}` for each pair and clears the block and
    /// `0x117618A`; otherwise does nothing. A handle word with bit 31 set names a player's character.
    pub fn apply_staged(&mut self, client: bool, table: Option<&[u32]>, host: &mut dyn FactionHost) {
        if !client || !host.may_apply() {
            return;
        }
        let count = usize::from(self.records.count);
        if count > FACTION_PAIRS {
            println!("layer sync: 0x6F8BB0 count {count} is past the {FACTION_PAIRS} pairs: the exe reads beyond the block");
        }
        for pair in self.records.pairs.iter().take(count) {
            // `0x6C6170`
            let value = resolve_word(pair[0], table, host);
            if value == 0 || !host.is_present(value) {
                return;
            }
        }
        for pair in self.records.pairs.iter().take(count) {
            // `0x6F8C20..0x6F8C71`, the same code inline
            let entity = resolve_word(pair[0], table, host);
            host.post_message([entity, pair[1], 0]);
        }
        self.records = FactionRecords::default();
        self.flag_118a = 0;
    }

    /// `0x6F8D90`: on the server (`[0xDFBD78]`) with more than one player, for players 0 and 1 that have joined and are
    /// not this machine's: sends the next relation message when the player is owed the relations, clearing the bit once
    /// all nine parts are ticked, then the next record message when the player is owed the records. A refused send ends
    /// that player's turn. `table` is the one behind `[0x1176140]`, which `0x6F86E0` reads.
    pub fn send_owed(&mut self, server: bool, table: Option<&[u32]>, host: &mut dyn FactionHost) {
        if !server || host.player_count() <= 1 {
            return;
        }
        for i in 0..2 {
            if host.player(i).is_none_or(|p| p.word_30 == u32::MAX) {
                continue;
            }
            if host.player(i).is_some_and(|p| p.word_30 != u32::MAX && p.byte_58 == 0) {
                continue;
            }
            let bit = 1u8 << i;
            if self.owed_relations & bit != 0 {
                let mut message = [0u8; FACTION_MESSAGE];
                host.fill_relations(self, &mut message);
                if host.player_count() > 1 && !host.send_faction(i, &message) {
                    continue;
                }
                let part = PARTS_AT + usize::from(message[4]);
                match self.relations.get_mut(part) {
                    Some(byte) => *byte = 1,
                    None => println!("layer sync: 0x6F8D90 part {} is past the relation bytes: the exe writes beyond", message[4]),
                }
                if self.relations[PARTS_AT..PARTS_AT + RELATION_PARTS].iter().all(|b| *b != 0) {
                    self.owed_relations &= !bit;
                }
            }
            if self.owed_records & bit != 0 {
                let mut message = [0u8; FACTION_MESSAGE];
                host.fill_records(self, &mut message);
                if host.player_count() > 1 && !host.send_faction(i, &message) {
                    continue;
                }
                if host.records_done(self, table, &message) {
                    self.owed_records &= !bit;
                }
            }
        }
    }
}

/// The two bytes that say a layer event group is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventGroupFlags {
    /// `0x117618B`: set and cleared by a machine that is not a client.
    pub host: u8,
    /// `0x1176190`: set and cleared by a client.
    pub client: u8,
}

/// The role bytes `0x6F9BF0` and `0x6F9C90` read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Roles {
    /// `[0xDFBD77]`.
    pub client: bool,
    /// `[0xDFBD78]`.
    pub server: bool,
}

/// The stack words `0x6F9BF0` and `0x6F9C90` copy without having written them. The exe's values are whatever earlier
/// calls left on its stack; the port's caller states them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StaleWords {
    /// The word that becomes slot 900's or 901's key.
    pub key: u32,
    /// The half word the slot's flags are built from: bits 4..15 are kept.
    pub flags: u16,
    /// The second word of the event a client posts.
    pub event: u32,
}

/// What `0x6F9BF0` and `0x6F9C90` call outside this file.
pub trait GroupHost: PlayerTable {
    /// `0x4BDD10` (`esi` = the event `{hash, word, 0, 0}`).
    fn post_event(&mut self, event: [u32; 4]);
    /// The byte `+0x461` of player `i`'s object = 1 (`0x6F9D27`).
    fn mark_player(&mut self, i: i32);
    /// `0x6BA2B0` (`al` = 0, `ecx` = `i`): marks the player owed a send.
    fn owe_player(&mut self, i: i32);
}

/// Fills slot `id` of the table as the two group functions do: the stale key, the id, flags of kind 3 with bit `0x8`
/// over the stale bits, and bit 1 of `+0x14`.
fn queue_group_slot(table: &mut NetStateTable, id: u16, stale: StaleWords) {
    let Some(slot) = table.slots.get_mut(usize::from(id)) else {
        println!("layer sync: the net state table has no slot {id}");
        return;
    };
    slot.key = stale.key;
    slot.id = id;
    slot.flags = (stale.flags & 0xFFFB) | 0xB;
    slot.flags_14 |= 0x2;
}

/// `0x6F9BF0`, the worker of `Net.BeginLayerEventGroup`: on a client sets `0x1176190` and, unless the state hash is
/// [`QUIET_STATE`], posts [`GROUP_BEGUN_EVENT`]; otherwise sets `0x117618B` and on the server queues slot 900.
pub fn begin_layer_event_group(
    flags: &mut EventGroupFlags,
    roles: Roles,
    state_hash: u32,
    table: &mut NetStateTable,
    stale: StaleWords,
    host: &mut dyn GroupHost,
) {
    if roles.client {
        flags.client = 1;
        if state_hash != QUIET_STATE {
            host.post_event([GROUP_BEGUN_EVENT, stale.event, 0, 0]);
        }
        return;
    }
    flags.host = 1;
    if roles.server {
        queue_group_slot(table, BEGIN_SLOT, stale);
    }
}

/// `0x6F9C90`, the worker of `Net.EndLayerEventGroup`: on a client clears `0x1176190`; otherwise clears `0x117618B`, on
/// the server queues slot 901, and for each of `players` (`[0x17C0DD0]`) that has joined and is not this machine's sets
/// the player's `+0x461` and calls `0x6BA2B0`.
pub fn end_layer_event_group(
    flags: &mut EventGroupFlags,
    roles: Roles,
    players: i32,
    table: &mut NetStateTable,
    stale: StaleWords,
    host: &mut dyn GroupHost,
) {
    if roles.client {
        flags.client = 0;
        return;
    }
    flags.host = 0;
    if roles.server {
        queue_group_slot(table, END_SLOT, stale);
    }
    for i in 0..players.max(0) {
        if host.player(i).is_none_or(|p| p.word_30 == u32::MAX || p.byte_58 == 0) {
            continue;
        }
        if host.player(i).is_some() {
            host.mark_player(i);
        }
        host.owe_player(i);
    }
}

/// One layer record with both halves (`0x18` bytes): the outgoing half is a [`ChannelSlot`] (`+4`, `+8`, `+0xA`, `+0x14`
/// the pending bits, and `+0x12` the incoming flags).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerRecord {
    /// The fields the net state table's functions read.
    pub slot: ChannelSlot,
    /// `+0xC`: the incoming key.
    pub incoming_key: u32,
    /// `+0x10`: the incoming id.
    pub incoming_id: u16,
}

/// The layer object `0x874150` finds for a name, as the handlers read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerEntry {
    /// The half words at `+0xC`, `+0xE`, `+0x10`, `+0x12`.
    pub counts: [u16; 4],
    /// `+0x18`: `0x6F9790` writes bit 0.
    pub flags_18: u8,
}

/// The script calls the three layer handlers make.
pub trait LayerScript {
    /// `0x59DD70` on the script state (`[[0x1175F30]+0x18]`).
    fn begin_call(&mut self);
    /// `0x85D5D0(state, 1)`: the stack has room for one value.
    fn has_room(&mut self) -> bool;
    /// The handler's own push at the stack top: a light userdata, or nil for `0`.
    fn push_handle(&mut self, value: u32);
    /// `0x85D9F0`: pushes the string `"layer"` (`0xBB9034`).
    fn push_layer_name(&mut self);
    /// `0x4B1270` (`edi` = the value): pushes the object.
    fn push_object(&mut self, value: u32);
    /// `0x5A0970`: takes the value at the top into a reference.
    fn take_ref(&mut self) -> u32;
    /// `0x5A2550` (`ecx` = `[0x1175F30]`): calls the script function `name` of the module reference `module` with the two
    /// words `mode` and `value`.
    fn call(&mut self, object: u32, module: u32, mode: u32, value: u32, name: u32);
    /// `0x874150` on `[0x1176630]` with the key `{value, name}`.
    fn find_layer(&mut self, value: u32, name: u32) -> Option<&mut LayerEntry>;
}

/// The first half of `0x6F9790` and `0x6F98A0`: the object reference and the `"layer"` module reference.
fn layer_refs(value: u32, script: &mut dyn LayerScript) -> (u32, u32) {
    script.begin_call();
    if script.has_room() {
        script.push_handle(value);
    }
    let object = script.take_ref();
    if script.has_room() {
        script.push_layer_name();
    }
    let module = script.take_ref();
    (object, module)
}

/// `0x6F9790(value, flag)`: calls the script with mode 0, then stores bit 0 of `flag` in bit 0 of the found layer's
/// `+0x18`. Returns 1.
pub fn apply_layer_added(value: u32, flag: u8, script: &mut dyn LayerScript) -> bool {
    let (object, module) = layer_refs(value, script);
    script.call(object, module, 0, value, LAYER_CALL);
    if let Some(entry) = script.find_layer(value, LAYER_CALL) {
        entry.flags_18 ^= (entry.flags_18 ^ flag) & 1;
    }
    true
}

/// `0x6F98A0(value)`: calls the script with mode 1. Returns 1.
pub fn apply_layer_removed(value: u32, script: &mut dyn LayerScript) -> bool {
    let (object, module) = layer_refs(value, script);
    script.call(object, module, 1, value, LAYER_CALL);
    true
}

/// `0x6F9960(value, flag)`: when the layer is found and its four counts add to at least 1, calls the script with mode 2
/// and returns 1. Otherwise returns 0, first running [`apply_layer_added`] with 1 when `flag` is 0.
pub fn apply_layer_reloaded(value: u32, flag: u8, script: &mut dyn LayerScript) -> bool {
    let loaded = script
        .find_layer(value, LAYER_CALL)
        .is_some_and(|e| e.counts.iter().map(|&c| u32::from(c)).sum::<u32>() >= 1);
    if !loaded {
        if flag == 0 {
            apply_layer_added(value, 1, script);
        }
        return false;
    }
    script.begin_call();
    script.push_object(value);
    let object = script.take_ref();
    if script.has_room() {
        script.push_layer_name();
    }
    let module = script.take_ref();
    script.call(object, module, 2, value, LAYER_CALL);
    true
}

impl LayerRecord {
    /// `0x6F9D50` (vtable `0xBB0A34` slots `+4`, `+8`): clears both halves (`+4..+0x14`) and the net state cursor
    /// `[0x1176194]`. The pending byte is left.
    pub fn reset(&mut self, cursor: &mut u16) {
        self.slot.key = 0;
        self.slot.id = 0;
        self.slot.flags = 0;
        self.slot.flags_12 = 0;
        self.incoming_key = 0;
        self.incoming_id = 0;
        *cursor = 0;
    }

    /// `0x6F9D70` (vtable `0xBB0A34` slot `+0x18`): with bit 1 of `+0x14` set and the record in use (`+0xA` bit `0x8`),
    /// hands the eight bytes `{key, id, flags}` to `0x6BA070` once more than one player is counted; accepted, a record of
    /// kind 1 or 3 is no longer in use, bit 1 is cleared and the result is 1. A record not in use only loses bit 1. With
    /// one player or a refused send nothing changes. `send` is `0x6BA070`, its second argument the word in `edi`
    /// ([`LAYER_SEND_EDI`]).
    pub fn send(&mut self, players: &mut dyn PlayerTable, send: &mut dyn FnMut([u8; 8], u32) -> bool) -> bool {
        if self.slot.flags_14 & 0x2 == 0 {
            return false;
        }
        let mut accepted = false;
        if self.slot.flags & 0x8 != 0 {
            let mut message = [0u8; 8];
            message[..4].copy_from_slice(&self.slot.key.to_le_bytes());
            message[4..6].copy_from_slice(&self.slot.id.to_le_bytes());
            message[6..].copy_from_slice(&self.slot.flags.to_le_bytes());
            if players.player_count() <= 1 || !send(message, LAYER_SEND_EDI) {
                return false;
            }
            accepted = true;
            let kind = self.slot.flags & 0x7;
            if kind == 1 || kind == 3 {
                self.slot.flags &= 0xFFF7;
            }
        }
        self.slot.flags_14 &= !0x2;
        accepted
    }

    /// Copies the incoming half over the outgoing one and clears bit 2 of `+0x14`, the end of `0x6F9DF0`.
    fn take_incoming(&mut self) {
        self.slot.key = self.incoming_key;
        self.slot.id = self.incoming_id;
        self.slot.flags = self.slot.flags_12;
        self.slot.flags_14 &= !0x4;
    }

    /// `0x6F9DF0` (vtable `0xBB0A34` slot `+0x1C`), not on the server: applies the incoming half. Below id 900 only with
    /// bit 2 of `+0x14`, and nothing but clearing that bit when key and kind equal the outgoing ones and the kind is not
    /// 2; at 900 and above nothing but clearing the bit unless the incoming record is in use. Otherwise by the incoming
    /// kind: 0 [`apply_layer_added`] with flag bit 4; 1 [`apply_layer_removed`], then not in use; 2
    /// [`apply_layer_reloaded`] with flag bit 5, which becomes its failure; 3 the group function of id 900 or else the
    /// end one, then not in use. A kind that reports success, and any kind above 3, is copied to the outgoing half.
    pub fn apply(&mut self, server: bool, group: &mut GroupContext<'_>, script: &mut dyn LayerScript) {
        if server {
            return;
        }
        let kind = self.slot.flags_12 & 0x7;
        let done = if self.incoming_id < BEGIN_SLOT {
            if self.slot.flags_14 & 0x4 == 0 {
                return;
            }
            self.slot.key == self.incoming_key && self.slot.flags & 0x7 == kind && kind != 2
        } else {
            self.slot.flags_12 & 0x8 == 0
        };
        if done {
            self.slot.flags_14 &= !0x4;
            return;
        }
        match kind {
            0 => {
                let flag = ((self.slot.flags_12 >> 4) & 1) as u8;
                if !apply_layer_added(self.incoming_key, flag, script) {
                    return;
                }
            }
            1 => {
                if !apply_layer_removed(self.incoming_key, script) {
                    return;
                }
                self.slot.flags_12 &= 0xFFF7;
            }
            2 => {
                let flag = ((self.slot.flags_12 >> 5) & 1) as u8;
                let ok = apply_layer_reloaded(self.incoming_key, flag, script);
                self.slot.flags_12 ^= ((u16::from(!ok) << 5) ^ self.slot.flags_12) & 0x20;
                if !ok {
                    return;
                }
            }
            3 => {
                group.run(self.incoming_id == BEGIN_SLOT);
                self.slot.flags_12 &= 0xFFF7;
            }
            _ => {}
        }
        self.take_incoming();
    }
}

/// What a kind-3 layer record needs to run a group function.
pub struct GroupContext<'a> {
    /// The two group bytes.
    pub flags: &'a mut EventGroupFlags,
    /// The role bytes.
    pub roles: Roles,
    /// `[[0x1175C7C]+4]`.
    pub state_hash: u32,
    /// `[0x17C0DD0]`.
    pub players: i32,
    /// The net state table `[0x1176164]`.
    pub table: &'a mut NetStateTable,
    /// The stale stack words of the call.
    pub stale: StaleWords,
    /// The callees.
    pub host: &'a mut dyn GroupHost,
}

impl GroupContext<'_> {
    fn run(&mut self, begin: bool) {
        if begin {
            begin_layer_event_group(self.flags, self.roles, self.state_hash, self.table, self.stale, self.host);
        } else {
            end_layer_event_group(self.flags, self.roles, self.players, self.table, self.stale, self.host);
        }
    }
}

/// What `0x6F9B50` calls outside this file, past [`ChannelHost`].
pub trait DispatchHost: ChannelHost {
    /// `0x6C76D0` (`eax` = the character, `esi` = the table), after the revive of a kind-4 message.
    fn after_revive(&mut self, character: u32, table: &mut NetStateTable);
    /// `0x6C7740` (`eax` = the character, `esi` = the table): the server's handler of a kind-5 message.
    fn serve_kind_5(&mut self, character: u32, table: &mut NetStateTable);
}

/// `0x6F9B50` (`edx` = the message): kinds 4 and 5 act on the character the key names (`0x6B4FA0`'s resolving); kind 4
/// on a client revives it (`0x6C7620`, then `0x6C76D0`), kind 5 on the server goes to `0x6C7740`. Any other kind goes to
/// [`NetStateTable::receive`] (`0x6C77B0`).
pub fn dispatch_layer_message(
    key: u32,
    message: &mut SlotMessage,
    roles: Roles,
    players: i32,
    table: &mut NetStateTable,
    refs: Option<&[u32]>,
    host: &mut dyn DispatchHost,
) {
    let kind = message.flags & 0x7;
    if kind != 4 && kind != 5 {
        table.receive(message, roles.client, roles.server, players, host);
        return;
    }
    let character = resolve_ref(key, refs);
    if kind == 4 {
        if roles.client {
            host.revive(character);
            host.after_revive(character, table);
        }
    } else if roles.server {
        host.serve_kind_5(character, table);
    }
}

/// The five words `0x6F90E0` writes (`ecx` = the update, `edx` = the row, `esi` = the output): the four words `+8..+0x14`
/// of the update, each `0` with bit 30 set and otherwise its low 30 bits with bit 31; then `0`, or with a row the word
/// `0x538E40` (`eax` = `0xDF9110`, `edi` = the update's `+0x18`, the row pushed) returns. `row_word` is that call.
pub fn reconcile_words(update: &[u32; 7], row: u32, row_word: &mut dyn FnMut(u32, u32) -> u32) -> [u32; 5] {
    let tag = |w: u32| if w & 0x4000_0000 != 0 { 0 } else { (w & 0x3FFF_FFFF) | 0x8000_0000 };
    let extra = if row != 0 { row_word(row, update[6]) } else { 0 };
    [tag(update[2]), tag(update[3]), tag(update[4]), tag(update[5]), extra]
}

/// The object lists and calls `0x6F9670` uses.
pub trait WeaponHost {
    /// `[0xDF9D28]`: the number of objects in the list.
    fn object_count(&mut self) -> i32;
    /// Element `i` of `[0xDF9D54]`.
    fn object(&mut self, i: i32) -> u32;
    /// `0x6654B0(object)`: its template.
    fn template_of(&mut self, object: u32) -> i32;
    /// `0x5857E0` on the pool `0x17BEC08`: the row's word `+0x18`, `None` with no row.
    fn owner_a(&mut self, object: u32) -> Option<u32>;
    /// `0x5857E0` on the pool `0x17BF158`: the row's word `+0`.
    fn owner_b(&mut self, object: u32) -> Option<u32>;
    /// `0x665AF0` (`edi` = the object): its position, `None` when it returns 0.
    fn position(&mut self, object: u32) -> Option<[f32; 3]>;
    /// `0x6746D0(manager [0x1176108], template, position, &out, 0, 0)`: the word it leaves in `out`.
    fn spawn(&mut self, template: i32, position: [f32; 3]) -> u32;
}

/// `0x6F9670(reconcile, template, position)`: with `reconcile`, the first listed object of the template that no owner row
/// holds and that lies strictly within [`NEAR_SQUARED`] of the position. Without one, a negative template is spawned
/// (`0x6746D0`); otherwise `0`.
pub fn find_or_spawn_weapon(reconcile: bool, template: i32, position: [f32; 3], host: &mut dyn WeaponHost) -> u32 {
    if reconcile {
        let mut i = 0;
        while i < host.object_count() {
            let object = host.object(i);
            i += 1;
            if host.template_of(object) != template {
                continue;
            }
            let owner = match host.owner_a(object) {
                Some(word) => Some(word),
                None => host.owner_b(object),
            };
            if owner.is_some_and(|word| word != 0) {
                continue;
            }
            let Some(at) = host.position(object) else {
                continue;
            };
            let (dx, dy, dz) = (at[0] - position[0], at[1] - position[1], at[2] - position[2]);
            if NEAR_SQUARED > (dz * dz + dy * dy) + dx * dx {
                return object;
            }
        }
    }
    if template < 0 {
        host.spawn(template, position)
    } else {
        0
    }
}

/// The reconcile record `0x6F9170` serialises (`0x1C` bytes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReconcileRecord {
    /// `+0`: the handle word `0x6F4430` carries.
    pub key: u32,
    /// `+4`.
    pub flag_4: u8,
    /// `+5`.
    pub flag_5: u8,
    /// `+8..+0x14`: four handle words `0x6B6620` carries.
    pub handles: [u32; 4],
    /// `+0x18`.
    pub extra: u32,
}

/// The stream object of the serialisers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BitStream {
    /// `+0`: `2` writes, anything else reads.
    pub mode: u32,
    /// `+4` not 0: there is a buffer; without one the functions only count.
    pub buffer: bool,
    /// `+8`: bits passed.
    pub bits: u32,
}

/// The calls `0x6F9170` makes.
pub trait StreamHost {
    /// `0x6F4430` (`eax` = the stream, the record pushed): the record's first word.
    fn serialize_key(&mut self, stream: &mut BitStream, key: &mut u32);
    /// `0x6B6620` (`eax` = the word, `esi` = the stream).
    fn serialize_handle(&mut self, stream: &mut BitStream, handle: &mut u32);
    /// `0x840A80(value, bits)` into the buffer.
    fn write_bits(&mut self, value: u32, bits: u32);
    /// `0x840AF0(&out, bits)` from the buffer.
    fn read_bits(&mut self, bits: u32) -> u32;
}

/// One flag of `0x6F9170`: a bit, and afterwards 1 for any value not 0.
fn serialize_flag(stream: &mut BitStream, flag: &mut u8, host: &mut dyn StreamHost) {
    let mut value = u32::from(*flag);
    stream.bits = stream.bits.wrapping_add(1);
    if stream.buffer {
        if stream.mode == 2 {
            host.write_bits(value, 1);
        } else {
            value = host.read_bits(1);
        }
    }
    *flag = u8::from(value != 0);
}

/// `0x6F9170` (`eax` = the stream, one stack argument: the record): the key, the two flags, and without the first flag
/// the four handles and the word at `+0x18` (32 bits). Returns 1.
pub fn serialize_reconcile(record: &mut ReconcileRecord, stream: &mut BitStream, host: &mut dyn StreamHost) -> bool {
    host.serialize_key(stream, &mut record.key);
    serialize_flag(stream, &mut record.flag_4, host);
    serialize_flag(stream, &mut record.flag_5, host);
    if record.flag_4 == 0 {
        for handle in record.handles.iter_mut() {
            host.serialize_handle(stream, handle);
        }
        stream.bits = stream.bits.wrapping_add(32);
        if stream.buffer {
            if stream.mode == 2 {
                host.write_bits(record.extra, 32);
            } else {
                record.extra = host.read_bits(32);
            }
        }
    }
    true
}

/// The bytes of the incoming half below its live bit: `+0x44..+0x80` of an entry.
pub const INCOMING_HEAD: usize = 0x3C;

/// A record of 64 replicated bytes, an entry of the event queue (vtable `0xBB0A74`) with both halves: [`EventEntry`]
/// holds the outgoing half `+4..+0x44` (`payload`), the incoming half's byte `+0x80` (`flags_80`: bit 0 says the
/// incoming half is live, `0x6FA807`) and the pending bits `+0x84` (`flags_84`: bit 1 a send is pending, bit 2 an
/// incoming half is); the other bytes of the incoming half `+0x44..+0x84` are here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Replica64 {
    /// The queue entry.
    pub entry: EventEntry,
    /// `+0x44..+0x80`.
    pub incoming_head: [u8; INCOMING_HEAD],
    /// `+0x81..+0x84`.
    pub incoming_tail: [u8; 3],
}

impl Default for Replica64 {
    fn default() -> Replica64 {
        Replica64 { entry: EventEntry::default(), incoming_head: [0; INCOMING_HEAD], incoming_tail: [0; 3] }
    }
}

/// The calls `0x6FA5E0` makes. A half is the 64 bytes from an entry's `+4` or `+0x44`.
pub trait ReplicaHost {
    /// `0x6FB3E0` (`edi` = the outgoing half `+4`, `ecx` = the incoming half `+4`): their lists are equal.
    fn same_list(&mut self, current: &[u8; PAYLOAD_BYTES], incoming: &[u8; PAYLOAD_BYTES]) -> bool;
    /// `0x6FAF60` (`edi` = the outgoing half): takes down what it describes, and clears bit 0 of the half's `+0x36`.
    fn remove(&mut self, current: &mut [u8; PAYLOAD_BYTES]);
    /// `0x665AF0` (`edi` = the object): it has a transform.
    fn has_transform(&mut self, object: u32) -> bool;
    /// `0x8732D0` with [`RESOURCE`]: the resource, `0` when it is not known.
    fn resource(&mut self, name: [u32; 2]) -> u32;
    /// `0x441810` (`eax` = the resource): its half word `+0x14` is 2 or 4.
    fn resource_ready(&mut self, resource: u32) -> bool;
    /// `0x6FA8A0(incoming)`: builds what the incoming half describes, sets bit 0 of its `+0x36` and, for form 1, stores
    /// the spawned effect's handle at its `+4`.
    fn build(&mut self, incoming: &mut [u8; PAYLOAD_BYTES]);
}

fn body_u32(body: &[u8; PAYLOAD_BYTES], at: usize) -> u32 {
    u32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]])
}

/// Equal handle words ignoring bit 31 (`0x6FA617..0x6FA639`).
fn same_handle(a: u32, b: u32) -> bool {
    (a ^ b) & 0x7FFF_FFFF == 0
}

impl Replica64 {
    /// The incoming half, `+0x44..+0x84`.
    pub fn incoming(&self) -> [u8; PAYLOAD_BYTES] {
        let mut half = [0; PAYLOAD_BYTES];
        half[..INCOMING_HEAD].copy_from_slice(&self.incoming_head);
        half[INCOMING_HEAD] = self.entry.flags_80;
        half[INCOMING_HEAD + 1..].copy_from_slice(&self.incoming_tail);
        half
    }

    /// Stores the incoming half, `+0x44..+0x84`.
    pub fn set_incoming(&mut self, half: &[u8; PAYLOAD_BYTES]) {
        self.incoming_head.copy_from_slice(&half[..INCOMING_HEAD]);
        self.entry.flags_80 = half[INCOMING_HEAD];
        self.incoming_tail.copy_from_slice(&half[INCOMING_HEAD + 1..]);
    }

    /// `0x6FA550` (slots `+4`, `+8`): clears both halves and the event queue cursor `[0x1176198]`. The pending byte is
    /// left.
    pub fn reset(&mut self, cursor: &mut u16) {
        self.set_incoming(&[0; PAYLOAD_BYTES]);
        self.entry.payload = [0; PAYLOAD_BYTES];
        *cursor = 0;
    }

    /// `0x6FA580` (slot `+0x18`): with bit 1 of `+0x84` and more than one player, hands a copy of the outgoing half to
    /// `0x6BA170` (`send`); accepted, the bit is cleared and the result is 1.
    pub fn send(
        &mut self,
        players: &mut dyn PlayerTable,
        send: &mut dyn FnMut(&[u8; PAYLOAD_BYTES]) -> bool,
    ) -> bool {
        if self.entry.flags_84 & 0x2 == 0 {
            return false;
        }
        let copy = self.entry.payload;
        if players.player_count() <= 1 || !send(&copy) {
            return false;
        }
        self.entry.flags_84 &= !0x2;
        true
    }

    /// Whether the two halves say the same (`0x6FA5FC..0x6FA7F5`). The low two bits of a half's byte `+0x38` are the
    /// form; its handle is at `+0x30`. Form 0 compares single bytes, form 1 bytes and floats, form 2 the list of
    /// `0x6FB3E0`; form 3 nothing more.
    fn same(&self, host: &mut dyn ReplicaHost) -> bool {
        let (a, b) = (&self.entry.payload, &self.incoming());
        let form = body_u32(a, 0x38) & 3;
        if form != body_u32(b, 0x38) & 3 {
            return false;
        }
        let same_key = body_u32(a, 0) == body_u32(b, 0);
        let bytes = |range: &[usize]| range.iter().all(|&at| a[at] == b[at]);
        // The form's compare runs even with another handle: `0x6FB3E0` is called either way.
        let same_form = match form {
            0 => {
                let (x, y) = (a[0x24], b[0x24]);
                same_key && bytes(&[0x25, 0x1C, 0x12, 0x11, 0x10]) && (x ^ y) & 0x3 == 0
            }
            1 => {
                let float = |body: &[u8; PAYLOAD_BYTES], at: usize| f32::from_bits(body_u32(body, at));
                same_key
                    && bytes(&[0x8, 0x9, 0xA, 0xB, 0xC])
                    && (a[0x18] ^ b[0x18]) & 1 == 0
                    && float(a, 0x1C) == float(b, 0x1C)
                    && float(a, 0x20) == float(b, 0x20)
                    && body_u32(a, 0x24) == body_u32(b, 0x24)
            }
            2 => {
                host.same_list(a, b)
                    && (a[0x2E] ^ b[0x2E]) & 0x7 == 0
                    && a[0x2D] == b[0x2D]
                    && same_key
            }
            _ => true,
        };
        same_form && same_handle(body_u32(a, 0x30), body_u32(b, 0x30))
    }

    /// `0x6FA5E0` (slot `+0x1C`), not on the server: applies the incoming half and clears bit 2 of `+0x84`. Equal halves
    /// change nothing else. Otherwise, unless form and handle agree and the incoming half is live (entry `+0x80` bit 0),
    /// a live outgoing half (its `+0x36` bit 0) is removed (`0x6FAF60`). An incoming half that is not live is copied over
    /// the outgoing one. A live one is built (`0x6FA8A0`, which writes it) and copied only when its handle `+0x30` names
    /// an object with a transform and the resource is known and ready.
    pub fn apply(&mut self, server: bool, refs: Option<&[u32]>, host: &mut dyn ReplicaHost) {
        if server {
            return;
        }
        if !self.same(host) {
            let mut incoming = self.incoming();
            let (a, b) = (&self.entry.payload, &incoming);
            // Forms 0..2 also need equal keys; form 3 differs only when form or handle do.
            let comparable = body_u32(a, 0x38) & 3 == body_u32(b, 0x38) & 3
                && same_handle(body_u32(a, 0x30), body_u32(b, 0x30))
                && (body_u32(a, 0x38) & 3 == 3 || body_u32(a, 0) == body_u32(b, 0));
            let live = self.entry.flags_80 & 1 != 0;
            if !(comparable && live) && self.entry.payload[0x36] & 1 != 0 {
                host.remove(&mut self.entry.payload);
            }
            if live {
                let object = resolve_ref(body_u32(&incoming, 0x30), refs);
                let placed = object != 0 && host.has_transform(object);
                let resource = host.resource(RESOURCE);
                if resource != 0 && host.resource_ready(resource) && placed {
                    host.build(&mut incoming);
                    self.set_incoming(&incoming);
                    self.entry.payload = incoming;
                }
            } else {
                self.entry.payload = incoming;
            }
        }
        self.entry.flags_84 &= !0x4;
    }
}
