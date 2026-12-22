//! The game's own net transport under the network manager: connection slots of 0x74 bytes, a timed send queue, a
//! thread-safe packet ring and a packet read/write buffer (exe `0x842350..0x843540`; its init `0x842E70` is called
//! from `0x6CEBC0`). The network manager holds it at `+0x144` (0x7450 bytes, allocated by `0x6C8CD0`); see
//! [`crate::session::Connection`].
