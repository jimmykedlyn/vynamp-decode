use vynamp_decode_core::{Error, Result};

const MAX_UNARY: usize = 1 << 20;

#[derive(Clone, Copy)]
pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    pub(crate) fn read(&mut self, count: usize) -> Result<u64> {
        if count > 64 {
            return Err(self.error("vorbis bit width"));
        }
        let end = self
            .bit
            .checked_add(count)
            .ok_or_else(|| self.error("vorbis bitstream"))?;
        if end > self.data.len().saturating_mul(8) {
            return Err(self.error("vorbis bitstream eof"));
        }
        let mut value = 0u64;
        for shift in 0..count {
            value |= u64::from((self.data[(self.bit + shift) / 8] >> ((self.bit + shift) % 8)) & 1)
                << shift;
        }
        self.bit = end;
        Ok(value)
    }

    pub(crate) fn boolean(&mut self) -> Result<bool> {
        Ok(self.read(1)? != 0)
    }

    fn unary(&mut self) -> Result<usize> {
        let mut zeros = 0usize;
        loop {
            if zeros > MAX_UNARY {
                return Err(self.error("vorbis unary overflow"));
            }
            if !self.boolean()? {
                zeros += 1;
            } else {
                return Ok(zeros);
            }
        }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.bit)
    }

    pub(crate) fn offset(&self) -> u64 {
        (self.bit / 8) as u64
    }

    fn error(&self, what: &'static str) -> Error {
        Error::Invalid {
            what,
            offset: self.offset(),
        }
    }
}

pub(crate) fn ilog(value: u32) -> usize {
    (u32::BITS - value.leading_zeros()) as usize
}
