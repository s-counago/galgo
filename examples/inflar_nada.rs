//! Cuánto tarda en descomprimirse el flujo más largo de un fichero, sin hacer nada con él.   inflar_nada FICHERO
use galgo::flujo::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
struct Nada(AtomicU64, bool);
impl Destino for Nada {
    fn recibir(&self, _: u64, d: &[u16], t: &Tabla) {
        if self.1 {
            let mut b = vec![0u8; d.len()];
            a_bytes(d, t, &mut b);
        }
        self.0.fetch_add(d.len() as u64, Relaxed);
    }
}
fn main() {
    let ruta = std::env::args().nth(1).unwrap();
    let b = std::fs::read(&ruta).unwrap();
    // El flujo más largo, por lo que dista cada `stream` de su `endstream`.
    let busca = |de: usize, que: &[u8]| b[de..].windows(que.len()).position(|w| w == que).map(|k| k + de);
    let (mut p, mut mejor) = (0, (0, 0));
    while let Some(i) = busca(p, b"stream") {
        let i = i + 6 + if b[i + 6] == b'\r' { 2 } else { 1 };
        let Some(f) = busca(i, b"endstream") else { break };
        if f - i > mejor.1 {
            mejor = (i, f - i);
        }
        p = f + 9;
    }
    let f = std::fs::File::open(&ruta).unwrap();
    for bytes in [false, true] {
        for _ in 0..5 {
            let n = Nada(AtomicU64::new(0), bytes);
            let t = std::time::Instant::now();
            descomprimir(&f, mejor.0 as u64, mejor.1 as u64, Config { zona: 256 * 1024, ..Config::default() }, &n).unwrap();
            println!("bytes {bytes}: {} -> {} en {:.1} ms", mejor.1, n.0.load(Relaxed), t.elapsed().as_secs_f64() * 1e3);
        }
    }
}
