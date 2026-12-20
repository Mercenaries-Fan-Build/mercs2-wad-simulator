//! The save manager `[0x1175F30]` and the saves it loads by name (`Pg.SaveGame` `0x5A4050`, `Pg.LoadGame`
//! `0x5A4520`): the in-memory retry save, the loaded profile's save, and the flags the scripts read back.

/// `[[0xED565C]+0x4039C]`: the retry buffer's size, `0x8000` in every capture (`l_dr_retrybuf.txt`).
pub const RETRY_CAPACITY: usize = 0x8000;

/// What `Pg.LoadGame` reads for a name (`0x5A4520..0x5A471B`).
#[derive(Clone, Debug, PartialEq)]
pub enum LoadSource {
    /// A packed save (`htonl` header and zlib stream) to unpack.
    Packed(Vec<u8>),
    /// A source copied as it is: its length is cleared before the copy (`0x5A45CB`), so the chunk is `return `.
    Raw,
    /// Nothing to load: the answer is false.
    None,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SaveManager {
    /// `[[0xED565C]+0x40398]`, its length `+0x403A0`: the retry save `0x5A4250` packs.
    retry: Vec<u8>,
    /// `+0xC3D`: the last `Pg.LoadGame` named `retry` (`0x5A454A`).
    pub load_is_retry: bool,
    /// `+0xC43`: a profile's save was loaded (`0x634196`); the next load of any name clears it (`0x5A456F`).
    pub profile_loaded: bool,
    /// `[0x1176054]+0x470`: the loaded profile's packed save (the `.profile` from `0x45C`).
    pub profile_save: Option<Vec<u8>>,
    /// `+0xC3E`: the unloading state's third step sets it (`0x4BB40E`).
    pub unloading: bool,
}

impl SaveManager {
    /// The retry store of `0x5A4250` (`0x5A4320..0x5A4347`): the save goes in when it is shorter than the buffer.
    pub fn store_retry(&mut self, blob: Vec<u8>) -> bool {
        if blob.len() >= RETRY_CAPACITY {
            return false;
        }
        self.retry = blob;
        true
    }

    /// The flags and the source of `0x5A4520` for `name`. `retry` reads the retry save (none stored: nothing);
    /// `InitialSaveData` with no profile loaded reads the level's `InitialSaveData` resource as it is, and so does
    /// `SaveData`; every other name reads the profile's save.
    pub fn load_source(&mut self, name: &str) -> LoadSource {
        let retry = name.eq_ignore_ascii_case("retry");
        self.load_is_retry = retry;
        let initial = !self.profile_loaded && name.eq_ignore_ascii_case("InitialSaveData");
        self.profile_loaded = false;
        if retry {
            return if self.retry.is_empty() { LoadSource::None } else { LoadSource::Packed(self.retry.clone()) };
        }
        if initial || name.eq_ignore_ascii_case("SaveData") {
            return LoadSource::Raw;
        }
        match &self.profile_save {
            Some(save) => LoadSource::Packed(save.clone()),
            None => LoadSource::Packed(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_load_names_its_flags_and_retry_reads_the_retry_save() {
        let mut m = SaveManager::default();
        assert_eq!(m.load_source("retry"), LoadSource::None, "no retry save yet");
        assert!(m.load_is_retry);
        assert!(m.store_retry(vec![1; 16]));
        assert!(!m.store_retry(vec![1; RETRY_CAPACITY]), "a save as long as the buffer is refused");
        assert_eq!(m.load_source("RETRY"), LoadSource::Packed(vec![1; 16]));
        assert_eq!(m.load_source("InitialSaveData"), LoadSource::Raw, "a new game: the resource, read empty");
        assert!(!m.load_is_retry, "any other name clears the retry flag");
        m.profile_loaded = true;
        m.profile_save = Some(vec![2; 4]);
        assert_eq!(m.load_source("InitialSaveData"), LoadSource::Packed(vec![2; 4]), "a loaded profile's save");
        assert!(!m.profile_loaded, "the load clears the profile flag");
        assert_eq!(m.load_source("InitialSaveData"), LoadSource::Raw);
    }
}
