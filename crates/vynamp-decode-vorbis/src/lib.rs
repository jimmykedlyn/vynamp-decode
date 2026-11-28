//! Vorbis I audio packet decoder.
#![warn(missing_docs)]

use vynamp_decode_core::{
    AudioBuffer, CodecId, Decoder, Error, LimitKind, Options, Packet, Result, SampleFormat, Track,
};

/// Decoder for Vorbis I streams.
pub struct VorbisDecoder {
    channels: u16,
}

impl VorbisDecoder {
    /// Creates a decoder from a track's packed Vorbis headers.
    pub fn new(track: &Track, options: &Options) -> Result<Self> {
        if track.codec != CodecId::Vorbis {
            return Err(Error::Unsupported("vorbis codec"));
        }
        if track.codec_private.len() < 4 {
            return Err(Error::Invalid {
                what: "vorbis headers",
                offset: 0,
            });
        }
        let mut at = 0usize;
        let mut headers = Vec::with_capacity(3);
        for _ in 0..3 {
            let end = at.checked_add(4).ok_or(Error::Limit(LimitKind::Metadata))?;
            let len = track.codec_private.get(at..end).ok_or(Error::Invalid {
                what: "vorbis headers",
                offset: at as u64,
            })?;
            let len = u32::from_le_bytes([len[0], len[1], len[2], len[3]]) as usize;
            at = end;
            let end = at
                .checked_add(len)
                .ok_or(Error::Limit(LimitKind::Metadata))?;
            if end > track.codec_private.len()
                || end as u64 > u64::from(options.limits.max_metadata_bytes)
            {
                return Err(Error::Invalid {
                    what: "vorbis headers",
                    offset: at as u64,
                });
            }
            headers.push(&track.codec_private[at..end]);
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
        let identification = headers[0];
        if identification.len() < 30
            || identification[11] != track.channels as u8
            || u32::from_le_bytes(identification[12..16].try_into().map_err(|_| {
                Error::Invalid {
                    what: "vorbis identification header",
                    offset: 0,
                }
            })?) != track.sample_rate
        {
            return Err(Error::Invalid {
                what: "vorbis identification header",
                offset: 0,
            });
        }
        options.limits.check_channels(track.channels)?;
        options.limits.check_sample_rate(track.sample_rate)?;
        Err(Error::Unsupported("vorbis decoder"))
    }
}

impl Decoder for VorbisDecoder {
    fn decode(&mut self, _packet: &Packet, out: &mut AudioBuffer) -> Result<()> {
        out.reset(SampleFormat::F32, self.channels, 0)
    }

    fn reset(&mut self) {}
}
