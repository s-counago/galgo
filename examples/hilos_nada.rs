//! Cuánto cuesta arrancar y recoger los hilos, sin darles nada que hacer.   hilos_nada [VECES]
use galgo::hilos::{nucleos, paralelo};
use std::time::Instant;
fn main() {
    let n = std::env::args().nth(1).map_or(200, |v| v.parse().unwrap());
    let mut v: Vec<f64> = (0..n)
        .map(|_| {
            let t = Instant::now();
            paralelo(nucleos(), || (), |_, _| {});
            t.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    println!("{} hilos: el primero {:.0} us", nucleos(), v[0]);
    v.sort_by(f64::total_cmp);
    println!("mediana {:.0} us, mínimo {:.0} us", v[v.len() / 2], v[0]);
}
