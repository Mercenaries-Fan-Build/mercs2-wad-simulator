//! The full agent's constructor (x360 `FUN_822D8580`; PC copy in SecuROM VM code) against the captures:
//! `agent/ctor_draws.tsv` holds every captured agent whose ten `FUN_822D7118` timers (`outer + 0x17A0..+0x17C7`)
//! are still the ones the constructor drew (21 agents of `20261021_chris-jacobs-mid-mission` and
//! `mattias-nilson-jacket-skin`; the other 24 have been rewritten since; generator: the AI runtime notes'
//! `gen/agent_ctor_draws_table.py`), with the random state before the constructor's first draw.
//!
//! - From that state, [`Agent::construct`] reproduces the ten timers bit for bit on all 21: the generator is the
//!   game's (`0xDFCBAC`; the states lie 11 548 to 3 286 386 steps behind the mid-mission capture's `0xDFCBAC` and
//!   83 620 to 83 704 behind the jacket-skin one's), draws 2..11 are consecutive, the scale and base are 2.0 and
//!   8.0 and the second timer is halved.
//! - On the two agents whose `inner + 0x528` is still the constructor's, it is the next draw times 10.0: no draw
//!   falls between the timers and `FUN_822D7D50`'s `FUN_822BDAD0`. The others have been rewritten since.

use mercs2_ai::agent::{Agent, AgentInputs};
use mercs2_core::random::Lcg;

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s, 16).unwrap_or_else(|e| panic!("{s}: {e}"))
}

#[test]
fn the_constructor_reproduces_the_captured_draws() {
    let table = include_str!("agent/ctor_draws.tsv");
    let rows: Vec<Vec<&str>> = table.lines().filter(|l| !l.starts_with('#')).map(|l| l.split('\t').collect()).collect();
    assert_eq!(rows.len(), 21, "rows in agent/ctor_draws.tsv");
    let mut with_528 = 0;
    for r in &rows {
        assert_eq!(r.len(), 15, "{r:?}");
        let mut rng = Lcg::new(hex(r[2]));
        let a = Agent::construct(0x4004_0000, &AgentInputs { transform: None, anchor: None, seat: None, perception: None, carrier: 0, carrier_perception: None }, &mut rng);
        for i in 0..10 {
            assert_eq!(a.timers[i].to_bits(), hex(r[3 + i]), "{} outer {} timer {i}", r[0], r[1]);
        }
        if r[13] != "-" {
            assert_eq!(a.draw_528.to_bits(), hex(r[13]), "{} outer {} +0x528", r[0], r[1]);
            with_528 += 1;
        }
        assert_eq!(rng.state, hex(r[14]), "{} outer {}: the state after draw 12", r[0], r[1]);
    }
    assert_eq!(with_528, 2);
}
