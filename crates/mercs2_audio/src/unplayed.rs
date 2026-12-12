//! The record of every sound that was asked for and did not play: the list of what is still missing.
//!
//! [`UnplayedLog::note`] prints the first request for a cue that fails in one way, then one line each
//! time its count reaches a power of ten, so a cue asked for every frame stays readable.
//! [`crate::engine::AudioEngine`] notes the starts it refuses itself; a system whose sounds do not reach
//! the engine yet notes them through [`AudioEngine::note_unplayed`](crate::engine::AudioEngine::note_unplayed).
//!
//! Silence the sound data asks for is not recorded: a cue whose chance draw loses, or a weighted pick
//! that lands on nothing.

use std::collections::{BTreeMap, HashMap};

use mercs2_formats::hash::pandemic_hash_m2;

/// One cue that did not play, for one reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unplayed {
    /// The cue hash.
    pub cue: u32,
    /// The cue's name, when a caller gave it ([`UnplayedLog::name`]).
    pub name: Option<String>,
    /// Why it did not play.
    pub reason: String,
    /// How many times it was asked for and failed this way.
    pub count: u64,
}

/// The record ([`crate::unplayed`]).
#[derive(Clone, Debug, Default)]
pub struct UnplayedLog {
    names: HashMap<u32, String>,
    counts: BTreeMap<(u32, String), u64>,
}

impl UnplayedLog {
    /// The hash of a cue name, remembering the name for the log.
    pub fn name(&mut self, name: &str) -> u32 {
        let hash = pandemic_hash_m2(name);
        self.names.entry(hash).or_insert_with(|| name.to_string());
        hash
    }

    /// Record one request for `cue` that did not play. Returns the line it printed, if any.
    pub fn note(&mut self, cue: u32, reason: impl std::fmt::Display) -> Option<String> {
        let reason = reason.to_string();
        let count = self.counts.entry((cue, reason.clone())).or_insert(0);
        *count += 1;
        let count = *count;
        if !is_power_of_ten(count) {
            return None;
        }
        let name = self.names.get(&cue).map_or(String::new(), |n| format!(" \"{n}\""));
        let times = if count == 1 { String::new() } else { format!(" ({count} times so far)") };
        let line = format!("[audio] not played: cue 0x{cue:08X}{name}: {reason}{times}");
        println!("{line}");
        Some(line)
    }

    /// Everything recorded, by cue hash.
    pub fn entries(&self) -> Vec<Unplayed> {
        self.counts
            .iter()
            .map(|((cue, reason), count)| Unplayed {
                cue: *cue,
                name: self.names.get(cue).cloned(),
                reason: reason.clone(),
                count: *count,
            })
            .collect()
    }
}

fn is_power_of_ten(n: u64) -> bool {
    let mut p = 1u64;
    while p < n {
        match p.checked_mul(10) {
            Some(next) => p = next,
            None => return false,
        }
    }
    p == n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first request prints, then the 10th and the 100th; every one is counted.
    #[test]
    fn a_repeated_cue_prints_at_each_power_of_ten() {
        let mut log = UnplayedLog::default();
        let cue = log.name("mod_missing");
        let printed: Vec<u64> = (1..=100).filter(|_| log.note(cue, "no data").is_some()).collect();
        assert_eq!(printed, [1, 10, 100]);
        assert_eq!(
            log.entries(),
            [Unplayed { cue, name: Some("mod_missing".into()), reason: "no data".into(), count: 100 }]
        );
    }

    /// The line names the cue when its name is known, and a second reason is its own entry.
    #[test]
    fn the_line_names_the_cue_and_the_reason() {
        let mut log = UnplayedLog::default();
        assert_eq!(log.note(0x1234, "no data").unwrap(), "[audio] not played: cue 0x00001234: no data");
        let cue = log.name("mod_missing");
        let line = log.note(cue, "refused").unwrap();
        assert_eq!(line, format!("[audio] not played: cue 0x{cue:08X} \"mod_missing\": refused"));
        log.note(0x1234, "refused");
        assert_eq!(log.entries().iter().filter(|e| e.cue == 0x1234).count(), 2);
    }
}
