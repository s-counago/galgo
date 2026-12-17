//! El dibujo, contra fuerza bruta y contra sí mismo por el otro camino.
use galgo::dibujo::{dibujar_con, Ajustes, Imagen};
use galgo::documento::{Documento, Res};
use std::fmt::Write;

fn azar(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}
fn real(s: &mut u64, a: f64, b: f64) -> f64 {
    a + (b - a) * (azar(s) % 1_000_001) as f64 / 1e6
}

/// Un PDF de una página con esos contenidos.
fn pdf(nombre: &str, caja: &str, extra: &str, contenidos: &[&str]) -> Documento {
    pdf_con(nombre, caja, extra, contenidos, "", &[])
}
/// Con más recursos y más objetos, que se numeran desde el 100. Cada uno es su diccionario y, si es un flujo, sus datos.
fn pdf_con(nombre: &str, caja: &str, extra: &str, contenidos: &[&str], mas: &str, objetos: &[(String, Vec<u8>)]) -> Documento {
    let mut b = b"%PDF-1.7\n".to_vec();
    let mut pos = vec![];
    let refs: String = (0..contenidos.len()).map(|i| format!("{} 0 R ", i + 4)).collect();
    let recursos = "<</Font<</F1 3 0 R>>/ExtGState<</T<</ca 0.5/CA 0.25>>>>/ColorSpace<</Gris[/CalGray<<>>]>>";
    for o in [
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        format!("<</Type/Pages/Kids[{} 0 R]/Count 1>>", contenidos.len() + 4),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>".to_string(),
    ] {
        pos.push(b.len());
        b.extend(format!("{} 0 obj{o}endobj\n", pos.len()).bytes());
    }
    for c in contenidos {
        let z = miniz_oxide::deflate::compress_to_vec_zlib(c.as_bytes(), 1);
        pos.push(b.len());
        b.extend(format!("{} 0 obj<</Filter/FlateDecode/Length {}>>stream\n", pos.len(), z.len()).bytes());
        b.extend(z);
        b.extend(b"\nendstream endobj\n");
    }
    pos.push(b.len());
    b.extend(format!("{} 0 obj<</Type/Page/Parent 2 0 R/MediaBox[{caja}]{extra}/Resources{recursos}{mas}>>/Contents[{refs}]>>endobj\n", pos.len()).bytes());
    let mut otros = vec![];
    for (i, (d, v)) in objetos.iter().enumerate() {
        otros.push(b.len());
        if v.is_empty() {
            b.extend(format!("{} 0 obj{d}endobj\n", i + 100).bytes());
            continue;
        }
        let z = miniz_oxide::deflate::compress_to_vec_zlib(v, 1);
        b.extend(format!("{} 0 obj<<{d}/Filter/FlateDecode/Length {}>>stream\n", i + 100, z.len()).bytes());
        b.extend(z);
        b.extend(b"\nendstream endobj\n");
    }
    let x = b.len();
    b.extend(format!("xref\n0 {}\n0000000000 65535 f \n", pos.len() + 1).bytes());
    for p in &pos {
        b.extend(format!("{p:010} 00000 n \n").bytes());
    }
    b.extend(format!("100 {}\n", otros.len()).bytes());
    for p in &otros {
        b.extend(format!("{p:010} 00000 n \n").bytes());
    }
    let total = if otros.is_empty() { pos.len() + 1 } else { 100 + otros.len() };
    b.extend(format!("trailer<</Size {total}/Root 1 0 R>>\nstartxref\n{x}\n%%EOF").bytes());
    let p = std::env::temp_dir().join(format!("galgo_dib_{}_{nombre}.pdf", std::process::id()));
    std::fs::write(&p, b).unwrap();
    Documento::abrir(p).unwrap()
}
fn pintar(d: &Documento, lado: usize, aj: Ajustes) -> Res<Imagen> {
    dibujar_con(d, &d.pagina(0)?, lado, aj)
}
fn de_una_vez(nombre: &str, caja: &str, extra: &str, c: &str, lado: usize) -> Imagen {
    pintar(&pdf(nombre, caja, extra, &[c]), lado, Ajustes::default()).unwrap()
}
fn gris(i: &Imagen, x: usize, y: usize) -> f64 {
    i.rgb[(y * i.w + x) * 3] as f64 / 255.0
}

#[test]
fn cobertura_exacta() {
    let i = de_una_vez("exacta", "0 0 10 10", "", "2.25 3.5 4.5 2 re f 1 0 0 rg 0 9 .5 1 re f", 10);
    for (x, y, v) in [(2, 5, 0.25 + 0.75 * 0.5), (2, 4, 0.25 + 0.75 * 0.0), (3, 5, 0.0 + 0.5), (6, 5, 1.0 - 0.75 * 0.0 - 0.75 * 0.5 + 0.0), (7, 5, 1.0), (3, 8, 1.0)] {
        let esperado = match (x, y) {
            // Fila de arriba: y va de 4,5 a 5,5 en pantalla.
            (2, _) => 1.0 - 0.75 * if y == 4 { 0.5 } else { 1.0 },
            (6, _) => 1.0 - 0.75,
            _ => v,
        };
        let esperado = if (x, y) == (3, 5) { 0.0 } else { esperado };
        assert!((gris(&i, x, y) - esperado).abs() < 0.01, "{x},{y}: {} y no {esperado}", gris(&i, x, y));
    }
    assert_eq!(&i.rgb[..3], &[255, 128, 128]);
}

#[test]
fn giros_y_recuadros() {
    // Un cuadrado negro en la esquina inferior izquierda de una página de 20 x 10, descentrada.
    for (giro, w, h, x, y) in [(0, 20, 10, 0, 9), (90, 10, 20, 0, 0), (180, 20, 10, 19, 0), (270, 10, 20, 9, 19)] {
        let i = de_una_vez("giro", "-5 5 15 15", &format!("/Rotate {giro}"), "-5 5 1 1 re f", 20);
        assert_eq!((i.w, i.h), (w, h));
        let negros: Vec<usize> = (0..w * h).filter(|&k| i.rgb[k * 3] < 128).collect();
        assert_eq!(negros, [y * w + x], "giro {giro}");
    }
}

/// Número de vueltas de un polígono alrededor de un punto.
fn vueltas(p: &[[f64; 2]], x: f64, y: f64) -> i32 {
    let mut n = 0;
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        if (a[1] <= y) != (b[1] <= y) && a[0] + (y - a[1]) * (b[0] - a[0]) / (b[1] - a[1]) > x {
            n += if a[1] < b[1] { 1 } else { -1 };
        }
    }
    n
}
/// Compara con una media de 16 x 16 muestras por píxel.
fn contrastar(que: &str, i: &Imagen, tinta: f64, media: f64, peor: f64, dentro: impl Fn(f64, f64) -> bool) {
    const N: usize = 16;
    let (mut suma, mut max) = (0.0, 0.0f64);
    for y in 0..i.h {
        for x in 0..i.w {
            let mut c = 0;
            for k in 0..N * N {
                let (u, v) = (x as f64 + ((k % N) as f64 + 0.5) / N as f64, y as f64 + ((k / N) as f64 + 0.5) / N as f64);
                c += dentro(u, i.h as f64 - v) as usize;
            }
            let d = (1.0 - tinta * c as f64 / (N * N) as f64 - gris(i, x, y)).abs();
            suma += d;
            max = max.max(d);
        }
    }
    let m = suma / (i.w * i.h) as f64;
    assert!(m < media && max < peor, "{que}: media {m:.5}, peor {max:.3}");
}

#[test]
fn poligonos_como_a_fuerza_bruta() {
    let mut s = 0x5EED;
    for caso in 0..60 {
        let n = 3 + azar(&mut s) as usize % 6;
        // Unos se salen de la página y otros son minúsculos.
        let (o, r) = match caso % 3 {
            0 => (real(&mut s, 0.0, 40.0), 60.0),
            1 => (20.0, 20.0),
            _ => (real(&mut s, 5.0, 30.0), 4.0),
        };
        let p: Vec<[f64; 2]> = (0..n).map(|_| [o + real(&mut s, -r, r), o + real(&mut s, -r, r)]).collect();
        let mut t = String::new();
        for (i, q) in p.iter().enumerate() {
            write!(t, "{:.5} {:.5} {} ", q[0], q[1], if i == 0 { "m" } else { "l" }).unwrap();
        }
        let par = caso % 2 == 1;
        let i = de_una_vez("poli", "0 0 40 40", "", &(t + if par { "f*" } else { "f" }), 40);
        // El área con signo se equivoca donde dos aristas se cruzan dentro de un píxel: son muy pocos.
        contrastar(&format!("polígono {caso}"), &i, 1.0, 0.004, 0.75, |x, y| {
            let v = vueltas(&p, x, y);
            if par { v % 2 != 0 } else { v != 0 }
        });
    }
}

#[test]
fn trazos_como_a_fuerza_bruta() {
    let mut s = 0xCAFE;
    for caso in 0..80 {
        let n = 2 + azar(&mut s) as usize % 4;
        let p: Vec<[f64; 2]> = (0..n).map(|_| [real(&mut s, 3.0, 37.0), real(&mut s, 3.0, 37.0)]).collect();
        let ancho = [0.1, 0.6, 2.0, 7.0][caso % 4];
        let cerrado = n > 2 && caso % 8 >= 4;
        // Con uniones y remates redondos, el trazo son los puntos a menos de medio ancho de la línea. La matriz
        // estira por dos en horizontal, y con ella la pluma.
        let estira = if caso % 5 == 0 { 2.0 } else { 1.0 };
        let mut t = format!("{estira} 0 0 1 0 0 cm {ancho} w 1 J 1 j ");
        for (i, q) in p.iter().enumerate() {
            write!(t, "{:.5} {:.5} {} ", q[0] / estira, q[1], if i == 0 { "m" } else { "l" }).unwrap();
        }
        let i = de_una_vez("trazo", "0 0 40 40", "", &(t + if cerrado { "s" } else { "S" }), 40);
        let m = if cerrado { n } else { n - 1 };
        // Lo peor es cuando dos segmentos casi paralelos se solapan dentro de los mismos píxeles: sus áreas se suman.
        contrastar(&format!("trazo {caso}, ancho {ancho}, estirado {estira}"), &i, 1.0, 0.005, 0.5, |x, y| {
            (0..m).any(|i| {
                let (a, b) = (p[i], p[(i + 1) % n]);
                let (a, b, x) = ([a[0] / estira, a[1]], [b[0] / estira, b[1]], x / estira);
                let d = [b[0] - a[0], b[1] - a[1]];
                let t = (((x - a[0]) * d[0] + (y - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1])).clamp(0.0, 1.0);
                (x - a[0] - t * d[0]).hypot(y - a[1] - t * d[1]) < ancho / 2.0
            })
        });
    }
}

#[test]
fn remates_uniones_y_guiones() {
    let en = |t: &str| de_una_vez("remates", "0 0 40 40", "", t, 40);
    let dentro = |x: f64, y: f64, c: [f64; 4]| x > c[0] && y > c[1] && x < c[2] && y < c[3];
    // Sin remate y con remate cuadrado.
    contrastar("sin remate", &en("4 w 10 20 m 30 20 l S"), 1.0, 1e-3, 0.01, |x, y| dentro(x, y, [10.0, 18.0, 30.0, 22.0]));
    contrastar("cuadrado", &en("4 w 2 J 10 20 m 30 20 l S"), 1.0, 1e-3, 0.01, |x, y| dentro(x, y, [8.0, 18.0, 32.0, 22.0]));
    contrastar("punto", &en("4 w 2 J 10 20 m 10 20 l S"), 1.0, 1e-3, 0.01, |x, y| dentro(x, y, [8.0, 18.0, 12.0, 22.0]));
    // Esquina en inglete, y en bisel al pasarse del límite.
    let l = |x: f64, y: f64| dentro(x, y, [8.0, 8.0, 30.0, 12.0]) || dentro(x, y, [8.0, 8.0, 12.0, 30.0]);
    contrastar("inglete", &en("4 w 30 10 m 10 10 l 10 30 l S"), 1.0, 1e-3, 0.01, l);
    contrastar("bisel", &en("4 w 1 M 30 10 m 10 10 l 10 30 l S"), 1.0, 2e-3, 0.06, |x, y| l(x, y) && x + y > 18.0);
    contrastar("marco", &en("4 w 10 10 20 20 re S"), 1.0, 1e-3, 0.01, |x, y| {
        dentro(x, y, [8.0, 8.0, 32.0, 32.0]) && !dentro(x, y, [12.0, 12.0, 28.0, 28.0])
    });
    // Guiones que se ven, con fase y patrón impar; y guiones que no, que son un tono.
    contrastar("guiones", &en("4 w [3] 1 d 10 20 m 30 20 l S"), 1.0, 1e-3, 0.01, |x, y| {
        dentro(x, y, [10.0, 18.0, 30.0, 22.0]) && (x - 10.0 + 1.0) % 6.0 < 3.0
    });
    contrastar("tono", &en("4 w [.003 .001] 0 d 10 20 m 30 20 l S"), 0.75, 2e-3, 0.01, |x, y| dentro(x, y, [10.0, 18.0, 30.0, 22.0]));
    // Un trazo larguísimo con guiones no se parte fuera de la página.
    let t = std::time::Instant::now();
    en("1 w [2 1] 0 d -900000000 20.5 m 900000000 20.5 l S");
    assert!(t.elapsed().as_secs() < 2);
}

#[test]
fn recortes() {
    let i = de_una_vez("recorte", "0 0 40 40", "", "q 10 10 20 20 re W n 5 5 m 35 5 l 20 38 l h W* n 0 0 40 40 re f Q 0 0 2 2 re f", 40);
    let tri = [[5.0, 5.0], [35.0, 5.0], [20.0, 38.0]];
    contrastar("recorte", &i, 1.0, 2e-3, 0.05, |x, y| {
        (x > 10.0 && y > 10.0 && x < 30.0 && y < 30.0 && vueltas(&tri, x, y) != 0) || (x < 2.0 && y < 2.0)
    });
}

#[test]
fn letras_pequenas_con_su_tinta() {
    // El mismo texto, grande y diminuto, tiene que oscurecer lo que le toca a su tamaño.
    let tinta = |i: &Imagen| (0..i.w * i.h).map(|k| 1.0 - i.rgb[k * 3] as f64 / 255.0).sum::<f64>() / (i.w * i.h) as f64;
    let mut t = String::from("BT /F1 10 Tf 10 TL 0 92 Td ");
    for _ in 0..10 {
        t += "(Galgo corre (mucho) 123) ' ";
    }
    let d = pdf("letras", "0 0 120 100", "", &[&(t + "ET")]);
    let grande = tinta(&pintar(&d, 1200, Ajustes::default()).unwrap());
    // Más pequeño ya no: las letras que comparten un píxel se tapan unas a otras.
    for lado in [300, 60, 12] {
        let i = pintar(&d, lado, Ajustes::default()).unwrap();
        assert!((tinta(&i) / grande - 1.0).abs() < 0.04, "a {lado} px: {} y no {grande}", tinta(&i));
    }
}

/// Contenido al azar, con de todo.
fn garabatos(s: &mut u64, n: usize) -> String {
    let mut t = String::new();
    let blanco = |s: &mut u64| [" ", "\n", "\t", "\r\n", "  ", " % f S Q (\n"][(azar(s) % 60).saturating_sub(54) as usize];
    let mut nivel = 0;
    for _ in 0..n {
        let k = azar(s) % 24;
        match k {
            0 => {
                t += "q";
                nivel += 1;
            }
            1 if nivel > 0 => {
                t += "Q";
                nivel -= 1;
            }
            2 => write!(t, "{:.3} {:.3} {:.3} rg", real(s, 0.0, 1.0), real(s, 0.0, 1.0), real(s, 0.0, 1.0)).unwrap(),
            3 => write!(t, "/DeviceRGB CS{}{:.3} 0 .5 SCN", blanco(s), real(s, 0.0, 1.0)).unwrap(),
            4 => t += ["/Gris cs .4 sc", "0.2 g", "1 0 0 0 k", "/DeviceCMYK CS 0 1 0 0.2 SC", "/T gs"][azar(s) as usize % 5],
            5 => write!(t, "{:.2} w", real(s, 0.0, 3.0)).unwrap(),
            6 => write!(t, "{} J {} j", azar(s) % 3, azar(s) % 3).unwrap(),
            7 if nivel > 0 => write!(t, "{:.3} {:.3} {:.3} {:.3} {:.1} {:.1} cm", real(s, 0.8, 1.2), real(s, -0.2, 0.2), real(s, -0.2, 0.2), real(s, 0.8, 1.2), real(s, -9.0, 9.0), real(s, -9.0, 9.0)).unwrap(),
            8 => t += ["[] 0 d", "[4 2] 1 d", "[.01 .02] 0 d", "[3] 2 d"][azar(s) as usize % 4],
            9 if nivel > 0 => write!(t, "{:.1} {:.1} 150 150 re W n", real(s, -20.0, 90.0), real(s, -20.0, 90.0)).unwrap(),
            10..=13 => {
                let cuerpo = [0.5, 3.0, 12.0][azar(s) as usize % 3];
                write!(t, "BT{}/F1 {cuerpo} Tf {:.1} {:.1} Td", blanco(s), real(s, 0.0, 200.0), real(s, 0.0, 200.0)).unwrap();
                t += ["(h S \\(0 0 m\\) (f) Q)Tj", "[(ET 1 2 m)-300<4142 43>]TJ", "<66206e>Tj", "0 -1 Td(5 5 5 5 re f ) Tj"][azar(s) as usize % 4];
                // A veces, un bloque que no cabe en un trozo.
                for _ in 0..if azar(s) % 200 == 0 { 4000 } else { 0 } {
                    write!(t, " {:.2} {:.2} Td <{:04x}> Tj", real(s, -9.0, 9.0), real(s, -9.0, 9.0), 0x4141 + azar(s) % 25).unwrap();
                }
                t += blanco(s);
                t += "ET";
            }
            _ => {
                // Un path: a veces, larguísimo.
                let partes = if azar(s) % 400 == 0 { 3000 } else { 1 + azar(s) % 4 };
                let abierto = azar(s) % 2 == 0;
                for _ in 0..partes {
                    let (x, y) = (real(s, -10.0, 210.0), real(s, -10.0, 210.0));
                    match azar(s) % 3 {
                        0 => write!(t, "{x:.2} {y:.2} {:.2} {:.2} re", real(s, -9.0, 9.0), real(s, -9.0, 9.0)).unwrap(),
                        c => {
                            write!(t, "{x:.2} {y:.2} m").unwrap();
                            for _ in 0..1 + azar(s) % 5 {
                                t += blanco(s);
                                let mut p = || format!("{:.2} {:.2} ", x + real(s, -9.0, 9.0), y + real(s, -9.0, 9.0));
                                if c == 1 {
                                    t += &(p() + "l");
                                } else {
                                    t += &(p() + &p() + &p() + "c");
                                }
                            }
                            if !abierto {
                                t += " h";
                            }
                        }
                    }
                    t += blanco(s);
                }
                t += ["f", "f*", "S", "s", "B", "b*", "n", "F"][azar(s) as usize % 8];
            }
        }
        t += blanco(s);
    }
    t + &" Q".repeat(nivel)
}

#[test]
fn a_trozos_sale_lo_mismo() {
    let mut s = 0xACE;
    for caso in 0..24 {
        let mut c: Vec<String> = (0..1 + caso % 3).map(|_| garabatos(&mut s, 2500)).collect();
        if caso % 2 == 1 {
            // Los flujos de una página se pueden cortar por cualquier hueco entre dos elementos.
            let t = c.concat();
            let k = t.match_indices(" m ").nth(200).unwrap().0;
            c = vec![t[..k].into(), t[k..].into()];
        }
        let d = pdf("trozos", "0 0 200 200", "", &c.iter().map(|c| &c[..]).collect::<Vec<_>>());
        let a = pintar(&d, 150, Ajustes { enorme: u64::MAX, ..Ajustes::default() }).unwrap();
        for zona in [4096, 20_000] {
            let b = pintar(&d, 150, Ajustes { enorme: 0, zona, ..Ajustes::default() }).unwrap();
            let peor = a.rgb.iter().zip(&b.rgb).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            let n = a.rgb.iter().zip(&b.rgb).filter(|(x, y)| x.abs_diff(**y) > 1).count();
            // Por franjas o por capas cambia el orden de los redondeos.
            println!("caso {caso}, zona {zona}: difieren {n} valores en más de 1, el peor en {peor}");
            assert!(peor <= 2 && n < 20, "caso {caso}, zona {zona}: difieren {n} valores en más de 1, el peor en {peor}");
        }
    }
}

#[test]
fn lo_corrupto_no_rompe_nada() {
    let mut s = 0xBAD;
    for caso in 0..300 {
        let mut b = garabatos(&mut s, 300).into_bytes();
        for _ in 0..1 + azar(&mut s) % 30 {
            let k = azar(&mut s) as usize % b.len();
            b[k] = match azar(&mut s) % 4 {
                0 => b"0123456789.-"[azar(&mut s) as usize % 12],
                1 => b"<>[]()/% "[azar(&mut s) as usize % 9],
                2 => b"mlchfSQqWnBTJd"[azar(&mut s) as usize % 14],
                _ => azar(&mut s) as u8 & 0x7F,
            };
        }
        let d = pdf("roto", "0 0 200 200", "", &[&String::from_utf8(b).unwrap()]);
        let _ = pintar(&d, 100, Ajustes::default());
        let _ = pintar(&d, 100, Ajustes { enorme: 0, zona: 4096, ..Ajustes::default() });
        if caso % 10 == 0 {
            // Números disparatados.
            let d = pdf("enormes", "0 0 200 200", "", &["1e9 w 99999999999999999999 0 m -99999999999999999999 7 l 5 9999999999999 l B 1000000 0 0 1000000 0 0 cm 0 0 m 1 1 l 2 0 l 1 w S 0 0 1 1 re B* .000000001 0 0 0 0 0 cm 5 w 0 0 m 1 1 l S"]);
            pintar(&d, 100, Ajustes::default()).unwrap();
        }
    }
}

/// Una imagen al azar: su diccionario, sus datos y su color de verdad, con opacidad, en cada muestra.
fn imagen_al_azar(s: &mut u64, w: usize, h: usize) -> (String, Vec<u8>, Vec<[f64; 3]>) {
    let bits = [1, 2, 4, 8, 8, 16][azar(s) as usize % 6];
    let max = ((1u64 << bits) - 1) as f64;
    let (cs, n) = [("/DeviceGray", 1), ("/DeviceRGB", 3), ("/DeviceCMYK", 4), ("[/Indexed/DeviceRGB 1<102030F0B070>]", 1), ("[/CalRGB<<>>]", 3)][azar(s) as usize % 5];
    let indexada = cs.contains("Indexed");
    let (bits, max) = if indexada { (1, 1.0) } else { (bits, max) };
    let inversa = azar(s) % 3 == 0 && !indexada;
    let mut d = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent {bits}/ColorSpace{cs}");
    if inversa {
        write!(d, "/Decode[{}]", "1 0 ".repeat(n)).unwrap();
    }
    let (mut datos, mut color) = (vec![], vec![]);
    for y in 0..h {
        let (mut acum, mut k) = (0u64, 0);
        for x in 0..w {
            let mut v = [0.0; 4];
            for (c, v) in v[..n].iter_mut().enumerate() {
                // Manchas, para que no se quede todo en un gris medio, y algo de ruido.
                let base = if (x / 5 + y / 4 + c) % 3 == 0 { 0.9 } else { 0.1 };
                let m = ((base + real(s, -0.1, 0.1)) * max).round() as u64;
                *v = if inversa { 1.0 - m as f64 / max } else { m as f64 / max };
                (acum, k) = (acum << bits | m, k + bits);
                while k >= 8 {
                    datos.push((acum >> (k - 8)) as u8);
                    k -= 8;
                }
            }
            color.push(match n {
                _ if indexada => [[16.0, 32.0, 48.0], [240.0, 176.0, 112.0]][v[0] as usize].map(|c| c / 255.0),
                1 => [v[0]; 3],
                3 => [v[0], v[1], v[2]],
                _ => [v[0], v[1], v[2]].map(|c| (1.0 - c - v[3]).clamp(0.0, 1.0)),
            });
        }
        if k > 0 {
            datos.push((acum << (8 - k)) as u8);
        }
    }
    (d, datos, color)
}

#[test]
fn imagenes_como_a_fuerza_bruta() {
    let mut s = 0xF070;
    for caso in 0..90 {
        let (w, h) = (1 + azar(&mut s) as usize % 90, 1 + azar(&mut s) as usize % 90);
        let (mut d, datos, color) = imagen_al_azar(&mut s, w, h);
        let (a, b) = (real(&mut s, 5.0, 60.0), real(&mut s, 5.0, 60.0));
        let (e, f) = (real(&mut s, -10.0, 20.0), real(&mut s, -10.0, 20.0));
        let m = match caso % 5 {
            0 => [a, 0.0, 0.0, b, e, f],
            1 => [-a, 0.0, 0.0, b, 40.0 - e, f],
            2 => [0.0, a, b, 0.0, e, f],
            3 => [0.0, a, -b, 0.0, 40.0 - e, f],
            _ => [a, real(&mut s, -20.0, 20.0), real(&mut s, -20.0, 20.0), b, e, f],
        };
        // Una de cada tres, con máscara de otro tamaño.
        let (mw, mh) = (1 + azar(&mut s) as usize % 30, 1 + azar(&mut s) as usize % 30);
        let modo = azar(&mut s) % 6;
        let mut opacidad = vec![1.0; mw * mh];
        let mut objetos = vec![];
        if modo < 2 {
            let gris: Vec<u8> = (0..mw * mh).map(|i| if i / 3 % 2 == 0 { 255 } else { (azar(&mut s) % 100) as u8 }).collect();
            opacidad = gris.iter().map(|&g| g as f64 / 255.0).collect();
            d += "/SMask 101 0 R";
            objetos.push((format!("/Type/XObject/Subtype/Image/Width {mw}/Height {mh}/BitsPerComponent 8/ColorSpace/DeviceGray"), gris));
        }
        objetos.insert(0, (d, datos));
        let t = format!("q {} cm /Im Do Q", m.map(|v| format!("{v:.5}")).join(" "));
        let doc = pdf_con("imagen", "0 0 40 40", "", &[&t], "/XObject<</Im 100 0 R>>", &objetos);
        let det = m[0] * m[3] - m[1] * m[2];
        let ver = |x: f64, y: f64| -> [f64; 3] {
            let (u, v) = ((m[3] * (x - m[4]) - m[2] * (y - m[5])) / det, (-m[1] * (x - m[4]) + m[0] * (y - m[5])) / det);
            if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
                return [1.0; 3];
            }
            let en = |w: usize, h: usize| (((1.0 - v) * h as f64) as usize).min(h - 1) * w + ((u * w as f64) as usize).min(w - 1);
            let (c, a) = (color[en(w, h)], opacidad[en(mw, mh)]);
            c.map(|c| c * a + 1.0 - a)
        };
        // Reduciéndola al vuelo las celdas se redondean a muestras enteras y el CMYK se promedia antes de convertirlo.
        // Con máscara se promedian aparte el color y la opacidad, que pueden tener resoluciones distintas.
        for (imagen, media, peor) in [(u64::MAX, 0.006, 0.2), (0, 0.02, 0.5)] {
            let i = pintar(&doc, 40, Ajustes { imagen, ..Ajustes::default() }).unwrap();
            let (mut suma, mut max) = (0.0, 0.0f64);
            for p in 0..1600 {
                let mut c = [0.0; 3];
                for k in 0..256 {
                    let v = ver((p % 40) as f64 + ((k % 16) as f64 + 0.5) / 16.0, 40.0 - (p / 40) as f64 - ((k / 16) as f64 + 0.5) / 16.0);
                    (0..3).for_each(|j| c[j] += v[j] / 256.0);
                }
                for j in 0..3 {
                    let d = (c[j] - i.rgb[p * 3 + j] as f64 / 255.0).abs();
                    suma += d / 4800.0;
                    max = max.max(d);
                }
            }
            println!("caso {caso} {w}x{h} {m:?} modo {modo}: media {suma:.4}, peor {max:.3}");
            let (media, peor) = if modo < 2 { (0.025, 0.5) } else { (media, peor) };
            assert!(suma < media && max < peor, "caso {caso}, {w} x {h}, {m:.1?}, {}: media {suma:.4}, peor {max:.3}", objetos[0].0);
        }
    }
}

#[test]
fn imagen_enorme_como_la_normal() {
    let mut s = 0x1F1F;
    for (caso, (cs, n)) in [("/DeviceRGB", 3), ("/DeviceGray", 1), ("/DeviceRGB", 3), ("/DeviceCMYK", 4), ("/DeviceRGB", 3)].into_iter().enumerate() {
        let (w, h) = (1500 + azar(&mut s) as usize % 300, 1200 + azar(&mut s) as usize % 300);
        let datos: Vec<u8> = (0..w * h * n).map(|i| (((i / n % w) / 40 + i / n / w / 30 + i % n) * 60 % 200 + azar(&mut s) as usize % 9) as u8).collect();
        let d = format!("/Type/XObject/Subtype/Image/Width {w}/Height {h}/BitsPerComponent 8/ColorSpace{cs}{}", if caso == 2 { "/Decode[1 0 0 1 0 .5]" } else { "" });
        let t = ["100 0 0 100 0 0 cm /Im Do", "0 -100 150 0 -30 100 cm /Im Do", "-250 0 0 250 150 -90 cm /Im Do", "80 0 0 80 10 10 cm /Im Do", "70 30 -30 70 30 0 cm /Im Do"][caso];
        let doc = pdf_con("enorme", "0 0 100 100", "", &[t], "/XObject<</Im 100 0 R>>", &[(d, datos)]);
        let a = pintar(&doc, 100, Ajustes { imagen: u64::MAX, ..Ajustes::default() }).unwrap();
        let b = pintar(&doc, 100, Ajustes { imagen: 0, ..Ajustes::default() }).unwrap();
        let dif: f64 = a.rgb.iter().zip(&b.rgb).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.rgb.len() as f64;
        println!("caso {caso}: {dif:.3}");
        // El CMYK de esta prueba satura casi siempre, y ahí promediar antes de convertir se nota.
        assert!(dif < if n == 4 { 4.0 } else { 1.0 }, "caso {caso}: diferencia media {dif:.2}");
    }
}

#[test]
fn plantillas_y_claves() {
    let img = |d: &str| format!("/Type/XObject/Subtype/Image/Width 2/Height 2{d}");
    let ver = |d: &str, v: &[u8], mas: Option<(String, Vec<u8>)>| {
        let mut o = vec![(img(d), v.to_vec())];
        o.extend(mas);
        let doc = pdf_con("plantilla", "0 0 2 2", "", &["0 .2 1 rg 2 0 0 2 0 0 cm /Im Do"], "/XObject<</Im 100 0 R>>", &o);
        pintar(&doc, 2, Ajustes::default()).unwrap().rgb
    };
    let (b, t) = ([255u8; 3], [0u8, 51, 255]);
    // Arriba 0 1, abajo 1 0: pinta donde hay un 0.
    assert_eq!(ver("/ImageMask true", &[0x40, 0x80], None), [t, b, b, t].concat());
    assert_eq!(ver("/ImageMask true/Decode[1 0]", &[0x40, 0x80], None), [b, t, t, b].concat());
    let g = |v: u8| [v; 3];
    assert_eq!(ver("/BitsPerComponent 8/ColorSpace/DeviceGray/Mask[10 20]", &[10, 9, 21, 20], None), [b, g(9), g(21), b].concat());
    let m = (img("/ImageMask true"), vec![0x40, 0x80]);
    assert_eq!(ver("/BitsPerComponent 8/ColorSpace/DeviceGray/Mask 101 0 R", &[1, 2, 3, 4], Some(m)), [g(1), b, b, g(4)].concat());
}
