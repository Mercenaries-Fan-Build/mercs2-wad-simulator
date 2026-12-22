//! Tests of the native template readers `FUN_00639120` … `FUN_0063A850` (`mercs2_formats::template_records`)
//! against the exe's own code run by `mercs2_probe fn-vectors` (`tests/fn_vectors/<va>.yaml`, `<va>.vec`).
//!
//! Each vectors row ran the exe's reader on a stream holding the case's record bytes. Two stand-ins are poked
//! into the image and named in every spec: the stream's read slot (`vtable + 0x14`) and, for the pool readers,
//! a trampoline over the first bytes of `FUN_0064A600` that makes its insert add a key when the case says so.
//! The recording stubs behind them capture what the reader hands on. The test builds the same calls from the
//! port's reader item and compares them to the exe's, plus the size the reader asked the stream for.
//!
//! The vectors do not reach a row's `class`, `version` or `converter`: those are the registrar
//! `FUN_0064EE60`'s values.

use mercs2_formats::fn_vectors::{End, Vectors};
use mercs2_formats::template_records::{reader_at, Call, Reader, State, Store};

const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

mod support {
    use super::*;

    pub struct Stub {
        pub name: String,
        /// Per argument: its name and the bytes recorded behind it, if it is a pointer with `bytes`.
        pub args: Vec<(String, Option<usize>)>,
    }

    pub struct Raw {
        pub stub: usize,
        pub words: Vec<u32>,
        pub bufs: Vec<Option<Vec<u8>>>,
    }

    /// The `# stub:` header lines: `<i> <name> at=0x… args=a:word,b:84`.
    pub fn stubs(v: &Vectors) -> Vec<Stub> {
        v.header
            .iter()
            .filter(|(k, _)| k == "stub")
            .map(|(_, val)| {
                let mut it = val.split_whitespace();
                let _index = it.next().expect("stub index");
                let name = it.next().expect("stub name").to_string();
                let _at = it.next().expect("stub at");
                let args = it
                    .next()
                    .and_then(|a| a.strip_prefix("args="))
                    .expect("stub args")
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(|a| {
                        let (n, w) = a.split_once(':').expect("arg name:width");
                        (n.to_string(), if w == "word" { None } else { Some(w.parse().expect("buffer width")) })
                    })
                    .collect();
                Stub { name, args }
            })
            .collect()
    }

    /// The recorded calls of the `calls` capture: `u32 count`, then per call `u32 stub, u32 return address`,
    /// per argument `u32 word` and, with `bytes`, the bytes.
    pub fn calls(stubs: &[Stub], mut b: &[u8]) -> Vec<Raw> {
        fn take<'a>(b: &mut &'a [u8], n: usize) -> &'a [u8] {
            let (head, rest) = b.split_at(n);
            *b = rest;
            head
        }
        fn word(b: &mut &[u8]) -> u32 {
            u32::from_le_bytes(take(b, 4).try_into().expect("a word"))
        }
        let n = word(&mut b);
        assert!(n <= 2, "a reader makes at most an upsert and a notify, the capture counts {n}");
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word(&mut b) as usize;
            let _ret = word(&mut b);
            let mut words = Vec::new();
            let mut bufs = Vec::new();
            for (_, w) in &stubs[stub].args {
                words.push(word(&mut b));
                bufs.push(w.map(|w| take(&mut b, w).to_vec()));
            }
            out.push(Raw { stub, words, bufs });
        }
        assert!(b.is_empty(), "the calls capture has {} bytes left over", b.len());
        out
    }

    /// `name:kind@0xADDR`-style entries of the `# args:` header: argument names in slot order and the
    /// address of each `global`.
    pub fn args(v: &Vectors) -> Vec<(String, Option<u32>)> {
        v.header
            .iter()
            .find(|(k, _)| k == "args")
            .expect("args header")
            .1
            .split(',')
            .map(|a| {
                let (n, rest) = a.split_once(':').expect("arg name:kind");
                let at = rest.split_once("@0x").map(|(_, h)| u32::from_str_radix(h, 16).expect("global address"));
                (n.to_string(), at)
            })
            .collect()
    }

    pub fn captures(v: &Vectors) -> Vec<String> {
        v.header.iter().find(|(k, _)| k == "captures").expect("captures header").1.split(',').map(str::to_string).collect()
    }

    /// The address of a `mem:0x…:4` capture.
    pub fn mem_capture(captures: &[String], at: usize) -> u32 {
        let c = captures[at].strip_prefix("mem:0x").expect("a mem capture");
        u32::from_str_radix(c.split(':').next().expect("address"), 16).expect("hex address")
    }

    pub fn word(b: &[u8]) -> u32 {
        u32::from_le_bytes(b[..4].try_into().expect("a word"))
    }
}

use support::*;

/// Runs every row of `vectors` (the exe's reader at `va`) through the port's reader and compares the calls,
/// the stream read size and, for a pool reader, the counter and the class id the exe passed on.
fn check(va: u32, vectors: &str) {
    let v = Vectors::parse(vectors).expect("vectors file");
    assert_eq!(v.header("function"), Some(format!("0x{va:08x}").as_str()));
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256));
    let reader: &Reader = reader_at(va).expect("a reader of the port's table");
    let stubs = stubs(&v);
    let args = args(&v);
    let caps = captures(&v);
    let slot = |n: &str| args.iter().position(|(a, _)| a == n);
    let key_at = slot("key").expect("key slot");
    let src_at = slot("src").expect("src slot");
    assert!(!v.cases.is_empty());
    let mut notified = 0;
    let mut grown = 0;
    for case in &v.cases {
        assert_eq!(case.end, End::Returned, "case {}: {}", case.index, case.detail);
        assert_eq!(word(&case.outputs[0]), 1, "case {}: the reader returns 1", case.index);
        let key = word(&case.inputs[key_at]);
        // A reader without a third argument pushes the literal 0, so the port is handed a nonzero word there:
        // a table row that wrongly forwards it then differs from the exe's call.
        let second = slot("second").map_or(0x5EC0_4D00, |i| word(&case.inputs[i]));
        let src = &case.inputs[src_at];
        let raw = calls(&stubs, &case.outputs[1]);
        let size = word(case.outputs.last().expect("the read size capture"));
        assert_eq!(size as usize, reader.bytes, "case {}: the size the reader asks the stream for", case.index);

        let (state, want) = match reader.store {
            Store::Pool { container } => {
                let flag = |n: &str| case.inputs[slot(n).expect("flag slot")][0] != 0;
                let state = State { grew: flag("grew"), notify: flag("notify_on") };
                let counter_at = mem_capture(&caps, 2);
                let counter_in = word(&case.inputs[slot("counter").expect("counter slot")]);
                let counter_out = word(&case.outputs[2]);
                let id_at = args[slot("id").expect("id slot")].1.expect("id address");
                let id = i16::from_le_bytes(case.inputs[slot("id").expect("id slot")][..2].try_into().expect("a short"));
                let mut want = Vec::new();
                for r in &raw {
                    match stubs[r.stub].name.as_str() {
                        "upsert" => {
                            want.push(Call::Upsert { container: r.words[2], key: r.words[0], record: r.bufs[1].clone().expect("record") });
                            if counter_out == counter_in.wrapping_add(1) {
                                want.push(Call::Count { at: counter_at });
                            } else {
                                assert_eq!(counter_out, counter_in, "case {}: the counter moves by one or not at all", case.index);
                            }
                        }
                        "notify" => {
                            assert_eq!(r.words[1] as i32, i32::from(id), "case {}: the id the exe passes is the sign-extended short", case.index);
                            want.push(Call::Notify { key: r.words[0], id_at });
                        }
                        other => panic!("case {}: unexpected stub {other}", case.index),
                    }
                }
                notified += raw.iter().filter(|r| stubs[r.stub].name == "notify").count();
                grown += usize::from(counter_out == counter_in.wrapping_add(1));
                assert_eq!(container, r_container(&raw), "case {}: the container the exe inserts into", case.index);
                (state, want)
            }
            Store::Table { container, .. } => {
                assert_eq!(raw.len(), 1, "case {}: one table insert", case.index);
                let r = &raw[0];
                assert_eq!(stubs[r.stub].name, "table");
                let want = vec![Call::TableInsert {
                    container: r.words[0],
                    key: r.words[1],
                    second: r.words[2],
                    hash: r.words[3],
                    record: r.bufs[4].clone().expect("record"),
                }];
                assert_eq!(container, r.words[0], "case {}: the table the exe inserts into", case.index);
                (State { grew: false, notify: false }, want)
            }
        };
        let got = reader.read(key, second, src, state).expect("the port's reader reads the record");
        assert_eq!(got, want, "case {}: the calls after the read", case.index);
    }
    if matches!(reader.store, Store::Pool { .. }) {
        assert!(grown > 0, "some case adds a key");
        assert!(notified > 0, "some case notifies");
        assert!(grown < v.cases.len(), "some case adds no key");
    }
}

/// The container a pool reader's upsert was handed in `edi`.
fn r_container(raw: &[Raw]) -> u32 {
    raw.iter().find(|r| r.words.len() == 3).expect("an upsert call").words[2]
}

macro_rules! reader_tests {
    ($($name:ident, $va:literal, $file:literal;)*) => {
        $(
            #[test]
            fn $name() {
                check($va, include_str!(concat!("fn_vectors/", $file, ".vec")));
            }
        )*
    };
}

reader_tests! {
    fn_00639120_helicopter_physics_ai_reader, 0x0063_9120, "00639120";
    fn_00639190_jet_physics_reader, 0x0063_9190, "00639190";
    fn_00639200_building_physics_reader, 0x0063_9200, "00639200";
    fn_00639270_tiny_geometry_object_reader, 0x0063_9270, "00639270";
    fn_006392e0_collapse_physics_reader, 0x0063_92E0, "006392e0";
    fn_006394f0_powered_gate_reader, 0x0063_94F0, "006394f0";
    fn_00639530_connect_point_reader, 0x0063_9530, "00639530";
    fn_00639570_rope_reader, 0x0063_9570, "00639570";
    fn_006395e0_buoyancy_reader, 0x0063_95E0, "006395e0";
    fn_00639650_explosion_fudge_reader, 0x0063_9650, "00639650";
    fn_006396c0_weapon_effects_reader, 0x0063_96C0, "006396c0";
    fn_00639730_weapon_recoil_vehicle_reader, 0x0063_9730, "00639730";
    fn_006397a0_weapon_barrel_reader, 0x0063_97A0, "006397a0";
    fn_00639810_weapon_projectile_base_reader, 0x0063_9810, "00639810";
    fn_00639880_weapon_scatter_reader, 0x0063_9880, "00639880";
    fn_006398f0_ai_skill_reader, 0x0063_98F0, "006398f0";
    fn_00639960_ai_patrol_reader, 0x0063_9960, "00639960";
    fn_006399d0_ai_helicopter_reader, 0x0063_99D0, "006399d0";
    fn_00639a40_ai_driving_reader, 0x0063_9A40, "00639a40";
    fn_00639ab0_squad_reader, 0x0063_9AB0, "00639ab0";
    fn_00639b20_squad_unit_link_reader, 0x0063_9B20, "00639b20";
    fn_00639b70_squad_source_reader, 0x0063_9B70, "00639b70";
    fn_00639bb0_weapon_thrown_reader, 0x0063_9BB0, "00639bb0";
    fn_00639c20_weapon_trigger_reader, 0x0063_9C20, "00639c20";
    fn_00639c90_weapon_ui_reader, 0x0063_9C90, "00639c90";
    fn_00639d00_weapon_scope_reader, 0x0063_9D00, "00639d00";
    fn_00639d70_explosive_reader, 0x0063_9D70, "00639d70";
    fn_00639de0_controller_velocity_reader, 0x0063_9DE0, "00639de0";
    fn_00639e50_projectile_physics_reader, 0x0063_9E50, "00639e50";
    fn_00639ec0_flight_noise_reader, 0x0063_9EC0, "00639ec0";
    fn_00639f30_trigger_on_timer_reader, 0x0063_9F30, "00639f30";
    fn_00639fa0_spawn_on_death_reader, 0x0063_9FA0, "00639fa0";
    fn_00639fe0_timer_response_reader, 0x0063_9FE0, "00639fe0";
    fn_0063a050_pickup_reader, 0x0063_A050, "0063a050";
    fn_0063a090_human_animation_system_reader, 0x0063_A090, "0063a090";
    fn_0063a100_human_animation_set_reader, 0x0063_A100, "0063a100";
    fn_0063a170_vehicle_animation_set_reader, 0x0063_A170, "0063a170";
    fn_0063a250_equipment_dock_reader, 0x0063_A250, "0063a250";
    fn_0063a290_equipment_link_reader, 0x0063_A290, "0063a290";
    fn_0063a2e0_animation_response_reader, 0x0063_A2E0, "0063a2e0";
    fn_0063a320_camera_car_preset_reader, 0x0063_A320, "0063a320";
    fn_0063a390_camera_car_preset_link_reader, 0x0063_A390, "0063a390";
    fn_0063a3d0_camera_helicopter_reader, 0x0063_A3D0, "0063a3d0";
    fn_0063a410_camera_turret_reader, 0x0063_A410, "0063a410";
    fn_0063a450_camera_tank_reader, 0x0063_A450, "0063a450";
    fn_0063a490_camera_shake_reader, 0x0063_A490, "0063a490";
    fn_0063a500_human_camera_modifier_reader, 0x0063_A500, "0063a500";
    fn_0063a570_controller_player_reader, 0x0063_A570, "0063a570";
    fn_0063a5e0_controller_vehicle_reader, 0x0063_A5E0, "0063a5e0";
    fn_0063a650_controller_car_reader, 0x0063_A650, "0063a650";
    fn_0063a6c0_controller_boat_reader, 0x0063_A6C0, "0063a6c0";
    fn_0063a730_controller_tank_reader, 0x0063_A730, "0063a730";
    fn_0063a7a0_controller_lw_reader, 0x0063_A7A0, "0063a7a0";
    fn_0063a810_controller_turret_reader, 0x0063_A810, "0063a810";
    fn_0063a850_controller_weapon_reader, 0x0063_A850, "0063a850";
}

/// The generic path of the port (`worldentity` groups with their schema's payload stride) against each
/// reader's registered version and size, on the retail container.
#[cfg(feature = "retail")]
mod retail {
    use std::fs::File;
    use std::path::Path;

    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::template_records::{group_records, READERS};
    use mercs2_formats::ucfx::parse_block_entry_table;
    use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

    fn retail_worldentity() -> Vec<u8> {
        let wad = mercs2_formats::game_paths::local_config_vz_wad(Path::new(env!("CARGO_MANIFEST_DIR")))
            .unwrap_or_else(|e| panic!("{e}"));
        let mut f = File::open(&wad).expect("open vz.wad");
        let size = f.metadata().expect("stat vz.wad").len();
        let archive = load_ffcs_archive(&mut f, size).expect("read FFCS");
        let rows: Vec<_> = archive.aset.iter().filter(|a| a.asset_hash == RETAIL_WORLDENTITY_NAME_HASH).collect();
        assert_eq!(rows.len(), 1, "one ASET row names the worldentity");
        let dec = decompress_block(&mut f, &archive.indx, rows[0].block_index()).expect("decompress");
        let (_n, entries) = parse_block_entry_table(&dec);
        let mut pos = 4 + 16 * entries.len();
        let mut found = Vec::new();
        for e in &entries {
            let end = pos + e.chunk_size as usize;
            if e.type_hash == WORLDENTITY_TYPE_HASH {
                found.push(dec[pos..end].to_vec());
            }
            pos = end;
        }
        assert_eq!(found.len(), 1, "the block carries one worldentity");
        found.pop().expect("one worldentity")
    }

    /// Every retail group of a class the readers load carries the reader's registered `info` version and
    /// records of exactly the reader's size, so the port's generic read keeps the bytes the reader stores,
    /// except `EquipmentLink` (`FUN_0063A290`), the one keyed group among them (`info` flags bit 0). For a
    /// keyed group `FUN_00654940` reads the payload's first dword itself and hands it to the reader as
    /// `second` (`0x654DB9` … `0x654DD6`), so the reader's 12 bytes are the other 12 of the 16-byte payload.
    /// `group_records` does not split that dword off and returns an error for the group.
    #[test]
    fn retail_groups_carry_each_readers_version_and_record_size() {
        let c = retail_worldentity();
        let we = WorldEntity::parse(&c).expect("typed parse");
        let mut problems = Vec::new();
        for r in READERS {
            let groups = we.groups_of(r.class).count();
            match group_records(&we, r) {
                Ok(records) => println!("{:#010X} {}: {groups} group(s), {} record(s) of {:#x} bytes", r.va, r.class, records.len(), r.bytes),
                Err(e) => problems.push((r.class, e)),
            }
        }
        let classes: Vec<&str> = problems.iter().map(|(c, _)| *c).collect();
        assert_eq!(classes, ["EquipmentLink"], "{problems:#?}");
        let keyed: Vec<&str> = READERS.iter().filter(|r| we.groups_of(r.class).any(|g| g.keyed)).map(|r| r.class).collect();
        assert_eq!(keyed, ["EquipmentLink"], "the keyed groups among the readers' classes");
        let c = we.groups_of("EquipmentLink").next().expect("an EquipmentLink group");
        let fields: Vec<(u16, u8, u8)> = c.schema.fields.iter().map(|f| (f.byte_offset, f.bit_start, f.bit_width)).collect();
        println!("EquipmentLink: version {}, payload stride {}, fields {fields:?}", c.version, c.schema.payload_stride);
        assert_eq!((c.version, c.schema.payload_stride), (0x50, 16));
    }
}
