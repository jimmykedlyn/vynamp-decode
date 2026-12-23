//! Compressed packet.

/// A unit of compressed (or raw) data read from a container.
#[derive(Debug, Default)]
pub struct Packet {
    /// Track the packet belongs to.
    pub track: u32,
    /// Absolute presentation timestamp of the first frame of the packet, in
    /// frames, as a signed coordinate. Formats without a special origin keep
    /// it non-negative and equal to the local frame index.
    pub pts: i64,
    /// Number of frames the packet decodes to.
    pub frames: u32,
    /// Absolute source byte position of the packet's first byte.
    pub offset: u64,
    /// Packet payload.
    pub data: Vec<u8>,
}
