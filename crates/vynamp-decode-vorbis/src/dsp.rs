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

#[cfg(test)]
mod tests {
    use super::{imdct, window};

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
}
