//! Tests of the native template readers `FUN_0063CBE0` … `FUN_0063D2A0` (`mercs2_formats::template_records`)
//! against the exe's own code run by `mercs2_probe fn-vectors` (`tests/fn_vectors/<va>.yaml`, `<va>.vec`).
//! `ConstraintLink`'s reader `FUN_0063CCD0` is tested in `seat_link.rs`.
//!
//! Each vectors row ran the exe's reader on a stream holding the case's record bytes. Two stand-ins are poked
//! into the image and named in every spec: the stream's read slot (`vtable + 0x14`) and, for the pool readers,
//! a trampoline over the first bytes of `FUN_0064A600` that makes its insert add a key when the case says so.
//! The recording stubs behind them capture what the reader hands on. The test builds the same calls from the
//! port's reader item and compares them to the exe's, plus the size the reader asked the stream for. The table
//! readers' rows push a third word the exe's reader ignores.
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
    fn_0063cbe0_sticky_reader, 0x0063_CBE0, "0063cbe0";
    fn_0063cc50_osm_parameter_reader, 0x0063_CC50, "0063cc50";
    fn_0063cc90_osm_state_parameter_reader, 0x0063_CC90, "0063cc90";
    fn_0063cd20_damage_chunks_reader, 0x0063_CD20, "0063cd20";
    fn_0063cd60_homing_weapon_reader, 0x0063_CD60, "0063cd60";
    fn_0063cdd0_homing_projectile_reader, 0x0063_CDD0, "0063cdd0";
    fn_0063ce40_homing_target_reader, 0x0063_CE40, "0063ce40";
    fn_0063ceb0_building_collapse_anim_reader, 0x0063_CEB0, "0063ceb0";
    fn_0063cef0_model_mixer_profile_reader, 0x0063_CEF0, "0063cef0";
    fn_0063cf60_carryable_reader, 0x0063_CF60, "0063cf60";
    fn_0063cfd0_material_emitter_reader, 0x0063_CFD0, "0063cfd0";
    fn_0063d010_atmosphere_base_reader, 0x0063_D010, "0063d010";
    fn_0063d140_disable_material_effect_reader, 0x0063_D140, "0063d140";
    fn_0063d180_disable_damage_effect_reader, 0x0063_D180, "0063d180";
    fn_0063d1c0_grapple_parameters_reader, 0x0063_D1C0, "0063d1c0";
    fn_0063d230_ribbon_reader, 0x0063_D230, "0063d230";
    fn_0063d2a0_speed_limit_reader, 0x0063_D2A0, "0063d2a0";
}

/// The port's by-name loaders of these classes (`template_fields`, the registrar's converters) name the same
/// converter address, class and container as the table's rows and build a record of the reader's size.
#[test]
fn rows_agree_with_the_by_name_loaders() {
    use mercs2_formats::template_fields as f;
    let loaders = [
        (0x0063_CBE0, f::STICKY),
        (0x0063_CC50, f::OSM_PARAMETER),
        (0x0063_CC90, f::OSM_STATE_PARAMETER),
        (0x0063_CD20, f::DAMAGE_CHUNKS),
        (0x0063_CEB0, f::BUILDING_COLLAPSE_ANIM),
        (0x0063_CEF0, f::MODEL_MIXER_PROFILE),
        (0x0063_CF60, f::CARRYABLE),
        (0x0063_CFD0, f::MATERIAL_EMITTER),
        (0x0063_D140, f::DISABLE_MATERIAL_EFFECT),
        (0x0063_D180, f::DISABLE_DAMAGE_EFFECT),
        (0x0063_D1C0, f::GRAPPLE_PARAMETERS),
        (0x0063_D230, f::RIBBON),
        (0x0063_D2A0, f::SPEED_LIMIT),
    ];
    for (va, l) in loaders {
        let r = reader_at(va).expect("a reader of the port's table");
        let container = match r.store {
            Store::Pool { container } | Store::Table { container, .. } => container,
        };
        let (by_name_container, keyed) = match l.store {
            f::Store::Entity { container } => (container, false),
            f::Store::Keyed { container, key_field } => {
                assert_eq!(key_field, 0, "{}: the key is the record's first word", r.class);
                (container, true)
            }
        };
        assert_eq!((r.converter, r.class, container), (l.va, l.class, by_name_container), "reader {va:#010X}");
        assert_eq!(r.bytes, 4 * l.record.len(), "{}: record size", r.class);
        assert_eq!(matches!(r.store, Store::Table { .. }), keyed, "{}: the container's kind", r.class);
    }
}

/// The port's generic read of each class's retail group against the reader's registered version and size.
#[cfg(feature = "retail")]
mod retail {
    use std::fs::File;
    use std::path::Path;

    use mercs2_formats::ffcs::load_ffcs_archive;
    use mercs2_formats::sges::decompress_block;
    use mercs2_formats::template_records::{group_records, reader_at};
    use mercs2_formats::ucfx::parse_block_entry_table;
    use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

    const VAS: [u32; 17] = [0x0063_CBE0, 0x0063_CC50, 0x0063_CC90, 0x0063_CD20, 0x0063_CD60, 0x0063_CDD0, 0x0063_CE40, 0x0063_CEB0, 0x0063_CEF0, 0x0063_CF60, 0x0063_CFD0, 0x0063_D010, 0x0063_D140, 0x0063_D180, 0x0063_D1C0, 0x0063_D230, 0x0063_D2A0];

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

    /// Every retail group of these classes carries the reader's registered `info` version and records of exactly
    /// the reader's size.
    #[test]
    fn retail_groups_of_the_comp_link_classes_carry_the_readers_version_and_size() {
        let c = retail_worldentity();
        let we = WorldEntity::parse(&c).expect("typed parse");
        let mut problems = Vec::new();
        let mut without = Vec::new();
        for va in VAS {
            let r = reader_at(va).expect("a reader of the port's table");
            if we.groups_of(r.class).next().is_none() {
                without.push(r.class);
                continue;
            }
            match group_records(&we, r) {
                Ok(records) => println!("{:#010X} {}: {} record(s) of {:#x} bytes", r.va, r.class, records.len(), r.bytes),
                Err(e) => problems.push(e),
            }
        }
        println!("classes with no retail group: {without:?}");
        // How often one template carries two different records of one sub-key (the first word) in a keyed
        // container: where a reader of the port's that keeps the first and one that keeps the last would differ.
        for va in VAS {
            let r = reader_at(va).expect("a reader of the port's table");
            if !matches!(r.store, mercs2_formats::template_records::Store::Table { .. }) {
                continue;
            }
            let mut seen = std::collections::HashMap::new();
            let mut differing = 0;
            for c in we.groups_of(r.class) {
                for rec in &c.records {
                    let mercs2_formats::worldentity::Payload::Fixed(b) = &rec.payload else { continue };
                    for &k in &rec.keys {
                        if seen.insert((k, b[..4].to_vec()), b.clone()).is_some_and(|old| old != *b) {
                            differing += 1;
                        }
                    }
                }
            }
            println!("{}: {differing} (template, first word) pair(s) with differing records", r.class);
        }
        assert!(problems.is_empty(), "{problems:#?}");
        // `group_records` finds nothing for a misnamed class, so the list of classes without a group is pinned.
        assert_eq!(without, ["Carryable"], "the classes with no retail group");
    }
}
