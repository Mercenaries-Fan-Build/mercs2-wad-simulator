//! The winch owner (vtable `0xBAA1D8`, `PgPhysicsActorWinch`, pool `0x17BF8D8` by the guid of the helicopter that has a
//! `Winch` record): its state `+0x140`, the cable's segment count `+0x50` and the part of a segment `+0x16C`, the cargo
//! `+0x170`, the time without cargo `+0x168`; its command handler (vtable `+0x134`, `0x445830`), its per-frame update
//! (vtable `+4`, `0x442C50`: the state's arm, the length change `0x445710`, the cargo's release tests), its attach
//! (`0x443100` → `0x4432F0`) and its detach (`0x443450`).
//!
//! What is not here: the cable itself. The exe builds it of Havok bodies (`0x4436B0`: one capsule body per segment,
//! 0.16 m each, chained by an `hkpBallSocketChainData` under an `hkpConstraintChainInstance`, with `hkpRagdollLimitsData`
//! between neighbours, vtables `0xB5995C`, `0xB599B8`, `0xB599F4`) and hangs the cargo from its last body (`0x444AC0`);
//! the forces of `0x442C50` (`0x416C60`) and the magnet's pick-up (`0x4459E0`) act on those bodies. The port has no chain
//! constraint, so the engine places the cargo under the cable's end as a stand-in ([`Winch::hook_offset`]); the segment
//! count is the exe's.

use mercs2_formats::heli_physics::WinchRecord;

/// The states of `+0x140`, as `Object.SetWinchState` (`0x5D2350`) names them (the hashes it compares, in index order).
pub mod state {
    pub const RETRACTED: u32 = 0;
    pub const DEPLOYED: u32 = 1;
    pub const DEPLOYING: u32 = 2;
    pub const RETRACTING: u32 = 3;
    /// `pandemic_hash_m2` of "retracted", "deployed", "deploying", "retracting" (`0x5D23BA`–`0x5D23D2`).
    pub const NAME_HASHES: [u32; 4] = [0xA62D_3A27, 0x07D7_44CF, 0x0A76_5168, 0xBB52_2D10];
    /// What `Object.GetWinchState` (`0x5D2250`) answers for each.
    pub const NAMES: [&str; 4] = ["retracted", "deployed", "deploying", "retracting"];
}

/// The two records of the helicopter ring the handler `0x445830` takes.
pub mod msg {
    /// The `SecondarySwitch` press (`0x44584E`): deploy, release the cargo, or retract.
    pub const SECONDARY_SWITCH: u32 = 0xB422_F25E;
    /// `0x445843`: a payload over 0 retracts a deployed or deploying cable.
    pub const RETRACT: u32 = 0xA4E4_316F;
}

/// The sounds the handler posts (`0x423AC0` with `{0, owner, 7, 0, -1.0, 0x27DE7135, sound, 0x27DE7135}`).
pub mod sound {
    /// Deploy or retract (`0x44593A`, `0x4459AF`).
    pub const TOGGLE: u32 = 0x95C1_0CD5;
    /// The cargo let go (`0x4458D5`).
    pub const RELEASE: u32 = 0x9B54_30D6;
}

/// `0xBEB504`: segments per metre of `Length` and of the autodrop length.
const SEGMENTS_PER_METRE: f32 = 6.25;
/// `0xDFDCCC` (the owner's `+0x150`, `0x44293D`): half a segment's length (read 0.08 in the flying-winch capture too).
const HALF_SEGMENT: f32 = 0.08;
/// `0xDFDB60`: metres a second the cable pays out while deploying (6.0 in the flying-winch capture).
const DEPLOY_SPEED: f32 = 6.0;
/// `0xBA8990`: metres a second it is taken in while retracting.
const RETRACT_SPEED: f32 = 3.0;
/// `0x442960`, `0x44298E`: the least segment counts of the cable and of the autodrop.
const MIN_SEGMENTS: i32 = 7;
const MIN_AUTODROP: i32 = 4;
/// `0x4432F0`: a cargo is hung only from a cable of this many segments or more (`cmp [ebp+0x50], 7`).
const HANG_SEGMENTS: i32 = 7;
/// `0xB9B688`: the cargo's top is this far under the cable's end when `Object.AttachCargoToWinch` places it (`0x5D212C`).
pub const HANG_GAP: f32 = 0.3;

/// What the winch did that others hear of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WinchEvent {
    /// A sound posted for the helicopter (`0x423AC0`).
    Sound { owner: u32, sound: u32 },
    /// `0x4463E0`: `Event.ObjectWinched` with `{owner, cargo, kind}`, kind 1 the attach (`0x443437`), 2 the detach
    /// (`0x443490`).
    Winched { owner: u32, cargo: u32, kind: u32 },
}

/// Why a cargo is not hung (`0x44310C`, `0x4432F0`): each gate returns without an attach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachRefused {
    /// `+0x140` is neither deployed nor deploying (`0x443116`).
    NotDeployed,
    /// The cable has fewer than 7 segments (`0x44331B`).
    ShortCable,
}

/// Every winch owner by its helicopter's guid (the pool `0x17BF8D8`), with what they did that the scripts have not heard
/// yet. Shared by the Havok step (which owns the owners' updates and the ring's records) and the script host (the
/// `Object.*Winch*` bindings and `Event.ObjectWinched`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Winches {
    pub owners: std::collections::BTreeMap<u32, Winch>,
    /// The posts since the scripts last heard them, in order.
    pub events: Vec<WinchEvent>,
}

impl Winches {
    /// `Object.IsWinched` (`0x5D1EA0`): the owner whose cargo `cargo` is. The exe finds it through the constraints of the
    /// cargo's body (`0x8DD770`, the constraint's owner `+0x24` and that owner's `+0x170`); the port has no cable
    /// constraint and asks the owners.
    pub fn winched_by(&self, cargo: u32) -> Option<u32> {
        if cargo == 0 {
            return None;
        }
        self.owners.values().find(|w| w.cargo == cargo).map(|w| w.owner)
    }
}

/// One winch owner.
#[derive(Clone, Debug, PartialEq)]
pub struct Winch {
    /// `+0x10`: the helicopter's guid.
    pub owner: u32,
    pub record: WinchRecord,
    /// The winch bone's place in the helicopter's model (`+0x154`'s node; its world place is the owner's `+0x1DC`).
    pub point: [f32; 3],
    /// `+0x140`
    pub state: u32,
    /// `+0x50`: the cable's segments.
    pub segments: i32,
    /// `+0x160`: the most segments.
    pub max_segments: i32,
    /// `+0x200`: at this many segments or fewer a retracting cable lets its cargo go.
    pub autodrop_segments: i32,
    /// `+0x16C`: the part of a segment paid out or taken in.
    pub part: f32,
    /// `+0x170`: the cargo's guid, 0 for none.
    pub cargo: u32,
    /// `+0x168`: seconds with no cargo on a cable that is out.
    pub idle: f32,
}

impl Winch {
    /// The constructor `0x442850` from the activate `0x66A620`.
    pub fn new(owner: u32, record: WinchRecord, point: [f32; 3]) -> Winch {
        let max_segments = ((record.length * SEGMENTS_PER_METRE + 1.0) as i32).max(MIN_SEGMENTS);
        let autodrop_segments = ((record.autodrop_length * SEGMENTS_PER_METRE) as i32).max(MIN_AUTODROP);
        Winch {
            owner,
            record,
            point,
            state: if record.deployed { state::DEPLOYED } else { state::RETRACTED },
            segments: 0,
            max_segments,
            autodrop_segments,
            part: 0.0,
            cargo: 0,
            idle: 0.0,
        }
    }

    /// `Object.SetWinchState` (`0x5D2350`): the state whose name hashes to `name`; `false` for another name (then the
    /// binding pushes nothing and the state stays).
    pub fn set_state_named(&mut self, name: u32) -> bool {
        match state::NAME_HASHES.iter().position(|&h| h == name) {
            Some(i) => {
                self.state = i as u32;
                true
            }
            None => false,
        }
    }

    /// `Object.GetWinchState` (`0x5D2250`).
    pub fn state_name(&self) -> &'static str {
        state::NAMES.get(self.state as usize).copied().unwrap_or("retracted")
    }

    /// The cable's length now: its segments, 0.16 m each (`+0x150` · 2).
    pub fn cable_length(&self) -> f32 {
        self.segments as f32 * HALF_SEGMENT * 2.0
    }

    /// Where the cargo's origin hangs under the winch bone, for a cargo whose box reaches `top` over its origin: the
    /// cable's end, then the gap and the box (`0x5D2129`–`0x5D2182`). STAND-IN: the exe's cargo hangs from the last
    /// body of the cable's chain and swings; here it is straight under the bone.
    pub fn hook_offset(&self, top: f32) -> f32 {
        self.cable_length() + top + HANG_GAP
    }

    /// The command handler `0x445830` for one record of the helicopter ring.
    pub fn message(&mut self, id: u32, value: f32, out: &mut Vec<WinchEvent>) {
        let owner = self.owner;
        match id {
            msg::SECONDARY_SWITCH if value > 0.0 => {
                if self.state == state::RETRACTED || (self.state == state::RETRACTING && self.idle_part_zero()) {
                    out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                    self.state = state::DEPLOYING;
                } else if self.cargo != 0 && self.segments <= self.autodrop_segments {
                    out.push(WinchEvent::Sound { owner, sound: sound::RELEASE });
                    self.detach(out);
                } else if self.state == state::DEPLOYED || self.state == state::DEPLOYING {
                    out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                    self.state = state::RETRACTING;
                }
            }
            msg::RETRACT if value > 0.0 && (self.state == state::DEPLOYED || self.state == state::DEPLOYING) => {
                out.push(WinchEvent::Sound { owner, sound: sound::TOGGLE });
                self.state = state::RETRACTING;
            }
            _ => {}
        }
    }

    /// `0x44587F`: a retracting cable is deployed again by the press only while the owner's `+0x1FC` is 0.0. The
    /// constructor writes it 0.0 (`0x442915`); no other writer is read, so it stays 0.0 here.
    fn idle_part_zero(&self) -> bool {
        true
    }

    /// `0x44310C` → `0x4432F0`: the cargo `cargo` hangs from the cable, after the one it had is let go (`0x4432CB`).
    pub fn attach(&mut self, cargo: u32, out: &mut Vec<WinchEvent>) -> Result<(), AttachRefused> {
        if self.state != state::DEPLOYED && self.state != state::DEPLOYING {
            return Err(AttachRefused::NotDeployed);
        }
        self.detach(out);
        if self.segments < HANG_SEGMENTS {
            return Err(AttachRefused::ShortCable);
        }
        self.cargo = cargo;
        out.push(WinchEvent::Winched { owner: self.owner, cargo, kind: 1 });
        Ok(())
    }

    /// `0x443450`: the cargo goes (event kind 2 first, `0x443498`), the time without cargo starts at 0 (`0x443607`). No
    /// cargo: nothing (`0x443466`).
    pub fn detach(&mut self, out: &mut Vec<WinchEvent>) {
        if self.cargo == 0 {
            return;
        }
        out.push(WinchEvent::Winched { owner: self.owner, cargo: self.cargo, kind: 2 });
        self.cargo = 0;
        self.idle = 0.0;
    }

    /// The per-frame update `0x442C50` for the state's arm and the cargo's release (`0x442CE4`–`0x443074`). `cargo_held`:
    /// the cargo's owner still answers it can be winched (vtable `+0xC0`, `0x443018`) and its body is the one hung
    /// (`0x433690`); a cargo that is gone answers `false`.
    pub fn update(&mut self, dt: f32, cargo_held: bool, out: &mut Vec<WinchEvent>) {
        match self.state {
            state::RETRACTED => {
                if self.segments != 0 {
                    self.take_in(-1, out);
                }
                self.part = 0.0;
            }
            state::DEPLOYED => {
                if self.segments == 0 {
                    self.pay_out(-1);
                }
            }
            _ => self.change_length(dt, out),
        }
        if self.cargo != 0 {
            let short = self.state == state::RETRACTING && self.segments <= self.autodrop_segments;
            if short || self.state == state::RETRACTED || !cargo_held {
                self.detach(out);
            }
        }
        if self.cargo == 0 && self.state != state::RETRACTED {
            self.idle += dt;
        }
    }

    /// `0x445710`: the cable pays out (deploying) or is taken in (retracting) by its speed, a segment at a time.
    fn change_length(&mut self, dt: f32, out: &mut Vec<WinchEvent>) {
        let deploying = match self.state {
            state::DEPLOYING => true,
            state::RETRACTING => false,
            _ => return,
        };
        let speed = if deploying { DEPLOY_SPEED } else { RETRACT_SPEED };
        let left = if deploying { self.part } else { 1.0 - self.part };
        let step = speed * dt / (HALF_SEGMENT * 2.0);
        if left > step {
            let rest = left - step;
            self.part = if deploying { rest } else { 1.0 - rest };
            return;
        }
        if deploying && self.max_segments == self.segments {
            self.part = 0.0;
            return;
        }
        let over = step - left;
        let mut n = over as i32;
        let frac = over - n as f32;
        if frac > 0.0 {
            n += 1;
            self.part = if deploying { 1.0 - frac } else { frac };
        } else {
            self.part = if deploying { 0.0 } else { 1.0 };
        }
        if n > 0 {
            if deploying {
                self.pay_out(n);
            } else {
                self.take_in(n, out);
            }
        }
    }

    /// `0x4436B0`: `n` segments more, -1 for all there is room for; a first one is two (`0x4436E8`).
    fn pay_out(&mut self, n: i32) {
        let room = self.max_segments - self.segments;
        let mut n = if n == -1 || n > room { room } else { n };
        if n <= 0 {
            return;
        }
        if n < 2 && self.segments == 0 {
            n = 2;
            self.part = 0.0;
        }
        self.segments += n;
    }

    /// `0x444700`: `n` segments fewer, -1 (or leaving fewer than 2) for all of them; the cargo goes when the cable is left
    /// at the autodrop length or shorter (`0x444734`). A cable left with no segment is retracted (`0x44493E`: no first
    /// segment, so not the chain's rebuild `0x443FF0`; `0x444A9A` state 0, `0x444AA4` part 0; the hook object `+0x1F0`
    /// it lets go first, `0x444A85`, is not modelled: the port's cable has no hook object).
    fn take_in(&mut self, n: i32, out: &mut Vec<WinchEvent>) {
        let n = if n == -1 || self.segments - n < 2 { self.segments } else { n };
        if self.segments - n <= self.autodrop_segments {
            self.detach(out);
        }
        if n > 0 {
            self.segments -= n;
        }
        if self.segments <= 0 {
            self.state = state::RETRACTED;
            self.part = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(deployed: bool) -> WinchRecord {
        WinchRecord { length: 4.0, bone: 0x1234, magnet_radius: 2.0, deployed, autodrop_length: 1.0 }
    }

    /// The constructor's counts: `Length · 6.25 + 1` segments (at least 7), the autodrop's `· 6.25` (at least 4).
    #[test]
    fn the_constructor_counts_segments_as_the_exe() {
        let w = Winch::new(7, record(false), [0.0; 3]);
        assert_eq!((w.max_segments, w.autodrop_segments, w.state), (26, 6, state::RETRACTED));
        let short = Winch::new(7, WinchRecord { length: 0.5, autodrop_length: 0.1, ..record(true) }, [0.0; 3]);
        assert_eq!((short.max_segments, short.autodrop_segments, short.state), (7, 4, state::DEPLOYED));
    }

    /// A cable set deployed is built whole in its next update; the cargo hangs and the event says so (kind 1).
    #[test]
    fn deployed_builds_the_whole_cable_and_hangs_the_cargo() {
        let mut w = Winch::new(7, record(false), [0.0; 3]);
        assert!(w.set_state_named(0x07D7_44CF));
        let mut out = Vec::new();
        assert_eq!(w.attach(9, &mut out), Err(AttachRefused::ShortCable));
        w.update(0.01, true, &mut out);
        assert_eq!(w.segments, 26);
        assert_eq!(w.attach(9, &mut out), Ok(()));
        assert_eq!(out, vec![WinchEvent::Winched { owner: 7, cargo: 9, kind: 1 }]);
        assert_eq!(w.state_name(), "deployed");
    }

    /// The pilot's two presses: the first lets the cargo go only on a cable at the autodrop length or shorter, else it
    /// retracts; retracting to the autodrop length lets the cargo go (`0x444734`).
    #[test]
    fn the_press_retracts_and_the_short_cable_drops_the_cargo() {
        let mut w = Winch::new(7, record(true), [0.0; 3]);
        let mut out = Vec::new();
        w.update(0.01, true, &mut out);
        w.attach(9, &mut out).unwrap();
        out.clear();
        w.message(msg::SECONDARY_SWITCH, 1.0, &mut out);
        assert_eq!(w.state, state::RETRACTING);
        assert_eq!(w.cargo, 9);
        let mut t = 0.0;
        while w.cargo != 0 {
            w.update(0.01, true, &mut out);
            t += 0.01;
            assert!(t < 10.0, "the cargo is never let go");
        }
        assert_eq!(out.last(), Some(&WinchEvent::Winched { owner: 7, cargo: 9, kind: 2 }));
        assert!(w.segments <= w.autodrop_segments);
    }

    /// A retracting cable taken in to its last segment is retracted (`0x444A9A`) and stays so: the original's winch
    /// answered "retracted" about 1.5 s after the copter drop's release (`0x444700` 31 times, frames 3198..3257 of
    /// golden `1218_145816`).
    #[test]
    fn a_cable_taken_in_whole_is_retracted() {
        let mut w = Winch::new(7, WinchRecord { length: 5.0, ..record(true) }, [0.0; 3]);
        let mut out = Vec::new();
        w.update(1.0 / 60.0, true, &mut out);
        assert_eq!(w.segments, 32);
        w.message(msg::SECONDARY_SWITCH, 1.0, &mut out);
        assert_eq!(w.state, state::RETRACTING);
        let mut t = 0.0;
        while w.state == state::RETRACTING {
            w.update(1.0 / 60.0, true, &mut out);
            t += 1.0 / 60.0;
            assert!(t < 10.0, "the cable is never retracted");
        }
        assert_eq!((w.state, w.segments, w.part), (state::RETRACTED, 0, 0.0));
        assert!((1.5..1.8).contains(&t), "taken in over {t} s");
        w.update(1.0 / 60.0, true, &mut out);
        assert_eq!(w.state_name(), "retracted");
    }

    /// Detach twice fires one event: the Lua `DetachCargoFromWinch` after the release finds no cargo.
    #[test]
    fn a_second_detach_is_silent() {
        let mut w = Winch::new(7, record(true), [0.0; 3]);
        let mut out = Vec::new();
        w.update(0.01, true, &mut out);
        w.attach(9, &mut out).unwrap();
        out.clear();
        w.detach(&mut out);
        w.detach(&mut out);
        assert_eq!(out, vec![WinchEvent::Winched { owner: 7, cargo: 9, kind: 2 }]);
    }
}
