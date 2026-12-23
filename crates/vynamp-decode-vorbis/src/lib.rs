//! Vorbis I audio packet decoder.
#![warn(missing_docs)]
#![expect(
    dead_code,
    reason = "Setup and DSP primitives are retained for the packet-decoding unit."
)]
#![expect(
    clippy::excessive_precision,
    reason = "Vorbis floor constants are copied from the normative lookup table."
)]

use crate::bitreader::BitReader;
use crate::codebook::Codebook;
use crate::floor::Floor1;
use crate::residue::Residue;
use vynamp_decode_core::{
    AudioBuffer, CodecId, Decoder, Error, LimitKind, Options, Packet, Result, Track,
};

struct Mode {
    block: bool,
    mapping: usize,
}

struct Mapping {
    mux: Vec<usize>,
    coupling: Vec<(usize, usize)>,
    floors: Vec<usize>,
    residues: Vec<usize>,
}

struct Setup {
    codebooks: Vec<Codebook>,
    floors: Vec<Floor1>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    modes: Vec<Mode>,
}

/// Decoder for Vorbis I streams.
pub struct VorbisDecoder {
    channels: u16,
    block_sizes: [usize; 2],
    modes: Vec<Mode>,
    codebooks: Vec<Codebook>,
    floors: Vec<Floor1>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
    previous: Option<Vec<Vec<f32>>>,
    previous_block_size: Option<usize>,
}

impl VorbisDecoder {
    /// Creates a decoder from a track's packed Vorbis headers.
    pub fn new(track: &Track, options: &Options) -> Result<Self> {
        if track.codec != CodecId::Vorbis {
            return Err(Error::Unsupported("vorbis codec"));
        }
        let headers = read_headers(track, options)?;
        let identification = headers[0];
        if identification.len() != 30
            || identification[7..11] != [0, 0, 0, 0]
            || identification[11] != track.channels as u8
            || u32::from_le_bytes(identification[12..16].try_into().map_err(|_| {
                Error::Invalid {
                    what: "vorbis identification header",
                    offset: 0,
                }
            })?) != track.sample_rate
            || identification[29] != 1
            || [16, 20, 24].iter().any(|&offset| {
                i32::from_le_bytes([
                    identification[offset],
                    identification[offset + 1],
                    identification[offset + 2],
                    identification[offset + 3],
                ]) < -1
            })
        {
            return Err(Error::Invalid {
                what: "vorbis identification header",
                offset: 0,
            });
        }
        options.limits.check_channels(track.channels)?;
        options.limits.check_sample_rate(track.sample_rate)?;
        let block_sizes = [
            parse_block_size(identification[28] & 0x0f)?,
            parse_block_size(identification[28] >> 4)?,
        ];
        if block_sizes[0] > block_sizes[1] {
            return Err(Error::Invalid {
                what: "vorbis block sizes",
                offset: 28,
            });
        }
        let setup = parse_setup(
            headers[2],
            track.channels,
            options.limits.max_metadata_bytes as usize,
        )?;
        Ok(Self {
            block_sizes,
            channels: track.channels,
            modes: setup.modes,
            codebooks: setup.codebooks,
            floors: setup.floors,
            residues: setup.residues,
            mappings: setup.mappings,
            previous: None,
            previous_block_size: None,
        })
    }
}

impl Decoder for VorbisDecoder {
    fn decode(&mut self, packet: &Packet, out: &mut AudioBuffer) -> Result<()> {
        let mut bits = BitReader::new(&packet.data);
        if bits.boolean()? {
            return Err(Error::Invalid {
                what: "vorbis audio packet",
                offset: bits.offset(),
            });
        }
        let mode_bits = ilog_u32(self.modes.len().saturating_sub(1) as u32);
        let mode_index = bits.read(mode_bits)? as usize;
        let mode = self.modes.get(mode_index).ok_or(Error::Invalid {
            what: "vorbis audio mode",
            offset: bits.offset(),
        })?;
        let n = self.block_sizes[usize::from(mode.block)];
        let mapping_index = mode.mapping;
        if mode.block {
            let _previous = bits.boolean()?;
            let _next = bits.boolean()?;
        }
        let mapping = self.mappings.get(mapping_index).ok_or(Error::Invalid {
            what: "vorbis audio mapping",
            offset: bits.offset(),
        })?;
        let channels = usize::from(self.channels);
        let mut floor_curve = Vec::new();
        floor_curve
            .try_reserve_exact(channels)
            .map_err(|_| Error::Limit(LimitKind::Frames))?;
        let mut floor_used = Vec::new();
        floor_used
            .try_reserve_exact(channels)
            .map_err(|_| Error::Limit(LimitKind::Frames))?;
        let mut nonzero = Vec::new();
        nonzero
            .try_reserve_exact(channels)
            .map_err(|_| Error::Limit(LimitKind::Frames))?;
        nonzero.resize(channels, false);
        for (channel, nonzero_channel) in nonzero.iter_mut().enumerate() {
            let submap = *mapping.mux.get(channel).ok_or(Error::Invalid {
                what: "vorbis audio mapping",
                offset: bits.offset(),
            })?;
            let floor_index = *mapping.floors.get(submap).ok_or(Error::Invalid {
                what: "vorbis audio floor",
                offset: bits.offset(),
            })?;
            let floor = self.floors.get_mut(floor_index).ok_or(Error::Invalid {
                what: "vorbis audio floor",
                offset: bits.offset(),
            })?;
            floor.read_channel(&mut bits, &self.codebooks)?;
            let mut curve = Vec::new();
            curve
                .try_reserve_exact(n / 2)
                .map_err(|_| Error::Limit(LimitKind::Frames))?;
            curve.resize(n / 2, 0.0);
            let used = !floor.is_unused();
            if used {
                floor.synthesize(n / 2, &mut curve);
                *nonzero_channel = true;
            }
            floor_used.push(used);
            floor_curve.push(curve);
        }
        for &(magnitude, angle) in &mapping.coupling {
            let magnitude_nonzero = nonzero.get(magnitude).copied().ok_or(Error::Invalid {
                what: "vorbis audio coupling",
                offset: bits.offset(),
            })?;
            let angle_nonzero = nonzero.get(angle).copied().ok_or(Error::Invalid {
                what: "vorbis audio coupling",
                offset: bits.offset(),
            })?;
            if magnitude_nonzero || angle_nonzero {
                nonzero[magnitude] = true;
                nonzero[angle] = true;
            }
        }
        let mut spectrum = Vec::new();
        spectrum
            .try_reserve_exact(channels)
            .map_err(|_| Error::Limit(LimitKind::Frames))?;
        for _ in 0..channels {
            let mut values = Vec::new();
            values
                .try_reserve_exact(n / 2)
                .map_err(|_| Error::Limit(LimitKind::Frames))?;
            values.resize(n / 2, 0.0);
            spectrum.push(values);
        }
        for submap in 0..mapping.floors.len() {
            let residue_index = *mapping.residues.get(submap).ok_or(Error::Invalid {
                what: "vorbis audio residue",
                offset: bits.offset(),
            })?;
            let residue = self.residues.get(residue_index).ok_or(Error::Invalid {
                what: "vorbis audio residue",
                offset: bits.offset(),
            })?;
            let mut active = Vec::new();
            active
                .try_reserve_exact(channels)
                .map_err(|_| Error::Limit(LimitKind::Frames))?;
            for (_channel, (&mux, &is_nonzero)) in
                mapping.mux.iter().zip(&nonzero).enumerate().take(channels)
            {
                active.push(mux == submap && is_nonzero);
            }
            residue.decode(&mut bits, n / 2, &self.codebooks, &mut spectrum, &active)?;
        }
        for &(magnitude, angle) in &mapping.coupling {
            let (magnitude_samples, angle_samples) = if magnitude < angle {
                let (lower, upper) = spectrum.split_at_mut(angle);
                (&mut lower[magnitude], &mut upper[0])
            } else {
                let (lower, upper) = spectrum.split_at_mut(magnitude);
                (&mut upper[0], &mut lower[angle])
            };
            for (magnitude_sample, angle_sample) in magnitude_samples
                .iter_mut()
                .zip(angle_samples.iter_mut())
                .take(n / 2)
            {
                let mag = *magnitude_sample;
                let ang = *angle_sample;
                (*magnitude_sample, *angle_sample) = inverse_couple(mag, ang);
            }
        }
        apply_floor(&mut spectrum, &floor_curve, &floor_used);
        let mut pcm = Vec::new();
        pcm.try_reserve_exact(channels)
            .map_err(|_| Error::Limit(LimitKind::Frames))?;
        for spectrum_channel in spectrum.iter().take(channels) {
            let mut values = vec![0.0; n];
            crate::dsp::imdct(spectrum_channel, &mut values);
            pcm.push(values);
        }
        let Some(previous_size) = self.previous_block_size else {
            let output_frames =
                usize::try_from(packet.frames).map_err(|_| Error::Limit(LimitKind::Frames))?;
            out.reset(
                vynamp_decode_core::SampleFormat::F32,
                self.channels,
                output_frames,
            )?;
            for (channel, samples) in pcm.iter().enumerate() {
                let output = out.plane_f32_mut(channel).ok_or(Error::Invalid {
                    what: "vorbis output",
                    offset: bits.offset(),
                })?;
                let count = output.len().min(samples.len());
                output[..count].copy_from_slice(&samples[..count]);
            }
            self.previous = Some(pcm);
            self.previous_block_size = Some(n);
            return Ok(());
        };
        let output_frames = (previous_size + n) / 4;
        out.reset(
            vynamp_decode_core::SampleFormat::F32,
            self.channels,
            output_frames,
        )?;
        let window_size = previous_size.min(n);
        let window = crate::dsp::window(window_size);
        for (channel, current) in pcm.iter_mut().enumerate() {
            let previous = self
                .previous
                .as_ref()
                .and_then(|planes| planes.get(channel))
                .ok_or(Error::Invalid {
                    what: "vorbis overlap state",
                    offset: bits.offset(),
                })?;
            let output = out.plane_f32_mut(channel).ok_or(Error::Invalid {
                what: "vorbis output",
                offset: bits.offset(),
            })?;
            if !crate::dsp::overlap_add(previous, previous_size, current, n, &window, output) {
                return Err(Error::Invalid {
                    what: "vorbis overlap state",
                    offset: bits.offset(),
                });
            }
        }
        self.previous = Some(pcm);
        self.previous_block_size = Some(n);
        Ok(())
    }

    fn reset(&mut self) {
        self.previous = None;
        self.previous_block_size = None;
    }
}

fn apply_floor(spectrum: &mut [Vec<f32>], curves: &[Vec<f32>], used: &[bool]) {
    for (channel, samples) in spectrum.iter_mut().enumerate() {
        if used.get(channel).copied().unwrap_or(false) {
            for (sample, &floor) in samples.iter_mut().zip(&curves[channel]) {
                *sample *= floor;
            }
        }
    }
}

fn inverse_couple(magnitude: f32, angle: f32) -> (f32, f32) {
    if magnitude > 0.0 {
        if angle > 0.0 {
            (magnitude, magnitude - angle)
        } else {
            (magnitude + angle, magnitude)
        }
    } else if angle > 0.0 {
        (magnitude, magnitude + angle)
    } else {
        (magnitude - angle, magnitude)
    }
}

fn read_headers<'a>(track: &'a Track, options: &Options) -> Result<Vec<&'a [u8]>> {
    if track.codec_private.len() < 4 {
        return Err(Error::Invalid {
            what: "vorbis headers",
            offset: 0,
        });
    }
    let mut at = 0usize;
    let mut headers = Vec::new();
    headers
        .try_reserve_exact(3)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..3 {
        let end = at.checked_add(4).ok_or(Error::Limit(LimitKind::Metadata))?;
        let length = track.codec_private.get(at..end).ok_or(Error::Invalid {
            what: "vorbis headers",
            offset: at as u64,
        })?;
        let length = u32::from_le_bytes([length[0], length[1], length[2], length[3]]) as usize;
        at = end;
        let end = at
            .checked_add(length)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        if end > track.codec_private.len()
            || end as u64 > u64::from(options.limits.max_metadata_bytes)
        {
            return Err(Error::Invalid {
                what: "vorbis headers",
                offset: at as u64,
            });
        }
        headers.push(track.codec_private.get(at..end).ok_or(Error::Invalid {
            what: "vorbis headers",
            offset: at as u64,
        })?);
        at = end;
    }
    if at != track.codec_private.len() {
        return Err(Error::Invalid {
            what: "vorbis headers",
            offset: at as u64,
        });
    }
    for (index, header) in headers.iter().enumerate() {
        let expected_type = [1u8, 3, 5][index];
        if header.len() < 7 || header[0] != expected_type || &header[1..7] != b"vorbis" {
            return Err(Error::Invalid {
                what: "vorbis header",
                offset: 0,
            });
        }
    }
    Ok(headers)
}

fn parse_block_size(exponent: u8) -> Result<usize> {
    if !(6..=13).contains(&exponent) {
        return Err(Error::Invalid {
            what: "vorbis block size",
            offset: 28,
        });
    }
    Ok(1usize << exponent)
}

fn parse_setup(packet: &[u8], channels: u16, max_metadata_bytes: usize) -> Result<Setup> {
    let mut bits = BitReader::new(packet.get(7..).ok_or(Error::Invalid {
        what: "vorbis setup header",
        offset: 0,
    })?);
    let codebook_count = bits.read(8)? as usize + 1;
    let mut codebooks = Vec::new();
    codebooks
        .try_reserve_exact(codebook_count)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..codebook_count {
        codebooks.push(Codebook::read(&mut bits, max_metadata_bytes)?);
    }
    let time_count = bits.read(6)? as usize + 1;
    for _ in 0..time_count {
        if bits.read(16)? != 0 {
            return Err(invalid_setup(&bits));
        }
    }
    let floor_count = bits.read(6)? as usize + 1;
    let mut floors = Vec::new();
    floors
        .try_reserve_exact(floor_count)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..floor_count {
        if bits.read(16)? != 1 {
            return Err(Error::Unsupported("vorbis floor type"));
        }
        floors.push(Floor1::read(
            &mut bits,
            codebooks.len(),
            max_metadata_bytes,
        )?);
    }
    let residue_count = bits.read(6)? as usize + 1;
    let mut residues = Vec::new();
    residues
        .try_reserve_exact(residue_count)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..residue_count {
        residues.push(Residue::read(&mut bits, codebooks.len())?);
    }
    let mapping_count = bits.read(6)? as usize + 1;
    let mut mappings = Vec::new();
    mappings
        .try_reserve_exact(mapping_count)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    let channel_bits = ilog_u32(u32::from(channels.saturating_sub(1)));
    for _ in 0..mapping_count {
        mappings.push(parse_mapping(
            &mut bits,
            channels,
            channel_bits,
            floor_count,
            residue_count,
        )?);
    }
    let mode_count = bits.read(6)? as usize + 1;
    let mut modes = Vec::new();
    modes
        .try_reserve_exact(mode_count)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..mode_count {
        let block = bits.boolean()?;
        if bits.read(16)? != 0 || bits.read(16)? != 0 {
            return Err(invalid_setup(&bits));
        }
        let mapping = bits.read(8)? as usize;
        if mapping >= mapping_count {
            return Err(invalid_setup(&bits));
        }
        modes.push(Mode { block, mapping });
    }
    if !bits.boolean()? {
        return Err(invalid_setup(&bits));
    }
    Ok(Setup {
        codebooks,
        floors,
        residues,
        mappings,
        modes,
    })
}

fn parse_mapping(
    bits: &mut BitReader<'_>,
    channels: u16,
    channel_bits: usize,
    floor_count: usize,
    residue_count: usize,
) -> Result<Mapping> {
    if bits.read(16)? != 0 {
        return Err(invalid_setup(bits));
    }
    let submaps = if bits.boolean()? {
        bits.read(4)? as usize + 1
    } else {
        1
    };
    let mut coupling = Vec::new();
    if bits.boolean()? {
        let count = bits.read(8)? as usize + 1;
        coupling
            .try_reserve_exact(count)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        for _ in 0..count {
            let magnitude = bits.read(channel_bits)? as usize;
            let angle = bits.read(channel_bits)? as usize;
            if magnitude == angle
                || magnitude >= usize::from(channels)
                || angle >= usize::from(channels)
            {
                return Err(invalid_setup(bits));
            }
            coupling.push((magnitude, angle));
        }
    }
    if bits.read(2)? != 0 {
        return Err(invalid_setup(bits));
    }
    let mux = if submaps > 1 {
        let mut values = Vec::new();
        values
            .try_reserve_exact(usize::from(channels))
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        for _ in 0..channels {
            let value = bits.read(4)? as usize;
            if value >= submaps {
                return Err(invalid_setup(bits));
            }
            values.push(value);
        }
        values
    } else {
        vec![0; usize::from(channels)]
    };
    let mut floors = Vec::new();
    let mut residues = Vec::new();
    floors
        .try_reserve_exact(submaps)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    residues
        .try_reserve_exact(submaps)
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    for _ in 0..submaps {
        if bits.read(8)? != 0 {
            return Err(invalid_setup(bits));
        }
        let floor = bits.read(8)? as usize;
        let residue = bits.read(8)? as usize;
        if floor >= floor_count || residue >= residue_count {
            return Err(invalid_setup(bits));
        }
        floors.push(floor);
        residues.push(residue);
    }
    Ok(Mapping {
        mux,
        coupling,
        floors,
        residues,
    })
}

fn ilog_u32(value: u32) -> usize {
    (u32::BITS - value.leading_zeros()) as usize
}

fn invalid_setup(bits: &BitReader<'_>) -> Error {
    Error::Invalid {
        what: "vorbis setup header",
        offset: bits.offset(),
    }
}

mod bitreader;
mod codebook;
mod dsp;
mod floor;
mod residue;

#[cfg(test)]
mod red_first_tests {
    use super::{VorbisDecoder, apply_floor, ilog_u32, inverse_couple};
    use vynamp_decode_core::{CodecId, GaplessKind, Options, Track};

    fn fixture_track() -> Track {
        let data = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/modern/vorbis/in.ogg"
        ));
        let mut at = 0usize;
        let mut pending = Vec::new();
        let mut headers = Vec::new();
        while headers.len() < 3 {
            let page_end = at + 27;
            let page = &data[at..page_end];
            let segment_count = usize::from(page[26]);
            let lace_end = page_end + segment_count;
            let laces = &data[page_end..lace_end];
            let mut body_at = lace_end;
            for &lace in laces {
                let end = body_at + usize::from(lace);
                pending.extend_from_slice(&data[body_at..end]);
                body_at = end;
                if lace < 255 {
                    headers.push(std::mem::take(&mut pending));
                    if headers.len() == 3 {
                        break;
                    }
                }
            }
            at = body_at;
        }
        let mut private = Vec::new();
        for header in headers {
            private.extend_from_slice(&(header.len() as u32).to_le_bytes());
            private.extend_from_slice(&header);
        }
        Track {
            id: 1,
            codec: CodecId::Vorbis,
            sample_rate: 48_000,
            channels: 2,
            channel_mask: 0,
            timeline_origin: 0,
            frames: Some(48_000),
            delay: 0,
            padding: 0,
            gapless: GaplessKind::Exact,
            codec_private: private,
        }
    }

    fn first_audio_packet() -> Vec<u8> {
        audio_packet(0)
    }

    fn audio_packet(wanted: usize) -> Vec<u8> {
        let data = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/modern/vorbis/in.ogg"
        ));
        let mut at = 0usize;
        let mut pending = Vec::new();
        let mut headers = 0usize;
        let mut audio_packets = 0usize;
        while at < data.len() {
            assert_eq!(data.get(at..at + 4), Some(&b"OggS"[..]));
            let header_end = at + 27;
            let segment_count = usize::from(data[at + 26]);
            let lace_end = header_end + segment_count;
            let laces = &data[header_end..lace_end];
            let mut body_at = lace_end;
            for &lace in laces {
                let end = body_at + usize::from(lace);
                pending.extend_from_slice(&data[body_at..end]);
                body_at = end;
                if lace < 255 {
                    if headers < 3 {
                        headers += 1;
                        pending.clear();
                    } else if audio_packets == wanted {
                        return pending;
                    } else {
                        audio_packets += 1;
                        pending.clear();
                    }
                }
            }
            at = body_at;
        }
        panic!("fixture has no requested Vorbis audio packet");
    }

    #[test]
    fn setup_fixture_is_accepted_and_decoder_is_ready() {
        let decoder = VorbisDecoder::new(&fixture_track(), &Options::default());
        assert!(
            decoder.is_ok(),
            "fixture setup must produce a usable decoder"
        );
    }

    #[test]
    fn first_real_audio_packet_produces_non_empty_pcm() {
        let mut decoder = VorbisDecoder::new(&fixture_track(), &Options::default()).unwrap();
        let packet = vynamp_decode_core::Packet {
            track: 1,
            data: first_audio_packet(),
            frames: 128,
            ..Default::default()
        };
        let mut output = vynamp_decode_core::AudioBuffer::new();

        vynamp_decode_core::Decoder::decode(&mut decoder, &packet, &mut output)
            .expect("first real Vorbis packet must decode");

        assert_eq!(output.format(), vynamp_decode_core::SampleFormat::F32);
        assert!(output.frames() > 0, "packet must produce PCM frames");
        assert!((0..output.channels()).any(|channel| {
            output
                .plane_f32(usize::from(channel))
                .is_some_and(|samples| samples.iter().any(|sample| sample.abs() > 1.0e-6))
        }));
    }

    #[test]
    fn first_real_audio_packet_with_zero_frames_stores_state_without_output() {
        let mut decoder = VorbisDecoder::new(&fixture_track(), &Options::default()).unwrap();
        let packet = vynamp_decode_core::Packet {
            track: 1,
            data: first_audio_packet(),
            frames: 0,
            ..Default::default()
        };
        let mut output = vynamp_decode_core::AudioBuffer::new();

        vynamp_decode_core::Decoder::decode(&mut decoder, &packet, &mut output)
            .expect("first real Vorbis packet must decode");

        assert_eq!(output.frames(), 0);
        assert!(
            decoder.previous.as_ref().is_some_and(|planes| {
                planes.iter().flatten().any(|sample| sample.abs() > 1.0e-6)
            })
        );
        assert!(decoder.previous_block_size.is_some());
    }

    #[test]
    fn inverted_channel_coupling_does_not_panic() {
        let mut decoder = VorbisDecoder::new(&fixture_track(), &Options::default()).unwrap();
        let packet = vynamp_decode_core::Packet {
            track: 1,
            data: first_audio_packet(),
            frames: 128,
            ..Default::default()
        };
        let mut bits = crate::bitreader::BitReader::new(&packet.data);
        assert!(!bits.boolean().unwrap());
        let mode_index = bits
            .read(ilog_u32(decoder.modes.len().saturating_sub(1) as u32))
            .unwrap() as usize;
        let mapping_index = decoder.modes[mode_index].mapping;
        decoder.mappings[mapping_index].coupling = vec![(1, 0)];
        let mut output = vynamp_decode_core::AudioBuffer::new();

        vynamp_decode_core::Decoder::decode(&mut decoder, &packet, &mut output)
            .expect("valid inverted channel coupling must decode");
        assert!(output.frames() > 0);
    }

    #[test]
    fn first_real_audio_packet_reports_pipeline_amplitude() {
        let mut decoder = VorbisDecoder::new(&fixture_track(), &Options::default()).unwrap();
        let packet = vynamp_decode_core::Packet {
            track: 1,
            data: first_audio_packet(),
            frames: 128,
            ..Default::default()
        };
        let mut bits = crate::bitreader::BitReader::new(&packet.data);
        assert!(!bits.boolean().unwrap());
        let mode_index = bits
            .read(ilog_u32(decoder.modes.len().saturating_sub(1) as u32))
            .unwrap();
        let (block, mapping_index) = {
            let mode = decoder.modes.get(mode_index as usize).unwrap();
            (mode.block, mode.mapping)
        };
        let n = decoder.block_sizes[usize::from(block)];
        if block {
            bits.boolean().unwrap();
            bits.boolean().unwrap();
        }
        let mapping = decoder.mappings.get(mapping_index).unwrap();
        let mux = mapping.mux.clone();
        let coupling = mapping.coupling.clone();
        let floors = mapping.floors.clone();
        let residues = mapping.residues.clone();
        let channels = usize::from(decoder.channels);
        let mut curves = Vec::new();
        let mut used = Vec::new();
        let mut nonzero = vec![false; channels];
        for channel in 0..channels {
            let floor_index = floors[mux[channel]];
            let floor = decoder.floors.get_mut(floor_index).unwrap();
            floor.read_channel(&mut bits, &decoder.codebooks).unwrap();
            let mut curve = vec![0.0; n / 2];
            let is_used = !floor.is_unused();
            if is_used {
                floor.synthesize(n / 2, &mut curve);
                nonzero[channel] = true;
            }
            curves.push(curve);
            used.push(is_used);
        }
        let mut spectrum = vec![vec![0.0; n / 2]; channels];
        for (submap, &residue_index) in residues.iter().enumerate().take(floors.len()) {
            let residue = decoder.residues.get(residue_index).unwrap();
            let active: Vec<_> = mux
                .iter()
                .zip(&nonzero)
                .map(|(&submap_index, &is_nonzero)| submap_index == submap && is_nonzero)
                .collect();
            residue
                .decode(&mut bits, n / 2, &decoder.codebooks, &mut spectrum, &active)
                .unwrap();
        }
        let peak = |planes: &[Vec<f32>]| {
            planes
                .iter()
                .flatten()
                .map(|sample| sample.abs())
                .fold(0.0, f32::max)
        };
        let residue_peak = peak(&spectrum);
        for &(magnitude, angle) in &coupling {
            let (magnitude_samples, angle_samples) = if magnitude < angle {
                let (lower, upper) = spectrum.split_at_mut(angle);
                (&mut lower[magnitude], &mut upper[0])
            } else {
                let (lower, upper) = spectrum.split_at_mut(magnitude);
                (&mut upper[0], &mut lower[angle])
            };
            for (magnitude_sample, angle_sample) in magnitude_samples.iter_mut().zip(angle_samples)
            {
                (*magnitude_sample, *angle_sample) =
                    inverse_couple(*magnitude_sample, *angle_sample);
            }
        }
        let coupled_peak = peak(&spectrum);
        apply_floor(&mut spectrum, &curves, &used);
        let floor_peak = peak(&curves);
        let post_floor_peak = peak(&spectrum);
        let mut pcm = Vec::new();
        for spectrum_channel in &spectrum {
            let mut values = vec![0.0; n];
            crate::dsp::imdct(spectrum_channel, &mut values);
            pcm.push(values);
        }
        let pcm_peak = peak(&pcm);
        eprintln!(
            "n={n}, residue_peak={residue_peak:.6}, coupled_peak={coupled_peak:.6}, \
             floor_peak={floor_peak:.6}, post_floor_peak={post_floor_peak:.6}, pcm_peak={pcm_peak:.6}"
        );
        assert!(
            pcm_peak > 0.1,
            "PCM amplitude lost by IMDCT or earlier stage"
        );
    }

    #[test]
    fn imdct_matches_the_vorbis_definition_without_extra_scaling() {
        let mut output = [0.0f32; 8];
        crate::dsp::imdct(&[1.0, 0.0, 0.0, 0.0], &mut output);
        let expected = [
            0.55557024,
            0.19509032,
            -0.19509032,
            -0.55557024,
            -0.8314696,
            -0.98078525,
            -0.98078525,
            -0.8314696,
        ];
        for (actual, expected) in output.iter().zip(expected) {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn second_real_audio_packet_preserves_nonzero_overlap_state() {
        let mut decoder = VorbisDecoder::new(&fixture_track(), &Options::default()).unwrap();
        let mut output = vynamp_decode_core::AudioBuffer::new();
        for packet_index in 0..=1 {
            let packet = vynamp_decode_core::Packet {
                track: 1,
                data: audio_packet(packet_index),
                frames: 128,
                ..Default::default()
            };
            vynamp_decode_core::Decoder::decode(&mut decoder, &packet, &mut output)
                .expect("real Vorbis packet must decode");
        }

        assert!(
            decoder.previous.as_ref().is_some_and(|planes| {
                planes.iter().flatten().any(|sample| sample.abs() > 1.0e-6)
            })
        );
    }
}

#[cfg(test)]
mod coupling_tests {
    use super::inverse_couple;

    #[test]
    fn inverse_coupling_handles_all_sign_quadrants() {
        assert_eq!(inverse_couple(2.0, 3.0), (2.0, -1.0));
        assert_eq!(inverse_couple(2.0, -3.0), (-1.0, 2.0));
        assert_eq!(inverse_couple(-2.0, 3.0), (-2.0, 1.0));
        assert_eq!(inverse_couple(-2.0, -3.0), (1.0, -2.0));
    }
}

#[cfg(test)]
mod floor_application_tests {
    use super::{apply_floor, inverse_couple};

    #[test]
    fn unused_floor_preserves_residue_on_coupled_channel() {
        let (magnitude, angle) = inverse_couple(2.0, -1.0);
        let mut spectrum = vec![vec![magnitude], vec![angle]];
        let curves = vec![vec![0.5], vec![0.0]];
        let used = [true, false];

        apply_floor(&mut spectrum, &curves, &used);

        assert_eq!(spectrum, vec![vec![0.5], vec![2.0]]);
    }
}
