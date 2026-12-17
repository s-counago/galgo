//! Descomprime el flujo más largo de un PDF y lo compara con zlib-rs/miniz. Enseña también cómo son sus copias.
use galgo::flujo::*;
use std::{fs::File, sync::Mutex};
struct Todo(Mutex<Vec<u8>>);
impl Destino for Todo {
    fn recibir(&self, pos: u64, d: &[u16], t: &Tabla) {
        let v: Vec<u8> = d.iter().map(|&s| t[s as usize]).collect();
        let mut g = self.0.lock().unwrap();
        let f = pos as usize + v.len();
        if g.len() < f { g.resize(f, 0) }
        g[pos as usize..f].copy_from_slice(&v);
    }
}
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let b = std::fs::read(&a[1]).unwrap();
    let (mut mejor, mut i) = ((0, 0), 0);
    while let Some(q) = b[i..].windows(7).position(|w| w == b"stream\n") {
        let s = i + q + 7;
        let e = s + b[s..].windows(10).position(|w| w == b"\nendstream").unwrap_or(0);
        if e - s > mejor.1 - mejor.0 { mejor = (s, e) }
        i = (e + 11).min(b.len());
    }
    let r = miniz_oxide::inflate::decompress_to_vec_zlib(&b[mejor.0..mejor.1]).unwrap();
    for z in [256, 512, 1024] {
        let t = Todo(Mutex::new(vec![]));
        let c = Config { zona: z * 1024, ..Default::default() };
        let x = descomprimir(&File::open(&a[1]).unwrap(), mejor.0 as u64, (mejor.1 - mejor.0) as u64, c, &t).unwrap();
        println!("zona {z}K: {} bytes, iguales: {}, {} zonas, {} repetidas", x.bytes, *t.0.lock().unwrap() == r, x.zonas, x.repetidas);
    }
}
