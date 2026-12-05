//! `car-hull-points`: the points the port's P2b hull `0x4363A0` hands createConvexGeometry `0x906AD0`
//! (`mercs2_engine::havok::car_hull_points`), for every `_CarPhysicsV2` template of the archive whose
//! record has `UseIkarugaShape` = 1 (`+0x174`, read at `0x436EA2`), with its `_CarWheel` records in
//! record order, its model and the model's intact bitset (as the census test of `havok::car` builds it).
//!
//! The table (`--out`) is the input of the notes script `vehicle_bodies/gate/car_hull_builder.py`, which
//! runs the exe's `0x906AD0` and hull ctor `0x8BBAF0` on each row: a `#` line, the header `key points`,
//! then one row per template with points, the template key and its points as `x,y,z,w` hex words joined
//! by `;`. A template whose hull has no point (no wheel: `0x4363A0` returns 0 there) or whose model the
//! archive lacks is listed on a `#` line with the reason.
//!
//! Exit 0 = every such template handled; 1 = a template's points failed (listed); 2 = usage or setup.
//!
//! ```text
//! mercs2_probe car-hull-points --out <tsv> [--wad <path>]
//! ```

use std::io::Write;

use mercs2_engine::havok::{car_hull_points, CarRecords, UnitModel, CAR_USE_IKARUGA_SHAPE};
use mercs2_engine::worldutil::TemplateRecords;
use mercs2_formats::worldentity::{WorldEntity, RETAIL_WORLDENTITY_NAME_HASH, WORLDENTITY_TYPE_HASH};

pub fn run(wadpath: &str, out: Option<String>) -> i32 {
    let Some(out) = out else {
        eprintln!("car-hull-points: usage: mercs2_probe car-hull-points --out <tsv> [--wad <path>]");
        return 2;
    };
    match table(wadpath) {
        Ok((rows, notes, failed)) => {
            let mut text = format!("# mercs2_probe car-hull-points wad={wadpath} rows={}\n", rows.len());
            for n in &notes {
                text += &format!("# {n}\n");
            }
            text += "key\tpoints\n";
            for (key, points) in &rows {
                let p: Vec<String> = points.iter().map(|q| q.iter().map(|v| format!("{:08X}", v.to_bits())).collect::<Vec<_>>().join(",")).collect();
                text += &format!("{key:08X}\t{}\n", p.join(";"));
            }
            if let Err(e) = std::fs::File::create(&out).and_then(|mut f| f.write_all(text.as_bytes())) {
                eprintln!("car-hull-points: write {out}: {e}");
                return 2;
            }
            println!("car-hull-points: {} templates with hull points, {} without (listed in {out})", rows.len(), notes.len());
            for f in &failed {
                eprintln!("car-hull-points: {f}");
            }
            i32::from(!failed.is_empty())
        }
        Err(e) => {
            eprintln!("car-hull-points: {e}");
            2
        }
    }
}

type Rows = Vec<(u32, Vec<[f32; 4]>)>;

fn table(wadpath: &str) -> Result<(Rows, Vec<String>, Vec<String>), String> {
    let mut assets = mercs2_engine::asset::AssetSource::discover(wadpath, &[])?;
    let templates = TemplateRecords::load(&mut assets)?;
    let we = assets.ecs_container(WORLDENTITY_TYPE_HASH, RETAIL_WORLDENTITY_NAME_HASH)?.ok_or("the archive has no retail worldentity")?;
    let we = WorldEntity::parse(&we)?;
    let cars = mercs2_formats::car_physics::template_car_physics(&we)?;
    let wheels = mercs2_formats::car_physics::template_car_wheels(&we)?;
    let mut w = mercs2_engine::wad::open(wadpath).map_err(|e| format!("open {wadpath}: {e}"))?;
    let (mut rows, mut notes, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for (&template, record) in &cars {
        if record.i32(CAR_USE_IKARUGA_SHAPE) != 1 {
            continue;
        }
        let Some(&model) = templates.models.get(&template).filter(|m| **m != 0) else {
            notes.push(format!("0x{template:08X}: no model"));
            continue;
        };
        let m = match mercs2_engine::wad::extract_container(&mut w, model).and_then(|c| UnitModel::from_container(&c)) {
            Ok(Some(m)) => m,
            Ok(None) => {
                notes.push(format!("0x{template:08X}: model 0x{model:08X}: no PHY2"));
                continue;
            }
            Err(e) => {
                notes.push(format!("0x{template:08X}: model 0x{model:08X}: {e}"));
                continue;
            }
        };
        let template_wheels = wheels.get(&template).map(Vec::as_slice).unwrap_or(&[]);
        match car_hull_points(CarRecords { physics: record, wheels: template_wheels }, &m, &m.enable_bits(&m.intact), template) {
            Ok(Some(h)) => rows.push((template, h.points)),
            Ok(None) => notes.push(format!("0x{template:08X}: no wheel point, 0x4363A0 returns 0")),
            Err(e) => failed.push(format!("0x{template:08X}: {e}")),
        }
    }
    Ok((rows, notes, failed))
}
