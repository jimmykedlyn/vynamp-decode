//! Ogg/Vorbis oracle test for `DECODE-AC-55`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use vynamp_decode::{
    AudioBuffer, Error, Options, Reader, SampleFormat, VecSource, default_registry, open_path,
};
use vynamp_decode_testkit::{hex, sha256};

fn dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/modern/vorbis")
}

struct Entry {
    hash: String,
    rate: u32,
    channels: usize,
    frames: u64,
}

fn manifest() -> HashMap<String, Entry> {
    let text = std::fs::read_to_string(dir().join("MANIFEST.txt")).expect("fixture manifest");
    let mut entries = HashMap::new();
    for line in text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
    {
        let fields: Vec<_> = line.split('|').collect();
        assert_eq!(fields.len(), 7, "manifest row {line}");
        entries.insert(
            fields[0].to_owned(),
            Entry {
                hash: fields[1].to_owned(),
                rate: fields[2].parse().expect("manifest rate"),
                channels: fields[3].parse().expect("manifest channels"),
                frames: fields[4].parse().expect("manifest frames"),
            },
        );
    }
    entries
}

fn checked_bytes(entries: &HashMap<String, Entry>, name: &str) -> Vec<u8> {
    let data = std::fs::read(dir().join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
    assert_eq!(hex(&sha256(&data)), entries[name].hash, "{name}: sha256");
    data
}

fn read_float_wav(data: &[u8]) -> (u32, Vec<Vec<f32>>) {
    assert!(data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WAVE");
    let mut rate = None;
    let mut channels = None;
    let mut samples = None;
    let mut at = 12usize;
    while at.checked_add(8).is_some_and(|end| end <= data.len()) {
        let size =
            u32::from_le_bytes(data[at + 4..at + 8].try_into().expect("chunk length")) as usize;
        let start = at + 8;
        let end = start
            .checked_add(size)
            .filter(|&end| end <= data.len())
            .expect("complete WAV chunk");
        match &data[at..at + 4] {
            b"fmt " => {
                assert!(size >= 16);
                assert_eq!(
                    u16::from_le_bytes([data[start..][0], data[start..][1]]),
                    3,
                    "WAV float encoding"
                );
                channels = Some(usize::from(u16::from_le_bytes([
                    data[start + 2],
                    data[start + 3],
                ])));
                rate = Some(u32::from_le_bytes(
                    data[start + 4..start + 8].try_into().expect("sample rate"),
                ));
            }
            b"data" => samples = Some(&data[start..end]),
            _ => {}
        }
        at = end + (size & 1);
    }
    let rate = rate.expect("WAV fmt");
    let channels = channels.expect("WAV channels");
    let bytes = samples.expect("WAV data");
    assert_eq!(bytes.len() % (channels * 4), 0);
    let mut planes = vec![Vec::new(); channels];
    for frame in bytes.chunks_exact(channels * 4) {
        for (channel, chunk) in frame.as_chunks::<4>().0.iter().enumerate() {
            planes[channel].push(f32::from_le_bytes(*chunk));
        }
    }
    (rate, planes)
}

fn drain(reader: &mut Reader) -> Vec<Vec<f32>> {
    let mut planes = vec![Vec::new(); usize::from(reader.track().channels)];
    let mut out = AudioBuffer::new();
    while reader.read(&mut out).expect("decode packet") {
        assert_eq!(out.format(), SampleFormat::F32);
        for (channel, samples) in planes.iter_mut().enumerate() {
            samples.extend_from_slice(out.plane_f32(channel).expect("float output plane"));
        }
    }
    assert_eq!(out.frames(), 0);
    planes
}

#[test]
fn vorbis_in_ogg_matches_the_ffmpeg_reference() {
    let entries = manifest();
    let ogg = checked_bytes(&entries, "in.ogg");
    let reference = checked_bytes(&entries, "ref.wav");
    assert!(!ogg.is_empty());
    let (rate, expected) = read_float_wav(&reference);
    let entry = &entries["in.ogg"];
    assert_eq!(rate, entry.rate);
    assert_eq!(expected.len(), entry.channels);
    assert_eq!(expected[0].len() as u64, entry.frames);
    assert!(
        expected[0].iter().any(|sample| sample.abs() > 0.01),
        "oracle must contain signal"
    );

    let mut reader = open_path(&dir().join("in.ogg"), Options::default()).expect("open Ogg Vorbis");
    assert_eq!(reader.track().sample_rate, entry.rate);
    assert_eq!(usize::from(reader.track().channels), entry.channels);
    assert_eq!(
        reader.frames(),
        Some(entry.frames),
        "raw final granule position"
    );
    let decoded = drain(&mut reader);
    assert_eq!(decoded.len(), expected.len());
    for channel in 0..entry.channels {
        assert_eq!(
            decoded[channel].len(),
            expected[channel].len(),
            "channel {channel} length"
        );
        let (mut signal_power, mut error_power) = (0.0f64, 0.0f64);
        for (&actual, &want) in decoded[channel].iter().zip(&expected[channel]) {
            signal_power += f64::from(want) * f64::from(want);
            let error = f64::from(actual) - f64::from(want);
            error_power += error * error;
        }
        let snr = 10.0 * (signal_power / error_power).log10();
        assert!(
            snr >= 90.0,
            "channel {channel}: SNR {snr:.2} dB is below 90 dB"
        );
    }

    let half = entry.frames / 2;
    reader.seek(half).expect("seek to midpoint");
    assert_eq!(reader.position(), half);
    let tail = drain(&mut reader);
    for channel in 0..entry.channels {
        assert!(
            !tail[channel].is_empty(),
            "channel {channel}: seek returned no samples"
        );
        assert_eq!(
            tail[channel],
            decoded[channel][half as usize..],
            "channel {channel}: seek slice differs"
        );
    }
}

#[test]
fn ogg_probe_open_and_track_metadata_use_real_fixture() {
    let entries = manifest();
    let data = checked_bytes(&entries, "in.ogg");
    let mut source = VecSource::new(data.clone());
    let registry = default_registry();
    let container = registry
        .probe(&mut source, Some("ogg"), &Options::default().limits)
        .expect("probe Ogg fixture");
    assert_eq!(container.name, "ogg");

    let mut demuxer = (container.open)(Box::new(VecSource::new(data)), &Options::default())
        .expect("open Ogg container");
    let track = demuxer.tracks().first().expect("Ogg track");
    let entry = &entries["in.ogg"];
    let track_id = track.id;
    assert_eq!(track.codec, vynamp_decode::CodecId::Vorbis);
    assert_eq!(track.sample_rate, entry.rate);
    assert_eq!(usize::from(track.channels), entry.channels);
    assert_eq!(track.frames, Some(entry.frames));
    assert_eq!(track.delay, 0);
    assert_eq!(track.padding, 0);
    assert!(!track.codec_private.is_empty());

    let mut packet = vynamp_decode::Packet::default();
    assert!(demuxer.next_packet(&mut packet).expect("first Ogg packet"));
    assert_eq!(packet.track, track_id);
    assert!(!packet.data.is_empty());
}

#[test]
fn facade_reports_probe_and_container_errors() {
    let registry = default_registry();
    let mut random = VecSource::new(b"not an audio file".to_vec());
    assert!(matches!(
        registry.probe(&mut random, None, &Options::default().limits),
        Err(Error::Unsupported("container"))
    ));

    let mut damaged = checked_bytes(&manifest(), "in.ogg");
    damaged[22] ^= 1;
    let mut source = VecSource::new(damaged);
    let container = registry
        .probe(&mut source, Some("ogg"), &Options::default().limits)
        .expect("damaged Ogg still probes by capture");
    let result = (container.open)(Box::new(source), &Options::default());
    assert!(matches!(
        result,
        Err(Error::Invalid {
            what: "ogg crc",
            ..
        })
    ));
}
