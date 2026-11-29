use crate::bitreader::{BitReader, ilog};
use crate::codebook::Codebook;
use vynamp_decode_core::{Error, LimitKind, Result};

#[expect(
    dead_code,
    reason = "The floor renderer consumes this table in the packet path."
)]
const FLOOR1_INVERSE_DB_TABLE: [f32; 256] = include!("floor_table.in");

#[derive(Default)]
struct FloorClass {
    mainbook: usize,
    dimensions: usize,
    subclass_bits: usize,
    subbooks: [usize; 8],
    used: u8,
}

pub(crate) struct Floor1 {
    partitions: usize,
    partition_classes: [usize; 32],
    classes: [FloorClass; 16],
    multiplier: usize,
    x_list: Vec<u32>,
    sort_order: Vec<usize>,
    neighbors: Vec<(usize, usize)>,
    y: Vec<u32>,
    final_y: Vec<i32>,
    step2: Vec<bool>,
    unused: bool,
}

impl Floor1 {
    pub(crate) fn read(
        bits: &mut BitReader<'_>,
        max_book: usize,
        max_metadata_bytes: usize,
    ) -> Result<Self> {
        let partitions = bits.read(5)? as usize;
        let mut partition_classes = [0usize; 32];
        let mut classes = std::array::from_fn(|_| FloorClass::default());
        let mut max_class = 0;
        for class in &mut partition_classes[..partitions] {
            *class = bits.read(4)? as usize;
            max_class = max_class.max(*class);
        }
        for class in &mut classes[..=max_class] {
            class.dimensions = bits.read(3)? as usize + 1;
            class.subclass_bits = bits.read(2)? as usize;
            if class.subclass_bits != 0 {
                class.mainbook = bits.read(8)? as usize;
                if class.mainbook >= max_book {
                    return Err(invalid("vorbis floor codebook", bits));
                }
            }
            for (subclass, subbook) in class.subbooks[..1usize << class.subclass_bits]
                .iter_mut()
                .enumerate()
            {
                let number = bits.read(8)? as usize;
                if number != 0 {
                    *subbook = number - 1;
                    if *subbook >= max_book {
                        return Err(invalid("vorbis floor codebook", bits));
                    }
                    class.used |= 1 << subclass;
                }
            }
        }
        let multiplier = bits.read(2)? as usize + 1;
        let range_bits = bits.read(4)? as usize;
        if range_bits > 15 {
            return Err(invalid("vorbis floor range", bits));
        }
        let mut x_list = Vec::new();
        let point_limit = max_metadata_bytes / (std::mem::size_of::<u32>() * 4);
        x_list
            .try_reserve_exact(2)
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        if point_limit < 2 {
            return Err(Error::Limit(LimitKind::Metadata));
        }
        x_list.extend([0, 1 << range_bits]);
        let mut seen = Vec::new();
        seen.try_reserve_exact(1usize << range_bits.min(16))
            .map_err(|_| Error::Limit(LimitKind::Metadata))?;
        seen.resize(1usize << range_bits.min(16), false);
        for &class_index in &partition_classes[..partitions] {
            let class = &classes[class_index];
            if x_list
                .len()
                .checked_add(class.dimensions)
                .is_none_or(|n| n > 65 || n > point_limit)
            {
                return Err(Error::Limit(LimitKind::Metadata));
            }
            x_list
                .try_reserve_exact(class.dimensions)
                .map_err(|_| Error::Limit(LimitKind::Metadata))?;
            for _ in 0..class.dimensions {
                let x = bits.read(range_bits)? as u32;
                let slot = usize::try_from(x).map_err(|_| Error::Limit(LimitKind::Metadata))?;
                if seen.get(slot).is_some_and(|v| *v) {
                    return Err(invalid("vorbis floor x list", bits));
                }
                if let Some(value) = seen.get_mut(slot) {
                    *value = true;
                }
                x_list.push(x);
            }
        }
        let mut sort_order: Vec<_> = (0..x_list.len()).collect();
        sort_order.sort_by_key(|&i| x_list[i]);
        let neighbors = (0..x_list.len())
            .map(|i| find_neighbors(&x_list, i))
            .collect();
        let len = x_list.len();
        Ok(Self {
            partitions,
            partition_classes,
            classes,
            multiplier,
            x_list,
            sort_order,
            neighbors,
            y: vec![0; len],
            final_y: vec![0; len],
            step2: vec![false; len],
            unused: true,
        })
    }

    pub(crate) fn read_channel(
        &mut self,
        bits: &mut BitReader<'_>,
        books: &[Codebook],
    ) -> Result<()> {
        self.unused = true;
        if !bits.boolean()? {
            return Ok(());
        }
        let range = range(self.multiplier);
        let range_bits = ilog(range - 1);
        self.y[0] = bits.read(range_bits)? as u32;
        self.y[1] = bits.read(range_bits)? as u32;
        let mut offset = 2;
        for &class_index in &self.partition_classes[..self.partitions] {
            let class = &self.classes[class_index];
            let mut value = if class.subclass_bits == 0 {
                0
            } else {
                books[class.mainbook].scalar(bits)?
            };
            let mask = (1usize << class.subclass_bits) - 1;
            for y in &mut self.y[offset..offset + class.dimensions] {
                let subclass = value & mask;
                value >>= class.subclass_bits;
                *y = if class.used & (1 << subclass) != 0 {
                    books[class.subbooks[subclass]].scalar(bits)? as u32
                } else {
                    0
                };
            }
            offset += class.dimensions;
        }
        self.unused = false;
        Ok(())
    }

    pub(crate) fn synthesize(&mut self, n: usize, output: &mut [f32]) {
        self.step2.fill(false);
        self.step2[0] = true;
        self.step2[1] = true;
        self.final_y[0] = self.y[0] as i32;
        self.final_y[1] = self.y[1] as i32;
        let max = range(self.multiplier) as i32;
        for i in 2..self.x_list.len() {
            let (low, high) = self.neighbors[i];
            let predicted = render_point(
                self.x_list[low],
                self.final_y[low],
                self.x_list[high],
                self.final_y[high],
                self.x_list[i],
            );
            let value = self.y[i] as i32;
            let highroom = max - predicted;
            let lowroom = predicted;
            if value != 0 {
                let room = 2 * highroom.min(lowroom);
                self.step2[low] = true;
                self.step2[high] = true;
                self.step2[i] = true;
                self.final_y[i] = if value >= room {
                    if highroom > lowroom {
                        value - lowroom + predicted
                    } else {
                        predicted - value + highroom - 1
                    }
                } else if value & 1 != 0 {
                    predicted - (value + 1) / 2
                } else {
                    predicted + value / 2
                };
            } else {
                self.final_y[i] = predicted;
            }
        }
        let mut lx = 0;
        let mut ly = self.final_y[self.sort_order[0]] * self.multiplier as i32;
        let mut hx = 0;
        let mut hy = 0;
        for &i in &self.sort_order[1..] {
            if self.step2[i] {
                hx = self.x_list[i];
                hy = self.final_y[i] * self.multiplier as i32;
                render_line(lx, ly, hx, hy, n, output);
                lx = hx;
                ly = hy;
            }
        }
        if hx < n as u32 {
            render_line(hx, hy, n as u32, hy, n, output);
        }
    }
    pub(crate) fn is_unused(&self) -> bool {
        self.unused
    }
}

fn invalid<'a>(what: &'static str, bits: &BitReader<'a>) -> Error {
    Error::Invalid {
        what,
        offset: bits.offset(),
    }
}
fn range(multiplier: usize) -> u32 {
    [256, 128, 86, 64][multiplier - 1]
}
fn find_neighbors(values: &[u32], index: usize) -> (usize, usize) {
    let bound = values[index];
    let mut low = (0, u32::MIN);
    let mut high = (0, u32::MAX);
    for (i, &value) in values[..index].iter().enumerate() {
        if value > low.1 && value < bound {
            low = (i, value);
        }
        if value < high.1 && value > bound {
            high = (i, value);
        }
    }
    (low.0, high.0)
}
fn render_point(x0: u32, y0: i32, x1: u32, y1: i32, x: u32) -> i32 {
    let dy = y1 - y0;
    let adx = x1 - x0;
    let err = dy.unsigned_abs() * (x - x0);
    let off = err / adx;
    if dy < 0 {
        y0 - off as i32
    } else {
        y0 + off as i32
    }
}
fn render_line(x0: u32, y0: i32, x1: u32, y1: i32, n: usize, output: &mut [f32]) {
    let dy = y1 - y0;
    let adx = (x1 - x0) as i32;
    let base = dy / adx;
    let mut y = y0;
    let step = if dy < 0 { base - 1 } else { base + 1 };
    let rem = dy.abs() - base.abs() * adx;
    output[x0 as usize] = FLOOR1_INVERSE_DB_TABLE[y as usize];
    let mut error = 0;
    for value in &mut output[x0 as usize + 1..n.min(x1 as usize)] {
        error += rem;
        y += if error >= adx {
            error -= adx;
            step
        } else {
            base
        };
        *value = FLOOR1_INVERSE_DB_TABLE[y as usize];
    }
}
