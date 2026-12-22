//! `0x5A4520`'s name handling and `0x5A4250`'s retry store, read from the exe's instructions (cited per test): the
//! functions call `ntohl` (an import with no harness model) and the script host, so they do not run in the harness.

use mercs2_engine::save_manager::{LoadSource, SaveManager, RETRY_CAPACITY};

/// `0x5A4520`: `[+0xC3D] = (name == "retry")` (`0x5A4540..0x5A454A`); `[+0xC43]` is cleared whatever the name
/// (`0x5A456F`); `retry` reads `[[0xED565C]+0x40398]` when its length `+0x403A0` is not 0 (`0x5A4592..0x5A45A4`, else
/// `0x5A480D`: false); `InitialSaveData` with `[+0xC43]` clear, and `SaveData`, take the empty `return ` chunk (a copy
/// of length 0, `0x5A4632`); every other name unpacks `[0x1176054]+0x470` (`0x5A46E7`).
#[test]
fn fn_005a4520_names_pick_the_source_and_set_the_flags() {
    let profile = vec![7u8; 20];
    let retry = vec![9u8; 13];
    /// name, profile loaded, retry flag wanted, retry save stored first, source wanted.
    type Case<'a> = (&'a str, bool, bool, Option<&'a [u8]>, LoadSource);
    let cases: [Case; 9] = [
        ("retry", false, true, None, LoadSource::None),
        ("RETRY", false, true, Some(&retry), LoadSource::Packed(retry.clone())),
        ("InitialSaveData", false, false, None, LoadSource::Raw),
        ("initialsavedata", false, false, Some(&retry), LoadSource::Raw),
        ("InitialSaveData", true, false, None, LoadSource::Packed(profile.clone())),
        ("SaveData", false, false, None, LoadSource::Raw),
        ("SaveData", true, false, None, LoadSource::Raw),
        ("autosave", false, false, None, LoadSource::Packed(profile.clone())),
        ("", true, false, None, LoadSource::Packed(profile.clone())),
    ];
    for (name, profile_loaded, want_retry_flag, retry_store, want) in cases {
        let mut m = SaveManager::default();
        m.profile_loaded = profile_loaded;
        m.profile_save = Some(profile.clone());
        if let Some(r) = retry_store {
            assert!(m.store_retry(r.to_vec()));
        }
        assert_eq!(m.load_source(name), want, "{name:?} profile_loaded={profile_loaded}");
        assert_eq!(m.load_is_retry, want_retry_flag, "{name:?}: +0xC3D");
        assert!(!m.profile_loaded, "{name:?}: +0xC43 cleared");
    }
}

/// `0x5A4250` (`0x5A4315..0x5A4347`): the packed save (`compressed length + 0xC` bytes, `0x5A431B..0x5A4321`) goes
/// into the retry buffer only when that length is below `[[0xED565C]+0x4039C]` (`0x5A4324`, `jnc` fails), and the
/// length is stored at `+0x403A0` (`0x5A4347`).
#[test]
fn fn_005a4250_the_retry_store_takes_a_blob_shorter_than_the_buffer() {
    assert_eq!(RETRY_CAPACITY, 0x8000);
    let mut m = SaveManager::default();
    assert!(m.store_retry(vec![1; RETRY_CAPACITY - 1]));
    assert_eq!(m.load_source("retry"), LoadSource::Packed(vec![1; RETRY_CAPACITY - 1]));
    assert!(!m.store_retry(vec![2; RETRY_CAPACITY]));
    assert_eq!(
        m.load_source("retry"),
        LoadSource::Packed(vec![1; RETRY_CAPACITY - 1]),
        "a refused store leaves the stored save"
    );
    assert!(!m.store_retry(vec![2; RETRY_CAPACITY + 1]));
}
