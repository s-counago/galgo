//! Sombreados, patrones y transparencia, contra modelos hechos aparte.
mod comun;
use comun::*;
use galgo::dibujo::{Ajustes, Imagen};
use std::fmt::Write;

type Obj = (String, Vec<u8>);
fn dic(t: &str) -> Obj {
    (format!("<<{t}>>"), vec![])
}
fn flujo(d: &str, v: &str) -> Obj {
    (d.into(), if v.is_empty() { b" ".to_vec() } else { v.into() })
}
fn ver(nombre: &str, lado: usize, c: &str, mas: &str, o: &[Obj]) -> Imagen {
    let d = pdf_con(nombre, &format!("0 0 {lado} {lado}"), "", &[c], mas, o);
    pintar(&d, lado, Ajustes::default()).unwrap()
}
fn px(i: &Imagen, x: usize, y: usize) -> [f64; 3] {
    let p = (y * i.w + x) * 3;
    [0, 1, 2].map(|k| i.rgb[p + k] as f64 / 255.0)
}
/// Diferencia media y peor entre una imagen y un modelo, en los píxeles que este da.
fn contra(i: &Imagen, f: impl Fn(f64, f64) -> Option<[f64; 3]>) -> (f64, f64) {
    let (mut suma, mut peor, mut n) = (0.0, 0f64, 0);
    for y in 0..i.h {
        for x in 0..i.w {
            if let Some(c) = f(x as f64 + 0.5, (i.h - y) as f64 - 0.5) {
                let p = px(i, x, y);
                for k in 0..3 {
                    let d = (p[k] - c[k]).abs();
                    (suma, peor, n) = (suma + d, peor.max(d), n + 1);
                }
            }
        }
    }
    assert!(n > 0);
    (suma / n as f64, peor)
}
fn entre(a: &Imagen, b: &Imagen) -> (f64, f64) {
    contra(a, |x, y| Some(px(b, x as usize, (a.h as f64 - y) as usize)))
}

// ---------------------------------------------------------------------------------------------- sombreados

const SH: &str = "/Shading<</S 100 0 R>>";

#[test]
fn degradados() {
    // De rojo a azul, y luego a verde con el cuadrado del recorrido.
    let f = "/Function<</FunctionType 3/Domain[0 1]/Bounds[.25]/Encode[0 1 0 1]/Functions[<</FunctionType 2/Domain[0 1]/N 1/C0[1 0 0]/C1[0 0 1]>><</FunctionType 2/Domain[0 1]/N 2/C0[0 0 1]/C1[0 1 0]>>]>>";
    let color = |t: f64| {
        if t < 0.25 {
            [1.0 - 4.0 * t, 0.0, 4.0 * t]
        } else {
            let u = ((t - 0.25) / 0.75).powi(2);
            [0.0, u, 1.0 - u]
        }
    };
    for (ext, a, b) in [("false false", false, false), ("true false", true, false), ("true true", true, true)] {
        let i = ver("axial", 80, "/S sh", SH, &[dic(&format!("/ShadingType 2/ColorSpace/DeviceRGB/Coords[20 10 50 60]/Extend[{ext}]{f}"))]);
        let t = |x: f64, y: f64| ((x - 20.0) * 30.0 + (y - 10.0) * 50.0) / 3400.0;
        let (media, peor) = contra(&i, |x, y| {
            let t = t(x, y);
            Some(if t < 0.0 && !a || t > 1.0 && !b { [1.0; 3] } else { color(t.clamp(0.0, 1.0)) })
        });
        assert!(media < 0.004 && peor < 0.02, "axial {ext}: {media} {peor}");
        // De un círculo de radio 5 a otro de radio 20 que no lo contiene: un cono.
        let i = ver("radial", 80, "/S sh", SH, &[dic(&format!("/ShadingType 3/ColorSpace/DeviceRGB/Coords[15 40 5 45 40 20]/Extend[{ext}]{f}"))]);
        let (media, peor) = contra(&i, |x, y| {
            // El mayor parámetro de un círculo que pasa por el punto: |p - c(s)| = r(s).
            let (px, py) = (x - 15.0, y - 40.0);
            let (qa, qb, qc) = (30.0f64.powi(2) - 15.0f64.powi(2), px * 30.0 + 5.0 * 15.0, px * px + py * py - 25.0);
            let disc = qb * qb - qa * qc;
            // Cerca del borde del cono hay píxeles a medias.
            if disc.abs() < 2500.0 {
                return None;
            }
            if disc < 0.0 {
                return Some([1.0; 3]);
            }
            let vale = |s: &f64| 5.0 + 15.0 * s >= 0.0 && (*s >= 0.0 || a) && (*s <= 1.0 || b);
            Some([(qb + disc.sqrt()) / qa, (qb - disc.sqrt()) / qa].into_iter().find(vale).map_or([1.0; 3], |s| color(s.clamp(0.0, 1.0))))
        });
        assert!(media < 0.006, "radial {ext}: {media} {peor}");
    }
}

#[test]
fn funciones_de_dos_variables() {
    let sh = |f: &str| format!("/ShadingType 1/ColorSpace/DeviceRGB/Domain[0 2 0 1]/Matrix[30 0 0 60 0 0]/Function {f}");
    // Calculadora: rojo x·y/2, verde según el lado de la diagonal, azul x/2.
    let prog = "{ 2 copy mul 2 div 3 1 roll 1 index 2 div exch 2 copy gt { pop pop .25 } { exch sub } ifelse exch 2 div }";
    let i = ver("calculadora", 60, "/S sh", SH, &[dic(&sh("101 0 R")), flujo("/FunctionType 4/Domain[0 2 0 1]/Range[0 1 0 1 0 1]", prog)]);
    let (media, peor) = contra(&i, |x, y| {
        let (x, y) = (x / 30.0, y / 60.0);
        // En la misma diagonal, cualquiera de los dos.
        ((x / 2.0 - y).abs() > 0.01).then_some([x * y / 2.0, if x / 2.0 > y { 0.25 } else { y - x / 2.0 }, x / 2.0])
    });
    assert!(media < 0.004 && peor < 0.01, "calculadora: {media} {peor}");
    // Muestras de 3 x 2: entre ellas se interpola.
    let m = [[10u8, 20, 30], [200, 0, 90], [40, 250, 0], [255, 60, 70], [0, 0, 0], [90, 180, 240]];
    let i = ver("muestras", 60, "/S sh", SH, &[dic(&sh("101 0 R")), ("/FunctionType 0/Domain[0 2 0 1]/Range[0 1 0 1 0 1]/Size[3 2]/BitsPerSample 8".into(), m.concat())]);
    let (media, peor) = contra(&i, |x, y| {
        let (x, y) = (x / 30.0, y / 60.0);
        let i = (x as usize).min(1);
        let f = x - i as f64;
        Some([0, 1, 2].map(|k| {
            let v = |j: usize| (m[j * 3 + i][k] as f64 * (1.0 - f) + m[j * 3 + i + 1][k] as f64 * f) / 255.0;
            v(0) * (1.0 - y) + v(1) * y
        }))
    });
    assert!(media < 0.004 && peor < 0.01, "muestras: {media} {peor}");
}

#[test]
fn mallas_como_a_fuerza_bruta() {
    const L: usize = 64;
    let mut s = 0x3A11A;
    for caso in 0..12 {
        // Triángulos sueltos y tiras, o una rejilla. Cada vértice: posición de 16 bits y color de 8.
        let rejilla = caso % 2 == 1;
        let (mut datos, mut tri) = (vec![], vec![]);
        let mut v: Vec<([f64; 2], [f64; 3])> = vec![];
        let vertice = |s: &mut u64, datos: &mut Vec<u8>, marca: Option<u8>, centro: Option<[f64; 2]>| {
            let p = [0, 1].map(|k| {
                let c = centro.map_or(real(s, 0.0, 65535.0), |c| c[k] * 1023.984 + real(s, -2500.0, 2500.0));
                c.clamp(0.0, 65535.0) as u16
            });
            let c = [0; 3].map(|_| azar(s) as u8);
            datos.extend(marca);
            datos.extend(p.iter().flat_map(|v| v.to_be_bytes()));
            datos.extend(c);
            (p.map(|v| v as f64 / 65535.0 * L as f64), c.map(|v| v as f64 / 255.0))
        };
        let d = if rejilla {
            let (filas, col) = (2 + azar(&mut s) as usize % 6, 2 + azar(&mut s) as usize % 6);
            for f in 0..filas {
                for c in 0..col {
                    let en = [c as f64 / (col - 1) as f64, f as f64 / (filas - 1) as f64].map(|v| v * L as f64);
                    v.push(vertice(&mut s, &mut datos, None, Some(en)));
                }
            }
            for f in 0..filas - 1 {
                for c in 0..col - 1 {
                    let i = f * col + c;
                    tri.extend([[v[i], v[i + 1], v[i + col]], [v[i + 1], v[i + col], v[i + col + 1]]]);
                }
            }
            format!("/ShadingType 5/VerticesPerRow {col}")
        } else {
            for k in 0..25 {
                let marca = if k == 0 { 0 } else { azar(&mut s) as u8 % 3 };
                let n = vertice(&mut s, &mut datos, Some(marca), None);
                let t = match (marca, tri.last().copied()) {
                    (1, Some([_, b, c])) => [b, c, n],
                    (2, Some([a, _, c])) => [a, c, n],
                    _ => [n, vertice(&mut s, &mut datos, Some(0), None), vertice(&mut s, &mut datos, Some(0), None)],
                };
                tri.push(t);
            }
            "/ShadingType 4/BitsPerFlag 8".into()
        };
        let i = ver("malla", L, "/S sh", SH, &[(format!("{d}/ColorSpace/DeviceRGB/BitsPerCoordinate 16/BitsPerComponent 8/Decode[0 {L} 0 {L} 0 1 0 1 0 1]"), datos)]);
        let (media, peor) = contra(&i, |x, y| {
            const N: usize = 8;
            let mut c = [0.0; 3];
            for k in 0..N * N {
                let p = [x - 0.5 + ((k % N) as f64 + 0.5) / N as f64, y - 0.5 + ((k / N) as f64 + 0.5) / N as f64];
                // El último que tapa el punto.
                let de = tri.iter().rev().find_map(|t| {
                    let [a, b, q] = t.map(|v| v.0);
                    let cr = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                    let total = cr(a, b, q);
                    let w = [cr(b, q, p) / total, cr(q, a, p) / total, cr(a, b, p) / total];
                    w.iter().all(|&w| w >= 0.0).then(|| [0, 1, 2].map(|k| t[0].1[k] * w[0] + t[1].1[k] * w[1] + t[2].1[k] * w[2]))
                });
                let de = de.unwrap_or([1.0; 3]);
                (0..3).for_each(|i| c[i] += de[i] / (N * N) as f64);
            }
            Some(c)
        });
        assert!(media < 0.02 && peor < 0.6, "caso {caso}: {media} {peor}");
    }
}

// ------------------------------------------------------------------------------------------------ patrones

/// El mismo dibujo con un patrón y con todas sus copias escritas una a una.
#[test]
fn patrones_como_sus_copias() {
    let celda = "0 .3 .9 rg 1 1 4 3 re f 1 0 0 RG .8 w 2 6 m 6 2 l 8 8 l s .9 .8 0 rg 5 5 3 4 re f";
    for (caso, (esc, giro, bb, paso)) in [
        (12.0, 0.0f64, [0.0, 0.0, 10.0, 10.0], [10.0, 10.0]),
        (12.0, 0.4, [0.0, 0.0, 10.0, 10.0], [10.0, 10.0]),
        (60.0, 0.3, [0.0, 0.0, 10.0, 10.0], [10.0, 10.0]),
        (60.0, -1.1, [0.0, 0.0, 7.0, 10.0], [9.0, 14.0]),
        (2.0, 0.2, [0.0, 0.0, 10.0, 10.0], [10.0, 10.0]),
        (3.0, 0.0, [1.0, 1.0, 9.0, 9.0], [8.0, 11.0]),
    ]
    .into_iter()
    .enumerate()
    {
        let m = [giro.cos() * esc, giro.sin() * esc, -giro.sin() * esc, giro.cos() * esc, 37.0, 55.0];
        let matriz = m.map(|v| format!("{v:.9}")).join(" ");
        let zona = "10 5 180 170 re";
        let o = [flujo(&format!("/PatternType 1/PaintType 1/TilingType 1/BBox[{} {} {} {}]/XStep {}/YStep {}/Matrix[{matriz}]/Resources<<>>", bb[0], bb[1], bb[2], bb[3], paso[0], paso[1]), celda)];
        let a = ver("patron", 200, &format!("/Pattern cs /P scn {zona} f"), "/Pattern<</P 100 0 R>>", &o);
        let mut t = format!("{zona} W n {matriz} cm ");
        let n = (300.0 / (esc * 7.0)) as i32 + 2;
        for j in -n..=n {
            for i in -n..=n {
                write!(t, "q 1 0 0 1 {} {} cm {} {} {} {} re W n {celda} Q ", i as f64 * paso[0], j as f64 * paso[1], bb[0], bb[1], bb[2] - bb[0], bb[3] - bb[1]).unwrap();
            }
        }
        let b = ver("copias", 200, &t, "", &[]);
        let (media, peor) = entre(&a, &b);
        println!("patrón {caso}: {media:.4} {peor:.3}");
        // Las celdas pequeñas se leen de una textura: los bordes salen algo más suaves.
        assert!(media < 0.02 && peor < 0.45, "patrón {caso}: {media} {peor}");
    }
}

#[test]
fn patron_sin_color_y_trazo_con_patron() {
    let o = [flujo("/PatternType 1/PaintType 2/TilingType 1/BBox[0 0 8 8]/XStep 8/YStep 8/Resources<<>>", "0 0 4 8 re f 1 0 0 rg 5 0 1 8 re f")];
    let i = ver("sincolor", 32, "/C cs 0 .4 1 /P scn 0 16 32 16 re f /C CS 0 1 0 /P SCN 8 w 0 8 m 32 8 l S", "/Pattern<</P 100 0 R>>/ColorSpace<</C[/Pattern/DeviceRGB]>>", &o);
    let (_, peor) = contra(&i, |x, y| {
        let pintado = matches!(x as usize % 8, 0..=3 | 5);
        Some(if y > 16.0 && pintado { [0.0, 0.4, 1.0] } else if y > 4.0 && y < 12.0 && pintado { [0.0, 1.0, 0.0] } else { [1.0; 3] })
    });
    assert!(peor < 0.01, "{peor}");
}

/// Figuras que encajan: entre ellas no se tiene que ver nada.
#[test]
fn sin_costuras() {
    // Dos rectángulos girados que se tocan, uno en cada sentido.
    let i = ver("sentidos", 100, ".9 .3 -.3 .9 20 5 cm 0 0 60 30.3 re 0 60 m 60 60 l 60 30.3 l 0 30.3 l h f", "", &[]);
    let (_, peor) = contra(&i, |x, y| {
        let (x, y) = (x - 20.0, y - 5.0);
        let (u, v) = ((0.9 * x + 0.3 * y) / 0.9, (0.9 * y - 0.3 * x) / 0.9);
        (u > 2.0 && u < 58.0 && v > 2.0 && v < 58.0).then_some([0.0; 3])
    });
    assert!(peor < 0.01, "sentidos: {peor}");
    // Uno dentro de otro, en sentido contrario: eso sí es un agujero.
    let i = ver("agujero", 40, "5 5 30 30 re 10 10 m 10 30 l 30 30 l 30 10 l h f", "", &[]);
    assert_eq!((px(&i, 20, 20), px(&i, 7, 20)), ([1.0; 3], [0.0; 3]));
    // Celdas grandes, con un relleno y un marco que llegan hasta su borde.
    let c = "0 0 1 rg 0 0 100 100 re f 0 0 1 RG 3 w 1.5 1.5 97 97 re S";
    for esc in [5.0, 5e9] {
        let (a, b) = (0.8 * esc, 0.6 * esc);
        let d = format!("/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 100 100]/XStep 100/YStep 100/Matrix[{a} {b} -{b} {a} 100.3 100.2]/Resources<<>>");
        let i = ver("marco", 200, "/Pattern cs /P scn 0 0 200 200 re f", "/Pattern<</P 100 0 R>>", &[flujo(&d, c)]);
        let (_, peor) = contra(&i, |x, y| ((x - 100.3).hypot(y - 100.2) > 2.0).then_some([0.0, 0.0, 1.0]));
        assert!(peor < 0.01, "marco x{esc}: {peor}");
    }
}

#[test]
fn trazos_enormes() {
    // El mismo marco a su tamaño y como la esquina de uno descomunal.
    for (junta, k) in [(0, 1e6), (1, 1e6), (2, 1e6), (0, 1e14)] {
        let lado = 1e3 * k;
        let t = format!("{junta} j {k} 0 0 {k} 50 50 cm 40 w 20 {} {lado} {lado} re S", -lado / 2.0);
        let i = ver("enorme", 100, &t, "", &[]);
        // El canto izquierdo pasa por el medio de la página, y todo lo demás queda lejísimos.
        let (_, peor) = contra(&i, |x, _| ((x - 50.0).abs() > 1.0).then_some(if x > 50.0 { [0.0; 3] } else { [1.0; 3] }));
        assert!(peor < 0.01, "junta {junta}, x{k}: {peor}");
    }
    // Un triángulo abierto cuyos vértices están a 1e12: al rellenar se cierra por la diagonal de la página.
    let i = ver("abierto", 100, &"1 0 0 1 50 50 cm -E -E m E -E l E E l f".replace('E', "1000000000000"), "", &[]);
    let (_, peor) = contra(&i, |x, y| ((x - y).abs() > 2.0).then_some(if x > y { [0.0; 3] } else { [1.0; 3] }));
    assert!(peor < 0.01, "abierto: {peor}");
}

// ------------------------------------------------------------------------------------------- transparencia

const MODOS: [&str; 16] = [
    "Normal", "Multiply", "Screen", "Overlay", "Darken", "Lighten", "ColorDodge", "ColorBurn", "HardLight", "SoftLight", "Difference", "Exclusion", "Hue", "Saturation", "Color", "Luminosity",
];
fn separable(m: usize, b: f64, s: f64) -> f64 {
    match m {
        0 => s,
        1 => b * s,
        2 => b + s - b * s,
        3 => separable(8, s, b),
        4 => b.min(s),
        5 => b.max(s),
        6 => if b == 0.0 { 0.0 } else { (b / (1.0 - s)).min(1.0) },
        7 => if b == 1.0 { 1.0 } else { 1.0 - ((1.0 - b) / s).min(1.0) },
        8 => if s <= 0.5 { b * 2.0 * s } else { separable(2, b, 2.0 * s - 1.0) },
        9 => {
            let d = if b <= 0.25 { ((16.0 * b - 12.0) * b + 4.0) * b } else { b.sqrt() };
            if s <= 0.5 { b - (1.0 - 2.0 * s) * b * (1.0 - b) } else { b + (2.0 * s - 1.0) * (d - b) }
        }
        10 => (b - s).abs(),
        _ => b + s - 2.0 * b * s,
    }
}
fn lum(c: [f64; 3]) -> f64 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn sat(c: [f64; 3]) -> f64 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
fn pon_lum(c: [f64; 3], l: f64) -> [f64; 3] {
    let d = l - lum(c);
    let mut c = c.map(|v| v + d);
    let (l, n, x) = (lum(c), c[0].min(c[1]).min(c[2]), c[0].max(c[1]).max(c[2]));
    if n < 0.0 {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    c
}
fn pon_sat(c: [f64; 3], s: f64) -> [f64; 3] {
    let n = c[0].min(c[1]).min(c[2]);
    if sat(c) == 0.0 { [0.0; 3] } else { c.map(|v| (v - n) * s / sat(c)) }
}
fn funde(m: usize, b: [f64; 3], s: [f64; 3]) -> [f64; 3] {
    match m {
        12 => pon_lum(pon_sat(s, sat(b)), lum(b)),
        13 => pon_lum(pon_sat(b, sat(s)), lum(b)),
        14 => pon_lum(s, lum(b)),
        15 => pon_lum(b, lum(s)),
        _ => [0, 1, 2].map(|k| separable(m, b[k], s[k])),
    }
}

/// Un rectángulo en la rejilla, o un grupo aislado, con su opacidad, su mezcla y su máscara.
struct Nodo {
    caja: [i32; 4],
    color: [f64; 3],
    hijos: Option<Vec<Nodo>>,
    alfa: f64,
    modo: usize,
    /// Nivel de gris de una caja sobre fondo negro, y si va del revés.
    mascara: Option<([i32; 4], f64, bool)>,
}
fn caja_azar(s: &mut u64) -> [i32; 4] {
    let mut l = || { let (a, b) = (azar(s) as i32 & 15, azar(s) as i32 & 15); (a.min(b), a.max(b) + 1) };
    let (x, y) = (l(), l());
    [x.0, y.0, x.1, y.1]
}
fn nodo(s: &mut u64, nivel: u32) -> Nodo {
    let hijos = (nivel < 3 && azar(s) % 3 == 0).then(|| (0..1 + azar(s) % 4).map(|_| nodo(s, nivel + 1)).collect());
    Nodo {
        caja: caja_azar(s),
        color: [0; 3].map(|_| (azar(s) % 101) as f64 / 100.0),
        hijos,
        alfa: if azar(s) % 2 == 0 { 1.0 } else { (azar(s) % 101) as f64 / 100.0 },
        modo: if azar(s) % 2 == 0 { 0 } else { azar(s) as usize % 16 },
        mascara: (azar(s) % 4 == 0).then(|| (caja_azar(s), (azar(s) % 101) as f64 / 100.0, azar(s) % 2 == 0)),
    }
}
/// Escribe los nodos como el contenido de un formulario y devuelve sus recursos.
fn escribir(v: &[Nodo], o: &mut Vec<Obj>) -> (String, String) {
    let re = |b: [i32; 4]| format!("{} {} {} {} re", b[0], b[1], b[2] - b[0], b[3] - b[1]);
    let (mut t, mut gs, mut xo) = (String::new(), String::new(), String::new());
    for (i, n) in v.iter().enumerate() {
        let m = match &n.mascara {
            None => "/None".to_string(),
            Some((b, g, reves)) => {
                o.push(flujo("/Type/XObject/Subtype/Form/BBox[0 0 16 16]/Group<</S/Transparency/CS/DeviceGray>>", &format!("{g} g {} f", re(*b))));
                let tr = if *reves { "/TR<</FunctionType 2/Domain[0 1]/N 1/C0[1]/C1[0]>>" } else { "" };
                format!("<</S/Luminosity/G {} 0 R{tr}>>", o.len() + 99)
            }
        };
        write!(gs, "/G{i}<</ca {}/BM/{}/SMask {m}>>", n.alfa, MODOS[n.modo]).unwrap();
        write!(t, "q /G{i} gs ").unwrap();
        if let Some(h) = &n.hijos {
            let (ht, hr) = escribir(h, o);
            let b = n.caja;
            o.push(flujo(&format!("/Type/XObject/Subtype/Form/BBox[{} {} {} {}]/Group<</S/Transparency/I true>>/Resources<<{hr}>>", b[0], b[1], b[2], b[3]), &ht));
            write!(xo, "/X{i} {} 0 R", o.len() + 99).unwrap();
            write!(t, "/X{i} Do Q ").unwrap();
        } else {
            write!(t, "{} {} {} rg {} f Q ", n.color[0], n.color[1], n.color[2], re(n.caja)).unwrap();
        }
    }
    (t, format!("/ExtGState<<{gs}>>/XObject<<{xo}>>"))
}
/// Color y opacidad en un punto, según las fórmulas de la especificación.
fn modelo(v: &[Nodo], x: i32, y: i32, mut c: [f64; 3], mut a: f64) -> ([f64; 3], f64) {
    let en = |b: [i32; 4]| x >= b[0] && x < b[2] && y >= b[1] && y < b[3];
    for n in v.iter().filter(|n| en(n.caja)) {
        let (cs, mut q) = n.hijos.as_ref().map_or((n.color, 1.0), |h| modelo(h, x, y, [0.0; 3], 0.0));
        q *= n.alfa;
        if let Some((b, g, reves)) = n.mascara {
            let g = if en(b) { g } else { 0.0 };
            q *= if reves { 1.0 - g } else { g };
        }
        let r = a + q - a * q;
        if r > 0.0 {
            let f = funde(n.modo, c, cs);
            c = [0, 1, 2].map(|k| (1.0 - q / r) * c[k] + q / r * ((1.0 - a) * cs[k] + a * f[k]));
        }
        a = r;
    }
    (c, a)
}

#[test]
fn grupos_y_mezclas_como_la_especificacion() {
    let mut s = 0x6A1B;
    for caso in 0..400 {
        let v: Vec<Nodo> = (0..2 + azar(&mut s) % 5).map(|_| nodo(&mut s, 0)).collect();
        let mut o = vec![];
        let (t, r) = escribir(&v, &mut o);
        o.push(flujo(&format!("/Type/XObject/Subtype/Form/BBox[0 0 16 16]/Resources<<{r}>>"), &t));
        // Cinco píxeles por unidad, y se mira el del medio: lo que se guarda dibujado tiene los bordes algo más suaves.
        let d = pdf_con("grupos", "0 0 16 16", "", &["/X Do"], &format!("/XObject<</X {} 0 R>>", o.len() + 99), &o);
        let i = pintar(&d, 80, Ajustes::default()).unwrap();
        // La página es un grupo aislado: el papel se pone al final.
        let (media, peor) = contra(&i, |x, y| {
            let (c, a) = modelo(&v, x as i32 / 5, y as i32 / 5, [0.0; 3], 0.0);
            (x as i32 % 5 == 2 && y as i32 % 5 == 2).then(|| c.map(|c| c * a + 1.0 - a))
        });
        assert!(peor < 0.02, "caso {caso}: {media} {peor}\n{t}\n{}", o.iter().map(|o| format!("{} :: {}\n", o.0, String::from_utf8_lossy(&o.1))).collect::<String>());
    }
}

/// Un formulario pequeño y repetido se guarda dibujado: tiene que salir como si no.
#[test]
fn formularios_repetidos() {
    let mut c = String::from("1 1 1 rg 0 0 100 100 re f ");
    let mut s = 0xF0;
    for _ in 0..60 {
        write!(c, "{:.2} {:.2} {:.2} rg {:.1} {:.1} {:.1} {:.1} re f ", real(&mut s, 0.0, 1.0), real(&mut s, 0.0, 1.0), real(&mut s, 0.0, 1.0), real(&mut s, 0.0, 70.0), real(&mut s, 0.0, 70.0), real(&mut s, 5.0, 30.0), real(&mut s, 5.0, 30.0)).unwrap();
    }
    // Más contenido del que merece la pena repetir.
    let largo = c.clone() + &"0 0 m 1 1 l n ".repeat(4000);
    let pagina = (0..9).fold(String::new(), |t, k| t + &format!("q .3 .05 -.05 .3 {} {} cm /X Do Q ", 8 + k % 3 * 32, 5 + k / 3 * 32));
    let d = "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>/Resources<<>>";
    let a = ver("repetido", 110, &pagina, "/XObject<</X 100 0 R>>", &[flujo(d, &largo)]);
    let b = ver("suelto", 110, &pagina.replace("/X Do", &format!("0 0 100 100 re W n {c}")), "", &[]);
    let (media, peor) = entre(&a, &b);
    assert!(media < 0.02 && peor < 0.5, "{media} {peor}");
}

// ------------------------------------------------------------------------------------------------ robustez

/// Contenido con patrones, sombreados, formularios y mezclas sueltos por la página.
fn revuelto(s: &mut u64, n: usize) -> String {
    let mut t = String::new();
    for _ in 0..n {
        let mut r = |a, b| real(s, a, b);
        let re = format!("{:.2} {:.2} {:.2} {:.2} re", r(-10.0, 190.0), r(-10.0, 190.0), r(1.0, 60.0), r(1.0, 60.0));
        let gris = r(0.0, 1.0);
        match azar(s) % 12 {
            0 => write!(t, "/Pattern cs /P{} scn {re} f ", 1 + azar(s) % 2).unwrap(),
            1 => write!(t, "/Pattern CS /P{} SCN 5 w {re} S ", 1 + azar(s) % 2).unwrap(),
            2 => write!(t, "q {re} W n /S sh Q ").unwrap(),
            3 => write!(t, "q .5 0 0 .5 {:.2} {:.2} cm /X Do Q ", real(s, 0.0, 150.0), real(s, 0.0, 150.0)).unwrap(),
            4 => t += ["/T gs ", "/M gs ", "/N gs ", "/N gs "][azar(s) as usize % 4],
            5 => write!(t, "q /T gs /M gs {re} W n {gris:.2} g /X Do Q ").unwrap(),
            6..=9 => write!(t, "{gris:.3} {:.3} .5 rg {re} f ", 1.0 - gris).unwrap(),
            10 => write!(t, "q {re} W* n {gris:.2} g 0 0 200 200 re f Q ").unwrap(),
            _ => write!(t, "{gris:.2} G 1.5 w {re} {re} S ").unwrap(),
        }
    }
    t
}
fn objetos() -> (&'static str, Vec<Obj>) {
    let mas = "/Pattern<</P1 100 0 R/P2 101 0 R>>/Shading<</S 102 0 R>>/XObject<</X 103 0 R>>";
    let f = "<</FunctionType 2/Domain[0 1]/N 1/C0[1 .8 0]/C1[0 .3 1]>>";
    (mas, vec![
        flujo("/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 9 9]/XStep 9/YStep 9/Matrix[1 .3 -.3 1 0 0]/Resources<<>>", "1 0 0 rg 1 1 5 5 re f 0 .5 0 RG 2 8 m 8 2 l S"),
        dic(&format!("/PatternType 2/Shading<</ShadingType 2/ColorSpace/DeviceRGB/Coords[0 0 200 200]/Extend[true true]/Function {f}>>")),
        dic(&format!("/ShadingType 3/ColorSpace/DeviceRGB/Coords[60 60 10 120 110 60]/Function {f}")),
        flujo(
            "/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>/Resources<</ExtGState<</A<</ca .6/BM/Screen/SMask<</S/Alpha/G 104 0 R>>>>>>/Pattern<</P1 100 0 R>>>>",
            "0 .2 .7 rg 10 10 60 60 re f q /A gs .9 .4 .1 rg 30 30 60 60 re f Q /Pattern cs /P1 scn 0 70 50 30 re f",
        ),
        flujo("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency>>", "0 g 35 35 30 50 re f"),
    ])
}

#[test]
fn a_trozos_sale_lo_mismo() {
    let mut s = 0x7B0;
    let (mas, o) = objetos();
    for caso in 0..6 {
        let t = revuelto(&mut s, 900);
        let d = pdf_con("trozosf", "0 0 200 200", "", &[&t], mas, &o);
        let a = pintar(&d, 150, Ajustes { enorme: u64::MAX, ..Ajustes::default() }).unwrap();
        for zona in [4096, 20_000] {
            let b = pintar(&d, 150, Ajustes { enorme: 0, zona, ..Ajustes::default() }).unwrap();
            let n = a.rgb.iter().zip(&b.rgb).filter(|(x, y)| x.abs_diff(**y) > 1).count();
            let (_, peor) = entre(&a, &b);
            println!("caso {caso}, zona {zona}: {n} valores difieren en más de 1, el peor en {peor:.3}");
            assert!(peor < 0.02 && n < 40, "caso {caso}, zona {zona}: {n} valores difieren en más de 1, el peor en {peor}");
        }
    }
}

#[test]
fn lo_corrupto_no_rompe_nada() {
    let mut s = 0xDEAD;
    for _ in 0..400 {
        let (mas, mut o) = objetos();
        let prog = "{ 2 copy mul exch 3 1 roll 0 1 1 20 { pop .9 mul } for add dup 2 gt { pop 1 } if exch 1 index }";
        o[2] = dic("/ShadingType 1/ColorSpace/DeviceRGB/Matrix[200 0 0 200 0 0]/Function 105 0 R");
        o.push(flujo("/FunctionType 4/Domain[0 1 0 1]/Range[0 1 0 1 0 1]", prog));
        let mut c = revuelto(&mut s, 60).into_bytes();
        let romper = |s: &mut u64, b: &mut Vec<u8>, hasta: u64| {
            for _ in 0..azar(s) % hasta {
                let k = azar(s) as usize % b.len();
                b[k] = match azar(s) % 3 {
                    0 => b"0123456789.-"[azar(s) as usize % 12],
                    1 => b"fSQqWn {}/"[azar(s) as usize % 10],
                    _ => azar(s) as u8 & 0x7F,
                };
            }
        };
        romper(&mut s, &mut c, 8);
        for (d, v) in &mut o {
            if !v.is_empty() {
                romper(&mut s, v, 4);
            }
            // Los diccionarios, solo en sus números: que siga siendo un PDF.
            let mut b = std::mem::take(d).into_bytes();
            let en: Vec<usize> = (0..b.len()).filter(|&k| b[k].is_ascii_digit()).collect();
            if azar(&mut s) % 3 == 0 {
                b[en[azar(&mut s) as usize % en.len()]] = b"0123456789-."[azar(&mut s) as usize % 12];
            }
            *d = String::from_utf8(b).unwrap();
        }
        let d = pdf_con("rotof", "0 0 200 200", "", &[&String::from_utf8(c).unwrap()], mas, &o);
        let _ = pintar(&d, 100, Ajustes::default());
        let _ = pintar(&d, 100, Ajustes { enorme: 0, zona: 4096, ..Ajustes::default() });
    }
}

/// Una máscara suave solo se pinta donde hace falta: tiene que dar lo mismo aunque la usen piezas muy separadas.
#[test]
fn mascara_compartida() {
    let o = [
        flujo("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/CS/DeviceGray>>/Resources<</Shading<</S 101 0 R>>>>", "/S sh"),
        dic("/ShadingType 2/ColorSpace/DeviceGray/Coords[0 0 100 100]/Function<</FunctionType 2/Domain[0 1]/C0[0]/C1[1]/N 1>>"),
        flujo("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>", "0 g 70 5 20 20 re f 40 40 15 15 re f"),
    ];
    let gs = "/ExtGState<</A<</SMask<</S/Luminosity/G 100 0 R>>>>>>/XObject<</G 102 0 R>>";
    let cajas = [(5, 5, 20, 20), (60, 60, 30, 30), (5, 70, 20, 20), (70, 5, 20, 20), (40, 40, 15, 15)];
    let i = ver("mascara_compartida", 400, "/A gs 0 g 5 5 20 20 re f 60 60 30 30 re f 5 70 20 20 re f /G Do", gs, &o);
    let (media, max) = contra(&i, |x, y| {
        let dentro = cajas.iter().any(|&(a, b, w, h)| x > a as f64 && x < (a + w) as f64 && y > b as f64 && y < (b + h) as f64);
        Some([if dentro { 1.0 - (x + y) / 200.0 } else { 1.0 }; 3])
    });
    assert!(media < 0.003 && max < 0.01, "{media} {max}");
}

/// Un error dentro de una textura llega hasta arriba, por hondo que esté, y nadie se queda esperando.
#[test]
fn error_dentro_de_texturas() {
    let relleno = "0 0 1 1 re f ".repeat(4000);
    let forma = |dentro: &str, c: &str| flujo(&format!("/Type/XObject/Subtype/Form/BBox[0 0 100 100]/Group<</S/Transparency/I true>>/Resources<<{dentro}>>"), &format!("{relleno}{c}"));
    let o = [
        dic("/ShadingType 6/ColorSpace/DeviceGray"),
        forma("/Shading<</S 100 0 R>>", "/S sh"),
        forma("/XObject<</X 101 0 R/Y 103 0 R>>", "q .5 0 0 .5 0 0 cm /X Do Q q .5 0 0 .5 50 0 cm /Y Do Q"),
        forma("", "0 g 10 10 50 50 re f"),
        forma("/XObject<</X 102 0 R/Y 103 0 R>>", "q .5 0 0 .5 0 0 cm /X Do Q q .5 0 0 .5 50 0 cm /Y Do Q"),
    ];
    let c = (0..20).map(|i| format!("q .2 0 0 .2 {} {} cm /Z Do /W Do Q ", i % 5 * 20, i / 5 * 20)).collect::<String>();
    let d = pdf_con("error_texturas", "0 0 100 100", "", &[&c], "/XObject<</Z 104 0 R/W 103 0 R>>", &o);
    assert!(pintar(&d, 200, Ajustes::default()).is_err());
}

/// Patrones dentro de patrones, vistos a muchas escalas. De una vez se hacen todos a la vez; a trozos, uno tras otro.
#[test]
fn torre_de_patrones() {
    const NIVELES: usize = 14;
    // Lo que ocupa en cada celda lo del nivel siguiente: mucho, para que pesen los del fondo, o muy poco.
    for (caso, dentro) in ["4 4 92 92 re", "30 30 20 20 re", "10 10 3 3 re", "0 0 100 100 re"].into_iter().enumerate() {
        let o: Vec<Obj> = (0..2 * NIVELES)
            .map(|i| {
                let (nivel, v) = (i / 2, i % 2);
                let color = [["1 0 0", "0 .8 .2"], ["0 0 1", "1 1 0"], [".1 .1 .1", "1 1 1"]][nivel % 3][v];
                let (mut t, mut r) = (format!("{color} rg 0 0 100 100 re f "), String::new());
                if nivel + 1 < NIVELES {
                    r = format!("/Pattern<</A {} 0 R/B {} 0 R>>", 102 + 2 * nivel, 103 + 2 * nivel);
                    write!(t, "/Pattern cs /A scn {dentro} f /B scn 60 5 10 30 re f").unwrap();
                }
                flujo(&format!("/PatternType 1/PaintType 1/TilingType 1/BBox[0 0 100 100]/XStep 100/YStep 100/Matrix[.1 0 0 .1 0 0]/Resources<<{r}>>"), &t)
            })
            .collect();
        for lado in [300.0, 20.0, 0.5, 0.0004] {
            let t = format!("/Pattern cs /A scn 0 0 {0} {0} re f /B scn 0 0 {1} {1} re f", lado, lado / 2.0);
            let d = pdf_con("torre", &format!("0 0 {lado} {lado}"), "", &[&t], "/Pattern<</A 100 0 R/B 101 0 R>>", &o);
            let a = pintar(&d, 150, Ajustes { enorme: u64::MAX, ..Ajustes::default() }).unwrap();
            let b = pintar(&d, 150, Ajustes { enorme: 0, ..Ajustes::default() }).unwrap();
            let peor = a.rgb.iter().zip(&b.rgb).map(|(x, y)| x.abs_diff(*y)).max().unwrap();
            println!("caso {caso}, lado {lado}: {peor}");
            assert!(peor <= 1, "caso {caso}, lado {lado}: difieren en {peor}");
        }
    }
}
