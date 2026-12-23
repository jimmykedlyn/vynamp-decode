use std::path::{Path, PathBuf};

use vynamp_decode::{
    AudioBuffer, Options, Packet, SampleFormat, VecSource, default_registry, open_path,
};

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/modern/vorbis")
}

fn read_float_wav(data: &[u8]) -> Vec<f32> {
    let mut at = 12usize;
    while at + 8 <= data.len() {
        let size = u32::from_le_bytes(data[at + 4..at + 8].try_into().unwrap()) as usize;
        let start = at + 8;
        let end = start + size;
        if &data[at..at + 4] == b"data" {
            return data[start..end]
                .as_chunks::<8>()
                .0
                .iter()
                .map(|frame| f32::from_le_bytes(frame[..4].try_into().unwrap()))
                .collect();
        }
        at = end + (size & 1);
    }
    panic!("WAV data chunk missing");
}

fn read_channel(reader: &mut vynamp_decode::Reader) -> Vec<f32> {
    let mut output = AudioBuffer::new();
    let mut samples = Vec::new();
    while reader.read(&mut output).unwrap() {
        assert_eq!(output.format(), SampleFormat::F32);
        samples.extend_from_slice(output.plane_f32(0).unwrap());
    }
    samples
}

fn packet_timeline() -> Vec<(i64, u32, u64)> {
    let data = std::fs::read(fixture_dir().join("in.ogg")).unwrap();
    let options = Options::default();
    let registry = default_registry();
    let mut source = VecSource::new(data.clone());
    let container = registry
        .probe(&mut source, Some("ogg"), &options.limits)
        .unwrap();
    let mut demuxer = (container.open)(Box::new(VecSource::new(data)), &options).unwrap();
    let mut packet = Packet::default();
    let mut timeline = Vec::new();
    while demuxer.next_packet(&mut packet).unwrap() {
        timeline.push((packet.pts, packet.frames, packet.offset));
    }
    timeline
}

#[test]
fn vorbis_diagnostic_reports_seek_landing_and_first_deviation() {
    let path = fixture_dir().join("in.ogg");
    let mut linear_reader = open_path(&path, Options::default()).unwrap();
    let linear = read_channel(&mut linear_reader);
    let target = (linear.len() / 2) as u64;
    let timeline = packet_timeline();
    let landing_index = timeline
        .iter()
        .position(|&(pts, frames, _)| {
            pts.saturating_add(i64::from(frames)) > i64::try_from(target).unwrap_or(i64::MAX)
        })
        .unwrap();
    let landing = timeline[landing_index];
    let previous = landing_index.checked_sub(1).map(|index| timeline[index]);

    let mut seek_reader = open_path(&path, Options::default()).unwrap();
    seek_reader.seek(target).unwrap();
    let landed_position = seek_reader.position();
    let seeked = read_channel(&mut seek_reader);
    let expected = &linear[target as usize..];
    let first_deviation = seeked
        .iter()
        .zip(expected)
        .position(|(actual, wanted)| actual != wanted);
    eprintln!(
        "target={target}, landed_position={landed_position}, linear_len={}, seek_len={}, \
         previous_packet={previous:?}, landing_packet={landing:?}, first_deviation={first_deviation:?}",
        linear.len(),
        seeked.len(),
    );
    assert_eq!(landed_position, target);
    assert_eq!(seeked.len(), expected.len());
    assert_eq!(
        first_deviation, None,
        "seek output differs from linear tail"
    );
}

#[test]
fn vorbis_diagnostic_reports_signal_scale_and_timeline() {
    let reference = std::fs::read(fixture_dir().join("ref.wav")).unwrap();
    let expected = read_float_wav(&reference);
    let mut reader = open_path(&fixture_dir().join("in.ogg"), Options::default()).unwrap();
    let mut output = AudioBuffer::new();
    let mut actual = Vec::new();
    let mut chunks = 0usize;
    while reader.read(&mut output).unwrap() {
        assert_eq!(output.format(), SampleFormat::F32);
        actual.extend_from_slice(output.plane_f32(0).unwrap());
        chunks += 1;
    }
    let first_actual = actual.iter().position(|sample| sample.abs() > 1.0e-6);
    let first_expected = expected.iter().position(|sample| sample.abs() > 1.0e-6);
    let peak = |samples: &[f32]| {
        samples
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0, f32::max)
    };
    eprintln!(
        "chunks={chunks}, actual_len={}, expected_len={}, actual_first={first_actual:?}, expected_first={first_expected:?}, actual_peak={:.6}, expected_peak={:.6}, position={}, actual_head={:?}, expected_head={:?}",
        actual.len(),
        expected.len(),
        peak(&actual),
        peak(&expected),
        reader.position(),
        &actual[..actual.len().min(8)],
        &expected[..expected.len().min(8)],
    );
    assert_eq!(actual.len(), expected.len());
    assert!(peak(&actual) > 1.0e-6, "decoded PCM is silent");
}
