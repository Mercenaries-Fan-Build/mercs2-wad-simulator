//! `docs/modding/bindings/` is what `emmylua-gen` writes: every page present, none left over.

use std::collections::BTreeMap;
use std::path::Path;

#[test]
fn the_binding_pages_are_what_the_generator_writes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/modding/bindings");
    let (pages, _) = mercs2_script::docs::generate_docs();
    let mut want: BTreeMap<String, String> = pages
        .into_iter()
        .map(|p| (mercs2_script::docs::filename_for(p.global), p.source))
        .collect();
    want.insert("index.md".into(), mercs2_script::docs::generate_index());

    let mut have = BTreeMap::new();
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        have.insert(name, std::fs::read_to_string(&path).unwrap());
    }
    let mut stale: Vec<&String> = want.iter().filter(|(n, s)| have.get(*n) != Some(s)).map(|(n, _)| n).collect();
    stale.extend(have.keys().filter(|n| !want.contains_key(*n)));
    assert!(
        stale.is_empty(),
        "run `cargo run -p mercs2_script --bin emmylua-gen -- --docs-only`; out of date: {stale:?}"
    );
}
