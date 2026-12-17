//! The rule list, for `doc_links.rs`.

use mercs2_quartermaster::lint;

pub fn every_rule() -> Vec<lint::Rule> {
    lint::RULES
        .iter()
        .chain(lint::PENDING)
        .chain(lint::ARTIFACT_RULES)
        .chain(lint::GAME_RULES)
        .copied()
        .collect()
}
