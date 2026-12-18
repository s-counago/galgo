//! Sombreados (ISO 32000-2, 8.7.4.5).
use crate::contenido::{componentes, componer, invertir, Contexto, Matriz, IDENTIDAD};
use crate::documento::{error, Documento, Error, Res};
use crate::funcion::Funcion;
use crate::hilos::{nucleos, paralelo};
use crate::malla::{Datos, Malla};
use crate::objeto::Obj;
use crate::pintura::a_rgb;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};

/// Colores de la tabla de una función de una variable.
const TABLA: usize = 1025;

pub struct Sombra {
    clase: Clase,
    pub bbox: Option<[f64; 4]>,
    /// Color de donde no llega, si se usa como patrón.
    fondo: Option<[f32; 3]>,
}
enum Clase {
    /// Color en cada punto del dominio. La matriz lleva del sombreado al dominio.
    Funcion { f: Funcion, inv: Matriz },
    Axial { c: [f64; 4], ext: [bool; 2], tabla: Vec<[f32; 3]> },
    Radial { c: [f64; 6], ext: [bool; 2], tabla: Vec<[f32; 3]> },
    Malla(Datos),
}

/// Los valores de una función de una variable, o de los datos, como color.
pub fn color(v: &[f64]) -> [f32; 3] {
    let mut f = [0f32; 4];
    f.iter_mut().zip(v).for_each(|(f, &v)| *f = v as f32);
    a_rgb(&f[..v.len().min(4)])
}

impl Sombra {
    pub fn leer(doc: &Documento, o: &Obj) -> Res<Sombra> {
        let o = doc.resolver(o)?;
        let Some(d) = o.dic() else { return error("sombreado inexistente") };
        let nums = |k: &str| -> Res<Vec<f64>> { doc.get(d, k)?.lista().unwrap_or(&[]).iter().map(|x| Ok(doc.resolver(x)?.num().unwrap_or(0.0))).collect() };
        let n = componentes(doc, doc.get(d, "ColorSpace")?)?;
        let funcion = if d.tiene("Function") { Some(Funcion::leer_lista(doc, d.get("Function"))?) } else { None };
        if funcion.as_ref().is_some_and(|f| f.n != n) {
            return error("la función del sombreado no da un color");
        }
        let una = |f: Option<Funcion>| f.filter(|f| f.entradas() == 1).ok_or_else(|| Error("función de sombreado inválida".into()));
        let tabla = |f: &Funcion, a: f64, b: f64| -> Vec<[f32; 3]> { f.tabla(a, b, TABLA).iter().map(|v| color(v)).collect() };
        let recorrido = || -> Res<([bool; 2], [f64; 2])> {
            let e = doc.get(d, "Extend")?;
            let e = e.lista().unwrap_or(&[]);
            let dom = nums("Domain")?;
            Ok(([0, 1].map(|i| e.get(i) == Some(&Obj::Bool(true))), if dom.len() == 2 { [dom[0], dom[1]] } else { [0.0, 1.0] }))
        };
        let clase = match doc.get(d, "ShadingType")?.ent() {
            Some(1) => {
                let f = funcion.filter(|f| f.entradas() == 2).ok_or_else(|| Error("función de sombreado inválida".into()))?;
                let m: Matriz = nums("Matrix")?.try_into().unwrap_or(IDENTIDAD);
                let dom = nums("Domain")?;
                let dom = if dom.len() == 4 { [[dom[0], dom[1]], [dom[2], dom[3]]] } else { [[0.0, 1.0]; 2] };
                let Some(inv) = invertir(&m) else { return error("sombreado con una matriz inválida") };
                return Ok(Sombra { clase: Clase::Funcion { f: f.con_dominio(dom), inv }, bbox: caja(nums("BBox")?), fondo: fondo(nums("Background")?) });
            }
            Some(t @ (2 | 3)) => {
                let (ext, dom) = recorrido()?;
                let tabla = tabla(&una(funcion)?, dom[0], dom[1]);
                match (t, &nums("Coords")?[..]) {
                    (2, &[a, b, c, d]) => Clase::Axial { c: [a, b, c, d], ext, tabla },
                    (3, &[a, b, c, d, e, f]) if c >= 0.0 && f >= 0.0 => Clase::Radial { c: [a, b, c, d, e, f], ext, tabla },
                    _ => return error("sombreado con unas coordenadas inválidas"),
                }
            }
            Some(t @ (4 | 5)) => {
                let Obj::Flujo(fl) = &o else { return error("malla sin datos") };
                let ent = |k| Res::Ok(doc.get(d, k)?.ent().unwrap_or(0));
                let (bc, bk, bf) = (ent("BitsPerCoordinate")?, ent("BitsPerComponent")?, ent("BitsPerFlag")?);
                let columnas = if t == 5 { ent("VerticesPerRow")? } else { 0 };
                let deco: Vec<[f64; 2]> = nums("Decode")?.chunks_exact(2).map(|p| [p[0], p[1]]).collect();
                let k = if funcion.is_some() { 1 } else { n };
                let validos = |v: i64, l: &[i64]| l.contains(&v);
                if !validos(bc, &[1, 2, 4, 8, 12, 16, 24, 32]) || !validos(bk, &[1, 2, 4, 8, 12, 16]) || t == 4 && !validos(bf, &[2, 4, 8]) || deco.len() < 2 + k || t == 5 && !(2..1 << 24).contains(&columnas) {
                    return error("malla inválida");
                }
                let tabla = match funcion {
                    Some(f) => Some(tabla(&una(Some(f))?, deco[2][0], deco[2][1])),
                    None => None,
                };
                Clase::Malla(Datos {
                    flujo: fl.as_ref().clone(),
                    columnas: columnas as usize,
                    bits: [if t == 4 { bf as usize } else { 0 }, bc as usize, bk as usize],
                    k,
                    deco,
                    tabla,
                })
            }
            Some(6 | 7) => return error("Galgo todavía no dibuja mallas de parches"),
            _ => return error("tipo de sombreado desconocido"),
        };
        Ok(Sombra { clase, bbox: caja(nums("BBox")?), fondo: fondo(nums("Background")?) })
    }
    pub fn malla(&self) -> Option<&Datos> {
        if let Clase::Malla(d) = &self.clase { Some(d) } else { None }
    }
    fn es_cara(&self) -> bool {
        matches!(&self.clase, Clase::Funcion { f, .. } if f.es_cara())
    }
    /// Colores de unas filas, de `w` píxeles, si es una función. `sal` va por filas.
    fn filas(&self, inv: &Matriz, w: usize, filas: impl Iterator<Item = usize>, sal: &mut Vec<[f32; 4]>) {
        sal.clear();
        let Clase::Funcion { f, inv: otra } = &self.clase else { return };
        let (m, d) = (componer(inv, otra), f.dominio());
        let (mut xs, mut ys, mut quien) = (Vec::new(), Vec::new(), Vec::new());
        for y in filas {
            for i in 0..w {
                if let Some((x, y)) = punto(&m, d, i, y) {
                    xs.push(x);
                    ys.push(y);
                    quien.push(sal.len());
                }
                sal.push([0.0; 4]);
            }
        }
        if quien.is_empty() {
            return;
        }
        let mut c = Vec::new();
        f.evaluar(&[xs, ys], &mut c);
        for (k, &i) in quien.iter().enumerate() {
            sal[i] = opaco(&c, k);
        }
    }
    /// Todas las filas de una función, de `w` píxeles y repartidas entre varios hilos que llaman a la vez, cada uno con su
    /// `fila`. Cada uno coge la fila siguiente de `sig` según la necesita, y en cualquier orden entrega a `fila` las que
    /// acaba. Las que quedan fuera del dominio no se entregan.
    fn todas(&self, inv: &Matriz, w: usize, h: usize, sig: &AtomicUsize, mut fila: impl FnMut(usize, &[[f32; 4]])) {
        let Clase::Funcion { f, inv: otra } = &self.clase else { return };
        let (m, d) = (componer(inv, otra), f.dominio());
        let mut v = vec![[0f32; 4]; w];
        f.evaluar_lotes(
            || loop {
                let y = sig.fetch_add(1, Relaxed);
                if y >= h {
                    return None;
                }
                let (xs, ys): (Vec<f64>, Vec<f64>) = (0..w).filter_map(|i| punto(&m, d, i, y)).unzip();
                if !xs.is_empty() {
                    return Some((y, vec![xs, ys]));
                }
            },
            |y, c| {
                let mut k = 0;
                for (i, v) in v.iter_mut().enumerate() {
                    *v = match punto(&m, d, i, y) {
                        Some(_) => {
                            k += 1;
                            opaco(&c, k - 1)
                        }
                        None => [0.0; 4],
                    };
                }
                fila(y, &v);
            },
        );
    }
    /// Colores de una fila de píxeles. Donde no llega, opacidad cero. `inv` lleva de la pantalla al sombreado.
    fn fila(&self, inv: &Matriz, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        let y = y as f64 + 0.5;
        // Posición en el sombreado del primer píxel.
        let x = x0 as f64 + 0.5;
        let (ox, oy) = (inv[0] * x + inv[2] * y + inv[4], inv[1] * x + inv[3] * y + inv[5]);
        match &self.clase {
            Clase::Funcion { .. } => {
                let mut v = Vec::new();
                self.filas(&componer(&[1.0, 0.0, 0.0, 1.0, x0 as f64, 0.0], inv), sal.len(), [y as usize].into_iter(), &mut v);
                sal.copy_from_slice(&v);
            }
            Clase::Axial { c, ext, tabla } => {
                let (dx, dy) = (c[2] - c[0], c[3] - c[1]);
                let l = dx * dx + dy * dy;
                // Es lineal: un valor inicial y un paso.
                let (t0, dt) = (((ox - c[0]) * dx + (oy - c[1]) * dy) / l, (inv[0] * dx + inv[1] * dy) / l);
                colorear(tabla, ext, sal, |i| t0 + dt * i);
            }
            Clase::Radial { c: [cx0, cy0, r0, cx1, cy1, r1], ext, tabla } => {
                let (dx, dy, dr) = (cx1 - cx0, cy1 - cy0, r1 - r0);
                let (px, py) = (ox - cx0, oy - cy0);
                if dx == 0.0 && dy == 0.0 && dr != 0.0 {
                    // Concéntricas: solo cuenta la distancia al centro.
                    let k = 1.0 / dr;
                    return colorear(tabla, ext, sal, |i| {
                        let (x, y) = (px + inv[0] * i, py + inv[1] * i);
                        ((x * x + y * y).sqrt() - r0) * k
                    });
                }
                // El mayor s con radio no negativo cuya circunferencia pasa por el punto.
                let a = dx * dx + dy * dy - dr * dr;
                colorear(tabla, &[true; 2], sal, |i| {
                    let (px, py) = (px + inv[0] * i, py + inv[1] * i);
                    let (b, q) = (px * dx + py * dy + r0 * dr, px * px + py * py - r0 * r0);
                    let vale = |s: f64| s.is_finite() && r0 + s * dr >= 0.0 && (s >= 0.0 || ext[0]) && (s <= 1.0 || ext[1]);
                    let s = if a.abs() < 1e-12 * (dr * dr) {
                        [q / (2.0 * b), f64::NAN]
                    } else {
                        let d = (b * b - a * q).sqrt(); // NaN si no hay ninguna
                        let (u, v) = ((b + d) / a, (b - d) / a);
                        [u.max(v), u.min(v)]
                    };
                    s.into_iter().find(|&s| vale(s)).unwrap_or(f64::NAN)
                });
            }
            Clase::Malla(_) => sal.fill([0.0; 4]),
        }
    }
}
/// Dónde cae en el dominio de la función el centro del píxel (`i`, `y`), si cae dentro.
#[inline]
fn punto(m: &Matriz, d: &[[f64; 2]], i: usize, y: usize) -> Option<(f64, f64)> {
    let (x, y) = (i as f64 + 0.5, y as f64 + 0.5);
    let (x, y) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
    (x >= d[0][0] && x <= d[0][1] && y >= d[1][0] && y <= d[1][1]).then_some((x, y))
}
/// El color opaco del punto `k` de las columnas `c`.
fn opaco(c: &[Vec<f64>], k: usize) -> [f32; 4] {
    let mut v = [0f32; 4];
    v.iter_mut().zip(c).for_each(|(v, c)| *v = c[k] as f32);
    let r = a_rgb(&v[..c.len().min(4)]);
    [r[0], r[1], r[2], 1.0]
}
/// Pinta una fila con los colores de una tabla. `s` da la posición de cada píxel, de 0 a 1, o NaN si no hay color.
#[inline(always)]
fn colorear(tabla: &[[f32; 3]], ext: &[bool; 2], sal: &mut [[f32; 4]], s: impl Fn(f64) -> f64) {
    let tabla: &[[f32; 3]; TABLA] = tabla.try_into().unwrap();
    const N: usize = 16;
    const FIN: f64 = (TABLA - 1) as f64;
    for (k, sal) in sal.chunks_mut(N).enumerate() {
        // Primero todas las posiciones, que se vectorizan, y luego los colores.
        let mut v = [0f64; N];
        for (i, v) in v.iter_mut().enumerate() {
            *v = s((k * N + i) as f64) * FIN;
        }
        for (s, &v) in sal.iter_mut().zip(&v) {
            if v.is_nan() || v < 0.0 && !ext[0] || v > FIN && !ext[1] {
                *s = [0.0; 4];
                continue;
            }
            let v = v.clamp(0.0, FIN) as f32;
            let i = (v as usize).min(TABLA - 2);
            let f = v - i as f32;
            let (a, b) = (tabla[i], tabla[i + 1]);
            *s = [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f, a[2] + (b[2] - a[2]) * f, 1.0];
        }
    }
}
fn caja(v: Vec<f64>) -> Option<[f64; 4]> {
    <[f64; 4]>::try_from(v).ok().map(|b| [b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3])])
}
fn fondo(v: Vec<f64>) -> Option<[f32; 3]> {
    (!v.is_empty()).then(|| color(&v))
}

/// Un sombreado puesto en la pantalla.
pub struct Degradado {
    sombra: Arc<Sombra>,
    inv: Matriz,
    /// Se usa como patrón: entonces cuentan el fondo y la caja.
    patron: bool,
    malla: Option<Arc<Malla>>,
    /// Si la función es cara, todos los píxeles ya calculados.
    lista: OnceLock<Vec<[u8; 4]>>,
}
impl Degradado {
    pub fn nuevo(sombra: Arc<Sombra>, inv: Matriz, patron: bool, malla: Option<Arc<Malla>>) -> Degradado {
        Degradado { sombra, inv, patron, malla, lista: OnceLock::new() }
    }
    pub fn es_grande(&self) -> bool {
        self.malla.is_some() || self.sombra.es_cara()
    }
    pub fn preparar(&self, cx: &Contexto) -> Res<()> {
        if let Some(m) = &self.malla {
            return m.preparar(cx);
        }
        if self.sombra.es_cara() {
            self.lista.get_or_init(|| {
                // Lo que cuesta una fila cambia mucho de una a otra. Cada hilo coge la siguiente cuando le hace falta, y los
                // puntos largos de unas se calculan junto a los de otras.
                let mut px = vec![[0u8; 4]; cx.w * cx.h];
                let partes: Vec<_> = px.chunks_mut(cx.w).map(Mutex::new).collect();
                let sig = AtomicUsize::new(0);
                paralelo(nucleos(), || (), |_, _| {
                    self.sombra.todas(&self.inv, cx.w, cx.h, &sig, |y, f| {
                        partes[y].lock().unwrap().iter_mut().zip(f).for_each(|(s, f)| *s = f.map(|v| (v * 255.0 + 0.5) as u8));
                    });
                });
                drop(partes);
                px
            });
        }
        Ok(())
    }
    /// Colores premultiplicados.
    pub fn fila(&self, cx_w: usize, x0: usize, y: usize, sal: &mut [[f32; 4]]) {
        if let Some(m) = &self.malla {
            m.fila(x0, y, sal);
        } else if let Some(v) = self.lista.get() {
            const K: f32 = 1.0 / 255.0;
            sal.iter_mut().zip(&v[y * cx_w + x0..]).for_each(|(s, v)| *s = v.map(|v| v as f32 * K));
        } else {
            self.sombra.fila(&self.inv, x0, y, sal);
        }
        if !self.patron {
            return;
        }
        if let Some(b) = self.sombra.bbox {
            for (i, s) in sal.iter_mut().enumerate() {
                let (x, y) = ((x0 + i) as f64 + 0.5, y as f64 + 0.5);
                let m = &self.inv;
                let (u, v) = (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5]);
                if !(u >= b[0] && u <= b[2] && v >= b[1] && v <= b[3]) {
                    *s = [0.0; 4];
                }
            }
        }
        if let Some(f) = self.sombra.fondo {
            for s in sal {
                let a = 1.0 - s[3];
                *s = [s[0] + f[0] * a, s[1] + f[1] * a, s[2] + f[2] * a, 1.0];
            }
        }
    }
}
