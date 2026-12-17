//! Objetos, xref y árbol de páginas, con PDFs fabricados aquí mismo.
use galgo::documento::Documento;
use galgo::objeto::{numero, Lexer, Obj};

fn azar(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}
fn leer(t: &str) -> Obj {
    Lexer::nuevo(t.as_bytes(), 0, true).objeto().unwrap()
}
fn cadena(o: &Obj) -> &[u8] {
    match o {
        Obj::Cadena(c) | Obj::Nombre(c) => c,
        o => panic!("{o:?}"),
    }
}
fn abrir(nombre: &str, b: &[u8]) -> galgo::documento::Res<Documento> {
    let p = std::env::temp_dir().join(format!("galgo_doc_{}_{nombre}.pdf", std::process::id()));
    std::fs::write(&p, b).unwrap();
    Documento::abrir(p)
}

#[test]
fn objetos_sueltos() {
    for (t, v) in [("12", 12.0), ("+0.", 0.0), ("-.5", -0.5), ("0.000000797958", 0.000000797958), ("4.", 4.0), ("-007", -7.0),
                   ("600000000000000000000.0", 6e20), ("0.02923717047227368", 0.02923717047227368), ("123456789012345678901", 123456789012345678901.0)] {
        assert_eq!(numero(t.as_bytes()).unwrap().num().unwrap(), v, "{t}");
    }
    for t in ["", "+", ".", "1e5", "--1", "1.2.3"] {
        assert!(numero(t.as_bytes()).is_none(), "{t}");
    }
    assert_eq!(cadena(&leer(r"(a(b)\)\101\n\
c\7)")), b"a(b))A\nc\x07");
    assert_eq!(cadena(&leer("(a\r\nb\rc)")), b"a\nb\nc");
    assert_eq!(cadena(&leer("<48 6F6c\n7>")), b"Holp");
    assert_eq!(cadena(&leer("/K#69ds#2")), b"Kids#2");
    let o = leer("<</A[1 0 R 2 3.0(x)]/B<</C null/D true>>%fin\n/E/F/G 5>>");
    let d = o.dic().unwrap();
    assert_eq!(d.get("A").lista().unwrap(), &[Obj::Ref(1), Obj::Ent(2), Obj::Real(3.0), Obj::Cadena(b"x"[..].into())]);
    assert!(d.get("B").dic().unwrap().get("D") == &Obj::Bool(true) && !d.get("B").dic().unwrap().tiene("C"));
    assert!(d.get("E").es_nombre("F") && d.get("G").ent() == Some(5));
    assert!(Lexer::nuevo("[".repeat(100_000).as_bytes(), 0, true).objeto().is_err());
    // Cortado en cualquier sitio pide más datos: no inventa un valor.
    let t = b"<</A[10 20 R(a\\1)<41>]/Bc -1.5/D 33 0 R/E true>> ";
    for k in 0..t.len() - 1 {
        assert_eq!(Lexer::nuevo(&t[..k], 0, false).objeto(), Err(galgo::objeto::Fallo::Falta), "{k}");
    }
}

/// Escribe objetos sueltos con tabla clásica, o todos en object streams de `k` con un xref stream.
struct Pdf {
    objetos: Vec<String>,
}
impl Pdf {
    fn clasico(&self, eol: &str) -> Vec<u8> {
        let mut b = b"%PDF-1.7\n".to_vec();
        let mut pos = vec![];
        for (i, o) in self.objetos.iter().enumerate() {
            pos.push(b.len());
            b.extend(format!("{} 0 obj\n{o}\nendobj\n", i + 1).bytes());
        }
        let x = b.len();
        b.extend(format!("xref\n0 {}\n0000000000 65535 f{eol}", pos.len() + 1).bytes());
        for p in &pos {
            b.extend(format!("{p:010} 00000 n{eol}").bytes());
        }
        b.extend(format!("trailer\n<</Size {}/Root 1 0 R>>\nstartxref\n{x}\n%%EOF\n", pos.len() + 1).bytes());
        b
    }
    /// `fuera(i)`: el objeto i va sin comprimir.
    fn comprimido(&self, k: usize, s: &mut u64, png: bool, fuera: impl Fn(usize) -> bool) -> Vec<u8> {
        let n = self.objetos.len();
        let mut orden: Vec<usize> = (0..n).filter(|&i| !fuera(i)).collect();
        for i in (1..orden.len()).rev() {
            orden.swap(i, azar(s) as usize % (i + 1));
        }
        let mut b = b"%PDF-1.7\n".to_vec();
        let mut ent: Vec<(u8, u32, u16)> = vec![(0, 0, 0); n + 1];
        for i in (0..n).filter(|&i| fuera(i)) {
            ent[i + 1] = (1, b.len() as u32, 0);
            b.extend(format!("{} 0 obj {} endobj\n", i + 1, self.objetos[i]).bytes());
        }
        for g in orden.chunks(k) {
            let (mut cab, mut cuerpo) = (String::new(), String::new());
            for (j, &i) in g.iter().enumerate() {
                cab += &format!("{} {} ", i + 1, cuerpo.len());
                cuerpo += &self.objetos[i];
                cuerpo.push('\n');
                ent[i + 1] = (2, ent.len() as u32, j as u16);
            }
            let z = miniz_oxide::deflate::compress_to_vec_zlib((cab.clone() + &cuerpo).as_bytes(), 6);
            let num = ent.len();
            ent.push((1, b.len() as u32, 0));
            b.extend(format!("{num} 0 obj<</Type/ObjStm/N {}/First {}/Filter/FlateDecode/Length {}>>stream\r\n", g.len(), cab.len(), z.len()).bytes());
            b.extend(z);
            b.extend(b"\nendstream endobj\n");
        }
        let x = b.len();
        ent.push((1, x as u32, 0));
        let mut filas = vec![];
        let mut previa = [0u8; 7];
        for e in &ent {
            let mut f = [0u8; 7];
            f[0] = e.0;
            f[1..5].copy_from_slice(&e.1.to_be_bytes());
            f[5..].copy_from_slice(&e.2.to_be_bytes());
            if png {
                filas.push(2);
                filas.extend((0..7).map(|i| f[i].wrapping_sub(previa[i])));
                previa = f;
            } else {
                filas.extend(f);
            }
        }
        let z = miniz_oxide::deflate::compress_to_vec_zlib(&filas, 6);
        let p = if png { "/DecodeParms<</Predictor 12/Columns 7>>" } else { "" };
        b.extend(format!("{} 0 obj<</Type/XRef/W[1 4 2]/Size {}/Root 1 0 R/Filter/FlateDecode{p}/Length {}>>stream\n", ent.len() - 1, ent.len(), z.len()).bytes());
        b.extend(z);
        b.extend(format!("\nendstream endobj\nstartxref\n{x}\n%%EOF\n").bytes());
        b
    }
}

struct Esperada {
    ancho: f64,
    rotar: u32,
    etiqueta: i64,
}

/// Un árbol al azar: `forma` 0 es una cadena, 1 es muy ramificado y 2 mezcla las dos cosas.
fn arbol(forma: u32, paginas: usize, s: &mut u64, kids: &str) -> (Pdf, Vec<Esperada>) {
    let mut o = vec!["<</Type/Catalog/Pages 2 0 R>>".to_string(), String::new()];
    let mut esp = vec![];
    // (nodo, padre, páginas, ancho, giro heredados)
    let mut pila = vec![(2usize, 0usize, paginas, 612.0, 0u32)];
    let mut hojas: Vec<(usize, Esperada)> = vec![];
    // Se construye en profundidad con marcas de posición: cada nodo reparte sus páginas entre los hijos.
    while let Some((num, padre, n, mut ancho, mut rotar)) = pila.pop() {
        let base = hojas_antes(&o, num);
        let mut t = format!("<</Type/Pages/Count {n}");
        if padre > 0 {
            t += &format!("/Parent {padre} 0 R");
        }
        if azar(s) % 7 == 0 || num == 2 {
            ancho = 100.0 + (azar(s) % 900) as f64;
            t += &format!("/MediaBox[0 0 {ancho} 50]");
        }
        if azar(s) % 11 == 0 {
            rotar = (azar(s) % 4) as u32 * 90;
            t += &format!("/Rotate {rotar}");
        }
        t += &format!("/{kids}[");
        let (mut queda, mut pos) = (n, base);
        while queda > 0 {
            let cadena = forma == 0 || (forma == 2 && num % 50 != 0);
            let k = if cadena {
                if t.ends_with("R ") { queda } else { 1 }
            } else {
                1 + azar(s) as usize % queda.min(n.div_ceil(3)).max(1)
            };
            let h = o.len() + 1;
            t += &format!("{h} 0 R ");
            if k == 1 {
                let propio = azar(s) % 5 == 0;
                let a = if propio { 7.0 } else { ancho };
                let caja = if propio { "/MediaBox[7 50 0 0]" } else { "" };
                o.push(format!("<</Type/Page/Etiqueta {pos}/Parent {num} 0 R{caja}>>"));
                hojas.push((pos, Esperada { ancho: a, rotar, etiqueta: pos as i64 }));
            } else {
                o.push(format!("@{pos}"));
                pila.push((h, num, k, ancho, rotar));
            }
            pos += k;
            queda -= k;
        }
        o[num - 1] = t + "]>>";
    }
    hojas.sort_by_key(|h| h.0);
    esp.extend(hojas.into_iter().map(|h| h.1));
    (Pdf { objetos: o }, esp)
}
fn hojas_antes(o: &[String], num: usize) -> usize {
    o[num - 1].strip_prefix('@').map_or(0, |t| t.parse().unwrap())
}

fn comprobar(d: &Documento, e: &[Esperada], orden: impl Iterator<Item = usize>) {
    assert_eq!(d.num_paginas().unwrap() as usize, e.len());
    for i in orden {
        let p = d.pagina(i as u32).unwrap();
        assert_eq!(p.dic.dic().unwrap().get("Etiqueta").ent(), Some(e[i].etiqueta), "página {i}");
        assert_eq!((p.mediabox[2], p.rotar), (e[i].ancho, e[i].rotar), "página {i}");
    }
    assert!(d.pagina(e.len() as u32).is_err());
}

#[test]
fn arboles_de_paginas() {
    let mut s = 0xD1CE;
    for vuelta in 0..4 {
        for forma in 0..3 {
            for kids in ["Kids", "K#69ds"] {
                let n = [1, 40, 3000, 9000][vuelta];
                let (p, e) = arbol(forma, n, &mut s, kids);
                let nombre = format!("arbol{vuelta}{forma}{}", kids.len());
                let salto = (n / 300).max(1);
                let d = abrir(&nombre, &p.comprimido(97, &mut s, vuelta % 2 == 0, |_| false)).unwrap();
                comprobar(&d, &e, (0..n).rev().step_by(salto));
                // Algunos nodos fuera de los object streams: el índice no los conoce y tiene que notarlo.
                let d = abrir(&nombre, &p.comprimido(97, &mut s, false, |i| i % 701 == 3)).unwrap();
                comprobar(&d, &e, (0..n).step_by(salto * 37).chain([n - 1]));
                if n <= 3000 {
                    for eol in [" \n", "\r\n", "\n"] {
                        let d = abrir(&nombre, &p.clasico(eol)).unwrap();
                        comprobar(&d, &e, (0..n).step_by(salto * 37).chain([n - 1]));
                    }
                }
            }
        }
    }
}

#[test]
fn actualizacion_incremental() {
    let p = Pdf { objetos: ["<</Pages 2 0 R>>", "<</Kids[3 0 R]/Count 1/MediaBox[0 0 10 10]>>", "<</Type/Page/Etiqueta 1>>"].map(String::from).to_vec() };
    let mut b = p.clasico(" \n");
    let previa = b.windows(5).rposition(|w| w == b"xref\n").map(|_| b.windows(6).position(|w| w == b"\nxref\n").unwrap() + 1).unwrap();
    let pos = b.len();
    b.extend(b"3 0 obj<</Type/Page/Etiqueta 2/UserUnit 2.5>>endobj\n");
    let x = b.len();
    b.extend(format!("xref\n3 1\n{pos:010} 00000 n \ntrailer<</Size 4/Root 1 0 R/Prev {previa}>>\nstartxref\n{x}\n%%EOF").bytes());
    let d = abrir("incremental", &b).unwrap();
    let g = d.pagina(0).unwrap();
    assert_eq!(g.dic.dic().unwrap().get("Etiqueta").ent(), Some(2));
    assert_eq!(g.tamano(), (25.0, 25.0));
}

#[test]
fn ciclos() {
    let t = |o: &[&str]| Pdf { objetos: o.iter().map(|s| s.to_string()).collect() };
    let mut s = 5;
    for p in [
        t(&["<</Pages 2 0 R>>", "<</Type/Pages/Kids[2 0 R]/Count 1>>"]),
        t(&["<</Pages 2 0 R>>", "<</Type/Pages/Kids[3 0 R]/Count 9>>", "<</Type/Pages/Kids[2 0 R]/Count 9>>"]),
        t(&["<</Pages 2 0 R>>", "2 0 R"]),
        t(&["<</Pages 2 0 R>>", "<</Type/Pages/Kids 3 0 R/Count 4 0 R>>", "4 0 R", "3 0 R"]),
    ] {
        for b in [p.clasico(" \n"), p.comprimido(1, &mut s, false, |_| false)] {
            if let Ok(d) = abrir("ciclo", &b) {
                assert!(d.num_paginas().is_err() || d.pagina(0).is_err());
            }
        }
    }
}

#[test]
fn lo_corrupto_da_error() {
    let mut s = 0xBAD;
    let (p, _) = arbol(2, 400, &mut s, "Kids");
    let bases = [p.clasico(" \n"), p.comprimido(9, &mut s, true, |i| i % 5 == 0), p.comprimido(9, &mut s, false, |_| false)];
    for i in 0..1500 {
        let mut b = bases[i % 3].clone();
        let n = b.len();
        for _ in 0..1 + azar(&mut s) % 6 {
            // La mitad de las veces, en la xref y el trailer, que es donde más duele.
            let k = if azar(&mut s) % 2 == 0 { n - 1 - azar(&mut s) as usize % 600 } else { azar(&mut s) as usize % n };
            b[k] = match azar(&mut s) % 3 {
                0 => b"0123456789"[azar(&mut s) as usize % 10],
                1 => b"<>[]()/% R"[azar(&mut s) as usize % 10],
                _ => azar(&mut s) as u8,
            };
        }
        if let Ok(d) = abrir("roto", &b) {
            for n in [0, 200, 399] {
                let _ = d.pagina(n);
            }
        }
    }
}
