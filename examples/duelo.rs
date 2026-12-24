//! Mide el descompresor sobre el flujo más largo de un fichero.   duelo FICHERO HILOS VECES
//! Una línea por medida: ms de descomprimir, ms de descomprimir y pasar a bytes, y la suma de comprobación de lo que sale.
use galgo::flujo::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
struct Suma(AtomicU64, u8);
impl Destino for Suma {
    fn recibir(&self, pos: u64, d: &[u16], t: &Tabla) {
        if self.1 == 0 {
            return;
        }
        thread_local!(static B: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) });
        B.with_borrow_mut(|b| {
            b.resize(b.len().max(d.len()), 0);
            a_bytes(d, t, &mut b[..d.len()]);
            if self.1 == 2 {
                // No depende de cómo se parta el flujo: cada byte pesa según su posición.
                let s = b[..d.len()].iter().zip(pos..).fold(0u64, |s, (&x, p)| s.wrapping_add((x as u64 + 1).wrapping_mul((p ^ p >> 29).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)));
                self.0.fetch_add(s, Relaxed);
            }
        });
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (hilos, veces): (usize, usize) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let b = std::fs::read(&a[1]).unwrap();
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
    drop(b);
    let f = Fichero::abrir(&a[1]).unwrap();
    let cfg = Config { hilos, ..zonas(mejor.1 as u64) };
    let una = |modo| {
        let s = Suma(AtomicU64::new(0), modo);
        let t = std::time::Instant::now();
        let r = descomprimir(&f, mejor.0 as u64, mejor.1 as u64, cfg, &s).unwrap();
        (t.elapsed().as_secs_f64() * 1e3, r.bytes, s.0.load(Relaxed))
    };
    una(0);
    for _ in 0..veces {
        println!("{:.2} {:.2}", una(0).0, una(1).0);
    }
    let (_, n, s) = una(2);
    println!("# {n} {s:016x}");
}
