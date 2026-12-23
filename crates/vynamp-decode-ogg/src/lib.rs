//! Ogg framing and packet demultiplexing for the first Vorbis logical stream.
#![warn(missing_docs)]

use vynamp_decode_core::{
    CodecId, Demuxer, Error, GaplessKind, LimitKind, Options, Packet, Result, SeekTo, Source, Track,
};

const CAPTURE: &[u8; 4] = b"OggS";
const FIXED_HEADER: usize = 27;

/// CRC-32 used by the Ogg framing format (non-reflected polynomial 0x04c11db7).
pub fn ogg_crc(data: &[u8]) -> u32 {
    data.iter().fold(0, |crc, &byte| crc_byte(crc, byte))
}

/// Detects an Ogg bitstream.
pub fn probe_ogg(header: &[u8]) -> u8 {
    u8::from(header.len() >= 4 && &header[..4] == CAPTURE) * 100
}

#[derive(Debug, Clone)]
struct OggPacket {
    data: Vec<u8>,
    offset: u64,
    // Absolute signed coordinate for Opus (ADR-028); for Vorbis the value is a
    // local index that fits comfortably in u64, stored as-is.
    pts: i64,
    frames: u64,
}

#[derive(Debug)]
struct OggPage {
    header: [u8; FIXED_HEADER],
    lacing: Vec<u8>,
    body: Vec<u8>,
    offset: u64,
}

impl OggPage {
    fn granule(&self) -> i64 {
        i64::from_le_bytes([
            self.header[6],
            self.header[7],
            self.header[8],
            self.header[9],
            self.header[10],
            self.header[11],
            self.header[12],
            self.header[13],
        ])
    }

    fn serial(&self) -> u32 {
        u32le(&self.header[14..18])
    }

    fn sequence(&self) -> u32 {
        u32le(&self.header[18..22])
    }

    fn is_continued(&self) -> bool {
        self.header[5] & 1 != 0
    }

    fn is_bos(&self) -> bool {
        self.header[5] & 2 != 0
    }

    fn is_eos(&self) -> bool {
        self.header[5] & 4 != 0
    }
}

/// Ogg demuxer for one Vorbis logical bitstream.
pub struct OggDemuxer {
    tracks: Vec<Track>,
    packets: Vec<OggPacket>,
    next: usize,
}

fn invalid(what: &'static str, offset: u64) -> Error {
    Error::Invalid { what, offset }
}

fn read_exact(src: &mut dyn Source, out: &mut [u8]) -> Result<bool> {
    let mut done = 0;
    while done < out.len() {
        let n = src.read(&mut out[done..])?;
        if n == 0 {
            return if done == 0 {
                Ok(false)
            } else {
                Err(invalid("unexpected eof", src.position()))
            };
        }
        done += n;
    }
    Ok(true)
}

fn u32le(data: &[u8]) -> u32 {
    u32::from_le_bytes([data[0], data[1], data[2], data[3]])
}

fn page_crc(header: &[u8; FIXED_HEADER], lacing: &[u8], body: &[u8]) -> u32 {
    let mut crc = 0u32;
    for (index, &byte) in header.iter().enumerate() {
        let byte = if (22..26).contains(&index) { 0 } else { byte };
        crc = crc_byte(crc, byte);
    }
    for &byte in lacing.iter().chain(body) {
        crc = crc_byte(crc, byte);
    }
    crc
}

fn crc_byte(mut crc: u32, byte: u8) -> u32 {
    crc ^= u32::from(byte) << 24;
    for _ in 0..8 {
        crc = if crc & 0x8000_0000 != 0 {
            (crc << 1) ^ 0x04c1_1db7
        } else {
            crc << 1
        };
    }
    crc
}

fn read_page(source: &mut dyn Source, options: &Options) -> Result<Option<OggPage>> {
    let offset = source.position();
    let mut header = [0u8; FIXED_HEADER];
    if !read_exact(source, &mut header)? {
        return Ok(None);
    }
    if &header[..4] != CAPTURE || header[4] != 0 || header[5] & !0x07 != 0 {
        return Err(invalid("ogg page header", offset));
    }
    let count = usize::from(header[26]);
    let mut lacing = Vec::new();
    try_reserve(&mut lacing, count, LimitKind::Metadata)?;
    lacing.resize(count, 0);
    if !read_exact(source, &mut lacing)? {
        return Err(invalid("unexpected eof", source.position()));
    }
    let body_len = lacing
        .iter()
        .try_fold(0usize, |sum, &n| sum.checked_add(usize::from(n)))
        .ok_or(Error::Limit(LimitKind::Bytes))?;
    let page_len = FIXED_HEADER
        .checked_add(count)
        .and_then(|length| length.checked_add(body_len))
        .ok_or(Error::Limit(LimitKind::Bytes))?;
    let source_end = offset
        .checked_add(u64::try_from(page_len).map_err(|_| Error::Limit(LimitKind::Bytes))?)
        .ok_or(Error::Limit(LimitKind::Bytes))?;
    if source_end > options.limits.max_bytes {
        return Err(Error::Limit(LimitKind::Bytes));
    }
    if u64::try_from(page_len).map_err(|_| Error::Limit(LimitKind::Bytes))?
        > u64::from(options.limits.max_metadata_bytes)
    {
        return Err(Error::Limit(LimitKind::Metadata));
    }
    let mut body = Vec::new();
    try_reserve(&mut body, body_len, LimitKind::Metadata)?;
    body.resize(body_len, 0);
    if !read_exact(source, &mut body)? {
        return Err(invalid("unexpected eof", source.position()));
    }
    if page_crc(&header, &lacing, &body) != u32le(&header[22..26]) {
        return Err(invalid("ogg crc", offset));
    }
    Ok(Some(OggPage {
        header,
        lacing,
        body,
        offset,
    }))
}

fn try_reserve<T>(items: &mut Vec<T>, additional: usize, kind: LimitKind) -> Result<()> {
    items
        .try_reserve(additional)
        .map_err(|_| Error::Limit(kind))
}

fn append_bytes(target: &mut Vec<u8>, source: &[u8], max: usize) -> Result<()> {
    let total = target
        .len()
        .checked_add(source.len())
        .ok_or(Error::Limit(LimitKind::Metadata))?;
    if total > max {
        return Err(Error::Limit(LimitKind::Metadata));
    }
    try_reserve(target, source.len(), LimitKind::Metadata)?;
    target.extend_from_slice(source);
    Ok(())
}

/// Per-codec demuxing state. The shared Ogg parser handles pages, lacing and
/// packet assembly; this state owns the codec-specific header and granule rules.
enum CodecState {
    Vorbis {
        block_sizes: [u64; 2],
        modes: Vec<bool>,
    },
    /// CELT-only fullband profile (TASK-E01-13): rate 48 kHz, mapping family 0,
    /// mono/stereo, `output_gain = 0`, TOC configs 28-31 on every packet.
    Opus {
        pre_skip: u32,
        /// Raw packet durations in decode order (one per audio packet).
        durations: Vec<u32>,
    },
}

impl CodecState {
    fn vorbis() -> Self {
        Self::Vorbis {
            block_sizes: [0; 2],
            modes: Vec::new(),
        }
    }
}

struct OggData {
    headers: Vec<Vec<u8>>,
    packets: Vec<OggPacket>,
    rate: u32,
    channels: u16,
    state: Option<CodecState>,
}

impl OggData {
    fn new() -> Self {
        Self {
            headers: Vec::new(),
            packets: Vec::new(),
            rate: 0,
            channels: 0,
            state: None,
        }
    }

    fn process_packet(
        &mut self,
        packet: &mut Vec<u8>,
        packet_offset: u64,
        options: &Options,
    ) -> Result<()> {
        let header_limit = match &self.state {
            Some(CodecState::Opus { .. }) => 2,
            _ => 3,
        };
        if self.headers.len() < header_limit {
            self.process_header(packet, packet_offset, options)?;
            try_reserve(&mut self.headers, 1, LimitKind::Metadata)?;
            self.headers.push(std::mem::take(packet));
            return Ok(());
        }
        match self.state.as_mut() {
            Some(CodecState::Opus { durations, .. }) => {
                // The fullband profile accepts only CELT TOC configs 28-31;
                // anything else the codec recognizes but the profile does not
                // cover (DECODE-AC-59).
                if packet
                    .first()
                    .is_some_and(|toc| !matches!(toc >> 3, 28..=31))
                {
                    return Err(Error::Unsupported("opus profile"));
                }
                validate_opus_packet(packet, packet_offset)?;
                let frames = opus_packet_frames(packet, packet_offset)?;
                let frames = u32::try_from(frames).map_err(|_| Error::Limit(LimitKind::Frames))?;
                try_reserve(durations, 1, LimitKind::Frames)?;
                durations.push(frames);
                try_reserve(&mut self.packets, 1, LimitKind::Metadata)?;
                self.packets.push(OggPacket {
                    data: std::mem::take(packet),
                    offset: packet_offset,
                    pts: 0,
                    frames: u64::from(frames),
                });
            }
            Some(CodecState::Vorbis { .. }) | None => {
                try_reserve(&mut self.packets, 1, LimitKind::Metadata)?;
                self.packets.push(OggPacket {
                    data: std::mem::take(packet),
                    offset: packet_offset,
                    pts: 0,
                    frames: 0,
                });
            }
        }
        Ok(())
    }

    /// Parses and validates one of the first three codec headers. On an
    /// unrecognised first header the error is `Unsupported("ogg codec")`.
    fn process_header(
        &mut self,
        packet: &mut [u8],
        packet_offset: u64,
        options: &Options,
    ) -> Result<()> {
        if self.headers.is_empty() && packet.len() >= 8 && &packet[..8] == b"OpusHead" {
            return self.process_opus_head(packet, packet_offset, options);
        }
        if self.headers.is_empty() && packet.len() >= 8 && &packet[1..8] == b"pusHead" {
            // A corrupted OpusHead magic is a broken Opus stream, not an
            // unknown codec.
            return Err(invalid("opus head", packet_offset));
        }
        if matches!(self.state, Some(CodecState::Opus { .. })) {
            if packet.len() >= 8 && &packet[..8] == b"OpusTags" {
                return validate_opus_tags(packet, packet_offset);
            }
            return Err(invalid("opus head", packet_offset));
        }
        let expected = [1, 3, 5][self.headers.len()];
        if packet.len() < 7
            || packet[0] != expected
            || &packet[1..7] != b"vorbis"
            || (self.headers.len() < 2 && packet.last().is_none_or(|byte| byte & 1 != 1))
        {
            if self.headers.is_empty() {
                return Err(Error::Unsupported("ogg codec"));
            }
            return Err(invalid("vorbis header", packet_offset));
        }
        match self.headers.len() {
            0 => {
                if packet.len() != 30
                    || u32le(&packet[7..11]) != 0
                    || [16, 20, 24].iter().any(|at| {
                        i32::from_le_bytes([
                            packet[*at],
                            packet[*at + 1],
                            packet[*at + 2],
                            packet[*at + 3],
                        ]) < -1
                    })
                {
                    return Err(invalid("vorbis identification header", packet_offset));
                }
                self.channels = u16::from(packet[11]);
                self.rate = u32le(&packet[12..16]);
                options.limits.check_channels(self.channels)?;
                options.limits.check_sample_rate(self.rate)?;
                let block0 = packet[28] & 0x0f;
                let block1 = packet[28] >> 4;
                if !(6..=13).contains(&block0)
                    || !(block0..=13).contains(&block1)
                    || packet[29] != 1
                {
                    return Err(invalid("vorbis identification header", packet_offset));
                }
            }
            1 => validate_comment(packet, packet_offset)?,
            2 => {
                if packet.len() > 15 && packet.get(8..11) == Some(&[0x42, 0x43, 0x56]) {
                    let CodecState::Vorbis { block_sizes, modes } =
                        self.state.get_or_insert_with(CodecState::vorbis)
                    else {
                        return Err(Error::Unsupported("ogg codec"));
                    };
                    *modes = parse_modes(packet, self.channels, packet_offset)?;
                    let ident = &self.headers[0];
                    *block_sizes = [1u64 << (ident[28] & 0x0f), 1u64 << (ident[28] >> 4)];
                }
            }
            _ => return Err(invalid("vorbis headers", packet_offset)),
        }
        Ok(())
    }

    /// Parses the OpusHead header and validates the supported profile
    /// (TASK-E01-13): 48 kHz, mapping family 0, mono/stereo, `output_gain = 0`.
    fn process_opus_head(
        &mut self,
        packet: &mut [u8],
        packet_offset: u64,
        options: &Options,
    ) -> Result<()> {
        if packet.len() < 19 {
            return Err(invalid("opus head", packet_offset));
        }
        let version = packet[8];
        let channels = u16::from(packet[9]);
        let pre_skip = u32::from(u16::from_le_bytes([packet[10], packet[11]]));
        let rate = u32le(&packet[12..16]);
        let gain = i16::from_le_bytes([packet[16], packet[17]]);
        let family = packet[18];
        // Structural errors are `Invalid`; a well-formed head outside the
        // supported profile is `Unsupported` (DECODE-AC-59).
        if version > 15 {
            return Err(Error::Unsupported("opus profile"));
        }
        if channels < 1 || family > 1 || (family == 0 && packet.len() != 19) {
            return Err(invalid("opus head", packet_offset));
        }
        if family != 0 {
            return Err(Error::Unsupported("opus profile"));
        }
        if rate != 48_000 || gain != 0 || channels > 2 {
            return Err(Error::Unsupported("opus profile"));
        }
        self.channels = channels;
        self.rate = rate;
        options.limits.check_channels(channels)?;
        options.limits.check_sample_rate(rate)?;
        self.state = Some(CodecState::Opus {
            pre_skip,
            durations: Vec::new(),
        });
        Ok(())
    }
}

struct SetupBits<'a> {
    data: &'a [u8],
    bit: usize,
}

impl SetupBits<'_> {
    fn read(&mut self, count: u32) -> Result<u32> {
        let end = self
            .bit
            .checked_add(count as usize)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        if end > self.data.len().saturating_mul(8) || count > 32 {
            return Err(invalid("vorbis setup header", self.bit as u64 / 8));
        }
        let mut value = 0u32;
        for bit in 0..count {
            let at = self.bit + bit as usize;
            value |= u32::from((self.data[at / 8] >> (at % 8)) & 1) << bit;
        }
        self.bit = end;
        Ok(value)
    }

    fn skip(&mut self, count: usize) -> Result<()> {
        let end = self
            .bit
            .checked_add(count)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        if end > self.data.len().saturating_mul(8) {
            return Err(invalid("vorbis setup header", self.bit as u64 / 8));
        }
        self.bit = end;
        Ok(())
    }

    fn ilog(value: u32) -> u32 {
        u32::BITS - value.leading_zeros()
    }
}

fn parse_modes(packet: &[u8], channels: u16, offset: u64) -> Result<Vec<bool>> {
    let mut bits = SetupBits {
        data: packet
            .get(7..)
            .ok_or_else(|| invalid("vorbis setup header", offset))?,
        bit: 0,
    };
    macro_rules! bad_setup {
        () => {
            invalid(
                "vorbis setup header",
                offset.saturating_add((bits.bit / 8) as u64),
            )
        };
    }
    let codebooks = bits.read(8)? + 1;
    for _ in 0..codebooks {
        if bits.read(24)? != 0x56_43_42 {
            return Err(bad_setup!());
        }
        let dimensions = bits.read(16)?;
        let entries = bits.read(24)?;
        if dimensions == 0 || entries == 0 {
            return Err(bad_setup!());
        }
        if bits.read(1)? != 0 {
            let mut current = 0u32;
            let mut length = bits.read(5)? + 1;
            while current < entries {
                let count = bits.read(SetupBits::ilog(entries - current))?;
                if count == 0 || count > entries - current {
                    return Err(bad_setup!());
                }
                current += count;
                length = length.checked_add(1).ok_or_else(|| bad_setup!())?
            }
            let _ = length;
        } else {
            let sparse = bits.read(1)? != 0;
            for _ in 0..entries {
                if !sparse || bits.read(1)? != 0 {
                    bits.skip(5)?;
                }
            }
        }
        let lookup = bits.read(4)?;
        if lookup > 2 || (lookup == 1 && lookup1_values(entries, dimensions) == 0) {
            return Err(bad_setup!());
        }
        if lookup != 0 {
            bits.skip(64)?;
            let value_bits = bits.read(4)? as usize + 1;
            bits.skip(1)?;
            let values = if lookup == 1 {
                lookup1_values(entries, dimensions)
            } else {
                entries
                    .checked_mul(dimensions)
                    .ok_or(Error::Limit(LimitKind::Metadata))?
            };
            let value_count = usize::try_from(values)
                .ok()
                .and_then(|n| n.checked_mul(value_bits))
                .ok_or(Error::Limit(LimitKind::Metadata))?;
            bits.skip(value_count)?;
        }
    }
    let time_count = bits.read(6)? + 1;
    for _ in 0..time_count {
        if bits.read(16)? != 0 {
            return Err(bad_setup!());
        }
    }
    let floor_count = bits.read(6)? + 1;
    for _ in 0..floor_count {
        match bits.read(16)? {
            0 => {
                bits.skip(8 + 16 + 16 + 6 + 8)?;
                let books = bits.read(4)? + 1;
                bits.skip(books as usize * 8)?;
            }
            1 => {
                let partitions = bits.read(5)? as usize;
                let mut partition_classes = Vec::new();
                try_reserve(&mut partition_classes, partitions, LimitKind::Metadata)?;
                for _ in 0..partitions {
                    partition_classes.push(bits.read(4)? as usize);
                }
                let class_count = partition_classes
                    .iter()
                    .copied()
                    .max()
                    .map_or(0, |max| max + 1);
                let mut class_dimensions = Vec::new();
                try_reserve(&mut class_dimensions, class_count, LimitKind::Metadata)?;
                for _ in 0..class_count {
                    let dimension = bits.read(3)? as usize + 1;
                    let subclasses = bits.read(2)?;
                    let masterbook = if subclasses != 0 { 8 } else { 0 };
                    bits.skip(masterbook)?;
                    let subbooks = 1usize << subclasses;
                    bits.skip(
                        subbooks
                            .checked_mul(8)
                            .ok_or(Error::Limit(LimitKind::Metadata))?,
                    )?;
                    class_dimensions.push(dimension);
                }
                bits.skip(2)?;
                let range_bits = bits.read(4)? as usize;
                let points = partition_classes.iter().try_fold(0usize, |sum, class| {
                    sum.checked_add(class_dimensions[*class])
                        .ok_or(Error::Limit(LimitKind::Metadata))
                })?;
                bits.skip(
                    points
                        .checked_mul(range_bits)
                        .ok_or(Error::Limit(LimitKind::Metadata))?,
                )?;
            }
            _ => return Err(bad_setup!()),
        }
    }
    let residue_count = bits.read(6)? + 1;
    for _ in 0..residue_count {
        if bits.read(16)? > 2 {
            return Err(bad_setup!());
        }
        bits.skip(24 * 3)?;
        let classifications = bits.read(6)? + 1;
        bits.skip(8)?;
        let mut cascades = Vec::new();
        try_reserve(&mut cascades, classifications as usize, LimitKind::Metadata)?;
        for _ in 0..classifications {
            let low = bits.read(3)?;
            let high = if bits.read(1)? != 0 { bits.read(5)? } else { 0 };
            cascades.push(low | (high << 3));
        }
        for cascade in cascades {
            for bit in 0..8 {
                if cascade & (1 << bit) != 0 {
                    bits.skip(8)?;
                }
            }
        }
    }
    let mapping_count = bits.read(6)? + 1;
    let channel_bits = SetupBits::ilog(u32::from(channels.saturating_sub(1)));
    for _ in 0..mapping_count {
        if bits.read(16)? != 0 {
            return Err(bad_setup!());
        }
        let submaps = if bits.read(1)? != 0 {
            bits.read(4)? + 1
        } else {
            1
        };
        if bits.read(1)? != 0 {
            let steps = bits.read(8)? + 1;
            for _ in 0..steps {
                let magnitude = bits.read(channel_bits)?;
                let angle = bits.read(channel_bits)?;
                if magnitude == angle
                    || magnitude >= u32::from(channels)
                    || angle >= u32::from(channels)
                {
                    return Err(bad_setup!());
                }
            }
        }
        if bits.read(2)? != 0 {
            return Err(bad_setup!());
        }
        if submaps > 1 {
            for _ in 0..channels {
                if bits.read(4)? >= submaps {
                    return Err(bad_setup!());
                }
            }
        }
        for _ in 0..submaps {
            if bits.read(8)? != 0 || bits.read(8)? >= floor_count || bits.read(8)? >= residue_count
            {
                return Err(bad_setup!());
            }
        }
    }
    let mode_count = bits.read(6)? + 1;
    let mut modes = Vec::new();
    try_reserve(&mut modes, mode_count as usize, LimitKind::Metadata)?;
    for _ in 0..mode_count {
        let block = bits.read(1)? != 0;
        if bits.read(16)? != 0 || bits.read(16)? != 0 || bits.read(8)? >= mapping_count {
            return Err(bad_setup!());
        }
        modes.push(block);
    }
    if bits.read(1)? != 1 {
        return Err(bad_setup!());
    }
    Ok(modes)
}

fn lookup1_values(entries: u32, dimensions: u32) -> u32 {
    let mut low = 1u32;
    let mut high = entries.min(1 << 16).saturating_add(1);
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        let mut power = 1u64;
        for _ in 0..dimensions {
            power = power.saturating_mul(u64::from(mid));
            if power > u64::from(entries) {
                break;
            }
        }
        if power <= u64::from(entries) {
            low = mid;
        } else {
            high = mid;
        }
    }
    low
}

fn validate_comment(packet: &[u8], offset: u64) -> Result<()> {
    let mut at = 7usize;
    let vendor_len = read_u32(packet, &mut at, offset)? as usize;
    let vendor_end = at
        .checked_add(vendor_len)
        .ok_or(Error::Limit(LimitKind::Metadata))?;
    let vendor = packet
        .get(at..vendor_end)
        .ok_or_else(|| invalid("vorbis comment header", offset))?;
    std::str::from_utf8(vendor).map_err(|_| invalid("vorbis comment utf-8", offset))?;
    at = vendor_end;
    let count = read_u32(packet, &mut at, offset)? as usize;
    for _ in 0..count {
        let length = read_u32(packet, &mut at, offset)? as usize;
        let end = at
            .checked_add(length)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        let comment = packet
            .get(at..end)
            .ok_or_else(|| invalid("vorbis comment header", offset))?;
        let comment =
            std::str::from_utf8(comment).map_err(|_| invalid("vorbis comment utf-8", offset))?;
        let (key, value) = comment
            .split_once('=')
            .ok_or_else(|| invalid("vorbis comment field", offset))?;
        if key.is_empty()
            || key
                .bytes()
                .any(|byte| !(0x20..=0x7d).contains(&byte) || byte == b'=')
        {
            return Err(invalid("vorbis comment field", offset));
        }
        let _ = value;
        at = end;
    }
    if at.checked_add(1) != Some(packet.len()) || packet[at] != 1 {
        return Err(invalid("vorbis comment header", offset));
    }
    Ok(())
}

fn read_u32(packet: &[u8], at: &mut usize, offset: u64) -> Result<u32> {
    let end = at.checked_add(4).ok_or(Error::Limit(LimitKind::Metadata))?;
    let bytes = packet
        .get(*at..end)
        .ok_or_else(|| invalid("vorbis comment header", offset))?;
    *at = end;
    Ok(u32le(bytes))
}

/// Validates the OpusTags header (RFC 7845 §5.2): magic, then the Vorbis
/// comment structure, then the "fill" byte 0x80 followed by the framing flag.
fn validate_opus_tags(packet: &[u8], offset: u64) -> Result<()> {
    if packet.len() < 8 {
        return Err(invalid("opus tags", offset));
    }
    if packet.len() == 8 {
        // Magic alone is too short to carry a comment header.
        return Err(invalid("opus tags", offset));
    }
    // The comment structure starts after the 8-byte magic: vendor string,
    // comment list, framing byte (RFC 7845 section 5.2).
    validate_comment_body(&packet[8..], offset, false)
}

/// Validates a Vorbis comment structure without the 7-byte codec prefix:
/// vendor string, comment list, and the framing byte 1.
fn validate_comment_body(packet: &[u8], offset: u64, framing: bool) -> Result<()> {
    let mut at = 0usize;
    let vendor_len = read_u32(packet, &mut at, offset)? as usize;
    let vendor_end = at
        .checked_add(vendor_len)
        .ok_or(Error::Limit(LimitKind::Metadata))?;
    let vendor = packet
        .get(at..vendor_end)
        .ok_or_else(|| invalid("opus tags", offset))?;
    std::str::from_utf8(vendor).map_err(|_| invalid("vorbis comment utf-8", offset))?;
    at = vendor_end;
    let count = read_u32(packet, &mut at, offset)? as usize;
    for _ in 0..count {
        let length = read_u32(packet, &mut at, offset)? as usize;
        let end = at
            .checked_add(length)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        let comment = packet
            .get(at..end)
            .ok_or_else(|| invalid("opus tags", offset))?;
        let comment =
            std::str::from_utf8(comment).map_err(|_| invalid("vorbis comment utf-8", offset))?;
        let (key, value) = comment
            .split_once('=')
            .ok_or_else(|| invalid("vorbis comment field", offset))?;
        if key.is_empty()
            || key
                .bytes()
                .any(|byte| !(0x20..=0x7d).contains(&byte) || byte == b'=')
        {
            return Err(invalid("vorbis comment field", offset));
        }
        let _ = value;
        at = end;
    }
    if framing && (at.checked_add(1) != Some(packet.len()) || packet[at] != 1) {
        return Err(invalid("opus tags", offset));
    }
    Ok(())
}

/// Duration in samples at 48 kHz of one Opus packet, from its TOC (RFC 6716
/// §3.1): configs 0-11 SILK 10/20 ms, 12-15 CELT narrow/mid 2.5/5 ms,
/// 16-31 CELT wideband/fullband 2.5/5/10/20 ms.
fn opus_packet_frames(packet: &[u8], offset: u64) -> Result<u64> {
    let Some(toc) = packet.first().copied() else {
        return Err(invalid("opus packet framing", offset));
    };
    let config = usize::from(toc >> 3);
    let code = toc & 3;
    let frames = match code {
        0 => 1,
        1 => 2,
        2 => 1,
        _ => return Err(invalid("opus packet framing", offset)),
    };
    Ok(u64::from(PACKET_SAMPLES[config.min(PACKET_SAMPLES.len() - 1)]) * frames as u64)
}

/// Timeline state for one Opus logical stream (ADR-028, RFC 7845 §4.5).
struct OpusStream {
    /// Pre-skip from OpusHead, in samples at 48 kHz.
    pre_skip: u32,
    /// Granule coordinate of the first audible sample, `None` until the first
    /// audio page that completes a packet is seen.
    origin_granule: Option<i64>,
    /// Granule coordinate of the last page that completed a packet.
    last_granule: i64,
    /// Absolute PTS of the next audio packet (see ADR-028 section 6).
    next_pts: i64,
}

impl OpusStream {
    fn new() -> Self {
        Self {
            pre_skip: 0,
            origin_granule: None,
            last_granule: 0,
            next_pts: 0,
        }
    }

    /// Applies the RFC 7845 section 4.5 rules to one page that completed
    /// packets. `granule` is the page granule position (`-1` unknown), `eos`
    /// marks the EOS page, `has_packets` whether this page completed packets,
    /// and `d_first` the total duration of those packets.
    fn update(
        &mut self,
        granule: i64,
        eos: bool,
        has_packets: bool,
        d_first: u64,
        offset: u64,
    ) -> Result<()> {
        if !has_packets {
            // Pages that complete no packet may repeat the previous granule or
            // carry `-1`; anything else is a structural error (RFC 7845 §4.4).
            if granule != -1 && (self.origin_granule.is_none() || granule != self.last_granule) {
                return Err(invalid("opus granule position", offset));
            }
            return Ok(());
        }
        let d_first = i64::try_from(d_first).map_err(|_| Error::Limit(LimitKind::Frames))?;
        if self.origin_granule.is_none() {
            // First audio page to complete a packet (RFC 7845 §4.5).
            if granule == -1 {
                return Err(invalid("opus granule position", offset));
            }
            if granule < i64::from(self.pre_skip) {
                return Err(invalid("opus granule position", offset));
            }
            if !eos && granule < d_first {
                return Err(invalid("opus granule position", offset));
            }
            let initial = if granule > d_first {
                let initial = granule
                    .checked_sub(d_first)
                    .ok_or_else(|| invalid("opus granule position", offset))?;
                // RFC 7845 §4.5: the PCM start position must be positive.
                if initial <= i64::from(self.pre_skip) {
                    return Err(invalid("opus granule position", offset));
                }
                initial
            } else {
                // Branches `<` and `==`: origin granule is zero.
                0
            };
            self.origin_granule = Some(initial);
            self.next_pts = initial - i64::from(self.pre_skip);
            self.last_granule = granule;
            return Ok(());
        }
        if granule == -1 {
            // Unknown granule after the origin is only valid if this page
            // completes no packet, which the caller already ruled out.
            return Err(invalid("opus granule position", offset));
        }
        if granule < self.last_granule {
            return Err(invalid("opus granule position", offset));
        }
        self.last_granule = granule;
        Ok(())
    }
}

/// Sample counts at 48 kHz for configs 0-31 (RFC 6716 §3.1 duration table).
const PACKET_SAMPLES: [u16; 32] = [
    480, 480, 480, 480, 480, 480, 480, 480, 480, 480, 480, 480, 120, 120, 240, 240, 120, 120, 240,
    240, 480, 480, 960, 960, 480, 480, 960, 960, 480, 480, 960, 960,
];

/// Structural validation of one Opus packet: non-empty TOC, a supported frame
/// count code, and consistent frame lengths (RFC 6716 §3). Code 3 (padding)
/// is outside the TASK-E01-13 profile; the decoder never emits it.
fn validate_opus_packet(packet: &[u8], offset: u64) -> Result<()> {
    let Some(toc) = packet.first().copied() else {
        return Err(invalid("opus packet framing", offset));
    };
    let code = toc & 3;
    match code {
        0 => Ok(()),
        1 => {
            if packet.len() < 3 {
                return Err(invalid("opus packet framing", offset));
            }
            Ok(())
        }
        2 => {
            // Code 2 with two channels carries a frame-count byte N == 2 and
            // VBR lengths L1, L2 that must consume the remaining payload.
            if packet.len() < 2 {
                return Err(invalid("opus packet framing", offset));
            }
            if packet.len() > 2 {
                let count = usize::from(packet[1]);
                let body = packet.len() - 2;
                if count != 2 {
                    return Err(invalid("opus packet framing", offset));
                }
                // Two one-byte lengths after the count byte.
                if body < 2 {
                    return Err(invalid("opus packet framing", offset));
                }
                let l1 = usize::from(packet[2]);
                let l2 = usize::from(packet[3]);
                if l1.saturating_add(l2) != body.saturating_sub(2) {
                    return Err(invalid("opus packet framing", offset));
                }
            }
            Ok(())
        }
        _ => Err(invalid("opus packet framing", offset)),
    }
}

/// Opens an Ogg source, validates pages and extracts the first Vorbis logical stream.
pub fn open_ogg(mut source: Box<dyn Source>, options: &Options) -> Result<OggDemuxer> {
    options.cancel.check()?;
    if let Some(length) = source.len() {
        options.limits.check_bytes(length)?;
    }
    let mut data = OggData::new();
    let mut pending = Vec::<u8>::new();
    let mut selected_serial = None;
    let mut selected_sequence: Option<u32> = None;
    let mut selected_eos = false;
    let mut saw_selected_eos = false;
    let mut packet_offset = 0u64;
    let mut last_granule = 0u64;
    let mut previous_block: Option<u64> = None;
    let mut pages_seen = 0usize;
    let mut opus = OpusStream::new();

    loop {
        options.cancel.check()?;
        let Some(page) = read_page(source.as_mut(), options)? else {
            break;
        };
        pages_seen = pages_seen.saturating_add(1);
        if source.position() > options.limits.max_bytes {
            return Err(Error::Limit(LimitKind::Bytes));
        }
        if selected_serial.is_none() {
            selected_serial = Some(page.serial());
        }
        if Some(page.serial()) != selected_serial {
            continue;
        }
        if selected_eos {
            return Err(invalid("ogg page after eos", page.offset));
        }
        if page.is_bos() && (page.is_continued() || page.is_eos()) {
            return Err(invalid("ogg bos page", page.offset));
        }
        if selected_sequence.is_some() && page.is_bos() {
            return Err(invalid("ogg bos page", page.offset));
        }
        if let Some(previous) = selected_sequence {
            if page.sequence() != previous.wrapping_add(1) {
                return Err(invalid("ogg page sequence", page.offset));
            }
        } else if !page.is_bos() || page.sequence() != 0 {
            return Err(invalid("ogg bos page", page.offset));
        }
        selected_sequence = Some(page.sequence());
        if page.is_continued() != !pending.is_empty() {
            return Err(invalid("ogg packet continuation", page.offset));
        }
        let mut page_packet_indices = Vec::new();
        let mut body_at = 0usize;
        for lace in &page.lacing {
            let length = usize::from(*lace);
            if pending.is_empty() {
                packet_offset = page
                    .offset
                    .checked_add(FIXED_HEADER as u64)
                    .and_then(|value| value.checked_add(page.lacing.len() as u64))
                    .and_then(|value| value.checked_add(body_at as u64))
                    .ok_or(Error::Limit(LimitKind::Bytes))?;
            }
            append_bytes(
                &mut pending,
                &page.body[body_at..body_at + length],
                options.limits.max_metadata_bytes as usize,
            )?;
            body_at += length;
            if *lace < 255 {
                let before = data.packets.len();
                data.process_packet(&mut pending, packet_offset, options)?;
                if let Some(CodecState::Opus { pre_skip, .. }) = &data.state {
                    opus.pre_skip = *pre_skip;
                }
                if data.packets.len() > before {
                    try_reserve(&mut page_packet_indices, 1, LimitKind::Metadata)?;
                    page_packet_indices.push(data.packets.len() - 1);
                }
            }
        }
        let mut page_spans = Vec::new();
        for &index in &page_packet_indices {
            let packet = data
                .packets
                .get(index)
                .ok_or_else(|| invalid("ogg packet state", page.offset))?;
            let (modes, block_sizes) = match &data.state {
                Some(CodecState::Vorbis { modes, block_sizes }) => (modes, block_sizes),
                _ => (&Vec::<bool>::new(), &[0u64; 2]),
            };
            if modes.is_empty() {
                page_spans.push(0);
            } else {
                let mode_bits = SetupBits::ilog(modes.len().saturating_sub(1) as u32);
                let mut audio_bits = SetupBits {
                    data: &packet.data,
                    bit: 0,
                };
                if audio_bits.read(1)? != 0 {
                    return Err(invalid("vorbis audio packet", packet.offset));
                }
                let mode = audio_bits.read(mode_bits)? as usize;
                let is_large = *modes
                    .get(mode)
                    .ok_or_else(|| invalid("vorbis audio mode", packet.offset))?;
                let block = block_sizes[usize::from(is_large)];
                let span = previous_block.map_or(0, |previous| (previous + block) / 4);
                previous_block = Some(block);
                page_spans.push(span);
            }
        }
        let granule = page.granule();
        if granule < -1 {
            return Err(invalid("ogg granule position", page.offset));
        }
        if matches!(data.state, Some(CodecState::Opus { .. }))
            && data.headers.len() == 2
            && (!page_packet_indices.is_empty() || page.is_eos())
        {
            let d_first = page_packet_indices
                .iter()
                .map(|&index| data.packets[index].frames)
                .try_fold(0u64, u64::checked_add)
                .ok_or(Error::Limit(LimitKind::Frames))?;
            opus.update(
                granule,
                page.is_eos(),
                !page_packet_indices.is_empty(),
                d_first,
                page.offset,
            )?;
            // Packet PTS: absolute coordinate of the first frame this packet
            // contributes, per ADR-028 section 6. `opus.next_pts` starts at
            // `timeline_origin` and advances by each packet's raw duration.
            let mut running = opus.next_pts;
            for &index in &page_packet_indices {
                let packet = &mut data.packets[index];
                packet.pts = running;
                running = running
                    .checked_add(
                        i64::try_from(packet.frames)
                            .map_err(|_| Error::Limit(LimitKind::Frames))?,
                    )
                    .ok_or(Error::Limit(LimitKind::Frames))?;
            }
            opus.next_pts = running;
            if page.is_eos() {
                if !pending.is_empty() {
                    return Err(invalid("ogg eos packet continuation", page.offset));
                }
                selected_eos = true;
                saw_selected_eos = true;
            }
            continue;
        }
        let has_audio = data.headers.len() == 3;
        if granule >= 0 {
            let granule = granule as u64;
            if granule < last_granule && !page.is_eos() {
                return Err(invalid("ogg granule position", page.offset));
            }
            if has_audio && !page_packet_indices.is_empty() {
                let total_span = page_spans.iter().try_fold(0u64, |sum, span| {
                    sum.checked_add(*span)
                        .ok_or(Error::Limit(LimitKind::Frames))
                })?;
                let mut packet_pts = last_granule;
                for (&index, span) in page_packet_indices.iter().zip(page_spans.iter()) {
                    let packet = data
                        .packets
                        .get_mut(index)
                        .ok_or_else(|| invalid("ogg packet state", page.offset))?;
                    packet.pts = packet_pts as i64;
                    packet.frames = *span;
                    packet_pts = packet_pts
                        .checked_add(*span)
                        .ok_or(Error::Limit(LimitKind::Frames))?;
                }
                let no_modes = match &data.state {
                    Some(CodecState::Vorbis { modes, .. }) => modes.is_empty(),
                    _ => true,
                };
                if no_modes {
                    if page_packet_indices.len() != 1 {
                        return Err(Error::Unsupported("multiple audio packets per page"));
                    }
                    let packet = data
                        .packets
                        .get_mut(page_packet_indices[0])
                        .ok_or_else(|| invalid("ogg packet state", page.offset))?;
                    packet.pts = last_granule as i64;
                    packet.frames = granule
                        .checked_sub(last_granule)
                        .ok_or_else(|| invalid("ogg granule position", page.offset))?;
                    if packet.frames == 0 {
                        return Err(invalid("ogg granule position", page.offset));
                    }
                } else {
                    let granule_delta = granule
                        .checked_sub(last_granule)
                        .ok_or_else(|| invalid("ogg granule position", page.offset))?;
                    if total_span < granule_delta || (!page.is_eos() && total_span != granule_delta)
                    {
                        return Err(invalid("ogg granule position", page.offset));
                    }
                    let excess = total_span - granule_delta;
                    if excess != 0 {
                        let index = *page_packet_indices
                            .last()
                            .ok_or_else(|| invalid("ogg packet state", page.offset))?;
                        let packet = data
                            .packets
                            .get_mut(index)
                            .ok_or_else(|| invalid("ogg packet state", page.offset))?;
                        packet.frames = packet
                            .frames
                            .checked_sub(excess)
                            .ok_or_else(|| invalid("ogg granule position", page.offset))?;
                    }
                }
            } else if granule != last_granule {
                return Err(invalid("ogg granule position", page.offset));
            }
            last_granule = granule;
        } else if has_audio && !page_packet_indices.is_empty() && !page.is_eos() {
            return Err(invalid("ogg granule position", page.offset));
        }
        if page.is_eos() {
            if !pending.is_empty() {
                return Err(invalid("ogg eos packet continuation", page.offset));
            }
            if granule < 0 {
                return Err(invalid("ogg granule position", page.offset));
            }
            selected_eos = true;
            saw_selected_eos = true;
        }
    }
    let is_opus = matches!(data.state, Some(CodecState::Opus { .. }));
    let expected_headers = if is_opus { 2 } else { 3 };
    if selected_serial.is_none()
        || pages_seen == 0
        || !saw_selected_eos
        || !pending.is_empty()
        || data.headers.len() != expected_headers
    {
        return Err(invalid("unexpected eof", source.position()));
    }
    let mut private = Vec::new();
    for header in data.headers {
        let len = u32::try_from(header.len()).map_err(|_| Error::Limit(LimitKind::Metadata))?;
        try_reserve(&mut private, 4 + header.len(), LimitKind::Metadata)?;
        private.extend_from_slice(&len.to_le_bytes());
        private.extend_from_slice(&header);
    }
    let track = if is_opus {
        // Raw total duration: sum of every packet's decoded samples.
        let raw_frames = data
            .packets
            .iter()
            .map(|packet| packet.frames)
            .try_fold(0u64, u64::checked_add)
            .ok_or(Error::Limit(LimitKind::Frames))?;
        let pre_skip = u64::from(opus.pre_skip);
        // RFC 7845 section 4.4: end trim keeps `granule - origin_granule`
        // samples after the origin; padding is the rest of the last packet.
        let origin = opus
            .origin_granule
            .ok_or_else(|| invalid("opus granule position", source.position()))?;
        let keep = opus
            .last_granule
            .checked_sub(origin)
            .and_then(|value| u64::try_from(value).ok())
            .ok_or_else(|| invalid("opus granule position", source.position()))?;
        let padding = raw_frames
            .checked_sub(keep)
            .ok_or_else(|| invalid("opus granule position", source.position()))?;
        if raw_frames < keep {
            return Err(invalid("opus granule position", source.position()));
        }
        options.limits.check_frames(keep)?;
        let delay = u32::try_from(pre_skip).map_err(|_| Error::Limit(LimitKind::Frames))?;
        let padding = u32::try_from(padding).map_err(|_| Error::Limit(LimitKind::Frames))?;
        Track {
            id: selected_serial.ok_or_else(|| invalid("ogg serial", 0))?,
            codec: CodecId::Opus,
            sample_rate: data.rate,
            channels: data.channels,
            channel_mask: 0,
            timeline_origin: origin.checked_sub(i64::from(delay)).ok_or(Error::Invalid {
                what: "opus granule position",
                offset: 0,
            })?,
            frames: Some(raw_frames),
            delay,
            padding,
            gapless: GaplessKind::Exact,
            codec_private: private,
        }
    } else {
        options.limits.check_frames(last_granule)?;
        Track {
            id: selected_serial.ok_or_else(|| invalid("ogg serial", 0))?,
            codec: CodecId::Vorbis,
            sample_rate: data.rate,
            channels: data.channels,
            channel_mask: 0,
            timeline_origin: 0,
            frames: Some(last_granule),
            delay: 0,
            padding: 0,
            gapless: GaplessKind::Exact,
            codec_private: private,
        }
    };
    let mut tracks = Vec::new();
    try_reserve(&mut tracks, 1, LimitKind::Metadata)?;
    tracks.push(track);
    Ok(OggDemuxer {
        tracks,
        packets: data.packets,
        next: 0,
    })
}

impl Demuxer for OggDemuxer {
    fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    fn next_packet(&mut self, out: &mut Packet) -> Result<bool> {
        let Some(packet) = self.packets.get(self.next) else {
            out.data.clear();
            return Ok(false);
        };
        let frames = u32::try_from(packet.frames).map_err(|_| Error::Limit(LimitKind::Frames))?;
        out.track = self.tracks[0].id;
        out.pts = packet.pts;
        out.frames = frames;
        out.offset = packet.offset;
        out.data.clear();
        out.data
            .try_reserve(packet.data.len())
            .map_err(|_| Error::Limit(LimitKind::Bytes))?;
        out.data.extend_from_slice(&packet.data);
        self.next += 1;
        Ok(true)
    }

    fn seek(&mut self, track: u32, frame: i64) -> Result<SeekTo> {
        if track != self.tracks[0].id {
            return Err(Error::Unsupported("track"));
        }
        let end = u64::try_from(frame.max(0))
            .map_err(|_| Error::Unsupported("track"))?
            .min(self.tracks[0].frames.unwrap_or(u64::MAX));
        let covering = self.packets.partition_point(|packet| {
            packet
                .pts
                .saturating_add(i64::try_from(packet.frames).unwrap_or(i64::MAX))
                <= end as i64
        });
        // Vorbis overlap-add needs the packet immediately before the target packet. Decode it as
        // preroll after the reader resets the codec, then discard its output on the reader timeline.
        let index = covering
            .saturating_sub(1)
            .min(self.packets.len().saturating_sub(1));
        self.next = index;
        let landing_frame = self.packets.get(index).map_or(0, |packet| packet.pts);
        Ok(SeekTo {
            frame: landing_frame,
            preroll: end.saturating_sub(landing_frame.max(0) as u64),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ogg_crc, open_ogg};
    use vynamp_decode_core::{Demuxer, Error, Options, Packet, VecSource};

    const SERIAL: u32 = 0x1020_3040;

    fn page(
        serial: u32,
        sequence: u32,
        flags: u8,
        granule: i64,
        lacing: &[u8],
        body: &[u8],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"OggS");
        bytes.push(0);
        bytes.push(flags);
        bytes.extend_from_slice(&granule.to_le_bytes());
        bytes.extend_from_slice(&serial.to_le_bytes());
        bytes.extend_from_slice(&sequence.to_le_bytes());
        bytes.extend_from_slice(&[0; 4]);
        bytes.push(lacing.len() as u8);
        bytes.extend_from_slice(lacing);
        bytes.extend_from_slice(body);
        let crc = ogg_crc(&bytes);
        bytes[22..26].copy_from_slice(&crc.to_le_bytes());
        bytes
    }

    fn packet_page(
        serial: u32,
        sequence: u32,
        flags: u8,
        granule: i64,
        packets: &[&[u8]],
    ) -> Vec<u8> {
        let mut lacing = Vec::new();
        let mut body = Vec::new();
        for packet in packets {
            for chunk in packet.chunks(255) {
                lacing.push(chunk.len() as u8);
                body.extend_from_slice(chunk);
            }
            if packet.len() % 255 == 0 {
                lacing.push(0);
            }
        }
        page(serial, sequence, flags, granule, &lacing, &body)
    }

    fn identification() -> Vec<u8> {
        let mut packet = vec![1];
        packet.extend_from_slice(b"vorbis");
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.push(2);
        packet.extend_from_slice(&48_000u32.to_le_bytes());
        packet.extend_from_slice(&[0; 12]);
        packet.push(0xb6); // 6- and 11-bit block sizes.
        packet.push(1);
        packet
    }

    fn comment() -> Vec<u8> {
        let mut packet = vec![3];
        packet.extend_from_slice(b"vorbis");
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.extend_from_slice(&0u32.to_le_bytes());
        packet.push(1);
        packet
    }

    fn setup() -> Vec<u8> {
        let mut packet = vec![5];
        packet.extend_from_slice(b"vorbis");
        packet.extend_from_slice(&[0; 7]);
        packet.push(1);
        packet
    }

    fn audio_packet(value: u8) -> Vec<u8> {
        vec![0, value]
    }

    fn large_setup() -> Vec<u8> {
        let mut packet = setup();
        packet.resize(510, 0);
        packet[509] = 1;
        packet
    }

    fn stream(audio_packets: &[&[u8]]) -> Vec<u8> {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        for (index, packet) in audio_packets.iter().enumerate() {
            let sequence = index as u32 + 1;
            let flags = if index + 1 == audio_packets.len() {
                4
            } else {
                0
            };
            bytes.extend(packet_page(
                SERIAL,
                sequence,
                flags,
                (index as i64 + 1) * 64,
                &[*packet],
            ));
        }
        bytes
    }

    fn open(bytes: Vec<u8>) -> Result<super::OggDemuxer, Error> {
        open_ogg(Box::new(VecSource::new(bytes)), &Options::default())
    }

    #[test]
    fn crc_uses_ogg_non_reflected_polynomial() {
        assert_eq!(ogg_crc(b"123456789"), 0x89a1_897f);
    }

    #[test]
    fn reads_valid_headers_packets_track_and_granule() {
        let bytes = stream(&[&audio_packet(1), &audio_packet(2)]);
        let mut demuxer = open(bytes).expect("valid stream");
        assert_eq!(demuxer.tracks()[0].codec_private.len(), 30 + 16 + 15 + 12);
        let track = &demuxer.tracks()[0];
        assert_eq!(track.id, SERIAL);
        assert_eq!(track.sample_rate, 48_000);
        assert_eq!(track.channels, 2);
        assert_eq!(track.frames, Some(128));
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("packet"));
        assert_eq!(packet.data, audio_packet(1));
        assert_eq!(packet.pts, 0);
        assert!(demuxer.next_packet(&mut packet).expect("packet"));
        assert_eq!(packet.data, audio_packet(2));
        assert_eq!(packet.pts, 64);
        assert!(!demuxer.next_packet(&mut packet).expect("eof"));
    }

    #[test]
    fn accepts_zero_segment_page() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(page(SERIAL, 1, 0, -1, &[], &[]));
        bytes.extend(packet_page(SERIAL, 2, 4, 64, &[&audio_packet(1)]));
        let mut demuxer = open(bytes).expect("zero-segment Ogg pages are valid");
        let mut packet = Packet::default();
        assert!(
            demuxer
                .next_packet(&mut packet)
                .expect("audio packet after empty page")
        );
        assert_eq!(packet.data, audio_packet(1));
    }

    #[test]
    fn rejects_invalid_utf8_in_vendor_and_comments() {
        let mut bad_vendor = vec![3];
        bad_vendor.extend_from_slice(b"vorbis");
        bad_vendor.extend_from_slice(&1u32.to_le_bytes());
        bad_vendor.push(0xff);
        bad_vendor.extend_from_slice(&0u32.to_le_bytes());
        bad_vendor.push(1);
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &bad_vendor, &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 4, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis comment utf-8",
                ..
            })
        ));

        let mut bad_comment = vec![3];
        bad_comment.extend_from_slice(b"vorbis");
        bad_comment.extend_from_slice(&0u32.to_le_bytes());
        bad_comment.extend_from_slice(&1u32.to_le_bytes());
        bad_comment.extend_from_slice(&1u32.to_le_bytes());
        bad_comment.push(0xff);
        bad_comment.push(1);
        let mut bytes = packet_page(
            SERIAL,
            0,
            2,
            0,
            &[&identification(), &bad_comment, &setup()],
        );
        bytes.extend(packet_page(SERIAL, 1, 4, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis comment utf-8",
                ..
            })
        ));
    }

    #[test]
    fn derives_packet_spans_from_different_page_granule_deltas() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 48, &[&audio_packet(1)]));
        bytes.extend(packet_page(SERIAL, 2, 4, 128, &[&audio_packet(2)]));
        let mut demuxer = open(bytes).expect("valid stream with differing packet spans");
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("first packet"));
        assert_eq!((packet.pts, packet.frames), (0, 48));
        assert!(demuxer.next_packet(&mut packet).expect("second packet"));
        assert_eq!((packet.pts, packet.frames), (48, 80));
    }

    #[test]
    fn demultiplexes_real_vorbis_packets_sharing_a_page() {
        let bytes = include_bytes!("../../../tests/fixtures/modern/vorbis/in.ogg").to_vec();
        let mut demuxer = open(bytes).expect("valid fixture with multipacket audio pages");
        let mut packet = Packet::default();
        let mut decoded = Vec::new();
        while demuxer.next_packet(&mut packet).expect("audio packet") {
            decoded.push((packet.pts, packet.frames));
        }
        assert_eq!(decoded.len(), 96);
        assert_eq!(decoded.last().copied(), Some((47_872, 128)));
        assert_eq!(
            decoded
                .iter()
                .map(|(_, frames)| u64::from(*frames))
                .sum::<u64>(),
            48_000
        );
        assert!(decoded.windows(2).any(|pair| pair[0].1 != pair[1].1));
    }

    #[test]
    fn rejects_packet_frame_count_overflow_instead_of_saturating() {
        let frames = u64::from(u32::MAX) + 1;
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(
            SERIAL,
            1,
            4,
            frames as i64,
            &[&audio_packet(1)],
        ));
        let mut demuxer = open(bytes).expect("track frame count permits input");
        let mut packet = Packet::default();
        assert!(matches!(
            demuxer.next_packet(&mut packet),
            Err(Error::Limit(vynamp_decode_core::LimitKind::Frames))
        ));
    }

    #[test]
    fn rejects_eos_granule_regression() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 128, &[&audio_packet(1)]));
        bytes.extend(packet_page(SERIAL, 2, 4, 64, &[&audio_packet(2)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg granule position",
                ..
            })
        ));
    }

    #[test]
    fn rejects_invalid_vorbis_comment_field_syntax() {
        let mut invalid_comment = vec![3];
        invalid_comment.extend_from_slice(b"vorbis");
        invalid_comment.extend_from_slice(&0u32.to_le_bytes());
        invalid_comment.extend_from_slice(&1u32.to_le_bytes());
        invalid_comment.extend_from_slice(&3u32.to_le_bytes());
        invalid_comment.extend_from_slice(b"abc");
        invalid_comment.push(1);
        let mut bytes = packet_page(
            SERIAL,
            0,
            2,
            0,
            &[&identification(), &invalid_comment, &setup()],
        );
        bytes.extend(packet_page(SERIAL, 1, 4, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis comment field",
                ..
            })
        ));
    }

    #[test]
    fn rejects_invalid_negative_bitrate_in_identification_header() {
        let mut bad = identification();
        bad[16..20].copy_from_slice(&(-2i32).to_le_bytes());
        let bytes = packet_page(SERIAL, 0, 2, 0, &[&bad, &comment(), &setup()]);
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis identification header",
                ..
            })
        ));
    }

    #[test]
    fn rejects_identification_header_reserved_flags() {
        let mut bad = identification();
        bad[29] = 0x81;
        let bytes = packet_page(SERIAL, 0, 2, 0, &[&bad, &comment(), &setup()]);
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis identification header",
                ..
            })
        ));
    }

    #[test]
    fn rejects_bos_flag_after_stream_start() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 2, 64, &[&audio_packet(1)]));
        bytes.extend(packet_page(SERIAL, 2, 4, 128, &[&audio_packet(2)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg bos page",
                ..
            })
        ));
    }

    #[test]
    fn rejects_selected_pages_after_eos() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 4, 64, &[&audio_packet(1)]));
        bytes.extend(packet_page(SERIAL, 2, 0, 128, &[&audio_packet(2)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg page after eos",
                ..
            })
        ));
    }

    #[test]
    fn rejects_eos_without_completed_audio_granule() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 4, -1, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg granule position",
                ..
            })
        ));
    }

    #[test]
    fn rejects_page_crc_corruption() {
        let mut bytes = stream(&[&audio_packet(1)]);
        let body = bytes.len() - 2;
        bytes[body] ^= 0x80;
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg crc",
                ..
            })
        ));
    }

    #[test]
    fn rejects_truncated_page_body() {
        let mut bytes = stream(&[&audio_packet(1)]);
        bytes.pop();
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "unexpected eof",
                ..
            })
        ));
    }

    #[test]
    fn reassembles_packet_across_continued_pages() {
        let large = large_setup();
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment()]);
        bytes.extend(page(SERIAL, 1, 0, -1, &[255], &large[..255]));
        bytes.extend(page(SERIAL, 2, 1, -1, &[255, 0], &large[255..]));
        bytes.extend(packet_page(SERIAL, 3, 4, 64, &[&audio_packet(1)]));
        let mut demuxer = open(bytes).expect("continued setup header");
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("audio packet"));
        assert_eq!(packet.data, audio_packet(1));
    }

    #[test]
    fn rejects_sequence_gap_in_selected_stream() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 2, 4, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg page sequence",
                ..
            })
        ));
    }

    #[test]
    fn preserves_selected_continuation_across_foreign_interleaved_page() {
        let large = large_setup();
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment()]);
        bytes.extend(page(SERIAL, 1, 0, -1, &[255], &large[..255]));
        bytes.extend(packet_page(77, 0, 2, 0, &[b"foreign"]));
        bytes.extend(page(SERIAL, 2, 1, -1, &[255, 0], &large[255..]));
        bytes.extend(packet_page(SERIAL, 3, 4, 64, &[&audio_packet(1)]));
        let mut demuxer = open(bytes).expect("continued selected stream across interleaving");
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("audio packet"));
        assert_eq!(packet.data, audio_packet(1));
    }

    #[test]
    fn ignores_interleaved_pages_from_other_serial_without_losing_selected_packets() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment()]);
        bytes.extend(packet_page(77, 0, 2, 0, &[b"foreign"]));
        bytes.extend(packet_page(SERIAL, 1, 0, -1, &[&setup()]));
        bytes.extend(packet_page(SERIAL, 2, 4, 64, &[&audio_packet(1)]));
        let mut demuxer = open(bytes).expect("interleaved logical streams");
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("selected audio"));
        assert_eq!(packet.data, audio_packet(1));
    }

    #[test]
    fn seek_returns_previous_packet_for_overlap_preroll() {
        let mut demuxer = open(stream(&[
            &audio_packet(1),
            &audio_packet(2),
            &audio_packet(3),
        ]))
        .expect("stream");
        let seek = demuxer.seek(SERIAL, 130).expect("seek");
        assert!(seek.frame <= 130);
        assert_eq!(seek.frame + i64::try_from(seek.preroll).unwrap(), 130);
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("preroll packet"));
        assert_eq!(packet.pts, seek.frame);
        assert_eq!(packet.frames, 64);
        assert_eq!(packet.data, audio_packet(2));
    }

    #[test]
    fn rejects_missing_granule_when_page_completes_a_packet_before_continuation() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        let first = audio_packet(1);
        let continued = vec![0x55; 255];
        let mut body = first.clone();
        body.extend_from_slice(&continued);
        bytes.extend(page(SERIAL, 1, 0, -1, &[2, 255], &body));
        bytes.extend(page(SERIAL, 2, 1 | 4, 128, &[0], &[]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg granule position",
                ..
            })
        ));
    }

    #[test]
    fn rejects_divergent_granule_on_page_without_completed_packets() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        let mut continued = vec![0; 257];
        continued[1] = 1;
        bytes.extend(page(SERIAL, 2, 0, 65, &[255], &continued[..255]));
        bytes.extend(page(SERIAL, 3, 1 | 4, 128, &[2], &continued[255..]));
        let result = open(bytes);
        assert!(
            matches!(
                &result,
                Err(Error::Invalid {
                    what: "ogg granule position",
                    ..
                })
            ),
            "unexpected result: {:?}",
            result.as_ref().err()
        );
    }

    #[test]
    fn accepts_previous_granule_on_page_without_completed_packets() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        let mut continued = vec![0; 257];
        continued[1] = 1;
        bytes.extend(page(SERIAL, 2, 0, 64, &[255], &continued[..255]));
        bytes.extend(page(SERIAL, 3, 1 | 4, 128, &[2], &continued[255..]));
        let demuxer = open(bytes).expect("unchanged granule is valid on an unfinished packet");
        assert_eq!(demuxer.tracks()[0].frames, Some(128));
    }

    #[test]
    fn accepts_unknown_granule_on_page_without_completed_packets() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        let mut continued = vec![0; 257];
        continued[1] = 1;
        bytes.extend(page(SERIAL, 2, 0, -1, &[255], &continued[..255]));
        bytes.extend(page(SERIAL, 3, 1 | 4, 128, &[2], &continued[255..]));
        let demuxer = open(bytes).expect("unknown granule is valid on an unfinished packet");
        assert_eq!(demuxer.tracks()[0].frames, Some(128));
    }

    #[test]
    fn accepts_eos_empty_page_with_unchanged_granule_after_audio() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        bytes.extend(page(SERIAL, 2, 4, 64, &[], &[]));
        let demuxer = open(bytes).expect("empty EOS page may repeat the last granule");
        assert_eq!(demuxer.tracks()[0].frames, Some(64));
    }

    #[test]
    fn rejects_eos_empty_page_with_divergent_granule_after_audio() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        bytes.extend(page(SERIAL, 2, 4, 65, &[], &[]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg granule position",
                ..
            })
        ));
    }

    #[test]
    fn rejects_reserved_values_below_negative_one_for_granule_position() {
        let large = large_setup();
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment()]);
        bytes.extend(page(SERIAL, 1, 0, -2, &[255], &large[..255]));
        bytes.extend(page(SERIAL, 2, 1, -1, &[255, 0], &large[255..]));
        bytes.extend(packet_page(SERIAL, 3, 4, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg granule position",
                ..
            })
        ));
    }

    #[test]
    fn rejects_missing_eos_and_zero_segment_trailing_page() {
        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(packet_page(SERIAL, 1, 0, 64, &[&audio_packet(1)]));
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "unexpected eof",
                ..
            })
        ));

        let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&identification(), &comment(), &setup()]);
        bytes.extend(page(SERIAL, 1, 0, -1, &[], &[]));
        bytes.extend(packet_page(SERIAL, 2, 4, 64, &[&audio_packet(1)]));
        let mut demuxer = open(bytes).expect("zero-segment Ogg pages are valid");
        let mut packet = Packet::default();
        assert!(
            demuxer
                .next_packet(&mut packet)
                .expect("audio packet after empty page")
        );
        assert_eq!(packet.data, audio_packet(1));
    }

    #[test]
    fn rejects_invalid_vorbis_header_signature_and_version() {
        let mut bad_signature = identification();
        bad_signature[1] = b'X';
        let bytes = packet_page(SERIAL, 0, 2, 0, &[&bad_signature, &comment(), &setup()]);
        assert!(matches!(open(bytes), Err(Error::Unsupported("ogg codec"))));

        let mut bad_version = identification();
        bad_version[7] = 1;
        let bytes = packet_page(SERIAL, 0, 2, 0, &[&bad_version, &comment(), &setup()]);
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "vorbis identification header",
                ..
            })
        ));
    }
}
