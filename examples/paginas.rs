//! Tiempos de abrir y de localizar páginas, y sus datos.   paginas FICHERO PAGINA...   (`-` para no imprimirlas)
use galgo::{documento::Documento, objeto::Obj};
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let t = Instant::now();
    let d = Documento::abrir(&a[1]).unwrap();
    let n = d.num_paginas().unwrap();
    eprintln!("abrir: {:.2} ms, {n} páginas", t.elapsed().as_secs_f64() * 1e3);
    let (mut v, mut ver) = (vec![], true);
    for x in &a[2..] {
        match x.strip_prefix('@') {
            Some(f) => v.extend(std::fs::read_to_string(f).unwrap().split_whitespace().map(|x| x.parse::<u32>().unwrap())),
            None if x == "-" => ver = false,
            None => v.push(x.parse().unwrap()),
        }
    }
    for (i, &p) in v.iter().enumerate() {
        let t = Instant::now();
        let g = d.pagina(p - 1).unwrap();
        if i < 3 { eprintln!("página {p}: {:.2} ms", t.elapsed().as_secs_f64() * 1e3) }
        if ver {
            let mut c = Vec::new();
            for o in d.contenidos(&g).unwrap() {
                if let Obj::Flujo(f) = o { if d.situar(&f).unwrap().1 < 100_000 { c.extend(d.datos(&f).unwrap()) } }
            }
            let (m, r) = (g.mediabox, g.recursos.dic().map_or(0, |d| d.0.len()));
            println!("{p}\t{} {} {} {}\t{}\t{}\t{r}\t{}", m[0], m[1], m[2], m[3], g.rotar, g.unidad, String::from_utf8_lossy(&c).replace(['\n', '\r', '\t'], " "));
        }
    }
}
