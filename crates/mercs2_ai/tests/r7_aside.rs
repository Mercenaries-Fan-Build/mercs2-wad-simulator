//! A bystander told to get out of a car's way, through the whole tree: port only, no vectors. The behaviours whose code
//! is missing ("Cower", "RunInPanic", "WalkTheSidewalks") must not keep him from dodging again.

use mercs2_ai::behaviours::{run, Bystander};
use mercs2_ai::mind::Command;
use mercs2_ai::post::Message;
use mercs2_ai::reactor::Reactor;
use mercs2_core::glam::Vec3;
use mercs2_core::random::Lcg;

const PERSON: u32 = 0x4000_0001;
const DT: f32 = 1.0 / 30.0;

/// One person in an empty street; with `walled`, he gets nowhere however he walks.
struct Street {
    at: [f32; 3],
    order: Vec3,
    walled: bool,
    orders: usize,
    /// Each run-out (`0x596BD0`).
    run_outs: Vec<RunOut>,
    /// The frame counter, one per `Scene::pass` frame.
    frame: usize,
    /// The frame of his first walking order.
    first_order: Option<usize>,
    /// Removed by the game at the end of the fade (`0x4F30D0`'s queue): gone from the street, given no more orders.
    deleted: bool,
    /// The reactor's clock at the start of the frame being run.
    clock: f32,
    /// The `since` of his "RunInDir" node as the last frame before the run-out left it (`0x597680` times from it).
    run_since: Option<f32>,
}

/// One run-out: the orders he had been given, the frame and clock it came on, and the `since` of his "RunInDir" node.
struct RunOut {
    guid: u32,
    orders: usize,
    frame: usize,
    clock: f32,
    since: Option<f32>,
}

/// The fade after a run-out: `0.5` s (`0xBBB99C`) at 30 frames a second.
const FADE_FRAMES: usize = 15;
/// One tick of his tree at level of detail 3: "HighLevel"'s period there, 0.2 s.
const TREE_TICK: f32 = 0.2;

impl Bystander for Street {
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        (guid == PERSON && !self.deleted).then_some(self.at)
    }
    fn rotation(&self, _: u32) -> Option<[f32; 4]> {
        Some([0.0, 0.0, 0.0, 1.0])
    }
    fn velocity(&self, _: u32) -> Option<[f32; 3]> {
        None
    }
    fn radius(&self, _: u32) -> Option<f32> {
        Some(0.3)
    }
    fn nearby(&self, _: usize) -> Vec<u32> {
        Vec::new()
    }
    fn post_message(&mut self, _: Message) {}
    fn health(&self, _: u32) -> Option<f32> {
        Some(100.0)
    }
    fn bars_cower(&self, _: u32) -> bool {
        false
    }
    fn delete(&mut self, _: u32) {}
    fn run_out(&mut self, guid: u32) {
        self.run_outs.push(RunOut { guid, orders: self.orders, frame: self.frame, clock: self.clock, since: self.run_since });
    }
    fn command(&mut self, _: u32, command: Command) {
        if self.deleted {
            return;
        }
        if let Command::Move(to) = command {
            self.order = to;
            self.orders += 1;
            self.first_order.get_or_insert(self.frame);
        }
    }
}

struct Scene {
    reactor: Reactor,
    street: Street,
    rng: Lcg,
}

impl Scene {
    fn new(walled: bool) -> Scene {
        let street = Street { at: [0.0; 3], order: Vec3::ZERO, walled, orders: 0, run_outs: Vec::new(), frame: 0, first_order: None, deleted: false, clock: 0.0, run_since: None };
        let mut s = Scene { reactor: Reactor::default(), street, rng: Lcg::new(7) };
        let street = &mut s.street;
        s.reactor.enter(PERSON, &mut s.rng, |r, who, rng| run(r, who, 0.0, rng, street));
        s
    }

    /// Runs `seconds` of frames; he moves at 5 m/s times the stick of his last order.
    fn pass(&mut self, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            self.reactor.clock += DT;
            self.street.frame += 1;
            self.street.clock = self.reactor.clock;
            let actor = &self.reactor.actors[0];
            if let Some(node) = actor.behaviours.of(mercs2_formats::hash::pandemic_hash_m2("RunInDir")) {
                self.street.run_since = Some(actor.behaviours.all[node].since);
            }
            run(&mut self.reactor, 0, DT, &mut self.rng, &mut self.street);
            if !self.street.walled && !self.street.deleted {
                self.street.at[0] += self.street.order.x * 5.0 * DT;
                self.street.at[2] += self.street.order.z * 5.0 * DT;
            }
            if let Some(run_out) = self.street.run_outs.first().map(|r| r.frame) {
                if self.street.frame >= run_out + FADE_FRAMES {
                    self.street.deleted = true;
                }
            }
        }
    }

    /// A car coming along +z past him, told as the dodge pass tells it, every half second for `seconds`.
    fn car(&mut self, seconds: f32) {
        for _ in 0..(seconds / 0.5) as usize {
            let threat = [self.street.at[0] - 0.5, 0.0, self.street.at[2] - 15.0];
            let at = self.street.at;
            let clock = self.reactor.clock;
            let actor = &mut self.reactor.actors[0];
            let flee = actor.behaviours.of(mercs2_formats::hash::pandemic_hash_m2("Flee")).expect("a person has a Flee");
            actor.flee_from(flee, [0.0, 0.0, 15.0], threat, clock, &|_| Some(at));
            self.pass(0.5);
        }
    }
}

/// Replaces `a_second_car_moves_him_again`, which pinned a port behaviour. The exe does not have him stand and wait for
/// a second car: `RunInDir` (`0x597680`) runs him for 2.0 s (`0xB92874`), then `0x596BD0` puts him on the fade list and
/// the fade ends in his deletion (`alpha_anim` tests). So the run-out comes once, at the end of the run, and after it he
/// is given no further order. Whether the delete happens is the game's (`mercs2_engine`), not this mock's.
#[test]
fn a_person_told_to_run_out_of_a_car_is_faded_once_at_the_end_of_his_run() {
    let mut s = Scene::new(false);
    s.car(1.5);
    s.pass(5.0);
    assert_eq!(s.street.run_outs.len(), 1, "one run-out");
    let run_out = &s.street.run_outs[0];
    assert_eq!(run_out.guid, PERSON, "the run-out is for him");
    assert!(run_out.orders > 0, "he ran before the run-out: {} orders", run_out.orders);
    assert!(s.street.at[0] > 5.0, "he stepped off to the side, away from the car: {}", s.street.at[0]);
    // `0x597680` runs him while the clock is more than 2.0 s (0xB92874) past the node's `since` (set when the node is
    // entered). His tree ticks its body at the root's period, "HighLevel"'s `[1.0, 0.5, 0.25, 0.2]` at level of detail 3
    // (`0x592600`'s `due`), so the run-out is the first tick of the root after 2.0 s: at most one such tick later.
    let since = run_out.since.expect("his RunInDir node was entered");
    let ran = run_out.clock - since;
    assert!(ran > 2.0 && ran <= 2.0 + TREE_TICK + DT, "the run-out comes at the first tick of his tree after 2.0 s from the node's since: {ran} s");
    assert!(s.street.deleted, "the fade ends in his deletion");
    let before = s.street.orders;
    s.car(1.5);
    assert_eq!(s.street.run_outs.len(), 1, "a second car finds him gone: no second run-out");
    assert_eq!(s.street.orders, before, "and gives him no order");
}

#[test]
fn a_person_alarmed_by_a_blow_keeps_still_and_still_dodges() {
    let mut s = Scene::new(false);
    for _ in 0..20 {
        s.reactor.alarm(0, true);
        s.pass(0.25);
    }
    assert_eq!((s.street.orders, s.street.at), (0, [0.0; 3]), "the running of a panic is not ported: no order");
    s.car(1.5);
    s.pass(5.0);
    assert!(s.street.at[0] > 5.0, "a car still moves him: {}", s.street.at[0]);
}

/// Replaces `a_person_who_cannot_get_through_keeps_the_path_of_his_run`, which pinned a port path (`path.count`) the exe
/// does not show. The exe's run is the same whether or not he gets through: the run is 2.0 s, then the run-out (`0x596BD0`).
/// So a walled person who is told to run is run-out once at the end of the run, and is given no order after it.
#[test]
fn a_person_who_cannot_get_through_fades_at_the_end_of_his_run() {
    let mut s = Scene::new(true);
    s.car(1.5);
    s.pass(8.0);
    assert_eq!(s.street.run_outs.len(), 1, "one run-out, however far he got");
    let orders_then = s.street.run_outs[0].orders;
    assert_eq!(s.reactor.actors[0].path.count, 2, "the run's two points: 0x597680 does not clear the path, so he keeps walking it");
    assert!(s.street.deleted, "removed at the end of the fade");
    // The run-out's own frame and the fade's frames: the game removes him at the end of the fade, so no order comes after.
    assert!(s.street.orders - orders_then <= FADE_FRAMES + 1, "orders only during the fade: {} after the run-out", s.street.orders - orders_then);
}
