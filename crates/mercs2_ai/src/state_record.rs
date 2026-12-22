//! The AI manager's per-GUID state records (`[0x1175E54]`, vtable `0xBB3EA0`).
//!
//! The manager keeps, per AI entity, a 12-byte record `{flags, guid, agent*}`. Sources:
//!
//! - **PC layout: PROVEN** from the mid-mission capture (manager `0x014A6A10`): record count `u32 +0x3CC8`
//!   and hash count `u32 +0x4C0` both read 77; the records start at `+0x24C8`, stride 12, capacity `0x200`;
//!   `+0x4C8` is a pointer array indexed by key-table slot (key table `+0x14C8`, `0x400` slots) and `+0x4C4`
//!   (the not-found result) reads 0. The offsets are the x360 ones.
//! - **Flags bit order: PROVEN against the captures.** The x360 compiler allocates bitfields from the most
//!   significant bit, MSVC from the least, so x360 bits 28..31 / 24..27 / 20..23 are PC bits 0..3 / 4..7 /
//!   8..11. The captures hold `0x101` (state 1, 41 records, each with an agent pointer), `0x102` (state 2,
//!   1 record, agent pointer), `0x103` (state 3, 4 records, no pointer) and `0x000` (31 records, none).
//!   PC bits 12..31 read `0x017BD` in every live record; they are the uninitialised stack the no-record
//!   path of `FUN_822F8AA8` copies (`local_30` is used before it is set), INFERRED, and carry no meaning.
//! - **The transitions are the x360 twins**, because the PC bodies are SecuROM VM (`0x58F090` ->
//!   `0x290C000`): `FUN_822F8998` (the request, called from the Ai listener's complete at `0x66B758`),
//!   `FUN_822F8AA8` (set the pending state), `FUN_822F9F38` (run the transition), `FUN_822FA218` (tear down
//!   the old state), `FUN_822F6C48` (store the record), `FUN_822FAB50` (the sweep that retries pending
//!   records). Constants are the PC ones above.
//!
//! The record's readers on x360: the sweep `FUN_822FAB50`, the agent lookup `FUN_822F8900` (returns the
//! agent when the record's state is 1), and `FUN_822F8FA0`, `FUN_82243CA0`, `FUN_82400348`, `FUN_822F6D00`,
//! `FUN_822F8A10` (state lookups).
//!
//! **The agent list** `+0x10` (PC `0x014A6A20`, count `+0x410` = `0x014A6E20`, capacity `0x100`) is rebuilt
//! by every sweep (`FUN_822FAB50`): it clears the count, then walks the records first to last and, after the
//! record's own work, appends its agent when the record is in state 1 with an agent and the list has room
//! ([`AiWorld::agent_list`]).

use mercs2_core::random::Lcg;

use crate::agent::{Agent, AgentInputs};
use crate::AiWorld;

/// Capacity of the agent list (`FUN_822FAB50`: `DAT_83459140 < 0x100`).
pub const AGENT_LIST_CAP: usize = 0x100;

/// What a transition to state 1 builds the agent from: the game's random state (PC `0xDFCBAC`, the shared
/// `mercs2_core` game random state) and the world's answers for the GUID ([`AgentInputs`]).
pub struct AgentBuild<'a> {
    pub rng: &'a mut Lcg,
    pub inputs: &'a dyn Fn(u32) -> Result<AgentInputs, String>,
}

/// Capacity of the record table (`+0x3CC8 < 0x200`, `FUN_822F6C48`).
pub const RECORD_CAP: usize = 0x200;

/// Flags state: no agent.
pub const STATE_NONE: u8 = 0;
/// Flags state 1: the full agent object (`0x1828` bytes, `FUN_822D8580`).
pub const STATE_FULL: u8 = 1;
/// Flags state 2: the lite agent object (`2000` bytes, `FUN_822D7778`).
pub const STATE_LITE: u8 = 2;

/// Flags phase 1: the state is in effect.
pub const PHASE_ACTIVE: u8 = 1;
/// Flags phase 3: a change to the pending state has been requested.
pub const PHASE_PENDING: u8 = 3;

const STATE_MASK: u32 = 0xF;
const PENDING_SHIFT: u32 = 4;
const PHASE_SHIFT: u32 = 8;

/// A handle to the AI agent object a record's `agent*` points at: its index in [`AiWorld::agents`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentHandle(pub u32);

/// One record of the manager's table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateRecord {
    /// State in bits 0..3, pending state in 4..7, phase in 8..11.
    pub flags: u32,
    pub guid: u32,
    pub agent: Option<AgentHandle>,
}

impl StateRecord {
    pub fn state(&self) -> u8 {
        (self.flags & STATE_MASK) as u8
    }
    pub fn pending(&self) -> u8 {
        ((self.flags >> PENDING_SHIFT) & 0xF) as u8
    }
    pub fn phase(&self) -> u8 {
        ((self.flags >> PHASE_SHIFT) & 0xF) as u8
    }
}

/// The answer of `FUN_822FACE8`, the check that lets a pending change to state 1 run. The caller reads it
/// from the entity: it is the entity's human PhysicsActor having links (`FUN_82184598` returns it, `+0x50`
/// is its link count) and, when the entity is linked to another entity, that one's too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentReadiness {
    Ready,
    NotReady,
}

impl AiWorld {
    /// The record of `guid` (`FUN_822F6BE0`), or `None` (the table's not-found result is null).
    pub fn state_record(&self, guid: u32) -> Option<&StateRecord> {
        self.records.iter().find(|r| r.guid == guid)
    }

    /// `0x58F090(guid)` at `0x66B758` (x360 `FUN_822F8998`): asks for the full agent. Does nothing on a
    /// networked client (`DAT_82DE698F`, INFERRED to be `[0xDFBD77]`, 0 in all five captures), and does
    /// nothing when the record is already in state 1 or 3. With no record, or state 0 or 2, it requests
    /// state 1.
    pub fn request_full_agent(&mut self, guid: u32, ready: AgentReadiness, build: &mut AgentBuild) -> Result<(), String> {
        if self.networked_client {
            return Ok(());
        }
        match self.state_record(guid).map(StateRecord::state) {
            None | Some(STATE_NONE) | Some(STATE_LITE) => self.request_full_state(guid, ready, build),
            Some(_) => Ok(()),
        }
    }

    /// The manager's agent of `guid` (`0x58DBB0`, x360 `FUN_822F8900`): the record's agent while its state is 1, else none.
    /// The exe takes the hash slot of the guid (`0x8242B0` over `+0x14C8`, 0x400 slots), and answers null for the miss
    /// entry, for a record whose type nibble is not 1 and for one with no agent. The PC body is behind SecuROM; the x360 one
    /// is native and the PC callers use it the same way.
    pub fn full_agent(&self, guid: u32) -> Option<&Agent> {
        let record = self.state_record(guid)?;
        (record.state() == STATE_FULL).then_some(record.agent).flatten().map(|handle| self.agent(handle))
    }

    /// The agent a record points at.
    pub fn agent(&self, handle: AgentHandle) -> &Agent {
        &self.agents[handle.0 as usize]
    }

    /// The agent a record points at, to update.
    pub fn agent_mut(&mut self, handle: AgentHandle) -> &mut Agent {
        &mut self.agents[handle.0 as usize]
    }

    /// `FUN_822F8AA8(guid, 1)`.
    fn request_full_state(&mut self, guid: u32, ready: AgentReadiness, build: &mut AgentBuild) -> Result<(), String> {
        let mut rec = match self.state_record(guid) {
            None => StateRecord { flags: 0, guid, agent: None },
            Some(r) => {
                if r.phase() == PHASE_PENDING && r.pending() == STATE_FULL {
                    return Ok(());
                }
                if r.phase() == PHASE_ACTIVE && r.state() == STATE_FULL {
                    return Ok(());
                }
                *r
            }
        };
        rec.flags = (rec.flags & !(0xF << PENDING_SHIFT) & !(0xF << PHASE_SHIFT))
            | (u32::from(STATE_FULL) << PENDING_SHIFT)
            | (u32::from(PHASE_PENDING) << PHASE_SHIFT);
        if matches!(rec.state(), STATE_NONE | STATE_LITE) {
            transition(&mut rec, ready, &mut self.agents, build)?;
        }
        self.store_record(rec)?;
        self.take_over(guid);
        Ok(())
    }

    /// `FUN_822FAB50`, the sweep: each phase-3 record runs its transition again, with the readiness `ready`
    /// gives for its GUID, and the agent list is rebuilt in record order (module docs). A phase-2 record (a
    /// teardown request, written by `FUN_822F8A10`) is an error: the port has no writer of one.
    pub fn retry_pending(&mut self, mut ready: impl FnMut(u32) -> Result<AgentReadiness, String>, build: &mut AgentBuild) -> Result<(), String> {
        self.agent_list.clear();
        for i in 0..self.records.len() {
            let mut rec = self.records[i];
            match rec.phase() {
                2 => return Err(format!("FUN_822FAB50: record 0x{:08X} has phase 2 (teardown request, FUN_822FA218); no port writer", rec.guid)),
                PHASE_PENDING => {
                    let readiness = ready(rec.guid)?;
                    transition(&mut rec, readiness, &mut self.agents, build)?;
                    self.records[i] = rec;
                    self.take_over(rec.guid);
                }
                _ => {}
            }
            if rec.state() == STATE_FULL && self.agent_list.len() < AGENT_LIST_CAP {
                if let Some(a) = rec.agent {
                    self.agent_list.push(a);
                }
            }
        }
        Ok(())
    }

    /// `FUN_822F6C48`: update the record of the GUID, or append one. A full table (`+0x3CC8 >= 0x200`)
    /// drops the insert without a word (`0x822F6C8C`..`0x822F6C94` branches to the return).
    fn store_record(&mut self, rec: StateRecord) -> Result<(), String> {
        if let Some(slot) = self.records.iter_mut().find(|r| r.guid == rec.guid) {
            *slot = rec;
            return Ok(());
        }
        if self.records.len() < RECORD_CAP {
            self.records.push(rec);
        }
        Ok(())
    }
}

/// `FUN_822F9F38` for a record in phase 3 whose pending state is 1 and whose state is 0. A state-2 record
/// holds a lite agent, which the exe turns into the full one (`FUN_822D82C8`); the port has no lite agent.
/// The full agent is built by [`Agent::construct`] and appended to `agents`. The transition's other writes
/// have no reader in the port: the live-agent count `DAT_831342B4` and `outer + 0xC34` from the GUID's first
/// record of x360 container `0x8365269C`.
fn transition(rec: &mut StateRecord, ready: AgentReadiness, agents: &mut Vec<Agent>, build: &mut AgentBuild) -> Result<(), String> {
    if rec.phase() != PHASE_PENDING {
        return Ok(());
    }
    if rec.pending() == STATE_FULL && ready == AgentReadiness::NotReady {
        return Ok(());
    }
    if rec.pending() != STATE_FULL {
        return Err(format!("FUN_822F9F38: record 0x{:08X} pending state {} is not ported", rec.guid, rec.pending()));
    }
    if rec.state() != STATE_NONE {
        return Err(format!("FUN_822F9F38: record 0x{:08X} leaves state {} (FUN_822FA218 teardown) which is not ported", rec.guid, rec.state()));
    }
    // FUN_822FA218 on state 0 only clears state and phase; then the pending state becomes the state, the
    // pending field drops, and the phase is 1.
    let pending = u32::from(rec.pending());
    rec.flags = pending | (rec.flags & 0xFFFF_FF00 & !(0xF << PHASE_SHIFT)) | (u32::from(PHASE_ACTIVE) << PHASE_SHIFT);
    let inputs = (build.inputs)(rec.guid)?;
    let handle = AgentHandle(u32::try_from(agents.len()).map_err(|_| "FUN_822D8580: agent count overflows u32".to_string())?);
    agents.push(Agent::construct(rec.guid, &inputs, build.rng));
    rec.agent = Some(handle);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flags of a live record in the mid-mission capture, `0x017BD101`: state 1, pending 0, phase 1.
    #[test]
    fn captured_flags_decode_as_state_one_phase_one() {
        let r = StateRecord { flags: 0x017B_D101, guid: 0x4004_08B0, agent: None };
        assert_eq!((r.state(), r.pending(), r.phase()), (1, 0, 1));
        let lite = StateRecord { flags: 0x017B_D102, guid: 0, agent: None };
        assert_eq!((lite.state(), lite.pending(), lite.phase()), (2, 0, 1));
    }

    fn no_world(_: u32) -> Result<AgentInputs, String> {
        Ok(AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None })
    }

    #[test]
    fn a_ready_request_leaves_state_one_phase_one_with_its_agent() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.request_full_agent(0x4004_B451, AgentReadiness::Ready, &mut b).unwrap();
        let r = *ai.state_record(0x4004_B451).unwrap();
        assert_eq!(r.flags & 0xFFF, 0x101);
        assert_eq!(ai.agent(r.agent.unwrap()).guid, 0x4004_B451);
        assert_eq!(ai.records.len(), 1);
        ai.request_full_agent(0x4004_B451, AgentReadiness::Ready, &mut b).unwrap();
        assert_eq!((ai.records.len(), ai.agents.len()), (1, 1));
        assert!(ai.agent_list.is_empty(), "the list is the sweep's");
    }

    /// `0x58DBB0`: a guid with a full agent answers it, one with a lite record or none answers nothing.
    #[test]
    fn the_managers_agent_of_a_guid_is_the_full_one_only() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.request_full_agent(7, AgentReadiness::Ready, &mut b).unwrap();
        ai.request_full_agent(8, AgentReadiness::NotReady, &mut b).unwrap();
        assert_eq!(ai.full_agent(7).map(|a| a.guid), Some(7));
        assert!(ai.full_agent(8).is_none(), "pending: no agent yet");
        assert!(ai.full_agent(9).is_none(), "no record");
        assert_eq!(ai.full_agent(7).unwrap().infractions, crate::agent::Infractions::default(), "nothing witnessed: seven zero slots");
    }

    #[test]
    fn a_not_ready_request_stays_pending_until_the_sweep_runs_it() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.request_full_agent(0x4004_B451, AgentReadiness::NotReady, &mut b).unwrap();
        let r = ai.state_record(0x4004_B451).unwrap();
        assert_eq!((r.state(), r.pending(), r.phase()), (0, 1, 3));
        ai.request_full_agent(0x4004_B451, AgentReadiness::Ready, &mut b).unwrap();
        assert_eq!(ai.state_record(0x4004_B451).unwrap().flags & 0xFFF, 0x310, "a repeated request while pending is ignored");
        ai.retry_pending(|_| Ok(AgentReadiness::NotReady), &mut b).unwrap();
        assert_eq!(ai.state_record(0x4004_B451).unwrap().flags & 0xFFF, 0x310);
        assert!(ai.agents.is_empty());
        ai.retry_pending(|_| Ok(AgentReadiness::Ready), &mut b).unwrap();
        assert_eq!(ai.state_record(0x4004_B451).unwrap().flags & 0xFFF, 0x101);
        assert_eq!(ai.agent_list, vec![AgentHandle(0)]);
    }

    /// The sweep lists the state-1 agents in record order, after each record's own transition, and builds the
    /// agents in that order from the one random state.
    #[test]
    fn the_sweep_lists_agents_in_record_order() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.request_full_agent(10, AgentReadiness::Ready, &mut b).unwrap();
        ai.request_full_agent(20, AgentReadiness::NotReady, &mut b).unwrap();
        ai.request_full_agent(30, AgentReadiness::NotReady, &mut b).unwrap();
        ai.retry_pending(|g| Ok(if g == 30 { AgentReadiness::Ready } else { AgentReadiness::NotReady }), &mut b).unwrap();
        assert_eq!(ai.agent_list, vec![AgentHandle(0), AgentHandle(1)]);
        assert_eq!((ai.agents[0].guid, ai.agents[1].guid), (10, 30));
        ai.retry_pending(|_| Ok(AgentReadiness::Ready), &mut b).unwrap();
        assert_eq!(ai.agent_list, vec![AgentHandle(0), AgentHandle(2), AgentHandle(1)]);
        let mut want = Lcg::game();
        let a = [10, 30, 20].map(|g| Agent::construct(g, &no_world(g).unwrap(), &mut want));
        assert_eq!([&ai.agents[0], &ai.agents[1], &ai.agents[2]], [&a[0], &a[1], &a[2]]);
        assert_eq!(*b.rng, want);
    }

    #[test]
    fn states_one_and_three_ignore_the_request_and_state_two_is_an_error() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.records.push(StateRecord { flags: 0x103, guid: 1, agent: None });
        ai.records.push(StateRecord { flags: 0x102, guid: 2, agent: None });
        ai.request_full_agent(1, AgentReadiness::Ready, &mut b).unwrap();
        assert_eq!(ai.state_record(1).unwrap().flags, 0x103);
        assert!(ai.request_full_agent(2, AgentReadiness::Ready, &mut b).unwrap_err().contains("FUN_822FA218"));
    }

    #[test]
    fn a_state_zero_record_is_upgraded_in_place() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.records.push(StateRecord { flags: 0x017B_D000, guid: 7, agent: None });
        ai.request_full_agent(7, AgentReadiness::Ready, &mut b).unwrap();
        assert_eq!(ai.state_record(7).unwrap().flags, 0x017B_D101);
        assert_eq!(ai.records.len(), 1);
    }

    #[test]
    fn a_networked_client_does_nothing() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        ai.networked_client = true;
        ai.request_full_agent(7, AgentReadiness::Ready, &mut b).unwrap();
        assert!(ai.records.is_empty());
        assert_eq!(*b.rng, Lcg::game());
    }

    /// A full table drops the record; the transition before the store has built the agent and taken its draws.
    #[test]
    fn a_full_table_drops_the_insert() {
        let mut ai = AiWorld::new();
        let mut rng = Lcg::game();
        let mut b = AgentBuild { rng: &mut rng, inputs: &no_world };
        for g in 0..RECORD_CAP as u32 {
            ai.request_full_agent(g + 1, AgentReadiness::Ready, &mut b).unwrap();
        }
        ai.request_full_agent(0xFFFF, AgentReadiness::Ready, &mut b).unwrap();
        assert_eq!(ai.records.len(), RECORD_CAP);
        assert!(ai.state_record(0xFFFF).is_none());
        assert_eq!(ai.agents.len(), RECORD_CAP + 1);
    }
}
