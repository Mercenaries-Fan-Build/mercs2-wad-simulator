//! New file (one reason): pins [`PEOPLE_KIND`] / [`VEHICLE_KIND`], and through them which of `density_update`'s two
//! demands is people and which vehicles, to what the four `RtPopMembership` kind lists `0x175D8B0 + 0x3814·k` hold in
//! the captures.
//!
//! The table `gate_data/kind_lists.tsv` is written by the notes repo's
//! `docs/reverse_engineer/population_spawner/gates/kind_lists_capture.py` (its docstring has the row layout): per
//! capture the riding vehicle of each player (`[0x198D8EC + 4p]`), each list's key-table count `+0`, array count
//! `+0x380C` and cap `+0x3810`, and each member with whether the `RTHuman` (`0x17BF9C8`) and `RuntimeVehicleInventory`
//! (`0x17BF7E8`) containers hold a record for it, its `RtPopMembership` row, and the `LaneData` row the exe's road
//! lookup `0x4DF720` answers for the row's road.
//!
//! The mid-mission capture discriminates (five, twelve, two and no members); the new-game capture's four lists are
//! empty, so it pins only the counts.

use mercs2_population::{kind_list_count, lane_bounds, people_lane, vehicle_lane, KIND_LISTS, KIND_LIST_STRIDE, PEOPLE_KIND, VEHICLE_KIND};

fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("{s:?}: {e}"))
}

fn dec<T: std::str::FromStr>(s: &str) -> T
where
    T::Err: std::fmt::Debug,
{
    s.parse().unwrap_or_else(|e| panic!("{s:?}: {e:?}"))
}

struct Member {
    key: u32,
    human: bool,
    vehicle_inventory: bool,
    row: Option<[u32; 5]>,
    lanes: Option<[u32; 16]>,
}

#[derive(Default)]
struct List {
    table_count: u32,
    array_count: u32,
    cap: u32,
    members: Vec<Member>,
}

#[derive(Default)]
struct Capture {
    riding: Vec<u32>,
    lists: Vec<List>,
}

fn captures() -> Vec<(String, Capture)> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gate_data/kind_lists.tsv");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut out: Vec<(String, Capture)> = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#') && !l.is_empty()) {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "cap" => out.push((f[1].to_string(), Capture::default())),
            "riding" => {
                let c = &mut out.last_mut().expect("a cap row first").1;
                c.riding = f[2..5].iter().map(|s| hex(s)).collect();
            }
            "list" => {
                let c = &mut out.last_mut().expect("a cap row first").1;
                assert_eq!(dec::<usize>(f[2]), c.lists.len(), "lists in order");
                c.lists.push(List { table_count: dec(f[3]), array_count: dec(f[4]), cap: dec(f[5]), members: Vec::new() });
            }
            "member" => {
                let c = &mut out.last_mut().expect("a cap row first").1;
                let k: usize = dec(f[2]);
                let l = c.lists.get_mut(k).unwrap_or_else(|| panic!("member of list {k} before its list row"));
                assert_eq!(dec::<usize>(f[3]), l.members.len(), "members in order");
                let has_row = f[7] == "1";
                let row: [u32; 5] = std::array::from_fn(|j| hex(f[8 + j]));
                let found = f[13] == "1";
                let lanes: [u32; 16] = std::array::from_fn(|j| hex(f[14 + j]));
                l.members.push(Member {
                    key: hex(f[4]),
                    human: f[5] == "1",
                    vehicle_inventory: f[6] == "1",
                    row: has_row.then_some(row),
                    lanes: found.then_some(lanes),
                });
            }
            other => panic!("row kind {other}"),
        }
    }
    out
}

fn capture(name: &str) -> Capture {
    captures().into_iter().find(|(n, _)| n == name).unwrap_or_else(|| panic!("capture {name}")).1
}

/// The live-count words `0x5051A0` reads are the first words of kind lists 0 and 1 (`0x5051AE`, `0x5051B5`).
#[test]
fn the_live_counts_are_the_kind_lists_first_words() {
    assert_eq!((KIND_LISTS, KIND_LIST_STRIDE), (0x175_D8B0, 0x3814));
    assert_eq!(kind_list_count(PEOPLE_KIND), 0x175_D8B0, "[0x175D8B0], subtracted from the [0xED55B0] demand (0x505243)");
    assert_eq!(kind_list_count(VEHICLE_KIND), 0x176_10C4, "[0x17610C4], subtracted from the [0xED55C8] demand (0x50523F)");
}

/// Each list's two counts agree, and the lists hold 5 / 12 / 2 / 0 mid-mission and nothing at the new game.
#[test]
fn the_counts_match_the_members() {
    for (name, want) in [("mm", [5, 12, 2, 0]), ("ng", [0, 0, 0, 0])] {
        let c = capture(name);
        assert_eq!(c.lists.len(), 4, "{name}: four kind lists");
        for (k, l) in c.lists.iter().enumerate() {
            assert_eq!((l.table_count, l.array_count, l.members.len()), (want[k], want[k], want[k] as usize), "{name} list {k}");
            assert_eq!(l.cap, 0x400, "{name} list {k}: the array's cap +0x3810");
        }
    }
}

/// Every member's `RtPopMembership` row carries its list's index in `+0xF`.
#[test]
fn a_rows_kind_byte_is_its_list() {
    for (name, c) in captures() {
        for (k, l) in c.lists.iter().enumerate() {
            for m in &l.members {
                let row = m.row.unwrap_or_else(|| panic!("{name} list {k}: 0x{:08X} has no RtPopMembership row", m.key));
                assert_eq!((row[3] >> 24) as usize, k, "{name} list {k}: 0x{:08X} row +0xF", m.key);
            }
        }
    }
}

/// [`PEOPLE_KIND`]'s members are humans and [`VEHICLE_KIND`]'s are vehicles.
#[test]
fn people_and_vehicle_lists_hold_humans_and_vehicles() {
    let c = capture("mm");
    let people = &c.lists[PEOPLE_KIND];
    let vehicles = &c.lists[VEHICLE_KIND];
    assert!(!people.members.is_empty() && !vehicles.members.is_empty(), "the mid-mission capture discriminates");
    for m in &people.members {
        assert!(m.human && !m.vehicle_inventory, "people list: 0x{:08X} human {} vehicle {}", m.key, m.human, m.vehicle_inventory);
    }
    for m in &vehicles.members {
        assert!(!m.human && m.vehicle_inventory, "vehicle list: 0x{:08X} human {} vehicle {}", m.key, m.human, m.vehicle_inventory);
    }
}

/// The road's `LaneData` row, the lane a member's row names, and whether the row's side lies within that lane's bounds
/// ([`lane_bounds`], `0x4DF3B0`).
fn lane_of(m: &Member) -> ([u32; 16], i32, bool) {
    let row = m.row.expect("a row");
    let lanes = m.lanes.unwrap_or_else(|| panic!("0x{:08X}: the road 0x{:08X} has no LaneData", m.key, row[0]));
    let lane = ((row[3] & 0xFF) as u8 as i8).unsigned_abs() as usize;
    let side = f32::from_bits(row[2]);
    let (mask, lo, hi) = lane_bounds(&lanes);
    (lanes, lane as i32, mask[lane] == 1 && side >= lo[lane] && hi[lane] >= side)
}

/// The ambient people sit on the lane [`people_lane`] (`0x500100`, the placer's group path) picks and the ambient
/// vehicles on lanes [`vehicle_lane`] (`0x500090`, its one-per-lane path) walks, each within its lane; the one
/// exception is the player's own vehicle (`[0x198D8EC]`), whose row `0x503020` writes from wherever the player drives.
#[test]
fn ambient_members_sit_on_their_kinds_lanes() {
    let c = capture("mm");
    let mut riders = 0;
    for k in [PEOPLE_KIND, VEHICLE_KIND] {
        for m in &c.lists[k].members {
            let (lanes, lane, inside) = lane_of(m);
            assert!(inside, "list {k}: 0x{:08X}'s side lies outside its lane", m.key);
            if c.riding.contains(&m.key) {
                riders += 1;
                continue;
            }
            let picked = if k == PEOPLE_KIND { people_lane(&lanes) } else { vehicle_lane(&lanes, lane) };
            assert_eq!(picked, lane, "list {k}: 0x{:08X} sits on lane {lane} of {lanes:08X?}", m.key);
        }
    }
    assert_eq!(riders, 1, "the player's vehicle is the one rider");
}
