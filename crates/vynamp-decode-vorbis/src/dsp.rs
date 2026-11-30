use std::f64::consts::PI;

pub(crate) fn imdct(input: &[f32], output: &mut [f32]) {
    let n = input.len().checked_mul(2).unwrap_or(0);
    if n == 0 || output.len() != n {
        output.fill(0.0);
        return;
    }
    let scale = 2.0 / n as f64;

    for (sample, output) in output.iter_mut().enumerate() {
        let mut sum = 0.0f64;
        for (coefficient, &value) in input.iter().enumerate() {
            let angle =
                PI / n as f64 * (sample as f64 + 0.5 + n as f64 / 2.0) * (coefficient as f64 + 0.5);
            sum += f64::from(value) * angle.cos();
        }
        *output = (sum * scale) as f32;
    }
}

pub(crate) fn window(size: usize) -> Vec<f32> {
    let half = size / 2;
    (0..half)
        .map(|index| {
            let inner = (PI / 2.0 * (index as f64 + 0.5) / half as f64)
                .sin()
                .powi(2);
            (PI / 2.0 * inner).sin() as f32
        })
        .collect()
}

pub(crate) fn overlap_add(
    previous: &[f32],
    previous_size: usize,
    current: &[f32],
    current_size: usize,
    window: &[f32],
    output: &mut [f32],
) -> bool {
    let short_size = previous_size.min(current_size);
    let long_size = previous_size.max(current_size);
    if previous.len() != previous_size
        || current.len() != current_size
        || window.len() != short_size / 2
        || output.len() != (previous_size + current_size) / 4
        || previous_size + current_size < 2 * short_size
    {
        return false;
    }
    let start = (long_size - short_size) / 4;
    let overlap = short_size / 2;
    if previous_size == current_size {
        for index in 0..overlap {
            output[index] = previous[previous_size / 2 + index] * window[overlap - 1 - index]
                + current[index] * window[index];
        }
    } else if previous_size > current_size {
        output[..start].copy_from_slice(&previous[previous_size / 2..previous_size / 2 + start]);
        for index in 0..overlap {
            let previous_index = previous_size / 2 + start + index;
            output[start + index] = previous[previous_index] * window[overlap - 1 - index]
                + current[index] * window[index];
        }
    } else {
        for index in 0..overlap {
            output[index] = previous[previous_size / 2 + index] * window[overlap - 1 - index]
                + current[start + index] * window[index];
        }
        let suffix_start = start + overlap;
        output[overlap..].copy_from_slice(&current[suffix_start..current_size / 2]);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{imdct, overlap_add, window};

    #[test]
    fn imdct_unit_impulse_matches_cosine_reference() {
        let mut output = [0.0f32; 8];
        imdct(&[1.0, 0.0, 0.0, 0.0], &mut output);
        let expected = [
            0.15859832,
            0.11784918,
            0.07257117,
            0.024504285,
            -0.024504285,
            -0.07257117,
            -0.11784918,
            -0.15859832,
        ];
        for (actual, expected) in output.iter().zip(expected) {
            assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
        }
    }

    #[test]
    fn window_is_sine_squared_curve_with_half_sample_edges() {
        let values = window(8);
        assert_eq!(values.len(), 4);
        assert!((values[0] - 0.059_749_27).abs() < 1e-6);
        assert!((values[3] - 0.998_213_4).abs() < 1e-6);
    }

    #[test]
    fn overlap_add_aligns_long_and_short_block_centers() {
        let window = [0.1, 0.2, 0.3, 0.4];
        let mut output = [0.0; 6];
        assert!(overlap_add(
            &[
                1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0,
                16.0
            ],
            16,
            &[10.0, 11.0, 12.0, 13.0, 14.0, 15.0, 16.0, 17.0],
            8,
            &window,
            &mut output,
        ));
        assert_eq!(output, [9.0, 10.0, 5.4, 5.8, 6.2000003, 6.6000004]);
    }
}

#[cfg(test)]
mod vorbis_reference_tests {
    use super::imdct;

    #[test]
    fn imdct_matches_direct_vorbis_definition() {
        let input = [0.25f32, -0.5, 0.75, 1.0];
        let mut output = [0.0f32; 8];
        imdct(&input, &mut output);
        let expected = [
            0.344257_54,
            0.345380_30,
            0.080885_92,
            -0.027799_78,
            0.027799_78,
            -0.080885_92,
            -0.345380_30,
            -0.344257_54,
        ];
        for (actual, expected) in output.iter().zip(expected) {
            assert!((actual - expected).abs() < 1.0e-6, "{actual} != {expected}");
        }
    }
}
