//! Site arcs (`docs/modernization/workshop_pages/level_editor.md`, World state): how a job's or an
//! outpost's layers change as it is played. Its target's layer slots ([`crate::level_scripts::Target`])
//! and its class's rules (`data/site_arcs.tsv`, each row citing the code it reads) give four steps:
//!
//! 1. **New game**: the slots' layers on at a new game.
//! 2. **Running**: and those its `LoadAssets` adds.
//! 3. **Target down**: the same layers: completing the target only marks them.
//! 4. **Marks applied**: less those it marks for removal, and those it marks for addition.
//!
//! Targets with the same slots are one subject, one arc.

use std::collections::{BTreeMap, BTreeSet};

use mercs2_formats::hash::pandemic_hash_m2;

use crate::level_scripts::{Found, LevelScripts, Target};

const RULES: &str = include_str!("../data/site_arcs.tsv");

/// When a rule acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    Start,
    Done,
}

/// One row of the rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rule {
    pub class: String,
    pub when: When,
    pub add: bool,
    pub slot: String,
    pub source: String,
}

/// The shipped rules.
pub fn rules() -> Vec<Rule> {
    RULES
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .skip(1)
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            assert_eq!(f.len(), 5, "site_arcs.tsv: {l:?} has {} fields", f.len());
            let when = match f[1] {
                "start" => When::Start,
                "done" => When::Done,
                w => panic!("site_arcs.tsv: {w:?} is not a time"),
            };
            let add = match f[2] {
                "add" => true,
                "remove" => false,
                o => panic!("site_arcs.tsv: {o:?} is not an operation"),
            };
            Rule { class: f[0].into(), when, add, slot: f[3].into(), source: f[4].into() }
        })
        .collect()
}

/// The steps of an arc.
pub const STEPS: [&str; 4] = ["New game", "Running", "Target down", "Marks applied"];

/// A subject: targets of one script with the same slots, and the class that plays them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arc {
    pub script: String,
    pub class: String,
    pub targets: Vec<String>,
    /// Each slot and the layer it names, as written.
    pub slots: BTreeMap<String, String>,
}

impl Arc {
    /// The slots' layers on at each step, by hash, from the layers on at a new game.
    pub fn steps(&self, rules: &[Rule], new_game: &BTreeSet<u32>) -> [BTreeSet<u32>; 4] {
        let slot = |s: &str| self.slots.get(s).map(|n| pandemic_hash_m2(n));
        let mine = |w: When| rules.iter().filter(move |r| r.class == self.class && r.when == w);
        let all: BTreeSet<u32> = self.slots.values().map(|n| pandemic_hash_m2(n)).collect();
        let first: BTreeSet<u32> = all.intersection(new_game).copied().collect();
        let mut running = first.clone();
        running.extend(mine(When::Start).filter(|r| r.add).filter_map(|r| slot(&r.slot)));
        let mut applied = running.clone();
        for r in mine(When::Done) {
            if let Some(h) = slot(&r.slot) {
                if r.add {
                    applied.insert(h);
                } else {
                    applied.remove(&h);
                }
            }
        }
        [first, running.clone(), running, applied]
    }

    /// The step `on` (the layers on in a state) shows: the first whose layers of the arc are those `on`
    /// holds; none when no step's are.
    pub fn step_of(&self, rules: &[Rule], new_game: &BTreeSet<u32>, on: &BTreeSet<u32>) -> Option<usize> {
        let all: BTreeSet<u32> = self.slots.values().map(|n| pandemic_hash_m2(n)).collect();
        let mine: BTreeSet<u32> = all.intersection(on).copied().collect();
        self.steps(rules, new_game).iter().position(|s| *s == mine)
    }
}

/// The classes the rules name, most derived first, so a script takes the most derived it inherits.
fn classes(rules: &[Rule]) -> Vec<&str> {
    let mut v: Vec<&str> = Vec::new();
    for r in rules {
        if !v.contains(&r.class.as_str()) {
            v.push(&r.class);
        }
    }
    // A class the table lists first is the base; the others derive from it.
    v.reverse();
    v
}

/// Every subject of `targets`, its class the most derived of the rules' that its script inherits.
pub fn arcs(scripts: &LevelScripts, targets: &[Target], rules: &[Rule]) -> Found<Arc> {
    let order = classes(rules);
    let mut out = Found::default();
    let mut by: BTreeMap<(String, BTreeMap<String, String>), Vec<String>> = BTreeMap::new();
    for t in targets.iter().filter(|t| !t.slots.is_empty()) {
        by.entry((t.script.clone(), t.slots.clone())).or_default().push(t.name.clone());
    }
    for ((script, slots), targets) in by {
        let s = scripts.get(&script);
        let class = s.and_then(|s| order.iter().find(|c| s.name.eq_ignore_ascii_case(c) || scripts.inherits(s, c)));
        match class {
            Some(c) => out.found.push(Arc { script, class: c.to_string(), targets, slots }),
            None => out.failed.push((script, "inherits none of the classes site_arcs.tsv knows".into())),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arc(class: &str, slots: &[(&str, &str)]) -> Arc {
        Arc {
            script: "s".into(),
            class: class.into(),
            targets: vec!["T".into()],
            slots: slots.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }
    }

    #[test]
    fn the_rules_read_and_every_class_completes_something() {
        let r = rules();
        for c in classes(&r) {
            assert!(r.iter().any(|x| x.class == c && x.when == When::Done), "{c}");
        }
        assert_eq!(classes(&r)[0], "MrxTaskContractOutpost");
    }

    #[test]
    fn a_destroy_set_runs_with_its_defenses_and_ends_destroyed() {
        let r = rules();
        let a = arc("MrxTaskJobDestroySet", &[("sPristineLayer", "p"), ("sStagingLayer", "s"), ("sDefenseLayer", "d"), ("sDestroyedLayer", "x")]);
        let h = |n: &str| pandemic_hash_m2(n);
        let new_game = BTreeSet::from([h("p"), h("s"), h("other")]);
        let steps = a.steps(&r, &new_game);
        assert_eq!(steps[0], BTreeSet::from([h("p"), h("s")]));
        assert_eq!(steps[1], BTreeSet::from([h("p"), h("s"), h("d")]));
        assert_eq!(steps[2], steps[1]);
        assert_eq!(steps[3], BTreeSet::from([h("x")]));
        assert_eq!(a.step_of(&r, &new_game, &BTreeSet::from([h("x"), h("other")])), Some(3));
        assert_eq!(a.step_of(&r, &new_game, &BTreeSet::from([h("d")])), None);
    }

    #[test]
    fn an_outpost_keeps_its_pristine_layer_when_taken() {
        let r = rules();
        let a = arc("MrxTaskContractOutpost", &[("sPristineLayer", "p"), ("sStagingLayer", "s"), ("sDefenseLayer", "d"), ("sCapturedLayer", "c")]);
        let h = |n: &str| pandemic_hash_m2(n);
        assert_eq!(a.steps(&r, &BTreeSet::new())[3], BTreeSet::from([h("p"), h("c")]));
    }
}
