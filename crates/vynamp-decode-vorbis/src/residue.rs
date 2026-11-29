use crate::bitreader::BitReader;
use crate::codebook::Codebook;
use vynamp_decode_core::{Error, LimitKind, Result};

struct Classification {
    used: u8,
    books: [usize; 8],
}

pub(crate) struct Residue {
    kind: usize,
    begin: usize,
    end: usize,
    partition: usize,
    classifications: Vec<Classification>,
    classbook: usize,
    max_pass: usize,
}

impl Residue {
    pub(crate) fn read(bits: &mut BitReader<'_>, codebooks: usize) -> Result<Self> {
        let kind = bits.read(16)? as usize;
        let begin = bits.read(24)? as usize;
        let end = bits.read(24)? as usize;
        let partition = (bits.read(24)? as usize)
            .checked_add(1)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        let classification_count = bits.read(6)? as usize + 1;
        let classbook = bits.read(8)? as usize;
        if kind > 2 || begin > end || classbook >= codebooks {
            return Err(invalid(bits));
        }
        let mut classifications = Vec::new();
        classifications
            .try_reserve_exact(classification_count)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        for _ in 0..classification_count {
            let low = bits.read(3)? as u8;
            let high = if bits.boolean()? {
                bits.read(5)? as u8
            } else {
                0
            };
            classifications.push(Classification {
                used: low | (high << 3),
                books: [0; 8],
            });
        }
        let mut max_pass = 0;
        for class in &mut classifications {
            for pass in 0..8 {
                if class.used & (1 << pass) != 0 {
                    class.books[pass] = bits.read(8)? as usize;
                    if class.books[pass] == 0 || class.books[pass] >= codebooks {
                        return Err(invalid(bits));
                    }
                    max_pass = max_pass.max(pass);
                }
            }
        }
        Ok(Self {
            kind,
            begin,
            end,
            partition,
            classifications,
            classbook,
            max_pass,
        })
    }

    pub(crate) fn decode(
        &self,
        bits: &mut BitReader<'_>,
        n: usize,
        codebooks: &[Codebook],
        channels: &mut [Vec<f32>],
        active: &[bool],
    ) -> Result<()> {
        let participating_count = active.iter().filter(|&&is_active| is_active).count();
        if participating_count == 0 {
            return Ok(());
        }
        let mut participating = Vec::new();
        participating
            .try_reserve_exact(participating_count)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        participating.extend(
            active
                .iter()
                .enumerate()
                .filter_map(|(channel, &is_active)| is_active.then_some(channel)),
        );
        for &channel in &participating {
            channels
                .get_mut(channel)
                .and_then(|samples| samples.get_mut(..n))
                .ok_or_else(|| invalid(bits))?
                .fill(0.0);
        }
        let classbook = codebooks.get(self.classbook).ok_or_else(|| invalid(bits))?;
        let partitions_per_word = classbook.dimensions();
        if partitions_per_word == 0 {
            return Err(invalid(bits));
        }
        let combined_length = if self.kind == 2 {
            n.checked_mul(participating.len())
                .ok_or(Error::Limit(LimitKind::Frames))?
        } else {
            n
        };
        let begin = self.begin.min(combined_length);
        let end = self.end.min(combined_length);
        let count = end.saturating_sub(begin) / self.partition;
        if count == 0 {
            return Ok(());
        }
        let channel_partitions = if self.kind == 2 {
            1
        } else {
            participating.len()
        };
        let class_count = count
            .checked_mul(channel_partitions)
            .ok_or(Error::Limit(LimitKind::Metadata))?;
        if class_count > combined_length.saturating_add(participating.len()) {
            return Err(Error::Limit(LimitKind::Metadata));
        }
        let mut classes = Vec::new();
        classes
            .try_reserve_exact(class_count)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        classes.resize(class_count, 0usize);
        let mut interleaved = Vec::new();
        if self.kind == 2 {
            interleaved
                .try_reserve_exact(combined_length)
                .map_err(|_| Error::Limit(LimitKind::Frames))?;
            interleaved.resize(combined_length, 0.0f32);
        }

        for pass in 0..=self.max_pass {
            for first in (0..count).step_by(partitions_per_word) {
                let last = count.min(first + partitions_per_word);
                if pass == 0 {
                    if self.kind == 2 {
                        let code = classbook.scalar(bits)?;
                        decode_classes(
                            code,
                            partitions_per_word,
                            self.classifications.len(),
                            &mut classes[first..last],
                        );
                    } else {
                        for channel_index in 0..participating.len() {
                            let code = classbook.scalar(bits)?;
                            let start = channel_index * count + first;
                            decode_classes(
                                code,
                                partitions_per_word,
                                self.classifications.len(),
                                &mut classes[start..start + last - first],
                            );
                        }
                    }
                }
                for partition_index in first..last {
                    if self.kind == 2 {
                        let class = *classes.get(partition_index).ok_or_else(|| invalid(bits))?;
                        let start = begin + partition_index * self.partition;
                        let end = (start + self.partition).min(combined_length);
                        self.decode_partition(
                            bits,
                            codebooks,
                            pass,
                            class,
                            start,
                            &mut interleaved[start..end],
                        )?;
                    } else {
                        for (channel_index, &channel) in participating.iter().enumerate() {
                            let class = *classes
                                .get(channel_index * count + partition_index)
                                .ok_or_else(|| invalid(bits))?;
                            let start = begin + partition_index * self.partition;
                            let end = (start + self.partition).min(n);
                            let output = channels
                                .get_mut(channel)
                                .and_then(|samples| samples.get_mut(start..end))
                                .ok_or_else(|| invalid(bits))?;
                            self.decode_partition(bits, codebooks, pass, class, start, output)?;
                        }
                    }
                }
            }
        }
        if self.kind == 2 {
            for (index, sample) in interleaved.into_iter().enumerate() {
                let channel = index % participating.len();
                let frame = index / participating.len();
                if frame >= n {
                    break;
                }
                let target = channels
                    .get_mut(participating[channel])
                    .and_then(|samples| samples.get_mut(frame))
                    .ok_or_else(|| invalid(bits))?;
                *target = sample;
            }
        }
        Ok(())
    }

    pub(crate) fn decode_partition(
        &self,
        bits: &mut BitReader<'_>,
        codebooks: &[Codebook],
        pass: usize,
        class: usize,
        _start: usize,
        output: &mut [f32],
    ) -> Result<()> {
        if output.is_empty() {
            return Ok(());
        }
        let classification = self
            .classifications
            .get(class)
            .ok_or_else(|| invalid(bits))?;
        if classification.used & (1 << pass) == 0 {
            return Ok(());
        }
        let book = codebooks
            .get(classification.books[pass])
            .ok_or_else(|| invalid(bits))?;
        if self.kind == 0 {
            let step = output.len() / book.dimensions();
            if step == 0 || step * book.dimensions() != output.len() {
                return Err(invalid(bits));
            }
            for i in 0..step {
                for (sample, &value) in output[i..].iter_mut().step_by(step).zip(book.vector(bits)?)
                {
                    *sample += value;
                }
            }
        } else if self.kind == 1 || self.kind == 2 {
            for chunk in output.chunks_mut(book.dimensions()) {
                let vector = book.vector(bits)?;
                for (sample, &value) in chunk.iter_mut().zip(vector) {
                    *sample += value;
                }
            }
        }
        Ok(())
    }
}

fn decode_classes(
    mut value: usize,
    dimensions: usize,
    classifications: usize,
    output: &mut [usize],
) {
    if output.is_empty() {
        return;
    }
    let skip = dimensions.saturating_sub(output.len());
    for _ in 0..skip {
        value /= classifications;
    }
    for class in output.iter_mut().rev() {
        *class = value % classifications;
        value /= classifications;
    }
}

fn invalid(bits: &BitReader<'_>) -> Error {
    Error::Invalid {
        what: "vorbis residue",
        offset: bits.offset(),
    }
}
