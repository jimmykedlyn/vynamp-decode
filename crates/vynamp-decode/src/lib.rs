//! vynamp-decode: dependency-free audio decoding behind a single facade.
//!
//! [`open`] / [`open_path`] probe the container, build a decoder for the first
//! track and return a [`Reader`] that yields gapless (delay/padding trimmed)
//! audio.
#![warn(missing_docs)]

mod reader;

pub use reader::Reader;
pub use vynamp_decode_core::*;

/// Descriptor of the Ogg container.
#[cfg(feature = "ogg")]
pub static OGG: ContainerDescriptor = ContainerDescriptor {
    name: "ogg",
    extensions: &["ogg", "oga"],
    probe: vynamp_decode_ogg::probe_ogg,
    verification: Verification::Oracle,
    open: |src, opts| Ok(Box::new(vynamp_decode_ogg::open_ogg(src, opts)?)),
};

/// Descriptor of the RIFF/WAVE, RF64, BW64 and Wave64 container.
#[cfg(feature = "riff")]
pub static RIFF: ContainerDescriptor = ContainerDescriptor {
    name: "riff",
    extensions: &["wav", "wave", "w64", "rf64", "bw64"],
    probe: vynamp_decode_riff::probe_riff,
    verification: Verification::Oracle,
    open: |src, opts| Ok(Box::new(vynamp_decode_riff::open_riff(src, opts)?)),
};

/// Descriptor of the AIFF and AIFF-C container.
#[cfg(feature = "aiff")]
pub static AIFF: ContainerDescriptor = ContainerDescriptor {
    name: "aiff",
    extensions: &["aif", "aiff", "aifc"],
    probe: vynamp_decode_aiff::probe_aiff,
    verification: Verification::Oracle,
    open: |src, opts| Ok(Box::new(vynamp_decode_aiff::open_aiff(src, opts)?)),
};

/// Descriptor of the native FLAC container.
#[cfg(feature = "flac")]
pub static FLAC: ContainerDescriptor = ContainerDescriptor {
    name: "flac",
    extensions: &["flac", "fla"],
    probe: vynamp_decode_flac::probe_flac,
    verification: Verification::Conformance,
    open: |src, opts| Ok(Box::new(vynamp_decode_flac::open_flac(src, opts)?)),
};

/// Descriptor of the MPEG audio elementary stream container: `.mp1`, `.mp2` and `.mp3` files,
/// with or without ID3v2/ID3v1/APEv2 tags and a Xing/Info/LAME or VBRI header.
#[cfg(feature = "mpa")]
pub static MPA: ContainerDescriptor = ContainerDescriptor {
    name: "mpa",
    extensions: &["mp3", "mp2", "mp1", "mpa"],
    probe: vynamp_decode_mpa::probe_mpa,
    verification: Verification::Oracle,
    open: |src, opts| Ok(Box::new(vynamp_decode_mpa::open_mpa(src, opts)?)),
};

/// Descriptor of the Vorbis I codec.
#[cfg(feature = "vorbis")]
pub static VORBIS_CODEC: CodecDescriptor = CodecDescriptor {
    name: "vorbis",
    verification: Verification::Oracle,
    supports: |id| matches!(id, CodecId::Vorbis),
    make: |track, opts| {
        Ok(Box::new(vynamp_decode_vorbis::VorbisDecoder::new(
            track, opts,
        )?))
    },
};

/// Descriptor of the Opus codec.
///
/// `symphonia-opus` (MPL-2.0) is an exception to ADR-011, delimited to the Opus decoder
/// by ADR-029. The supported profile is 48 kHz, mapping family 0, mono/stereo,
/// `output_gain = 0`, TOC configs 28–31; anything outside it is `Unsupported` before PCM
/// is emitted (DECODE-AC-59).
#[cfg(feature = "opus")]
pub static OPUS_CODEC: CodecDescriptor = CodecDescriptor {
    name: "opus",
    verification: Verification::Oracle,
    supports: |id| matches!(id, CodecId::Opus),
    make: |track, opts| Ok(Box::new(vynamp_decode_opus::OpusDecoder::new(track, opts)?)),
};

/// Descriptor of the raw PCM codec.
#[cfg(feature = "pcm")]
pub static PCM: CodecDescriptor = CodecDescriptor {
    name: "pcm",
    verification: Verification::Oracle,
    supports: |id| matches!(id, CodecId::Pcm(_)),
    make: |track, _| Ok(Box::new(vynamp_decode_pcm::PcmDecoder::new(track)?)),
};

/// Descriptor of the FLAC codec.
#[cfg(feature = "flac")]
pub static FLAC_CODEC: CodecDescriptor = CodecDescriptor {
    name: "flac",
    verification: Verification::Conformance,
    supports: |id| matches!(id, CodecId::Flac),
    make: |track, opts| {
        Ok(Box::new(vynamp_decode_flac::FlacDecoder::with_options(
            track, opts,
        )?))
    },
};

/// Descriptor of the MPEG audio codec for Layers II and III of MPEG-1, MPEG-2 and MPEG-2.5.
///
/// Verified against FFmpeg's floating point decoders (`mp2float`, `mp3float`) under the ISO/IEC
/// 11172-4 full accuracy criterion (RMS error below 2^-15 / sqrt(12), maximum error at most
/// 2^-14) on the oracle corpus; the ISO conformance streams are not redistributable, hence
/// `Oracle` rather than `Conformance`.
#[cfg(feature = "mp3")]
pub static MPEG_AUDIO_CODEC: CodecDescriptor = CodecDescriptor {
    name: "mpeg-audio",
    verification: Verification::Oracle,
    supports: |id| matches!(id, CodecId::Mp2 | CodecId::Mp3),
    make: |track, opts| Ok(Box::new(vynamp_decode_mp3::MpegDecoder::new(track, opts)?)),
};

/// Descriptor of the MPEG audio codec for Layer I.
///
/// `Experimental`: FFmpeg has no Layer I encoder, so there is no real-world Layer I file and no
/// third-party oracle; the decoder is tested with hand-assembled frames against an independent
/// reference chain only.
#[cfg(feature = "mp3")]
pub static MPEG_AUDIO_LAYER1_CODEC: CodecDescriptor = CodecDescriptor {
    name: "mpeg-audio-layer1",
    verification: Verification::Experimental,
    supports: |id| matches!(id, CodecId::Mp1),
    make: |track, opts| Ok(Box::new(vynamp_decode_mp3::MpegDecoder::new(track, opts)?)),
};

/// Descriptor of the MP4 / ISO base media file format container (`.m4a`, `.m4b`, `.mp4`),
/// with one ALAC audio track and its chapters.
///
/// Verified bit-exact against the PCM that FFmpeg encoded, hence `Oracle`.
#[cfg(feature = "mp4")]
pub static MP4: ContainerDescriptor = ContainerDescriptor {
    name: "mp4",
    extensions: &["m4a", "m4b", "mp4"],
    probe: vynamp_decode_mp4::probe_mp4,
    verification: Verification::Oracle,
    open: |src, opts| Ok(Box::new(vynamp_decode_mp4::open_mp4(src, opts)?)),
};

/// Descriptor of the ALAC (Apple Lossless) codec, 16 and 24 bits, mono and stereo.
///
/// Verified bit-exact against the PCM that FFmpeg encoded, hence `Oracle`.
#[cfg(feature = "alac")]
pub static ALAC_CODEC: CodecDescriptor = CodecDescriptor {
    name: "alac",
    verification: Verification::Oracle,
    supports: |id| matches!(id, CodecId::Alac),
    make: |track, opts| Ok(Box::new(vynamp_decode_alac::AlacDecoder::new(track, opts)?)),
};

/// Registry containing every container and codec enabled by features.
pub fn default_registry() -> Registry {
    #[allow(unused_mut)]
    let mut reg = Registry::new();
    #[cfg(feature = "ogg")]
    reg.add_container(&OGG);
    #[cfg(feature = "riff")]
    reg.add_container(&RIFF);
    #[cfg(feature = "aiff")]
    reg.add_container(&AIFF);
    #[cfg(feature = "flac")]
    reg.add_container(&FLAC);
    #[cfg(feature = "mpa")]
    reg.add_container(&MPA);
    #[cfg(feature = "mp4")]
    reg.add_container(&MP4);
    #[cfg(feature = "vorbis")]
    reg.add_codec(&VORBIS_CODEC);
    #[cfg(feature = "pcm")]
    reg.add_codec(&PCM);
    #[cfg(feature = "flac")]
    reg.add_codec(&FLAC_CODEC);
    #[cfg(feature = "mp3")]
    reg.add_codec(&MPEG_AUDIO_CODEC);
    #[cfg(feature = "mp3")]
    reg.add_codec(&MPEG_AUDIO_LAYER1_CODEC);
    #[cfg(feature = "alac")]
    reg.add_codec(&ALAC_CODEC);
    #[cfg(feature = "opus")]
    reg.add_codec(&OPUS_CODEC);
    reg
}

/// Opens `src` with the [default registry](default_registry).
pub fn open(src: Box<dyn Source>, opts: Options) -> Result<Reader> {
    Reader::open_with(&default_registry(), src, opts, None)
}

/// Opens the file at `path`, using its extension as a probe hint.
pub fn open_path(path: &std::path::Path, opts: Options) -> Result<Reader> {
    let src = FileSource::open(path)?;
    let ext = path.extension().and_then(|e| e.to_str());
    Reader::open_with(&default_registry(), Box::new(src), opts, ext)
}
