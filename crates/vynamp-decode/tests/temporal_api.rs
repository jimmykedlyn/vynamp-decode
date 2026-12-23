//! Temporal API contract tests for ADR-028: signed absolute coordinates.
//!
//! Uses a synthetic container/codec pair so the assertions run against the real
//! `Reader` (trim, seek, preroll) rather than a hand-rolled pipeline.

use vynamp_decode::{Reader, default_registry};
use vynamp_decode_core::{
    AudioBuffer, CodecDescriptor, CodecId, ContainerDescriptor, Decoder, Demuxer, Endian, Packet,
    PcmEncoding, PcmSpec, Registry, Result, SampleFormat, SeekTo, SliceSource, Source, Track,
    Verification,
};

const SPEC: PcmSpec = PcmSpec {
    encoding: PcmEncoding::Signed,
    bits: 16,
    valid_bits: 16,
    endian: Endian::Little,
};

const TOTAL: i64 = 1_000;
const PK: i64 = 100;

/// Emits 10 packets of 100 frames at absolute coordinates `origin + i*100`,
/// carrying sample values equal to their absolute coordinate.
struct SignedDemuxer {
    track: Track,
    next: i64,
}

impl SignedDemuxer {
    /// Origin comes from the third byte of the magic: `b'N'` = -200 (Opus-like),
    /// `b'0'` = 0 (legacy unsigned containers).
    fn new(origin: i64) -> Self {
        Self {
            track: Track {
                id: 0,
                codec: CodecId::Pcm(SPEC),
                sample_rate: 48_000,
                channels: 1,
                channel_mask: 0,
                timeline_origin: origin,
                frames: Some(TOTAL as u64),
                delay: 0,
                padding: 0,
                gapless: vynamp_decode_core::GaplessKind::Exact,
                codec_private: Vec::new(),
            },
            next: origin,
        }
    }
}

impl Demuxer for SignedDemuxer {
    fn tracks(&self) -> &[Track] {
        std::slice::from_ref(&self.track)
    }
    fn next_packet(&mut self, out: &mut Packet) -> Result<bool> {
        if self.next >= self.track.timeline_origin + TOTAL {
            return Ok(false);
        }
        let n = PK.min(self.track.timeline_origin + TOTAL - self.next);
        out.track = 0;
        out.pts = self.next;
        out.frames = n as u32;
        out.offset = 0;
        out.data.clear();
        for f in self.next..self.next + n {
            out.data.extend((f as i16).to_le_bytes());
        }
        self.next += n;
        Ok(true)
    }
    fn seek(&mut self, _track: u32, frame: i64) -> Result<SeekTo> {
        let start = (frame.max(self.track.timeline_origin) / PK) * PK;
        self.next = start;
        Ok(SeekTo {
            frame: start,
            preroll: (frame - start).max(0) as u64,
        })
    }
}

/// Decoder that yields, for each packet, samples equal to their absolute
/// coordinate; validates `set_preroll` by suppressing frames at or beyond it.
struct SignedDecoder {
    until: i64,
}

impl Decoder for SignedDecoder {
    fn decode(&mut self, packet: &Packet, out: &mut AudioBuffer) -> Result<()> {
        out.reset(SampleFormat::I16, 1, packet.frames as usize)?;
        let plane = out.plane_i16_mut(0).expect("single plane");
        for (i, value) in plane.iter_mut().enumerate() {
            *value = (packet.pts + i as i64) as i16;
        }
        // In preroll, keep only the frames before `until` (the real behavior).
        let end = packet.pts + packet.frames as i64;
        if end > self.until {
            let keep = self.until.saturating_sub(packet.pts);
            if keep == 0 {
                out.reset(SampleFormat::I16, 1, 0)?;
            } else {
                out.truncate_back(packet.frames as usize - keep as usize);
            }
        }
        Ok(())
    }
    fn reset(&mut self) {}
    fn set_preroll(&mut self, until: i64) {
        self.until = until;
    }
}

fn signed_open(
    mut src: Box<dyn Source>,
    _: &vynamp_decode_core::Options,
) -> Result<Box<dyn Demuxer>> {
    let mut magic = [0u8; 4];
    let len = src.read(&mut magic)?;
    let origin = if len >= 3 && magic[2] == b'0' {
        0
    } else {
        -200
    };
    Ok(Box::new(SignedDemuxer::new(origin)))
}

static SIGNED: ContainerDescriptor = ContainerDescriptor {
    name: "signed-synth",
    extensions: &["syn"],
    verification: Verification::Experimental,
    probe: |h| if h.starts_with(b"SY") { 50 } else { 0 },
    open: signed_open,
};

static SIGNED_CODEC: CodecDescriptor = CodecDescriptor {
    name: "signed-synth",
    verification: Verification::Experimental,
    supports: |id| matches!(id, CodecId::Pcm(s) if *s == SPEC),
    make: |_, _| Ok(Box::new(SignedDecoder { until: i64::MAX })),
};

fn registry() -> Registry {
    let mut reg = default_registry();
    reg.add_container(&SIGNED);
    reg.add_codec(&SIGNED_CODEC);
    reg
}

fn reader() -> Reader {
    Reader::open_with(
        &registry(),
        Box::new(SliceSource::new(b"SYNx")),
        vynamp_decode_core::Options::default(),
        Some("syn"),
    )
    .expect("open signed synth")
}

fn reader_origin_zero() -> Reader {
    Reader::open_with(
        &registry(),
        Box::new(SliceSource::new(b"SY0x")),
        vynamp_decode_core::Options::default(),
        Some("syn"),
    )
    .expect("open origin-zero synth")
}

fn drain(r: &mut Reader) -> Vec<i16> {
    let mut out = AudioBuffer::new();
    let mut samples = Vec::new();
    while r.read(&mut out).expect("decode") {
        samples.extend_from_slice(out.plane_i16(0).expect("plane"));
    }
    samples
}

#[test]
fn negative_pts_packets_are_delivered_on_the_trimmed_timeline() {
    // Given: origin -200, packets with absolute pts -200..799.
    // When: read from the start.
    // Then: output length is 1000 and sample k equals the absolute origin + k.
    let mut r = reader();
    assert_eq!(r.frames(), Some(1_000));
    let samples = drain(&mut r);
    assert_eq!(samples.len(), 1_000);
    assert_eq!(samples[0], -200);
    assert_eq!(samples[100], -100);
    assert_eq!(samples[999], 799);
}

#[test]
fn seek_maps_trimmed_frame_to_absolute_coordinate() {
    // Given: origin -200.
    // When: seek to trimmed frame 400 (absolute 200).
    // Then: the first sample is 200, the position is 400, and the tail is 799.
    let mut r = reader();
    r.seek(400).expect("seek");
    assert_eq!(r.position(), 400);
    let samples = drain(&mut r);
    assert_eq!(samples.first().copied(), Some(200));
    assert_eq!(samples.last().copied(), Some(799));
}

#[test]
fn existing_formats_keep_origin_zero_and_unsigned_pts() {
    // Given: a plain PCM track with origin 0.
    // When: read from the start.
    // Then: samples run 0..=999, i.e. the legacy unsigned behavior is preserved.
    let mut r = reader_origin_zero();
    assert_eq!(r.track().timeline_origin, 0);
    let samples = drain(&mut r);
    assert_eq!(samples.first().copied(), Some(0));
    assert_eq!(samples.last().copied(), Some(999));
}
