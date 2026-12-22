//! Session / player-slot state — the host/client role model and the recovered **max-2** slot table
//! (networking code map §5, AI code map §2.2).
//!
//! The player-count gate is `FUN_006cdac0` (Xbox `FUN_82590e28`): *"active slots, **max 2**"* (AI code
//! map §2.2 table). Mercenaries 2 co-op is a **two-player** title — the session holds at most two
//! occupied slots, one of which is the local player. Role (host vs client) is the `Net.IsServer` /
//! `Net.IsClient` gate every replicated op checks (§Appendix A). The transport that fills these slots
//! (the Winsock peer mesh `FUN_009cf970`/`FUN_009cfa10`, the FESL/Theater lobby) is a *replace* layer
//! (§8/§10); this is the deterministic in-memory session model the replication logic reads.

/// The recovered active-slot ceiling — `FUN_006cdac0` returns active slots, **max 2** (co-op is a
/// two-player title). The player-count gate that decides whether there is a peer to replicate to.
pub const MAX_PLAYERS: usize = 2;

/// The session role — the `Net.IsServer` / `Net.IsClient` gate (§Appendix A). Every host-authoritative
/// op (`NetSafe*` senders) checks this before it emits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The host: authoritative simulator; the only role that replicates to clients (§2, §10).
    Host,
    /// A client: applies host pushes (`NetClient*`), never authoritative.
    Client,
}

/// The in-memory session — role plus the max-2 player-slot table. Slot 0 is the local player; when
/// hosting, the local player is the authoritative host in slot 0.
///
/// It also holds the network manager's own fields (the static object `0x14CF228`, `[0x1176170]`).
#[derive(Clone, Debug)]
pub struct Session {
    role: Role,
    /// Up to [`MAX_PLAYERS`] occupied slots, each holding a player id (guid). `None` = empty slot.
    slots: [Option<u32>; MAX_PLAYERS],
    /// `+0x158`: 1 after the reset `0x6C8A20` (`0x6C8A83`); `0x6C8DE0` clears it when `[0x17C0BC0]` is 0.
    pub enabled: bool,
    /// `+0xF0E5`: player 2's name, 64 bytes, cleared by the reset (`0x6C8BCD`) and by `0x6C8EC3`.
    pub player2_name: String,
    /// `+0x144`: the transport `0x6C8CD0` allocates (0x7450 bytes) when `[0x17C0BC8]` is 1. The port has
    /// no transport, so this stays `None`.
    pub connection: Option<Connection>,
    /// `+0xF189`, what `0x6C9700` answers once connected.
    pub server_online: bool,
    /// `+0x1C8`: the manager's records, [`RECORD_SIZE`] bytes each; the count at `+0x1C4` is the length (the reset
    /// `0x6C8ADC` zeroes it). Each starts with a NUL-terminated name (`0x6C95E0` looks a record up by it).
    pub records: Vec<[u8; RECORD_SIZE]>,
}

/// The size of one record of the manager's array at `+0x1C8`, the stride of `0x6C95E0` (`add esi,0xD8`).
pub const RECORD_SIZE: usize = 0xD8;

/// What [`Session::connected`] reads of the transport: its mode `[0x17C0BC8]` (written with
/// `[0x17C0BC0]` at `0x6B30A2`), `+0x9` and `[+0x3C]+0x24`. The captures hold mode 1, up, state 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Connection {
    pub mode: u32,
    pub up: bool,
    pub state: u32,
}

impl Default for Session {
    fn default() -> Session {
        Session::new()
    }
}

impl Session {
    fn with(role: Role, slots: [Option<u32>; MAX_PLAYERS]) -> Session {
        Session { role, slots, enabled: true, player2_name: String::new(), connection: None, server_online: false, records: Vec::new() }
    }

    /// The network manager as its static constructor `0x6C8C60` and reset `0x6C8A20` leave it, before any
    /// player joins: the host role, no slot taken.
    pub fn new() -> Session {
        Session::with(Role::Host, [None; MAX_PLAYERS])
    }

    /// Start a session as **host** with the local player id in slot 0 (a solo host — one active slot
    /// until a client joins). This is the `Net.StartServer` state.
    pub fn host(local_player: u32) -> Session {
        Session::with(Role::Host, [Some(local_player), None])
    }

    /// Start a session as **client** — slot 0 is the remote host, slot 1 the local player. This is the
    /// post-join `Net.ConnectToServer` state (a client is never alone; the host it joined fills slot 0).
    pub fn client(host_player: u32, local_player: u32) -> Session {
        Session::with(Role::Client, [Some(host_player), Some(local_player)])
    }

    /// `0x6C8A20`: `+0x158` back to 1, player 2's name cleared and the record count (`+0x1C4`) back to 0.
    pub fn reset(&mut self) {
        self.enabled = true;
        self.player2_name.clear();
        self.records.clear();
    }

    /// `0x6C95E0` (`edx` = the manager, the name's address on the stack, `ret 4`): the index of the **last** record whose
    /// NUL-terminated name equals `name` (compared byte by byte up to and including the NUL), or `None`: the exe returns the
    /// record's address, or 0 for none, and for a count of 0 or less. `name` is the bytes before the NUL; the exe reads on
    /// into the next record when a record has no NUL within its [`RECORD_SIZE`] bytes, and a record that runs past the
    /// last one counts as different.
    pub fn find_record(&self, name: &[u8]) -> Option<usize> {
        let name = name.split(|b| *b == 0).next().unwrap_or(&[]);
        let flat = |i: usize| self.records.get(i / RECORD_SIZE).map(|r| r[i % RECORD_SIZE]);
        let mut found = None;
        for r in 0..self.records.len() {
            let start = r * RECORD_SIZE;
            let mut k = 0;
            let same = loop {
                let (a, b) = (flat(start + k), name.get(k).copied().unwrap_or(0));
                match a {
                    Some(a) if a == b && b == 0 => break true,
                    Some(a) if a == b => k += 1,
                    _ => break false,
                }
            };
            if same {
                found = Some(r);
            }
        }
        found
    }

    /// `0x6C8DE0` (vtable `+0x14` of the manager, `ecx` = the manager): `+0x158` is set to 1, then back to 0 when
    /// `net_flag` (`[0x17C0BC0]`) is 0. When it is not 0 and `net_mode` (`[0x17C0BC8]`) is 1 the exe goes on to
    /// `0x6C8EE0` and posts the event with type `0x44` through `0x4BDE40`; neither is ported, each is one
    /// `[unported]` line here, and the return value says whether the exe makes those calls.
    pub fn refresh_enabled(&mut self, net_flag: u32, net_mode: u32) -> bool {
        self.enabled = net_flag != 0;
        let goes_on = net_flag != 0 && net_mode == 1;
        if goes_on {
            println!("[unported] 0x006C8EE0 network manager hook run by 0x6C8DE0");
            println!("[unported] 0x004BDE40 post of event 0x44 by 0x6C8DE0");
        }
        goes_on
    }

    /// `0x6C96C0`: `[0xDFBD74]` (`net_enabled`), `+0x158`, and a transport in mode 1 that is up in state 2.
    pub fn connected(&self, net_enabled: bool) -> bool {
        net_enabled && self.enabled && self.connection.is_some_and(|c| c.mode == 1 && c.up && c.state == 2)
    }

    /// `0x6C9700`: `+0xF189` when [`connected`](Self::connected), else false.
    pub fn online(&self, net_enabled: bool) -> bool {
        self.connected(net_enabled) && self.server_online
    }

    /// The session role (`Net.IsServer`/`Net.IsClient`).
    pub fn role(&self) -> Role {
        self.role
    }

    /// Whether this peer is the host (`Net.IsServer`).
    pub fn is_host(&self) -> bool {
        self.role == Role::Host
    }

    /// Whether this peer is a client (`Net.IsClient`).
    pub fn is_client(&self) -> bool {
        self.role == Role::Client
    }

    /// The number of active slots — the `FUN_006cdac0` player count (0..[`MAX_PLAYERS`]).
    pub fn player_count(&self) -> usize {
        self.slots.iter().filter(|s| s.is_some()).count()
    }

    /// The player id in each occupied slot, in slot order.
    pub fn players(&self) -> impl Iterator<Item = u32> + '_ {
        self.slots.iter().filter_map(|s| *s)
    }

    /// A client joins — occupy the first free slot with `player`. Returns the slot index, or `None` if
    /// the session is already at the max-2 cap or the player is already present (the gate never seats a
    /// third peer). Faithful to the max-2 active-slot ceiling.
    pub fn join(&mut self, player: u32) -> Option<usize> {
        if self.slots.iter().any(|s| *s == Some(player)) {
            return None;
        }
        let idx = self.slots.iter().position(|s| s.is_none())?;
        self.slots[idx] = Some(player);
        Some(idx)
    }

    /// A player leaves — free its slot. Returns whether the player was present.
    pub fn leave(&mut self, player: u32) -> bool {
        if let Some(slot) = self.slots.iter_mut().find(|s| **s == Some(player)) {
            *slot = None;
            true
        } else {
            false
        }
    }
}

/// The **host gate** — the local-vs-wire replicate predicate, modeled faithfully (§2, AI code map
/// §2.2). A locally-posted action becomes a wire message **only** when this peer is the host *and*
/// there is a client to send to. `DirectAction` local-posts, then replicates *if hosting*
/// (`FUN_0056aa70`); the player-count gate (`FUN_006cdac0`, max 2) supplies the "is there a peer"
/// half — a solo host (player_count 1) has no client, so it does not marshal to the wire.
///
/// `is_host` = `Net.IsServer`; `player_count` = active slots (0..2). Replicate iff host with ≥ 2
/// active slots — the second slot being the client mirror.
pub fn should_replicate(is_host: bool, player_count: usize) -> bool {
    is_host && player_count > 1 && player_count <= MAX_PLAYERS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_starts_solo_then_seats_one_client() {
        let mut s = Session::host(0x1000);
        assert!(s.is_host());
        assert_eq!(s.player_count(), 1, "solo host = one active slot");
        assert_eq!(s.join(0x2000), Some(1));
        assert_eq!(s.player_count(), 2);
    }

    #[test]
    fn slot_table_caps_at_two() {
        let mut s = Session::host(1);
        assert_eq!(s.join(2), Some(1));
        assert_eq!(s.join(3), None, "no third slot — max 2");
        assert_eq!(s.player_count(), MAX_PLAYERS);
    }

    #[test]
    fn join_is_idempotent_per_player() {
        let mut s = Session::host(1);
        assert_eq!(s.join(2), Some(1));
        assert_eq!(s.join(2), None, "same player is not seated twice");
    }

    #[test]
    fn leave_frees_a_slot_for_a_new_join() {
        let mut s = Session::host(1);
        s.join(2);
        assert!(s.leave(2));
        assert!(!s.leave(2), "leaving twice reports absent");
        assert_eq!(s.player_count(), 1);
        assert_eq!(s.join(3), Some(1), "freed slot is reusable");
    }

    #[test]
    fn client_session_is_never_alone() {
        let s = Session::client(0x1000, 0x2000);
        assert!(s.is_client());
        assert_eq!(s.player_count(), 2);
        assert_eq!(s.players().collect::<Vec<_>>(), vec![0x1000, 0x2000]);
    }

    #[test]
    fn the_network_manager_is_enabled_with_no_player_two_and_is_online_only_through_a_transport_in_state_2() {
        let mut s = Session::new();
        assert!(s.enabled);
        assert_eq!(s.player2_name, "");
        assert_eq!(s.player_count(), 0);
        assert!(!s.online(true), "no transport");
        s.server_online = true;
        s.connection = Some(Connection { mode: 1, up: true, state: 0 });
        assert!(!s.online(true), "the captures' transport: mode 1, up, state 0");
        s.connection = Some(Connection { mode: 1, up: true, state: 2 });
        assert!(s.online(true));
        assert!(!s.online(false));
        s.connection = Some(Connection { mode: 0, up: true, state: 2 });
        assert!(!s.online(true));
        s.connection = Some(Connection { mode: 1, up: true, state: 2 });
        s.enabled = false;
        s.player2_name = "x".into();
        assert!(!s.online(true));
        s.reset();
        assert!(s.enabled);
        assert_eq!(s.player2_name, "");
    }

    #[test]
    fn should_replicate_truth_table() {
        // host with a client → wire
        assert!(should_replicate(true, 2));
        // solo host → no peer → local only
        assert!(!should_replicate(true, 1));
        // client never replicates (never authoritative)
        assert!(!should_replicate(false, 2));
        assert!(!should_replicate(false, 1));
        // never beyond max-2
        assert!(!should_replicate(true, 3));
    }
}
