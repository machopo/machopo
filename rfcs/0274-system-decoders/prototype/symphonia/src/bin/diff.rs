//! How two decodings differ, once shifted onto each other: `diff <a.f32> <b.f32> <channels>`.
use std::{env, fs};
fn read(p: &str) -> Vec<f64> {
    fs::read(p)
        .unwrap()
        .chunks_exact(4)
        .map(|b| f64::from(f32::from_le_bytes(b.try_into().unwrap())))
        .collect()
}
fn main() {
    let args: Vec<String> = env::args().collect();
    let (a, b, ch) = (
        read(&args[1]),
        read(&args[2]),
        args[3].parse::<usize>().unwrap(),
    );
    let frames = |v: &Vec<f64>| v.len() / ch;
    let from = frames(&a) / 3;
    let long = 16384.min(frames(&a) / 3);
    // The shift with the least difference over a stretch near the start.
    let error = |shift: i64| -> f64 {
        (from..from + long)
            .map(|i| {
                let j = i as i64 + shift;
                if j < 0 || j as usize >= frames(&b) {
                    return 1.0;
                }
                (a[i * ch] - b[j as usize * ch]).powi(2)
            })
            .sum()
    };
    let shift = (-60000..60000)
        .min_by(|&x, &y| error(x).total_cmp(&error(y)))
        .unwrap();
    let (mut signal, mut noise, mut most, mut n) = (0.0, 0.0, 0.0f64, 0);
    for i in 4096.min(frames(&a) / 8)..frames(&a) - 4096.min(frames(&a) / 8) {
        let j = i as i64 + shift;
        if j < 0 || j as usize >= frames(&b) {
            continue;
        }
        for c in 0..ch {
            let (x, y) = (a[i * ch + c], b[j as usize * ch + c]);
            signal += x * x;
            noise += (x - y).powi(2);
            most = most.max((x - y).abs());
            n += 1
        }
    }
    println!(
        "    difference {:.1} dB below the sound, at most {most:.7}, shifted {shift}, over {:.1} s of samples",
        10.0 * (signal / noise).log10(),
        n as f64 / ch as f64 / 48000.0
    );
}
