//! The `VehicleEngines` table (`animationtable` `0x11BBEE64`): per sound set and gear, how an engine's rpm follows the
//! vehicle, as the record builder `FUN_00605B90` reads it.
//!
//! A row is found by the table query over the key `{sound set, the defaults row's second cell, gear}` (`0x605C30`: a copy
//! of the defaults row, then cells 0 and 2 written). The table is none of the three the loader indexes by name, so it has
//! the common index ([`crate::anim_select`]). The thirteen records the new-game and mid-mission captures hold are the
//! rows this finds, word for word (`mercs2_engine`'s `engine_sounds_retail`).

use crate::anim_select::{pick, AnimTable, TABLE_INDEXING};

/// Cells a row needs: the record's last is `MinCompress`.
const COLUMNS: usize = 23;
/// Gears a record holds (`0x605BAC`).
const MAX_GEARS: i32 = 6;

/// One gear's cells, in column order. The record keeps each column as six words from the offset given.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Gear {
    /// `+0x0C`: at this rpm or under, the gear below is taken.
    pub down_exit_rpm: f32,
    /// `+0x24`: where the rpm starts in this gear, coming from a higher one.
    pub down_entry_rpm: f32,
    /// `+0x3C`: the same, coming from a lower one.
    pub up_entry_rpm: f32,
    /// `+0x54`: at this rpm or over, the gear above is taken.
    pub up_exit_rpm: f32,
    /// `+0x6C`, `+0x84`: the speeds at the gear's two ends.
    pub min_velocity: f32,
    pub max_velocity: f32,
    /// `+0x9C`, `+0xB4`: a change into this gear takes a drawn time between these.
    pub min_delay: f32,
    pub max_delay: f32,
    /// `+0xCC`..`+0x114`: rpm a second on the throttle, off it, braking and while changing gear.
    pub on_rate: f32,
    pub off_rate: f32,
    pub brake_rate: f32,
    pub shift_rate: f32,
    /// `+0x12C`, `+0x144`: the share of the rate the slow rpm loses, and the seconds it takes to reach the fast one.
    pub inertia: f32,
    pub inertia_time: f32,
    /// `+0x15C` (`RPMInertiaPower`): no reader found.
    pub inertia_power: f32,
}

/// One engine's record (0x184 bytes).
#[derive(Clone, Debug, PartialEq)]
pub struct EngineRecord {
    /// `+0x00`.
    pub sound_set: u32,
    /// `+0x08`: the largest of the gears' [`Gear::up_exit_rpm`].
    pub max_rpm: f32,
    /// `+0x04` of them, at least one.
    pub gears: Vec<Gear>,
    /// `+0x174`, `+0x178`: the speeds, ahead and sideways, at which the rpm is half the engine's and half the wheels'.
    pub blend_half_point: f32,
    pub side_blend_half_point: f32,
    /// `+0x17C`: seconds the load takes from 0 to 1.
    pub load_transition_time: f32,
    /// `+0x180`.
    pub min_compress: f32,
}

impl EngineRecord {
    /// `[record + 0x80 + gears * 4]`: the last gear's top speed.
    pub fn top_speed(&self) -> f32 {
        self.gears[self.gears.len() - 1].max_velocity
    }
}

/// The parsed table.
#[derive(Debug)]
pub struct VehicleEngines(AnimTable);

impl VehicleEngines {
    /// Parse the `animationtable` container.
    pub fn from_container(cont: &[u8]) -> Result<VehicleEngines, String> {
        let t = AnimTable::parse(cont).map_err(|e| format!("VehicleEngines: {e}"))?;
        if t.cols().len() < COLUMNS {
            return Err(format!("VehicleEngines: {} columns; the record 0x605B90 reads {COLUMNS}", t.cols().len()));
        }
        Ok(VehicleEngines(t))
    }

    /// `FUN_00605B90`: the record of `sound_set`. `None` where retail has no row to read and crashes (`0x605BA6`), or a
    /// row of no gears.
    pub fn record(&self, sound_set: u32) -> Option<EngineRecord> {
        let row = |gear: u32| pick(&self.0, &[sound_set, self.0.defaults()[1], gear], TABLE_INDEXING);
        let first = row(0)?;
        let count = (first[11] as i32).min(MAX_GEARS);
        let mut gears = Vec::new();
        let mut max_rpm = 0.0f32;
        for i in 0..count {
            let cells = if i == 0 { first } else { row(i as u32)? };
            let f = |c: usize| f32::from_bits(cells[c]);
            let gear = Gear {
                down_exit_rpm: f(3),
                down_entry_rpm: f(4),
                up_entry_rpm: f(5),
                up_exit_rpm: f(6),
                min_velocity: f(7),
                max_velocity: f(8),
                min_delay: f(9),
                max_delay: f(10),
                on_rate: f(12),
                off_rate: f(13),
                brake_rate: f(14),
                shift_rate: f(15),
                inertia: f(16),
                inertia_time: f(17),
                inertia_power: f(18),
            };
            if max_rpm < gear.up_exit_rpm {
                max_rpm = gear.up_exit_rpm;
            }
            gears.push(gear);
        }
        let f = |c: usize| f32::from_bits(first[c]);
        (!gears.is_empty()).then(|| EngineRecord {
            sound_set,
            max_rpm,
            gears,
            blend_half_point: f(19),
            side_blend_half_point: f(20),
            load_transition_time: f(21),
            min_compress: f(22),
        })
    }
}
