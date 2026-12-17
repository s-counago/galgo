//! PDFs de prueba hechos al vuelo.
#![allow(dead_code)]
use galgo::dibujo::{dibujar_con, Ajustes, Imagen};
use galgo::documento::{Documento, Res};

pub fn azar(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}
pub fn real(s: &mut u64, a: f64, b: f64) -> f64 {
    a + (b - a) * (azar(s) % 1_000_001) as f64 / 1e6
}

/// Un PDF de una página con esos contenidos.
pub fn pdf(nombre: &str, caja: &str, extra: &str, contenidos: &[&str]) -> Documento {
    pdf_con(nombre, caja, extra, contenidos, "", &[])
}
/// Con más recursos y más objetos, que se numeran desde el 100. Cada uno es su diccionario y, si es un flujo, sus datos.
pub fn pdf_con(nombre: &str, caja: &str, extra: &str, contenidos: &[&str], mas: &str, objetos: &[(String, Vec<u8>)]) -> Documento {
    let mut b = b"%PDF-1.7\n".to_vec();
    let mut pos = vec![];
    let refs: String = (0..contenidos.len()).map(|i| format!("{} 0 R ", i + 4)).collect();
    let recursos = "<</Font<</F1 3 0 R>>/ExtGState<</T<</ca 0.5/CA 0.25>>/M<</BM/Multiply>>/N<</BM/Normal/ca 1/CA 1>>>>/ColorSpace<</Gris[/CalGray<<>>]>>";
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
pub fn pintar(d: &Documento, lado: usize, aj: Ajustes) -> Res<Imagen> {
    dibujar_con(d, &d.pagina(0)?, lado, aj)
}
pub fn de_una_vez(nombre: &str, caja: &str, extra: &str, c: &str, lado: usize) -> Imagen {
    pintar(&pdf(nombre, caja, extra, &[c]), lado, Ajustes::default()).unwrap()
}
pub fn gris(i: &Imagen, x: usize, y: usize) -> f64 {
    i.rgb[(y * i.w + x) * 3] as f64 / 255.0
}
