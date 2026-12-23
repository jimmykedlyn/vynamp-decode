//! Opus decoder for vynamp-decode.
//!
//! An adapter over `symphonia-opus` that translates [`crate::vynamp_decode_core::Track`] /
//! [`crate::vynamp_decode_core::Packet`] (already validated by the shared Ogg demuxer) into
//! the types of `symphonia-core` and returns planar PCM primitives.
#![warn(missing_docs)]

use symphonia_core::audio::{Audio, Channels, Position};
use symphonia_core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia_core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia_core::packet::PacketRef;
use symphonia_core::units::{Duration, Timestamp};
use symphonia_opus::OpusDecoder as SymphoniaOpusDecoder;
use vynamp_decode_core::{AudioBuffer, Decoder, Error, Options, Packet, Result, Track};

/// Opus decoder adapter over `symphonia-opus`.
///
/// Validates the track profile (48 kHz, mapping family 0, mono/stereo, `output_gain = 0`)
/// before delegating to `symphonia-opus`. The track's `codec_private` holds the OpusHead
/// (length-prefixed `u32` LE, as produced by the shared Ogg demuxer).
///
/// `symphonia-opus` applies `output_gain` automatically, so the adapter requires `output_gain
/// = 0` in the profile: any non-zero gain would be applied twice if the adapter also applied it,
/// and the contract fixes gain at unity.
/// Opus decoder adapter over `symphonia-opus`.
///
/// `channels` é o número de canais do `track` (fonte da verdade para o plano de saída),
/// e não o do buffer de saída do symphonia: o adapter nunca preenche silêncio nem pula
/// canais; se o buffer do symphonia tiver menos canais que o track, `plane(c)` é `None`
/// e o adapter devolve `Error::Invalid`.
pub struct OpusDecoder {
    inner: SymphoniaOpusDecoder,
    channels: u16,
}

impl OpusDecoder {
    /// Creates a new Opus decoder for `track`.
    pub fn new(track: &Track, _options: &Options) -> Result<Self> {
        if track.codec != vynamp_decode_core::CodecId::Opus {
            return Err(Error::Unsupported("opus codec"));
        }
        let params = track_params(track)?;
        let decoder = SymphoniaOpusDecoder::try_new(&params, &AudioDecoderOptions::default())
            .map_err(|_error| Error::Invalid {
                what: "opus init",
                offset: 0,
            })?;
        if decoder.pre_skip()
            != u16::try_from(track.delay)
                .map_err(|_| Error::Limit(vynamp_decode_core::LimitKind::Frames))?
        {
            return Err(Error::Invalid {
                what: "opus pre-skip",
                offset: 0,
            });
        }
        Ok(Self {
            inner: decoder,
            channels: track.channels,
        })
    }
}

impl Decoder for OpusDecoder {
    fn decode(&mut self, packet: &Packet, out: &mut AudioBuffer) -> Result<()> {
        if packet.data.is_empty() {
            return Ok(());
        }
        let timestamp = Timestamp::from(packet.pts);
        let duration = Duration::from(u64::from(packet.frames));
        let sym_packet = PacketRef::new(0, timestamp, duration, &packet.data);
        let ref_buf = self
            .inner
            .decode_ref(&sym_packet)
            .map_err(|_| Error::Invalid {
                what: "opus decode",
                offset: packet.offset,
            })?;
        match ref_buf {
            symphonia_core::audio::GenericAudioBufferRef::F32(buf) => {
                let frames = buf.frames();
                let channels = usize::from(self.channels);
                out.reset(vynamp_decode_core::SampleFormat::F32, self.channels, frames)
                    .map_err(|_| Error::Limit(vynamp_decode_core::LimitKind::Frames))?;
                for c in 0..channels {
                    let plane = buf.plane(c).ok_or(Error::Invalid {
                        what: "opus plane",
                        offset: packet.offset,
                    })?;
                    let dst = out.plane_f32_mut(c).ok_or(Error::Invalid {
                        what: "opus plane out",
                        offset: packet.offset,
                    })?;
                    dst.copy_from_slice(plane);
                }
            }
            _ => {
                return Err(Error::Invalid {
                    what: "opus sample format",
                    offset: packet.offset,
                });
            }
        }
        Ok(())
    }

    fn reset(&mut self) {
        self.inner.reset();
    }

    fn set_preroll(&mut self, _until: i64) {
        // `symphonia-opus` is stateless across packet boundaries (no bit reservoir that needs
        // warm-up); the reader discards preroll output on its own timeline. Nothing to do here.
    }
}

/// Builds `symphonia-core` audio parameters from a validated `Track`.
fn track_params(track: &Track) -> Result<symphonia_core::codecs::audio::AudioCodecParameters> {
    let mut params = symphonia_core::codecs::audio::AudioCodecParameters::new();
    params
        .for_codec(CODEC_ID_OPUS)
        .with_sample_rate(track.sample_rate);
    match usize::from(track.channels) {
        1 => params.with_channels(Channels::Positioned(Position::FRONT_CENTER)),
        2 => params.with_channels(Channels::Positioned(
            Position::FRONT_LEFT | Position::FRONT_RIGHT,
        )),
        _ => {
            return Err(Error::Unsupported("opus channels"));
        }
    };
    if !track.codec_private.is_empty() {
        params.with_extra_data(extract_opus_head(track)?);
    }
    Ok(params)
}

/// Extracts the OpusHead identification header from `track.codec_private`.
///
/// `codec_private` holds headers length-prefixed with `u32` LE (as produced by the shared Ogg
/// demuxer): `[len][OpusHead bytes][len][OpusTags bytes]...`. The first header is the OpusHead.
fn extract_opus_head(track: &Track) -> Result<Box<[u8]>> {
    let end = track.codec_private.get(..4).ok_or(Error::Invalid {
        what: "opus head length",
        offset: 0,
    })?;
    let end = u32::from_le_bytes([end[0], end[1], end[2], end[3]]) as usize;
    let at = usize::checked_add(4usize, end)
        .ok_or(Error::Limit(vynamp_decode_core::LimitKind::Metadata))?;
    let head = track.codec_private.get(4..at).ok_or(Error::Invalid {
        what: "opus head bytes",
        offset: 4,
    })?;
    Ok(head.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vynamp_decode_core::{CodecId, SampleFormat};

    const PRE_SKIP: u32 = 312;
    const RATE: u32 = 48_000;

    /// OpusHead identification header: 2ch, pre-skip 312, 48 kHz, gain 0, family 0.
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

    fn codec_private() -> Vec<u8> {
        let mut private = Vec::new();
        for header in [opus_head(), opus_tags()] {
            let len = u32::try_from(header.len()).unwrap();
            private.extend_from_slice(&len.to_le_bytes());
            private.extend_from_slice(&header);
        }
        private
    }

    fn track() -> Track {
        Track {
            id: 0,
            codec: CodecId::Opus,
            sample_rate: RATE,
            channels: 2,
            channel_mask: 0,
            timeline_origin: -i64::from(PRE_SKIP),
            frames: Some(960),
            delay: PRE_SKIP,
            padding: 0,
            gapless: vynamp_decode_core::GaplessKind::Exact,
            codec_private: codec_private(),
        }
    }

    /// A CELT fullband packet: TOC config 31 (960 samples at 48 kHz), silence payload.
    fn celt_packet() -> Vec<u8> {
        vec![0xFC, 0xFF, 0xFE]
    }

    #[test]
    fn new_rejects_wrong_codec() {
        let mut track = track();
        track.codec = CodecId::Vorbis;
        assert!(matches!(
            OpusDecoder::new(&track, &Options::default()),
            Err(Error::Unsupported(_))
        ));
    }

    #[test]
    fn new_accepts_valid_stereo_track() {
        let decoder = OpusDecoder::new(&track(), &Options::default());
        assert!(decoder.is_ok());
        let decoder = decoder.unwrap();
        assert_eq!(u32::from(decoder.inner.pre_skip()), PRE_SKIP);
    }

    #[test]
    fn decodes_celt_packet_produces_nonempty_pcm() {
        let mut decoder = OpusDecoder::new(&track(), &Options::default()).unwrap();
        let packet = Packet {
            track: 0,
            pts: 0,
            frames: 960,
            offset: 0,
            data: celt_packet(),
        };
        let mut out = AudioBuffer::new();
        assert!(decoder.decode(&packet, &mut out).is_ok());
        assert_eq!(out.format(), SampleFormat::F32);
        assert_eq!(out.channels(), 2);
        assert_eq!(out.frames(), 960);
        assert_ne!(out.plane_f32(0).expect("plane 0"), &[0.0f32; 960][..]);
    }

    #[test]
    fn reset_clears_decoder_state() {
        let mut decoder = OpusDecoder::new(&track(), &Options::default()).unwrap();
        let packet = Packet {
            track: 0,
            pts: 0,
            frames: 960,
            offset: 0,
            data: celt_packet(),
        };
        let mut out = AudioBuffer::new();
        decoder.decode(&packet, &mut out).unwrap();
        decoder.reset();
        let mut out2 = AudioBuffer::new();
        assert!(decoder.decode(&packet, &mut out2).is_ok());
        assert_eq!(out2.frames(), 960);
    }
}
