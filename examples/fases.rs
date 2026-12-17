//! Cuánto cuesta cada fase en un solo hilo, sobre el contenido más largo de la página.   fases FICHERO PAGINA [LADO]
use galgo::contenido::*;
use galgo::{documento::Documento, objeto::Obj, pintor::Pintor};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let d = Documento::abrir(&a[1]).unwrap();
    let p = d.pagina(a[2].parse::<u32>().unwrap() - 1).unwrap();
    let lado: usize = a.get(3).map_or(1000, |x| x.parse().unwrap());
    let s = lado as f64 / (p.cropbox[2] - p.cropbox[0]).max(p.cropbox[3] - p.cropbox[1]);
    let cx = Contexto { doc: &d, recursos: p.recursos.clone(), w: lado, h: lado };
    let mut datos = Vec::new();
    let t = Instant::now();
    for o in d.contenidos(&p).unwrap() {
        if let Obj::Flujo(f) = o {
            let v = d.datos(&f).unwrap();
            if v.len() > datos.len() { datos = v }
        }
    }
    println!("descomprimir (todos los hilos): {:.1} ms, {} bytes", t.elapsed().as_secs_f64() * 1e3, datos.len());
    let n = datos.len();
    datos.resize(n + MARGEN, b' ');
    let mut pintor = Pintor::nuevo(lado, 0, lado);
    let (mut ti, mut tp, mut tr, mut e) = (0.0, 0.0, 0.0, Estado::inicial([s, 0.0, 0.0, -s, 0.0, lado as f64]));
    let (mut pos, mut b, mut tramo) = (0, vec![], Tramo::default());
    while pos < n {
        let m = (n - pos).min(1 << 20);
        b.clear();
        b.extend(&datos[pos..pos + m]);
        b.resize(m + MARGEN, b' ');
        let t = Instant::now();
        let mut r = Interprete::especular(&cx, e.clone(), tramo, &b, m).unwrap();
        assert!(r.asentar(&e));
        ti += t.elapsed().as_secs_f64();
        let t = Instant::now();
        pintor.pintar(&r.tramo, &r.tramo.piezas);
        if r.abierto < r.tramo.subs.len() as u32 { pintor.acumular(&r.tramo, r.abierto, r.tramo.subs.len() as u32, Tipo::Relleno, None) }
        tp += t.elapsed().as_secs_f64();
        let t = Instant::now();
        pintor.lz.extraer();
        tr += t.elapsed().as_secs_f64();
        e = r.fin;
        tramo = r.tramo;
        tramo.vaciar();
        if r.hasta == 0 { break }
        pos += r.hasta;
    }
    println!("interpretar {:.1} ms ({:.2} GB/s), pintar {:.1} ms, extraer {:.1} ms", ti * 1e3, n as f64 / ti / 1e9, tp * 1e3, tr * 1e3);
}
