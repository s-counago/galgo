//! Banco del descompresor: reduce la primera imagen RGB de un PDF a 1000 px y dice cuánto tarda.
//!   banco_gigapixel FICHERO [HILOS] [ZONA_KB] [SALIDA.ppm]
use galgo::flujo::{descomprimir, leer_en, Config, Destino, Tabla};
use std::sync::Mutex;
use std::time::Instant;

struct Cajas {
    fila: u64,
    /// Fronteras de las cajas, en píxeles de origen.
    xb: Vec<u32>,
    yb: Vec<u32>,
    sumas: Vec<Mutex<Vec<u64>>>,
}
impl Destino for Cajas {
    fn recibir(&self, mut pos: u64, mut d: &[u16], t: &Tabla) {
        let w = self.xb.len() - 1;
        let total = self.fila * *self.yb.last().unwrap() as u64;
        d = &d[..d.len().min(total.saturating_sub(pos) as usize)];
        let mut acum = vec![0u32; w * 3];
        while !d.is_empty() {
            let y = (pos / self.fila) as u32;
            let ys = self.yb.partition_point(|&b| b <= y) - 1;
            let fin = (self.yb[ys + 1] as u64 * self.fila - pos).min(d.len() as u64) as usize;
            let (mut a, b) = d.split_at(fin);
            d = b;
            acum.fill(0);
            while !a.is_empty() {
                let col = (pos % self.fila) as usize;
                let k = (self.fila as usize - col).min(a.len());
                sumar(&mut acum, &self.xb, &a[..k], col, t);
                a = &a[k..];
                pos += k as u64;
            }
            for (g, &p) in self.sumas[ys].lock().unwrap().iter_mut().zip(&acum) {
                *g += p as u64;
            }
        }
    }
}
/// Suma un tramo de una fila, que puede empezar y acabar a mitad de un píxel.
fn sumar(acum: &mut [u32], xb: &[u32], mut a: &[u16], mut col: usize, t: &Tabla) {
    let mut x = xb.partition_point(|&b| b as usize * 3 <= col) - 1;
    while !a.is_empty() {
        let k = (xb[x + 1] as usize * 3 - col).min(a.len());
        let (caja, resto) = a.split_at(k);
        let s = &mut acum[x * 3..x * 3 + 3];
        let c = col % 3;
        let mut v = [0u32; 3];
        let mut it = caja.chunks_exact(3);
        for p in &mut it {
            v[0] += t[p[0] as usize] as u32;
            v[1] += t[p[1] as usize] as u32;
            v[2] += t[p[2] as usize] as u32;
        }
        for (i, &p) in it.remainder().iter().enumerate() {
            v[i] += t[p as usize] as u32;
        }
        for i in 0..3 {
            s[(c + i) % 3] += v[i];
        }
        a = resto;
        col += k;
        x += 1;
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let mut cfg = Config::default();
    if let Some(h) = a.get(2) {
        cfg.hilos = h.parse().unwrap();
        cfg.espera = cfg.hilos / 2 + 1;
    }
    if let Some(z) = a.get(3) {
        cfg.zona = z.parse::<usize>().unwrap() * 1024;
    }
    let f = std::fs::File::open(&a[1]).unwrap();
    let mut cab = vec![0u8; 65536];
    let n = leer_en(&f, &mut cab, 0).unwrap();
    let busca = |p: &[u8], d: usize| cab[d..n].windows(p.len()).position(|w| w == p).map(|k| d + k + p.len());
    let i = busca(b"/Width", 0).unwrap();
    let lado: u32 = String::from_utf8_lossy(&cab[i..i + 12]).trim().split(|c: char| !c.is_ascii_digit()).next().unwrap().parse().unwrap();
    let pos = busca(b"stream\n", i).unwrap() as u64;
    let len = f.metadata().unwrap().len() - pos;
    let t0 = Instant::now();
    let b: Vec<u32> = (0..=1000u64).map(|i| ((i * lado as u64 + 500) / 1000) as u32).collect();
    let c = Cajas { fila: lado as u64 * 3, xb: b.clone(), yb: b, sumas: (0..1000).map(|_| Mutex::new(vec![0; 3000])).collect() };
    let r = descomprimir(&f, pos, len, cfg, &c).unwrap();
    let mut px = Vec::with_capacity(3_000_000);
    for y in 0..1000 {
        let s = c.sumas[y].lock().unwrap();
        for x in 0..1000 {
            let area = (c.xb[x + 1] - c.xb[x]) as u64 * (c.yb[y + 1] - c.yb[y]) as u64;
            px.extend((0..3).map(|k| ((s[x * 3 + k] + area / 2) / area) as u8));
        }
    }
    let s = t0.elapsed().as_secs_f64();
    println!("galgo hilos={} zona={}K: {:.3} s, {:.2} GB/s de salida, {} zonas, {} repetidas", cfg.hilos, cfg.zona / 1024, s, r.bytes as f64 / s / 1e9, r.zonas, r.repetidas);
    if let Some(o) = a.get(4) {
        let mut v = b"P6\n1000 1000\n255\n".to_vec();
        v.extend(px);
        std::fs::write(o, v).unwrap();
    }
}
