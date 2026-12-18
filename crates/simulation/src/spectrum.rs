//! A single-sided, coherent-gain-corrected Hann spectrum for adaptive transient samples.
use crate::Complex64;
use std::f64::consts::TAU;

/// Return one-sided (frequency in hertz, peak amplitude) bins over the requested time range.
/// Timestamps must increase and align with values. The sample count must be a power of two from 16 to 8192.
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
    let duration = stop - start;
    let interval = duration / count as f64;
    let base_frequency = duration.recip();
    if !duration.is_finite() || interval <= 0.0 || !(base_frequency * (count / 2) as f64).is_finite() {
        return Err("The transient range cannot be represented as finite FFT bins.".into());
    }
    let mut signals = Vec::with_capacity(count);
    let mut upper = 1;
    for sample in 0..count {
        let time = start + sample as f64 * interval;
        while upper + 1 < seconds.len() && seconds[upper] < time {
            upper += 1;
        }
        let left = seconds[upper - 1];
        let right = seconds[upper];
        let span = right - left;
        let fraction = if span.is_finite() { (time - left) / span } else { (time * 0.5 - left * 0.5) / (right * 0.5 - left * 0.5) };
        let value = (1.0 - fraction) * values[upper - 1] + fraction * values[upper];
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
    signals[..=count / 2]
        .iter()
        .enumerate()
        .map(|(bin, value)| {
            let scale = if bin == 0 || bin == count / 2 { 2.0 } else { 4.0 };
            let amplitude = value.norm() * (scale / count as f64);
            if amplitude.is_finite() {
                Ok((base_frequency * bin as f64, amplitude))
            } else {
                Err("The signal is too large to compute a finite FFT.".into())
            }
        })
        .collect()
}
