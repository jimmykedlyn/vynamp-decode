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

#[expect(
    dead_code,
    reason = "The setup mapping is retained for the pending Vorbis packet path."
)]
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
#[expect(
    dead_code,
    reason = "The parsed setup is consumed by the packet decoder in the next unit."
)]
pub struct VorbisDecoder {
    block_sizes: [usize; 2],
    modes: Vec<Mode>,
    codebooks: Vec<Codebook>,
    floors: Vec<Floor1>,
    residues: Vec<Residue>,
    mappings: Vec<Mapping>,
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
            modes: setup.modes,
            codebooks: setup.codebooks,
            floors: setup.floors,
            residues: setup.residues,
            mappings: setup.mappings,
        })
    }
}

impl Decoder for VorbisDecoder {
    fn decode(&mut self, _packet: &Packet, _out: &mut AudioBuffer) -> Result<()> {
        Err(Error::Unsupported("vorbis audio packet decoding"))
    }

    fn reset(&mut self) {}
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
    use super::VorbisDecoder;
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
            frames: Some(48_000),
            delay: 0,
            padding: 0,
            gapless: GaplessKind::Exact,
            codec_private: private,
        }
    }

    #[test]
    fn setup_fixture_is_accepted_and_decoder_is_ready() {
        let decoder = VorbisDecoder::new(&fixture_track(), &Options::default());
        assert!(
            decoder.is_ok(),
            "fixture setup must produce a usable decoder"
        );
    }
}
