use crate::bitreader::{BitReader, ilog};
use vynamp_decode_core::{Error, LimitKind, Result};

pub(crate) struct Codebook {
    dimensions: usize,
    vectors: Option<Vec<f32>>,
    entries: Vec<(u32, u8, usize)>,
}

impl Codebook {
    pub(crate) fn read(bits: &mut BitReader<'_>, max_metadata_bytes: usize) -> Result<Self> {
        if bits.read(24)? != 0x56_43_42 {
            return Err(Error::Invalid {
                what: "vorbis codebook",
                offset: bits.offset(),
            });
        }
        let dimensions =
            usize::try_from(bits.read(16)?).map_err(|_| Error::Limit(LimitKind::Metadata))?;
        let entries =
            usize::try_from(bits.read(24)?).map_err(|_| Error::Limit(LimitKind::Metadata))?;
        if dimensions == 0 || entries == 0 || dimensions > 256 || entries > 1 << 20 {
            return Err(Error::Invalid {
                what: "vorbis codebook",
                offset: bits.offset(),
            });
        }
        if entries
            .checked_mul(dimensions)
            .is_none_or(|count| count > max_metadata_bytes / std::mem::size_of::<f32>())
        {
            return Err(Error::Limit(LimitKind::Metadata));
        }
        let ordered = bits.boolean()?;
        let mut lengths = Vec::new();
        lengths
            .try_reserve_exact(entries)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        if ordered {
            let mut current = 0usize;
            let mut length =
                usize::try_from(bits.read(5)?).map_err(|_| Error::Limit(LimitKind::Metadata))? + 1;
            while current < entries {
                if length > 32 {
                    return Err(Error::Invalid {
                        what: "vorbis codebook length",
                        offset: bits.offset(),
                    });
                }
                let width = ilog((entries - current) as u32);
                let count = usize::try_from(bits.read(width)?)
                    .map_err(|_| Error::Limit(LimitKind::Metadata))?;
                if count == 0 || count > entries - current {
                    return Err(Error::Invalid {
                        what: "vorbis codebook length",
                        offset: bits.offset(),
                    });
                }
                lengths.extend(std::iter::repeat_n(length as u8, count));
                current += count;
                length += 1;
            }
        } else {
            let sparse = bits.boolean()?;
            for _ in 0..entries {
                if sparse && !bits.boolean()? {
                    lengths.push(0);
                } else {
                    let length = usize::try_from(bits.read(5)?)
                        .map_err(|_| Error::Limit(LimitKind::Metadata))?
                        + 1;
                    if length > 32 {
                        return Err(Error::Invalid {
                            what: "vorbis codebook length",
                            offset: bits.offset(),
                        });
                    }
                    lengths.push(length as u8);
                }
            }
        }
        let lookup =
            usize::try_from(bits.read(4)?).map_err(|_| Error::Limit(LimitKind::Metadata))?;
        let vectors = if lookup == 0 {
            None
        } else if lookup == 1 || lookup == 2 {
            let min = unpack_float(bits.read(32)? as u32);
            let delta = unpack_float(bits.read(32)? as u32);
            let value_bits =
                usize::try_from(bits.read(4)?).map_err(|_| Error::Limit(LimitKind::Metadata))? + 1;
            let sequence = bits.boolean()?;
            let lookup_values = if lookup == 1 {
                lookup1_values(entries as u32, dimensions as u32) as usize
            } else {
                entries
                    .checked_mul(dimensions)
                    .ok_or(Error::Limit(LimitKind::Metadata))?
            };
            let mut multiplicands = Vec::new();
            multiplicands
                .try_reserve_exact(lookup_values)
                .map_err(|_| Error::Limit(LimitKind::Metadata))?;
            for _ in 0..lookup_values {
                multiplicands.push(bits.read(value_bits)? as u16);
            }
            let mut out = Vec::new();
            out.try_reserve_exact(
                entries
                    .checked_mul(dimensions)
                    .ok_or(Error::Limit(LimitKind::Metadata))?,
            )
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
            let root = lookup1_values(entries as u32, dimensions as u32) as usize;
            for entry in 0..entries {
                let mut last = 0.0;
                for component in 0..dimensions {
                    let index = if lookup == 1 {
                        let divisor = (0..component).try_fold(1usize, |value, _| {
                            value
                                .checked_mul(root)
                                .ok_or(Error::Limit(LimitKind::Metadata))
                        })?;
                        (entry / divisor) % root
                    } else {
                        entry
                            .checked_mul(dimensions)
                            .and_then(|value| value.checked_add(component))
                            .ok_or(Error::Limit(LimitKind::Metadata))?
                    };
                    let value = f32::from(multiplicands[index]) * delta
                        + min
                        + if sequence { last } else { 0.0 };
                    out.push(value);
                    last = value;
                }
            }
            Some(out)
        } else {
            return Err(Error::Invalid {
                what: "vorbis codebook lookup",
                offset: bits.offset(),
            });
        };
        let words = synthesize(&lengths)?;
        let mut decoded = Vec::new();
        for (entry, (&word, &length)) in words.iter().zip(&lengths).enumerate() {
            if length != 0 {
                decoded.push((reverse(word, length), length, entry));
            }
        }
        Ok(Self {
            dimensions,
            vectors,
            entries: decoded,
        })
    }

    pub(crate) fn dimensions(&self) -> usize {
        self.dimensions
    }

    pub(crate) fn scalar(&self, bits: &mut BitReader<'_>) -> Result<usize> {
        self.decode(bits)
    }

    pub(crate) fn vector(&self, bits: &mut BitReader<'_>) -> Result<&[f32]> {
        let entry = self.decode(bits)?;
        let values = self.vectors.as_ref().ok_or(Error::Invalid {
            what: "vorbis vector codebook",
            offset: bits.offset(),
        })?;
        let start = entry
            .checked_mul(self.dimensions)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        values
            .get(start..start + self.dimensions)
            .ok_or(Error::Invalid {
                what: "vorbis vector codebook",
                offset: bits.offset(),
            })
    }

    fn decode(&self, bits: &mut BitReader<'_>) -> Result<usize> {
        let mut value = 0u32;
        for length in 1..=32u8 {
            value |= (bits.read(1)? as u32) << (length - 1);
            if let Some(&(_, _, entry)) = self
                .entries
                .iter()
                .find(|&&(word, len, _)| len == length && word == value)
            {
                return Ok(entry);
            }
        }
        Err(Error::Invalid {
            what: "vorbis huffman",
            offset: bits.offset(),
        })
    }
}

fn unpack_float(value: u32) -> f32 {
    let mantissa = (value & 0x1f_ffff) as f32;
    let exponent = ((value >> 21) & 0x3ff) as i32;
    let result = mantissa * 2f32.powi(exponent - 788);
    if value & 0x8000_0000 != 0 {
        -result
    } else {
        result
    }
}

fn lookup1_values(entries: u32, dimensions: u32) -> u32 {
    let mut value = 1u32;
    while value.saturating_add(1).pow(dimensions) <= entries {
        value += 1;
    }
    value
}

fn synthesize(lengths: &[u8]) -> Result<Vec<u32>> {
    let mut next = [0u32; 33];
    let mut words = Vec::new();
    words
        .try_reserve_exact(lengths.len())
        .map_err(|_| Error::Limit(LimitKind::Metadata))?;
    let mut used = 0;
    for &length in lengths {
        if length == 0 {
            words.push(0);
            continue;
        }
        let n = usize::from(length);
        let word = next[n];
        if length < 32 && (word >> length) != 0 {
            return Err(Error::Invalid {
                what: "vorbis huffman",
                offset: 0,
            });
        }
        for i in (0..=n).rev() {
            if next[i] & 1 != 0 {
                next[i] = next[i - 1] << 1;
                break;
            }
            next[i] = next[i].saturating_add(1);
        }
        let branch = next[n];
        for (i, x) in next[n..].iter_mut().enumerate().skip(1) {
            if *x == word << i {
                *x = branch << i;
            } else {
                break;
            }
        }
        words.push(word);
        used += 1;
    }
    if used > 1
        && next
            .iter()
            .enumerate()
            .skip(1)
            .any(|(i, &x)| x & (u32::MAX >> (32 - i)) != 0)
    {
        return Err(Error::Invalid {
            what: "vorbis huffman",
            offset: 0,
        });
    }
    Ok(words)
}

fn reverse(value: u32, length: u8) -> u32 {
    value.reverse_bits() >> (32 - length)
}
