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
    pts: u64,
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

struct OggData {
    headers: Vec<Vec<u8>>,
    packets: Vec<OggPacket>,
    rate: u32,
    channels: u16,
}

impl OggData {
    fn new() -> Self {
        Self {
            headers: Vec::new(),
            packets: Vec::new(),
            rate: 0,
            channels: 0,
        }
    }

    fn process_packet(
        &mut self,
        packet: &mut Vec<u8>,
        packet_offset: u64,
        options: &Options,
    ) -> Result<()> {
        if self.headers.len() < 3 {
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
                    if packet.len() != 30 || u32le(&packet[7..11]) != 0 {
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
                2 => {}
                _ => return Err(invalid("vorbis headers", packet_offset)),
            }
            try_reserve(&mut self.headers, 1, LimitKind::Metadata)?;
            self.headers.push(std::mem::take(packet));
            return Ok(());
        }
        try_reserve(&mut self.packets, 1, LimitKind::Metadata)?;
        self.packets.push(OggPacket {
            data: std::mem::take(packet),
            offset: packet_offset,
            pts: 0,
            frames: 0,
        });
        Ok(())
    }
}

fn validate_comment(packet: &[u8], offset: u64) -> Result<()> {
    let mut at = 7usize;
    let vendor_len = read_u32(packet, &mut at, offset)? as usize;
    at = at
        .checked_add(vendor_len)
        .ok_or(Error::Limit(LimitKind::Metadata))?;
    let count = read_u32(packet, &mut at, offset)? as usize;
    for _ in 0..count {
        let length = read_u32(packet, &mut at, offset)? as usize;
        at = at
            .checked_add(length)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        if at > packet.len() {
            return Err(invalid("vorbis comment header", offset));
        }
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
    let mut pages_seen = 0usize;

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
        if let Some(previous) = selected_sequence {
            if page.sequence() != previous.wrapping_add(1) {
                return Err(invalid("ogg page sequence", page.offset));
            }
        } else if page.header[5] & 2 == 0 || page.sequence() != 0 {
            return Err(invalid("ogg bos page", page.offset));
        }
        selected_sequence = Some(page.sequence());
        if page.is_continued() != !pending.is_empty() {
            return Err(invalid("ogg packet continuation", page.offset));
        }
        let packets_before_page = data.packets.len();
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
                if data.packets.len() > before {
                    try_reserve(&mut page_packet_indices, 1, LimitKind::Metadata)?;
                    page_packet_indices.push(data.packets.len() - 1);
                }
            }
        }
        let granule = page.granule();
        if granule >= 0 {
            if !page_packet_indices.is_empty() {
                let first_frame = data
                    .packets
                    .get(packets_before_page.saturating_sub(1))
                    .map_or(0, |packet| packet.pts.saturating_add(packet.frames));
                let span = (granule as u64).saturating_sub(first_frame);
                let count = page_packet_indices.len() as u64;
                let nominal = span.div_ceil(count).max(1);
                let mut next_frame = first_frame;
                for (relative, index) in page_packet_indices.iter().enumerate() {
                    let packet = data
                        .packets
                        .get_mut(*index)
                        .ok_or_else(|| invalid("ogg packet state", page.offset))?;
                    packet.pts = next_frame;
                    let end = if relative + 1 == page_packet_indices.len() {
                        granule as u64
                    } else {
                        first_frame + nominal * (relative as u64 + 1)
                    };
                    packet.frames = end.saturating_sub(next_frame);
                    next_frame = end;
                }
            }
            last_granule = granule as u64;
        } else if data.packets.len() == packets_before_page
            && !page.lacing.is_empty()
            && page.lacing.iter().any(|lace| *lace < 255)
            && data.headers.len() < 3
        {
            return Err(invalid("ogg granule position", page.offset));
        }
        if page.header[5] & 4 != 0 {
            if !pending.is_empty() {
                return Err(invalid("ogg eos packet continuation", page.offset));
            }
            selected_eos = true;
            saw_selected_eos = true;
        }
    }
    if selected_serial.is_none()
        || pages_seen == 0
        || !saw_selected_eos
        || !pending.is_empty()
        || data.headers.len() != 3
    {
        return Err(invalid("unexpected eof", source.position()));
    }
    options.limits.check_frames(last_granule)?;
    if data.packets.is_empty() {
        return Err(invalid("ogg audio packets", source.position()));
    }
    let mut private = Vec::new();
    for header in data.headers {
        let len = u32::try_from(header.len()).map_err(|_| Error::Limit(LimitKind::Metadata))?;
        try_reserve(&mut private, 4 + header.len(), LimitKind::Metadata)?;
        private.extend_from_slice(&len.to_le_bytes());
        private.extend_from_slice(&header);
    }
    let track = Track {
        id: selected_serial.ok_or_else(|| invalid("ogg serial", 0))?,
        codec: CodecId::Vorbis,
        sample_rate: data.rate,
        channels: data.channels,
        channel_mask: 0,
        frames: Some(last_granule),
        delay: 0,
        padding: 0,
        gapless: GaplessKind::Exact,
        codec_private: private,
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
        out.track = self.tracks[0].id;
        out.pts = packet.pts;
        out.frames = u32::try_from(packet.frames).unwrap_or(u32::MAX);
        out.offset = packet.offset;
        out.data.clear();
        out.data
            .try_reserve(packet.data.len())
            .map_err(|_| Error::Limit(LimitKind::Bytes))?;
        out.data.extend_from_slice(&packet.data);
        self.next += 1;
        Ok(true)
    }

    fn seek(&mut self, track: u32, frame: u64) -> Result<SeekTo> {
        if track != self.tracks[0].id {
            return Err(Error::Unsupported("track"));
        }
        let end = frame.min(self.tracks[0].frames.unwrap_or(frame));
        let index = self
            .packets
            .partition_point(|packet| packet.pts.saturating_add(packet.frames) <= end)
            .min(self.packets.len().saturating_sub(1));
        self.next = index;
        let landing_frame = self.packets.get(index).map_or(0, |packet| packet.pts);
        Ok(SeekTo {
            frame: landing_frame,
            preroll: end.saturating_sub(landing_frame),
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
    fn seek_returns_packet_suffix_covering_requested_frame() {
        let mut demuxer = open(stream(&[
            &audio_packet(1),
            &audio_packet(2),
            &audio_packet(3),
        ]))
        .expect("stream");
        let seek = demuxer.seek(SERIAL, 130).expect("seek");
        assert!(seek.frame <= 130);
        assert_eq!(seek.frame + seek.preroll, 130);
        let mut packet = Packet::default();
        assert!(demuxer.next_packet(&mut packet).expect("target packet"));
        assert_eq!(packet.pts, seek.frame);
        assert_eq!(packet.frames, 64);
        assert_eq!(packet.data, audio_packet(3));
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
        assert!(matches!(
            open(bytes),
            Err(Error::Invalid {
                what: "ogg page header",
                ..
            })
        ));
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
