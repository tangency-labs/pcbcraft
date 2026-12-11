//! A single-sided, coherent-gain-corrected Hann spectrum for adaptive transient samples.
use crate::Complex64;
use std::f64::consts::TAU;

pub fn hann(seconds: &[f64], values: &[f64], start: f64, stop: f64, count: usize) -> Result<Vec<(f64, f64)>, String> {
    if !(16..=8192).contains(&count)
        || !count.is_power_of_two()
        || seconds.len() != values.len()
        || seconds.len() < 2
        || start < seconds[0]
        || stop > seconds[seconds.len() - 1]
        || !start.is_finite()
        || !stop.is_finite()
        || start >= stop
        || seconds.iter().chain(values).any(|value| !value.is_finite())
        || seconds.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err("FFT requires a valid transient range and 16–8192 evenly resampled points in a power of two.".into());
    }
    let interval = (stop - start) / count as f64;
    let mut signals = Vec::with_capacity(count);
    let mut upper = 1;
    for sample in 0..count {
        let time = start + sample as f64 * interval;
        while upper + 1 < seconds.len() && seconds[upper] < time {
            upper += 1;
        }
        let fraction = (time - seconds[upper - 1]) / (seconds[upper] - seconds[upper - 1]);
        let value = values[upper - 1] + fraction * (values[upper] - values[upper - 1]);
        // Use the periodic Hann window. The coherent gain of this window is 1/2.
        let window = 0.5 - 0.5 * (TAU * sample as f64 / count as f64).cos();
        signals.push(Complex64::new(value * window, 0.0));
    }
    let shift = usize::BITS - count.trailing_zeros();
    for index in 0..count {
        let mirrored = index.reverse_bits() >> shift;
        if index < mirrored {
            signals.swap(index, mirrored);
        }
    }
    let mut width = 2;
    while width <= count {
        let step = Complex64::from_polar(1.0, -TAU / width as f64);
        for block in signals.chunks_exact_mut(width) {
            let (first, second) = block.split_at_mut(width / 2);
            let mut phase = Complex64::new(1.0, 0.0);
            for (a, b) in first.iter_mut().zip(second) {
                let right = *b * phase;
                *b = *a - right;
                *a += right;
                phase *= step;
            }
        }
        width *= 2;
    }
    let base_frequency = 1.0 / (count as f64 * interval);
    Ok(signals[..=count / 2]
        .iter()
        .enumerate()
        .map(|(bin, value)| {
            let scale = if bin == 0 || bin == count / 2 { 2.0 } else { 4.0 };
            (base_frequency * bin as f64, value.norm() * scale / count as f64)
        })
        .collect())
}
