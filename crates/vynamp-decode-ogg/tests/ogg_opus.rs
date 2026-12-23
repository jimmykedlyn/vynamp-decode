//! Ogg Opus demuxer tests for `DECODE-AC-58` and `DECODE-AC-59`.

use vynamp_decode_core::{Demuxer, Error, Options, Packet, VecSource};
use vynamp_decode_ogg::{ogg_crc, open_ogg};

const SERIAL: u32 = 0x1020_3040;
const PRE_SKIP: u16 = 312;
/// Config 31 = CELT fullband, 20 ms = 960 samples at 48 kHz.
const PACKET_FRAMES: u64 = 960;
const RATE: u32 = 48_000;

fn ogg_page(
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

/// One page carrying whole packets (no continuation).
fn packet_page(serial: u32, sequence: u32, flags: u8, granule: i64, packets: &[&[u8]]) -> Vec<u8> {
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
    ogg_page(serial, sequence, flags, granule, &lacing, &body)
}

fn opus_head() -> Vec<u8> {
    let mut head = Vec::new();
    head.extend_from_slice(b"OpusHead");
    head.push(1); // version
    head.push(2); // channels (stereo)
    head.extend_from_slice(&PRE_SKIP.to_le_bytes());
    head.extend_from_slice(&RATE.to_le_bytes());
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // channel mapping family
    head
}

fn opus_tags() -> Vec<u8> {
    let mut tags = Vec::new();
    tags.extend_from_slice(b"OpusTags");
    tags.extend_from_slice(&0u32.to_le_bytes()); // vendor length
    tags.extend_from_slice(&0u32.to_le_bytes()); // comment count
    tags
}

/// A CELT fullband packet: TOC config 31, single frame, filled with `value`.
fn audio_packet(toc: u8, value: u8) -> Vec<u8> {
    vec![toc, value, value, value]
}

/// A whole Opus stream: headers on pages 0 and 1, then `pages`.
fn stream(audio_pages: &[Vec<u8>]) -> Vec<u8> {
    let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&opus_head()]);
    bytes.extend(packet_page(SERIAL, 1, 0, 0, &[&opus_tags()]));
    for page in audio_pages {
        bytes.extend(page);
    }
    bytes
}

/// A single audio page holding one packet of the given TOC, with EOS when
/// `eos` is set.
fn audio_page(sequence: u32, eos: bool, granule: i64, toc: u8, value: u8) -> Vec<u8> {
    packet_page(
        SERIAL,
        sequence,
        u8::from(eos) * 4,
        granule,
        &[&audio_packet(toc, value)],
    )
}

fn open(bytes: Vec<u8>) -> Result<vynamp_decode_ogg::OggDemuxer, Error> {
    open_ogg(Box::new(VecSource::new(bytes)), &Options::default())
}

/// Total audible output the Reader would emit: raw frames minus delay and padding.
fn kept(track: &vynamp_decode_core::Track) -> u64 {
    track
        .frames
        .expect("frames")
        .checked_sub(u64::from(track.delay))
        .expect("delay fits")
        .checked_sub(u64::from(track.padding))
        .expect("padding fits")
}

/// All packets of a demuxer as `(pts, frames)` pairs.
fn packets(demuxer: &mut vynamp_decode_ogg::OggDemuxer) -> Vec<(i64, u32)> {
    let mut packet = Packet::default();
    let mut out = Vec::new();
    while demuxer.next_packet(&mut packet).expect("packet") {
        out.push((packet.pts, packet.frames));
    }
    out
}

#[test]
fn single_eos_page_granule_position_cases() {
    // Branch `<`: GP 500 < D_first 960. Origin granule zero, keep GP samples:
    // padding = D_first - GP, output = GP - pre_skip.
    let bytes = stream(&[audio_page(2, true, 500, 0xF8, 1)]);
    let mut demuxer = open(bytes).expect("under branch");
    let track = &demuxer.tracks()[0];
    assert_eq!(track.timeline_origin, -i64::from(PRE_SKIP));
    assert_eq!(track.frames, Some(PACKET_FRAMES));
    assert_eq!(track.delay, u32::from(PRE_SKIP));
    assert_eq!(track.padding, u32::try_from(PACKET_FRAMES - 500).unwrap());
    assert_eq!(kept(track), 500 - u64::from(PRE_SKIP));
    assert_eq!(packets(&mut demuxer), vec![(-i64::from(PRE_SKIP), 960)]);

    // Branch `==`: GP 960 == D_first. All samples kept, padding zero.
    let bytes = stream(&[audio_page(2, true, 960, 0xF8, 2)]);
    let demuxer = open(bytes).expect("equal branch");
    let track = &demuxer.tracks()[0];
    assert_eq!(track.timeline_origin, -i64::from(PRE_SKIP));
    assert_eq!(track.frames, Some(PACKET_FRAMES));
    assert_eq!(track.delay, u32::from(PRE_SKIP));
    assert_eq!(track.padding, 0);
    assert_eq!(kept(track), PACKET_FRAMES - u64::from(PRE_SKIP));

    // Branch `>`: GP 1300 > D_first + pre_skip. Work backwards:
    // G_initial = GP - D_first = 340 > pre_skip, so timeline_origin = 340 - 312.
    let bytes = stream(&[audio_page(2, true, 1300, 0xF8, 3)]);
    let mut demuxer = open(bytes).expect("over branch");
    let track = &demuxer.tracks()[0];
    assert_eq!(track.timeline_origin, 340 - i64::from(PRE_SKIP));
    assert_eq!(track.frames, Some(PACKET_FRAMES));
    assert_eq!(track.delay, u32::from(PRE_SKIP));
    assert_eq!(track.padding, 0);
    assert_eq!(packets(&mut demuxer), vec![(28, 960)]);
}

#[test]
fn over_branch_with_incomplete_previous_pages() {
    // The first page to complete a packet is the EOS page; earlier pages only
    // carried continuation. G_initial = GP - D_first still applies.
    let head = packet_page(SERIAL, 0, 2, 0, &[&opus_head()]);
    let tags = packet_page(SERIAL, 1, 0, 0, &[&opus_tags()]);
    // A page whose only segment starts a packet but does not end it (255 = continue).
    // The filler byte is 0xF8: TOC config 31, code 0 (single frame).
    let open_page = ogg_page(SERIAL, 2, 0, 0, &[255], &vec![0xF8; 255]);
    // The EOS page completes the packet: remaining 4 bytes. It carries the
    // continued flag (1) and EOS (4).
    let eos = ogg_page(SERIAL, 3, 1 | 4, 1300, &[4], &[0xF8; 4]);
    let mut demuxer = open([head, tags, open_page, eos].concat()).expect("over branch");
    let track = &demuxer.tracks()[0];
    assert_eq!(track.timeline_origin, 340 - i64::from(PRE_SKIP));
    assert_eq!(track.frames, Some(PACKET_FRAMES));
    assert_eq!(track.padding, 0);
    assert_eq!(packets(&mut demuxer), vec![(28, 960)]);
}

#[test]
fn eos_page_padding_respects_last_packet_duration() {
    // EOS after a completed page: page 2 completes two packets (GP 1920),
    // page 3 is EOS with one packet and GP 2160. keep = 240, padding = 720,
    // which does not exceed the last packet duration (960).
    let bytes = stream(&[
        packet_page(
            SERIAL,
            2,
            0,
            1920,
            &[&audio_packet(0xF8, 1), &audio_packet(0xF8, 2)],
        ),
        audio_page(3, true, 2160, 0xF8, 3),
    ]);
    let mut demuxer = open(bytes).expect("eos after previous page");
    let track = &demuxer.tracks()[0];
    assert_eq!(track.timeline_origin, -i64::from(PRE_SKIP));
    assert_eq!(track.frames, Some(3 * PACKET_FRAMES));
    assert_eq!(track.delay, u32::from(PRE_SKIP));
    assert_eq!(track.padding, 720);
    assert_eq!(kept(track), 2160 - u64::from(PRE_SKIP));
    assert_eq!(
        packets(&mut demuxer)[2],
        (2 * 960 - i64::from(PRE_SKIP), 960)
    );
}

#[test]
fn eos_with_padding_beyond_last_packet_is_invalid() {
    // keep = 2160 - 1920 = 240; use GP 1920 - 1 = 1919 on the EOS page, which
    // goes backwards relative to the previous page's granule: granule regression.
    let bytes = stream(&[
        packet_page(
            SERIAL,
            2,
            0,
            1920,
            &[&audio_packet(0xF8, 1), &audio_packet(0xF8, 2)],
        ),
        audio_page(3, true, 1919, 0xF8, 3),
    ]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus granule position",
            ..
        })
    ));
}

#[test]
fn over_branch_with_non_positive_pcm_position_is_invalid() {
    // GP 1272: G_initial = 312 = pre_skip, PCM initial = 0, not positive.
    let bytes = stream(&[audio_page(2, true, 1272, 0xF8, 1)]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus granule position",
            ..
        })
    ));
}

#[test]
fn granule_below_pre_skip_is_invalid() {
    let bytes = stream(&[audio_page(2, true, 311, 0xF8, 1)]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus granule position",
            ..
        })
    ));
}

#[test]
fn first_non_eos_page_with_gp_below_durations_is_invalid() {
    // First audio page does not end the stream and carries GP 500 < 960.
    let bytes = stream(&[
        audio_page(2, false, 500, 0xF8, 1),
        audio_page(3, true, 1920, 0xF8, 2),
    ]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus granule position",
            ..
        })
    ));
}

#[test]
fn rejects_malformed_opus_packet_framing() {
    // Code 2 declares a 254-byte frame but the payload has only two bytes.
    let payload = vec![0xFA, 254, 1, 2];
    let bytes = stream(&[packet_page(SERIAL, 2, 4, 960, &[&payload])]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus packet framing",
            ..
        })
    ));
}

#[test]
fn out_of_profile_toc_config_is_unsupported() {
    // Config 20 = CELT wideband: recognized codec, outside the fullband profile.
    let bytes = stream(&[audio_page(2, true, 960, 0xA0, 1)]);
    assert!(matches!(
        open(bytes),
        Err(Error::Unsupported("opus profile"))
    ));
}

#[test]
fn ignores_foreign_serial_pages() {
    let mut bytes = packet_page(SERIAL, 0, 2, 0, &[&opus_head()]);
    bytes.extend(packet_page(SERIAL, 1, 0, 0, &[&opus_tags()]));
    bytes.extend(packet_page(77, 0, 2, 0, &[b"foreign"]));
    bytes.extend(audio_page(2, true, 960, 0xF8, 1));
    let mut demuxer = open(bytes).expect("foreign serial ignored");
    assert_eq!(packets(&mut demuxer), vec![(-i64::from(PRE_SKIP), 960)]);
}

#[test]
fn rejects_invalid_opus_head_and_tags() {
    // Bad magic.
    let mut bad_head = opus_head();
    bad_head[0] = b'X';
    let bytes = packet_page(SERIAL, 0, 2, 0, &[&bad_head]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "opus head",
            ..
        })
    ));

    // Output gain outside the profile.
    let mut gain = opus_head();
    gain[16..18].copy_from_slice(&256i16.to_le_bytes());
    let bytes = packet_page(SERIAL, 0, 2, 0, &[&gain]);
    assert!(matches!(
        open(bytes),
        Err(Error::Unsupported("opus profile"))
    ));

    // Channel mapping family 1 (surround) outside the profile.
    let mut surround = opus_head();
    surround[9] = 3;
    surround[18] = 1;
    surround.extend_from_slice(&[1, 0, 0, 0, 1, 2]);
    let bytes = packet_page(SERIAL, 0, 2, 0, &[&surround]);
    assert!(matches!(
        open(bytes),
        Err(Error::Unsupported("opus profile"))
    ));

    // Version above 15.
    let mut future = opus_head();
    future[8] = 16;
    let bytes = packet_page(SERIAL, 0, 2, 0, &[&future]);
    assert!(matches!(
        open(bytes),
        Err(Error::Unsupported("opus profile"))
    ));
}

#[test]
fn rejects_broken_sequence_and_truncated_stream() {
    // Sequence gap.
    let bytes = stream(&[audio_page(4, true, 960, 0xF8, 1)]);
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "ogg page sequence",
            ..
        })
    ));

    // Truncated page body.
    let mut bytes = stream(&[audio_page(2, true, 960, 0xF8, 1)]);
    bytes.pop();
    assert!(matches!(
        open(bytes),
        Err(Error::Invalid {
            what: "unexpected eof",
            ..
        })
    ));
}
