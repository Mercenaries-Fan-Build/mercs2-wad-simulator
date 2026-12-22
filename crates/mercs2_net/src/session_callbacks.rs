//! The network manager's lobby and FESL callback handlers: slots of its vtable `0xBCFE84` that post net events
//! `0x15..0x61` and pick the front end's message (exe `0x6CA880..0x6CB3C0`, `0x6CC140..0x6CCB00`), as methods of
//! [`crate::session::Session`].
