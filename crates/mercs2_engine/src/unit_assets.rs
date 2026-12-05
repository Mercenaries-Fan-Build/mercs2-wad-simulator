//! The population units' asset bundles on the engine's asset layer: [`crate::population::UnitAssets`] for the
//! population lists, over [`AssetSource`]'s held assets ([`crate::registry::AssetRegistry::request`]).
//!
//! The bundles are the first build (`0x5011A0` -> `0x4E9A20`, [`first_build_units`]), each filled as `0x632E10` fills
//! it ([`BundleSource::bundle`]). `has_bundle` (`0x4E93E0` -> `0x4FBC70`) = the unit is in that map (unit 0 never is);
//! the request `0x4E9570` holds the labelled model `{+0, +4}` at priority 1 (`0x873F20`, `push esi` at `0x4E9598`)
//! and every reference at 3; the release `0x4E97A0` drops the same holds (`0x873F80`); ready `0x4E9450` = every
//! reference resident (the labelled model is not checked).
//!
//! A reference no open archive carries leaves retail's asset at state 3 (`0x4E974F`): the unit is never ready, with no
//! error. The port does the same and prints one line per unit at its first request (two shipped units: retail defect
//! catalog #60). Any other failure (a block that does not decompress) is an error.
//!
//! Departure (timing): retail queues each load by priority and the poll waits; the port's request resolves at once,
//! so a unit is ready in the frame it is requested.
//!
//! Its own file: the bridge between `mercs2_population` (which cannot see the engine) and the asset layer.

use std::collections::{BTreeSet, HashMap};

use mercs2_formats::unit_bundle::{first_build_units, BundleSource, UnitBundle};
use mercs2_formats::worldentity::WorldEntity;

use crate::asset::AssetSource;
use crate::population::UnitAssets;

/// The labelled model's priority (`0x4E9570`: `0x873F20` with 1).
pub const HEAD_PRIORITY: usize = 1;
/// A reference's priority (`+0x30(3)` on each).
pub const REFERENCE_PRIORITY: usize = 3;

/// The first-build bundle map and the units already reported as never ready.
#[derive(Clone, Debug, Default)]
pub struct UnitBundles {
    bundles: HashMap<u32, UnitBundle>,
    reported: BTreeSet<u32>,
}

impl UnitBundles {
    /// The bundle of every unit of the first build.
    pub fn from_worldentity(we: &WorldEntity) -> Result<UnitBundles, String> {
        let source = BundleSource::from_worldentity(we)?;
        let mut bundles = HashMap::new();
        for u in first_build_units(we)? {
            bundles.insert(u, source.bundle(u).map_err(|e| format!("unit 0x{u:08X}: {e}"))?);
        }
        Ok(UnitBundles { bundles, reported: BTreeSet::new() })
    }

    /// The bundles built.
    pub fn len(&self) -> usize {
        self.bundles.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bundles.is_empty()
    }

    /// The units reported as never ready (a reference in no open archive).
    pub fn never_ready(&self) -> &BTreeSet<u32> {
        &self.reported
    }

    fn get(&self, unit: u32) -> Result<&UnitBundle, String> {
        self.bundles.get(&unit).ok_or_else(|| format!("unit 0x{unit:08X}: no bundle (0x4FBC70); has_bundle said there is one"))
    }
}

/// [`UnitAssets`] over the bundles and the asset source, for one call into the population lists.
pub struct UnitAssetsView<'a> {
    pub bundles: &'a mut UnitBundles,
    pub source: &'a mut AssetSource,
}

impl UnitAssets for UnitAssetsView<'_> {
    fn has_bundle(&mut self, unit: u32) -> Result<bool, String> {
        Ok(self.bundles.bundles.contains_key(&unit))
    }

    fn request(&mut self, unit: u32) -> Result<(), String> {
        let b = self.bundles.get(unit)?.clone();
        let mut missing = Vec::new();
        if let Some(h) = b.head.filter(|_| b.labelled) {
            if !self.source.request_asset(h.type_hash, h.key, HEAD_PRIORITY)? {
                missing.push(h);
            }
        }
        for r in &b.refs {
            if !self.source.request_asset(r.type_hash, r.key, REFERENCE_PRIORITY)? {
                missing.push(*r);
            }
        }
        if !missing.is_empty() && self.bundles.reported.insert(unit) {
            let names: Vec<String> = missing.iter().map(|r| format!("0x{:08X}/0x{:08X}", r.type_hash, r.key)).collect();
            println!(
                "[population] unit 0x{unit:08X}: {} in no open archive; retail leaves it state 3 (0x4E974F), the unit is never ready",
                names.join(", ")
            );
        }
        Ok(())
    }

    fn release(&mut self, unit: u32) -> Result<(), String> {
        let b = self.bundles.get(unit)?.clone();
        if let Some(h) = b.head.filter(|_| b.labelled) {
            self.source.release_asset(h.type_hash, h.key, HEAD_PRIORITY)?;
        }
        for r in &b.refs {
            self.source.release_asset(r.type_hash, r.key, REFERENCE_PRIORITY)?;
        }
        Ok(())
    }

    fn ready(&mut self, unit: u32) -> Result<bool, String> {
        let b = self.bundles.get(unit)?;
        Ok(b.refs.iter().all(|r| self.source.asset_resident(r.type_hash, r.key)))
    }
}
