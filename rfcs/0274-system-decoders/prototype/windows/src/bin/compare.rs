//! How two decodings to f32 differ, once shifted onto each other: `compare <a.f32> <b.f32> <channels>`.
fn read(path: &str) -> Vec<f64> { std::fs::read(path).unwrap().chunks_exact(4).map(|b| f64::from(f32::from_le_bytes(b.try_into().unwrap()))).collect() }
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (a, b, ch) = (read(&args[1]), read(&args[2]), args[3].parse::<usize>().unwrap());
    let (na, nb) = ((a.len() / ch) as i64, (b.len() / ch) as i64);
    let from = na / 3;
    let long = 4096.min(na / 3);
    let error = |shift: i64| -> f64 { (from..from + long).step_by(if long > 2048 { 3 } else { 1 }).map(|i| { let j = i + shift; if j < 0 || j >= nb { return 1.0; } (0..ch).map(|c| (a[i as usize * ch + c] - b[j as usize * ch + c]).powi(2)).sum() }).sum() };
    let shift = (-6000..6000).min_by(|&x, &y| error(x).total_cmp(&error(y)).then((x as i64).abs().cmp(&(y as i64).abs()))).unwrap();
    let (mut signal, mut noise, mut most, mut at, mut over, mut n) = (0.0, 0.0, 0.0f64, 0, 0usize, 0usize);
    for i in 0..na {
        let j = i + shift;
        if j < 0 || j >= nb { continue; }
        n += 1;
        for c in 0..ch {
            let (x, y) = (a[i as usize * ch + c], b[j as usize * ch + c]);
            signal += x * x; noise += (x - y).powi(2);
            if (x - y).abs() > most { most = (x - y).abs(); at = i; }
            over += usize::from((x - y).abs() > 1e-4);
        }
    }
    println!("{na} and {nb} frames, shifted {shift}, {n} compared: {:.0} dB below, at most {most:.7} (frame {at}), {over} over 0.0001", 10.0 * (signal / noise.max(1e-30)).log10());
}
