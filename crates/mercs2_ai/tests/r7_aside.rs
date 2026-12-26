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
}

impl Bystander for Street {
    fn position(&self, guid: u32) -> Option<[f32; 3]> {
        (guid == PERSON).then_some(self.at)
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
    fn run_out(&mut self, _: u32) {}
    fn command(&mut self, _: u32, command: Command) {
        if let Command::Move(to) = command {
            self.order = to;
            self.orders += 1;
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
        let mut s = Scene { reactor: Reactor::default(), street: Street { at: [0.0; 3], order: Vec3::ZERO, walled, orders: 0 }, rng: Lcg::new(7) };
        let street = &mut s.street;
        s.reactor.enter(PERSON, &mut s.rng, |r, who, rng| run(r, who, 0.0, rng, street));
        s
    }

    /// Runs `seconds` of frames; he moves at 5 m/s times the stick of his last order.
    fn pass(&mut self, seconds: f32) {
        for _ in 0..(seconds / DT) as usize {
            self.reactor.clock += DT;
            run(&mut self.reactor, 0, DT, &mut self.rng, &mut self.street);
            if !self.street.walled {
                self.street.at[0] += self.street.order.x * 5.0 * DT;
                self.street.at[2] += self.street.order.z * 5.0 * DT;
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

#[test]
fn a_second_car_moves_him_again() {
    let mut s = Scene::new(false);
    s.car(1.5);
    s.pass(5.0);
    let first = s.street.at[0];
    assert!(first > 5.0, "he stepped off to the side away from the car: {first}");
    assert_eq!(s.street.order, Vec3::ZERO, "and stands");
    // 10 s after the first car, when the bars on "Cower" and "RunInPanic" have lifted.
    s.pass(5.0);
    s.car(1.5);
    s.pass(5.0);
    assert!(s.street.at[0] > first + 5.0, "the second car moves him too: {} then {}", first, s.street.at[0]);
    assert_eq!(s.street.order, Vec3::ZERO);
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

/// `0x59A170` (the entry of "WalkTheSidewalks") lays a path only when "PathFollower" holds none, and the body `0x59A220`
/// only then or within 1.5 m of its last point (`0x5958C0`): a run's path is kept, so one who cannot get through goes on
/// being walked at it after the run.
#[test]
fn a_person_who_cannot_get_through_keeps_the_path_of_his_run() {
    let mut s = Scene::new(true);
    s.car(1.5);
    s.pass(8.0);
    assert_eq!(s.reactor.actors[0].path.count, 2, "the run's two points");
    assert_ne!(s.street.order, Vec3::ZERO, "and the order along them");
}
