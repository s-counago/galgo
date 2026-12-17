//! Adaptador para la PDF arena:  galgo FICHERO.pdf LADO_PX PREFIJO PAGINA [PAGINA...]
//! Una línea JSON por paso en la salida estándar; el protocolo está en medir/adaptadores/comun.h de la arena.
use galgo::documento::{Documento, Res};
use std::time::Instant;

fn json(s: &str) -> String {
    let mut v = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => v.extend(['\\', c]),
            c if (c as u32) < 32 => v += &format!("\\u{:04x}", c as u32),
            c => v.push(c),
        }
    }
    v + "\""
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("uso: {} FICHERO LADO_PX PREFIJO PAGINA [PAGINA...]", a[0]);
        std::process::exit(2);
    }
    println!("{{\"paso\":\"motor\",\"nombre\":\"Galgo\",\"version\":\"{}\"}}", env!("CARGO_PKG_VERSION"));
    let t = Instant::now();
    let abierto = Documento::abrir(&a[1]).and_then(|d| Ok((d.num_paginas()?, d)));
    let (n, doc) = match abierto {
        Ok(x) => x,
        Err(e) => {
            println!("{{\"paso\":\"abrir\",\"error\":{}}}", json(&e.0));
            std::process::exit(1);
        }
    };
    println!("{{\"paso\":\"abrir\",\"s\":{:.6},\"paginas\":{n}}}", t.elapsed().as_secs_f64());
    for p in &a[4..] {
        let p: u32 = p.parse().unwrap_or(0);
        let r: Res<()> = match p {
            0 => galgo::documento::error("la página no existe"),
            p => doc.pagina(p - 1).and_then(|_| galgo::documento::error("Galgo todavía no dibuja")),
        };
        if let Err(e) = r {
            println!("{{\"paso\":\"pagina\",\"n\":{p},\"error\":{}}}", json(&e.0));
        }
    }
    std::process::exit(1);
}
