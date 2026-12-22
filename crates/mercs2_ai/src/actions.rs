//! The table of everything an AI agent can do: what each action needs, what it makes true, and what it costs.
//!
//! The exe registers 57 static entries (`.data` `0xD17D78`, stride 0x120) as records of 0x90 bytes at
//! `0x017A88E8`; `HumanUse` is registered twice. The rows below are those records as the mid-mission memory dump
//! holds them, in the order of their index (1 to 58; 0 is empty), which is the order the planner tries them in.
//! A condition id `k` is bit `k - 1`. The ids as their users show them: 1 standing, 2 and 3 the other stances,
//! 4 in the air, 5 on foot, 6 in a vehicle, 7 helicopter, 8 tank, 9 boat, 10 at its controls, 11 at a gun,
//! 12 a passenger, 13 armed, 15 aiming, 16 in cover, 21 to 24 still, walking, running, fast, 25 there, 26 fled,
//! 28 investigated, 29 alarm set off, 32 turned to it, 35 attacking, 36 taken, 37 used, 44 to 47 target slots 2
//! to 5 taken, 53 driving the roads, 54 idle, 57 may leave the vehicle.

use crate::planner::State;

/// One action (a record of 0x90 bytes).
#[derive(Debug, PartialEq)]
pub struct Action {
    pub name: &'static str,
    /// `+0x88`: `pandemic_hash_m2` of the name.
    pub key: u32,
    /// `+0x00..=+0x10`, the PC bodies (0 = none): run each think; asked before every run of the plan, true ends
    /// the whole goal (`0x581D30`); start; end; asked before a run, true skips the action (`0x581D60`).
    pub slots: [u32; 5],
    /// `+0x20`
    pub cost: f32,
    /// `+0x24`
    pub weight: f32,
    /// `+0x28`: what must be true.
    pub pre: State,
    /// `+0x58`: what it makes true.
    pub effect: State,
    /// `+0x70`: both.
    pub all: State,
}

impl Action {
    /// Whether the action makes condition `id` true (or false).
    pub fn gives(&self, id: u32, on: bool) -> bool {
        let bit = 1u64 << (id - 1);
        self.effect.care & bit != 0 && (self.effect.value & bit != 0) == on
    }

    /// The action of a record index.
    pub fn of_index(index: usize) -> Option<&'static Action> {
        ACTIONS.get(index.checked_sub(1)?)
    }
}

/// A row: the needs and the effects as (known, true) pairs, and the target slot the needs are about.
const fn act(name: &'static str, key: u32, slots: [u32; 5], cost: f32, pre: (u64, u64, i32), effect: (u64, u64)) -> Action {
    Action {
        name,
        key,
        slots,
        cost,
        weight: 1.0,
        pre: State { care: pre.0, value: pre.1, target: pre.2 },
        effect: State { care: effect.0, value: effect.1, target: -1 },
        all: State { care: pre.0 | effect.0, value: (pre.1 & !effect.0) | effect.1, target: pre.2 },
    }
}

#[rustfmt::skip]
pub static ACTIONS: [Action; 58] = [
    act("HumanTake", 0x12DC_4D21, [0x54B460, 0x54B480, 0x54B4F0, 0, 0], 1.5, (0x110_0010, 0x110_0010, -1), (0x8_0000_0000, 0x8_0000_0000)),
    act("HumanTakeWeapon", 0x832C_42A5, [0x54B460, 0x54B480, 0x54B520, 0, 0], 1.5, (0x1000_0110_0010, 0x1000_0110_0010, 4), (0x8_0000_3000, 0x8_0000_3000)),
    act("HumanInvestigate", 0x5402_AF71, [0x54E480, 0, 0x54E680, 0x772570, 0], 1.5, (0x1_0010_0010, 0x1_0010_0010, -1), (0x88F0_0000, 0x840_0000)),
    act("humanTriggerAlarm", 0x397F_EA77, [0x54E780, 0x54EB60, 0x54E9B0, 0, 0], 1.5, (0x11, 0x11, -1), (0x1000_0000, 0x1000_0000)),
    act("HumanRun", 0xA1EC_6483, [0x54B620, 0, 0, 0, 0], 8.0, (0x11, 0x11, -1), (0x81F0_0000, 0x140_0000)),
    act("HumanWalk", 0x934A_4A9B, [0x54B5C0, 0, 0, 0, 0], 12.0, (0x11, 0x11, -1), (0x81F0_0000, 0x120_0000)),
    act("HumanStop", 0x2B9E_F078, [0x54B680, 0, 0, 0, 0], 0.5, (0x10, 0x10, -1), (0xF0_0000, 0x10_0000)),
    act("HumanScan", 0xA384_03FF, [0x54C0F0, 0, 0x54C110, 0, 0], 0.5, (0x10_0011, 0x10_0011, -1), (0x2000_0000, 0x2000_0000)),
    act("ScanFromVehicle", 0xD778_1566, [0x54C6E0, 0, 0x54C690, 0x54C6B0, 0], 0.6, (0x400, 0x400, -1), (0x2000_0000, 0x2000_0000)),
    act("HumanTurn", 0xF2FA_B049, [0x54C4A0, 0, 0x54C470, 0, 0], 0.5, (0x10_0011, 0x10_0011, -1), (0x8000_0000, 0x8000_0000)),
    act("HumanAlign", 0xC5D1_D6B3, [0x54C4A0, 0, 0x54C5A0, 0, 0], 0.5, (0x10_0011, 0x10_0011, -1), (0x1_0000_0000, 0x1_0000_0000)),
    act("HumanStand", 0x5C8E_686C, [0x54C880, 0, 0, 0, 0], 0.5, (0x10, 0x10, -1), (0x7, 0x1)),
    act("HumanAction", 0x2E24_E416, [0x54C220, 0, 0x54C240, 0, 0], 0.5, (0x10_0011, 0x10_0011, -1), (0x4000_0000, 0x4000_0000)),
    act("HumanUse", 0x0CF0_90D5, [0x54BA80, 0x54BEB0, 0, 0, 0x54C010], 3.0, (0x10, 0x10, -1), (0x10_0000_0000, 0x10_0000_0000)),
    act("HumanTakeCover", 0xB928_9612, [0x54D5C0, 0, 0x54D510, 0x54D570, 0], 3.0, (0x10, 0x10, -1), (0x8000, 0x8000)),
    act("HumanFlee", 0x94E7_2EB4, [0x54D9A0, 0, 0x54D8B0, 0x54D910, 0], 4.0, (0x10, 0x10, -1), (0x200_0000, 0x200_0000)),
    act("HumanObserve", 0x4152_CED4, [0x54DBE0, 0, 0, 0, 0], 1.0, (0x8110_0000, 0x8110_0000, -1), (0x400_0000_0000, 0x400_0000_0000)),
    act("HumanUse", 0x0CF0_90D5, [0x54BA80, 0x54BEB0, 0, 0, 0x54C010], 3.0, (0x10, 0x10, -1), (0x10_0000_0000, 0x10_0000_0000)),
    act("HumanSeat", 0xA07E_9FEF, [0x54DC60, 0, 0, 0, 0], 0.5, (0x8110_0010, 0x8110_0010, -1), (0x2_0000_0000, 0x2_0000_0000)),
    act("HumanSateRest", 0x007C_A2DB, [0x54D880, 0, 0, 0, 0], 4.0, (0x1_0010_0000_0010, 0x1_0010_0000_0010, -1), (0x4_0000_0000_0000, 0x4_0000_0000_0000)),
    act("HumanCombat", 0x36F1_C924, [0x54D0A0, 0x54D1C0, 0x54D1D0, 0x54D280, 0], 0.5, (0x1010, 0x1010, -1), (0x4_0000_0000, 0x4_0000_0000)),
    act("HumanAim", 0x02C3_147F, [0x54CC70, 0x4F2900, 0x6C8210, 0x4F2900, 0], 0.75, (0x10_1010, 0x10_1010, -1), (0x4000, 0x4000)),
    act("HumanIdle", 0x1EDE_D332, [0x54B7B0, 0, 0x6C8210, 0x54B990, 0], 0.5, (0x10, 0x10, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("HumanWalkSidewalks", 0x3B5A_C46C, [0x646200, 0, 0x54B730, 0x54B760, 0], 0.5, (0x10, 0x10, -1), (0x10_0000_0000_0000, 0x10_0000_0000_0000)),
    act("HumanAvoid", 0x06F5_08BB, [0x54D4B0, 0, 0, 0, 0], 5.0, (0x10, 0x10, -1), (0x1_0000, 0x1_0000)),
    act("HumanBoard", 0x3FA5_9950, [0x54C030, 0x54C070, 0, 0, 0], 1.0, (0x4000_01F0_0011, 0x4000_0110_0011, 5), (0x230, 0x220)),
    act("HumanRadioIn", 0xA898_5FF0, [0x54DD20, 0, 0x54DFD0, 0x54E040, 0], 1.0, (0x11, 0x11, -1), (0, 0)),
    act("MindPathMove", 0x9125_C15F, [0x54E0B0, 0, 0x54E3C0, 0x54E450, 0], 1.0, (0x100_0000, 0x100_0000, -1), (0, 0)),
    act("MindIdle", 0x18D4_29AF, [0x646200, 0, 0, 0, 0], 4.0, (0, 0, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("HumanDance", 0xE0D6_8B65, [0x646200, 0, 0x54B9A0, 0x54B9E0, 0], 0.5, (0x10, 0x10, -1), (0x40_0000_0000_0000, 0x40_0000_0000_0000)),
    act("HumanExercise", 0x59A4_028E, [0x646200, 0, 0x54B9C0, 0x54B9E0, 0], 0.5, (0x10, 0x10, -1), (0x80_0000_0000_0000, 0x80_0000_0000_0000)),
    act("HumanConverse", 0xED3C_BD33, [0x54BA20, 0, 0x54BA40, 0x54BA60, 0], 0.5, (0x8000_0010, 0x8000_0010, -1), (0x400_0000_0000_0000, 0x400_0000_0000_0000)),
    act("HeliTakeoff", 0x202D_02BB, [0x5490F0, 0, 0, 0, 0], 1.0, (0x248, 0x240, -1), (0x8, 0x8)),
    act("HeliLand", 0xD70A_4682, [0x549170, 0, 0, 0x4F2900, 0], 30.0, (0x248, 0x248, -1), (0x1F0_0008, 0x110_0000)),
    act("HeliDeliver", 0x7393_D9AC, [0x549650, 0, 0, 0x4F2900, 0], 30.0, (0x3F8, 0x268, -1), (0x100_0100_0000, 0x100_0100_0000)),
    act("HeliPickup", 0x4474_797D, [0x549B80, 0, 0x6C8210, 0x4F2900, 0], 30.0, (0x3F8, 0x268, -1), (0x20_0100_0000, 0x20_0100_0000)),
    act("HeliMove", 0x9567_879A, [0x548E80, 0, 0, 0, 0], 3.0, (0x268, 0x268, -1), (0x1F0_0000, 0x140_0000)),
    act("HeliIdle", 0xCE30_263B, [0x548FC0, 0, 0x548F70, 0, 0], 3.0, (0x260, 0x260, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("HeliAttack", 0x2023_9075, [0x54AEB0, 0, 0x54B110, 0x54B1D0, 0], 1.0, (0x800_0000_13F8, 0x800_0000_1268, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("BoatAttack", 0xE7B3_6BAB, [0x543950, 0, 0x543680, 0x5438A0, 0], 3.0, (0x800_0000_03F0, 0x800_0000_0320, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("BoatMove", 0xC832_54F8, [0x542170, 0, 0, 0, 0], 1.0, (0x320, 0x320, -1), (0x100_0000, 0x100_0000)),
    act("BoatStop", 0x4923_F43B, [0x541330, 0, 0, 0, 0], 1.0, (0x320, 0x320, -1), (0xF0_0000, 0x10_0000)),
    act("BoatIdle", 0xF3EB_B761, [0x544120, 0, 0x5440D0, 0, 0], 0.5, (0x3F0, 0x320, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("TankAttack", 0xC7F3_E921, [0x54FD50, 0, 0x54FB80, 0x54FCA0, 0], 3.0, (0x800_0000_0280, 0x800_0000_0280, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("TurretAttack", 0x151A_52EF, [0x5511C0, 0, 0x551110, 0, 0], 3.0, (0x800_0000_0400, 0x800_0000_0400, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("TankMove", 0xF800_1526, [0x54FB30, 0, 0, 0, 0], 6.0, (0x280, 0x280, -1), (0x1F0_0000, 0x140_0000)),
    act("TurretIdle", 0x1E7A_D7FD, [0x551280, 0, 0, 0, 0], 0.5, (0x400, 0x400, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("TankIdle", 0x7A58_DF6F, [0x550B70, 0, 0x550C40, 0, 0], 0.5, (0x280, 0x280, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("TankDriveRoads", 0x7CD1_68CC, [0x550DA0, 0, 0x550EC0, 0x550EF0, 0], 0.1, (0x280, 0x280, -1), (0x10_0000_0000_0000, 0x10_0000_0000_0000)),
    act("CarMove", 0xAE4C_E61E, [0x546710, 0, 0x6C8210, 0x4F2900, 0], 1.0, (0x3F0, 0x220, -1), (0x1F0_0000, 0x110_0000)),
    act("CarDriveRoads", 0xF527_6F64, [0x545D10, 0, 0x545EB0, 0x545F60, 0], 0.1, (0x3F0, 0x220, -1), (0x10_0000_0000_0000, 0x10_0000_0000_0000)),
    act("CarStop", 0xF080_B291, [0x5445B0, 0, 0, 0, 0], 0.5, (0x3F0, 0x220, -1), (0xF0_0000, 0x10_0000)),
    act("CarIdle", 0xE899_8807, [0x546960, 0, 0x546980, 0, 0], 0.5, (0x3F0, 0x220, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("CarAttack", 0xEB87_2C69, [0x546CE0, 0, 0x546B00, 0x546C20, 0], 3.0, (0x800_0000_03F0, 0x800_0000_0220, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("CarPassengerIdle", 0xD07D_786D, [0x546760, 0, 0, 0x54B990, 0], 0.5, (0x830, 0x820, -1), (0x20_0000_0000_0000, 0x20_0000_0000_0000)),
    act("CarPursue", 0x977A_8ADB, [0x547D90, 0, 0x546B00, 0x546C20, 0], 2.0, (0x200_0800_0000_03F0, 0x200_0800_0000_0220, 2), (0x4_0000_0000, 0x4_0000_0000)),
    act("RiderExit", 0xFDB1_2157, [0x54EC00, 0, 0x54EC30, 0, 0], 1.0, (0x800, 0x800, -1), (0x10, 0x10)),
    act("HumanExit", 0xD8BE_EE08, [0x54C930, 0, 0x54C8E0, 0, 0], 5.0, (0x100_0000_0000_0018, 0x100_0000_0000_0000, -1), (0x3F0, 0x10)),
];

/// `0x54E760`: the order of `humanTriggerAlarm`'s four candidate spots (`0x54E9B0` hands it to `qsort` with records of
/// 0x14 bytes: place `+0x00..+0x0C`, squared distance `+0x0C`, key `+0x10`). Takes the squared distances of the two
/// records: true when `a` is farther than `b` (`comiss`; a NaN on either side answers false).
pub fn alarm_spot_after(a_distance_sq: f32, b_distance_sq: f32) -> bool {
    a_distance_sq > b_distance_sq
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every key is the name's hash (an action's name is its identity).
    #[test]
    fn the_keys_are_the_names() {
        for a in &ACTIONS {
            assert_eq!(mercs2_formats::hash::pandemic_hash_m2(a.name), a.key, "{}", a.name);
        }
    }

    /// The rows sit at their record indices.
    #[test]
    fn the_rows_are_in_the_order_of_their_records() {
        for (i, name) in [(4, "humanTriggerAlarm"), (15, "HumanTakeCover"), (21, "HumanCombat"), (23, "HumanIdle"), (28, "MindPathMove"), (45, "TurretAttack"), (54, "CarAttack"), (58, "HumanExit")] {
            assert_eq!(Action::of_index(i).map(|a| a.name), Some(name));
        }
        assert_eq!(Action::of_index(0), None);
    }
}
